use super::capture::expire_pause;
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

#[test]
fn timed_pause_expires_exactly_once() {
    let now = Instant::now();
    let until = now + Duration::from_secs(1);
    let pause = Cell::new(Some(until));
    assert!(!expire_pause(&pause, now));
    assert!(expire_pause(&pause, until));
    assert_eq!(pause.get(), None);
    assert!(!expire_pause(&pause, until));
}
