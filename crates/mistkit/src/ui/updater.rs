use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication,
    NSBackingStoreType, NSButton, NSColor, NSControlSize, NSFont, NSFontWeightRegular,
    NSFontWeightSemibold, NSProgressIndicator, NSProgressIndicatorStyle, NSScreen, NSTextAlignment,
    NSTextField, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSURLSessionDataTask};

use crate::bundle::{
    current_bundle_info,
    origin::{self, InstallOrigin},
};
use crate::preferences::{load_auto_check_pref, record_check_timestamp};
use crate::updater::manifest::{Channel, UpdateCheckOutcome, UpdateManifest, current_release_arch};
use std::sync::OnceLock;

/// Only product-specific presentation hooks live in the applications.
pub struct Configuration {
    pub name: &'static str,
    pub slug: &'static str,
    pub version: &'static str,
    pub key: &'static str,
    pub channel: &'static Channel,
    pub latest: &'static str,
    pub releases: &'static str,
    pub brew: &'static str,
    pub activate: fn(MainThreadMarker),
    pub open: fn(&str) -> bool,
    pub copy: fn(&str) -> bool,
    pub format_size: fn(i64) -> String,
    pub feedback: Option<fn(Feedback)>,
}

pub enum Feedback {
    Checking,
    Idle,
    Confirmed(&'static str),
}
static CONFIG: OnceLock<Configuration> = OnceLock::new();
pub fn configure(config: Configuration) {
    assert!(
        CONFIG.set(config).is_ok(),
        "configure the updater once at application startup"
    );
}
fn config() -> &'static Configuration {
    CONFIG
        .get()
        .expect("configure the updater before using the UI")
}
pub fn busy() -> bool {
    UPDATE_IN_PROGRESS.load(Ordering::SeqCst)
}
static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static UPDATE_IN_ENGLISH: AtomicBool = AtomicBool::new(false);
pub fn set_english(enabled: bool) {
    UPDATE_IN_ENGLISH.store(enabled, Ordering::Relaxed);
}
fn english() -> bool {
    UPDATE_IN_ENGLISH.load(Ordering::Relaxed)
}
fn text(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

thread_local! {
    static ACTIVE_PROGRESS: RefCell<Option<Retained<MistUpdateProgressController>>> =
        const { RefCell::new(None) };
}

pub fn save_auto_check_pref(enabled: bool) {
    crate::preferences::save_auto_check_pref(enabled);
    maybe_schedule_daily_auto_check();
}

pub fn maybe_schedule_daily_auto_check() {
    crate::preferences::schedule_daily_check(&UPDATE_IN_PROGRESS, start_update_check);
}

pub fn start_update_check(interactive: bool) {
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        if interactive {
            ACTIVE_PROGRESS.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    ctrl.bring_to_front();
                }
            });
        }
        return;
    }

    record_check_timestamp();
    let name = config().name;
    let (current_version, current_build, bundle_path) = current_bundle_info(config().version);

    let feedback = config().feedback.filter(|_| interactive);
    let started = std::time::Instant::now();
    if let Some(show) = feedback {
        show(Feedback::Checking);
    }
    let cancelled = if interactive
        && feedback.is_none()
        && let Some(mtm) = MainThreadMarker::new()
    {
        let ctrl = MistUpdateProgressController::new(
            text("检查更新", "Check for Updates"),
            text("正在检查更新…", "Checking for updates…"),
            &format!(
                "{name} v{current_version} · {}",
                text(
                    "正在连接 GitHub Releases…",
                    "Connecting to GitHub Releases…"
                )
            ),
            mtm,
        );
        let flag = ctrl.cancelled_flag();
        ACTIVE_PROGRESS.with(|cell| {
            if let Some(old) = cell.borrow_mut().replace(ctrl) {
                old.close();
            }
        });
        flag
    } else {
        Arc::new(AtomicBool::new(false))
    };

    let cancel_cb = Arc::clone(&cancelled);
    let task_opt = crate::updater::transfer::manifest(config().latest, english(), move |result| {
        let delay = std::time::Duration::from_millis(420).saturating_sub(started.elapsed());
        let _ = DispatchQueue::main().after(
            dispatch2::DispatchTime::try_from(delay).unwrap(),
            move || {
                if let Some(show) = feedback {
                    show(Feedback::Idle);
                }
                if cancel_cb.load(Ordering::SeqCst) || (!interactive && !load_auto_check_pref()) {
                    close_progress_window();
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    return;
                }
                let Some(mtm) = MainThreadMarker::new() else {
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    return;
                };
                match result {
                    Err(err) => {
                        close_progress_window();
                        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                        if interactive {
                            show_error_alert(
                                text("检查更新失败", "Update Check Failed"),
                                &format!(
                                    "{}\n{err}",
                                    text(
                                        "无法获取版本清单。",
                                        "Couldn’t fetch the update manifest."
                                    )
                                ),
                                true,
                                mtm,
                            );
                        }
                    }
                    Ok(bytes) => {
                        match config()
                            .channel
                            .evaluate(
                                &bytes,
                                &current_version,
                                current_build,
                                config().key,
                                current_release_arch(),
                            )
                            .map_err(|e| e.localized(english()))
                        {
                            Err(err) => {
                                close_progress_window();
                                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                if interactive {
                                    show_error_alert(
                                        text("更新校验失败", "Update Verification Failed"),
                                        &err,
                                        true,
                                        mtm,
                                    );
                                }
                            }
                            Ok(UpdateCheckOutcome::UpToDate { current_version }) => {
                                close_progress_window();
                                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                if let Some(show) = feedback {
                                    show(Feedback::Confirmed(text("已是最新", "Up to Date")));
                                } else if interactive {
                                    show_info_alert(
                                        text("当前已是最新版本", "Up to Date"),
                                        &format!(
                                            "{name} v{current_version} (Build {current_build})"
                                        ),
                                        mtm,
                                    );
                                }
                            }
                            Ok(UpdateCheckOutcome::UpdateAvailable {
                                current_version,
                                manifest,
                            }) => {
                                close_progress_window();
                                prompt_for_update(&current_version, manifest, bundle_path, mtm);
                            }
                        }
                    }
                }
            },
        );
    });

    if let Some(task) = task_opt {
        ACTIVE_PROGRESS.with(|cell| {
            if let Some(ref ctrl) = *cell.borrow() {
                ctrl.set_task(task);
            }
        });
    }
}

fn prompt_for_update(
    current_version: &str,
    manifest: UpdateManifest,
    bundle_path: PathBuf,
    mtm: MainThreadMarker,
) {
    let origin = origin::detect(&bundle_path, config().slug);
    let size_mb = manifest.size as f64 / (1024.0 * 1024.0);
    let notes = if manifest.notes.trim().is_empty() {
        text(
            "包含性能改进与问题修复。",
            "Performance improvements and bug fixes.",
        )
        .to_string()
    } else {
        manifest.notes.trim().to_string()
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(&format!(
        "{} · {} v{}",
        text("发现新版本", "Update Available"),
        config().name,
        manifest.version
    )));

    let guidance = match origin {
        InstallOrigin::StandaloneWritable => text(
            "应用内升级将验证 Ed25519 签名与 SHA-256，并在替换完成后自动重启应用。",
            "The app will verify the Ed25519 signature and SHA-256 digest, install the update and restart.",
        ),
        InstallOrigin::Homebrew => text(
            "检测到通过 Homebrew Cask 安装，推荐使用 Homebrew 升级以保持记录一致。",
            "Homebrew manages this installation. Use Homebrew to keep its records in sync.",
        ),
        InstallOrigin::ReadOnly | InstallOrigin::Development => text(
            "当前运行位置不可原地覆盖，请通过发布页或 Homebrew 更新。",
            "The app can’t update in this location. Download the latest release or use Homebrew.",
        ),
    };
    let version = &manifest.version;
    let changes = text("更新内容", "Release notes");
    alert.setInformativeText(&NSString::from_str(&format!(
        "v{current_version} → v{version} ({size_mb:.1} MB)\n\n{changes}\n{notes}\n\n{guidance}"
    )));
    match origin {
        InstallOrigin::StandaloneWritable => {
            alert.addButtonWithTitle(&NSString::from_str(text(
                "立即更新并重启",
                "Update and Restart",
            )));
            alert.addButtonWithTitle(&NSString::from_str(text("前往发布页", "View Releases")));
            alert.addButtonWithTitle(&NSString::from_str(text("稍后", "Later")));
            let resp = alert.runModal();
            if resp == NSAlertFirstButtonReturn {
                download_and_apply_update(manifest, bundle_path, mtm);
            } else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                if resp == NSAlertSecondButtonReturn {
                    (config().open)(config().releases);
                }
            }
        }
        InstallOrigin::Homebrew => {
            alert.addButtonWithTitle(&NSString::from_str(text(
                "复制 Homebrew 升级命令",
                "Copy Homebrew Upgrade Command",
            )));
            alert.addButtonWithTitle(&NSString::from_str(text("直接应用内更新", "Update in App")));
            alert.addButtonWithTitle(&NSString::from_str(text("稍后", "Later")));
            let resp = alert.runModal();
            if resp == NSAlertFirstButtonReturn {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                copy_upgrade_command(mtm);
            } else if resp == NSAlertSecondButtonReturn {
                download_and_apply_update(manifest, bundle_path, mtm);
            } else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            }
        }
        InstallOrigin::ReadOnly | InstallOrigin::Development => {
            alert.addButtonWithTitle(&NSString::from_str(text("前往发布页", "View Releases")));
            alert.addButtonWithTitle(&NSString::from_str(text(
                "复制 Homebrew 命令",
                "Copy Homebrew Command",
            )));
            alert.addButtonWithTitle(&NSString::from_str(text("稍后", "Later")));
            let resp = alert.runModal();
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if resp == NSAlertFirstButtonReturn {
                (config().open)(config().releases);
            } else if resp == NSAlertSecondButtonReturn {
                copy_upgrade_command(mtm);
            }
        }
    }
}

fn copy_upgrade_command(mtm: MainThreadMarker) {
    let cmd = config().brew;
    if (config().copy)(config().brew) {
        show_info_alert(
            text("已复制升级命令", "Upgrade Command Copied"),
            &format!(
                "{}\n\n{cmd}",
                text(
                    "请粘贴到终端中执行。",
                    "Paste the command into Terminal to run it."
                )
            ),
            mtm,
        );
    } else {
        show_error_alert(
            text("无法写入剪贴板", "Couldn’t Write to the Clipboard"),
            config().brew,
            false,
            mtm,
        );
    }
}

struct ProgressIvars {
    window: Retained<NSWindow>,
    title_label: Retained<NSTextField>,
    detail_label: Retained<NSTextField>,
    progress_bar: Retained<NSProgressIndicator>,
    action_button: Retained<NSButton>,
    task: RefCell<Option<Retained<NSURLSessionDataTask>>>,
    cancelled: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ProgressIvars]
    struct MistUpdateProgressController;

    unsafe impl NSObjectProtocol for MistUpdateProgressController {}

    impl MistUpdateProgressController {
        #[unsafe(method(mistCancelUpdate:))]
        fn act_cancel(&self, _sender: Option<&AnyObject>) {
            self.ivars().cancelled.store(true, Ordering::SeqCst);
            if let Some(t) = self.ivars().task.borrow_mut().take() {
                t.cancel();
            }
            // The completion callback releases the in-flight check after cancellation.
            close_progress_window();
        }
    }
);

impl MistUpdateProgressController {
    fn new(win_title: &str, heading: &str, detail: &str, mtm: MainThreadMarker) -> Retained<Self> {
        let win_w = 430.0;
        let win_h = 150.0;
        let rect = if let Some(screen) = NSScreen::mainScreen(mtm) {
            let vf = screen.visibleFrame();
            CGRect::new(
                CGPoint::new(
                    vf.origin.x + (vf.size.width - win_w) * 0.5,
                    vf.origin.y + (vf.size.height - win_h) * 0.56,
                ),
                CGSize::new(win_w, win_h),
            )
        } else {
            CGRect::new(CGPoint::new(300.0, 300.0), CGSize::new(win_w, win_h))
        };

        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str(win_title));
        unsafe { window.setReleasedWhenClosed(false) };

        let content = window.contentView().expect("progress window contentView");
        let vfx = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(win_w, win_h)),
        );
        vfx.setMaterial(NSVisualEffectMaterial::HUDWindow);
        vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        vfx.setState(NSVisualEffectState::Active);
        content.addSubview(&vfx);

        let title_label = NSTextField::labelWithString(&NSString::from_str(heading), mtm);
        title_label.setFont(Some(&NSFont::systemFontOfSize_weight(14.0, unsafe {
            NSFontWeightSemibold
        })));
        title_label.setTextColor(Some(&NSColor::labelColor()));
        title_label.setFrame(CGRect::new(
            CGPoint::new(22.0, 108.0),
            CGSize::new(win_w - 44.0, 22.0),
        ));
        vfx.addSubview(&title_label);

        let progress_bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(22.0, 78.0), CGSize::new(win_w - 44.0, 18.0)),
        );
        progress_bar.setStyle(NSProgressIndicatorStyle::Bar);
        progress_bar.setMinValue(0.0);
        progress_bar.setMaxValue(100.0);
        progress_bar.setIndeterminate(true);
        unsafe {
            progress_bar.setUsesThreadedAnimation(true);
            progress_bar.startAnimation(None);
        }
        vfx.addSubview(&progress_bar);

        let detail_label = NSTextField::labelWithString(&NSString::from_str(detail), mtm);
        detail_label.setFont(Some(&NSFont::systemFontOfSize_weight(11.5, unsafe {
            NSFontWeightRegular
        })));
        detail_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        detail_label.setAlignment(NSTextAlignment::Left);
        detail_label.setFrame(CGRect::new(
            CGPoint::new(22.0, 50.0),
            CGSize::new(win_w - 44.0, 18.0),
        ));
        vfx.addSubview(&detail_label);

        let action_button = unsafe {
            let btn = NSButton::buttonWithTitle_target_action(
                &NSString::from_str(text("取消", "Cancel")),
                None,
                None,
                mtm,
            );
            btn.setControlSize(NSControlSize::Regular);
            btn.setFrame(CGRect::new(
                CGPoint::new(win_w - 100.0, 14.0),
                CGSize::new(78.0, 28.0),
            ));
            btn
        };
        vfx.addSubview(&action_button);

        let this = mtm.alloc::<Self>().set_ivars(ProgressIvars {
            window,
            title_label,
            detail_label,
            progress_bar,
            action_button,
            task: RefCell::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        unsafe {
            ctrl.ivars().action_button.setTarget(Some(&ctrl));
            ctrl.ivars()
                .action_button
                .setAction(Some(sel!(mistCancelUpdate:)));
        }
        (config().activate)(mtm);
        ctrl.ivars().window.orderFrontRegardless();
        ctrl.ivars().window.makeKeyAndOrderFront(None);
        ctrl
    }

    fn cancelled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ivars().cancelled)
    }

    fn set_task(&self, task: Retained<NSURLSessionDataTask>) {
        *self.ivars().task.borrow_mut() = Some(task);
    }

    fn update_download_progress(&self, received: u64, total: u64) {
        if total > 0 {
            let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
            self.ivars().progress_bar.setIndeterminate(false);
            unsafe {
                let animator: Retained<AnyObject> =
                    msg_send![&*self.ivars().progress_bar, animator];
                let _: () = msg_send![&*animator,setDoubleValue:pct];
            }
            let txt = format!(
                "{} {} / {} ({:.0}%)",
                text("已下载", "Downloaded"),
                (config().format_size)(received as i64),
                (config().format_size)(total as i64),
                pct
            );
            self.ivars()
                .detail_label
                .setStringValue(&NSString::from_str(&txt));
        }
    }

    fn set_stage(&self, heading: &str, detail: &str) {
        self.ivars().action_button.setEnabled(false);
        self.ivars()
            .title_label
            .setStringValue(&NSString::from_str(heading));
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(detail));
        self.ivars().progress_bar.setIndeterminate(true);
        unsafe {
            self.ivars().progress_bar.startAnimation(None);
        }
    }

    fn bring_to_front(&self) {
        self.ivars().window.makeKeyAndOrderFront(None);
    }

    fn close(&self) {
        self.ivars().window.orderOut(None);
    }
}

fn close_progress_window() {
    ACTIVE_PROGRESS.with(|cell| {
        if let Some(ctrl) = cell.borrow_mut().take() {
            ctrl.close();
        }
    });
}

fn download_and_apply_update(
    manifest: UpdateManifest,
    bundle_path: PathBuf,
    mtm: MainThreadMarker,
) {
    let ctrl = MistUpdateProgressController::new(
        text("正在更新", "Updating"),
        &format!(
            "{} {} v{}…",
            text("正在下载", "Downloading"),
            config().name,
            manifest.version
        ),
        &format!(
            "{} {}",
            text("总计", "Total"),
            (config().format_size)(manifest.size as i64)
        ),
        mtm,
    );
    let cancelled = ctrl.cancelled_flag();
    ACTIVE_PROGRESS.with(|cell| {
        if let Some(old) = cell.borrow_mut().replace(ctrl) {
            old.close();
        }
    });

    use crate::updater::install::{Install, Phase};
    let install = Install {
        manifest,
        target: bundle_path,
        relaunch: vec![],
        english: english(),
        cancelled: cancelled.clone(),
    };
    let task = install.start(
        |phase| {
            ACTIVE_PROGRESS.with_borrow(|slot| {
                if let Some(ctrl) = slot {
                    match phase {
                        Phase::Download {
                            received, total, ..
                        } => ctrl.update_download_progress(received, total),
                        Phase::Verifying => ctrl.set_stage(
                            text("正在校验签名…", "Verifying the update…"),
                            text(
                                "正在验证 SHA-256 与应用签名",
                                "Checking SHA-256 and code signature",
                            ),
                        ),
                        Phase::Ready => ctrl.set_stage(
                            text("准备重新启动", "Ready to restart"),
                            text("更新已通过验证", "Update verified"),
                        ),
                    }
                }
            });
        },
        move |result, mtm| {
            close_progress_window();
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            match result {
                Ok(()) => NSApplication::sharedApplication(mtm).terminate(None),
                Err(err) => show_error_alert(text("更新失败", "Update Failed"), &err, true, mtm),
            }
        },
    );
    if let Some(task) = task {
        ACTIVE_PROGRESS.with_borrow(|slot| {
            if let Some(ctrl) = slot {
                ctrl.set_task(task);
            }
        });
    }
}

pub fn show_info_alert(title: &str, body: &str, mtm: MainThreadMarker) {
    (config().activate)(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(text("好", "OK")));
    let _ = alert.runModal();
}

fn show_error_alert(title: &str, body: &str, with_releases: bool, mtm: MainThreadMarker) {
    (config().activate)(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(text("好", "OK")));
    if with_releases {
        alert.addButtonWithTitle(&NSString::from_str(text("前往发布页", "View Releases")));
    }
    let resp = alert.runModal();
    if with_releases && resp == NSAlertSecondButtonReturn {
        (config().open)(config().releases);
    }
}
