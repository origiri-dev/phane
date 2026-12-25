//! Drawing new vector shapes: with the pen, anchor by anchor, or a rectangle
//! or ellipse in one drag.

use std::collections::BTreeMap;

use laminis_render::Path;
use phane_format::{Color, FillRule, StrokeCap, StrokeJoin};

use super::paths::{self, ContourPoints};
use super::reshape::{nearest_anchor, shape_path};
use super::*;

/// How near to an anchor on screen the pen joins it, in pixels.
const REACH: f32 = 10.0;

/// How a shape looks; new ones look like the last one that was changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeStyle {
    pub fill: Color,
    pub fill_rule: FillRule,
    pub stroke: Color,
    pub stroke_width: f32,
    pub stroke_cap: StrokeCap,
    pub stroke_join: StrokeJoin,
}

impl Default for ShapeStyle {
    fn default() -> Self {
        Self {
            fill: Color([0xd0, 0xd4, 0xdc, 0xff]),
            fill_rule: FillRule::NonZero,
            stroke: Color([0x20, 0x22, 0x28, 0xff]),
            stroke_width: 2.0,
            stroke_cap: StrokeCap::Round,
            stroke_join: StrokeJoin::Round,
        }
    }
}

impl ShapeStyle {
    pub fn of(shape: &Shape) -> Self {
        Self {
            fill: shape.fill,
            fill_rule: shape.fill_rule,
            stroke: shape.stroke,
            stroke_width: shape.stroke_width,
            stroke_cap: shape.stroke_cap,
            stroke_join: shape.stroke_join,
        }
    }

    fn apply(self, shape: &mut Shape) {
        shape.fill = self.fill;
        shape.fill_rule = self.fill_rule;
        shape.stroke = self.stroke;
        shape.stroke_width = self.stroke_width;
        shape.stroke_cap = self.stroke_cap;
        shape.stroke_join = self.stroke_join;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Figure {
    Rectangle,
    Ellipse,
}

#[derive(Default)]
pub(super) struct Drawing {
    pub style: ShapeStyle,
    /// The last shape drawn. The next goes beside it, not into it.
    made: Option<String>,
    pen: Option<Pen>,
    /// What a drag bends: the anchor just made, or the one it closed at.
    bending: Option<Bending>,
}

/// What the pen goes on with.
#[derive(Clone)]
struct Pen {
    shape: String,
    contour: usize,
    /// How the path leaves the anchors that were dragged, in character pixels.
    /// A path cannot say so of its last anchor before there is a next one.
    leaving: BTreeMap<usize, Vec2>,
}

#[derive(Clone, Copy)]
struct Bending {
    anchor: usize,
    from: Vec2,
    closes: bool,
}

/// `to` in the nearest of the eight directions from `from`.
fn straightened(from: Vec2, to: Vec2) -> Vec2 {
    use std::f32::consts::FRAC_PI_4;
    let by = to - from;
    let direction = Vec2::from_angle((by.to_angle() / FRAC_PI_4).round() * FRAC_PI_4);
    from + direction * by.dot(direction)
}

impl EditorSession {
    /// Where a new shape goes: into the selected object, or beside the shape
    /// drawn before.
    fn parent_of_new_shape(&self) -> Vec<usize> {
        let mut parent = self.spatial_parent_rig_indices();
        let selected = walk_node(&self.project.rig, &parent);
        if self.drawing.made.is_some() && selected.map(|n| &n.id) == self.drawing.made.as_ref() {
            parent.pop();
        }
        parent
    }

    /// Adds a shape at `at` (character pixels), over everything, and selects it.
    fn add_shape(&mut self, name: &str, at: Vec2, path: &Path) {
        let mut indices = self.parent_of_new_shape();
        let local = self.world_transform_of_rig_path(&indices).inverse();
        let place = local.transform_point2(at);
        let mut top = None;
        max_draw_order(&self.project.rig, &mut top);
        let mut shape = Shape {
            node: NodeProps {
                x: place.x,
                y: place.y,
                ..NodeProps::default()
            },
            draw: DrawProps {
                draw_order: top.map_or(0, |order: i32| order.saturating_add(1)),
                ..DrawProps::default()
            },
            ..Shape::default()
        };
        self.drawing.style.apply(&mut shape);
        let id = self.project.generate_id("shape");
        let mut node = ProjectNode::new(&id, name, Kind::Shape(shape));
        node.set_path(&format!("meshes/{id}.bin"), path);
        if let Some(parent) = walk_node_mut(&mut self.project.rig, &indices) {
            indices.push(parent.children.len());
            parent.children.push(node);
        }
        self.drawing.made = Some(id);
        self.selected = Some(NodePath::Rig(indices));
        self.mark_mutated();
    }

    // ----- rectangle and ellipse --------------------------------------------

    /// Draws a figure between two corners in character pixels; again and again
    /// during one gesture, the same one.
    pub fn draw_figure(&mut self, figure: Figure, from: Vec2, to: Vec2, equal: bool) -> bool {
        let first = self.gesture != Some(true);
        self.record_undo_of_gesture();
        let parent = if first {
            self.parent_of_new_shape()
        } else {
            match &self.selected {
                Some(NodePath::Rig(path)) => path[..path.len().saturating_sub(1)].to_vec(),
                _ => return false,
            }
        };
        let world = self.world_transform_of_rig_path(&parent);
        let into = world.inverse();
        let (from, to) = (into.transform_point2(from), into.transform_point2(to));
        let mut size = to - from;
        if equal {
            size = Vec2::splat(size.abs().max_element()) * size.signum();
        }
        let (center, half) = (from + size / 2.0, (size / 2.0).abs());
        let mut path = Path::new();
        let name = match figure {
            Figure::Rectangle => {
                path.rect(-half, half);
                "rectangle"
            }
            Figure::Ellipse => {
                path.circle(Vec2::ZERO, 1.0);
                path.points_mut().iter_mut().for_each(|p| *p *= half);
                "ellipse"
            }
        };
        if first {
            self.add_shape(name, world.transform_point2(center), &path);
        } else if let Some(selected) = self.selected.clone()
            && let Some(node) = self.node_at_mut(&selected)
        {
            let file = timeline::points_bin_file(node);
            node.set_path(&file, &path);
            if let Some(props) = node_props_mut(&mut node.kind) {
                (props.x, props.y) = (center.x, center.y);
            }
            self.mark_mutated();
        }
        true
    }

    // ----- the pen ----------------------------------------------------------

    /// The contour the pen is on, with the shape's path as it is shown in
    /// character pixels. None once the shape is gone or another is selected.
    fn pen_contour(&self) -> Option<(usize, ContourPoints, Path)> {
        let Pen { shape: id, contour, .. } = self.drawing.pen.as_ref()?;
        let node = self.node_at(self.selected.as_ref()?)?;
        if node.id != *id {
            return None;
        }
        let points = paths::contours(&shape_path(node)?);
        let found = points.into_iter().nth(*contour).filter(|c| !c.closed)?;
        Some((*contour, found, self.outline_view()?.path))
    }

    pub fn pen_is_drawing(&self) -> bool {
        self.pen_contour().is_some()
    }

    /// Puts an anchor at `at`, closes the path at its first anchor, or takes up
    /// the open path that ends there.
    pub fn press_pen(&mut self, at: Vec2, zoom: f32, straight: bool) -> bool {
        let reach = REACH / zoom.max(0.1);
        self.clear_points();
        self.drawing.bending = None;
        if let Some((contour, points, shown)) = self.pen_contour() {
            let place = |n: usize| shown.points()[points.anchors[n].at];
            let count = points.anchors.len();
            self.record_undo_of_gesture();
            let last = points.anchors[count - 1].at;
            let leaving = self.pen_leaves(count - 1).map(|to| self.at_rest(to, last));
            if count > 1 && place(0).distance(at) <= reach {
                self.change_outline(|edit| {
                    edit.bend(contour, count - 1, [None, leaving]);
                    edit.close(contour);
                });
                self.drawing.bending = Some(Bending {
                    anchor: 0,
                    from: place(0),
                    closes: true,
                });
                return true;
            }
            let at = if straight {
                straightened(place(count - 1), at)
            } else {
                at
            };
            let to = self.at_rest(at, last);
            self.change_outline(|edit| {
                edit.bend(contour, count - 1, [None, leaving]);
                edit.extend(contour, to);
            });
            if let Some(pen) = &mut self.drawing.pen {
                pen.leaving.remove(&count);
            }
            self.drawing.bending = Some(Bending {
                anchor: count,
                from: at,
                closes: false,
            });
            return true;
        }
        if let Some((contour, from_start)) = self.open_end_at(at, reach) {
            let id = self.selected.as_ref().and_then(|s| self.node_at(s)).map(|n| n.id.clone());
            self.drawing.pen = id.map(|shape| Pen {
                shape,
                contour,
                leaving: BTreeMap::new(),
            });
            if from_start {
                self.record_undo_of_gesture();
                self.change_outline(|edit| edit.reverse(contour));
            }
            return true;
        }
        self.record_undo_of_gesture();
        let mut path = Path::new();
        path.move_to(Vec2::ZERO);
        self.add_shape("path", at, &path);
        self.drawing.pen = self.drawing.made.clone().map(|shape| Pen {
            shape,
            contour: 0,
            leaving: BTreeMap::new(),
        });
        self.drawing.bending = Some(Bending {
            anchor: 0,
            from: at,
            closes: false,
        });
        self.set_status("Click to add points; Enter ends the path");
        true
    }

    /// A place in character pixels as one in the shape's space at rest, for
    /// something the animation moves as it does `point`.
    fn at_rest(&self, at: Vec2, point: usize) -> Vec2 {
        let Some(NodePath::Rig(path)) = &self.selected else {
            return at;
        };
        let local = self.world_transform_of_rig_path(path).inverse().transform_point2(at);
        let node = walk_node(&self.project.rig, path);
        let offset = node.and_then(|n| self.shown_offsets(n).get(point).copied());
        local - offset.unwrap_or(Vec2::ZERO)
    }

    /// The handle by which the pen's path leaves an anchor.
    fn pen_leaves(&self, anchor: usize) -> Option<Vec2> {
        self.drawing.pen.as_ref()?.leaving.get(&anchor).copied()
    }

    /// The handles of the anchor the pen is at, with it, in character pixels.
    pub(super) fn pen_handles(&self) -> Vec<(Vec2, Vec2)> {
        let Some((_, points, shown)) = self.pen_contour() else {
            return Vec::new();
        };
        let count = points.anchors.len();
        let last = &points.anchors[count - 1];
        let place = |p: usize| shown.points()[p];
        let [before, _] = last.handles(shown.points());
        let ends = [before.map(place), self.pen_leaves(count - 1)];
        ends.into_iter().flatten().map(|h| (place(last.at), h)).collect()
    }

    /// The open contour of the selected shape that begins or ends at `at`, and
    /// whether it begins there.
    fn open_end_at(&self, at: Vec2, reach: f32) -> Option<(usize, bool)> {
        let contours = paths::contours(&shape_path(self.node_at(self.selected.as_ref()?)?)?);
        let shown = self.outline_view()?.path;
        let (contour, anchor) = nearest_anchor(&contours, shown.points(), at, reach)?;
        let of = &contours[contour];
        let last = of.anchors.len() - 1;
        (!of.closed && (anchor == 0 || anchor == last)).then_some((contour, anchor != last))
    }

    /// Bends the path at the anchor just made, both ways from it.
    pub fn drag_pen(&mut self, at: Vec2, zoom: f32, straight: bool) -> bool {
        let Some(bending) = self.drawing.bending else {
            return false;
        };
        if bending.from.distance(at) * zoom < 3.0 {
            return false;
        }
        let Some(Pen { shape: id, contour, .. }) = self.drawing.pen.clone() else {
            return false;
        };
        let at = if straight {
            straightened(bending.from, at)
        } else {
            at
        };
        let point = self
            .selected
            .as_ref()
            .and_then(|s| self.node_at(s))
            .filter(|n| n.id == id)
            .and_then(shape_path)
            .and_then(|path| {
                let contours = paths::contours(&path);
                Some(contours.get(contour)?.anchors.get(bending.anchor)?.at)
            });
        let Some(point) = point else { return false };
        if !bending.closes {
            if let Some(pen) = &mut self.drawing.pen {
                pen.leaving.insert(bending.anchor, at);
            }
            // A path's first anchor has no way in yet.
            if bending.anchor == 0 {
                return false;
            }
        }
        let behind = self.at_rest(bending.from * 2.0 - at, point);
        self.change_outline(|edit| edit.bend(contour, bending.anchor, [Some(behind), None]))
    }

    pub fn release_pen(&mut self) {
        if self.drawing.bending.take().is_some_and(|b| b.closes) {
            self.drawing.pen = None;
            self.set_status("Closed the path");
        }
    }

    /// Ends the path where it is; a single point is no path. Whether the pen
    /// was drawing.
    pub fn finish_pen(&mut self) -> bool {
        let contour = self.pen_contour();
        self.drawing.pen = None;
        self.drawing.bending = None;
        let Some((contour, points, _)) = contour else {
            return false;
        };
        if points.anchors.len() < 2 {
            let alone = self
                .selected
                .as_ref()
                .and_then(|s| self.node_at(s))
                .and_then(shape_path)
                .is_none_or(|path| paths::contours(&path).len() < 2);
            let id = self.drawing.made.clone().unwrap_or_default();
            if alone && self.undo_stack.last().is_some_and(|p| p.find(&id).is_none()) {
                // As if it had never been begun.
                if let Some(before) = self.undo_stack.pop() {
                    self.project = before;
                }
                self.last_merge = None;
                self.clamp_selection();
                self.mark_mutated();
            } else if alone {
                self.delete_selected();
            } else {
                self.change_outline(|edit| edit.remove(|c, _| c == contour));
            }
        }
        true
    }

    /// What the next click at `cursor` would add, in character pixels.
    pub fn pen_preview(&self, cursor: Vec2, straight: bool) -> Option<Path> {
        let (_, points, shown) = self.pen_contour()?;
        if self.drawing.bending.is_some() {
            return None;
        }
        let last = points.anchors.last()?;
        let from = shown.points()[last.at];
        let to = if straight {
            straightened(from, cursor)
        } else {
            cursor
        };
        let mut path = Path::new();
        path.move_to(from);
        match self.pen_leaves(points.anchors.len() - 1) {
            Some(handle) => path.cubic_to(handle, to, to),
            None => path.line_to(to),
        };
        Some(path)
    }

    // ----- how shapes look --------------------------------------------------

    pub fn set_selected_shape_style(&mut self, style: ShapeStyle) -> bool {
        let Some(path) = self.selected.clone() else {
            return false;
        };
        let Some(Kind::Shape(shape)) = self.node_at(&path).map(|n| &n.kind) else {
            return false;
        };
        let sensible = style.stroke_width.is_finite() && style.stroke_width >= 0.0;
        if ShapeStyle::of(shape) == style || !sensible {
            return false;
        }
        self.record_undo_mergeable(UndoMergeKey::ShapeStyle(path.clone()));
        if let Some(node) = self.node_at_mut(&path)
            && let Kind::Shape(shape) = &mut node.kind
        {
            style.apply(shape);
        }
        self.drawing.style = style;
        self.mark_mutated();
        true
    }
}

fn max_draw_order(node: &ProjectNode, top: &mut Option<i32>) {
    if let Some(draw) = node.kind.draw() {
        *top = Some(top.map_or(draw.draw_order, |t| t.max(draw.draw_order)));
    }
    for child in &node.children {
        max_draw_order(child, top);
    }
}
