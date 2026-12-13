use super::progress_window::VeloUpdateProgressController;
use super::{
    ACTIVE_PROGRESS, UPDATE_DOWNLOADING, UPDATE_IN_PROGRESS, close_progress_window,
    show_error_with_releases_button, terminate_if_no_visible_windows,
};
use crate::core::i18n::{Lang, current_lang};
use crate::core::updater::UpdateManifest;
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

pub(super) fn download_and_apply_update(
    manifest: UpdateManifest,
    target_app: PathBuf,
    open_files: Vec<PathBuf>,
    mtm: MainThreadMarker,
) {
    use mistkit::updater::install::{Install, Phase};
    UPDATE_DOWNLOADING.store(true, Ordering::SeqCst);
    let ctrl = VeloUpdateProgressController::new_downloading(&manifest.version, manifest.size, mtm);
    let cancelled = ctrl.cancelled_flag();
    let install = Install {
        manifest,
        target: target_app,
        relaunch: open_files,
        english: matches!(current_lang(), Lang::En),
        cancelled: cancelled.clone(),
    };
    let task = install.start(
        |phase| {
            ACTIVE_PROGRESS.with_borrow(|slot| {
                if let Some(ctrl) = slot {
                    match phase {
                        Phase::Download {
                            received,
                            total,
                            bytes_per_sec,
                        } => ctrl.update_download_progress(received, total, bytes_per_sec),
                        Phase::Verifying => ctrl.set_phase_verifying(),
                        Phase::Ready => ctrl.set_phase_ready_to_restart(),
                    }
                }
            });
        },
        move |result, mtm| {
            close_progress_window(false);
            UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if !cancelled.load(Ordering::Acquire) {
                match result {
                    Ok(()) => return NSApplication::sharedApplication(mtm).terminate(None),
                    Err(err) => show_error_with_releases_button(
                        current_lang().pick("自动更新失败", "Update Failed"),
                        &err,
                        mtm,
                    ),
                }
            }
            terminate_if_no_visible_windows(mtm);
        },
    );
    if let Some(task) = task {
        ctrl.set_task(task);
    }
    ACTIVE_PROGRESS.with_borrow_mut(|slot| {
        if let Some(old) = slot.replace(ctrl) {
            old.close_immediate();
        }
    });
}
