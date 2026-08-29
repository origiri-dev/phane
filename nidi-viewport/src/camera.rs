//! Free-orbit perspective camera, standalone from `nidi_core::Scene` (no
//! `NodeId`, doesn't participate in the Transform hierarchy) -- see
//! `docs/2026-08-29-review.md` and `.agents/tasks/editor-editing-workflow.md`
//! for why. Replaces `mesh_render`'s old flat scale+pan "camera".

use glam::{Mat4, Vec2, Vec3, Vec4};

/// Orbits `target` at `distance`, looking at it from `yaw`/`pitch` around
/// it. `yaw`/`pitch` are both zero for the same front-on view the old flat
/// renderer showed (eye directly on +Z from `target`, +Y up), so switching
/// to this camera doesn't visually jump the default view.
pub struct Camera {
    pub target: Vec3,
    /// Radians, rotation around the world +Y axis.
    pub yaw: f32,
    /// Radians, clamped away from the poles (see `PITCH_LIMIT`) so orbiting
    /// can't flip the camera upside down.
    pub pitch: f32,
    pub distance: f32,
    pub fov_y_radians: f32,
    pub near: f32,
    pub far: f32,
}

const PITCH_LIMIT: f32 = 89.0_f32.to_radians();
pub const DOLLY_MIN: f32 = 1.0;
pub const DOLLY_MAX: f32 = 20.0;
/// Radians of yaw/pitch per pixel of drag.
const ORBIT_SPEED: f32 = 0.005;

impl Default for Camera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            fov_y_radians: 45.0_f32.to_radians(),
            near: 0.1,
            far: 100.0,
        }
    }
}

impl Camera {
    pub fn eye(&self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        let offset = Vec3::new(
            self.distance * cos_pitch * sin_yaw,
            self.distance * sin_pitch,
            self.distance * cos_pitch * cos_yaw,
        );
        self.target + offset
    }

    pub fn view_matrix(&self) -> Mat4 {
        glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Y)
    }

    /// Uses the `opengl` NDC convention (Z in `-1..1`), matching what
    /// `screen_to_ray` assumes when unprojecting near/far points.
    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        glam::camera::rh::proj::opengl::perspective(self.fov_y_radians, aspect, self.near, self.far)
    }

    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        self.projection_matrix(aspect) * self.view_matrix()
    }

    /// Sets yaw/pitch from a fixed `(start_yaw, start_pitch)` plus the
    /// cursor's total movement in item-local pixels since the drag
    /// gesture started, rather than accumulating per-move deltas -- same
    /// start-relative convention the old pan code used for its offset
    /// (see `MeshRenderer::orbit_start_yaw_pitch`), so re-entering the
    /// same cursor position always yields the same orientation regardless
    /// of how many move events happened in between.
    pub fn orbit_from(
        &mut self,
        start_yaw: f32,
        start_pitch: f32,
        delta_x_px: f32,
        delta_y_px: f32,
    ) {
        self.yaw = start_yaw - delta_x_px * ORBIT_SPEED;
        self.pitch = (start_pitch + delta_y_px * ORBIT_SPEED).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }

    pub fn dolly(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(DOLLY_MIN, DOLLY_MAX);
    }

    /// Forward-facing basis vectors (eye -> target, and world +Y projected
    /// perpendicular to it), used by `pan_from` to translate `target` in
    /// screen-aligned directions regardless of the current yaw/pitch.
    fn right(&self) -> Vec3 {
        let forward = (self.target - self.eye()).normalize();
        forward.cross(Vec3::Y).normalize()
    }

    fn up(&self, forward: Vec3, right: Vec3) -> Vec3 {
        right.cross(forward).normalize()
    }

    /// Sets `target` from a fixed `start_target` plus the cursor's total
    /// movement in item-local pixels since the drag gesture started (same
    /// start-relative convention as `orbit_from`). Speed is derived from
    /// `fov_y_radians`/`distance`/`viewport_height` so a pixel of drag maps
    /// to a roughly constant world-space distance at the target's own
    /// depth -- consistent "grab and drag the canvas" feel at any zoom
    /// level, rather than a fixed pixels-per-unit constant.
    pub fn pan_from(
        &mut self,
        start_target: Vec3,
        delta_x_px: f32,
        delta_y_px: f32,
        viewport_height: f32,
    ) {
        if viewport_height <= 0.0 {
            return;
        }
        let forward = (self.target - self.eye()).normalize();
        let right = self.right();
        let up = self.up(forward, right);
        let units_per_px = 2.0 * self.distance * (self.fov_y_radians * 0.5).tan() / viewport_height;
        self.target =
            start_target - right * delta_x_px * units_per_px + up * delta_y_px * units_per_px;
    }
}

/// Projects a world-space point through `view_proj` to item-local pixel
/// coordinates -- the space `mesh_render`'s vertex shader expects (see
/// `viewport_render_item.cpp`'s `mvp`, which maps item-local pixels to
/// clip space; this function's output is what gets multiplied by that
/// `mvp`, unchanged from the old flat-scale renderer's convention).
pub fn project_to_screen(world_pos: Vec3, view_proj: Mat4, width: f32, height: f32) -> Vec2 {
    let clip = view_proj * Vec4::new(world_pos.x, world_pos.y, world_pos.z, 1.0);
    let ndc = clip.truncate() / clip.w;
    Vec2::new(
        (ndc.x * 0.5 + 0.5) * width,
        (1.0 - (ndc.y * 0.5 + 0.5)) * height,
    )
}

/// Unprojects an item-local pixel coordinate into a world-space ray
/// (origin + normalized direction), for ray-casting mouse picks against
/// scene geometry. `inverse_view_proj` must be the inverse of the same
/// `view_proj` matrix `project_to_screen` uses. Assumes the OpenGL-style
/// NDC z range (-1..1), which is what `Camera::projection_matrix` builds.
pub fn screen_to_ray(
    screen_x: f32,
    screen_y: f32,
    width: f32,
    height: f32,
    inverse_view_proj: Mat4,
) -> (Vec3, Vec3) {
    let ndc_x = (screen_x / width) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_y / height) * 2.0;
    let unproject = |ndc_z: f32| -> Vec3 {
        let world = inverse_view_proj * Vec4::new(ndc_x, ndc_y, ndc_z, 1.0);
        world.truncate() / world.w
    };
    let near_point = unproject(-1.0);
    let far_point = unproject(1.0);
    let dir = (far_point - near_point).normalize();
    (near_point, dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_camera_projects_origin_to_viewport_center() {
        let camera = Camera::default();
        let view_proj = camera.view_projection(16.0 / 9.0);
        let screen = project_to_screen(Vec3::ZERO, view_proj, 1600.0, 900.0);
        assert!((screen.x - 800.0).abs() < 0.01);
        assert!((screen.y - 450.0).abs() < 0.01);
    }

    #[test]
    fn screen_to_ray_center_points_from_eye_toward_target() {
        let camera = Camera::default();
        let view_proj = camera.view_projection(16.0 / 9.0);
        let (origin, dir) = screen_to_ray(800.0, 450.0, 1600.0, 900.0, view_proj.inverse());
        let expected_dir = (camera.target - camera.eye()).normalize();
        assert!((dir - expected_dir).length() < 0.01);
        assert!((origin - camera.eye()).length() < 0.5);
    }

    #[test]
    fn pan_from_moves_target_perpendicular_to_view_and_is_start_relative() {
        let mut camera = Camera::default();
        let start_target = camera.target;
        // Default view looks down -Z (yaw=0/pitch=0), so a purely
        // horizontal drag should move target along world X only.
        camera.pan_from(start_target, 100.0, 0.0, 900.0);
        assert!(camera.target.x.abs() > 0.0);
        assert!(camera.target.y.abs() < 1e-4);
        assert!(camera.target.z.abs() < 1e-4);

        // Start-relative: panning again from the same start with double the
        // delta should land at exactly double the offset, not accumulate
        // on top of the first call's result.
        let first = camera.target;
        camera.pan_from(start_target, 200.0, 0.0, 900.0);
        assert!((camera.target.x - 2.0 * first.x).abs() < 1e-4);
    }

    #[test]
    fn orbit_and_dolly_stay_within_bounds() {
        let mut camera = Camera::default();
        camera.orbit_from(0.0, 0.0, 1_000_000.0, 1_000_000.0);
        assert!(camera.pitch <= PITCH_LIMIT);
        camera.dolly(1000.0);
        assert_eq!(camera.distance, DOLLY_MAX);
        camera.dolly(0.0001);
        assert_eq!(camera.distance, DOLLY_MIN);
    }
}
