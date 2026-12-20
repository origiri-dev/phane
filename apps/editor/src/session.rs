//! Pure-Rust editor session over [`orie_format::Project`].
//!
//! Owns the editable character tree, undo/redo history, selection by stable
//! [`NodePath`], inspector edits, file persistence, `.orie` export, and
//! in-memory compilation into an [`orie_runtime::File`] for both Edit-mode
//! rendering and live Preview simulation.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use glam::{Affine2, Vec2};
use orie_format::{Kind, Node, Project, ProjectNode, dir, orie_file};
use orie_runtime::File;

const MAX_UNDO_HISTORY: usize = 100;
const UNDO_MERGE_WINDOW: Duration = Duration::from_millis(750);

#[derive(Debug, Clone, PartialEq, Eq)]
enum UndoMergeKey {
    Canvas,
    Transform(NodePath),
    DrawOrder(NodePath),
    SoftBody(NodePath),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorMode {
    Edit,
    Preview,
}

/// Unambiguous address of any node in a [`Project`], even nodes without a string `id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodePath {
    /// Child indices from `project.rig` (`[]` is the root `Character`).
    Rig(Vec<usize>),
    /// Split file index plus child indices from `project.files[file].root`.
    Split { file: usize, indices: Vec<usize> },
}

impl NodePath {
    pub fn root() -> Self {
        Self::Rig(Vec::new())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlinerRow {
    pub path: NodePath,
    pub label: String,
    pub kind: String,
    pub depth: usize,
    pub hidden: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CharacterPropsView {
    pub width: f32,
    pub height: f32,
    pub origin_x: f32,
    pub origin_y: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransformView {
    pub x: f32,
    pub y: f32,
    pub rotation_deg: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub opacity: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoftBodyView {
    pub stiffness: f32,
    pub damping: f32,
    pub iterations: u32,
    pub anchor_stiffness: f32,
    pub gravity_scale: f32,
    pub inertia_scale: f32,
}

/// Snapshot of the currently selected node for the Properties panel.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedInspector {
    pub id: String,
    pub name: String,
    pub type_name: String,
    pub hidden: bool,
    pub locked: bool,
    pub character: Option<CharacterPropsView>,
    pub transform: Option<TransformView>,
    pub sprite_draw_order: Option<i32>,
    pub soft_body: Option<SoftBodyView>,
    pub can_delete: bool,
}

/// Visual geometry extracted from the current `Project` for Edit-mode overlays.
#[derive(Debug, Clone)]
pub struct EditOverlayData {
    pub canvas: Vec2,
    pub origin: Vec2,
    /// World-space line segments for bones: `(start, tip, selected)`.
    pub bones: Vec<(Vec2, Vec2, bool)>,
    /// World-space triangle wireframe edges of the selected sprite, if any.
    pub selected_wireframe: Vec<(Vec2, Vec2)>,
    /// World-space origin point of the selected node, if transformable.
    pub selected_origin: Option<Vec2>,
    /// World-space AABB `(min, max)` of the selected sprite, if any.
    pub selected_bounds: Option<(Vec2, Vec2)>,
}

pub struct EditorSession {
    project: Project,
    project_path: Option<PathBuf>,
    dirty: bool,
    selected: Option<NodePath>,
    mode: EditorMode,
    undo_stack: Vec<Project>,
    redo_stack: Vec<Project>,
    last_merge: Option<(UndoMergeKey, Instant)>,
    status_text: String,
    status_is_error: bool,
    /// Monotonic counter incremented whenever the compiled runtime file needs rebuilding.
    revision: u64,
}

impl EditorSession {
    pub fn new_blank() -> Self {
        let project = Project::new("Untitled", 512.0, 512.0);
        Self {
            project,
            project_path: None,
            dirty: false,
            selected: Some(NodePath::root()),
            mode: EditorMode::Edit,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_merge: None,
            status_text: "New character".into(),
            status_is_error: false,
            revision: 1,
        }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let project = dir::load_project(path)
            .with_context(|| format!("loading character directory {}", path.display()))?;
        let name = project.meta.name.clone();
        Ok(Self {
            project,
            project_path: Some(path.to_path_buf()),
            dirty: false,
            selected: Some(NodePath::root()),
            mode: EditorMode::Edit,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_merge: None,
            status_text: format!("Opened {name}"),
            status_is_error: false,
            revision: 1,
        })
    }

    /// Opens the path passed on the CLI, or falls back to the bundled sample
    /// character when running inside the repository, or a blank character.
    pub fn open_initial(cli_path: Option<&Path>) -> Self {
        if let Some(path) = cli_path {
            match Self::open(path) {
                Ok(session) => return session,
                Err(err) => {
                    let mut blank = Self::new_blank();
                    blank.set_error(format!("{err:#}"));
                    return blank;
                }
            }
        }
        let sample = Path::new("assets/characters/face");
        if sample.join("orie.json").is_file()
            && let Ok(session) = Self::open(sample)
        {
            return session;
        }
        Self::new_blank()
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn project_path(&self) -> Option<&Path> {
        self.project_path.as_deref()
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn mode(&self) -> EditorMode {
        self.mode
    }

    pub fn toggle_mode(&mut self) -> EditorMode {
        self.mode = match self.mode {
            EditorMode::Edit => EditorMode::Preview,
            EditorMode::Preview => EditorMode::Edit,
        };
        self.mode
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn status_text(&self) -> &str {
        &self.status_text
    }

    pub fn status_is_error(&self) -> bool {
        self.status_is_error
    }

    pub fn set_status(&mut self, text: impl Into<String>) {
        self.status_text = text.into();
        self.status_is_error = false;
    }

    pub fn set_error(&mut self, text: impl Into<String>) {
        self.status_text = text.into();
        self.status_is_error = true;
    }

    pub fn window_title(&self) -> String {
        let name = if self.project.meta.name.is_empty() {
            "Untitled"
        } else {
            &self.project.meta.name
        };
        let star = if self.dirty { " *" } else { "" };
        format!("{name}{star} — Orie Editor")
    }

    pub fn canvas_size(&self) -> Vec2 {
        match &self.project.rig.kind {
            Kind::Character(c) => Vec2::new(c.width.max(1.0), c.height.max(1.0)),
            _ => Vec2::splat(512.0),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn record_undo(&mut self) {
        self.last_merge = None;
        self.push_undo_snapshot();
    }

    /// Coalesces rapid continuous edits (such as scrubbing a `NumberInput`) to
    /// the same property into a single undo step so one Undo reverts the whole drag.
    fn record_undo_mergeable(&mut self, key: UndoMergeKey) {
        let now = Instant::now();
        let should_merge = self
            .last_merge
            .as_ref()
            .is_some_and(|(prev, at)| *prev == key && now.duration_since(*at) <= UNDO_MERGE_WINDOW);
        if should_merge && !self.undo_stack.is_empty() {
            self.last_merge = Some((key, now));
            self.redo_stack.clear();
            return;
        }
        self.push_undo_snapshot();
        self.last_merge = Some((key, now));
    }

    fn push_undo_snapshot(&mut self) {
        self.undo_stack.push(self.project.clone());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn mark_mutated(&mut self) {
        self.dirty = true;
        self.revision += 1;
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.last_merge = None;
        self.redo_stack.push(self.project.clone());
        self.project = prev;
        self.clamp_selection();
        self.mark_mutated();
        self.set_status("Undo");
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.last_merge = None;
        self.undo_stack.push(self.project.clone());
        self.project = next;
        self.clamp_selection();
        self.mark_mutated();
        self.set_status("Redo");
        true
    }

    pub fn replace_with_new(&mut self) {
        *self = Self::new_blank();
    }

    pub fn replace_with_open(&mut self, path: &Path) -> Result<()> {
        let opened = Self::open(path)?;
        let next_rev = self.revision + 1;
        *self = opened;
        self.revision = next_rev;
        Ok(())
    }

    pub fn save(&mut self) -> Result<PathBuf> {
        let Some(path) = self.project_path.clone() else {
            bail!("no project directory set; use Save As");
        };
        self.save_as(&path)?;
        Ok(path)
    }

    pub fn save_as(&mut self, path: &Path) -> Result<()> {
        dir::save(&self.project, path)
            .with_context(|| format!("saving character to {}", path.display()))?;
        self.project_path = Some(path.to_path_buf());
        self.dirty = false;
        self.set_status(format!("Saved to {}", path.display()));
        Ok(())
    }

    pub fn export_orie(&mut self, out_path: &Path) -> Result<usize> {
        let document = self
            .project
            .to_document()
            .context("validating character before export")?;
        let bytes = orie_file::write(&document).context("encoding .orie binary")?;
        std::fs::write(out_path, &bytes)
            .with_context(|| format!("writing {}", out_path.display()))?;
        let len = bytes.len();
        self.set_status(format!(
            "Exported {} ({:.1} KB)",
            out_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("character.orie"),
            len as f64 / 1024.0
        ));
        Ok(len)
    }

    /// Compiles the current editable project into a validated runtime [`File`].
    pub fn compile_runtime(&self) -> Result<Arc<File>> {
        let document = self
            .project
            .to_document()
            .context("compiling project to runtime document")?;
        File::from_document(document).context("building runtime character file")
    }

    pub fn node_at(&self, path: &NodePath) -> Option<&ProjectNode> {
        match path {
            NodePath::Rig(indices) => walk_node(&self.project.rig, indices),
            NodePath::Split { file, indices } => {
                walk_node(&self.project.files.get(*file)?.root, indices)
            }
        }
    }

    pub fn node_at_mut(&mut self, path: &NodePath) -> Option<&mut ProjectNode> {
        match path {
            NodePath::Rig(indices) => walk_node_mut(&mut self.project.rig, indices),
            NodePath::Split { file, indices } => {
                walk_node_mut(&mut self.project.files.get_mut(*file)?.root, indices)
            }
        }
    }

    fn clamp_selection(&mut self) {
        if let Some(sel) = &self.selected
            && self.node_at(sel).is_none()
        {
            self.selected = Some(NodePath::root());
        }
    }

    pub fn outliner_rows(&self) -> Vec<OutlinerRow> {
        let mut rows = Vec::new();
        let mut indices = Vec::new();
        push_outliner_rows(&self.project.rig, None, &mut indices, 0, &mut rows);
        for (file_idx, split) in self.project.files.iter().enumerate() {
            indices.clear();
            push_outliner_rows(&split.root, Some(file_idx), &mut indices, 1, &mut rows);
        }
        rows
    }

    pub fn selected_row_index(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.outliner_rows().iter().position(|r| &r.path == sel)
    }

    pub fn select_row(&mut self, row_index: usize) {
        if let Some(row) = self.outliner_rows().into_iter().nth(row_index) {
            self.selected = Some(row.path);
            self.last_merge = None;
        }
    }

    pub fn selected_inspector(&self) -> Option<SelectedInspector> {
        let path = self.selected.as_ref()?;
        let node = self.node_at(path)?;
        let character = match &node.kind {
            Kind::Character(c) => Some(CharacterPropsView {
                width: c.width,
                height: c.height,
                origin_x: c.origin_x,
                origin_y: c.origin_y,
            }),
            _ => None,
        };
        let transform = node.kind.node().map(|n| TransformView {
            x: n.x,
            y: n.y,
            rotation_deg: n.rotation.to_degrees(),
            scale_x: n.scale_x,
            scale_y: n.scale_y,
            opacity: n.opacity,
        });
        let sprite_draw_order = match &node.kind {
            Kind::Sprite(s) => Some(s.draw_order),
            _ => None,
        };
        let soft_body = match &node.kind {
            Kind::SoftBody(b) => Some(SoftBodyView {
                stiffness: b.stiffness,
                damping: b.damping,
                iterations: b.iterations,
                anchor_stiffness: b.anchor_stiffness,
                gravity_scale: b.gravity_scale,
                inertia_scale: b.inertia_scale,
            }),
            _ => None,
        };
        let can_delete = !matches!(path, NodePath::Rig(v) if v.is_empty());
        Some(SelectedInspector {
            id: node.id.clone(),
            name: node.name.clone(),
            type_name: node.type_name().to_string(),
            hidden: node.hidden,
            locked: node.locked,
            character,
            transform,
            sprite_draw_order,
            soft_body,
            can_delete,
        })
    }

    pub fn set_selected_name(&mut self, name: String) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self.node_at(&path).is_none_or(|n| n.name == name) {
            return false;
        }
        self.record_undo();
        if let Some(node) = self.node_at_mut(&path) {
            node.name = name;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_flags(&mut self, hidden: bool, locked: bool) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        if self
            .node_at(&path)
            .is_none_or(|n| n.hidden == hidden && n.locked == locked)
        {
            return false;
        }
        self.record_undo();
        if let Some(node) = self.node_at_mut(&path) {
            node.hidden = hidden;
            node.locked = locked;
        }
        self.mark_mutated();
        true
    }

    pub fn set_character_canvas(
        &mut self,
        width: f32,
        height: f32,
        origin_x: f32,
        origin_y: f32,
    ) -> bool {
        let width = width.clamp(16.0, 8192.0);
        let height = height.clamp(16.0, 8192.0);
        let origin_x = origin_x.clamp(0.0, 1.0);
        let origin_y = origin_y.clamp(0.0, 1.0);
        let unchanged = matches!(
            &self.project.rig.kind,
            Kind::Character(c)
                if (c.width - width).abs() < 1e-4
                    && (c.height - height).abs() < 1e-4
                    && (c.origin_x - origin_x).abs() < 1e-4
                    && (c.origin_y - origin_y).abs() < 1e-4
        );
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::Canvas);
        if let Kind::Character(c) = &mut self.project.rig.kind {
            c.width = width;
            c.height = height;
            c.origin_x = origin_x;
            c.origin_y = origin_y;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_transform(
        &mut self,
        x: f32,
        y: f32,
        rotation_deg: f32,
        scale_x: f32,
        scale_y: f32,
        opacity: f32,
    ) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let rotation = rotation_deg.to_radians();
        let opacity = opacity.clamp(0.0, 1.0);
        let unchanged = self
            .node_at(&path)
            .and_then(|n| n.kind.node())
            .is_none_or(|p| {
                (p.x - x).abs() < 1e-4
                    && (p.y - y).abs() < 1e-4
                    && (p.rotation - rotation).abs() < 1e-4
                    && (p.scale_x - scale_x).abs() < 1e-4
                    && (p.scale_y - scale_y).abs() < 1e-4
                    && (p.opacity - opacity).abs() < 1e-4
            });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::Transform(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Some(props) = node_props_mut(&mut node.kind)
        {
            props.x = x;
            props.y = y;
            props.rotation = rotation;
            props.scale_x = scale_x;
            props.scale_y = scale_y;
            props.opacity = opacity;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_sprite_draw_order(&mut self, draw_order: i32) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let unchanged = self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::Sprite(s) => s.draw_order == draw_order,
            _ => true,
        });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::DrawOrder(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Sprite(s) = &mut node.kind
        {
            s.draw_order = draw_order;
        }
        self.mark_mutated();
        true
    }

    pub fn set_selected_soft_body(
        &mut self,
        stiffness: f32,
        damping: f32,
        iterations: u32,
        anchor_stiffness: f32,
        gravity_scale: f32,
        inertia_scale: f32,
    ) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let iterations = iterations.clamp(1, 64);
        let unchanged = self.node_at(&path).is_none_or(|n| match &n.kind {
            Kind::SoftBody(b) => {
                (b.stiffness - stiffness).abs() < 1e-4
                    && (b.damping - damping).abs() < 1e-4
                    && b.iterations == iterations
                    && (b.anchor_stiffness - anchor_stiffness).abs() < 1e-4
                    && (b.gravity_scale - gravity_scale).abs() < 1e-4
                    && (b.inertia_scale - inertia_scale).abs() < 1e-4
            }
            _ => true,
        });
        if unchanged {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::SoftBody(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::SoftBody(b) = &mut node.kind
        {
            b.stiffness = stiffness;
            b.damping = damping;
            b.iterations = iterations;
            b.anchor_stiffness = anchor_stiffness;
            b.gravity_scale = gravity_scale;
            b.inertia_scale = inertia_scale;
        }
        self.mark_mutated();
        true
    }

    /// Adds a new `Node` under the selected transformable container (or under the
    /// root `Character` if the selection cannot parent a `Node`), and selects it.
    pub fn add_node(&mut self) -> NodePath {
        self.record_undo();
        let target_parent = match &self.selected {
            Some(path @ NodePath::Rig(_))
                if self.node_at(path).is_some_and(|n| {
                    matches!(
                        n.kind,
                        Kind::Character(_) | Kind::Node(_) | Kind::Sprite(_) | Kind::Bone(_)
                    )
                }) =>
            {
                path.clone()
            }
            _ => NodePath::root(),
        };
        let id = self.project.generate_id("node");
        let child = ProjectNode::new(&id, &id, Kind::Node(Node::default()));
        let NodePath::Rig(mut indices) = target_parent else {
            unreachable!("target_parent is always in Rig");
        };
        let parent = walk_node_mut(&mut self.project.rig, &indices).expect("valid rig parent");
        let new_index = parent.children.len();
        parent.children.push(child);
        indices.push(new_index);
        let new_path = NodePath::Rig(indices);
        self.selected = Some(new_path.clone());
        self.mark_mutated();
        self.set_status(format!("Added node `{id}`"));
        new_path
    }

    /// Deletes the currently selected node (unless it is the root `Character`).
    pub fn delete_selected(&mut self) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        match path {
            NodePath::Rig(indices) => {
                let Some((&last, parent_indices)) = indices.split_last() else {
                    return false; // never delete root Character
                };
                self.record_undo();
                let parent = walk_node_mut(&mut self.project.rig, parent_indices)
                    .expect("parent exists");
                let removed = parent.children.remove(last);
                self.selected = Some(NodePath::Rig(parent_indices.to_vec()));
                self.mark_mutated();
                self.set_status(format!("Deleted {}", display_label(&removed)));
                true
            }
            NodePath::Split { file, indices } => {
                if indices.is_empty() {
                    if file >= self.project.files.len() {
                        return false;
                    }
                    self.record_undo();
                    let removed = self.project.files.remove(file);
                    self.selected = Some(NodePath::root());
                    self.mark_mutated();
                    self.set_status(format!("Removed {}", removed.path));
                    true
                } else {
                    let Some((&last, parent_indices)) = indices.split_last() else {
                        return false;
                    };
                    self.record_undo();
                    let parent =
                        walk_node_mut(&mut self.project.files[file].root, parent_indices)
                            .expect("parent exists");
                    let removed = parent.children.remove(last);
                    self.selected = Some(NodePath::Split {
                        file,
                        indices: parent_indices.to_vec(),
                    });
                    self.mark_mutated();
                    self.set_status(format!("Deleted {}", display_label(&removed)));
                    true
                }
            }
        }
    }

    /// Computes Edit-mode overlay geometry (canvas bounds, bones, selected
    /// sprite wireframe, selected node origin) from the current setup pose.
    pub fn edit_overlay(&self) -> EditOverlayData {
        let (canvas, origin) = match &self.project.rig.kind {
            Kind::Character(c) => (
                Vec2::new(c.width.max(1.0), c.height.max(1.0)),
                Vec2::new(c.origin_x, c.origin_y),
            ),
            _ => (Vec2::splat(512.0), Vec2::new(0.5, 1.0)),
        };

        let mut data = EditOverlayData {
            canvas,
            origin,
            bones: Vec::new(),
            selected_wireframe: Vec::new(),
            selected_origin: None,
            selected_bounds: None,
        };
        let mut path = Vec::new();
        collect_overlay(
            &self.project.rig,
            Affine2::IDENTITY,
            &mut path,
            self.selected.as_ref(),
            &mut data,
        );
        data
    }
}

fn collect_overlay(
    node: &ProjectNode,
    parent_world: Affine2,
    path: &mut Vec<usize>,
    selected: Option<&NodePath>,
    out: &mut EditOverlayData,
) {
    let world = match node.kind.node() {
        Some(p) => {
            parent_world
                * Affine2::from_scale_angle_translation(
                    Vec2::new(p.scale_x, p.scale_y),
                    p.rotation,
                    Vec2::new(p.x, p.y),
                )
        }
        None => parent_world,
    };

    let is_selected = matches!(selected, Some(NodePath::Rig(sel)) if sel == path);
    if is_selected && node.kind.node().is_some() {
        out.selected_origin = Some(world.translation);
    }

    match &node.kind {
        Kind::Bone(bone) => {
            let start = world.translation;
            let tip = world.transform_point2(Vec2::new(bone.length, 0.0));
            out.bones.push((start, tip, is_selected));
        }
        Kind::Sprite(_) if is_selected => {
            if let (Some(pos_acc), Some(tri_acc)) = (
                node.get_accessor(orie_format::Sprite::KEY_POSITIONS),
                node.get_accessor(orie_format::Sprite::KEY_TRIANGLES),
            ) {
                let pts: Vec<Vec2> = pos_acc
                    .as_vec2()
                    .into_iter()
                    .map(|p| world.transform_point2(p))
                    .collect();
                if let Some(&first) = pts.first() {
                    let (mut min_p, mut max_p) = (first, first);
                    for &p in &pts[1..] {
                        min_p = min_p.min(p);
                        max_p = max_p.max(p);
                    }
                    out.selected_bounds = Some((min_p, max_p));
                }
                for tri in tri_acc.as_indices().as_chunks::<3>().0 {
                    let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
                    if a < pts.len() && b < pts.len() && c < pts.len() {
                        out.selected_wireframe.push((pts[a], pts[b]));
                        out.selected_wireframe.push((pts[b], pts[c]));
                        out.selected_wireframe.push((pts[c], pts[a]));
                    }
                }
            }
        }
        _ => {}
    }

    for (i, child) in node.children.iter().enumerate() {
        path.push(i);
        collect_overlay(child, world, path, selected, out);
        path.pop();
    }
}

fn node_props_mut(kind: &mut Kind) -> Option<&mut orie_format::NodeProps> {
    match kind {
        Kind::Node(n) => Some(&mut n.node),
        Kind::Bone(b) => Some(&mut b.node),
        Kind::Sprite(s) => Some(&mut s.node),
        _ => None,
    }
}

fn walk_node<'a>(mut node: &'a ProjectNode, indices: &[usize]) -> Option<&'a ProjectNode> {
    for &i in indices {
        node = node.children.get(i)?;
    }
    Some(node)
}

fn walk_node_mut<'a>(
    mut node: &'a mut ProjectNode,
    indices: &[usize],
) -> Option<&'a mut ProjectNode> {
    for &i in indices {
        node = node.children.get_mut(i)?;
    }
    Some(node)
}

fn display_label(node: &ProjectNode) -> String {
    if !node.name.is_empty() {
        node.name.clone()
    } else if !node.id.is_empty() {
        node.id.clone()
    } else {
        node.type_name().to_string()
    }
}

fn push_outliner_rows(
    node: &ProjectNode,
    split_file: Option<usize>,
    indices: &mut Vec<usize>,
    depth: usize,
    out: &mut Vec<OutlinerRow>,
) {
    let path = match split_file {
        None => NodePath::Rig(indices.clone()),
        Some(file) => NodePath::Split {
            file,
            indices: indices.clone(),
        },
    };
    out.push(OutlinerRow {
        path,
        label: display_label(node),
        kind: node.type_name().to_string(),
        depth,
        hidden: node.hidden,
        locked: node.locked,
    });
    for (i, child) in node.children.iter().enumerate() {
        indices.push(i);
        push_outliner_rows(child, split_file, indices, depth + 1, out);
        indices.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dir(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/characters")
            .join(name)
    }

    #[test]
    fn open_face_edit_undo_redo_save_and_export() {
        let mut session = EditorSession::open(&sample_dir("face")).unwrap();
        assert!(!session.dirty());
        assert!(session.compile_runtime().is_ok());

        let rows = session.outliner_rows();
        assert!(rows.len() > 20, "face has a rich hierarchy");
        assert_eq!(rows[0].kind, "Character");

        // Select the body sprite and edit its transform.
        let body_row = rows
            .iter()
            .position(|r| r.kind == "Sprite" && r.label == "body")
            .expect("body sprite in outliner");
        session.select_row(body_row);
        let before = session.selected_inspector().unwrap();
        assert!(before.transform.is_some());
        assert!(session.edit_overlay().selected_wireframe.len() > 10);

        assert!(session.set_selected_transform(12.0, -8.0, 15.0, 1.1, 0.9, 0.8));
        assert!(session.dirty());
        assert!(session.can_undo());
        let after = session.selected_inspector().unwrap();
        assert!((after.transform.unwrap().x - 12.0).abs() < 1e-4);

        // Undo restores the exact previous transform.
        assert!(session.undo());
        assert!(session.can_redo());
        assert_eq!(
            session.selected_inspector().unwrap().transform.unwrap().x,
            before.transform.unwrap().x
        );

        // Redo reapplies it.
        assert!(session.redo());
        assert!((session.selected_inspector().unwrap().transform.unwrap().x - 12.0).abs() < 1e-4);

        // Save to a temp directory and export `.orie`.
        let tmp = std::env::temp_dir().join("orie-editor-session-face");
        let _ = std::fs::remove_dir_all(&tmp);
        session.save_as(&tmp).unwrap();
        assert!(!session.dirty());

        let orie_out = tmp.join("face.orie");
        let bytes = session.export_orie(&orie_out).unwrap();
        assert!(bytes > 1024);
        assert!(orie_runtime::File::load(&std::fs::read(&orie_out).unwrap()).is_ok());
    }

    #[test]
    fn add_and_delete_node_with_undo() {
        let mut session = EditorSession::new_blank();
        let initial_count = session.outliner_rows().len();
        session.add_node();
        assert_eq!(session.outliner_rows().len(), initial_count + 1);
        assert!(session.delete_selected());
        assert_eq!(session.outliner_rows().len(), initial_count);
        assert!(session.undo());
        assert_eq!(session.outliner_rows().len(), initial_count + 1);
    }

    #[test]
    fn continuous_transform_edits_coalesce_into_one_undo_step() {
        let mut session = EditorSession::new_blank();
        session.add_node();
        for step in 1..=20 {
            assert!(session.set_selected_transform(step as f32, 0.0, 0.0, 1.0, 1.0, 1.0));
        }
        assert_eq!(session.selected_inspector().unwrap().transform.unwrap().x, 20.0);

        // One undo reverts the entire continuous scrub back to 0.0.
        assert!(session.undo());
        assert_eq!(session.selected_inspector().unwrap().transform.unwrap().x, 0.0);

        // One redo reapplies the final scrubbed value 20.0.
        assert!(session.redo());
        assert_eq!(session.selected_inspector().unwrap().transform.unwrap().x, 20.0);
    }
}
