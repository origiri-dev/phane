//! Vector shapes: the path's points are moved like a mesh's vertices; its
//! outlines follow them. The fill is cut into triangles once and its vertices
//! moved. The stroke is cut anew whenever the points move, so that it keeps
//! its width and corners.

use glam::{Affine2, Vec2};
use laminis_render::{
    BoundFill, FillRule, Geometry, Item, LineCap, LineJoin, Paint, Path, Stroke, Tessellation,
};
use phane_format::{self as format, Color, StrokeCap, StrokeJoin};

/// How far an outline may be from the true curve, in target pixels.
const TOLERANCE: f32 = 0.1;

#[derive(Debug)]
pub(crate) struct ShapeDef {
    /// In the node's space.
    path: Path,
    rule: FillRule,
    fill: Option<[f32; 4]>,
    /// The width is in the node's space.
    stroke: Option<(Stroke, [f32; 4])>,
    /// How much the setup pose enlarges the node's space.
    scale: f32,
}

fn scale_of(world: Affine2) -> f32 {
    world.matrix2.determinant().abs().sqrt()
}

impl ShapeDef {
    pub fn new(shape: &format::Shape, path: Path, setup: Affine2) -> Self {
        let visible = |Color(rgba): Color| (rgba[3] > 0).then(|| rgba.map(|c| f32::from(c) / 255.0));
        let stroke = Stroke {
            width: shape.stroke_width,
            cap: match shape.stroke_cap {
                StrokeCap::Butt => LineCap::Butt,
                StrokeCap::Round => LineCap::Round,
                StrokeCap::Square => LineCap::Square,
            },
            join: match shape.stroke_join {
                StrokeJoin::Miter => LineJoin::Miter,
                StrokeJoin::Round => LineJoin::Round,
                StrokeJoin::Bevel => LineJoin::Bevel,
            },
        };
        Self {
            path,
            rule: match shape.fill_rule {
                format::FillRule::NonZero => FillRule::NonZero,
                format::FillRule::EvenOdd => FillRule::EvenOdd,
            },
            fill: visible(shape.fill),
            stroke: visible(shape.stroke)
                .filter(|_| stroke.width > 0.0)
                .map(|color| (stroke, color)),
            scale: scale_of(setup).max(1e-3),
        }
    }
}

/// One instance's outlines, in character pixels.
#[derive(Debug, Default)]
pub(crate) struct ShapeState {
    /// The path as the outlines show it.
    path: Path,
    width: f32,
    bound: Option<BoundFill>,
    fill: Geometry,
    stroke: Geometry,
}

impl ShapeState {
    /// Moves the outlines to the path's `points` as they are now, fine enough
    /// for `detail` target pixels per character pixel.
    pub fn follow(&mut self, def: &ShapeDef, points: &[Vec2], world: Affine2, detail: f32) {
        let width = def.stroke.map_or(0.0, |(s, _)| s.width * scale_of(world));
        if self.path.points() == points && self.width == width {
            return;
        }
        if self.path.points().len() != points.len() {
            self.path = def.path.clone();
        }
        self.path.points_mut().copy_from_slice(points);
        self.width = width;
        if def.fill.is_some() {
            let bound = self.bound.get_or_insert_with(|| {
                let cut = Tessellation {
                    tolerance: TOLERANCE / (detail * def.scale),
                    max_edge: None,
                };
                def.path.bind_fill(def.rule, cut)
            });
            self.fill = Geometry {
                mesh: bound.mesh.clone(),
                positions: bound.positions(points),
            };
        }
        if let Some((stroke, _)) = def.stroke {
            let cut = Tessellation {
                tolerance: TOLERANCE / detail,
                max_edge: None,
            };
            self.stroke = self.path.stroke(Stroke { width, ..stroke }, cut);
        }
    }

    pub fn meshes(&self) -> Vec<(&[Vec2], &[u32])> {
        [&self.fill, &self.stroke]
            .map(|g| (g.positions.as_slice(), g.mesh.indices.as_slice()))
            .into()
    }

    /// The fill, then the stroke over it.
    pub fn items(&self, def: &ShapeDef, transform: Affine2) -> Vec<Item<'_>> {
        let part = |shape: &'_ Geometry, color| (!shape.positions.is_empty()).then_some(color);
        let fill = def.fill.and_then(|color| part(&self.fill, color));
        let stroke = def.stroke.and_then(|(_, color)| part(&self.stroke, color));
        [(&self.fill, fill), (&self.stroke, stroke)]
            .into_iter()
            .filter_map(|(shape, color)| Some(shape.item(Paint::Color(color?), transform)))
            .collect()
    }
}
