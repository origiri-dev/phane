//! What the editor draws around the character: the canvas behind it, and the
//! frame, bones, meshes and handles over it. Everything here has a size in
//! screen pixels, so it is shaped anew each frame.

use glam::{Affine2, Vec2};
use laminis_render::{FillRule, Geometry, Item, Paint, Path, Stroke, Tessellation};

use crate::session::{EditOverlayData, EditTool, Element};

type Color = [f32; 4];

/// The viewport around the canvas.
pub const BACKGROUND: Color = [0.075, 0.078, 0.105, 1.0];
const CANVAS: Color = [0.115, 0.12, 0.155, 1.0];
const POINT: Color = [0.88, 0.95, 1.0, 0.9];
const SELECTED: Color = [1.0, 0.55, 0.15, 1.0];
const LINE_WIDTH: f32 = 1.0;

/// Shapes in screen pixels, back to front.
#[derive(Default)]
pub struct Guides(Vec<(Geometry, Color)>);

/// How the editor is being used, as far as the guides show it.
pub struct GuideState {
    /// Off while previewing: only the canvas frame is drawn.
    pub editing: bool,
    pub tool: EditTool,
    pub element: Element,
    /// What the pen would add, in character pixels.
    pub preview: Option<Path>,
    /// Two corners of the rectangle being selected in, on screen.
    pub marquee: Option<(Vec2, Vec2)>,
    /// The pin brush: center and radius on screen.
    pub brush: Option<(Vec2, f32)>,
}

impl Guides {
    /// The canvas, to go behind the character.
    pub fn canvas(transform: Affine2, canvas: Vec2) -> Self {
        let mut path = Path::new();
        path.rect(
            transform.transform_point2(Vec2::ZERO),
            transform.transform_point2(canvas),
        );
        let mut guides = Self::default();
        guides.fill(&path, CANVAS);
        guides
    }

    /// What goes over the character: lines first, handles on top of them.
    pub fn over(transform: Affine2, data: &EditOverlayData, state: &GuideState) -> Self {
        let at = |p: Vec2| transform.transform_point2(p);
        let mut lines = Self::default();
        let mut handles = Self::default();

        let mut frame = Path::new();
        frame.rect(at(Vec2::ZERO), at(data.canvas));
        let frame_color = if state.editing {
            [0.36, 0.42, 0.54, 0.85]
        } else {
            [0.30, 0.34, 0.44, 0.4]
        };
        lines.stroke(&frame, frame_color);
        if !state.editing {
            return lines;
        }

        // The character's origin.
        let origin = at(data.canvas * data.origin);
        let mut cross = Path::new();
        for arm in [Vec2::new(8.0, 0.0), Vec2::new(0.0, 8.0)] {
            cross.segment(origin - arm, origin + arm);
        }
        lines.stroke(&cross, [0.92, 0.68, 0.28, 0.9]);

        // The selected sprite's mesh, the selected hit area.
        for (edges, color) in [
            (&data.selected_wireframe, [0.45, 0.80, 1.0, 0.45]),
            (&data.hit_area_outline, [0.28, 0.92, 0.56, 0.92]),
        ] {
            let mut path = Path::new();
            for &(a, b) in edges {
                path.segment(at(a), at(b));
            }
            lines.stroke(&path, color);
        }
        if state.tool == EditTool::Select
            && let Some((min, max)) = data.selected_bounds
        {
            let mut path = Path::new();
            path.rect(at(min), at(max));
            lines.stroke(&path, [1.0, 0.68, 0.25, 0.9]);
        }

        let vertex = |index: usize| at(data.selected_vertices[index].0);
        match state.tool {
            EditTool::PinPaint => {
                for &(position, pin) in &data.selected_vertices {
                    handles.diamond(at(position), 5.0, weight_color(pin.unwrap_or(0.5)));
                }
            }
            EditTool::Reshape => {
                let [r, g, b, _] = SELECTED;
                for face in &data.selected_faces {
                    let mut path = Path::new();
                    path.polygon(face.map(vertex));
                    lines.fill(&path, [r, g, b, 0.25]);
                }
                let mut path = Path::new();
                for edge in &data.selected_edges {
                    path.segment(vertex(edge[0]), vertex(edge[1]));
                }
                lines.stroke(&path, SELECTED);
                if state.element == Element::Point {
                    for (index, &(position, _)) in data.selected_vertices.iter().enumerate() {
                        match data.selected_points.binary_search(&index) {
                            Ok(_) => handles.diamond(at(position), 6.0, SELECTED),
                            Err(_) => handles.diamond(at(position), 4.0, POINT),
                        }
                    }
                }
            }
            _ => {}
        }

        if let Some(outline) = &data.outline {
            lines.stroke(&placed(&outline.path, transform), [0.45, 0.80, 1.0, 0.8]);
            if matches!(state.tool, EditTool::Reshape | EditTool::Pen) {
                let mut arms = Path::new();
                for &(anchor, handle) in &outline.handles {
                    arms.segment(at(anchor), at(handle));
                    handles.disc(at(handle), 4.0, SELECTED);
                }
                lines.stroke(&arms, SELECTED);
                for &(anchor, selected) in &outline.anchors {
                    if selected {
                        handles.diamond(at(anchor), 6.0, SELECTED);
                    } else {
                        handles.diamond(at(anchor), 4.5, POINT);
                    }
                }
            }
        }
        if let Some(preview) = &state.preview {
            lines.stroke(&placed(preview, transform), [0.45, 0.80, 1.0, 0.5]);
        }

        for &(start, tip, selected) in &data.bones {
            let (start, tip) = (at(start), at(tip));
            let color = if selected {
                [1.0, 0.62, 0.20, 0.95]
            } else {
                [0.85, 0.88, 0.45, 0.78]
            };
            let length = start.distance(tip);
            if length > 2.0 {
                let along = (tip - start) / length;
                let side = along.perp() * (length * 0.14).clamp(3.0, 9.0);
                let widest = start + along * (length * 0.22);
                let mut path = Path::new();
                path.polygon([start, widest + side, tip, widest - side]);
                lines.stroke(&path, color);
            }
            handles.diamond(start, 4.0, color);
        }

        if state.tool == EditTool::Select
            && let Some(tip) = data.selected_bone_tip
        {
            let mut ring = Path::new();
            ring.circle(at(tip), 7.0);
            lines.stroke(&ring, [1.0, 0.85, 0.3, 0.95]);
            handles.diamond(at(tip), 4.5, [1.0, 0.85, 0.3, 0.95]);
        }
        // Among the points of an outline it would look like one of them.
        if !matches!(state.tool, EditTool::Reshape | EditTool::Pen)
            && let Some(origin) = data.selected_origin
        {
            handles.diamond(at(origin), 5.5, [1.0, 0.58, 0.18, 0.95]);
        }
        if state.tool == EditTool::PinPaint
            && let Some((center, radius)) = state.brush
        {
            let mut ring = Path::new();
            ring.circle(center, radius.max(4.0));
            lines.stroke(&ring, [1.0, 0.85, 0.35, 0.85]);
        }

        if let Some((a, b)) = state.marquee {
            let mut path = Path::new();
            path.rect(a.min(b), a.max(b));
            handles.fill(&path, [0.45, 0.80, 1.0, 0.12]);
            handles.stroke(&path, [0.45, 0.80, 1.0, 0.9]);
        }

        lines.0.append(&mut handles.0);
        lines
    }

    pub fn items(&self) -> impl Iterator<Item = Item<'_>> {
        self.0
            .iter()
            .map(|(shape, color)| shape.item(Paint::Color(*color), Affine2::IDENTITY))
    }

    fn fill(&mut self, path: &Path, color: Color) {
        let shape = path.fill(FillRule::NonZero, Tessellation::default());
        self.0.push((shape, color));
    }

    fn stroke(&mut self, path: &Path, color: Color) {
        let shape = path.stroke(Stroke::new(LINE_WIDTH), Tessellation::default());
        self.0.push((shape, color));
    }

    fn disc(&mut self, center: Vec2, radius: f32, color: Color) {
        let mut path = Path::new();
        path.circle(center, radius);
        self.fill(&path, color);
    }

    fn diamond(&mut self, center: Vec2, radius: f32, color: Color) {
        let mut path = Path::new();
        path.polygon([Vec2::NEG_Y, Vec2::X, Vec2::Y, Vec2::NEG_X].map(|p| center + p * radius));
        self.fill(&path, color);
    }
}

fn placed(path: &Path, transform: Affine2) -> Path {
    let mut path = path.clone();
    for point in path.points_mut() {
        *point = transform.transform_point2(*point);
    }
    path
}

/// Pin weight 0 (free: cyan), 0.5 (yellow), 1 (pinned: red).
fn weight_color(weight: f32) -> Color {
    let weight = weight.clamp(0.0, 1.0);
    let [r, g, b] = if weight < 0.5 {
        let t = weight * 2.0;
        [0.18 + 0.82 * t, 0.80 + 0.06 * t, 1.0 - 0.78 * t]
    } else {
        let t = (weight - 0.5) * 2.0;
        [1.0, 0.86 - 0.58 * t, 0.22 - 0.06 * t]
    };
    [r, g, b, 0.95]
}
