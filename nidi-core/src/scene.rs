//! The scene graph: `HashMap<NodeId, Node>` plus dirty-flag propagation,
//! deliberately not a full ECS (see `docs/2026-08-29-review.md`'s シーン管理
//! section). A `Node` carries Transform / Geometry / Material / Physics /
//! Interaction / Children, matching that doc's field list.
//!
//! `Physics` here is a node's own rigid-body-style motion (velocity/mass,
//! overwrites the node's `Transform`) -- distinct from `Geometry::PbdMesh`,
//! whose particles already carry their own internal physics state (the
//! "mesh as physics state" idea from the original design notes). A node
//! can have both: e.g. a mesh whose vertices deform via PBD while the node
//! itself also drifts under simple rigid-body motion.

use std::collections::{HashMap, HashSet};

use glam::{Mat4, Quat, Vec3};

use crate::physics::PbdMesh;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(u64);

bitflags::bitflags! {
    /// Which parts of a node changed since the last `Scene::update()`.
    /// Currently only `TRANSFORM` drives any actual recomputation
    /// (world-matrix propagation); `GEOMETRY`/`MATERIAL` are recorded so a
    /// future renderer can tell "needs a new vertex/uniform upload" apart
    /// from "unchanged", without needing their own separate tracking.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct DirtyFlags: u32 {
        const TRANSFORM = 1 << 0;
        const GEOMETRY  = 1 << 1;
        const MATERIAL  = 1 << 2;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

impl Transform {
    pub fn to_matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }
}

/// What a node renders. One variant so far -- more (static mesh, sprite,
/// ...) get added as the renderer needs them, per the design doc's
/// "段階的に拡張" (extend incrementally) phasing.
pub enum Geometry {
    PbdMesh(PbdMesh),
}

/// Deliberately minimal (flat color only) until texturing exists in
/// `nidi-viewport`.
pub struct Material {
    pub base_color: [f32; 4],
}

/// A node's own rigid-body-style motion: moves/rotates the whole node
/// (overwriting its `Transform` each step), independent of whatever its
/// `Geometry` does internally. No forces/collision yet -- just enough
/// shape to exist as a distinct field from `Geometry`.
pub struct Physics {
    pub velocity: Vec3,
    pub mass: f32,
}

/// Placeholder for hit-testing / input bindings ("マウスに反応させる").
/// Just a hit radius for now; drag/look-at bindings come later.
pub struct Interaction {
    pub hit_radius: f32,
}

pub struct Node {
    pub name: String,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub local_transform: Transform,
    pub world_matrix: Mat4,
    pub geometry: Option<Geometry>,
    pub material: Option<Material>,
    pub physics: Option<Physics>,
    pub interaction: Option<Interaction>,
}

impl Node {
    fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            parent: None,
            children: Vec::new(),
            local_transform: Transform::default(),
            world_matrix: Mat4::IDENTITY,
            geometry: None,
            material: None,
            physics: None,
            interaction: None,
        }
    }
}

pub struct Scene {
    nodes: HashMap<NodeId, Node>,
    roots: Vec<NodeId>,
    next_id: u64,
    /// Nodes whose `world_matrix` needs recomputing. Marking a node dirty
    /// eagerly marks its whole subtree too (see `mark_transform_dirty`),
    /// so `update()` can tell "nothing under here changed" apart from
    /// "this subtree changed" with a single set-membership check per node,
    /// instead of recomputing (or even visiting) the whole tree every
    /// frame.
    dirty_transforms: HashSet<NodeId>,
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene {
    pub fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            roots: Vec::new(),
            next_id: 0,
            dirty_transforms: HashSet::new(),
        }
    }

    pub fn create_node(&mut self, name: impl Into<String>) -> NodeId {
        let id = NodeId(self.next_id);
        self.next_id += 1;
        self.nodes.insert(id, Node::new(name));
        self.roots.push(id);
        self.dirty_transforms.insert(id);
        id
    }

    /// Removes a node from the scene, reparenting its children to its parent (or roots).
    /// Returns the removed `Node`, or `None` if it was not found.
    pub fn remove_node(&mut self, id: NodeId) -> Option<Node> {
        let node = self.nodes.remove(&id)?;
        self.dirty_transforms.remove(&id);

        match node.parent {
            Some(parent_id) => {
                if let Some(parent) = self.nodes.get_mut(&parent_id) {
                    parent.children.retain(|&c| c != id);
                }
            }
            None => {
                self.roots.retain(|&r| r != id);
            }
        }

        for &child_id in &node.children {
            if let Some(child) = self.nodes.get_mut(&child_id) {
                child.parent = node.parent;
            }
            match node.parent {
                Some(parent_id) => {
                    if let Some(parent) = self.nodes.get_mut(&parent_id) {
                        parent.children.push(child_id);
                    }
                }
                None => {
                    self.roots.push(child_id);
                }
            }
            self.mark_transform_dirty(child_id);
        }

        Some(node)
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    /// Direct mutable access to a node's own fields (geometry, material,
    /// physics, interaction). Doesn't go through `mark_transform_dirty`,
    /// so callers that mutate `local_transform` through this instead of
    /// `set_local_transform` won't get world-matrix propagation -- use
    /// `set_local_transform` for that.
    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    /// Removes `id` from its current parent's children (or `roots`, if it
    /// had none) and re-parents it under `parent` (or back to the root
    /// list, if `None`). No-op if `parent` is `id` itself or one of its
    /// own descendants, since that would create a cycle.
    pub fn set_parent(&mut self, id: NodeId, parent: Option<NodeId>) {
        if !self.nodes.contains_key(&id) {
            return;
        }
        if let Some(parent) = parent {
            if parent == id || self.is_descendant_of(parent, id) {
                return;
            }
        }

        let old_parent = self.nodes.get(&id).and_then(|n| n.parent);
        match old_parent {
            Some(old_parent) => {
                if let Some(node) = self.nodes.get_mut(&old_parent) {
                    node.children.retain(|&c| c != id);
                }
            }
            None => self.roots.retain(|&r| r != id),
        }

        if let Some(node) = self.nodes.get_mut(&id) {
            node.parent = parent;
        }
        match parent {
            Some(parent) => {
                if let Some(node) = self.nodes.get_mut(&parent) {
                    node.children.push(id);
                }
            }
            None => self.roots.push(id),
        }

        self.mark_transform_dirty(id);
    }

    fn is_descendant_of(&self, candidate: NodeId, ancestor: NodeId) -> bool {
        let mut current = self.nodes.get(&candidate).and_then(|n| n.parent);
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            current = self.nodes.get(&id).and_then(|n| n.parent);
        }
        false
    }

    pub fn set_local_transform(&mut self, id: NodeId, transform: Transform) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.local_transform = transform;
            self.mark_transform_dirty(id);
        }
    }

    pub fn set_geometry(&mut self, id: NodeId, geometry: Geometry) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.geometry = Some(geometry);
        }
    }

    pub fn set_material(&mut self, id: NodeId, material: Material) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.material = Some(material);
        }
    }

    /// Marks `id`'s `world_matrix` (and every descendant's, since a
    /// parent's world matrix change invalidates all of them) as needing
    /// recomputation on the next `update()`. Stops descending as soon as
    /// it hits a node that's already marked, since that node's own subtree
    /// was necessarily already marked too when it was.
    fn mark_transform_dirty(&mut self, id: NodeId) {
        if !self.dirty_transforms.insert(id) {
            return;
        }
        let children = self
            .nodes
            .get(&id)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        for child in children {
            self.mark_transform_dirty(child);
        }
    }

    /// Recomputes `world_matrix` for every node in `dirty_transforms`,
    /// walking down from each root but only actually descending into
    /// subtrees that need it -- see `dirty_transforms`'s doc comment.
    pub fn update(&mut self) {
        if self.dirty_transforms.is_empty() {
            return;
        }
        for root in self.roots.clone() {
            self.update_world_matrix(root, Mat4::IDENTITY, false);
        }
        self.dirty_transforms.clear();
    }

    fn update_world_matrix(&mut self, id: NodeId, parent_world: Mat4, parent_dirty: bool) {
        let is_dirty = parent_dirty || self.dirty_transforms.contains(&id);
        if !is_dirty {
            return;
        }
        let Some((world, children)) = self.nodes.get_mut(&id).map(|node| {
            node.world_matrix = parent_world * node.local_transform.to_matrix();
            (node.world_matrix, node.children.clone())
        }) else {
            return;
        };
        for child in children {
            self.update_world_matrix(child, world, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_matrix_composes_parent_and_child_translation() {
        let mut scene = Scene::new();
        let parent = scene.create_node("parent");
        let child = scene.create_node("child");
        scene.set_parent(child, Some(parent));

        scene.set_local_transform(
            parent,
            Transform {
                translation: Vec3::new(10.0, 0.0, 0.0),
                ..Default::default()
            },
        );
        scene.set_local_transform(
            child,
            Transform {
                translation: Vec3::new(0.0, 5.0, 0.0),
                ..Default::default()
            },
        );
        scene.update();

        let child_world = scene.node(child).unwrap().world_matrix;
        let world_pos = child_world.transform_point3(Vec3::ZERO);
        assert_eq!(world_pos, Vec3::new(10.0, 5.0, 0.0));
    }

    #[test]
    fn moving_parent_after_update_redirties_child() {
        let mut scene = Scene::new();
        let parent = scene.create_node("parent");
        let child = scene.create_node("child");
        scene.set_parent(child, Some(parent));
        scene.update();
        assert!(scene.dirty_transforms.is_empty());

        scene.set_local_transform(
            parent,
            Transform {
                translation: Vec3::new(1.0, 0.0, 0.0),
                ..Default::default()
            },
        );
        assert!(scene.dirty_transforms.contains(&child));
        scene.update();

        let child_world = scene.node(child).unwrap().world_matrix;
        assert_eq!(
            child_world.transform_point3(Vec3::ZERO),
            Vec3::new(1.0, 0.0, 0.0)
        );
    }

    #[test]
    fn unrelated_root_is_not_recomputed() {
        let mut scene = Scene::new();
        let a = scene.create_node("a");
        let b = scene.create_node("b");
        scene.update();

        scene.set_local_transform(
            a,
            Transform {
                translation: Vec3::new(1.0, 0.0, 0.0),
                ..Default::default()
            },
        );
        assert!(!scene.dirty_transforms.contains(&b));
    }

    #[test]
    fn set_parent_rejects_cycles() {
        let mut scene = Scene::new();
        let a = scene.create_node("a");
        let b = scene.create_node("b");
        scene.set_parent(b, Some(a));

        // a is b's parent; making a a child of its own descendant b must
        // be rejected rather than creating a cycle.
        scene.set_parent(a, Some(b));
        assert_eq!(scene.node(a).unwrap().parent, None);
    }

    #[test]
    fn remove_node_reparents_children() {
        let mut scene = Scene::new();
        let root = scene.create_node("root");
        let child = scene.create_node("child");
        let grand = scene.create_node("grand");
        scene.set_parent(child, Some(root));
        scene.set_parent(grand, Some(child));

        let removed = scene.remove_node(child);
        assert!(removed.is_some());
        assert!(scene.node(child).is_none());
        assert_eq!(scene.node(grand).unwrap().parent, Some(root));
        assert!(scene.node(root).unwrap().children.contains(&grand));
    }
}
