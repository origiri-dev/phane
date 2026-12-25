//! Reactions to the pointer: hit areas with listeners, and pointer followers.
//!
//! A hit area is a polygon in its node's space (so it moves, rotates and
//! scales with it) or a sprite's current, deformed mesh. Listeners on it run
//! their actions (set an input, fire a trigger, emit an event) when the
//! pointer enters, leaves, presses, releases or clicks (presses and releases
//! inside) the area. A pointer follower turns where the pointer is relative
//! to a node into two number inputs, smoothed, so gaze can follow the mouse.

use glam::{Affine2, Vec2};
use phane_format::{FollowWhen, HitShape, PointerEvent};

#[derive(Debug)]
pub(crate) enum Shape {
    /// Points in the node's space.
    Polygon(Vec<Vec2>),
    /// A sprite slot; where it is drawn now is the area.
    Mesh(usize),
}

#[derive(Debug)]
pub(crate) enum Action {
    SetInput { input: usize, value: f32 },
    Fire(usize),
    Emit(usize),
}

#[derive(Debug)]
pub(crate) struct ListenerDef {
    pub event: PointerEvent,
    pub actions: Vec<Action>,
}

#[derive(Debug)]
pub(crate) struct HitAreaDef {
    pub name: String,
    pub node: usize,
    pub shape: Shape,
    pub listeners: Vec<ListenerDef>,
}

#[derive(Debug)]
pub(crate) struct FollowDef {
    pub origin: usize,
    pub input_x: usize,
    pub input_y: usize,
    pub range: Vec2,
    pub smoothing: f32,
    pub active: FollowWhen,
}

impl Shape {
    pub fn from_format(shape: HitShape, polygon: Option<Vec<Vec2>>, mesh: Option<usize>) -> Self {
        match shape {
            HitShape::Polygon => Shape::Polygon(polygon.expect("validated polygon")),
            HitShape::Mesh => Shape::Mesh(mesh.expect("validated mesh")),
        }
    }
}

impl HitAreaDef {
    /// Whether `at` (character pixels) is inside, given the node's current
    /// world transform and the sprites' current meshes (vertices, triangles).
    pub fn contains<'a>(
        &self,
        at: Vec2,
        world: &[Affine2],
        meshes: impl Fn(usize) -> Vec<(&'a [Vec2], &'a [u32])>,
    ) -> bool {
        match &self.shape {
            Shape::Polygon(points) => {
                let local = world[self.node].inverse().transform_point2(at);
                inside_polygon(points, local)
            }
            Shape::Mesh(sprite) => {
                meshes(*sprite).into_iter().any(|(p, triangles)| {
                    triangles.as_chunks::<3>().0.iter().any(|t| {
                        inside_triangle(p[t[0] as usize], p[t[1] as usize], p[t[2] as usize], at)
                    })
                })
            }
        }
    }
}

/// Even-odd rule.
fn inside_polygon(points: &[Vec2], at: Vec2) -> bool {
    let mut inside = false;
    let mut j = points.len() - 1;
    for i in 0..points.len() {
        let (a, b) = (points[i], points[j]);
        if (a.y > at.y) != (b.y > at.y) && at.x < (b.x - a.x) * (at.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn inside_triangle(a: Vec2, b: Vec2, c: Vec2, p: Vec2) -> bool {
    let cross = |o: Vec2, u: Vec2, v: Vec2| (u - o).perp_dot(v - o);
    let (d1, d2, d3) = (cross(a, b, p), cross(b, c, p), cross(c, a, p));
    let negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(negative && positive)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polygon_and_triangle_tests() {
        let square = [
            Vec2::new(0.0, 0.0),
            Vec2::new(10.0, 0.0),
            Vec2::new(10.0, 10.0),
            Vec2::new(0.0, 10.0),
        ];
        assert!(inside_polygon(&square, Vec2::new(5.0, 5.0)));
        assert!(!inside_polygon(&square, Vec2::new(15.0, 5.0)));
        let (a, b, c) = (Vec2::ZERO, Vec2::new(10.0, 0.0), Vec2::new(0.0, 10.0));
        assert!(inside_triangle(a, b, c, Vec2::new(2.0, 2.0)));
        assert!(
            inside_triangle(a, c, b, Vec2::new(2.0, 2.0)),
            "either winding"
        );
        assert!(!inside_triangle(a, b, c, Vec2::new(8.0, 8.0)));
    }
}
