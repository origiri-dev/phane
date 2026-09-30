use glam::{Vec2, Vec3};

/// Tolerance for `face_containing`'s barycentric-coordinate containment
/// test, so a point that lands exactly on (or a hair outside, from float
/// error) a face's edge still counts as inside it.
const BARYCENTRIC_EPSILON: f32 = 1e-4;

/// Barycentric coordinates `(u, v, w)` of `p` with respect to triangle
/// `(a, b, c)`, such that `p == a*u + b*v + c*w` and `u + v + w == 1`.
/// `None` for a degenerate (zero-area) triangle. Works for a non-coplanar
/// `p` too (the normal case once a face's corners can each have their own
/// Z depth) -- computes the barycentric coordinates of `p`'s orthogonal
/// projection onto the plane of `a, b, c`, since the formula is expressed
/// purely via dot products (no 2D-specific cross product), which is
/// exactly the semantics `face_containing` wants for a ray-hit point.
fn barycentric(a: Vec3, b: Vec3, c: Vec3, p: Vec3) -> Option<(f32, f32, f32)> {
    let v0 = b - a;
    let v1 = c - a;
    let v2 = p - a;
    let d00 = v0.dot(v0);
    let d01 = v0.dot(v1);
    let d11 = v1.dot(v1);
    let d20 = v2.dot(v0);
    let d21 = v2.dot(v1);
    let denom = d00 * d11 - d01 * d01;
    if denom.abs() < 1e-10 {
        return None;
    }
    let v = (d11 * d20 - d01 * d21) / denom;
    let w = (d00 * d21 - d01 * d20) / denom;
    let u = 1.0 - v - w;
    Some((u, v, w))
}

/// A single mass point in the PBD mesh.
pub struct Particle {
    /// Local-space position. Genuinely 3D -- a vertex can be pushed off
    /// the mesh's originally-flat plane (e.g. by the viewport's Move Z
    /// tool), not just moved within it.
    pub pos: Vec3,
    pub prev_pos: Vec3,
    pub rest_pos: Vec3,
    /// 0.0 pins the particle in place (used while it's being dragged).
    pub inv_mass: f32,
    /// Texture coordinate, authored once at creation time (e.g. by
    /// `new_grid`) rather than re-derived from any implicit grid position
    /// -- lets renderers stay agnostic to how the mesh's topology was
    /// built.
    pub uv: Vec2,
}

/// A distance constraint between two particles, solved iteratively (PBD-style).
pub struct DistanceConstraint {
    pub a: usize,
    pub b: usize,
    pub rest_length: f32,
}

/// A mesh whose vertices double as physics particles: structural + shear
/// distance constraints keep it cohesive, and a per-particle anchor spring
/// pulls it back toward its rest shape. Topology is explicit (`faces`, plus
/// whatever `constraints` its constructor added) rather than assumed from
/// any grid shape -- `new_grid` is just one way to build one, via the
/// generic `add_vertex`/`add_constraint`/`add_face` API below.
pub struct PbdMesh {
    pub particles: Vec<Particle>,
    pub constraints: Vec<DistanceConstraint>,
    /// Triangle vertex-index triples, for rendering (a renderer's index
    /// buffer) and future topology edits (e.g. extrude) alike.
    pub faces: Vec<[usize; 3]>,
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

        let mut mesh = Self {
            particles: Vec::with_capacity(cols * rows),
            constraints: Vec::new(),
            faces: Vec::with_capacity((cols - 1) * (rows - 1) * 2),
            damping,
            anchor_strength,
            solver_iterations,
        };

        let idx = |c: usize, r: usize| r * cols + c;
        for r in 0..rows {
            for c in 0..cols {
                let x = (c as f32 / (cols - 1) as f32 - 0.5) * size.x;
                let y = (r as f32 / (rows - 1) as f32 - 0.5) * size.y;
                let u = c as f32 / (cols - 1) as f32;
                let v = 1.0 - r as f32 / (rows - 1) as f32;
                mesh.add_vertex(Vec3::new(x, y, 0.0), Vec2::new(u, v));
            }
        }

        for r in 0..rows {
            for c in 0..cols {
                // Structural constraints (direct grid neighbors).
                if c + 1 < cols {
                    mesh.add_constraint(idx(c, r), idx(c + 1, r));
                }
                if r + 1 < rows {
                    mesh.add_constraint(idx(c, r), idx(c, r + 1));
                }
                // Shear constraints (diagonal neighbors) prevent the grid from collapsing.
                if c + 1 < cols && r + 1 < rows {
                    mesh.add_constraint(idx(c, r), idx(c + 1, r + 1));
                    mesh.add_constraint(idx(c + 1, r), idx(c, r + 1));
                }
                // Two triangles per quad, winding matching the renderer's
                // old grid-formula index buffer exactly.
                if c + 1 < cols && r + 1 < rows {
                    mesh.add_face(idx(c, r), idx(c + 1, r), idx(c, r + 1));
                    mesh.add_face(idx(c + 1, r), idx(c + 1, r + 1), idx(c, r + 1));
                }
            }
        }

        mesh
    }

    /// Appends a new particle and returns its index.
    pub fn add_vertex(&mut self, pos: Vec3, uv: Vec2) -> usize {
        self.particles.push(Particle {
            pos,
            prev_pos: pos,
            rest_pos: pos,
            inv_mass: 1.0,
            uv,
        });
        self.particles.len() - 1
    }

    /// Adds a distance constraint between two existing particles, with
    /// `rest_length` computed from their current positions.
    pub fn add_constraint(&mut self, a: usize, b: usize) {
        let rest_length = self.particles[a].pos.distance(self.particles[b].pos);
        self.constraints
            .push(DistanceConstraint { a, b, rest_length });
    }

    /// Adds a triangle face referencing three existing particles.
    pub fn add_face(&mut self, a: usize, b: usize, c: usize) {
        self.faces.push([a, b, c]);
    }

    /// Removes a particle and every constraint/face referencing it, fixing
    /// up any surviving constraint/face that referenced the particle
    /// `swap_remove` moves into `index`'s old slot.
    ///
    /// Callers must not hold onto a particle index (e.g. a `usize` from
    /// `particles_near`, captured across a drag gesture) across a call to
    /// this -- removal can silently renumber the particle that used to sit
    /// at the end of `particles`.
    pub fn remove_vertex(&mut self, index: usize) {
        self.constraints.retain(|c| c.a != index && c.b != index);
        self.faces.retain(|f| !f.contains(&index));

        let last = self.particles.len() - 1;
        self.particles.swap_remove(index);
        if index != last {
            for c in &mut self.constraints {
                if c.a == last {
                    c.a = index;
                }
                if c.b == last {
                    c.b = index;
                }
            }
            for f in &mut self.faces {
                for v in f.iter_mut() {
                    if *v == last {
                        *v = index;
                    }
                }
            }
        }
    }

    /// Casts a ray (`ray_origin` + `ray_dir`, both local-space) and
    /// returns the index and hit point of the face it strikes nearest
    /// along the ray, or `None` if it misses every face. Each face is
    /// tested against its own plane (defined by its 3 *current* corner
    /// positions, which need not be coplanar with any other face's plane
    /// -- see `barycentric`'s doc), so this stays correct once vertices
    /// have been pushed off the mesh's originally-flat shape.
    pub fn face_containing(&self, ray_origin: Vec3, ray_dir: Vec3) -> Option<(usize, Vec3)> {
        let mut best: Option<(usize, Vec3, f32)> = None;
        for (face_index, &[a, b, c]) in self.faces.iter().enumerate() {
            let pa = self.particles[a].pos;
            let pb = self.particles[b].pos;
            let pc = self.particles[c].pos;

            let normal = (pb - pa).cross(pc - pa);
            if normal.length_squared() < 1e-10 {
                continue; // degenerate/zero-area face
            }
            let normal = normal.normalize();
            let denom = ray_dir.dot(normal);
            if denom.abs() < 1e-6 {
                continue; // ray parallel to this face's plane
            }
            let t = (pa - ray_origin).dot(normal) / denom;
            if t < 0.0 {
                continue; // face is behind the ray's origin
            }
            let hit = ray_origin + ray_dir * t;
            let Some((u, v, w)) = barycentric(pa, pb, pc, hit) else {
                continue;
            };
            if u < -BARYCENTRIC_EPSILON || v < -BARYCENTRIC_EPSILON || w < -BARYCENTRIC_EPSILON {
                continue;
            }
            if best.is_none_or(|(_, _, best_t)| t < best_t) {
                best = Some((face_index, hit, t));
            }
        }
        best.map(|(face_index, hit, _)| (face_index, hit))
    }

    /// Splits the face at `face_index` into 3 triangles around a new
    /// vertex at `pos` ("poke" -- as opposed to an edge split, this never
    /// needs to touch a neighboring face across a shared edge, so it's
    /// always valid regardless of what's adjacent). The new vertex's `uv`
    /// is barycentric-interpolated from the split face's 3 corners, so
    /// the texture stays continuous across the split. Returns the new
    /// vertex's index.
    ///
    /// Unlike `remove_vertex`, this never invalidates an existing
    /// particle/face index: `add_vertex` always appends, and the 3
    /// replacement faces reuse `faces[face_index]`'s own slot for one and
    /// `push` the other two.
    pub fn split_face(&mut self, face_index: usize, pos: Vec3) -> usize {
        let [a, b, c] = self.faces[face_index];
        let pa = self.particles[a].pos;
        let pb = self.particles[b].pos;
        let pc = self.particles[c].pos;
        let (u, v, w) = barycentric(pa, pb, pc, pos).unwrap_or((1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0));
        let uv = self.particles[a].uv * u + self.particles[b].uv * v + self.particles[c].uv * w;

        let new_vertex = self.add_vertex(pos, uv);
        self.add_constraint(new_vertex, a);
        self.add_constraint(new_vertex, b);
        self.add_constraint(new_vertex, c);

        self.faces[face_index] = [a, b, new_vertex];
        self.faces.push([b, c, new_vertex]);
        self.faces.push([c, a, new_vertex]);
        new_vertex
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
    pub fn particles_near(&self, point: Vec3, radius: f32) -> Vec<usize> {
        self.particles
            .iter()
            .enumerate()
            .filter(|(_, p)| p.pos.distance(point) <= radius)
            .map(|(i, _)| i)
            .collect()
    }

    /// Displaces particles within `radius` of `center` by `offset` to trigger physics dynamics.
    pub fn pluck(&mut self, center: Vec3, radius: f32, offset: Vec3) {
        for i in self.particles_near(center, radius) {
            self.particles[i].pos += offset;
        }
    }

    /// Returns the single closest particle to `point` within `radius`, or
    /// `None` if none are that close. Unlike `particles_near`, which
    /// returns every particle in range (deliberately, for "grab a clump"
    /// dragging), this always picks the *nearest* one -- for actions like
    /// pin-toggle or delete, where acting on an arbitrary particle among
    /// several nearby ones (whichever happened to iterate first) instead
    /// of the one actually under the cursor is surprising, not useful.
    pub fn nearest_particle(&self, point: Vec3, radius: f32) -> Option<usize> {
        self.particles
            .iter()
            .enumerate()
            .map(|(i, p)| (i, p.pos.distance(point)))
            .filter(|&(_, dist)| dist <= radius)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_grid_builds_expected_particle_and_face_counts() {
        let mesh = PbdMesh::new_grid(4, 3, Vec2::new(1.0, 1.0), 0.9, 100.0, 4);
        assert_eq!(mesh.particles.len(), 4 * 3);
        assert_eq!(mesh.faces.len(), (4 - 1) * (3 - 1) * 2);
    }

    #[test]
    fn new_grid_first_quad_face_winding_and_uv_match_closed_form() {
        let mesh = PbdMesh::new_grid(4, 3, Vec2::new(1.0, 1.0), 0.9, 100.0, 4);
        let idx = |c: usize, r: usize| r * 4 + c;
        // First quad (c=0,r=0): two triangles, same winding the old
        // grid-formula index buffer used to emit.
        assert_eq!(mesh.faces[0], [idx(0, 0), idx(1, 0), idx(0, 1)]);
        assert_eq!(mesh.faces[1], [idx(1, 0), idx(1, 1), idx(0, 1)]);

        // uv = (c/(cols-1), 1 - r/(rows-1)).
        let p = &mesh.particles[idx(2, 1)];
        assert!((p.uv.x - 2.0 / 3.0).abs() < 1e-6);
        assert!((p.uv.y - (1.0 - 1.0 / 2.0)).abs() < 1e-6);
    }

    #[test]
    fn remove_vertex_drops_references_and_fixes_up_swapped_index() {
        let mut mesh = PbdMesh {
            particles: Vec::new(),
            constraints: Vec::new(),
            faces: Vec::new(),
            damping: 0.9,
            anchor_strength: 100.0,
            solver_iterations: 4,
        };
        let a = mesh.add_vertex(Vec3::new(0.0, 0.0, 0.0), Vec2::ZERO);
        let b = mesh.add_vertex(Vec3::new(1.0, 0.0, 0.0), Vec2::ZERO);
        let c = mesh.add_vertex(Vec3::new(0.0, 1.0, 0.0), Vec2::ZERO);
        mesh.add_constraint(a, b);
        mesh.add_constraint(b, c);
        mesh.add_face(a, b, c);

        // Removing `b` (the middle index) should drop both constraints
        // (each references b) and the face, and swap the last particle
        // (`c`) into `b`'s old slot without leaving any dangling index.
        mesh.remove_vertex(b);

        assert_eq!(mesh.particles.len(), 2);
        assert!(mesh.constraints.is_empty());
        assert!(mesh.faces.is_empty());
        for constraint in &mesh.constraints {
            assert!(constraint.a < mesh.particles.len());
            assert!(constraint.b < mesh.particles.len());
        }
    }

    #[test]
    fn remove_vertex_fixes_up_surviving_constraint_referencing_swapped_particle() {
        let mut mesh = PbdMesh {
            particles: Vec::new(),
            constraints: Vec::new(),
            faces: Vec::new(),
            damping: 0.9,
            anchor_strength: 100.0,
            solver_iterations: 4,
        };
        let a = mesh.add_vertex(Vec3::new(0.0, 0.0, 0.0), Vec2::ZERO);
        let b = mesh.add_vertex(Vec3::new(1.0, 0.0, 0.0), Vec2::ZERO);
        let c = mesh.add_vertex(Vec3::new(0.0, 1.0, 0.0), Vec2::ZERO);
        // Only a-c references the last particle (c); a-b doesn't touch it.
        mesh.add_constraint(a, b);
        mesh.add_constraint(a, c);

        // Remove `a` (index 0): `c` (the last particle) gets swapped into
        // slot 0, so the surviving a-c constraint must now read as
        // (0, 0)... but a-c is dropped too since it referenced `a`. Use a
        // constraint that *doesn't* reference the removed vertex instead:
        // b-c, which must end up pointing at c's new index (0).
        mesh.add_constraint(b, c);
        mesh.remove_vertex(a);

        assert_eq!(mesh.particles.len(), 2);
        for constraint in &mesh.constraints {
            assert!(constraint.a < mesh.particles.len());
            assert!(constraint.b < mesh.particles.len());
        }
        // The b-c constraint should survive (neither endpoint was `a`) and
        // have had any reference to the old last-index (2, i.e. `c`)
        // remapped to c's new index (0).
        let survived = mesh.constraints.iter().any(|constraint| {
            let ends = [constraint.a, constraint.b];
            ends.contains(&b) && ends.contains(&0)
        });
        assert!(
            survived,
            "b-c constraint should survive with c remapped to index 0"
        );
    }

    fn triangle_mesh() -> PbdMesh {
        let mut mesh = PbdMesh {
            particles: Vec::new(),
            constraints: Vec::new(),
            faces: Vec::new(),
            damping: 0.9,
            anchor_strength: 100.0,
            solver_iterations: 4,
        };
        let a = mesh.add_vertex(Vec3::new(0.0, 0.0, 0.0), Vec2::new(0.0, 0.0));
        let b = mesh.add_vertex(Vec3::new(2.0, 0.0, 0.0), Vec2::new(1.0, 0.0));
        let c = mesh.add_vertex(Vec3::new(0.0, 2.0, 0.0), Vec2::new(0.0, 1.0));
        mesh.add_face(a, b, c);
        mesh
    }

    /// Straight-down ray (`-Z`) through local `(x, y)`, from well above any
    /// mesh geometry this file's tests use.
    fn ray_straight_down_through(x: f32, y: f32) -> (Vec3, Vec3) {
        (Vec3::new(x, y, 10.0), Vec3::new(0.0, 0.0, -1.0))
    }

    #[test]
    fn face_containing_finds_interior_point_and_misses_outside_point() {
        let mesh = triangle_mesh();
        let (origin, dir) = ray_straight_down_through(0.5, 0.5);
        let (face_index, hit) = mesh
            .face_containing(origin, dir)
            .expect("ray should hit the flat triangle");
        assert_eq!(face_index, 0);
        assert!((hit - Vec3::new(0.5, 0.5, 0.0)).length() < 1e-5);

        let (miss_origin, miss_dir) = ray_straight_down_through(5.0, 5.0);
        assert_eq!(mesh.face_containing(miss_origin, miss_dir), None);
    }

    #[test]
    fn face_containing_hits_non_planar_triangle_at_correct_depth() {
        // Same a/b as `triangle_mesh`, but c raised to z=1 -- the face's
        // plane is z = y/2, so a straight-down ray through (0.5, 0.5)
        // should hit at z=0.25, not z=0.
        let mut mesh = PbdMesh {
            particles: Vec::new(),
            constraints: Vec::new(),
            faces: Vec::new(),
            damping: 0.9,
            anchor_strength: 100.0,
            solver_iterations: 4,
        };
        let a = mesh.add_vertex(Vec3::new(0.0, 0.0, 0.0), Vec2::ZERO);
        let b = mesh.add_vertex(Vec3::new(2.0, 0.0, 0.0), Vec2::ZERO);
        let c = mesh.add_vertex(Vec3::new(0.0, 2.0, 1.0), Vec2::ZERO);
        mesh.add_face(a, b, c);

        let (origin, dir) = ray_straight_down_through(0.5, 0.5);
        let (face_index, hit) = mesh
            .face_containing(origin, dir)
            .expect("ray should hit the tilted triangle");
        assert_eq!(face_index, 0);
        assert!((hit - Vec3::new(0.5, 0.5, 0.25)).length() < 1e-5);
    }

    #[test]
    fn split_face_produces_expected_counts_and_interpolated_uv() {
        let mut mesh = triangle_mesh();
        // Centroid of (0,0),(2,0),(0,2) is (2/3, 2/3) -- equal barycentric
        // weights, so uv should be the average of the 3 corner uvs.
        let centroid = Vec3::new(2.0 / 3.0, 2.0 / 3.0, 0.0);
        let new_vertex = mesh.split_face(0, centroid);

        assert_eq!(mesh.particles.len(), 4);
        assert_eq!(mesh.faces.len(), 3);
        assert_eq!(mesh.constraints.len(), 3);
        assert_eq!(new_vertex, 3);

        let uv = mesh.particles[new_vertex].uv;
        assert!((uv.x - 1.0 / 3.0).abs() < 1e-5);
        assert!((uv.y - 1.0 / 3.0).abs() < 1e-5);

        for face in &mesh.faces {
            assert!(face.contains(&new_vertex));
        }
    }

    #[test]
    fn nearest_particle_picks_the_closest_one_in_range_not_just_any() {
        let mut mesh = PbdMesh {
            particles: Vec::new(),
            constraints: Vec::new(),
            faces: Vec::new(),
            damping: 0.9,
            anchor_strength: 100.0,
            solver_iterations: 4,
        };
        // Both are within a generous radius of the query point, but `far`
        // is added first -- a naive "first in range" pick would return it
        // instead of the actually-closer `near`.
        let far = mesh.add_vertex(Vec3::new(0.9, 0.0, 0.0), Vec2::ZERO);
        let near = mesh.add_vertex(Vec3::new(0.1, 0.0, 0.0), Vec2::ZERO);

        assert_eq!(mesh.nearest_particle(Vec3::ZERO, 1.0), Some(near));
        assert_ne!(mesh.nearest_particle(Vec3::ZERO, 1.0), Some(far));
        assert_eq!(mesh.nearest_particle(Vec3::ZERO, 0.05), None);
    }
}
