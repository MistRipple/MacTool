use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSScreen};
use objc2_core_foundation::{CGPoint, CGRect};

use crate::core::model::HotCorner;

/// Corner activation hit zone in logical points from both intersecting edges.
const TRIGGER_MARGIN: f64 = 5.0;
/// Distance cursor must leave the corner before re-arming (prevents jittery re-triggers).
const REARM_MARGIN: f64 = 48.0;
/// Minimum interval between consecutive corner activations.
const TRIGGER_COOLDOWN: Duration = Duration::from_millis(450);
/// Brief dwell time required ONLY on shared/internal multi-monitor corners where a cursor can
/// sweep across displays, preventing accidental triggers while still letting users intentionally
/// activate Pano from that display's corner.
pub const SHARED_CORNER_DWELL_SECS: f64 = 0.14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CornerAction {
    /// Do nothing and cancel any pending shared-corner dwell timer.
    None,
    /// Solid outer corner hit — activate immediately (0ms latency).
    TriggerNow,
    /// Shared multi-monitor corner entered — schedule a one-shot dwell timer.
    ArmDwell,
    /// Still resting inside the shared corner — keep the existing dwell timer running.
    KeepDwell,
}

/// Multi-monitor-aware, event-driven hot-corner state machine (zero Accessibility permissions,
/// zero idle CPU wakeups, and zero per-event WindowServer IPC by caching display frames).
#[derive(Debug)]
pub struct HotCornerMonitor {
    armed: bool,
    dwell_pending: bool,
    last_triggered: Option<Instant>,
    cached_frames: Vec<CGRect>,
}

impl Default for HotCornerMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl HotCornerMonitor {
    pub fn new() -> Self {
        Self {
            armed: true,
            dwell_pending: false,
            last_triggered: None,
            cached_frames: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.armed = true;
        self.dwell_pending = false;
        self.last_triggered = None;
    }

    /// Snapshots all attached display frames once (call on enable and on
    /// `NSApplicationDidChangeScreenParametersNotification`) so `MouseMoved` events
    /// run in pure L1-cached float math with zero SkyLight IPC or heap allocations.
    pub fn refresh_screens(&mut self, mtm: MainThreadMarker) {
        self.cached_frames.clear();
        for screen in NSScreen::screens(mtm).iter() {
            self.cached_frames.push(screen.frame());
        }
    }

    /// Evaluates the live cursor location across all cached displays.
    pub fn evaluate(&mut self, corner: HotCorner, mtm: MainThreadMarker) -> CornerAction {
        if corner == HotCorner::None {
            self.reset();
            return CornerAction::None;
        }
        if self.cached_frames.is_empty() {
            self.refresh_screens(mtm);
        }
        let loc = NSEvent::mouseLocation();
        let Some(target_idx) = screen_index_for_point(loc, &self.cached_frames) else {
            self.dwell_pending = false;
            return CornerAction::None;
        };
        let frame = self.cached_frames[target_idx];
        let (in_trigger, outside_rearm) = corner_hit_test(loc, frame, corner);

        // Fast path for 99.9% of cursor movements outside the corner: avoid even querying
        // `pressedMouseButtons` or `Instant::now()`!
        if !in_trigger {
            self.dwell_pending = false;
            if outside_rearm {
                self.armed = true;
            }
            return CornerAction::None;
        }

        let buttons_pressed = NSEvent::pressedMouseButtons() != 0;
        let frames = std::mem::take(&mut self.cached_frames);
        let action = self.evaluate_at(loc, &frames, corner, buttons_pressed, Instant::now());
        self.cached_frames = frames;
        action
    }

    /// Confirms a pending shared-corner dwell timer after `SHARED_CORNER_DWELL_SECS`.
    pub fn confirm_dwell(&mut self, corner: HotCorner, mtm: MainThreadMarker) -> bool {
        if corner == HotCorner::None || !self.dwell_pending {
            self.dwell_pending = false;
            return false;
        }
        if self.cached_frames.is_empty() {
            self.refresh_screens(mtm);
        }
        let loc = NSEvent::mouseLocation();
        let buttons_pressed = NSEvent::pressedMouseButtons() != 0;
        let frames = std::mem::take(&mut self.cached_frames);
        let ok = self.confirm_dwell_at(loc, &frames, corner, buttons_pressed, Instant::now());
        self.cached_frames = frames;
        ok
    }

    pub(crate) fn evaluate_at(
        &mut self,
        loc: CGPoint,
        frames: &[CGRect],
        corner: HotCorner,
        buttons_pressed: bool,
        now: Instant,
    ) -> CornerAction {
        if corner == HotCorner::None {
            self.reset();
            return CornerAction::None;
        }

        let Some(target_idx) = screen_index_for_point(loc, frames) else {
            self.dwell_pending = false;
            return CornerAction::None;
        };
        let frame = frames[target_idx];
        let (in_trigger, outside_rearm) = corner_hit_test(loc, frame, corner);

        if buttons_pressed {
            // Never trigger while dragging a window, selecting text, or dragging Launchpad icons.
            self.dwell_pending = false;
            if outside_rearm {
                self.armed = true;
            }
            return CornerAction::None;
        }

        if in_trigger {
            if !self.armed {
                self.dwell_pending = false;
                return CornerAction::None;
            }
            if self
                .last_triggered
                .is_some_and(|t| now.duration_since(t) < TRIGGER_COOLDOWN)
            {
                self.dwell_pending = false;
                return CornerAction::None;
            }

            if is_shared_corner(target_idx, corner, frames) {
                if self.dwell_pending {
                    return CornerAction::KeepDwell;
                }
                self.dwell_pending = true;
                return CornerAction::ArmDwell;
            }

            self.armed = false;
            self.dwell_pending = false;
            self.last_triggered = Some(now);
            return CornerAction::TriggerNow;
        }

        self.dwell_pending = false;
        if outside_rearm {
            self.armed = true;
        }
        CornerAction::None
    }

    pub(crate) fn confirm_dwell_at(
        &mut self,
        loc: CGPoint,
        frames: &[CGRect],
        corner: HotCorner,
        buttons_pressed: bool,
        now: Instant,
    ) -> bool {
        if corner == HotCorner::None || !self.dwell_pending || !self.armed || buttons_pressed {
            self.dwell_pending = false;
            return false;
        }
        if self
            .last_triggered
            .is_some_and(|t| now.duration_since(t) < TRIGGER_COOLDOWN)
        {
            self.dwell_pending = false;
            return false;
        }
        let Some(target_idx) = screen_index_for_point(loc, frames) else {
            self.dwell_pending = false;
            return false;
        };
        let (in_trigger, _) = corner_hit_test(loc, frames[target_idx], corner);
        self.dwell_pending = false;
        if in_trigger {
            self.armed = false;
            self.last_triggered = Some(now);
            true
        } else {
            false
        }
    }
}

/// Finds the screen containing `pt`, preferring half-open `[min, max)` containment first so
/// shared multi-monitor seams assign deterministically to the adjacent display, with a tiny
/// sub-pixel bezel tolerance fallback so Retina edge clamping never drops a corner hit.
pub fn screen_index_for_point(pt: CGPoint, frames: &[CGRect]) -> Option<usize> {
    if let Some(idx) = frames.iter().position(|f| {
        pt.x >= f.origin.x
            && pt.x < f.origin.x + f.size.width
            && pt.y >= f.origin.y
            && pt.y < f.origin.y + f.size.height
    }) {
        return Some(idx);
    }
    if let Some(idx) = frames.iter().position(|f| {
        pt.x >= f.origin.x
            && pt.x <= f.origin.x + f.size.width
            && pt.y >= f.origin.y
            && pt.y <= f.origin.y + f.size.height
    }) {
        return Some(idx);
    }
    const BEZEL_TOL: f64 = 2.0;
    frames.iter().position(|f| {
        pt.x >= f.origin.x - BEZEL_TOL
            && pt.x <= f.origin.x + f.size.width + BEZEL_TOL
            && pt.y >= f.origin.y - BEZEL_TOL
            && pt.y <= f.origin.y + f.size.height + BEZEL_TOL
    })
}

fn corner_hit_test(loc: CGPoint, frame: CGRect, corner: HotCorner) -> (bool, bool) {
    let dx_left = (loc.x - frame.origin.x).abs();
    let dx_right = ((frame.origin.x + frame.size.width) - loc.x).abs();
    let dy_bottom = (loc.y - frame.origin.y).abs();
    let dy_top = ((frame.origin.y + frame.size.height) - loc.y).abs();

    match corner {
        HotCorner::TopLeft => (
            dx_left <= TRIGGER_MARGIN && dy_top <= TRIGGER_MARGIN,
            dx_left > REARM_MARGIN || dy_top > REARM_MARGIN,
        ),
        HotCorner::TopRight => (
            dx_right <= TRIGGER_MARGIN && dy_top <= TRIGGER_MARGIN,
            dx_right > REARM_MARGIN || dy_top > REARM_MARGIN,
        ),
        HotCorner::BottomLeft => (
            dx_left <= TRIGGER_MARGIN && dy_bottom <= TRIGGER_MARGIN,
            dx_left > REARM_MARGIN || dy_bottom > REARM_MARGIN,
        ),
        HotCorner::BottomRight => (
            dx_right <= TRIGGER_MARGIN && dy_bottom <= TRIGGER_MARGIN,
            dx_right > REARM_MARGIN || dy_bottom > REARM_MARGIN,
        ),
        HotCorner::None => (false, true),
    }
}

/// Returns `true` if another display touches either edge meeting at `corner` of `frames[idx]`,
/// meaning the mouse can pass straight through that corner onto the neighboring monitor.
fn is_shared_corner(idx: usize, corner: HotCorner, frames: &[CGRect]) -> bool {
    if frames.len() <= 1 || corner == HotCorner::None {
        return false;
    }
    let f = frames[idx];
    let left = f.origin.x;
    let right = f.origin.x + f.size.width;
    let bottom = f.origin.y;
    let top = f.origin.y + f.size.height;
    const EDGE_TOL: f64 = 2.5;

    for (other_idx, o) in frames.iter().enumerate() {
        if other_idx == idx {
            continue;
        }
        let o_left = o.origin.x;
        let o_right = o.origin.x + o.size.width;
        let o_bottom = o.origin.y;
        let o_top = o.origin.y + o.size.height;

        let touches = match corner {
            HotCorner::TopLeft => {
                ((o_right - left).abs() <= EDGE_TOL
                    && top >= o_bottom - EDGE_TOL
                    && top <= o_top + EDGE_TOL)
                    || ((o_bottom - top).abs() <= EDGE_TOL
                        && left >= o_left - EDGE_TOL
                        && left <= o_right + EDGE_TOL)
            }
            HotCorner::TopRight => {
                ((o_left - right).abs() <= EDGE_TOL
                    && top >= o_bottom - EDGE_TOL
                    && top <= o_top + EDGE_TOL)
                    || ((o_bottom - top).abs() <= EDGE_TOL
                        && right >= o_left - EDGE_TOL
                        && right <= o_right + EDGE_TOL)
            }
            HotCorner::BottomLeft => {
                ((o_right - left).abs() <= EDGE_TOL
                    && bottom >= o_bottom - EDGE_TOL
                    && bottom <= o_top + EDGE_TOL)
                    || ((o_top - bottom).abs() <= EDGE_TOL
                        && left >= o_left - EDGE_TOL
                        && left <= o_right + EDGE_TOL)
            }
            HotCorner::BottomRight => {
                ((o_left - right).abs() <= EDGE_TOL
                    && bottom >= o_bottom - EDGE_TOL
                    && bottom <= o_top + EDGE_TOL)
                    || ((o_top - bottom).abs() <= EDGE_TOL
                        && right >= o_left - EDGE_TOL
                        && right <= o_right + EDGE_TOL)
            }
            HotCorner::None => false,
        };
        if touches {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::CGSize;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
    }

    #[test]
    fn single_monitor_outer_corner_triggers_immediately_and_rearms() {
        let screens = [rect(0.0, 0.0, 2560.0, 1440.0)];
        let mut mon = HotCornerMonitor::new();
        let t0 = Instant::now();

        // Enter bottom-left -> instant trigger
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(1.0, 1.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0
            ),
            CornerAction::TriggerNow
        );
        // Stay in corner -> does not double-fire
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(2.0, 1.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0 + Duration::from_secs(1)
            ),
            CornerAction::None
        );
        // Move only 20pt away (still inside rearm margin) -> stays disarmed
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(20.0, 20.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0 + Duration::from_secs(1)
            ),
            CornerAction::None
        );
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(1.0, 1.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0 + Duration::from_secs(1)
            ),
            CornerAction::None
        );
        // Move outside rearm margin -> re-arms and fires again after cooldown
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(100.0, 100.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0 + Duration::from_secs(1)
            ),
            CornerAction::None
        );
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(0.0, 0.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0 + Duration::from_secs(1)
            ),
            CornerAction::TriggerNow
        );
    }

    #[test]
    fn multi_monitor_shared_corner_uses_dwell_while_outer_corner_is_instant() {
        // Side-by-side monitors sharing x = 1920 along y = 0..1080
        let screens = [
            rect(0.0, 0.0, 1920.0, 1080.0),
            rect(1920.0, 0.0, 2560.0, 1440.0),
        ];
        let mut mon = HotCornerMonitor::new();
        let t0 = Instant::now();

        // Right monitor's bottom-left (1920, 0) touches left monitor -> ArmDwell (no accidental pass-through!)
        assert_eq!(
            screen_index_for_point(CGPoint::new(1920.0, 1.0), &screens),
            Some(1)
        );
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(1921.0, 1.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0
            ),
            CornerAction::ArmDwell
        );
        // Still inside shared corner -> KeepDwell
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(1922.0, 2.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0 + Duration::from_millis(40)
            ),
            CornerAction::KeepDwell
        );
        // Dwelling succeeds after timer fires
        assert!(mon.confirm_dwell_at(
            CGPoint::new(1921.0, 1.0),
            &screens,
            HotCorner::BottomLeft,
            false,
            t0 + Duration::from_millis(150),
        ));

        // Move away and test Right monitor's bottom-right (outer corner) -> instant TriggerNow
        let t1 = t0 + Duration::from_secs(2);
        mon.evaluate_at(
            CGPoint::new(2400.0, 400.0),
            &screens,
            HotCorner::BottomRight,
            false,
            t1,
        );
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(4479.0, 1.0),
                &screens,
                HotCorner::BottomRight,
                false,
                t1
            ),
            CornerAction::TriggerNow
        );
    }

    #[test]
    fn uneven_multi_monitor_unblocked_inner_corner_is_instant() {
        // Left monitor is raised vertically (y = 360..1440), so Right monitor's bottom-left (1920, 0)
        // is a physical stop with NO monitor touching it!
        let screens = [
            rect(0.0, 360.0, 1920.0, 1080.0),
            rect(1920.0, 0.0, 2560.0, 1440.0),
        ];
        let mut mon = HotCornerMonitor::new();
        let t0 = Instant::now();
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(1921.0, 1.0),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0
            ),
            CornerAction::TriggerNow
        );
    }

    #[test]
    fn pressed_mouse_button_suppresses_hot_corner() {
        let screens = [rect(0.0, 0.0, 2560.0, 1440.0)];
        let mut mon = HotCornerMonitor::new();
        let t0 = Instant::now();
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(0.0, 0.0),
                &screens,
                HotCorner::BottomLeft,
                true,
                t0
            ),
            CornerAction::None
        );
    }

    #[test]
    fn subpixel_edge_bezel_clamping_still_hits_corner() {
        let screens = [rect(0.0, 0.0, 2560.0, 1440.0)];
        let mut mon = HotCornerMonitor::new();
        let t0 = Instant::now();
        assert_eq!(
            mon.evaluate_at(
                CGPoint::new(-0.5, -0.25),
                &screens,
                HotCorner::BottomLeft,
                false,
                t0
            ),
            CornerAction::TriggerNow
        );
    }
}
