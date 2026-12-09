//! Millisecond-level visible window snapshot & Z-order boundary snapping using
//! `CGWindowListCopyWindowInfo` (zero Accessibility permission required).
//!
//! Exposes a `SnapProvider` trait so optional Accessibility (`AXUIElement`) sub-element snapping
//! can be plugged in cleanly without modifying overlay code.

use std::ffi::c_void;

use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType, CGRect};
use objc2_core_graphics::{
    CGWindowID, CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID,
    kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowNumber,
    kCGWindowOwnerName, kCGWindowOwnerPID,
};

use crate::core::geometry::{Point, Rect, global_cg_rect_to_display_local};

#[derive(Debug, Clone)]
pub struct SnappableWindow {
    pub window_id: CGWindowID,
    pub owner_pid: i32,
    pub owner_name: String,
    pub title: String,
    pub layer: i32,
    /// Global CoreGraphics bounds (origin top-left of primary display, Y down).
    pub cg_bounds: Rect,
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

#[derive(Debug, Default, Clone)]
pub struct WindowSnapSnapshot {
    windows: Vec<SnappableWindow>,
}

impl WindowSnapSnapshot {
    /// Captures an instantaneous Z-ordered snapshot of all visible on-screen windows,
    /// excluding Capo's own process PID and invisible/system-chrome ghost windows.
    pub fn capture_now() -> Self {
        let self_pid = std::process::id() as i32;
        let opts = CGWindowListOption::OptionOnScreenOnly
            | CGWindowListOption::ExcludeDesktopElements;
        let Some(cf_arr) = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) else {
            return Self::default();
        };

        let count = cf_arr.count();
        let mut windows = Vec::with_capacity(count as usize);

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
            if owner_pid == self_pid {
                continue;
            }

            let layer = dict_i32(dict, unsafe { kCGWindowLayer }).unwrap_or(0);
            // Skip desktop/wallpaper layers (< 0) and high system overlays (> 25) like screensaver/cursor.
            if !(0..=25).contains(&layer) {
                continue;
            }

            let alpha = dict_f64(dict, unsafe { kCGWindowAlpha }).unwrap_or(1.0);
            if alpha <= 0.01 {
                continue;
            }

            let Some(bounds) = dict_cg_rect(dict, unsafe { kCGWindowBounds }) else {
                continue;
            };
            if bounds.width < 12.0 || bounds.height < 12.0 {
                continue;
            }

            let owner_name = dict_string(dict, unsafe { kCGWindowOwnerName }).unwrap_or_default();
            let title = dict_string(dict, unsafe { kCGWindowName }).unwrap_or_default();
            // Skip Window Server / ControlCenter invisible backdrop chrome
            if owner_name == "Window Server" || (owner_name == "Dock" && title.is_empty()) {
                continue;
            }

            let window_id = dict_i32(dict, unsafe { kCGWindowNumber }).unwrap_or(0) as CGWindowID;
            windows.push(SnappableWindow {
                window_id,
                owner_pid,
                owner_name,
                title,
                layer,
                cg_bounds: bounds,
            });
        }

        Self { windows }
    }

    pub fn windows(&self) -> &[SnappableWindow] {
        &self.windows
    }
}

impl SnapProvider for WindowSnapSnapshot {
    fn candidates_for_display(&self, display_cg_bounds: Rect) -> Vec<SnapCandidate> {
        let mut out = Vec::new();
        for w in &self.windows {
            if let Some(local_rect) = global_cg_rect_to_display_local(w.cg_bounds, display_cg_bounds)
                && local_rect.width >= 12.0
                && local_rect.height >= 12.0
            {
                let label = if w.title.is_empty() {
                    w.owner_name.clone()
                } else {
                    format!("{} — {}", w.owner_name, w.title)
                };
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

/// Finds the `cycle_index`-th candidate containing `pt` (for hover snapping & `Tab` cycling),
/// falling back to the full display bounds when `cycle_index` wraps past all windows.
pub fn pick_snap_rect(
    candidates: &[SnapCandidate],
    pt: Point,
    display_local_bounds: Rect,
    cycle_index: usize,
) -> (Rect, Option<&SnapCandidate>) {
    let matching: Vec<&SnapCandidate> = candidates
        .iter()
        .filter(|c| c.local_rect.contains(pt))
        .collect();
    if matching.is_empty() {
        return (display_local_bounds, None);
    }
    let slot = cycle_index % (matching.len() + 1);
    if slot < matching.len() {
        let cand = matching[slot];
        (cand.local_rect, Some(cand))
    } else {
        (display_local_bounds, None)
    }
}

fn dict_raw(dict: &CFDictionary, key: &CFString) -> Option<*const c_void> {
    let val = unsafe { dict.value((key as *const CFString).cast::<c_void>()) };
    if val.is_null() { None } else { Some(val) }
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
    let ok = unsafe { objc2_core_graphics::CGRectMakeWithDictionaryRepresentation(Some(sub), &mut cg_rect) };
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
