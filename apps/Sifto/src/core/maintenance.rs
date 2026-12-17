//! Transient state owned by a single immutable base and its mutable overlay.
//! A replacement base cannot inherit the former overlay's age or write retry.
use super::changes::Gap;
use std::time::{Duration, Instant};

const IDLE_FLUSH: Duration = Duration::from_secs(10 * 60);
const MAX_DIRTY_AGE: Duration = Duration::from_secs(2 * 60 * 60);
const FLUSH_RETRY: Duration = Duration::from_secs(60);
pub(super) const MAX_EDITS: usize = 25_000;
const RECOVERY_INTERVAL: Duration = Duration::from_secs(120);
const RECOVERY_QUIET: Duration = Duration::from_secs(6);
const RECOVERY_MAX_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Flush {
    Idle,
    Age,
    Capacity,
    Retry,
}

#[derive(Debug, Clone, Copy)]
struct Deadline<T> {
    first: Instant,
    at: Instant,
    reason: T,
}

#[derive(Debug, Clone, Default)]
struct Recovery {
    pending: Option<Deadline<Gap>>,
    not_before: Option<Instant>,
}

impl Recovery {
    fn schedule(&mut self, now: Instant, reason: Gap) {
        let task = self.pending.get_or_insert(Deadline {
            first: now,
            at: now,
            reason,
        });
        let at = (now + RECOVERY_QUIET).min(task.first + RECOVERY_MAX_WAIT);
        task.at = self.not_before.map_or(at, |limit| at.max(limit));
    }

    fn due(&self, now: Instant) -> Option<Gap> {
        self.pending.filter(|d| d.at <= now).map(|d| d.reason)
    }

    fn rebuilding(&mut self, now: Instant) {
        self.pending = None;
        self.not_before = Some(now + RECOVERY_INTERVAL);
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Maintenance {
    dirty: Option<Deadline<Flush>>,
    recovery: Recovery,
    // A failed read must never advance the last trustworthy replay position.
    pub read_failed: bool,
}

impl Maintenance {
    pub fn changed(&mut self, now: Instant) {
        let task = self.dirty.get_or_insert(Deadline {
            first: now,
            at: now,
            reason: Flush::Idle,
        });
        if task.reason == Flush::Retry {
            return;
        }
        let limit = task.first + MAX_DIRTY_AGE;
        task.at = (now + IDLE_FLUSH).min(limit);
        task.reason = if task.at == limit {
            Flush::Age
        } else {
            Flush::Idle
        };
    }

    pub fn retry_write(&mut self, now: Instant) {
        self.dirty = Some(Deadline {
            first: now,
            at: now + FLUSH_RETRY,
            reason: Flush::Retry,
        });
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.recovery
            .pending
            .map(|d| d.at)
            .or_else(|| self.dirty.map(|d| d.at))
    }

    pub fn flush_due(&self, now: Instant, edits: usize) -> Option<Flush> {
        if self.recovery.pending.is_some() || edits == 0 {
            return None;
        }
        let task = self.dirty?;
        if task.reason != Flush::Retry && edits >= MAX_EDITS {
            return Some(Flush::Capacity);
        }
        (now >= task.at).then_some(task.reason)
    }

    pub fn write_failed(&self) -> bool {
        self.dirty.is_some_and(|d| d.reason == Flush::Retry)
    }

    pub fn gap(&self) -> bool {
        self.read_failed || self.recovery.pending.is_some()
    }

    pub fn schedule(&mut self, now: Instant, reason: Gap) -> bool {
        let first = self.recovery.pending.is_none();
        self.recovery.schedule(now, reason);
        first
    }

    pub fn recovery_due(&self, now: Instant) -> Option<Gap> {
        self.recovery.due(now)
    }

    pub fn scan_attempted(&mut self, now: Instant) {
        self.recovery.rebuilding(now);
    }

    pub fn compacted(&self) -> Self {
        // Publishing an overlay is not a scan. Keep the cooldown and any
        // failed read, but forget every deadline tied to the written edits.
        Self {
            dirty: None,
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compaction_waits_for_quiet_but_never_starves_or_spins_on_failure() {
        let mut timer = Maintenance::default();
        let t = Instant::now();
        assert_eq!(timer.flush_due(t, 0), None);
        timer.changed(t);
        assert_eq!(timer.flush_due(t, MAX_EDITS), Some(Flush::Capacity));
        assert_eq!(timer.flush_due(t + IDLE_FLUSH, 1), Some(Flush::Idle));
        for minute in 1..120 {
            let now = t + Duration::from_secs(60 * minute);
            timer.changed(now);
            assert_eq!(timer.flush_due(now, 1), None);
        }
        let end = t + MAX_DIRTY_AGE;
        assert_eq!(timer.flush_due(end, 1), Some(Flush::Age));
        timer.retry_write(end);
        timer.changed(end + Duration::from_secs(1));
        assert_eq!(timer.flush_due(end, MAX_EDITS), None);
        assert_eq!(
            timer.flush_due(end + FLUSH_RETRY, MAX_EDITS),
            Some(Flush::Retry)
        );
        assert_eq!(timer.compacted().deadline(), None);
    }
    #[test]
    fn a_pending_gap_wins_over_a_large_overlay_and_cooldown_survives_publication() {
        let t = Instant::now();
        let mut m = Maintenance::default();
        m.scan_attempted(t);
        m.changed(t);
        m = m.compacted();
        m.changed(t);
        m.schedule(t, Gap::QueueLimit);
        assert_eq!(m.flush_due(t, MAX_EDITS), None);
        assert_eq!(m.deadline(), Some(t + RECOVERY_INTERVAL));
        assert_eq!(m.recovery_due(t + RECOVERY_INTERVAL), Some(Gap::QueueLimit));
    }
    #[test]
    fn recovery_coalesces_drops_and_retries_after_a_cooldown_without_a_new_event() {
        let t = Instant::now();
        let mut r = Recovery::default();
        for second in 0..=27 {
            let now = t + Duration::from_secs(second);
            r.schedule(now, Gap::Stream);
            assert!(r.due(now).is_none());
        }
        let start = t + RECOVERY_MAX_WAIT;
        assert!(r.due(start).is_some());
        r.rebuilding(start);
        assert!(r.pending.is_none());
        r.schedule(start + Duration::from_secs(2), Gap::Stream);
        r.schedule(start + Duration::from_secs(50), Gap::Stream);
        assert_eq!(r.pending.map(|p| p.at), Some(start + RECOVERY_INTERVAL));
        assert!(r.due(start + RECOVERY_INTERVAL).is_some());
        r.rebuilding(start + RECOVERY_INTERVAL);
        assert!(r.due(start + Duration::from_secs(86400)).is_none());
    }

    #[test]
    fn recovery_stays_bounded_under_a_day_of_simulated_event_storms() {
        let mut r = Recovery::default();
        let t = Instant::now();
        let mut began = Vec::new();
        for second in 0..86400 {
            let now = t + Duration::from_secs(second);
            if second % 3600 < 45 {
                r.schedule(now, Gap::Stream);
            }
            if r.due(now).is_some() {
                r.rebuilding(now);
                began.push(second);
            }
        }
        assert_eq!(began.len(), 48);
        assert!(
            began
                .windows(2)
                .all(|pair| pair[1] - pair[0] >= RECOVERY_INTERVAL.as_secs())
        );
        assert!(r.pending.is_none());
    }
}
