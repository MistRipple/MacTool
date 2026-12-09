use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle,
    NSAnimatablePropertyContainer, NSAnimationContext, NSApplication, NSBackingStoreType,
    NSBezelStyle, NSButton, NSColor, NSControlSize, NSFont, NSImage, NSImageScaling,
    NSImageSymbolConfiguration, NSImageView, NSProgressIndicator, NSProgressIndicatorStyle,
    NSScreen, NSTextAlignment, NSTextField, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSBundle, NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL,
    NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask,
    NSURLSessionDelegate, NSURLSessionResponseDisposition, NSURLSessionTask,
    NSURLSessionTaskDelegate, NSUserDefaults,
};

use meno::core::format_file_size;
use meno::core::i18n::{Lang, current_lang};
use meno::core::updater::{
    EXPECTED_BUNDLE_ID, HOMEBREW_UPGRADE_CMD, InstallOrigin, LATEST_MANIFEST_URL,
    MAX_UPDATE_ARCHIVE_BYTES, RELEASES_PAGE_URL, UPDATE_PUBLIC_KEY_HEX, UpdateCheckOutcome,
    UpdateManifest, current_release_arch, detect_install_origin, evaluate_manifest_json,
    verify_archive_bytes, verify_manifest_with_pubkey,
};

use crate::ui::widgets::show_alert;
use crate::ui::{copy_text_to_pasteboard, dispatch_main_after, open_external_url};

const PREF_AUTO_CHECK_UPDATES: &str = "autoCheckUpdates";
const PREF_LAST_UPDATE_CHECK_TS: &str = "lastUpdateCheckTimestamp";
const AUTO_CHECK_INTERVAL_SECS: f64 = 24.0 * 3600.0;
const STALE_STAGE_MAX_AGE_SECS: u64 = 3600;
const NSURL_ERROR_CANCELLED: isize = -999;

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static UPDATE_DOWNLOADING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ACTIVE_PROGRESS: RefCell<Option<Retained<MenoUpdateProgressController>>> =
        const { RefCell::new(None) };
}

/// Returns `true` while an update archive is actively downloading or staging so closing
/// the settings window will not abort an in-flight user-approved update.
pub fn is_downloading_update() -> bool {
    UPDATE_DOWNLOADING.load(Ordering::SeqCst)
}

pub fn load_auto_check_pref() -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_AUTO_CHECK_UPDATES);
    if defaults.objectForKey(&key).is_none() {
        return false;
    }
    defaults.boolForKey(&key)
}

pub fn save_auto_check_pref(enabled: bool) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_AUTO_CHECK_UPDATES);
    defaults.setBool_forKey(enabled, &key);
}

fn should_run_auto_check_now() -> bool {
    if !load_auto_check_pref() {
        return false;
    }
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_LAST_UPDATE_CHECK_TS);
    let last_ts = defaults.doubleForKey(&key);
    let now = unix_now_secs();
    last_ts <= 0.0 || (now - last_ts) >= AUTO_CHECK_INTERVAL_SECS
}

fn record_check_timestamp() {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_LAST_UPDATE_CHECK_TS);
    defaults.setDouble_forKey(unix_now_secs(), &key);
}

fn unix_now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Reads the running app's `(CFBundleShortVersionString, CFBundleVersion, bundlePath)`.
pub fn current_bundle_info() -> (String, u32, PathBuf) {
    let bundle = NSBundle::mainBundle();
    let bundle_path = PathBuf::from(bundle.bundlePath().to_string());

    let short_ver = read_bundle_string(&bundle, "CFBundleShortVersionString")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let build_num = read_bundle_string(&bundle, "CFBundleVersion")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(1);

    (short_ver, build_num, bundle_path)
}

fn read_bundle_string(bundle: &NSBundle, key: &str) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let val = bundle.objectForInfoDictionaryKey(&ns_key)?;
    val.downcast::<NSString>().ok().map(|s| s.to_string())
}

pub fn maybe_schedule_daily_auto_check() {
    if !should_run_auto_check_now() {
        return;
    }
    dispatch_main_after(3000, || {
        start_update_check(false);
    });
}

pub fn start_update_check(interactive: bool) {
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        if interactive && let Some(mtm) = MainThreadMarker::new() {
            let brought_progress = ACTIVE_PROGRESS.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    ctrl.bring_to_front();
                    true
                } else {
                    false
                }
            });
            if !brought_progress {
                let lang = current_lang();
                show_alert(
                    lang.pick("正在检查或下载更新", "Update Already in Progress"),
                    lang.pick(
                        "已有更新任务正在进行中，请稍候片刻。",
                        "An update check or download is already running. Please wait a moment.",
                    ),
                    NSAlertStyle::Informational,
                    mtm,
                );
            }
        }
        return;
    }

    let (current_version, current_build, bundle_path) = current_bundle_info();
    let cleanup_target = bundle_path.clone();
    std::thread::spawn(move || cleanup_stale_staged_updates(&cleanup_target));

    let check_cancelled = if interactive && let Some(mtm) = MainThreadMarker::new() {
        let ctrl = MenoUpdateProgressController::new_checking(&current_version, mtm);
        let flag = ctrl.cancelled_flag();
        ACTIVE_PROGRESS.with(|cell| {
            if let Some(old) = cell.borrow_mut().replace(ctrl) {
                old.close_immediate();
            }
        });
        flag
    } else {
        Arc::new(AtomicBool::new(false))
    };

    let cancel_for_cb = Arc::clone(&check_cancelled);
    let task_opt = fetch_manifest_bytes(LATEST_MANIFEST_URL, 12.0, move |result| {
        DispatchQueue::main().exec_async(move || {
            if cancel_for_cb.load(Ordering::SeqCst) {
                close_progress_window(true);
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                return;
            }

            let Some(mtm) = MainThreadMarker::new() else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                return;
            };

            record_check_timestamp();

            match result {
                Err(err) => {
                    close_progress_window(false);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    if interactive {
                        let lang = current_lang();
                        let msg = match lang {
                            Lang::Zh => format!("无法连接 GitHub Releases 获取版本信息：{err}"),
                            Lang::En => format!("Could not reach GitHub Releases: {err}"),
                        };
                        show_error_with_releases_button(
                            lang.pick("检查更新失败", "Update Check Failed"),
                            &msg,
                            mtm,
                        );
                    }
                }
                Ok(bytes) => {
                    match evaluate_manifest_json(
                        &bytes,
                        &current_version,
                        current_build,
                        UPDATE_PUBLIC_KEY_HEX,
                        current_release_arch(),
                    ) {
                        Err(err) => {
                            close_progress_window(false);
                            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            if interactive {
                                let lang = current_lang();
                                show_error_with_releases_button(
                                    lang.pick("更新校验失败", "Update Verification Failed"),
                                    &err,
                                    mtm,
                                );
                            }
                        }
                        Ok(UpdateCheckOutcome::UpToDate { current_version }) => {
                            if interactive {
                                let morphed = ACTIVE_PROGRESS.with(|cell| {
                                    if let Some(ref ctrl) = *cell.borrow() {
                                        ctrl.show_up_to_date(&current_version, current_build);
                                        true
                                    } else {
                                        false
                                    }
                                });
                                if !morphed {
                                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                    let lang = current_lang();
                                    let body = match lang {
                                        Lang::Zh => format!("Meno v{current_version} 已经是最新版本。"),
                                        Lang::En => format!("Meno v{current_version} is already up to date."),
                                    };
                                    show_alert(
                                        lang.pick("当前已是最新版本", "You’re Up to Date"),
                                        &body,
                                        NSAlertStyle::Informational,
                                        mtm,
                                    );
                                }
                            } else {
                                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            }
                        }
                        Ok(UpdateCheckOutcome::UpdateAvailable {
                            current_version,
                            manifest,
                        }) => {
                            close_progress_window(false);
                            prompt_for_update(&current_version, manifest, bundle_path, mtm);
                        }
                    }
                }
            }
        });
    });

    if let Some(task) = task_opt {
        ACTIVE_PROGRESS.with(|cell| {
            if let Some(ref ctrl) = *cell.borrow() {
                ctrl.set_manifest_task(task);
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
    let lang = current_lang();
    let origin = detect_install_origin(&bundle_path);
    let size_mb = manifest.size as f64 / (1024.0 * 1024.0);
    let notes_section = if manifest.notes.trim().is_empty() {
        lang.pick("包含性能改进与问题修复。", "Includes performance improvements and bug fixes.")
            .to_string()
    } else {
        manifest.notes.trim().to_string()
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    let msg_title = match lang {
        Lang::Zh => format!("发现新版本 Meno v{}", manifest.version),
        Lang::En => format!("Meno v{} Available", manifest.version),
    };
    alert.setMessageText(&NSString::from_str(&msg_title));

    match origin {
        InstallOrigin::StandaloneWritable => {
            let body = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n应用内升级将自动完成 Ed25519 数字签名与 SHA-256 校验，并在替换完成后刷新访达扩展并重启 Meno。",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} (~{size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\nMeno will verify Ed25519 & SHA-256 signatures, swap the app atomically, refresh the Finder extension, and relaunch.",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&body));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("立即更新并重启", "Update & Relaunch"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("前往发布页", "Open Releases"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));

            let resp = alert.runModal();
            if resp == NSAlertFirstButtonReturn {
                download_and_apply_update(manifest, bundle_path, mtm);
            } else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                if resp == NSAlertSecondButtonReturn {
                    open_external_url(RELEASES_PAGE_URL);
                }
            }
        }
        InstallOrigin::Homebrew => {
            let body = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n检测到你通过 Homebrew 安装了 Meno。推荐使用 Homebrew 升级以保持版本记录同步；也可以直接执行应用内一键替换升级。",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} (~{size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\nMeno was installed via Homebrew. Upgrading via Homebrew keeps cask records in sync, or you can update directly in-app.",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&body));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("复制 Homebrew 升级命令", "Copy Homebrew Command"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("直接应用内更新", "Update In-App"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));

            let resp = alert.runModal();
            if resp == NSAlertFirstButtonReturn {
                let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                let copied_body = match lang {
                    Lang::Zh => format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
                    Lang::En => format!("Paste and run in Terminal:\n\n{HOMEBREW_UPGRADE_CMD}"),
                };
                show_alert(
                    lang.pick("已复制升级命令", "Upgrade Command Copied"),
                    &copied_body,
                    NSAlertStyle::Informational,
                    mtm,
                );
            } else if resp == NSAlertSecondButtonReturn {
                download_and_apply_update(manifest, bundle_path, mtm);
            } else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            }
        }
        InstallOrigin::ReadOnly | InstallOrigin::Development => {
            let reason = if origin == InstallOrigin::Development {
                lang.pick(
                    "当前处于开发运行环境，无法直接覆盖安装包。",
                    "Running from a development build; in-app replacement is disabled.",
                )
            } else {
                lang.pick(
                    "当前 Meno 位于只读目录或无写权限位置，无法直接原地替换。",
                    "Meno is in a read-only location and cannot be replaced in place.",
                )
            };
            let body = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n{reason}",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} (~{size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\n{reason}",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&body));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("前往发布页", "Open Releases"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("复制 Homebrew 升级命令", "Copy Homebrew Command"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));

            let resp = alert.runModal();
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if resp == NSAlertFirstButtonReturn {
                open_external_url(RELEASES_PAGE_URL);
            } else if resp == NSAlertSecondButtonReturn {
                let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                let copied_body = match lang {
                    Lang::Zh => format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
                    Lang::En => format!("Paste and run in Terminal:\n\n{HOMEBREW_UPGRADE_CMD}"),
                };
                show_alert(
                    lang.pick("已复制升级命令", "Upgrade Command Copied"),
                    &copied_body,
                    NSAlertStyle::Informational,
                    mtm,
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Native Frosted Animated Update Window (`MenoUpdateProgressController`)
// ---------------------------------------------------------------------------

struct ProgressControllerIvars {
    window: Retained<NSWindow>,
    status_badge: Retained<NSImageView>,
    title_label: Retained<NSTextField>,
    stage_label: Retained<NSTextField>,
    detail_label: Retained<NSTextField>,
    progress_bar: Retained<NSProgressIndicator>,
    action_button: Retained<NSButton>,
    active_session: RefCell<Option<Retained<NSURLSession>>>,
    manifest_task: RefCell<Option<Retained<NSURLSessionDataTask>>>,
    cancelled: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ProgressControllerIvars]
    struct MenoUpdateProgressController;

    unsafe impl NSObjectProtocol for MenoUpdateProgressController {}

    impl MenoUpdateProgressController {
        #[unsafe(method(menoUpdateActionButton:))]
        fn act_action_button(&self, _sender: Option<&AnyObject>) {
            self.ivars().cancelled.store(true, Ordering::SeqCst);
            if let Some(task) = self.ivars().manifest_task.borrow_mut().take() {
                task.cancel();
            }
            if let Some(session) = self.ivars().active_session.borrow_mut().take() {
                session.invalidateAndCancel();
            }
            close_progress_window(true);
            UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if let Some(mtm) = MainThreadMarker::new() {
                terminate_if_no_visible_windows(mtm);
            }
        }
    }
);

impl MenoUpdateProgressController {
    fn new_checking(current_version: &str, mtm: MainThreadMarker) -> Retained<Self> {
        let lang = current_lang();
        let detail = match lang {
            Lang::Zh => format!("当前版本 v{current_version}  ·  正在连接 GitHub Releases…"),
            Lang::En => format!("Current v{current_version}  ·  Connecting to GitHub Releases…"),
        };
        Self::build(
            lang.pick("检查更新", "Check for Updates"),
            lang.pick("正在检查更新…", "Checking for updates…"),
            "",
            &detail,
            false,
            mtm,
        )
    }

    fn new_downloading(version: &str, total_bytes: u64, mtm: MainThreadMarker) -> Retained<Self> {
        let lang = current_lang();
        let detail = if total_bytes > 0 {
            match lang {
                Lang::Zh => format!("正在连接下载服务器…（共 {}）", format_file_size(total_bytes)),
                Lang::En => format!("Connecting to server… ({})", format_file_size(total_bytes)),
            }
        } else {
            lang.pick("正在连接下载服务器…", "Connecting to download server…")
                .to_string()
        };
        let heading = match lang {
            Lang::Zh => format!("正在下载 Meno v{version}…"),
            Lang::En => format!("Downloading Meno v{version}…"),
        };
        Self::build(
            lang.pick("正在更新 Meno", "Updating Meno"),
            &heading,
            lang.pick(
                "● 下载更新   ›   校验签名   ›   重启安装",
                "● Download   ›   Verify   ›   Relaunch",
            ),
            &detail,
            true,
            mtm,
        )
    }

    fn build(
        window_title: &str,
        heading: &str,
        stage_text: &str,
        detail_text: &str,
        show_stage: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let win_w = 444.0;
        let win_h = 166.0;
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

        // Follow system Light/Dark appearance with unified transparent macOS titlebar.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str(window_title));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
        unsafe { window.setReleasedWhenClosed(false) };

        let content = window
            .contentView()
            .expect("progress window must have contentView");

        // Left Retina app icon
        if let Some(icon_img) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            let icon_view = NSImageView::imageViewWithImage(&icon_img, mtm);
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            icon_view.setFrame(CGRect::new(
                CGPoint::new(24.0, 74.0),
                CGSize::new(56.0, 56.0),
            ));
            content.addSubview(&icon_view);
        }

        // Status SF Symbol badge (shown on completion, e.g. green checkmark)
        let status_badge = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(96.0, 114.0), CGSize::new(18.0, 18.0)),
        );
        status_badge.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        status_badge.setHidden(true);
        content.addSubview(&status_badge);

        // Heading label (shifts right cleanly when status_badge becomes visible)
        let title_label = NSTextField::labelWithString(&NSString::from_str(heading), mtm);
        let title_font = NSFont::systemFontOfSize_weight(14.5, unsafe {
            objc2_app_kit::NSFontWeightSemibold
        });
        title_label.setFont(Some(&title_font));
        title_label.setTextColor(Some(&NSColor::labelColor()));
        title_label.setAlignment(NSTextAlignment::Left);
        title_label.setFrame(CGRect::new(
            CGPoint::new(96.0, 112.0),
            CGSize::new(324.0, 22.0),
        ));
        content.addSubview(&title_label);

        // 3-step stage indicator
        let stage_label = NSTextField::labelWithString(&NSString::from_str(stage_text), mtm);
        let stage_font = NSFont::systemFontOfSize_weight(11.0, unsafe {
            objc2_app_kit::NSFontWeightMedium
        });
        stage_label.setFont(Some(&stage_font));
        stage_label.setTextColor(Some(&NSColor::controlAccentColor()));
        stage_label.setAlignment(NSTextAlignment::Left);
        stage_label.setFrame(CGRect::new(
            CGPoint::new(96.0, 91.0),
            CGSize::new(324.0, 16.0),
        ));
        stage_label.setHidden(!show_stage);
        content.addSubview(&stage_label);

        // Single clean native progress bar
        let progress_bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(96.0, 68.0), CGSize::new(324.0, 16.0)),
        );
        progress_bar.setStyle(NSProgressIndicatorStyle::Bar);
        progress_bar.setMinValue(0.0);
        progress_bar.setMaxValue(100.0);
        progress_bar.setIndeterminate(true);
        unsafe {
            progress_bar.setUsesThreadedAnimation(true);
            progress_bar.startAnimation(None);
        }
        content.addSubview(&progress_bar);

        // Live monospaced detail line
        let detail_label = NSTextField::labelWithString(&NSString::from_str(detail_text), mtm);
        let detail_font = NSFont::monospacedDigitSystemFontOfSize_weight(11.5, unsafe {
            objc2_app_kit::NSFontWeightRegular
        });
        detail_label.setFont(Some(&detail_font));
        detail_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        detail_label.setAlignment(NSTextAlignment::Left);
        detail_label.setFrame(CGRect::new(
            CGPoint::new(96.0, 46.0),
            CGSize::new(324.0, 16.0),
        ));
        content.addSubview(&detail_label);

        // Native right-aligned Cancel / OK action button (`Esc` cancels during check/download)
        let action_button = unsafe {
            let title = NSString::from_str(current_lang().pick("取消", "Cancel"));
            let btn = NSButton::buttonWithTitle_target_action(&title, None, None, mtm);
            btn.setBezelStyle(NSBezelStyle::Push);
            btn.setControlSize(NSControlSize::Regular);
            btn.setKeyEquivalent(&NSString::from_str("\x1b"));
            btn.setFrame(CGRect::new(
                CGPoint::new(340.0, 14.0),
                CGSize::new(82.0, 28.0),
            ));
            btn
        };
        content.addSubview(&action_button);

        window.setAlphaValue(0.0);

        let this = mtm.alloc::<Self>().set_ivars(ProgressControllerIvars {
            window,
            status_badge,
            title_label,
            stage_label,
            detail_label,
            progress_bar,
            action_button,
            active_session: RefCell::new(None),
            manifest_task: RefCell::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };

        let target: &AnyObject = &ctrl;
        unsafe {
            ctrl.ivars().action_button.setTarget(Some(target));
            ctrl.ivars()
                .action_button
                .setAction(Some(objc2::sel!(menoUpdateActionButton:)));
        }

        ctrl.ivars().window.makeKeyAndOrderFront(None);
        animate_window_alpha(&ctrl.ivars().window, 1.0, 0.16, None);
        ctrl
    }

    fn set_session(&self, session: Retained<NSURLSession>) {
        *self.ivars().active_session.borrow_mut() = Some(session);
    }

    fn clear_session(&self) {
        let _ = self.ivars().active_session.borrow_mut().take();
    }

    fn set_manifest_task(&self, task: Retained<NSURLSessionDataTask>) {
        *self.ivars().manifest_task.borrow_mut() = Some(task);
    }

    fn cancelled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ivars().cancelled)
    }

    fn bring_to_front(&self) {
        self.ivars().window.makeKeyAndOrderFront(None);
    }

    fn update_download_progress(&self, received: u64, total: u64, bytes_per_sec: f64) {
        let bar = &self.ivars().progress_bar;
        if total > 0 {
            if bar.isIndeterminate() {
                unsafe { bar.stopAnimation(None) };
                bar.setIndeterminate(false);
            }
            let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
            let bar_ref = bar.retain();
            let anim = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
                unsafe { ctx.as_ref() }.setDuration(0.14);
                bar_ref.animator().setDoubleValue(pct);
            });
            NSAnimationContext::runAnimationGroup(&anim);

            let speed_str = if bytes_per_sec >= 1024.0 {
                format!("  ·  {}/s", format_file_size(bytes_per_sec.round() as u64))
            } else {
                String::new()
            };
            let detail = format!(
                "{} / {}  ·  {:.0}%{speed_str}",
                format_file_size(received),
                format_file_size(total),
                pct
            );
            self.ivars()
                .detail_label
                .setStringValue(&NSString::from_str(&detail));
        } else {
            let detail = match current_lang() {
                Lang::Zh => format!("已下载 {}…", format_file_size(received)),
                Lang::En => format!("Downloaded {}…", format_file_size(received)),
            };
            self.ivars()
                .detail_label
                .setStringValue(&NSString::from_str(&detail));
        }
    }

    fn set_phase_verifying(&self) {
        let lang = current_lang();
        self.clear_session();
        self.ivars()
            .title_label
            .setStringValue(&NSString::from_str(
                lang.pick("正在校验签名并准备安装…", "Verifying signature & staging…"),
            ));
        self.ivars().stage_label.setHidden(false);
        self.ivars()
            .stage_label
            .setStringValue(&NSString::from_str(lang.pick(
                "✓ 下载更新   ›   ● 校验签名   ›   重启安装",
                "✓ Download   ›   ● Verify   ›   Relaunch",
            )));
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(lang.pick(
                "正在校验 Ed25519 数字签名、SHA-256 与应用完整性…",
                "Verifying Ed25519 signature, SHA-256 checksum & bundle integrity…",
            )));
        let bar = &self.ivars().progress_bar;
        bar.setIndeterminate(true);
        unsafe { bar.startAnimation(None) };
        self.ivars().action_button.setEnabled(false);
    }

    fn set_phase_ready_to_restart(&self) {
        let lang = current_lang();
        self.show_green_checkmark();
        self.ivars()
            .title_label
            .setStringValue(&NSString::from_str(lang.pick(
                "更新准备就绪，即将重启 Meno…",
                "Update ready — relaunching Meno…",
            )));
        self.ivars().stage_label.setHidden(false);
        self.ivars()
            .stage_label
            .setTextColor(Some(&NSColor::systemGreenColor()));
        self.ivars()
            .stage_label
            .setStringValue(&NSString::from_str(lang.pick(
                "✓ 下载更新   ›   ✓ 校验签名   ›   ● 重启安装",
                "✓ Download   ›   ✓ Verify   ›   ● Relaunch",
            )));
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(lang.pick(
                "正在原子替换应用并刷新访达扩展…",
                "Swapping app atomically and refreshing Finder extension…",
            )));
        let bar = &self.ivars().progress_bar;
        unsafe { bar.stopAnimation(None) };
        bar.setIndeterminate(false);
        bar.setDoubleValue(100.0);
        self.ivars().action_button.setEnabled(false);
    }

    fn show_up_to_date(&self, version: &str, build: u32) {
        let lang = current_lang();
        let _ = self.ivars().manifest_task.borrow_mut().take();
        unsafe {
            self.ivars().progress_bar.stopAnimation(None);
        }
        self.show_green_checkmark();
        self.ivars().progress_bar.setIndeterminate(false);
        self.ivars().progress_bar.setDoubleValue(100.0);
        self.ivars()
            .title_label
            .setStringValue(&NSString::from_str(
                lang.pick("当前已是最新版本", "You’re Up to Date"),
            ));
        self.ivars().stage_label.setHidden(false);
        self.ivars()
            .stage_label
            .setTextColor(Some(&NSColor::systemGreenColor()));
        self.ivars()
            .stage_label
            .setStringValue(&NSString::from_str(lang.pick(
                "✓ 已完成 Ed25519 签名清单校验",
                "✓ Verified signed Ed25519 manifest",
            )));
        let detail = match lang {
            Lang::Zh => format!("Meno v{version} (Build {build}) 已经是最新版本。"),
            Lang::En => format!("Meno v{version} (Build {build}) is the latest version."),
        };
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(&detail));
        self.ivars()
            .action_button
            .setTitle(&NSString::from_str(lang.pick("好", "OK")));
        self.ivars().action_button.setEnabled(true);
        self.ivars()
            .action_button
            .setKeyEquivalent(&NSString::from_str("\r"));
    }

    fn show_green_checkmark(&self) {
        self.ivars().title_label.setFrame(CGRect::new(
            CGPoint::new(119.0, 112.0),
            CGSize::new(301.0, 22.0),
        ));
        let sym = NSString::from_str("checkmark.circle.fill");
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&sym, None)
            .and_then(|img| {
                let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                    16.0,
                    unsafe { objc2_app_kit::NSFontWeightSemibold },
                );
                img.imageWithSymbolConfiguration(&cfg)
            })
        {
            self.ivars().status_badge.setImage(Some(&img));
            self.ivars()
                .status_badge
                .setContentTintColor(Some(&NSColor::systemGreenColor()));
            self.ivars().status_badge.setAlphaValue(0.0);
            self.ivars().status_badge.setHidden(false);
            let badge_ref = self.ivars().status_badge.retain();
            let anim = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
                unsafe { ctx.as_ref() }.setDuration(0.22);
                badge_ref.animator().setAlphaValue(1.0);
            });
            NSAnimationContext::runAnimationGroup(&anim);
        }
    }

    fn close_immediate(&self) {
        self.clear_session();
        let _ = self.ivars().manifest_task.borrow_mut().take();
        unsafe {
            self.ivars().progress_bar.stopAnimation(None);
        }
        self.ivars().window.orderOut(None);
    }

    fn close_animated(&self) {
        self.clear_session();
        let _ = self.ivars().manifest_task.borrow_mut().take();
        unsafe {
            self.ivars().progress_bar.stopAnimation(None);
        }
        let win = self.ivars().window.retain();
        let on_done = RcBlock::new(move || {
            win.orderOut(None);
        });
        animate_window_alpha(&self.ivars().window, 0.0, 0.16, Some(on_done));
    }
}

fn animate_window_alpha(
    window: &NSWindow,
    target_alpha: f64,
    duration: f64,
    completion: Option<RcBlock<dyn Fn()>>,
) {
    let win_ref = window.retain();
    let changes = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
        unsafe { ctx.as_ref() }.setDuration(duration);
        win_ref.animator().setAlphaValue(target_alpha);
    });
    if let Some(done) = completion {
        NSAnimationContext::runAnimationGroup_completionHandler(&changes, Some(&done));
    } else {
        NSAnimationContext::runAnimationGroup(&changes);
    }
}

fn close_progress_window(animated: bool) {
    ACTIVE_PROGRESS.with(|cell| {
        if let Some(ctrl) = cell.borrow_mut().take() {
            if animated {
                ctrl.close_animated();
            } else {
                ctrl.close_immediate();
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Streaming Download Delegate (`NSURLSessionDataDelegate`)
// ---------------------------------------------------------------------------

struct DownloadSharedState {
    expected_total: u64,
    buffer: Vec<u8>,
    http_error: Option<String>,
    started_at: Instant,
    last_ui_update: Instant,
    cancelled: Arc<AtomicBool>,
    manifest: Option<UpdateManifest>,
    target_app: PathBuf,
}

struct DownloadDelegateIvars {
    state: Arc<Mutex<DownloadSharedState>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = DownloadDelegateIvars]
    struct MenoDownloadDelegate;

    unsafe impl NSObjectProtocol for MenoDownloadDelegate {}
    unsafe impl NSURLSessionDelegate for MenoDownloadDelegate {}

    unsafe impl NSURLSessionTaskDelegate for MenoDownloadDelegate {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn session_task_did_complete(
            &self,
            session: &NSURLSession,
            _task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            session.finishTasksAndInvalidate();

            let (cancelled, http_err, bytes, manifest_opt, target_app) = {
                let mut st = self.ivars().state.lock().unwrap();
                let cancelled = st.cancelled.load(Ordering::SeqCst);
                let http_err = st.http_error.take();
                let bytes = std::mem::take(&mut st.buffer);
                let manifest = st.manifest.take();
                (cancelled, http_err, bytes, manifest, st.target_app.clone())
            };

            if cancelled || error.is_some_and(|e| e.code() == NSURL_ERROR_CANCELLED) {
                DispatchQueue::main().exec_async(|| {
                    close_progress_window(true);
                    UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    if let Some(mtm) = MainThreadMarker::new() {
                        terminate_if_no_visible_windows(mtm);
                    }
                });
                return;
            }

            if let Some(err_msg) = http_err {
                finish_download_with_error(format!("下载更新包失败：{err_msg}"));
                return;
            }
            if let Some(err) = error {
                finish_download_with_error(format!(
                    "下载更新包失败：{}",
                    err.localizedDescription()
                ));
                return;
            }

            let Some(manifest) = manifest_opt else {
                finish_download_with_error("内部状态异常：缺少更新清单".to_string());
                return;
            };

            DispatchQueue::main().exec_async(|| {
                ACTIVE_PROGRESS.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.set_phase_verifying();
                    }
                });
            });

            std::thread::spawn(move || {
                let staged = stage_verified_update(&bytes, &manifest, &target_app);
                DispatchQueue::main().exec_async(move || {
                    let Some(mtm) = MainThreadMarker::new() else {
                        UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                        return;
                    };

                    match staged {
                        Err(err) => {
                            close_progress_window(false);
                            UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            show_error_with_releases_button(
                                current_lang().pick("自动更新失败", "Update Failed"),
                                &err,
                                mtm,
                            );
                            terminate_if_no_visible_windows(mtm);
                        }
                        Ok(plan) => {
                            ACTIVE_PROGRESS.with(|cell| {
                                if let Some(ref ctrl) = *cell.borrow() {
                                    ctrl.set_phase_ready_to_restart();
                                }
                            });
                            dispatch_main_after(350, move || {
                                let Some(mtm) = MainThreadMarker::new() else {
                                    cleanup_staged_plan(&plan);
                                    UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                    return;
                                };
                                match spawn_atomic_swap_helper(&plan) {
                                    Ok(()) => {
                                        close_progress_window(false);
                                        UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                                        NSApplication::sharedApplication(mtm).terminate(None);
                                    }
                                    Err(err) => {
                                        cleanup_staged_plan(&plan);
                                        close_progress_window(false);
                                        UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                                        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                        show_error_with_releases_button(
                                            current_lang().pick(
                                                "启动更新器失败",
                                                "Failed to Launch Updater",
                                            ),
                                            &err,
                                            mtm,
                                        );
                                        terminate_if_no_visible_windows(mtm);
                                    }
                                }
                            });
                        }
                    }
                });
            });
        }
    }

    unsafe impl NSURLSessionDataDelegate for MenoDownloadDelegate {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn session_data_task_did_receive_response(
            &self,
            _session: &NSURLSession,
            _data_task: &NSURLSessionDataTask,
            response: &NSURLResponse,
            completion_handler: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            let mut allow = true;
            {
                let mut st = self.ivars().state.lock().unwrap();
                if let Some(http) = response.downcast_ref::<NSHTTPURLResponse>() {
                    let status = http.statusCode();
                    if status != 200 {
                        st.http_error = Some(format!("HTTP 状态码 {status}"));
                        allow = false;
                    } else {
                        let expected = response.expectedContentLength();
                        if expected > MAX_UPDATE_ARCHIVE_BYTES as i64 {
                            st.http_error = Some("更新包响应体积超过安全上限".to_string());
                            allow = false;
                        } else if expected > 0 && st.expected_total == 0 {
                            st.expected_total = expected as u64;
                        }
                    }
                } else {
                    st.http_error = Some("未收到有效的 HTTP 响应".to_string());
                    allow = false;
                }
            }

            let disposition = if allow {
                NSURLSessionResponseDisposition::Allow
            } else {
                NSURLSessionResponseDisposition::Cancel
            };
            completion_handler.call((disposition,));
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn session_data_task_did_receive_data(
            &self,
            _session: &NSURLSession,
            data_task: &NSURLSessionDataTask,
            data: &NSData,
        ) {
            let progress_update = {
                let mut st = self.ivars().state.lock().unwrap();
                if st.cancelled.load(Ordering::SeqCst) {
                    return;
                }
                let incoming = data.len();
                if st.buffer.len().saturating_add(incoming) > MAX_UPDATE_ARCHIVE_BYTES {
                    st.http_error = Some("下载体积超过安全上限".to_string());
                    data_task.cancel();
                    return;
                }
                st.buffer.extend_from_slice(&data.to_vec());

                let received = st.buffer.len() as u64;
                let total = st.expected_total;
                let now = Instant::now();
                let elapsed = now.duration_since(st.started_at).as_secs_f64().max(0.05);
                let speed = received as f64 / elapsed;
                if received >= total || now.duration_since(st.last_ui_update).as_millis() >= 50 {
                    st.last_ui_update = now;
                    Some((received, total, speed))
                } else {
                    None
                }
            };

            if let Some((received, total, speed)) = progress_update {
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_PROGRESS.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow() {
                            ctrl.update_download_progress(received, total, speed);
                        }
                    });
                });
            }
        }
    }
);

impl MenoDownloadDelegate {
    fn new(state: Arc<Mutex<DownloadSharedState>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DownloadDelegateIvars { state });
        unsafe { msg_send![super(this), init] }
    }
}

fn finish_download_with_error(err: String) {
    DispatchQueue::main().exec_async(move || {
        close_progress_window(false);
        UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        if let Some(mtm) = MainThreadMarker::new() {
            show_error_with_releases_button(
                current_lang().pick("自动更新失败", "Update Failed"),
                &err,
                mtm,
            );
            terminate_if_no_visible_windows(mtm);
        }
    });
}

fn download_and_apply_update(
    manifest: UpdateManifest,
    target_app: PathBuf,
    mtm: MainThreadMarker,
) {
    let ns_url_str = NSString::from_str(&manifest.url);
    let Some(url) = NSURL::URLWithString(&ns_url_str) else {
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        let lang = current_lang();
        show_error_with_releases_button(
            lang.pick("自动更新失败", "Update Failed"),
            lang.pick("无效的更新包下载地址。", "Invalid update package download URL."),
            mtm,
        );
        return;
    };

    UPDATE_DOWNLOADING.store(true, Ordering::SeqCst);
    let ctrl = MenoUpdateProgressController::new_downloading(&manifest.version, manifest.size, mtm);
    let cancelled = ctrl.cancelled_flag();

    let expected_total = manifest.size;
    let initial_cap = (expected_total as usize).min(MAX_UPDATE_ARCHIVE_BYTES);
    let now = Instant::now();
    let shared = Arc::new(Mutex::new(DownloadSharedState {
        expected_total,
        buffer: Vec::with_capacity(initial_cap),
        http_error: None,
        started_at: now,
        last_ui_update: now - std::time::Duration::from_secs(1),
        cancelled,
        manifest: Some(manifest),
        target_app,
    }));

    let delegate = MenoDownloadDelegate::new(shared);
    let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let delegate_proto: &ProtocolObject<dyn NSURLSessionDelegate> =
        ProtocolObject::from_ref(&*delegate);
    let session = unsafe {
        NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
            &cfg,
            Some(delegate_proto),
            None,
        )
    };

    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        60.0,
    );
    let task = session.dataTaskWithRequest(&request);
    ctrl.set_session(session);

    ACTIVE_PROGRESS.with(|cell| {
        if let Some(old) = cell.borrow_mut().replace(ctrl) {
            old.close_immediate();
        }
    });

    task.resume();
}

fn terminate_if_no_visible_windows(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let has_visible = app.windows().iter().any(|w| w.isVisible());
    if !has_visible {
        app.terminate(None);
    }
}

fn cleanup_stale_staged_updates(target_app: &Path) {
    let Some(parent_dir) = target_app.parent() else {
        return;
    };
    let Ok(entries) = fs::read_dir(parent_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with(".Meno.app.update-") {
            continue;
        }
        let is_stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mtime| now.duration_since(mtime).ok())
            .is_some_and(|age| age.as_secs() >= STALE_STAGE_MAX_AGE_SECS);
        if is_stale {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

struct StagedUpdatePlan {
    target_app: PathBuf,
    staged_sibling_app: PathBuf,
    temp_dir: PathBuf,
}

fn cleanup_staged_plan(plan: &StagedUpdatePlan) {
    let _ = fs::remove_dir_all(&plan.staged_sibling_app);
    let _ = fs::remove_dir_all(&plan.temp_dir);
}

fn stage_verified_update(
    zip_bytes: &[u8],
    manifest: &UpdateManifest,
    target_app: &Path,
) -> Result<StagedUpdatePlan, String> {
    verify_manifest_with_pubkey(manifest, UPDATE_PUBLIC_KEY_HEX, current_release_arch())?;
    verify_archive_bytes(zip_bytes, manifest)?;

    let parent_dir = target_app
        .parent()
        .ok_or_else(|| "无法确定 Meno.app 所在目录".to_string())?;
    let pid = std::process::id();
    let ts = unix_now_secs() as u64;
    let temp_dir = std::env::temp_dir().join(format!("meno-update-{pid}-{ts}"));
    let unpack_dir = temp_dir.join("unpacked");
    fs::create_dir_all(&unpack_dir).map_err(|e| format!("创建临时更新目录失败：{e}"))?;

    let zip_path = temp_dir.join("update.zip");
    if let Err(e) = fs::write(&zip_path, zip_bytes) {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(format!("写入临时更新包失败：{e}"));
    }

    let ditto_out = Command::new("/usr/bin/ditto")
        .arg("-x")
        .arg("-k")
        .arg(&zip_path)
        .arg(&unpack_dir)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&temp_dir);
            format!("调用 ditto 解压失败：{e}")
        })?;
    if !ditto_out.status.success() {
        let _ = fs::remove_dir_all(&temp_dir);
        let stderr = String::from_utf8_lossy(&ditto_out.stderr);
        return Err(format!("解压更新包失败：{}", stderr.trim()));
    }

    let unpacked_app = unpack_dir.join("Meno.app");
    if !unpacked_app.join("Contents/MacOS/meno").is_file() {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err("更新包内未找到有效的 Meno.app 可执行文件".to_string());
    }

    let ns_path = NSString::from_str(&unpacked_app.to_string_lossy());
    let Some(new_bundle) = NSBundle::bundleWithPath(&ns_path) else {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err("无法读取新版 Meno.app 的 Bundle 元数据".to_string());
    };
    let bundle_id = new_bundle
        .bundleIdentifier()
        .map(|s| s.to_string())
        .unwrap_or_default();
    if bundle_id != EXPECTED_BUNDLE_ID {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(format!("新版 Bundle ID 不匹配：{bundle_id}"));
    }
    let unpacked_ver =
        read_bundle_string(&new_bundle, "CFBundleShortVersionString").unwrap_or_default();
    if unpacked_ver.trim() != manifest.version.trim() {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(format!(
            "新版版本号与清单不一致（包内 {unpacked_ver}，清单 {}）",
            manifest.version
        ));
    }

    let cs_out = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&unpacked_app)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&temp_dir);
            format!("调用 codesign 校验失败：{e}")
        })?;
    if !cs_out.status.success() {
        let _ = fs::remove_dir_all(&temp_dir);
        let stderr = String::from_utf8_lossy(&cs_out.stderr);
        return Err(format!("新版应用签名完整性校验失败：{}", stderr.trim()));
    }

    let staged_sibling_app = parent_dir.join(format!(".Meno.app.update-{pid}-{ts}"));
    let _ = fs::remove_dir_all(&staged_sibling_app);
    let stage_out = Command::new("/usr/bin/ditto")
        .arg(&unpacked_app)
        .arg(&staged_sibling_app)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&temp_dir);
            format!("准备更新目标目录失败：{e}")
        })?;
    if !stage_out.status.success() {
        let _ = fs::remove_dir_all(&staged_sibling_app);
        let _ = fs::remove_dir_all(&temp_dir);
        let stderr = String::from_utf8_lossy(&stage_out.stderr);
        return Err(format!(
            "无法写入应用目录（可能缺少权限或空间不足）：{}",
            stderr.trim()
        ));
    }

    Ok(StagedUpdatePlan {
        target_app: target_app.to_path_buf(),
        staged_sibling_app,
        temp_dir,
    })
}

fn spawn_atomic_swap_helper(plan: &StagedUpdatePlan) -> Result<(), String> {
    let script = r#"
pid="$1"
target_app="$2"
staged_app="$3"
temp_dir="$4"

i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do
    sleep 0.1
    i=$((i + 1))
done

backup="${target_app}.meno-backup.$$"
rm -rf "$backup"

# Detach Finder's active XPC session cleanly before swapping the bundle so macOS
# never leaves two live MenoFinderSync processes serving duplicate menus.
/usr/bin/pluginkit -e ignore -i dev.meno.app.finder-sync 2>/dev/null || true
/usr/bin/pkill -x MenoFinderSync 2>/dev/null || true
sleep 0.25

if mv "$target_app" "$backup"; then
    if mv "$staged_app" "$target_app"; then
        rm -rf "$backup" "$temp_dir"
        if [ -d "$target_app/Contents/PlugIns/MenoFinderSync.appex" ]; then
            /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$target_app" 2>/dev/null || true
            sleep 0.3
            /usr/bin/pluginkit -r "$target_app/Contents/PlugIns/MenoFinderSync.appex" 2>/dev/null || true
            /usr/bin/pluginkit -a "$target_app/Contents/PlugIns/MenoFinderSync.appex" 2>/dev/null || true
            /usr/bin/pkill -x MenoFinderSync 2>/dev/null || true
            sleep 0.25
            /usr/bin/pluginkit -e use -i dev.meno.app.finder-sync 2>/dev/null || true
        fi
        /usr/bin/open -n "$target_app"
    else
        mv "$backup" "$target_app" 2>/dev/null || true
        rm -rf "$staged_app" "$temp_dir"
        /usr/bin/pluginkit -e use -i dev.meno.app.finder-sync 2>/dev/null || true
    fi
else
    rm -rf "$staged_app" "$temp_dir"
    /usr/bin/pluginkit -e use -i dev.meno.app.finder-sync 2>/dev/null || true
fi
"#;

    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(script)
        .arg("meno-updater")
        .arg(std::process::id().to_string())
        .arg(&plan.target_app)
        .arg(&plan.staged_sibling_app)
        .arg(&plan.temp_dir);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("无法拉起原子替换进程：{e}"))
}

fn fetch_manifest_bytes(
    url_str: &str,
    timeout_secs: f64,
    on_complete: impl FnOnce(Result<Vec<u8>, String>) + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    let ns_url_str = NSString::from_str(url_str);
    let Some(url) = NSURL::URLWithString(&ns_url_str) else {
        on_complete(Err("无效的更新地址".to_string()));
        return None;
    };

    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        timeout_secs,
    );

    let callback_cell = RefCell::new(Some(on_complete));
    let block = RcBlock::new(
        move |data_ptr: *mut NSData, resp_ptr: *mut NSURLResponse, err_ptr: *mut NSError| {
            let outcome = unsafe {
                if let Some(err) = err_ptr.as_ref() {
                    Err(err.localizedDescription().to_string())
                } else if let Some(resp) = resp_ptr.as_ref() {
                    if let Some(http) = resp.downcast_ref::<NSHTTPURLResponse>() {
                        let status = http.statusCode();
                        if status != 200 {
                            Err(format!("HTTP 状态码 {status}"))
                        } else if let Some(data) = data_ptr.as_ref() {
                            if data.len() > MAX_UPDATE_ARCHIVE_BYTES {
                                Err("响应体积超过安全上限".to_string())
                            } else {
                                Ok(data.to_vec())
                            }
                        } else {
                            Err("服务端返回了空数据".to_string())
                        }
                    } else {
                        Err("未收到有效的 HTTP 响应".to_string())
                    }
                } else {
                    Err("未收到服务器响应".to_string())
                }
            };

            if let Some(cb) = callback_cell.borrow_mut().take() {
                cb(outcome);
            }
        },
    );

    let session = NSURLSession::sharedSession();
    let task = unsafe { session.dataTaskWithRequest_completionHandler(&request, &block) };
    task.resume();
    Some(task)
}

fn show_error_with_releases_button(title: &str, body: &str, mtm: MainThreadMarker) {
    let lang = current_lang();
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(
        lang.pick("前往发布页", "Open Releases"),
    ));
    alert.addButtonWithTitle(&NSString::from_str(lang.pick("关闭", "Close")));
    if alert.runModal() == NSAlertFirstButtonReturn {
        open_external_url(RELEASES_PAGE_URL);
    }
}
