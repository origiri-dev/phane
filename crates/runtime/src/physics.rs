//! Soft bodies: position-based dynamics on a sprite's mesh.
//!
//! Each vertex is a particle pulled toward the position the earlier stages
//! (animation, transforms) gave it this frame, as strongly as its pin weight
//! times `anchor_stiffness`; a weight of 1 holds it exactly. The mesh's
//! triangle edges are distance constraints whose rest lengths come from the
//! same frame's target shape, so the body follows its animation and only the
//! difference wobbles.
//!
//! Simulation runs in host space (character pixels offset by the host's screen
//! position times `inertia_scale`): when the host window moves, the particles
//! stay where they were and lag behind their targets, which is the inertia.
//! Steps are fixed at 120 Hz so the feel does not depend on the frame rate.

use glam::Vec2;

const STEP: f32 = 1.0 / 120.0;
/// At most this many steps per call: a long stall is not replayed in full.
const MAX_STEPS: u32 = 30;
/// Gravity in character pixels per second squared, before `gravity_scale`.
const GRAVITY: Vec2 = Vec2::new(0.0, 980.0);
/// Below this motion per step and offset from target (pixels) the body rests.
const REST_SPEED: f32 = 0.005;
const REST_OFFSET: f32 = 0.05;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Params {
    pub stiffness: f32,
    pub damping: f32,
    pub iterations: u32,
    pub anchor_stiffness: f32,
    pub gravity_scale: f32,
    pub inertia_scale: f32,
}

#[derive(Debug)]
pub(crate) struct SoftBodyDef {
    pins: Vec<f32>,
    edges: Vec<(usize, usize)>,
    params: Params,
}

impl SoftBodyDef {
    pub fn new(pins: Vec<f32>, triangles: &[u32], params: Params) -> Self {
        let mut edges: Vec<(usize, usize)> = triangles
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .map(|(a, b)| (a.min(b) as usize, a.max(b) as usize))
            .collect();
        edges.sort_unstable();
        edges.dedup();
        Self {
            pins: pins.into_iter().map(|p| p.clamp(0.0, 1.0)).collect(),
            edges,
            params,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct SoftBody {
    pos: Vec<Vec2>,
    prev: Vec<Vec2>,
    targets: Vec<Vec2>,
    accumulator: f32,
    moving: bool,
}

impl SoftBody {
    /// `positions` holds this frame's targets on entry and the simulated
    /// positions on return. Returns whether the body is still moving.
    pub fn step(&mut self, def: &SoftBodyDef, positions: &mut [Vec2], host: Vec2, dt: f32) -> bool {
        let p = def.params;
        let offset = host * p.inertia_scale;
        self.targets.clear();
        self.targets.extend(positions.iter().map(|t| *t + offset));
        if self.pos.len() != positions.len() {
            self.pos = self.targets.clone();
            self.prev = self.targets.clone();
            self.moving = false;
        }

        self.accumulator += dt;
        let mut steps = 0;
        while self.accumulator >= STEP && steps < MAX_STEPS {
            self.substep(def);
            self.accumulator -= STEP;
            steps += 1;
        }
        if steps == MAX_STEPS {
            self.accumulator = 0.0;
        }
        if steps > 0 {
            self.moving =
                self.pos
                    .iter()
                    .zip(&self.prev)
                    .zip(&self.targets)
                    .any(|((pos, prev), target)| {
                        pos.distance(*prev) > REST_SPEED || pos.distance(*target) > REST_OFFSET
                    });
        }
        for (out, pos) in positions.iter_mut().zip(&self.pos) {
            *out = *pos - offset;
        }
        self.moving
    }

    fn substep(&mut self, def: &SoftBodyDef) {
        let p = def.params;
        let gravity = GRAVITY * p.gravity_scale * STEP * STEP;
        for ((pos, prev), (&pin, target)) in self
            .pos
            .iter_mut()
            .zip(&mut self.prev)
            .zip(def.pins.iter().zip(&self.targets))
        {
            let velocity = (*pos - *prev) * p.damping;
            *prev = *pos;
            *pos += velocity + gravity;
            if pin >= 0.999 {
                *pos = *target;
            } else {
                let pull = 1.0 - (-p.anchor_stiffness * pin * STEP).exp();
                *pos += (*target - *pos) * pull;
            }
        }
        for _ in 0..p.iterations {
            for &(a, b) in &def.edges {
                let (wa, wb) = (1.0 - def.pins[a], 1.0 - def.pins[b]);
                let w = wa + wb;
                if w <= 1e-6 {
                    continue;
                }
                let rest = self.targets[a].distance(self.targets[b]);
                let d = self.pos[b] - self.pos[a];
                let len = d.length();
                if len < 1e-6 {
                    continue;
                }
                let correction = d * ((len - rest) / len * p.stiffness / w);
                self.pos[a] += correction * wa;
                self.pos[b] -= correction * wb;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A vertical strip of two triangles: bottom pinned, top free.
    fn strip() -> SoftBodyDef {
        SoftBodyDef::new(
            vec![1.0, 1.0, 0.2, 0.2],
            &[0, 1, 2, 1, 3, 2],
            Params {
                stiffness: 0.8,
                damping: 0.98,
                iterations: 4,
                anchor_stiffness: 20.0,
                gravity_scale: 0.0,
                inertia_scale: 1.0,
            },
        )
    }

    fn rest() -> Vec<Vec2> {
        vec![
            Vec2::new(0.0, 0.0),
            Vec2::new(10.0, 0.0),
            Vec2::new(0.0, -40.0),
            Vec2::new(10.0, -40.0),
        ]
    }

    #[test]
    fn at_rest_it_stays_put() {
        let def = strip();
        let mut body = SoftBody::default();
        let mut positions = rest();
        body.step(&def, &mut positions, Vec2::ZERO, 0.0);
        assert!(!body.step(&def, &mut positions, Vec2::ZERO, 0.1));
        assert_eq!(positions, rest());
    }

    #[test]
    fn a_host_jump_makes_the_free_end_lag_then_settle() {
        let def = strip();
        let mut body = SoftBody::default();
        let mut positions = rest();
        body.step(&def, &mut positions, Vec2::ZERO, 0.0);

        // The host window jumps 30 px to the right.
        let mut positions = rest();
        assert!(body.step(&def, &mut positions, Vec2::new(30.0, 0.0), 1.0 / 60.0));
        assert_eq!(positions[0], rest()[0], "pinned vertices follow exactly");
        assert!(
            positions[2].x < -1.0,
            "the free end lags behind: {:?}",
            positions[2]
        );

        let mut settled = false;
        for _ in 0..600 {
            let mut positions = rest();
            if !body.step(&def, &mut positions, Vec2::new(30.0, 0.0), 1.0 / 60.0) {
                settled = true;
                break;
            }
        }
        assert!(settled, "the body comes to rest");
    }
}
