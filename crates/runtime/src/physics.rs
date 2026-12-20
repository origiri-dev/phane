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

use glam::{Affine2, Mat2, Vec2};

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

#[derive(Debug, Clone, Copy)]
pub(crate) struct BoneDynamicsParams {
    pub stiffness: f32,
    pub damping: f32,
    pub gravity_scale: f32,
    pub inertia_scale: f32,
    pub angle_limit: f32,
}

#[derive(Debug)]
pub(crate) struct BoneChainLink {
    pub node: usize,
    pub length: f32,
    /// All node slots in `File::nodes` strictly descending from `node`.
    pub descendants: Vec<usize>,
}

#[derive(Debug)]
pub(crate) struct BoneDynamicsDef {
    pub links: Vec<BoneChainLink>,
    pub params: BoneDynamicsParams,
}

#[derive(Debug, Default)]
struct LinkState {
    tip: Vec2,
    vel: Vec2,
    initialized: bool,
    moving: bool,
}

#[derive(Debug, Default)]
pub(crate) struct BoneDynamics {
    links: Vec<LinkState>,
    accumulator: f32,
}

impl BoneDynamics {
    /// Steps a bone spring chain in host space, rotating each bone's world
    /// transform (and its descendants) around its base. Returns whether any
    /// bone in the chain is still moving.
    pub fn step(
        &mut self,
        def: &BoneDynamicsDef,
        world: &mut [Affine2],
        host: Vec2,
        dt: f32,
    ) -> bool {
        if self.links.len() != def.links.len() {
            self.links = (0..def.links.len())
                .map(|_| LinkState::default())
                .collect();
        }

        self.accumulator += dt;
        let mut steps = 0u32;
        while self.accumulator >= STEP && steps < MAX_STEPS {
            self.accumulator -= STEP;
            steps += 1;
        }
        if steps == MAX_STEPS {
            self.accumulator = 0.0;
        }

        let p = def.params;
        let offset = host * p.inertia_scale;
        let limit = p.angle_limit.max(0.0);
        let gravity = GRAVITY * p.gravity_scale * STEP * STEP;
        let pull = 1.0 - (-p.stiffness.max(0.0) * STEP).exp();

        let mut any_moving = false;
        for (link, state) in def.links.iter().zip(&mut self.links) {
            let base = world[link.node].translation;
            let anim_tip = world[link.node].transform_point2(Vec2::new(link.length, 0.0));
            let anim_vec = anim_tip - base;
            let anim_len = anim_vec.length();
            if anim_len < 1e-4 {
                continue;
            }
            let anim_dir = anim_vec / anim_len;
            let base_host = base + offset;
            let target_host = anim_tip + offset;

            if !state.initialized {
                state.tip = target_host;
                state.vel = Vec2::ZERO;
                state.initialized = true;
                state.moving = false;
            }

            for _ in 0..steps {
                let old_tip = state.tip;
                state.tip += state.vel * STEP + gravity;
                state.tip += (target_host - state.tip) * pull;

                // Enforce bone length and clamp swing angle relative to the animated direction.
                let rel = state.tip - base_host;
                let dir = rel.normalize_or(anim_dir);
                let raw_delta = anim_dir.angle_to(dir);
                let clamped = raw_delta.clamp(-limit, limit);
                let hit_limit = (raw_delta - clamped).abs() > 1e-5;
                state.tip = base_host + Mat2::from_angle(clamped) * anim_vec;

                if hit_limit {
                    // Kill excess velocity when hitting the angle-limit stop so rapid
                    // host drags do not slingshot the bone across the opposite side.
                    state.vel = Vec2::ZERO;
                } else {
                    state.vel = ((state.tip - old_tip) / STEP) * p.damping;
                }
            }

            if steps > 0 {
                state.moving = state.vel.length() * STEP > REST_SPEED
                    || state.tip.distance(target_host) > REST_OFFSET;
            }
            any_moving |= state.moving;

            // Apply the simulated swing to the bone and all its descendants.
            let sim_vec = (state.tip - offset) - base;
            let sim_dir = sim_vec.normalize_or(anim_dir);
            let swing = anim_dir.angle_to(sim_dir);
            if swing.abs() > 1e-6 {
                let rot_around_base = Affine2::from_translation(base)
                    * Affine2::from_angle(swing)
                    * Affine2::from_translation(-base);
                world[link.node] = rot_around_base * world[link.node];
                for &desc in &link.descendants {
                    world[desc] = rot_around_base * world[desc];
                }
            }
        }
        any_moving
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

    #[test]
    fn bone_dynamics_swings_on_host_motion_respects_limit_and_settles() {
        let def = BoneDynamicsDef {
            links: vec![BoneChainLink {
                node: 0,
                length: 40.0,
                descendants: vec![1],
            }],
            params: BoneDynamicsParams {
                stiffness: 10.0,
                damping: 0.95,
                gravity_scale: 0.0,
                inertia_scale: 1.0,
                angle_limit: 0.5,
            },
        };
        let mut dynamics = BoneDynamics::default();
        // Bone pointing straight down (+Y), child sprite at its tip.
        let rest_world = || {
            let bone = Affine2::from_angle(std::f32::consts::FRAC_PI_2);
            let child = Affine2::from_translation(Vec2::new(0.0, 40.0));
            vec![bone, child]
        };

        let mut world = rest_world();
        assert!(!dynamics.step(&def, &mut world, Vec2::ZERO, 0.0));
        assert!(!dynamics.step(&def, &mut world, Vec2::ZERO, 0.1));

        // Host jumps 60 px right: tip lags left, clamped to angle_limit, child follows.
        let mut world = rest_world();
        assert!(dynamics.step(&def, &mut world, Vec2::new(60.0, 0.0), 1.0 / 60.0));
        let tip = world[0].transform_point2(Vec2::new(40.0, 0.0));
        assert!(tip.x < -1.0, "bone tip should lag left: {tip:?}");
        let angle = Vec2::Y.angle_to(tip.normalize()).abs();
        assert!(angle <= 0.5 + 1e-4, "angle {angle} exceeded angle_limit");
        assert!(
            (world[1].translation - tip).length() < 1e-3,
            "descendant moves with swinging bone"
        );

        let mut settled = false;
        for _ in 0..600 {
            let mut world = rest_world();
            if !dynamics.step(&def, &mut world, Vec2::new(60.0, 0.0), 1.0 / 60.0) {
                settled = true;
                break;
            }
        }
        assert!(settled, "bone chain comes to rest");
    }
}
