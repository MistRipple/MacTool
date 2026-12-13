//! Pure-Rust multi-display coordinate conversion, selection geometry, resize handle hit-testing,
//! and 1px/10px keyboard nudging. Zero AppKit dependencies so every math invariant is unit-tested.

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_points(a: Point, b: Point) -> Self {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.x.max(b.x);
        let max_y = a.y.max(b.y);
        Self::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }

    pub fn min_x(self) -> f64 {
        self.x
    }

    pub fn min_y(self) -> f64 {
        self.y
    }

    pub fn max_x(self) -> f64 {
        self.x + self.width
    }

    pub fn max_y(self) -> f64 {
        self.y + self.height
    }

    pub fn mid_x(self) -> f64 {
        self.x + self.width * 0.5
    }

    pub fn mid_y(self) -> f64 {
        self.y + self.height * 0.5
    }

    pub fn is_empty(self) -> bool {
        self.width <= 0.5 || self.height <= 0.5
    }

    pub fn contains(self, pt: Point) -> bool {
        pt.x >= self.x && pt.x <= self.max_x() && pt.y >= self.y && pt.y <= self.max_y()
    }

    pub fn intersect(self, other: Rect) -> Option<Rect> {
        let x1 = self.min_x().max(other.min_x());
        let y1 = self.min_y().max(other.min_y());
        let x2 = self.max_x().min(other.max_x());
        let y2 = self.max_y().min(other.max_y());
        if x2 > x1 && y2 > y1 {
            Some(Rect::new(x1, y1, x2 - x1, y2 - y1))
        } else {
            None
        }
    }

    pub fn union(self, other: Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(
            x,
            y,
            self.max_x().max(other.max_x()) - x,
            self.max_y().max(other.max_y()) - y,
        )
    }

    pub fn clamp_within(self, bounds: Rect) -> Rect {
        let w = self.width.clamp(0.0, bounds.width);
        let h = self.height.clamp(0.0, bounds.height);
        let x = self
            .x
            .clamp(bounds.min_x(), (bounds.max_x() - w).max(bounds.min_x()));
        let y = self
            .y
            .clamp(bounds.min_y(), (bounds.max_y() - h).max(bounds.min_y()));
        Rect::new(x, y, w, h)
    }

    pub fn rounded_to_pixel_grid(self, backing_scale: f64) -> Rect {
        let s = backing_scale.max(1.0);
        let x1 = (self.min_x() * s).round() / s;
        let y1 = (self.min_y() * s).round() / s;
        let x2 = (self.max_x() * s).round() / s;
        let y2 = (self.max_y() * s).round() / s;
        Rect::new(x1, y1, (x2 - x1).max(0.0), (y2 - y1).max(0.0))
    }

    pub fn to_pixel_rect(self, backing_scale: f64) -> (u32, u32, u32, u32) {
        let s = backing_scale.max(1.0);
        let x = (self.x * s).round().max(0.0) as u32;
        let y = (self.y * s).round().max(0.0) as u32;
        let w = (self.width * s).round().max(1.0) as u32;
        let h = (self.height * s).round().max(1.0) as u32;
        (x, y, w, h)
    }
}

/// Converts a global CoreGraphics rect (origin top-left of primary display, Y down)
/// into a global AppKit rect (origin bottom-left of primary display, Y up).
pub fn cg_to_appkit_rect(cg: Rect, primary_screen_height: f64) -> Rect {
    Rect::new(
        cg.x,
        primary_screen_height - (cg.y + cg.height),
        cg.width,
        cg.height,
    )
}

/// Converts a global AppKit rect (origin bottom-left of primary display, Y up)
/// into a global CoreGraphics rect (origin top-left of primary display, Y down).
pub fn appkit_to_cg_rect(ak: Rect, primary_screen_height: f64) -> Rect {
    Rect::new(
        ak.x,
        primary_screen_height - (ak.y + ak.height),
        ak.width,
        ak.height,
    )
}

/// Converts a global AppKit point into a flipped local display coordinate (origin top-left of `screen_frame`, Y down).
pub fn global_appkit_point_to_display_flipped(pt: Point, screen_frame: Rect) -> Point {
    Point::new(
        pt.x - screen_frame.x,
        (screen_frame.y + screen_frame.height) - pt.y,
    )
}

/// Converts a global CG rect directly into flipped local display coordinates (origin top-left of `display_cg_bounds`, Y down),
/// clipped to the display bounds.
pub fn global_cg_rect_to_display_local(cg_rect: Rect, display_cg_bounds: Rect) -> Option<Rect> {
    let clipped = cg_rect.intersect(display_cg_bounds)?;
    Some(Rect::new(
        clipped.x - display_cg_bounds.x,
        clipped.y - display_cg_bounds.y,
        clipped.width,
        clipped.height,
    ))
}

/// Converts a flipped local display rect (origin top-left, Y down) into a global AppKit rect.
pub fn display_flipped_rect_to_global_appkit(local: Rect, screen_frame: Rect) -> Rect {
    Rect::new(
        screen_frame.x + local.x,
        screen_frame.y + screen_frame.height - (local.y + local.height),
        local.width,
        local.height,
    )
}

/// Converts a flipped local display rect (origin top-left, Y down) into a global CoreGraphics rect.
pub fn display_flipped_rect_to_global_cg(local: Rect, display_cg_bounds: Rect) -> Rect {
    Rect::new(
        display_cg_bounds.x + local.x,
        display_cg_bounds.y + local.y,
        local.width,
        local.height,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl ResizeHandle {
    pub const ALL: [Self; 8] = [
        Self::TopLeft,
        Self::Top,
        Self::TopRight,
        Self::Right,
        Self::BottomRight,
        Self::Bottom,
        Self::BottomLeft,
        Self::Left,
    ];

    /// Anchor position in flipped local coordinates (Y down).
    pub fn center(self, rect: Rect) -> Point {
        match self {
            Self::TopLeft => Point::new(rect.min_x(), rect.min_y()),
            Self::Top => Point::new(rect.mid_x(), rect.min_y()),
            Self::TopRight => Point::new(rect.max_x(), rect.min_y()),
            Self::Right => Point::new(rect.max_x(), rect.mid_y()),
            Self::BottomRight => Point::new(rect.max_x(), rect.max_y()),
            Self::Bottom => Point::new(rect.mid_x(), rect.max_y()),
            Self::BottomLeft => Point::new(rect.min_x(), rect.max_y()),
            Self::Left => Point::new(rect.min_x(), rect.mid_y()),
        }
    }
}

/// Hit-tests the 8 resize handles of `rect` (in flipped local coordinates) with hit radius `hit_radius`.
pub fn hit_test_resize_handle(rect: Rect, pt: Point, hit_radius: f64) -> Option<ResizeHandle> {
    let r2 = hit_radius * hit_radius;
    // Check corners first so small rectangles prioritize diagonal resizing.
    let order = [
        ResizeHandle::TopLeft,
        ResizeHandle::TopRight,
        ResizeHandle::BottomRight,
        ResizeHandle::BottomLeft,
        ResizeHandle::Top,
        ResizeHandle::Right,
        ResizeHandle::Bottom,
        ResizeHandle::Left,
    ];
    for handle in order {
        let c = handle.center(rect);
        let dx = pt.x - c.x;
        let dy = pt.y - c.y;
        if dx * dx + dy * dy <= r2 {
            return Some(handle);
        }
    }
    None
}

/// Applies dragging of a resize handle to `initial` rect, clamping inside `bounds` and allowing flip-over.
pub fn apply_resize_handle(
    initial: Rect,
    handle: ResizeHandle,
    cursor: Point,
    bounds: Rect,
    min_size: f64,
) -> Rect {
    let cx = cursor.x.clamp(bounds.min_x(), bounds.max_x());
    let cy = cursor.y.clamp(bounds.min_y(), bounds.max_y());

    let mut x1 = initial.min_x();
    let mut y1 = initial.min_y();
    let mut x2 = initial.max_x();
    let mut y2 = initial.max_y();

    match handle {
        ResizeHandle::TopLeft => {
            x1 = cx;
            y1 = cy;
        }
        ResizeHandle::Top => {
            y1 = cy;
        }
        ResizeHandle::TopRight => {
            x2 = cx;
            y1 = cy;
        }
        ResizeHandle::Right => {
            x2 = cx;
        }
        ResizeHandle::BottomRight => {
            x2 = cx;
            y2 = cy;
        }
        ResizeHandle::Bottom => {
            y2 = cy;
        }
        ResizeHandle::BottomLeft => {
            x1 = cx;
            y2 = cy;
        }
        ResizeHandle::Left => {
            x1 = cx;
        }
    }

    let left = x1.min(x2);
    let right = x1.max(x2);
    let top = y1.min(y2);
    let bottom = y1.max(y2);

    let w = (right - left).max(min_size);
    let h = (bottom - top).max(min_size);
    Rect::new(left, top, w, h).clamp_within(bounds)
}

/// Nudges a selection rect by `(dx, dy)` logical points inside `bounds` (for 1px / 10px arrow keys).
pub fn nudge_rect(rect: Rect, dx: f64, dy: f64, bounds: Rect) -> Rect {
    Rect::new(rect.x + dx, rect.y + dy, rect.width, rect.height).clamp_within(bounds)
}

/// Computes floating toolbar placement (flipped local coords) below the selection, flipping above
/// or inside if near the bottom edge of the display.
pub fn place_toolbar_rect(
    selection: Rect,
    toolbar_size: Size,
    display_bounds: Rect,
    margin: f64,
) -> Rect {
    let preferred_x = (selection.max_x() - toolbar_size.width).clamp(
        display_bounds.min_x() + margin,
        (display_bounds.max_x() - toolbar_size.width - margin).max(display_bounds.min_x() + margin),
    );

    let below_y = selection.max_y() + margin;
    let above_y = selection.min_y() - toolbar_size.height - margin;

    let y = if below_y + toolbar_size.height + margin <= display_bounds.max_y() {
        below_y
    } else if above_y >= display_bounds.min_y() + margin {
        above_y
    } else {
        (selection.max_y() - toolbar_size.height - margin).clamp(
            display_bounds.min_y() + margin,
            (display_bounds.max_y() - toolbar_size.height - margin)
                .max(display_bounds.min_y() + margin),
        )
    };

    Rect::new(preferred_x, y, toolbar_size.width, toolbar_size.height)
}

/// Computes pixel loupe placement near cursor (flipped local coords), flipping left/up near edges.
pub fn place_loupe_rect(cursor: Point, loupe_size: Size, display_bounds: Rect) -> Rect {
    const OFFSET: f64 = 18.0;
    const MARGIN: f64 = 10.0;

    let mut x = cursor.x + OFFSET;
    if x + loupe_size.width + MARGIN > display_bounds.max_x() {
        x = cursor.x - OFFSET - loupe_size.width;
    }
    let mut y = cursor.y + OFFSET;
    if y + loupe_size.height + MARGIN > display_bounds.max_y() {
        y = cursor.y - OFFSET - loupe_size.height;
    }
    let min_x = display_bounds.min_x() + MARGIN;
    let min_y = display_bounds.min_y() + MARGIN;
    x = x.clamp(
        min_x,
        (display_bounds.max_x() - loupe_size.width - MARGIN).max(min_x),
    );
    y = y.clamp(
        min_y,
        (display_bounds.max_y() - loupe_size.height - MARGIN).max(min_y),
    );
    Rect::new(x, y, loupe_size.width, loupe_size.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cg_and_appkit_conversion_roundtrips_across_multi_monitor() {
        // Primary display 1728x1117, secondary 1920x1080 positioned to the right and shifted vertically
        let primary_h = 1117.0;
        let secondary_cg = Rect::new(1728.0, -200.0, 1920.0, 1080.0);
        let ak = cg_to_appkit_rect(secondary_cg, primary_h);
        assert_eq!(ak, Rect::new(1728.0, 237.0, 1920.0, 1080.0));
        assert_eq!(appkit_to_cg_rect(ak, primary_h), secondary_cg);
    }

    #[test]
    fn display_local_clipping_and_roundtrip() {
        let display_cg = Rect::new(1728.0, 0.0, 1920.0, 1080.0);
        let window_cg = Rect::new(1600.0, 100.0, 400.0, 300.0);
        let local = global_cg_rect_to_display_local(window_cg, display_cg).unwrap();
        assert_eq!(local, Rect::new(0.0, 100.0, 272.0, 300.0));

        let restored_cg = display_flipped_rect_to_global_cg(local, display_cg);
        assert_eq!(restored_cg, Rect::new(1728.0, 100.0, 272.0, 300.0));
    }

    #[test]
    fn resize_handle_hit_and_apply() {
        let r = Rect::new(100.0, 100.0, 200.0, 150.0);
        let bounds = Rect::new(0.0, 0.0, 1000.0, 800.0);
        assert_eq!(
            hit_test_resize_handle(r, Point::new(102.0, 99.0), 8.0),
            Some(ResizeHandle::TopLeft)
        );
        assert_eq!(
            hit_test_resize_handle(r, Point::new(300.0, 175.0), 8.0),
            Some(ResizeHandle::Right)
        );
        let resized = apply_resize_handle(
            r,
            ResizeHandle::BottomRight,
            Point::new(350.0, 300.0),
            bounds,
            4.0,
        );
        assert_eq!(resized, Rect::new(100.0, 100.0, 250.0, 200.0));
    }

    #[test]
    fn toolbar_flips_above_when_near_bottom_edge() {
        let display = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let sel = Rect::new(400.0, 750.0, 300.0, 130.0);
        let tb = place_toolbar_rect(sel, Size::new(420.0, 40.0), display, 10.0);
        assert!(tb.max_y() <= sel.min_y());
    }
}
