//! Changing the shape of the selected object by what it is made of: the
//! points, edges and faces of a sprite's mesh; the anchors, handles and
//! segments of a vector path.
//!
//! What is selected is always a set of points. Dragging moves them where they
//! are shown, animated or not; with deforming on, into a deform key.

use std::collections::BTreeSet;

use laminis_render::Path;

use super::paths::{self, ContourPoints, Edit, Mix};
use super::*;

/// How near to something on screen a press takes hold of it, in pixels.
const REACH: f32 = 10.0;

/// What of a mesh a press takes hold of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Element {
    #[default]
    Point,
    Edge,
    Face,
}

impl Element {
    /// How many points one has.
    fn points(self) -> usize {
        match self {
            Self::Point => 1,
            Self::Edge => 2,
            Self::Face => 3,
        }
    }
}

#[derive(Default)]
pub(super) struct Reshape {
    pub element: Element,
    /// The object the points are of.
    of: Option<NodePath>,
    points: BTreeSet<usize>,
    drag: Option<Drag>,
}

struct Drag {
    /// Where it began, in the object's space.
    start: Vec2,
    /// The points that move with it and where they were.
    moves: Vec<(usize, Vec2)>,
    handle: Option<HandleDrag>,
}

struct HandleDrag {
    anchor: Vec2,
    /// The other handle, if in line with this one, and its length.
    opposite: Option<(usize, f32)>,
}

/// A vector path as the viewport shows it, in character pixels.
#[derive(Debug, Clone, Default)]
pub struct OutlineView {
    pub path: Path,
    /// Each anchor and whether it is selected.
    pub anchors: Vec<(Vec2, bool)>,
    /// The selected anchors' handles, with their anchors.
    pub handles: Vec<(Vec2, Vec2)>,
}

/// The drawn object being edited: its path in the rig, its points in its own
/// space as they are shown, and the way from there to character pixels.
struct Active<'a> {
    rig_path: Vec<usize>,
    node: &'a ProjectNode,
    points: Vec<Vec2>,
    world: Affine2,
}

/// The accessor of the points a drawn object is made of.
pub(super) fn points_key(kind: &Kind) -> Option<u32> {
    match kind {
        Kind::Sprite(_) => Some(Sprite::KEY_POSITIONS),
        Kind::Shape(_) => Some(Shape::KEY_POINTS),
        _ => None,
    }
}

/// A shape's path at rest, in its own space.
pub(super) fn shape_path(node: &ProjectNode) -> Option<Path> {
    matches!(node.kind, Kind::Shape(_)).then(|| node.get_path())?
}

fn transformed(path: &Path, transform: Affine2) -> Path {
    let mut path = path.clone();
    for point in path.points_mut() {
        *point = transform.transform_point2(*point);
    }
    path
}

fn triangles(node: &ProjectNode) -> Vec<[usize; 3]> {
    let indices = node.get_accessor(Sprite::KEY_TRIANGLES).map(|a| a.as_indices());
    let indices = indices.unwrap_or_default();
    let (triangles, _) = indices.as_chunks::<3>();
    triangles.iter().map(|t| t.map(|i| i as usize)).collect()
}

impl EditorSession {
    /// The rig path of the drawn object being edited: the selected one, or
    /// the one the selected part (skin, clip mask, ...) belongs to.
    pub(super) fn active_drawn_rig_path(&self) -> Option<Vec<usize>> {
        let NodePath::Rig(indices) = self.selected.as_ref()? else {
            return None;
        };
        let drawn = |path: &[usize]| {
            walk_node(&self.project.rig, path).is_some_and(|n| n.kind.draw().is_some())
        };
        let node = walk_node(&self.project.rig, indices)?;
        if drawn(indices) {
            return Some(indices.clone());
        }
        let (_, parent) = indices.split_last()?;
        (node.kind.node().is_none() && drawn(parent)).then(|| parent.to_vec())
    }

    fn active(&self) -> Option<Active<'_>> {
        let rig_path = self.active_drawn_rig_path()?;
        let node = walk_node(&self.project.rig, &rig_path)?;
        let mut points = node.get_accessor(points_key(&node.kind)?)?.as_vec2();
        for (point, offset) in points.iter_mut().zip(self.shown_offsets(node)) {
            *point += offset;
        }
        Some(Active {
            world: self.world_transform_of_rig_path(&rig_path),
            rig_path,
            node,
            points,
        })
    }

    /// How far the active animation has moved each point of an object now.
    pub(super) fn shown_offsets(&self, node: &ProjectNode) -> Vec<Vec2> {
        let count = points_key(&node.kind)
            .and_then(|key| node.get_accessor(key))
            .map_or(0, |a| a.count as usize);
        match self.active_curves() {
            Some(curves) => curves.deform(&node.id, count, self.playhead()),
            None => vec![Vec2::ZERO; count],
        }
    }

    pub fn element(&self) -> Element {
        self.reshape.element
    }

    pub fn set_element(&mut self, element: Element) {
        self.reshape.element = element;
        self.clear_points();
    }

    /// Whether the object being reshaped is a mesh, of which one chooses the
    /// kind of element.
    pub fn reshapes_mesh(&self) -> bool {
        self.active().is_some_and(|a| matches!(a.node.kind, Kind::Sprite(_)))
    }

    /// The selected points of the active object.
    pub fn selected_points(&self) -> BTreeSet<usize> {
        let Some(active) = self.active() else {
            return BTreeSet::new();
        };
        if self.reshape.of != Some(NodePath::Rig(active.rig_path)) {
            return BTreeSet::new();
        }
        let count = active.points.len();
        self.reshape.points.iter().copied().filter(|p| *p < count).collect()
    }

    fn select_points(&mut self, points: BTreeSet<usize>) {
        self.reshape.of = self.active_drawn_rig_path().map(NodePath::Rig);
        self.reshape.points = points;
    }

    /// Whether there were any.
    pub fn clear_points(&mut self) -> bool {
        self.reshape.drag = None;
        !std::mem::take(&mut self.reshape.points).is_empty()
    }

    // ----- the pointer ------------------------------------------------------

    /// Takes hold of what is under the pointer. False if there is nothing.
    pub fn press_points(&mut self, at: Vec2, zoom: f32, toggle: bool) -> bool {
        let reach = REACH / zoom.max(0.1);
        let selected = self.selected_points();
        let Some(active) = self.active() else {
            return false;
        };
        let local = active.world.inverse().transform_point2(at);
        let shown: Vec<Vec2> = active
            .points
            .iter()
            .map(|p| active.world.transform_point2(*p))
            .collect();

        if let Some(path) = shape_path(active.node) {
            let contours = paths::contours(&path);
            // A selected anchor's handles are over everything else.
            let handles = contours.iter().flat_map(|c| &c.anchors).flat_map(|a| {
                let [before, after] = a.handles(&active.points);
                let shows = selected.contains(&a.at);
                [(before, after), (after, before)]
                    .into_iter()
                    .filter_map(move |(this, other)| Some((a, this.filter(|_| shows)?, other)))
            });
            let near = |p: usize| shown[p].distance(at);
            let handle = handles
                .filter(|(_, this, _)| near(*this) <= reach)
                .min_by(|a, b| near(a.1).total_cmp(&near(b.1)));
            if let Some((anchor, this, other)) = handle {
                let center = active.points[anchor.at];
                let opposite = other
                    .filter(|_| anchor.is_smooth(&active.points))
                    .map(|o| (o, active.points[o].distance(center)));
                self.reshape.drag = Some(Drag {
                    start: local,
                    moves: vec![(this, active.points[this])],
                    handle: Some(HandleDrag {
                        anchor: center,
                        opposite,
                    }),
                });
                return true;
            }
        }

        let hit = match shape_path(active.node) {
            Some(path) => {
                let contours = paths::contours(&path);
                match nearest_anchor(&contours, &shown, at, reach) {
                    Some(anchor) => Some(vec![contours[anchor.0].anchors[anchor.1].at]),
                    None => nearest_segment(&contours, &shown, at, reach).map(|(c, (a, b), _)| {
                        [a, b].map(|n| contours[c].anchors[n].at).to_vec()
                    }),
                }
            }
            None => self.element_at(&triangles(active.node), &shown, at, reach),
        };
        let Some(hit) = hit else { return false };

        let held = hit.iter().all(|p| selected.contains(p));
        let next = match (toggle, held) {
            (true, true) => &selected - &hit.into_iter().collect(),
            (true, false) => selected.into_iter().chain(hit).collect(),
            (false, true) => selected,
            (false, false) => hit.into_iter().collect(),
        };
        self.select_points(next);
        self.hold_selected(local);
        true
    }

    fn element_at(
        &self,
        triangles: &[[usize; 3]],
        shown: &[Vec2],
        at: Vec2,
        reach: f32,
    ) -> Option<Vec<usize>> {
        let nearest = |all: &mut dyn Iterator<Item = (f32, Vec<usize>)>| {
            all.filter(|(distance, _)| *distance <= reach)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, points)| points)
        };
        match self.reshape.element {
            Element::Point => nearest(&mut shown.iter().map(|p| p.distance(at)).zip(0..).map(
                |(distance, point)| (distance, vec![point]),
            )),
            Element::Edge => nearest(&mut edges(triangles).map(|[a, b]| {
                let distance = point_to_segment_distance(at, shown[a], shown[b]);
                (distance, vec![a, b])
            })),
            // The last one drawn is on top.
            Element::Face => triangles
                .iter()
                .rev()
                .find(|[a, b, c]| point_in_triangle(at, shown[*a], shown[*b], shown[*c]))
                .map(|t| t.to_vec()),
        }
    }

    fn hold_selected(&mut self, start: Vec2) {
        let selected = self.selected_points();
        let Some(active) = self.active() else { return };
        let moving: BTreeSet<usize> = match shape_path(active.node) {
            // Handles go where their anchor goes.
            Some(path) => paths::contours(&path)
                .iter()
                .flat_map(|c| &c.anchors)
                .filter(|a| selected.contains(&a.at))
                .flat_map(|a| a.all())
                .collect(),
            None => selected,
        };
        let moves = moving.into_iter().map(|p| (p, active.points[p])).collect();
        self.reshape.drag = Some(Drag {
            start,
            moves,
            handle: None,
        });
    }

    /// Moves what is held to where the pointer is now. `free` lets go of a
    /// handle's opposite one.
    pub fn drag_points(&mut self, at: Vec2, free: bool) -> bool {
        let (Some(active), Some(drag)) = (self.active(), &self.reshape.drag) else {
            return false;
        };
        let local = active.world.inverse().transform_point2(at);
        let delta = local - drag.start;
        let mut targets: Vec<_> = drag.moves.iter().map(|&(p, from)| (p, from + delta)).collect();
        if let Some(HandleDrag { anchor, opposite }) = &drag.handle
            && let (Some((opposite, length)), false) = (opposite, free)
            && let Some(along) = (targets[0].1 - *anchor).try_normalize()
        {
            targets.push((*opposite, *anchor - along * *length));
        }
        self.place_points(&targets)
    }

    /// Selects the points in a rectangle, given by two corners in character
    /// pixels.
    pub fn select_points_in(&mut self, a: Vec2, b: Vec2, add: bool) {
        let (min, max) = (a.min(b), a.max(b));
        let Some(active) = self.active() else { return };
        let candidates: Vec<usize> = match shape_path(active.node) {
            Some(path) => {
                let contours = paths::contours(&path);
                contours.iter().flat_map(|c| &c.anchors).map(|a| a.at).collect()
            }
            None => (0..active.points.len()).collect(),
        };
        let inside = candidates.into_iter().filter(|point| {
            let p = active.world.transform_point2(active.points[*point]);
            p.cmpge(min).all() && p.cmple(max).all()
        });
        let mut points: BTreeSet<usize> = inside.collect();
        if add {
            points.extend(self.selected_points());
        }
        self.select_points(points);
    }

    /// Puts points of the active object at places in its own space, as they
    /// are shown. A drag is one undo step.
    fn place_points(&mut self, targets: &[(usize, Vec2)]) -> bool {
        let Some(active) = self.active() else {
            return false;
        };
        if active.node.locked || targets.is_empty() {
            return false;
        }
        let moved: Vec<(usize, Vec2)> = targets
            .iter()
            .map(|&(point, to)| (point, to - active.points[point]))
            .filter(|(_, by)| by.length_squared() > 1e-10)
            .collect();
        if moved.is_empty() {
            return false;
        }
        let rig_path = active.rig_path;
        self.record_undo_of_gesture();
        if self.records_deforms() {
            return self.key_deform(|offsets| {
                for (point, by) in moved {
                    offsets[point] += by;
                }
            });
        }
        if let Some(node) = walk_node_mut(&mut self.project.rig, &rig_path)
            && let Some(key) = points_key(&node.kind)
            && let Some(accessor) = node.get_accessor(key)
        {
            let file = accessor.file.clone();
            let mut points = accessor.as_vec2();
            for (point, by) in moved {
                points[point] += by;
            }
            node.set_accessor(key, AccessorData::from_vec2(file, &points));
        }
        self.mark_mutated();
        true
    }

    // ----- what there is of them --------------------------------------------

    /// On an anchor, changes between corner and smooth; on a segment, adds an
    /// anchor there.
    pub fn double_click_points(&mut self, at: Vec2, zoom: f32) -> bool {
        let reach = REACH / zoom.max(0.1);
        let Some(active) = self.active() else {
            return false;
        };
        let Some(path) = shape_path(active.node).filter(|_| !active.node.locked) else {
            return false;
        };
        let shown = transformed(&path_with(&path, &active.points), active.world);
        let contours = paths::contours(&path);
        if let Some((c, n)) = nearest_anchor(&contours, shown.points(), at, reach) {
            let anchor = &contours[c].anchors[n];
            let smooth = anchor.handles(path.points()) == [None, None];
            return self.edit_outline(|edit| edit.set_smooth(c, n, smooth), Some((c, n)));
        }
        let Some((c, segment, t)) = nearest_segment(&contours, shown.points(), at, reach) else {
            return false;
        };
        self.edit_outline(|edit| edit.split(c, segment, t), Some((c, segment.0 + 1)))
    }

    /// Takes the selected elements away: anchors of a path; of a mesh, the
    /// faces that use them, and the points nothing uses any more.
    pub fn delete_points(&mut self) -> bool {
        let selected = self.selected_points();
        let Some(active) = self.active() else {
            return false;
        };
        if selected.is_empty() || active.node.locked {
            return false;
        }
        if let Some(path) = shape_path(active.node) {
            let contours = paths::contours(&path);
            let gone = |c: usize, n: usize| selected.contains(&contours[c].anchors[n].at);
            let remains = contours
                .iter()
                .enumerate()
                .any(|(c, of)| (0..of.anchors.len()).filter(|n| !gone(c, *n)).count() > 1);
            if !remains {
                self.set_error("A path needs two points; delete the shape instead");
                return false;
            }
            return self.edit_outline(|edit| edit.remove(gone), None);
        }
        self.delete_mesh_elements(&selected)
    }

    fn delete_mesh_elements(&mut self, selected: &BTreeSet<usize>) -> bool {
        let Some(Active { rig_path, node, .. }) = self.active() else {
            return false;
        };
        let (positions, uvs) = (Sprite::KEY_POSITIONS, Sprite::KEY_UVS);
        let arrays = [positions, uvs].map(|key| node.get_accessor(key).map(|a| a.as_vec2()));
        let [Some(old_positions), Some(old_uvs)] = arrays else {
            return false;
        };
        let needed = self.reshape.element.points();
        let left: Vec<[usize; 3]> = triangles(node)
            .into_iter()
            .filter(|t| t.iter().filter(|p| selected.contains(p)).count() < needed)
            .collect();
        if left.is_empty() {
            self.set_error("A mesh needs a face; delete the sprite instead");
            return false;
        }
        let used: BTreeSet<usize> = left.iter().flatten().copied().collect();
        let kept: Vec<usize> = used.into_iter().collect();
        let place = |old: usize| kept.binary_search(&old).unwrap_or(0) as u32;
        let indices: Vec<u32> = left.iter().flatten().map(|p| place(*p)).collect();
        let mixes: Vec<Mix> = kept.iter().map(|p| Mix::only(*p)).collect();
        let take = |old: &[Vec2]| kept.iter().map(|p| old[*p]).collect::<Vec<_>>();
        let (new_positions, new_uvs) = (take(&old_positions), take(&old_uvs));

        self.record_undo();
        if let Some(node) = walk_node_mut(&mut self.project.rig, &rig_path) {
            let file = timeline::points_bin_file(node);
            node.set_accessor(positions, AccessorData::from_vec2(&file, &new_positions));
            node.set_accessor(uvs, AccessorData::from_vec2(&file, &new_uvs));
            let triangles = match u16::try_from(kept.len()) {
                Ok(_) => {
                    let small: Vec<u16> = indices.iter().map(|i| *i as u16).collect();
                    AccessorData::from_u16(&file, &small)
                }
                Err(_) => AccessorData::from_u32(&file, &indices),
            };
            node.set_accessor(Sprite::KEY_TRIANGLES, triangles);
        }
        self.carry_over(&rig_path, &mixes);
        self.clear_points();
        self.mark_mutated();
        true
    }

    /// Edits the active shape's path as one undo step and selects an anchor of
    /// the new one.
    pub(super) fn edit_outline(
        &mut self,
        change: impl FnOnce(&mut Edit<'_>),
        select: Option<(usize, usize)>,
    ) -> bool {
        self.record_undo_of_gesture();
        let changed = self.change_outline(change);
        let selected = select.and_then(|(contour, anchor)| {
            let path = shape_path(self.active()?.node)?;
            Some(paths::contours(&path).get(contour)?.anchors.get(anchor)?.at)
        });
        self.select_points(selected.into_iter().collect());
        self.reshape.drag = None;
        changed
    }

    /// Changes the active shape's path, and what is stored per point with it.
    pub(super) fn change_outline(&mut self, change: impl FnOnce(&mut Edit<'_>)) -> bool {
        let Some(Active { rig_path, node, .. }) = self.active() else {
            return false;
        };
        let Some(path) = shape_path(node) else {
            return false;
        };
        let mut edit = Edit::new(&path);
        change(&mut edit);
        let (path, mixes) = edit.finish();
        if let Some(node) = walk_node_mut(&mut self.project.rig, &rig_path) {
            let file = timeline::points_bin_file(node);
            node.set_path(&file, &path);
        }
        self.carry_over(&rig_path, &mixes);
        self.mark_mutated();
        true
    }

    /// Gives an object's new points what its old ones had: their part in
    /// deform keys, bone and pin weights.
    fn carry_over(&mut self, rig_path: &[usize], mixes: &[Mix]) {
        let Some(node) = walk_node_mut(&mut self.project.rig, rig_path) else {
            return;
        };
        let id = node.id.clone();
        for child in &mut node.children {
            match child.kind {
                Kind::Skin(_) => carry_skin(child, mixes),
                Kind::SoftBody(_) => {
                    if let Some(pins) = child.get_accessor(SoftBody::KEY_PIN_WEIGHTS) {
                        let old = pins.as_f32();
                        let mixed = |m: &Mix| m.shares.iter().map(|(p, share)| old[*p] * share).sum();
                        let new: Vec<f32> = mixes.iter().map(mixed).collect();
                        let data = AccessorData::from_f32(pins.file.clone(), &new);
                        child.set_accessor(SoftBody::KEY_PIN_WEIGHTS, data);
                    }
                }
                _ => {}
            }
        }
        timeline::map_deform_tracks(&mut self.project, &id, |old| {
            mixes.iter().map(|m| m.of(old)).collect()
        });
    }

    /// A drag between these two is one undo step, however long it takes.
    pub fn begin_gesture(&mut self) {
        self.gesture = Some(false);
    }

    pub fn end_gesture(&mut self) {
        self.gesture = None;
        self.reshape.drag = None;
    }

    pub(super) fn record_undo_of_gesture(&mut self) {
        if self.gesture != Some(true) {
            self.record_undo();
        }
        if self.gesture.is_some() {
            self.gesture = Some(true);
        }
    }

    /// The active shape as the viewport shows it.
    pub(super) fn outline_view(&self) -> Option<OutlineView> {
        let active = self.active()?;
        let path = shape_path(active.node)?;
        let selected = self.selected_points();
        let shown = transformed(&path_with(&path, &active.points), active.world);
        let points = shown.points();
        let mut view = OutlineView::default();
        for anchor in paths::contours(&path).iter().flat_map(|c| &c.anchors) {
            let is_selected = selected.contains(&anchor.at);
            view.anchors.push((points[anchor.at], is_selected));
            if is_selected {
                let handles = anchor.handles(points).into_iter().flatten();
                view.handles.extend(handles.map(|h| (points[anchor.at], points[h])));
            }
        }
        view.path = shown;
        Some(view)
    }

    /// The selected edges and faces of the active mesh, by their points.
    pub(super) fn selected_elements(&self) -> (Vec<[usize; 2]>, Vec<[usize; 3]>) {
        let selected = self.selected_points();
        let Some(active) = self.active().filter(|_| !selected.is_empty()) else {
            return Default::default();
        };
        let mut triangles = triangles(active.node);
        let mut edges: Vec<_> = edges(&triangles).collect();
        edges.retain(|e| e.iter().all(|p| selected.contains(p)));
        triangles.retain(|t| t.iter().all(|p| selected.contains(p)));
        match self.reshape.element {
            Element::Point => Default::default(),
            Element::Edge => (edges, Vec::new()),
            Element::Face => (edges, triangles),
        }
    }
}

fn path_with(path: &Path, points: &[Vec2]) -> Path {
    let mut path = path.clone();
    path.points_mut().copy_from_slice(points);
    path
}

fn edges(triangles: &[[usize; 3]]) -> impl Iterator<Item = [usize; 2]> {
    let all = triangles.iter().flat_map(|&[a, b, c]| [[a, b], [b, c], [c, a]]);
    let unique: BTreeSet<[usize; 2]> = all.map(|[a, b]| [a.min(b), a.max(b)]).collect();
    unique.into_iter()
}

/// The contour and number of the anchor nearest to `at`.
pub(super) fn nearest_anchor(
    contours: &[ContourPoints],
    shown: &[Vec2],
    at: Vec2,
    reach: f32,
) -> Option<(usize, usize)> {
    let anchors = contours.iter().enumerate().flat_map(|(c, contour)| {
        let distance = |p: usize| shown[p].distance(at);
        contour.anchors.iter().enumerate().map(move |(n, a)| (distance(a.at), (c, n)))
    });
    anchors
        .filter(|(distance, _)| *distance <= reach)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, anchor)| anchor)
}

/// A place on an outline: the contour, the anchors of the segment and how far
/// along it, 0 to 1.
type OnSegment = (usize, (usize, usize), f32);

/// The place on the outline nearest to `at`.
fn nearest_segment(
    contours: &[ContourPoints],
    shown: &[Vec2],
    at: Vec2,
    reach: f32,
) -> Option<OnSegment> {
    const STEPS: usize = 64;
    let mut best: Option<(f32, OnSegment)> = None;
    for (c, contour) in contours.iter().enumerate() {
        for segment in contour.segments() {
            let curve = contour.curve(segment, shown);
            for step in 0..STEPS {
                let [a, b] = [step, step + 1].map(|n| n as f32 / STEPS as f32);
                let (from, to) = (paths::on_curve(curve, a), paths::on_curve(curve, b));
                let along = (to - from).length_squared().max(1e-12);
                let part = ((at - from).dot(to - from) / along).clamp(0.0, 1.0);
                let distance = from.lerp(to, part).distance(at);
                if distance <= reach && best.is_none_or(|(d, _)| distance < d) {
                    best = Some((distance, (c, segment, a + (b - a) * part)));
                }
            }
        }
    }
    best.map(|(_, place)| place)
}

fn carry_skin(skin: &mut ProjectNode, mixes: &[Mix]) {
    let arrays = [Skin::KEY_BONE_INDICES, Skin::KEY_WEIGHTS]
        .map(|key| skin.get_accessor(key).map(|a| (a.file.clone(), a.as_u8x4())));
    let [Some((file, bones)), Some((_, weights))] = arrays else {
        return;
    };
    let (new_bones, new_weights): (Vec<[u8; 4]>, Vec<[u8; 4]>) = mixes
        .iter()
        .map(|mix| {
            let mut parts: Vec<(u8, f32)> = Vec::new();
            for &(point, share) in &mix.shares {
                for (bone, weight) in bones[point].into_iter().zip(weights[point]) {
                    let part = f32::from(weight) * share;
                    match parts.iter_mut().find(|(b, _)| *b == bone) {
                        Some((_, sum)) => *sum += part,
                        None => parts.push((bone, part)),
                    }
                }
            }
            // Four bones at most, and none pushes away.
            parts.retain(|(_, weight)| *weight > 0.0);
            parts.sort_by(|a, b| b.1.total_cmp(&a.1));
            parts.truncate(4);
            let sum: f32 = parts.iter().map(|(_, weight)| weight).sum();
            let (mut bones, mut weights) = ([0; 4], [0; 4]);
            for (n, (bone, weight)) in parts.iter().enumerate() {
                bones[n] = *bone;
                weights[n] = (weight / sum * 255.0).round() as u8;
            }
            (bones, weights)
        })
        .unzip();
    skin.set_accessor(
        Skin::KEY_BONE_INDICES,
        AccessorData::from_u8x4(&file, &new_bones, false),
    );
    skin.set_accessor(
        Skin::KEY_WEIGHTS,
        AccessorData::from_u8x4(&file, &new_weights, true),
    );
}
