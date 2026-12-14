//! One transfer, verification and commit sequence for standalone product updates.
use super::{manifest::UpdateManifest, prepare, transfer};
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_foundation::NSURLSessionDataTask;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub enum Phase {
    Download {
        received: u64,
        total: u64,
        bytes_per_sec: f64,
    },
    Verifying,
    Ready,
}

pub struct Install {
    pub manifest: UpdateManifest,
    pub target: PathBuf,
    pub relaunch: Vec<PathBuf>,
    pub english: bool,
    pub cancelled: Arc<AtomicBool>,
}
impl Install {
    /// The UI owns cancellation. Deliver the terminal result once on the main
    /// queue, even when the user cancels while the helper is preparing.
    pub fn start(
        self,
        progress: fn(Phase),
        finish: impl FnOnce(Result<(), String>, MainThreadMarker) + Send + 'static,
    ) -> Option<Retained<NSURLSessionDataTask>> {
        let Self {
            manifest,
            target,
            relaunch,
            english,
            cancelled,
        } = self;
        let start = Instant::now();
        let last = AtomicU64::new(0);
        let abort = cancelled.clone();
        let notify = Box::new(move |received, total| {
            let elapsed = start.elapsed();
            let now = elapsed.as_millis() as u64;
            if received != total && now.saturating_sub(last.load(Ordering::Relaxed)) < 50 {
                return;
            }
            last.store(now, Ordering::Relaxed);
            let bytes_per_sec = received as f64 / elapsed.as_secs_f64().max(0.001);
            let abort = abort.clone();
            DispatchQueue::main().exec_async(move || {
                if !abort.load(Ordering::Acquire) {
                    progress(Phase::Download {
                        received,
                        total,
                        bytes_per_sec,
                    });
                }
            });
        });
        let url = manifest.url.clone();
        transfer::archive(
            &url,
            manifest.size,
            english,
            Some(notify),
            move |download| {
                let staged = download.and_then(|archive| {
                    if cancelled.load(Ordering::Acquire) {
                        return Err("Cancelled".into());
                    }
                    let abort = cancelled.clone();
                    DispatchQueue::main().exec_async(move || {
                        if !abort.load(Ordering::Acquire) {
                            progress(Phase::Verifying);
                        }
                    });
                    prepare(&target, &archive, &manifest.to_pretty_json())
                });
                DispatchQueue::main().exec_async(move || {
                    let mtm = MainThreadMarker::new().expect("main dispatch queue");
                    let plan = match staged {
                        Ok(plan) => plan,
                        Err(error) => return finish(Err(error), mtm),
                    };
                    if cancelled.load(Ordering::Acquire) {
                        return finish(Err("Cancelled".into()), mtm);
                    }
                    progress(Phase::Ready);
                    let delay = DispatchTime::try_from(Duration::from_millis(350)).unwrap();
                    let _ = DispatchQueue::main().after(delay, move || {
                        let mtm = MainThreadMarker::new().expect("main dispatch queue");
                        let result = if cancelled.load(Ordering::Acquire) {
                            Err("Cancelled".into())
                        } else {
                            plan.commit(&relaunch)
                        };
                        finish(result, mtm);
                    });
                });
            },
        )
    }
}
