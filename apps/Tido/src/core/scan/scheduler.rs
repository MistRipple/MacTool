//! Limit disk contention without tying up AppKit. Each panel has at most one
//! worker. Waiting workers can be cancelled even when no scan has finished.
use super::Progress;
use std::sync::{Condvar, Mutex, atomic::Ordering::Relaxed};
use std::time::Duration;

const PARALLEL_SCANS: usize = 2;
pub(super) static DISK: Slots = Slots::new();

pub(super) struct Slots {
    active: Mutex<usize>,
    available: Condvar,
}
pub(super) struct Permit<'a>(&'a Slots);

impl Slots {
    const fn new() -> Self {
        Self {
            active: Mutex::new(0),
            available: Condvar::new(),
        }
    }

    pub(super) fn acquire(&self, progress: &Progress) -> Option<Permit<'_>> {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        while *active >= PARALLEL_SCANS && !progress.stop() {
            progress.waiting.store(true, Relaxed);
            (active, _) = self
                .available
                .wait_timeout(active, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner());
        }
        progress.waiting.store(false, Relaxed);
        if progress.stop() {
            return None;
        }
        *active += 1;
        Some(Permit(self))
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.available.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saturated_scans_wait_cancel_and_reuse_slots() {
        let slots = Slots::new();
        let one = slots.acquire(&Progress::default()).unwrap();
        let two = slots.acquire(&Progress::default()).unwrap();
        let queued = Progress::default();
        std::thread::scope(|threads| {
            let waiter = threads.spawn(|| slots.acquire(&queued).is_none());
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !queued.waiting.load(Relaxed) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            let waited = queued.waiting.load(Relaxed);
            queued.cancel();
            assert!(waited && waiter.join().unwrap());
            assert!(!queued.waiting.load(Relaxed));
            assert_eq!(*slots.active.lock().unwrap(), PARALLEL_SCANS);
        });
        drop(one);
        let three = slots.acquire(&Progress::default()).unwrap();
        drop((two, three));
        assert_eq!(*slots.active.lock().unwrap(), 0);
    }
}
