//! Pure-Rust floating Pin window geometry & state controller (inspired by Velo's Viewport math).

use crate::core::geometry::{Point, Rect};

#[derive(Debug, Clone)]
pub struct PinState {
    pub id: u64,
    pub raw_px_width: f64,
    pub raw_px_height: f64,
    pub source_backing_scale: f64,
    /// Visual scale factor relative to 100% native pixels (`1.0` = 1:1 physical pixels on source DPI).
    pub scale: f64,
    pub opacity: f64,
    pub click_through: bool,
    pub has_shadow: bool,
    pub collapsed: bool,
    /// Saved expanded frame (global AppKit coords) when collapsed into a compact thumbnail.
    pub expanded_frame: Option<Rect>,
}

impl PinState {
    pub const MIN_SCALE: f64 = 0.2;
    pub const MAX_SCALE: f64 = 8.0;
    pub const MIN_WINDOW_DIM: f64 = 48.0;
    pub const COLLAPSED_SIZE: f64 = 72.0;
    pub const MIN_OPACITY: f64 = 0.15;
    pub const MAX_OPACITY: f64 = 1.0;

    pub fn new(id: u64, raw_px_width: f64, raw_px_height: f64, source_backing_scale: f64) -> Self {
        Self {
            id,
            raw_px_width: raw_px_width.max(1.0),
            raw_px_height: raw_px_height.max(1.0),
            source_backing_scale: source_backing_scale.max(1.0),
            scale: 1.0,
            opacity: 1.0,
            click_through: false,
            has_shadow: true,
            collapsed: false,
            expanded_frame: None,
        }
    }

    /// Logical point dimensions at `self.scale` on a screen with `backing_scale`.
    pub fn target_size_points(&self, backing_scale: f64) -> (f64, f64) {
        if self.collapsed {
            return (Self::COLLAPSED_SIZE, Self::COLLAPSED_SIZE);
        }
        let bs = backing_scale.max(1.0);
        let base_w = self.raw_px_width / bs;
        let base_h = self.raw_px_height / bs;
        let mut w = base_w * self.scale;
        let mut h = base_h * self.scale;
        let boost = (Self::MIN_WINDOW_DIM / w.max(h)).max(1.0);
        w *= boost;
        h *= boost;
        (w.round().max(1.0), h.round().max(1.0))
    }

    /// Fit the image inside the requested logical frame while preserving its aspect ratio.
    pub fn fit_into(&mut self, width: f64, height: f64) -> (f64, f64) {
        self.scale = (width.max(1.0) / self.raw_px_width).min(height.max(1.0) / self.raw_px_height)
            * self.source_backing_scale;
        self.target_size_points(self.source_backing_scale)
    }

    /// Map a point on the panel to the visible CGImage, accounting for the centered thumbnail crop.
    pub fn pixel_at(&self, frame: Rect, point: Point) -> Option<(i32, i32)> {
        if point.x < frame.x
            || point.x >= frame.max_x()
            || point.y < frame.y
            || point.y >= frame.max_y()
            || frame.width <= 0.0
            || frame.height <= 0.0
        {
            return None;
        }
        let (mut w, mut h) = (frame.width, frame.height);
        if self.collapsed {
            let scale = (w / self.raw_px_width).max(h / self.raw_px_height);
            w = self.raw_px_width * scale;
            h = self.raw_px_height * scale;
        }
        let x = (point.x - frame.mid_x()) / w + 0.5;
        let y = (frame.mid_y() - point.y) / h + 0.5;
        Some((
            (x * self.raw_px_width)
                .floor()
                .clamp(0.0, self.raw_px_width - 1.0) as i32,
            (y * self.raw_px_height)
                .floor()
                .clamp(0.0, self.raw_px_height - 1.0) as i32,
        ))
    }

    /// Applies multiplicative zoom anchored at `cursor_global` (AppKit coords) and returns the new window frame.
    pub fn zoom_frame(
        &mut self,
        current_frame: Rect,
        factor: f64,
        cursor_global: Point,
        backing_scale: f64,
    ) -> Rect {
        if self.collapsed || !factor.is_finite() || factor <= 0.0 {
            return current_frame;
        }
        self.scale = (self.scale * factor).clamp(
            Self::MIN_SCALE.min(self.scale),
            Self::MAX_SCALE.max(self.scale),
        );
        let (new_w, new_h) = self.target_size_points(backing_scale);

        let rel_x = if current_frame.width > 1.0 {
            ((cursor_global.x - current_frame.x) / current_frame.width).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let rel_y = if current_frame.height > 1.0 {
            ((cursor_global.y - current_frame.y) / current_frame.height).clamp(0.0, 1.0)
        } else {
            0.5
        };

        let new_x = (cursor_global.x - rel_x * new_w).round();
        let new_y = (cursor_global.y - rel_y * new_h).round();
        Rect::new(new_x, new_y, new_w, new_h)
    }

    pub fn reset_zoom(&mut self, current_frame: Rect, backing_scale: f64) -> Rect {
        self.collapsed = false;
        self.scale = 1.0;
        let (new_w, new_h) = self.target_size_points(backing_scale);
        let cx = current_frame.mid_x();
        let cy = current_frame.mid_y();
        Rect::new(
            (cx - new_w * 0.5).round(),
            (cy - new_h * 0.5).round(),
            new_w,
            new_h,
        )
    }

    pub fn adjust_opacity(&mut self, delta: f64) -> f64 {
        self.opacity = (self.opacity + delta).clamp(Self::MIN_OPACITY, Self::MAX_OPACITY);
        self.opacity
    }

    /// Toggles collapsed thumbnail mode while keeping the top-left corner anchored (AppKit Y-up).
    pub fn toggle_collapse(&mut self, current_frame: Rect) -> Rect {
        if !self.collapsed {
            self.collapsed = true;
            self.expanded_frame = Some(current_frame);
            let top_y = current_frame.max_y();
            Rect::new(
                current_frame.x,
                top_y - Self::COLLAPSED_SIZE,
                Self::COLLAPSED_SIZE,
                Self::COLLAPSED_SIZE,
            )
        } else {
            self.collapsed = false;
            let top_y = current_frame.max_y();
            let restored = self.expanded_frame.take().unwrap_or_else(|| {
                let (w, h) = self.target_size_points(self.source_backing_scale);
                Rect::new(current_frame.x, top_y - h, w, h)
            });
            Rect::new(
                current_frame.x,
                top_y - restored.height,
                restored.width,
                restored.height,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_pins_fit_and_zoom_from_the_displayed_scale() {
        let mut pin = PinState::new(1, 20., 10000., 2.);
        assert_eq!(pin.fit_into(300., 500.), (1., 500.));
        assert_eq!(pin.scale, 0.1);
        let frame = pin.zoom_frame(Rect::new(0., 0., 1., 500.), 1.1, Point::new(0., 0.), 2.);
        assert_eq!(frame.height, 550.);
        let mut wide = PinState::new(2, 400., 100., 1.);
        let frame = wide.toggle_collapse(Rect::new(0., 0., 400., 100.));
        assert_eq!(
            wide.pixel_at(frame, Point::new(frame.x, frame.mid_y())),
            Some((150, 50))
        );
        assert_eq!(
            wide.pixel_at(frame, Point::new(frame.x - 1., frame.mid_y())),
            None
        );
    }

    #[test]
    fn pin_zoom_anchors_cursor_and_collapse_preserves_top_left() {
        let mut pin = PinState::new(1, 800.0, 600.0, 2.0);
        let f0 = Rect::new(100.0, 200.0, 400.0, 300.0);
        let f1 = pin.zoom_frame(f0, 1.5, Point::new(300.0, 350.0), 2.0);
        assert_eq!((f1.width, f1.height), (600.0, 450.0));
        assert!((f1.mid_x() - 300.0).abs() <= 1.0);
        assert!((f1.mid_y() - 350.0).abs() <= 1.0);

        let collapsed = pin.toggle_collapse(f1);
        assert_eq!((collapsed.width, collapsed.height), (72.0, 72.0));
        assert_eq!(collapsed.max_y(), f1.max_y());

        let expanded = pin.toggle_collapse(collapsed);
        assert_eq!((expanded.width, expanded.height), (600.0, 450.0));
        assert_eq!(expanded.max_y(), f1.max_y());
    }
}
