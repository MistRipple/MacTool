//! Millisecond-level visible window snapshot & Z-order boundary snapping using
//! `CGWindowListCopyWindowInfo` (zero Accessibility permission required).
//!
//! Exposes a `SnapProvider` trait so optional Accessibility (`AXUIElement`) sub-element snapping
//! can be plugged in cleanly without modifying overlay code.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;

use objc2_app_kit::NSRunningApplication;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFString, CFType, CGRect};
use objc2_core_graphics::{
    CGWindowID, CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowAlpha,
    kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer, kCGWindowName, kCGWindowNumber,
    kCGWindowOwnerName, kCGWindowOwnerPID,
};

use crate::core::geometry::{Point, Rect, global_cg_rect_to_display_local};
use crate::core::settings::current_lang;

/// Highest macOS window level considered a snappable app/popover/menu window.
/// Covers `kCGNormalWindowLevel` (0), `Floating` (3), `ModalPanel` (8), `Utility` (19),
/// `Dock` (20), `Notification` (23), `MainMenu` (24), `Status` (25), up to `PopUpMenu` (101).
const MAX_SNAPPABLE_WINDOW_LAYER: i32 = 101;

/// Always-excluded invisible system backdrop processes.
const ALWAYS_IGNORED_BUNDLE_IDS: &[&str] = &[
    "com.apple.WindowManager",
    "com.apple.wallpaper.agent",
    "com.apple.loginwindow",
];

/// Full-display transparent canvas processes whose visible UI islands (Dock pill, Notification
/// banners) are extracted precisely via ScreenCaptureKit alpha-channel connected components.
pub const TRANSPARENT_CANVAS_BUNDLE_IDS: &[&str] =
    &["com.apple.dock", "com.apple.notificationcenterui"];

#[derive(Debug, Clone)]
pub struct SnappableWindow {
    pub window_id: CGWindowID,
    pub owner_pid: i32,
    pub owner_name: String,
    pub title: String,
    pub layer: i32,
    /// Global CoreGraphics bounds (origin top-left of primary display, Y down).
    pub cg_bounds: Rect,
    /// True when bounds were tightly extracted from an opaque alpha island or screen chrome inset.
    pub is_extracted_chrome: bool,
}

pub trait SnapProvider {
    /// Returns all candidate snap rectangles clipped to `display_cg_bounds` in flipped display-local coords,
    /// ordered front-to-back (topmost Z-order first).
    fn candidates_for_display(&self, display_cg_bounds: Rect) -> Vec<SnapCandidate>;
}

#[derive(Debug, Clone)]
pub struct SnapCandidate {
    pub window_id: CGWindowID,
    pub label: String,
    /// Flipped local display rect (origin top-left of display, Y down).
    pub local_rect: Rect,
}

impl SnapCandidate {
    /// Screen coordinates include the pixel on the top and left edges of a window.
    pub fn contains(&self, pt: Point) -> bool {
        let rect = self.local_rect;
        pt.x >= rect.x && pt.x < rect.max_x() && pt.y >= rect.y && pt.y < rect.max_y()
    }
}

#[derive(Debug, Default, Clone)]
pub struct WindowSnapSnapshot {
    windows: Vec<SnappableWindow>,
}

impl WindowSnapSnapshot {
    /// Captures an instantaneous Z-ordered snapshot of all visible on-screen windows,
    /// excluding Capo's own process PID and invisible/system-chrome ghost windows.
    pub fn capture_now() -> Self {
        let self_pid = std::process::id() as i32;
        let opts =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let Some(cf_arr) = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) else {
            return Self::default();
        };

        let count = cf_arr.count();
        let mut windows = Vec::with_capacity(count as usize);
        let mut bundle_id_cache: HashMap<i32, Option<String>> = HashMap::new();

        for i in 0..count {
            let raw = unsafe { cf_arr.value_at_index(i) };
            if raw.is_null() {
                continue;
            }
            let cf_type = unsafe { &*(raw as *const CFType) };
            let Some(dict) = cf_type.downcast_ref::<CFDictionary>() else {
                continue;
            };

            let owner_pid = dict_i32(dict, unsafe { kCGWindowOwnerPID }).unwrap_or(0);
            let layer = dict_i32(dict, unsafe { kCGWindowLayer }).unwrap_or(0);
            let alpha = dict_f64(dict, unsafe { kCGWindowAlpha }).unwrap_or(1.0);
            let is_onscreen = dict_bool(dict, unsafe { kCGWindowIsOnscreen }).unwrap_or(true);
            let Some(bounds) = dict_cg_rect(dict, unsafe { kCGWindowBounds }) else {
                continue;
            };
            let owner_name = dict_string(dict, unsafe { kCGWindowOwnerName }).unwrap_or_default();
            let title = dict_string(dict, unsafe { kCGWindowName }).unwrap_or_default();

            let bundle_id = bundle_id_cache
                .entry(owner_pid)
                .or_insert_with(|| lookup_bundle_id(owner_pid))
                .as_deref();

            if !should_include_window(
                owner_pid,
                self_pid,
                layer,
                alpha,
                is_onscreen,
                bounds,
                &owner_name,
                &title,
                bundle_id,
            ) {
                continue;
            }

            let window_id = dict_i32(dict, unsafe { kCGWindowNumber }).unwrap_or(0) as CGWindowID;
            let is_menubar = owner_name == "Window Server" && layer == 24 && title == "Menubar";
            windows.push(SnappableWindow {
                window_id,
                owner_pid,
                owner_name,
                title,
                layer,
                cg_bounds: bounds,
                is_extracted_chrome: is_menubar,
            });
        }

        Self { windows }
    }

    pub fn windows(&self) -> &[SnappableWindow] {
        &self.windows
    }

    /// Merges tightly extracted overlay UI islands (e.g. Dock pill, Notification banners)
    /// into their proper Z-order slot by window layer.
    pub fn merge_overlay_windows(&mut self, overlays: Vec<SnappableWindow>) {
        for ov in overlays {
            if self
                .windows
                .iter()
                .any(|w| rects_nearly_equal(w.cg_bounds, ov.cg_bounds))
            {
                continue;
            }
            let pos = self
                .windows
                .iter()
                .position(|w| w.layer < ov.layer)
                .unwrap_or(self.windows.len());
            self.windows.insert(pos, ov);
        }
    }

    /// Returns whether a Dock candidate already exists intersecting `display_cg_bounds`.
    pub fn has_dock_for_display(&self, display_cg_bounds: Rect) -> bool {
        self.windows.iter().any(|w| {
            w.layer == 20
                && w.is_extracted_chrome
                && w.cg_bounds.intersect(display_cg_bounds).is_some()
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn should_include_window(
    owner_pid: i32,
    self_pid: i32,
    layer: i32,
    alpha: f64,
    is_onscreen: bool,
    bounds: Rect,
    owner_name: &str,
    title: &str,
    bundle_id: Option<&str>,
) -> bool {
    if !is_onscreen {
        return false;
    }
    if alpha <= 0.01 || bounds.width < 16.0 || bounds.height < 16.0 {
        return false;
    }

    // Allow Capo's own normal app windows (layer == 0, e.g. Settings / About) so users can
    // snap and capture Capo's settings UI, while still excluding pins, HUDs, toasts, and overlays.
    if owner_pid == self_pid {
        return layer == 0;
    }

    // Desktop widgets (NotificationCenterUI at negative layer) are genuinely visible desktop cards.
    if layer < 0 {
        return bundle_id == Some("com.apple.notificationcenterui")
            && title.to_ascii_lowercase().contains("widget")
            && bounds.width >= 48.0
            && bounds.height >= 48.0;
    }

    if layer > MAX_SNAPPABLE_WINDOW_LAYER {
        return false;
    }

    if owner_name == "Window Server" {
        return layer == 24 && title == "Menubar" && bounds.height <= 64.0;
    }

    if let Some(bid) = bundle_id {
        if ALWAYS_IGNORED_BUNDLE_IDS.contains(&bid) {
            return false;
        }
        // Raw Dock & Notification Center >=20 layers are full-display transparent canvases;
        // their exact visible UI islands are injected via ScreenCaptureKit alpha extraction.
        if bid == "com.apple.dock" {
            return false;
        }
        if bid == "com.apple.notificationcenterui" && layer >= 20 {
            return false;
        }
    }

    true
}

fn lookup_bundle_id(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    app.bundleIdentifier().map(|s| s.to_string())
}

impl SnapProvider for WindowSnapSnapshot {
    fn candidates_for_display(&self, display_cg_bounds: Rect) -> Vec<SnapCandidate> {
        let display_area = (display_cg_bounds.width * display_cg_bounds.height).max(1.0);
        let mut out: Vec<SnapCandidate> = Vec::new();
        for w in &self.windows {
            if let Some(local_rect) =
                global_cg_rect_to_display_local(w.cg_bounds, display_cg_bounds)
                && local_rect.width >= 16.0
                && local_rect.height >= 16.0
            {
                // Safety guard: never let an unextracted high-layer transparent full-screen overlay
                // (layer >= 20 covering >= 85% of the display) mask all real windows beneath it.
                if w.layer >= 20 && !w.is_extracted_chrome {
                    let frac = (local_rect.width * local_rect.height) / display_area;
                    if frac >= 0.85 {
                        continue;
                    }
                }

                // Deduplicate identical stacked helper surfaces from the same window bounds
                // so Tab cycling never wastes steps on indistinguishable rects.
                let duplicate = out
                    .iter()
                    .any(|existing| rects_nearly_equal(existing.local_rect, local_rect));
                if duplicate {
                    continue;
                }
                let label = format_window_label(w);
                out.push(SnapCandidate {
                    window_id: w.window_id,
                    label,
                    local_rect,
                });
            }
        }
        out
    }
}

/// Extracts tight global CG bounding boxes of every opaque UI island (e.g. Dock pill, individual
/// top-right Notification banners) inside a full-display transparent-canvas `SCWindow` RGBA buffer.
pub fn extract_alpha_islands(
    rgba: &[u8],
    img_w: usize,
    img_h: usize,
    win_frame: Rect,
) -> Vec<Rect> {
    const ALPHA_THRESHOLD: u8 = 48;
    const CELL: usize = 2;

    if img_w == 0 || img_h == 0 || rgba.len() < img_w * img_h * 4 {
        return Vec::new();
    }

    let gw = img_w.div_ceil(CELL);
    let gh = img_h.div_ceil(CELL);
    let mut grid = vec![0u8; gw * gh];
    let mut any_opaque = false;

    for y in 0..img_h {
        let cy_off = (y / CELL) * gw;
        let row_off = y * img_w * 4;
        for x in 0..img_w {
            if rgba[row_off + x * 4 + 3] >= ALPHA_THRESHOLD {
                grid[cy_off + (x / CELL)] = 1;
                any_opaque = true;
            }
        }
    }
    if !any_opaque {
        return Vec::new();
    }

    let sx = win_frame.width / img_w as f64;
    let sy = win_frame.height / img_h as f64;
    let mut visited = vec![0u8; gw * gh];
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
    let mut islands = Vec::new();

    for start_y in 0..gh {
        for start_x in 0..gw {
            let start_idx = start_y * gw + start_x;
            if grid[start_idx] == 0 || visited[start_idx] != 0 {
                continue;
            }
            visited[start_idx] = 1;
            queue.push_back((start_x, start_y));

            let mut cmin_x = start_x;
            let mut cmax_x = start_x;
            let mut cmin_y = start_y;
            let mut cmax_y = start_y;

            while let Some((cx, cy)) = queue.pop_front() {
                cmin_x = cmin_x.min(cx);
                cmax_x = cmax_x.max(cx);
                cmin_y = cmin_y.min(cy);
                cmax_y = cmax_y.max(cy);

                let y0 = cy.saturating_sub(1);
                let y1 = (cy + 1).min(gh - 1);
                let x0 = cx.saturating_sub(1);
                let x1 = (cx + 1).min(gw - 1);
                for ny in y0..=y1 {
                    let row = ny * gw;
                    for nx in x0..=x1 {
                        let idx = row + nx;
                        if grid[idx] != 0 && visited[idx] == 0 {
                            visited[idx] = 1;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            // Refine exact pixel bounds inside the coarse component box
            let px0 = cmin_x * CELL;
            let py0 = cmin_y * CELL;
            let px1 = ((cmax_x + 1) * CELL).min(img_w);
            let py1 = ((cmax_y + 1) * CELL).min(img_h);

            let mut min_x = img_w;
            let mut max_x = 0usize;
            let mut min_y = img_h;
            let mut max_y = 0usize;
            for py in py0..py1 {
                let row_off = py * img_w * 4;
                for px in px0..px1 {
                    if rgba[row_off + px * 4 + 3] >= ALPHA_THRESHOLD {
                        min_x = min_x.min(px);
                        max_x = max_x.max(px);
                        min_y = min_y.min(py);
                        max_y = max_y.max(py);
                    }
                }
            }

            if max_x >= min_x && max_y >= min_y {
                let r = Rect::new(
                    (win_frame.x + min_x as f64 * sx).round(),
                    (win_frame.y + min_y as f64 * sy).round(),
                    ((max_x - min_x + 1) as f64 * sx).round(),
                    ((max_y - min_y + 1) as f64 * sy).round(),
                );
                let full_canvas =
                    r.width >= win_frame.width * 0.96 && r.height >= win_frame.height * 0.96;
                if r.width >= 24.0 && r.height >= 24.0 && !full_canvas {
                    islands.push(r);
                }
            }
        }
    }

    islands
}

fn rects_nearly_equal(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() <= 1.5
        && (a.y - b.y).abs() <= 1.5
        && (a.width - b.width).abs() <= 1.5
        && (a.height - b.height).abs() <= 1.5
}

fn format_window_label(w: &SnappableWindow) -> String {
    let lang = current_lang();
    if w.owner_name == "Window Server" && w.layer == 24 && w.title == "Menubar" {
        return lang.pick("菜单栏", "Menu Bar").to_string();
    }
    if w.layer < 0 && w.title.to_ascii_lowercase().contains("widget") {
        return lang.pick("桌面小组件", "Desktop Widget").to_string();
    }
    let owner = w.owner_name.trim();
    let title = w.title.trim();
    if title.is_empty() || title == owner {
        return truncate_chars(owner, 32);
    }
    if owner.is_empty() {
        return truncate_chars(title, 36);
    }
    let short_title = truncate_chars(title, 28);
    format!("{owner} — {short_title}")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Finds the `cycle_index`-th candidate containing `pt` (for hover snapping & `Tab` cycling),
/// falling back to the full display bounds when `cycle_index` wraps past all windows.
/// Returns `(snapped_rect, matched_candidate, total_matching_windows)`.
pub fn pick_snap_rect(
    candidates: &[SnapCandidate],
    pt: Point,
    display_local_bounds: Rect,
    cycle_index: usize,
) -> (Rect, Option<&SnapCandidate>, usize) {
    let mut matching = candidates.iter().filter(|candidate| candidate.contains(pt));
    let count = matching.clone().count();
    let candidate = matching.nth(cycle_index % (count + 1));
    (
        candidate.map_or(display_local_bounds, |c| c.local_rect),
        candidate,
        count,
    )
}

fn dict_raw(dict: &CFDictionary, key: &CFString) -> Option<*const c_void> {
    let val = unsafe { dict.value((key as *const CFString).cast::<c_void>()) };
    if val.is_null() { None } else { Some(val) }
}

fn dict_bool(dict: &CFDictionary, key: &CFString) -> Option<bool> {
    let raw = dict_raw(dict, key)?;
    let cf = unsafe { &*(raw as *const CFType) };
    if let Some(b) = cf.downcast_ref::<CFBoolean>() {
        return Some(b.as_bool());
    }
    cf.downcast_ref::<CFNumber>()
        .and_then(|n| n.as_i32())
        .map(|v| v != 0)
}

fn dict_i32(dict: &CFDictionary, key: &CFString) -> Option<i32> {
    let raw = dict_raw(dict, key)?;
    let cf = unsafe { &*(raw as *const CFType) };
    cf.downcast_ref::<CFNumber>()?.as_i32()
}

fn dict_f64(dict: &CFDictionary, key: &CFString) -> Option<f64> {
    let raw = dict_raw(dict, key)?;
    let cf = unsafe { &*(raw as *const CFType) };
    cf.downcast_ref::<CFNumber>()?.as_f64()
}

fn dict_string(dict: &CFDictionary, key: &CFString) -> Option<String> {
    let raw = dict_raw(dict, key)?;
    let cf = unsafe { &*(raw as *const CFType) };
    Some(cf.downcast_ref::<CFString>()?.to_string())
}

fn dict_cg_rect(dict: &CFDictionary, key: &CFString) -> Option<Rect> {
    let raw = dict_raw(dict, key)?;
    let cf = unsafe { &*(raw as *const CFType) };
    let sub = cf.downcast_ref::<CFDictionary>()?;
    let mut cg_rect = CGRect::ZERO;
    let ok = unsafe {
        objc2_core_graphics::CGRectMakeWithDictionaryRepresentation(Some(sub), &mut cg_rect)
    };
    if ok {
        Some(Rect::new(
            cg_rect.origin.x,
            cg_rect.origin.y,
            cg_rect.size.width,
            cg_rect.size.height,
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_full_canvas_backdrops_while_keeping_menubar_popups_and_widgets() {
        let full = Rect::new(0.0, 0.0, 2560.0, 1440.0);
        // Raw full-screen Dock & Notification Center canvases are excluded (replaced by alpha islands)
        assert!(!should_include_window(
            22330,
            999,
            20,
            1.0,
            true,
            full,
            "程序坞",
            "Dock",
            Some("com.apple.dock")
        ));
        assert!(!should_include_window(
            765,
            999,
            23,
            1.0,
            true,
            full,
            "通知中心",
            "Notification Center",
            Some("com.apple.notificationcenterui")
        ));
        // Menubar IS included!
        assert!(should_include_window(
            419,
            999,
            24,
            1.0,
            true,
            Rect::new(0.0, 0.0, 2560.0, 30.0),
            "Window Server",
            "Menubar",
            None
        ));
        // Window Server StatusIndicator / Cursor / underbelly are excluded
        assert!(!should_include_window(
            419,
            999,
            2147483630,
            1.0,
            true,
            Rect::new(2536.0, 1.0, 28.0, 28.0),
            "Window Server",
            "StatusIndicator",
            None
        ));
        assert!(!should_include_window(
            500,
            999,
            0,
            1.0,
            true,
            full,
            "WindowManager",
            "Wallpaper",
            Some("com.apple.WindowManager")
        ));
        // Floating app popups & dropdown menus (layers 21..101) ARE included!
        assert!(should_include_window(
            1467,
            999,
            21,
            1.0,
            true,
            Rect::new(1331.0, 925.0, 210.0, 408.0),
            "微信",
            "",
            Some("com.tencent.xinWeChat")
        ));
        assert!(should_include_window(
            800,
            999,
            101,
            1.0,
            true,
            Rect::new(2100.0, 32.0, 320.0, 380.0),
            "Control Center",
            "Control Center",
            Some("com.apple.controlcenter")
        ));
        // Desktop widgets ARE included!
        assert!(should_include_window(
            765,
            999,
            -2147483601,
            1.0,
            true,
            Rect::new(8.0, 63.0, 180.0, 180.0),
            "通知中心",
            "com.apple.weather::widget",
            Some("com.apple.notificationcenterui")
        ));
        // Own normal app window (Settings, layer == 0) IS included so users can snap & screenshot it,
        // while own floating pins/overlays/HUDs (layer != 0) remain excluded.
        assert!(should_include_window(
            999,
            999,
            0,
            1.0,
            true,
            Rect::new(10.0, 10.0, 560.0, 640.0),
            "Capo",
            "Capo 偏好设置",
            Some("dev.capo.app")
        ));
        assert!(!should_include_window(
            999,
            999,
            3,
            1.0,
            true,
            Rect::new(10.0, 10.0, 400.0, 300.0),
            "Capo",
            "Pin",
            Some("dev.capo.app")
        ));
        assert!(!should_include_window(
            999,
            999,
            1000,
            1.0,
            true,
            full,
            "Capo",
            "",
            Some("dev.capo.app")
        ));
        assert!(!should_include_window(
            1234,
            999,
            0,
            1.0,
            false,
            Rect::new(10.0, 10.0, 400.0, 300.0),
            "Finder",
            "Finder",
            Some("com.apple.finder")
        ));
        // Real app windows & floating panels included
        assert!(should_include_window(
            1467,
            999,
            0,
            1.0,
            true,
            Rect::new(812.0, 289.0, 1018.0, 933.0),
            "微信",
            "微信",
            Some("com.tencent.xinWeChat")
        ));
    }

    #[test]
    fn extract_alpha_islands_separates_multiple_notifications_and_dock() {
        let win_frame = Rect::new(0.0, 0.0, 1280.0, 720.0);
        let w = 640usize;
        let h = 360usize;
        let mut rgba = vec![0u8; w * h * 4];
        let mut paint = |x0: usize, y0: usize, x1: usize, y1: usize, alpha: u8| {
            for y in y0..y1 {
                for x in x0..x1 {
                    rgba[(y * w + x) * 4 + 3] = alpha;
                }
            }
        };
        // Two stacked top-right notifications separated by 12pt (6px at scale 2)
        paint(460, 20, 630, 50, 220);
        paint(460, 58, 630, 88, 220);
        // Bottom centered Dock pill
        paint(200, 330, 440, 358, 200);
        // Faint shadow halo (< threshold) and tiny speck should be ignored
        paint(10, 10, 14, 14, 255);
        paint(100, 100, 140, 140, 20);

        let mut islands = extract_alpha_islands(&rgba, w, h, win_frame);
        islands.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert_eq!(islands.len(), 3, "islands={islands:?}");
        assert_eq!(islands[0], Rect::new(920.0, 40.0, 340.0, 60.0));
        assert_eq!(islands[1], Rect::new(920.0, 116.0, 340.0, 60.0));
        assert_eq!(islands[2], Rect::new(400.0, 660.0, 480.0, 56.0));
    }

    #[test]
    fn deduplicates_identical_rects_merges_z_order_and_cycles_overlapping_windows() {
        let display = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let mut snap = WindowSnapSnapshot {
            windows: vec![
                SnappableWindow {
                    window_id: 1,
                    owner_pid: 0,
                    owner_name: "Window Server".into(),
                    title: "Menubar".into(),
                    layer: 24,
                    cg_bounds: Rect::new(0.0, 0.0, 1440.0, 30.0),
                    is_extracted_chrome: true,
                },
                SnappableWindow {
                    window_id: 10,
                    owner_pid: 1,
                    owner_name: "微信".into(),
                    title: "微信".into(),
                    layer: 0,
                    cg_bounds: Rect::new(200.0, 100.0, 600.0, 500.0),
                    is_extracted_chrome: false,
                },
                // Duplicate helper surface at identical bounds
                SnappableWindow {
                    window_id: 11,
                    owner_pid: 1,
                    owner_name: "微信".into(),
                    title: "".into(),
                    layer: 0,
                    cg_bounds: Rect::new(200.5, 100.0, 599.5, 500.0),
                    is_extracted_chrome: false,
                },
                SnappableWindow {
                    window_id: 20,
                    owner_pid: 2,
                    owner_name: "访达".into(),
                    title: "Capo".into(),
                    layer: 0,
                    cg_bounds: Rect::new(100.0, 80.0, 900.0, 700.0),
                    is_extracted_chrome: false,
                },
            ],
        };

        // Merge extracted Notification (23) and Dock (20) islands into Z-order
        snap.merge_overlay_windows(vec![
            SnappableWindow {
                window_id: 9001,
                owner_pid: 765,
                owner_name: "通知".into(),
                title: "".into(),
                layer: 23,
                cg_bounds: Rect::new(1080.0, 40.0, 344.0, 60.0),
                is_extracted_chrome: true,
            },
            SnappableWindow {
                window_id: 9002,
                owner_pid: 22330,
                owner_name: "程序坞".into(),
                title: "".into(),
                layer: 20,
                cg_bounds: Rect::new(420.0, 836.0, 600.0, 60.0),
                is_extracted_chrome: true,
            },
        ]);

        let cands = snap.candidates_for_display(display);
        assert_eq!(cands.len(), 5);
        // Z-order: Menubar (24) -> Notification (23) -> Dock (20) -> 微信 (0) -> 访达 (0)
        assert_eq!(cands[0].window_id, 1);
        assert_eq!(cands[1].window_id, 9001);
        assert_eq!(cands[2].window_id, 9002);
        assert_eq!(cands[3].label, "微信");
        assert_eq!(cands[4].label, "访达 — Capo");

        let pt = Point::new(350.0, 250.0);
        let (r0, c0, n0) = pick_snap_rect(&cands, pt, display, 0);
        assert_eq!(
            (r0, c0.map(|c| c.window_id), n0),
            (cands[3].local_rect, Some(10), 2)
        );

        let (r1, c1, n1) = pick_snap_rect(&cands, pt, display, 1);
        assert_eq!(
            (r1, c1.map(|c| c.window_id), n1),
            (cands[4].local_rect, Some(20), 2)
        );

        let (r2, c2, n2) = pick_snap_rect(&cands, pt, display, 2);
        assert_eq!((r2, c2.map(|c| c.window_id), n2), (display, None, 2));
    }
}
