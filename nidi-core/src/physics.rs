use glam::Vec2;

/// A single mass point in the PBD mesh.
pub struct Particle {
    pub pos: Vec2,
    pub prev_pos: Vec2,
    pub rest_pos: Vec2,
    /// 0.0 pins the particle in place (used while it's being dragged).
    pub inv_mass: f32,
}

/// A distance constraint between two particles, solved iteratively (PBD-style).
pub struct DistanceConstraint {
    pub a: usize,
    pub b: usize,
    pub rest_length: f32,
}

/// A grid mesh whose vertices double as physics particles: structural + shear
/// distance constraints keep it cohesive, and a per-particle anchor spring
/// pulls it back toward its rest shape.
pub struct PbdMesh {
    pub cols: usize,
    pub rows: usize,
    pub particles: Vec<Particle>,
    pub constraints: Vec<DistanceConstraint>,
    pub damping: f32,
    pub anchor_strength: f32,
    pub solver_iterations: usize,
}

impl PbdMesh {
    pub fn new_grid(
        cols: usize,
        rows: usize,
        size: Vec2,
        damping: f32,
        anchor_strength: f32,
        solver_iterations: usize,
    ) -> Self {
        assert!(cols >= 2 && rows >= 2);

        let mut particles = Vec::with_capacity(cols * rows);
        for r in 0..rows {
            for c in 0..cols {
                let x = (c as f32 / (cols - 1) as f32 - 0.5) * size.x;
                let y = (r as f32 / (rows - 1) as f32 - 0.5) * size.y;
                let pos = Vec2::new(x, y);
                particles.push(Particle {
                    pos,
                    prev_pos: pos,
                    rest_pos: pos,
                    inv_mass: 1.0,
                });
            }
        }

        let idx = |c: usize, r: usize| r * cols + c;
        let mut constraints = Vec::new();
        let mut add_constraint = |a: usize, b: usize, particles: &[Particle]| {
            let rest_length = particles[a].pos.distance(particles[b].pos);
            constraints.push(DistanceConstraint { a, b, rest_length });
        };

        for r in 0..rows {
            for c in 0..cols {
                // Structural constraints (direct grid neighbors).
                if c + 1 < cols {
                    add_constraint(idx(c, r), idx(c + 1, r), &particles);
                }
                if r + 1 < rows {
                    add_constraint(idx(c, r), idx(c, r + 1), &particles);
                }
                // Shear constraints (diagonal neighbors) prevent the grid from collapsing.
                if c + 1 < cols && r + 1 < rows {
                    add_constraint(idx(c, r), idx(c + 1, r + 1), &particles);
                    add_constraint(idx(c + 1, r), idx(c, r + 1), &particles);
                }
            }
        }

        Self {
            cols,
            rows,
            particles,
            constraints,
            damping,
            anchor_strength,
            solver_iterations,
        }
    }

    /// Advances the simulation by `dt` seconds: damped Verlet integration
    /// (with an anchor pull toward each particle's rest position), followed
    /// by iterative distance-constraint relaxation.
    pub fn step(&mut self, dt: f32) {
        for p in &mut self.particles {
            if p.inv_mass == 0.0 {
                continue;
            }
            let velocity = (p.pos - p.prev_pos) * self.damping;
            let anchor_accel = (p.rest_pos - p.pos) * self.anchor_strength;
            let new_pos = p.pos + velocity + anchor_accel * dt * dt;
            p.prev_pos = p.pos;
            p.pos = new_pos;
        }

        for _ in 0..self.solver_iterations {
            for c in &self.constraints {
                let pa = self.particles[c.a].pos;
                let pb = self.particles[c.b].pos;
                let delta = pb - pa;
                let dist = delta.length();
                if dist < 1e-6 {
                    continue;
                }

                let inv_mass_a = self.particles[c.a].inv_mass;
                let inv_mass_b = self.particles[c.b].inv_mass;
                let total_inv_mass = inv_mass_a + inv_mass_b;
                if total_inv_mass == 0.0 {
                    continue;
                }

                let correction = delta * ((dist - c.rest_length) / dist / total_inv_mass);
                self.particles[c.a].pos += correction * inv_mass_a;
                self.particles[c.b].pos -= correction * inv_mass_b;
            }
        }
    }

    /// Returns the indices of every particle within `radius` of `point`.
    pub fn particles_near(&self, point: Vec2, radius: f32) -> Vec<usize> {
        self.particles
            .iter()
            .enumerate()
            .filter(|(_, p)| p.pos.distance(point) <= radius)
            .map(|(i, _)| i)
            .collect()
    }
}
