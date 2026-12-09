//! Unified HiDPI logical <-> physical pixel <-> Stage world coordinate adapter (Audit A-10).

use egui::{Pos2, Rect, Vec2};
use kurbo::{Affine, Point};

/// Minimum allowed interactive zoom (10%).
pub const MIN_STAGE_ZOOM: f64 = 0.1;
/// Maximum allowed interactive zoom (1600%).
pub const MAX_STAGE_ZOOM: f64 = 16.0;

/// Single source of truth translating between:
/// - `egui` logical screen points (`Pos2`),
/// - physical framebuffer/texture pixels (`[f64; 2]` relative to viewport top-left),
/// - Stage world coordinates (`kurbo::Point`, origin at Stage top-left).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageViewportTransform {
    /// Viewport rectangle in logical `egui` points.
    pub viewport_rect: Rect,
    /// HiDPI display scale factor (`egui::Context::pixels_per_point`).
    pub pixels_per_point: f32,
    /// Stage width in world units (e.g. `1920.0`).
    pub stage_width: f64,
    /// Stage height in world units (e.g. `1080.0`).
    pub stage_height: f64,
    /// Zoom factor (`1.0` = 100% logical point per stage unit).
    pub zoom: f64,
    /// Stage world point anchored at the center of `viewport_rect`.
    pub center_stage: Point,
}

impl StageViewportTransform {
    /// Creates a new transform centered on the stage at 100% zoom.
    pub fn new(stage_width: u32, stage_height: u32) -> Self {
        let w = f64::from(stage_width.max(1));
        let h = f64::from(stage_height.max(1));
        Self {
            viewport_rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0)),
            pixels_per_point: 1.0,
            stage_width: w,
            stage_height: h,
            zoom: 1.0,
            center_stage: Point::new(w * 0.5, h * 0.5),
        }
    }

    /// Updates viewport rect, HiDPI scale, and stage dimensions.
    pub fn update_metrics(
        &mut self,
        viewport_rect: Rect,
        pixels_per_point: f32,
        stage_width: u32,
        stage_height: u32,
    ) {
        self.viewport_rect = viewport_rect;
        self.pixels_per_point = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        self.stage_width = f64::from(stage_width.max(1));
        self.stage_height = f64::from(stage_height.max(1));
    }

    /// Updates only the stage dimensions (e.g. immediately after Document Settings changes).
    pub fn set_stage_size(&mut self, stage_width: u32, stage_height: u32) {
        self.stage_width = f64::from(stage_width.max(1));
        self.stage_height = f64::from(stage_height.max(1));
    }

    /// Centers the stage and fits it comfortably inside `viewport_rect` with `padding_pts` margin.
    pub fn fit_stage(&mut self, padding_pts: f32) {
        let avail_w = f64::from((self.viewport_rect.width() - padding_pts * 2.0).max(16.0));
        let avail_h = f64::from((self.viewport_rect.height() - padding_pts * 2.0).max(16.0));
        let zx = avail_w / self.stage_width;
        let zy = avail_h / self.stage_height;
        self.zoom = zx.min(zy).clamp(MIN_STAGE_ZOOM, MAX_STAGE_ZOOM);
        self.center_stage = Point::new(self.stage_width * 0.5, self.stage_height * 0.5);
    }

    /// Resets zoom to 100% (`1.0`) centered on the stage.
    pub fn reset_100(&mut self) {
        self.zoom = 1.0;
        self.center_stage = Point::new(self.stage_width * 0.5, self.stage_height * 0.5);
    }

    /// Converts a logical `egui::Pos2` in screen coordinates to Stage world coordinates.
    pub fn screen_to_stage(&self, screen_pos: Pos2) -> Point {
        let vp_center = self.viewport_rect.center();
        let inv_z = 1.0 / self.zoom.max(MIN_STAGE_ZOOM);
        let sx = self.center_stage.x + f64::from(screen_pos.x - vp_center.x) * inv_z;
        let sy = self.center_stage.y + f64::from(screen_pos.y - vp_center.y) * inv_z;
        Point::new(sx, sy)
    }

    /// Converts a Stage world point into logical `egui::Pos2` screen coordinates.
    pub fn stage_to_screen(&self, stage_pos: Point) -> Pos2 {
        let vp_center = self.viewport_rect.center();
        let x = vp_center.x + ((stage_pos.x - self.center_stage.x) * self.zoom) as f32;
        let y = vp_center.y + ((stage_pos.y - self.center_stage.y) * self.zoom) as f32;
        Pos2::new(x, y)
    }

    /// Converts a logical `egui::Pos2` into viewport-local physical pixel coordinates.
    #[allow(dead_code)]
    pub fn logical_to_physical(&self, screen_pos: Pos2) -> [f64; 2] {
        let ppp = f64::from(self.pixels_per_point);
        [
            f64::from(screen_pos.x - self.viewport_rect.min.x) * ppp,
            f64::from(screen_pos.y - self.viewport_rect.min.y) * ppp,
        ]
    }

    /// Converts viewport-local physical pixel coordinates back into logical `egui::Pos2`.
    #[allow(dead_code)]
    pub fn physical_to_logical(&self, phys_pos: [f64; 2]) -> Pos2 {
        let ppp = f64::from(self.pixels_per_point.max(0.01));
        Pos2::new(
            self.viewport_rect.min.x + (phys_pos[0] / ppp) as f32,
            self.viewport_rect.min.y + (phys_pos[1] / ppp) as f32,
        )
    }

    /// Converts viewport-local physical pixel coordinates directly to Stage world coordinates.
    #[allow(dead_code)]
    pub fn physical_to_stage(&self, phys_pos: [f64; 2]) -> Point {
        self.screen_to_stage(self.physical_to_logical(phys_pos))
    }

    /// Converts Stage world coordinates directly to viewport-local physical pixel coordinates.
    #[allow(dead_code)]
    pub fn stage_to_physical(&self, stage_pos: Point) -> [f64; 2] {
        self.logical_to_physical(self.stage_to_screen(stage_pos))
    }

    /// Physical pixel dimensions `(width, height)` of the offscreen render target, clamped `>= 1`.
    pub fn viewport_physical_size(&self) -> [u32; 2] {
        let ppp = self.pixels_per_point.max(0.5);
        let w = (self.viewport_rect.width().max(1.0) * ppp)
            .round()
            .clamp(1.0, 8192.0) as u32;
        let h = (self.viewport_rect.height().max(1.0) * ppp)
            .round()
            .clamp(1.0, 8192.0) as u32;
        [w, h]
    }

    /// Returns the `kurbo::Affine` mapping Stage world coordinates to viewport physical pixels.
    pub fn stage_to_viewport_physical_affine(&self) -> Affine {
        let [phys_w, phys_h] = self.viewport_physical_size();
        let scale = self.zoom * f64::from(self.pixels_per_point);
        Affine::translate((f64::from(phys_w) * 0.5, f64::from(phys_h) * 0.5))
            * Affine::scale(scale)
            * Affine::translate((-self.center_stage.x, -self.center_stage.y))
    }

    /// Zooms by `factor` while keeping the stage point under `cursor_screen` fixed.
    pub fn zoom_at_screen_pos(&mut self, factor: f64, cursor_screen: Pos2) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let world_before = self.screen_to_stage(cursor_screen);
        let new_zoom = (self.zoom * factor).clamp(MIN_STAGE_ZOOM, MAX_STAGE_ZOOM);
        self.zoom = new_zoom;
        let vp_center = self.viewport_rect.center();
        let dx = f64::from(cursor_screen.x - vp_center.x) / new_zoom;
        let dy = f64::from(cursor_screen.y - vp_center.y) / new_zoom;
        self.center_stage = Point::new(world_before.x - dx, world_before.y - dy);
    }

    /// Sets an exact zoom factor while keeping `center_stage` anchored.
    pub fn set_zoom(&mut self, new_zoom: f64) {
        if new_zoom.is_finite() && new_zoom > 0.0 {
            self.zoom = new_zoom.clamp(MIN_STAGE_ZOOM, MAX_STAGE_ZOOM);
        }
    }

    /// Pans the viewport by a logical screen drag delta (`egui::Vec2`).
    pub fn pan_by_screen_delta(&mut self, delta: Vec2) {
        let inv_z = 1.0 / self.zoom.max(MIN_STAGE_ZOOM);
        self.center_stage.x -= f64::from(delta.x) * inv_z;
        self.center_stage.y -= f64::from(delta.y) * inv_z;
    }

    /// Returns the Stage rectangle `(0, 0, stage_width, stage_height)` in logical screen coordinates.
    pub fn stage_bounds_screen_rect(&self) -> Rect {
        let min = self.stage_to_screen(Point::ZERO);
        let max = self.stage_to_screen(Point::new(self.stage_width, self.stage_height));
        Rect::from_min_max(min, max)
    }

    /// Converts a logical screen pixel tolerance (e.g. `8.0` px) into Stage world units.
    pub fn screen_tolerance_to_stage(&self, screen_px: f64) -> f64 {
        (screen_px / self.zoom.max(MIN_STAGE_ZOOM)).max(0.5)
    }
}
