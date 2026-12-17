//! macOS integration: restrict the system watcher and all writes to a disposable root.
use sifto::platform::fsevents::{Changes, FsEventsWatcher, current_event_id};
use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    process::Command,
    sync::mpsc,
    time::{Duration, Instant},
};

fn wait_for(rx: &mpsc::Receiver<Changes>, mut dirs: HashSet<PathBuf>) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut id = 0;
    while !dirs.is_empty() {
        let batch = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| panic!("{} directories did not arrive", dirs.len()));
        assert!(batch.gaps.is_empty());
        id = id.max(batch.max_event_id);
        for p in batch.dirs.paths() {
            dirs.remove(p);
        }
    }
    assert!(id > 0);
    id
}
#[test]
#[ignore = "macOS FSEvents requires a live local volume"]
fn receives_large_burst_then_replays_offline_edits() {
    objc2::rc::autoreleasepool(|_| {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let dirs: HashSet<_> = (0..200).map(|n| root.join(format!("dir{n}"))).collect();
        for dir in &dirs {
            fs::create_dir(dir).unwrap();
        }
        let watch = |since| {
            let (tx, rx) = mpsc::channel();
            let watcher = FsEventsWatcher::start(
                std::slice::from_ref(&root),
                &[],
                Some(since),
                move |batch| {
                    let _ = tx.send(batch);
                },
            )
            .expect("FSEvents stream");
            (watcher, rx)
        };
        // Use a separate process since Sifto explicitly ignores its own writes.
        let write = |name: &str| {
            assert!(
                Command::new("/usr/bin/touch")
                    .args(dirs.iter().map(|d| d.join(name)))
                    .status()
                    .unwrap()
                    .success()
            )
        };
        let (watcher, rx) = watch(current_event_id());
        write("active.txt");
        let checkpoint = wait_for(&rx, dirs.clone());
        drop(watcher);
        write("replayed.txt");
        let (_watcher, rx) = watch(checkpoint);
        let last = wait_for(&rx, dirs);
        assert!(last > checkpoint);
    });
}
