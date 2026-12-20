//! 2D viewport camera mapping character pixels (y down) to viewport pixels (y down).

use glam::{Affine2, Vec2};

pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 32.0;
const FIT_PADDING: f32 = 0.82;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera2D {
    /// Point in character space placed at the center of the viewport.
    pub center: Vec2,
    /// Viewport pixels per character pixel.
    pub zoom: f32,
}

impl Default for Camera2D {
    fn default() -> Self {
        Self {
            center: Vec2::new(256.0, 256.0),
            zoom: 1.0,
        }
    }
}

impl Camera2D {
    /// Centers the canvas `(0, 0)..canvas` inside `viewport` with comfortable margin.
    pub fn fit_canvas(&mut self, canvas: Vec2, viewport: Vec2) {
        let canvas = canvas.max(Vec2::splat(1.0));
        let viewport = viewport.max(Vec2::splat(1.0));
        self.center = canvas * 0.5;
        let fit = (viewport * FIT_PADDING / canvas).min_element();
        self.zoom = fit.clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Affine transform mapping character pixels to viewport pixels.
    pub fn character_to_viewport(&self, viewport: Vec2) -> Affine2 {
        let half = viewport * 0.5;
        Affine2::from_scale_angle_translation(
            Vec2::splat(self.zoom),
            0.0,
            half - self.center * self.zoom,
        )
    }

    /// Maps a viewport pixel coordinate to character space.
    pub fn screen_to_character(&self, screen: Vec2, viewport: Vec2) -> Vec2 {
        (screen - viewport * 0.5) / self.zoom + self.center
    }

    /// Maps a character-space point to viewport pixel coordinates.
    #[cfg(test)]
    pub fn character_to_screen(&self, point: Vec2, viewport: Vec2) -> Vec2 {
        (point - self.center) * self.zoom + viewport * 0.5
    }

    /// Pans the camera by a viewport-pixel drag delta (dragging right moves the
    /// canvas right, i.e., shifts `center` left in character space).
    pub fn pan_by_screen_delta(&mut self, delta_screen: Vec2) {
        self.center -= delta_screen / self.zoom;
    }

    /// Zooms by `factor` while keeping the character-space point under `cursor`
    /// fixed on screen.
    pub fn zoom_at(&mut self, cursor: Vec2, factor: f32, viewport: Vec2) {
        let before = self.screen_to_character(cursor, viewport);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let after = self.screen_to_character(cursor, viewport);
        self.center += before - after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_and_character_conversions_round_trip() {
        let mut cam = Camera2D::default();
        let viewport = Vec2::new(1000.0, 800.0);
        cam.fit_canvas(Vec2::new(256.0, 320.0), viewport);

        let pt = Vec2::new(73.5, 198.25);
        let screen = cam.character_to_screen(pt, viewport);
        let back = cam.screen_to_character(screen, viewport);
        assert!((back - pt).length() < 1e-4);

        let from_affine = cam.character_to_viewport(viewport).transform_point2(pt);
        assert!((from_affine - screen).length() < 1e-4);
    }

    #[test]
    fn zoom_at_keeps_cursor_anchor_stationary() {
        let mut cam = Camera2D::default();
        let viewport = Vec2::new(1280.0, 720.0);
        cam.fit_canvas(Vec2::new(400.0, 400.0), viewport);

        let cursor = Vec2::new(920.0, 210.0);
        let before = cam.screen_to_character(cursor, viewport);
        cam.zoom_at(cursor, 1.5, viewport);
        let after = cam.screen_to_character(cursor, viewport);
        assert!((before - after).length() < 1e-4);
    }

    #[test]
    fn pan_moves_world_with_cursor() {
        let mut cam = Camera2D {
            center: Vec2::new(100.0, 100.0),
            zoom: 2.0,
        };
        cam.pan_by_screen_delta(Vec2::new(40.0, -20.0));
        assert_eq!(cam.center, Vec2::new(80.0, 110.0));
    }
}
