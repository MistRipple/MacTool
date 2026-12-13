//! Opt-in, per-application update preferences and scheduling.
//! Standard defaults are scoped to the running app's bundle identifier.
use block2::RcBlock;
use objc2::rc::Retained;
use objc2_foundation::{NSString, NSTimer, NSUserDefaults};
use std::{
    cell::RefCell,
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const AUTO: &str = "autoCheckUpdates";
const LAST: &str = "lastUpdateCheckTimestamp";
pub const AUTO_CHECK_INTERVAL_SECS: f64 = 86_400.0;

pub fn load_auto_check_pref() -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(AUTO))
}

pub fn save_auto_check_pref(enabled: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(enabled, &NSString::from_str(AUTO));
}

pub fn unix_now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|t| t.as_secs_f64())
        .unwrap_or_default()
}

/// A clock rollback or a missing timestamp must not suppress updates forever.
pub fn remaining_delay(last: f64, now: f64, interval: f64) -> f64 {
    if last > 0.0 && last <= now {
        (interval - (now - last)).max(0.0)
    } else {
        0.0
    }
}

fn remaining_auto_check_delay(last: f64, now: f64) -> f64 {
    remaining_delay(last, now, AUTO_CHECK_INTERVAL_SECS)
}

fn auto_check_delay() -> f64 {
    let last = NSUserDefaults::standardUserDefaults().doubleForKey(&NSString::from_str(LAST));
    remaining_auto_check_delay(last, unix_now_secs())
}

pub fn should_run_auto_check_now() -> bool {
    load_auto_check_pref() && auto_check_delay() == 0.0
}

pub fn record_check_timestamp() {
    NSUserDefaults::standardUserDefaults()
        .setDouble_forKey(unix_now_secs(), &NSString::from_str(LAST));
}

// At most one one-shot timer per executable. Only apps with a persistent
// event loop opt into rescheduling. No timer is started by the library.
thread_local! {
    static AUTO_CHECK_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
}

pub fn schedule_daily_check(busy: &'static AtomicBool, start: fn(bool)) {
    AUTO_CHECK_TIMER.with(|timer| {
        if let Some(previous) = timer.take() {
            previous.invalidate();
        }
        if !load_auto_check_pref() {
            return;
        }
        let min_delay = if busy.load(Ordering::SeqCst) {
            60.0
        } else {
            4.0
        };
        let delay = auto_check_delay().max(min_delay);
        let callback = RcBlock::new(move |_: NonNull<NSTimer>| {
            if !busy.load(Ordering::SeqCst) && should_run_auto_check_now() {
                start(false);
            }
            schedule_daily_check(busy, start);
        });
        // SAFETY: NSTimer retains the block. Its captures have static lifetime.
        let next = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(delay, false, &callback)
        };
        timer.replace(Some(next));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_checks_observe_the_last_attempt_and_clock_changes() {
        let now = 2.0 * AUTO_CHECK_INTERVAL_SECS;
        assert_eq!(remaining_auto_check_delay(0.0, now), 0.0);
        assert_eq!(
            remaining_auto_check_delay(now, now),
            AUTO_CHECK_INTERVAL_SECS
        );
        assert_eq!(remaining_auto_check_delay(now + 1.0, now), 0.0);
        assert_eq!(
            remaining_auto_check_delay(now - AUTO_CHECK_INTERVAL_SECS, now),
            0.0
        );
        assert_eq!(
            remaining_auto_check_delay(now - AUTO_CHECK_INTERVAL_SECS + 1.0, now),
            1.0
        );
    }
}
