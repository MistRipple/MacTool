/// EXIF orientation values 1..=8 (per TIFF / JEITA CP-3451 spec).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExifOrientation {
    #[default]
    Up = 1,
    UpMirrored = 2,
    Down = 3,
    DownMirrored = 4,
    LeftMirrored = 5,
    Right = 6,
    RightMirrored = 7,
    Left = 8,
}

impl ExifOrientation {
    pub fn from_u32(val: u32) -> Self {
        match val {
            1 => Self::Up,
            2 => Self::UpMirrored,
            3 => Self::Down,
            4 => Self::DownMirrored,
            5 => Self::LeftMirrored,
            6 => Self::Right,
            7 => Self::RightMirrored,
            8 => Self::Left,
            _ => Self::Up,
        }
    }

    /// True if EXIF orientation swaps width and height (90° or 270° rotated).
    pub fn swaps_dimensions(self) -> bool {
        matches!(
            self,
            Self::LeftMirrored | Self::Right | Self::RightMirrored | Self::Left
        )
    }

    /// Returns `(scale_x, scale_y, clockwise_radians)` for transforming raw pixel coordinates
    /// into upright display coordinates (assuming Y-up AppKit/CoreAnimation coordinate space).
    ///
    /// Note: in Y-up coordinates, a positive rotation angle rotates counter-clockwise,
    /// so clockwise rotation by `deg` uses `-deg.to_radians()`.
    pub fn transform_components(self) -> (f64, f64, f64) {
        use std::f64::consts::{FRAC_PI_2, PI};
        match self {
            Self::Up => (1.0, 1.0, 0.0),
            Self::UpMirrored => (-1.0, 1.0, 0.0),
            Self::Down => (1.0, 1.0, PI),
            Self::DownMirrored => (1.0, -1.0, 0.0),
            // Orientation 5: transpose (flip X then rotate 90° CCW, or scale(-1,1) + rot(-90°))
            Self::LeftMirrored => (-1.0, 1.0, FRAC_PI_2),
            // Orientation 6: 90° clockwise
            Self::Right => (1.0, 1.0, -FRAC_PI_2),
            // Orientation 7: transverse (flip X then rotate 90° CW)
            Self::RightMirrored => (-1.0, 1.0, -FRAC_PI_2),
            // Orientation 8: 90° counter-clockwise (270° clockwise)
            Self::Left => (1.0, 1.0, FRAC_PI_2),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoomMode {
    Fit,
    Custom(f64),
}

/// Pure math controller for image scaling, cursor-anchored zooming, panning, and rotation.
///
/// Scale convention:
/// - `scale == 1.0` means 100% actual pixels (`1 image pixel == 1 physical display pixel`).
/// - On a 2x Retina display (`backing_scale == 2.0`), an image of `1000x1000` px at `scale == 1.0`
///   renders at `500x500` logical AppKit points.
#[derive(Debug, Clone)]
pub struct Viewport {
    raw_width: f64,
    raw_height: f64,
    exif: ExifOrientation,
    rotation_quarters: i32, // 0, 1 (90° CW), 2 (180°), 3 (270° CW)
    mode: ZoomMode,
    pan_x: f64, // offset in logical view points from viewport center
    pan_y: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self::new(0.0, 0.0, ExifOrientation::Up)
    }
}

impl Viewport {
    pub const MAX_SCALE: f64 = 32.0;
    pub const MIN_ABSOLUTE_SCALE: f64 = 0.05;

    pub fn new(raw_width: f64, raw_height: f64, exif: ExifOrientation) -> Self {
        Self {
            raw_width,
            raw_height,
            exif,
            rotation_quarters: 0,
            mode: ZoomMode::Fit,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }

    pub fn has_image(&self) -> bool {
        self.raw_width > 0.0 && self.raw_height > 0.0
    }

    pub fn raw_size(&self) -> (f64, f64) {
        (self.raw_width, self.raw_height)
    }

    pub fn exif_orientation(&self) -> ExifOrientation {
        self.exif
    }

    pub fn rotation_quarters(&self) -> i32 {
        self.rotation_quarters
    }

    pub fn is_fit_mode(&self) -> bool {
        matches!(self.mode, ZoomMode::Fit)
    }

    /// Upright pixel dimensions after applying both EXIF orientation and user rotation.
    pub fn display_pixel_size(&self) -> (f64, f64) {
        let user_swaps = self.rotation_quarters.rem_euclid(2) == 1;
        let swaps = self.exif.swaps_dimensions() ^ user_swaps;
        if swaps {
            (self.raw_height, self.raw_width)
        } else {
            (self.raw_width, self.raw_height)
        }
    }

    /// Original EXIF-upright pixel dimensions (for HUD display, before temporary rotation).
    pub fn exif_pixel_size(&self) -> (u32, u32) {
        if self.exif.swaps_dimensions() {
            (
                self.raw_height.round() as u32,
                self.raw_width.round() as u32,
            )
        } else {
            (
                self.raw_width.round() as u32,
                self.raw_height.round() as u32,
            )
        }
    }

    /// Computes the "Fit to window" scale so the image always fills the viewport proportionally
    /// (both shrinking when the window gets smaller and enlarging when the window gets larger).
    pub fn fit_scale(&self, view_w: f64, view_h: f64, backing_scale: f64) -> f64 {
        if !self.has_image() || view_w <= 1.0 || view_h <= 1.0 {
            return 1.0;
        }
        let bs = backing_scale.max(1.0);
        let (dw, dh) = self.display_pixel_size();
        let fit_w = (view_w * bs) / dw;
        let fit_h = (view_h * bs) / dh;
        fit_w
            .min(fit_h)
            .clamp(Self::MIN_ABSOLUTE_SCALE, Self::MAX_SCALE)
    }

    /// Effective current scale (`1.0` = 100% actual pixels).
    pub fn current_scale(&self, view_w: f64, view_h: f64, backing_scale: f64) -> f64 {
        match self.mode {
            ZoomMode::Fit => self.fit_scale(view_w, view_h, backing_scale),
            ZoomMode::Custom(s) => s,
        }
    }

    /// Rendered bounding box size in logical view points.
    pub fn rendered_size_points(&self, view_w: f64, view_h: f64, backing_scale: f64) -> (f64, f64) {
        let bs = backing_scale.max(1.0);
        let scale = self.current_scale(view_w, view_h, bs);
        let (dw, dh) = self.display_pixel_size();
        ((dw * scale) / bs, (dh * scale) / bs)
    }

    /// Returns true if the rendered image exceeds the viewport on either axis and can be panned.
    pub fn can_pan(&self, view_w: f64, view_h: f64, backing_scale: f64) -> bool {
        let (rw, rh) = self.rendered_size_points(view_w, view_h, backing_scale);
        rw > view_w + 0.5 || rh > view_h + 0.5
    }

    pub fn pan(&self) -> (f64, f64) {
        (self.pan_x, self.pan_y)
    }

    pub fn set_fit(&mut self) {
        self.mode = ZoomMode::Fit;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    pub fn set_actual_size(
        &mut self,
        view_w: f64,
        view_h: f64,
        backing_scale: f64,
        anchor_from_center: Option<(f64, f64)>,
    ) {
        self.zoom_to(1.0, view_w, view_h, backing_scale, anchor_from_center);
    }

    /// Toggles between Fit and 100% (or back to Fit if zoomed to anything else).
    pub fn toggle_fit_or_actual(
        &mut self,
        view_w: f64,
        view_h: f64,
        backing_scale: f64,
        anchor_from_center: Option<(f64, f64)>,
    ) {
        let fit = self.fit_scale(view_w, view_h, backing_scale);
        let cur = self.current_scale(view_w, view_h, backing_scale);
        if self.is_fit_mode() || (cur - fit).abs() < 0.005 {
            // If image is already smaller than viewport (fit == 1.0), zoom to 200% on double-click
            // so double-click is always useful even for small screenshots!
            let target = if (fit - 1.0).abs() < 0.005 { 2.0 } else { 1.0 };
            self.zoom_to(target, view_w, view_h, backing_scale, anchor_from_center);
        } else {
            self.set_fit();
        }
    }

    /// Multiplies current scale by `factor`, anchored at `anchor_from_center` (in view points).
    pub fn zoom_by(
        &mut self,
        factor: f64,
        view_w: f64,
        view_h: f64,
        backing_scale: f64,
        anchor_from_center: Option<(f64, f64)>,
    ) {
        if !self.has_image() || !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let cur = self.current_scale(view_w, view_h, backing_scale);
        self.zoom_to(
            cur * factor,
            view_w,
            view_h,
            backing_scale,
            anchor_from_center,
        );
    }

    pub fn zoom_to(
        &mut self,
        target_scale: f64,
        view_w: f64,
        view_h: f64,
        backing_scale: f64,
        anchor_from_center: Option<(f64, f64)>,
    ) {
        if !self.has_image() {
            return;
        }
        let fit = self.fit_scale(view_w, view_h, backing_scale);
        let min_scale = (fit * 0.25).clamp(0.02, Self::MIN_ABSOLUTE_SCALE);
        let old_scale = self.current_scale(view_w, view_h, backing_scale);
        let new_scale = target_scale.clamp(min_scale, Self::MAX_SCALE);

        // Snap gently into Fit mode when zooming back down right onto fit_scale
        if (new_scale - fit).abs() < 0.002 && new_scale <= old_scale {
            self.set_fit();
            return;
        }

        if let Some((ax, ay)) = anchor_from_center {
            let ratio = new_scale / old_scale;
            self.pan_x = ax - (ax - self.pan_x) * ratio;
            self.pan_y = ay - (ay - self.pan_y) * ratio;
        }

        self.mode = ZoomMode::Custom(new_scale);
        self.clamp_pan(view_w, view_h, backing_scale);
    }

    pub fn pan_by(&mut self, dx: f64, dy: f64, view_w: f64, view_h: f64, backing_scale: f64) {
        if !self.can_pan(view_w, view_h, backing_scale) {
            return;
        }
        self.pan_x += dx;
        self.pan_y += dy;
        self.clamp_pan(view_w, view_h, backing_scale);
    }

    pub fn clamp_pan(&mut self, view_w: f64, view_h: f64, backing_scale: f64) {
        let (rw, rh) = self.rendered_size_points(view_w, view_h, backing_scale);
        if rw <= view_w {
            self.pan_x = 0.0;
        } else {
            let max_x = (rw - view_w) * 0.5;
            self.pan_x = self.pan_x.clamp(-max_x, max_x);
        }

        if rh <= view_h {
            self.pan_y = 0.0;
        } else {
            let max_y = (rh - view_h) * 0.5;
            self.pan_y = self.pan_y.clamp(-max_y, max_y);
        }
    }

    pub fn rotate_cw(&mut self, view_w: f64, view_h: f64, backing_scale: f64) {
        self.rotation_quarters = (self.rotation_quarters + 1).rem_euclid(4);
        if self.is_fit_mode() {
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        } else {
            self.clamp_pan(view_w, view_h, backing_scale);
        }
    }

    pub fn rotate_ccw(&mut self, view_w: f64, view_h: f64, backing_scale: f64) {
        self.rotation_quarters = (self.rotation_quarters - 1).rem_euclid(4);
        if self.is_fit_mode() {
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        } else {
            self.clamp_pan(view_w, view_h, backing_scale);
        }
    }
}

/// Computes an ideal initial window size (in AppKit logical points) for the first opened image:
/// - If the image's 100% native pixel size fits within 86% of the screen visible area,
///   size the window so the photo opens at an exact, crisp `100%` (never an awkward `98%`).
/// - If the image exceeds 86% of the screen, scale the window proportionally to fit within 86%
///   of the screen while matching the image's aspect ratio.
/// - Always respects minimum comfortable window dimensions (`520x380` pt).
pub fn compute_initial_window_size(
    img_px_w: f64,
    img_px_h: f64,
    backing_scale: f64,
    screen_w: f64,
    screen_h: f64,
) -> (f64, f64) {
    const MIN_W: f64 = 520.0;
    const MIN_H: f64 = 380.0;
    const SCREEN_FILL_RATIO: f64 = 0.86;

    let bs = backing_scale.max(1.0);
    let max_w = (screen_w * SCREEN_FILL_RATIO).max(MIN_W);
    let max_h = (screen_h * SCREEN_FILL_RATIO).max(MIN_H);

    if img_px_w <= 0.0 || img_px_h <= 0.0 {
        return (
            (screen_w * 0.72).clamp(MIN_W, 1180.0),
            (screen_h * 0.76).clamp(MIN_H, 780.0),
        );
    }

    let nat_w = img_px_w / bs;
    let nat_h = img_px_h / bs;

    let (target_w, target_h) = if nat_w <= max_w && nat_h <= max_h {
        // Fits at exact 100% native pixels! Ceil to avoid rounding down to 99.9%.
        (nat_w.ceil(), nat_h.ceil())
    } else {
        // Scale down proportionally to fit within 86% of the screen.
        let s = (max_w / nat_w).min(max_h / nat_h);
        ((nat_w * s).round(), (nat_h * s).round())
    };

    (target_w.clamp(MIN_W, max_w), target_h.clamp(MIN_H, max_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_scale_adapts_both_smaller_and_larger_to_window_size() {
        // 4000x3000 photo in 1000x800pt @2x Retina (2000x1600 physical px) -> shrinks to 0.5
        let vp = Viewport::new(4000.0, 3000.0, ExifOrientation::Up);
        let fit = vp.fit_scale(1000.0, 800.0, 2.0);
        assert!((fit - 0.5).abs() < 1e-6);

        // 800x600 image in 1000x600pt @2x Retina (2000x1200 physical px) -> enlarges to 2.0
        let small = Viewport::new(800.0, 600.0, ExifOrientation::Up);
        assert!((small.fit_scale(1000.0, 600.0, 2.0) - 2.0).abs() < 1e-6);
    }

    #[test]
    fn exif_orientation_and_rotation_swap_dimensions_correctly() {
        let mut vp = Viewport::new(4000.0, 3000.0, ExifOrientation::Right);
        assert_eq!(vp.display_pixel_size(), (3000.0, 4000.0));
        vp.rotate_cw(1000.0, 800.0, 2.0);
        assert_eq!(vp.display_pixel_size(), (4000.0, 3000.0));
    }

    #[test]
    fn cursor_anchored_zoom_keeps_point_under_cursor_and_clamps_pan() {
        let mut vp = Viewport::new(4000.0, 2000.0, ExifOrientation::Up);
        // Fit at 1000x500pt @2x => fit_scale = 0.5, pan = (0, 0)
        // Zoom to 1.0 anchored at (200, 100) from center:
        // expected pan = (200 - 200*2, 100 - 100*2) = (-200, -100)
        // rendered size at 1.0 @2x = (2000, 1000), max_pan = (500, 250) -> within bounds!
        vp.zoom_to(1.0, 1000.0, 500.0, 2.0, Some((200.0, 100.0)));
        let (px, py) = vp.pan();
        assert!((px - (-200.0)).abs() < 1e-6);
        assert!((py - (-100.0)).abs() < 1e-6);

        // Over-pan gets clamped to max bounds (500, 250)
        vp.pan_by(9999.0, -9999.0, 1000.0, 500.0, 2.0);
        assert_eq!(vp.pan(), (500.0, -250.0));
    }

    #[test]
    fn initial_window_size_fits_medium_image_at_exact_100_percent() {
        // Previously a 1755px tall photo on 2x Retina in an 860pt fixed window got shrunk to 98%.
        // On a 1728x1040pt visible screen (86% = 1486x894pt), 2400x1755px @2x = 1200x878pt -> fits at 100%!
        let (w, h) = compute_initial_window_size(2400.0, 1755.0, 2.0, 1728.0, 1040.0);
        assert_eq!((w, h), (1200.0, 878.0));

        let vp = Viewport::new(2400.0, 1755.0, ExifOrientation::Up);
        assert!((vp.fit_scale(w, h, 2.0) - 1.0).abs() < 1e-6);

        // Very large 6000x4000 photo scales down proportionally within 86% of screen
        let (lw, lh) = compute_initial_window_size(6000.0, 4000.0, 2.0, 1512.0, 912.0);
        assert!(lw <= 1512.0 * 0.86 + 1.0);
        assert!(lh <= 912.0 * 0.86 + 1.0);
        assert!(((lw / lh) - 1.5).abs() < 0.02);

        // Tiny 200x150 icon respects minimum window size (520x380)
        let (sw, sh) = compute_initial_window_size(200.0, 150.0, 2.0, 1512.0, 912.0);
        assert_eq!((sw, sh), (520.0, 380.0));
    }
}
