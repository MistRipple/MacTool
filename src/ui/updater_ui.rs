use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle,
    NSAlertThirdButtonReturn, NSAppearance,
    NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType,
    NSBezelStyle, NSButton, NSColor, NSControlSize, NSFont, NSImageScaling, NSImageView,
    NSProgressIndicator, NSProgressIndicatorStyle, NSScreen, NSTextAlignment, NSTextField,
    NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSBundle, NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL,
    NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask,
    NSURLSessionDelegate, NSURLSessionResponseDisposition, NSURLSessionTask,
    NSURLSessionTaskDelegate, NSUserDefaults,
};

use crate::core::formats::format_file_size;
use crate::core::updater::{
    EXPECTED_BUNDLE_ID, HOMEBREW_UPGRADE_CMD, ISSUES_PAGE_URL, InstallOrigin, LATEST_MANIFEST_URL,
    MAX_UPDATE_ARCHIVE_BYTES, RELEASES_PAGE_URL, UPDATE_PUBLIC_KEY_HEX, UpdateCheckOutcome,
    UpdateManifest, current_release_arch, detect_install_origin, evaluate_manifest_json,
    verify_archive_bytes, verify_manifest_with_pubkey,
};
use crate::ui::{copy_text_to_pasteboard, open_external_url};

const PREF_AUTO_CHECK_UPDATES: &str = "autoCheckUpdates";
const PREF_LAST_UPDATE_CHECK_TS: &str = "lastUpdateCheckTimestamp";
const AUTO_CHECK_INTERVAL_SECS: f64 = 24.0 * 3600.0;
const STALE_STAGE_MAX_AGE_SECS: u64 = 3600;
const NSURL_ERROR_CANCELLED: isize = -999;

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static UPDATE_DOWNLOADING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ACTIVE_PROGRESS: RefCell<Option<Retained<VeloUpdateProgressController>>> =
        const { RefCell::new(None) };
}

/// Returns `true` while an update archive is actively downloading or staging so closing
/// the last viewer window will not abort an in-flight user-approved update.
pub fn is_downloading_update() -> bool {
    UPDATE_DOWNLOADING.load(Ordering::SeqCst)
}

pub fn load_auto_check_pref() -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_AUTO_CHECK_UPDATES);
    if defaults.objectForKey(&key).is_none() {
        // Strictly opt-in by default to preserve zero background network calls.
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

/// Shows a clean native About Velo dialog with one-click version copy and issue reporting.
pub fn show_about_dialog(mtm: MainThreadMarker) {
    let (ver, build, bundle_path) = current_bundle_info();
    let arch = current_release_arch();
    let origin_label = match detect_install_origin(&bundle_path) {
        InstallOrigin::Homebrew => "Homebrew Cask",
        InstallOrigin::StandaloneWritable => "独立安装包",
        InstallOrigin::ReadOnly => "只读目录",
        InstallOrigin::Development => "开发构建",
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(&format!("Velo v{ver}")));
    alert.setInformativeText(&NSString::from_str(&format!(
        "版本：v{ver} (Build {build})\n架构：{arch}  ·  安装来源：{origin_label}\n\n纯 Rust 编写的 macOS 原生照片与常规视频查看器。"
    )));
    alert.addButtonWithTitle(&NSString::from_str("好"));
    alert.addButtonWithTitle(&NSString::from_str("复制版本信息"));
    alert.addButtonWithTitle(&NSString::from_str("反馈问题…"));

    let resp = alert.runModal();
    if resp == NSAlertSecondButtonReturn {
        let summary = format!("Velo v{ver} (Build {build}, {arch}, {origin_label})");
        let _ = copy_text_to_pasteboard(&summary);
    } else if resp == NSAlertThirdButtonReturn {
        open_external_url(ISSUES_PAGE_URL);
    }
}

fn read_bundle_string(bundle: &NSBundle, key: &str) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let val = bundle.objectForInfoDictionaryKey(&ns_key)?;
    val.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// Schedules a silent daily background update check after launch if the user opted in.
pub fn maybe_schedule_daily_auto_check(get_open_files: impl Fn() -> Vec<PathBuf> + Send + 'static) {
    if !should_run_auto_check_now() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        DispatchQueue::main().exec_async(move || {
            let files = get_open_files();
            start_update_check(false, files);
        });
    });
}

/// Starts an asynchronous update check via native `NSURLSession`.
/// When `interactive` is `true` (manual menu action), shows up-to-date and error dialogs.
/// When `interactive` is `false` (opt-in daily auto-check), only prompts when a verified update exists.
pub fn start_update_check(interactive: bool, open_files: Vec<PathBuf>) {
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        if interactive && let Some(mtm) = MainThreadMarker::new() {
            // If a download progress window is already visible, bring it to front cleanly.
            let brought_progress = ACTIVE_PROGRESS.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    ctrl.bring_to_front();
                    true
                } else {
                    false
                }
            });
            if !brought_progress {
                show_info_alert(
                    "正在检查或下载更新",
                    "已有更新任务正在进行中，请稍候片刻。",
                    mtm,
                );
            }
        }
        return;
    }

    let (current_version, current_build, bundle_path) = current_bundle_info();
    let cleanup_target = bundle_path.clone();
    std::thread::spawn(move || cleanup_stale_staged_updates(&cleanup_target));

    fetch_manifest_bytes(LATEST_MANIFEST_URL, 12.0, move |result| {
        DispatchQueue::main().exec_async(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                return;
            };

            record_check_timestamp();

            match result {
                Err(err) => {
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    if interactive {
                        show_error_with_releases_button(
                            "检查更新失败",
                            &format!("无法连接 GitHub Releases 获取版本信息：{err}"),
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
                            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            if interactive {
                                show_error_with_releases_button("更新校验失败", &err, mtm);
                            }
                        }
                        Ok(UpdateCheckOutcome::UpToDate { current_version }) => {
                            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            if interactive {
                                show_info_alert(
                                    "当前已是最新版本",
                                    &format!("Velo v{current_version} 已经是最新版本。"),
                                    mtm,
                                );
                            }
                        }
                        Ok(UpdateCheckOutcome::UpdateAvailable {
                            current_version,
                            manifest,
                        }) => {
                            prompt_for_update(
                                &current_version,
                                manifest,
                                bundle_path,
                                open_files,
                                mtm,
                            );
                        }
                    }
                }
            }
        });
    });
}

fn prompt_for_update(
    current_version: &str,
    manifest: UpdateManifest,
    bundle_path: PathBuf,
    open_files: Vec<PathBuf>,
    mtm: MainThreadMarker,
) {
    let origin = detect_install_origin(&bundle_path);
    let size_mb = manifest.size as f64 / (1024.0 * 1024.0);
    let notes_section = if manifest.notes.trim().is_empty() {
        "包含性能改进与问题修复。".to_string()
    } else {
        manifest.notes.trim().to_string()
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(&format!(
        "发现新版本 Velo v{}",
        manifest.version
    )));

    match origin {
        InstallOrigin::StandaloneWritable => {
            alert.setInformativeText(&NSString::from_str(&format!(
                "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n应用内升级将自动完成 Ed25519 数字签名与 SHA-256 校验，并在替换完成后自动重启 Velo。",
                manifest.version
            )));
            alert.addButtonWithTitle(&NSString::from_str("立即更新并重启"));
            alert.addButtonWithTitle(&NSString::from_str("前往发布页"));
            alert.addButtonWithTitle(&NSString::from_str("稍后"));

            let resp = alert.runModal();
            if resp == NSAlertFirstButtonReturn {
                download_and_apply_update(manifest, bundle_path, open_files, mtm);
            } else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                if resp == NSAlertSecondButtonReturn {
                    open_external_url(RELEASES_PAGE_URL);
                }
            }
        }
        InstallOrigin::Homebrew => {
            alert.setInformativeText(&NSString::from_str(&format!(
                "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n检测到你通过 Homebrew 安装了 Velo。推荐使用 Homebrew 升级以保持版本记录同步；也可以直接执行应用内一键替换升级。",
                manifest.version
            )));
            alert.addButtonWithTitle(&NSString::from_str("复制 Homebrew 升级命令"));
            alert.addButtonWithTitle(&NSString::from_str("直接应用内更新"));
            alert.addButtonWithTitle(&NSString::from_str("稍后"));

            let resp = alert.runModal();
            if resp == NSAlertFirstButtonReturn {
                let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                show_info_alert(
                    "已复制升级命令",
                    &format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
                    mtm,
                );
            } else if resp == NSAlertSecondButtonReturn {
                download_and_apply_update(manifest, bundle_path, open_files, mtm);
            } else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            }
        }
        InstallOrigin::ReadOnly | InstallOrigin::Development => {
            let reason = if origin == InstallOrigin::Development {
                "当前处于开发运行环境，无法直接覆盖安装包。"
            } else {
                "当前 Velo 位于只读目录或无写权限位置，无法直接原地替换。"
            };
            alert.setInformativeText(&NSString::from_str(&format!(
                "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n{reason}",
                manifest.version
            )));
            alert.addButtonWithTitle(&NSString::from_str("前往发布页"));
            alert.addButtonWithTitle(&NSString::from_str("复制 Homebrew 升级命令"));
            alert.addButtonWithTitle(&NSString::from_str("稍后"));

            let resp = alert.runModal();
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if resp == NSAlertFirstButtonReturn {
                open_external_url(RELEASES_PAGE_URL);
            } else if resp == NSAlertSecondButtonReturn {
                let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                show_info_alert(
                    "已复制升级命令",
                    &format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
                    mtm,
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Native macOS Progress Window (`VeloUpdateProgressController`)
// ---------------------------------------------------------------------------

struct ProgressControllerIvars {
    window: Retained<NSWindow>,
    title_label: Retained<NSTextField>,
    detail_label: Retained<NSTextField>,
    progress_bar: Retained<NSProgressIndicator>,
    cancel_button: Retained<NSButton>,
    active_session: RefCell<Option<Retained<NSURLSession>>>,
    cancelled: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ProgressControllerIvars]
    struct VeloUpdateProgressController;

    unsafe impl NSObjectProtocol for VeloUpdateProgressController {}

    impl VeloUpdateProgressController {
        #[unsafe(method(veloCancelUpdate:))]
        fn act_cancel_update(&self, _sender: Option<&AnyObject>) {
            self.ivars().cancelled.store(true, Ordering::SeqCst);
            if let Some(session) = self.ivars().active_session.borrow_mut().take() {
                session.invalidateAndCancel();
            }
            close_progress_window();
            UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if let Some(mtm) = MainThreadMarker::new() {
                terminate_if_no_visible_windows(mtm);
            }
        }
    }
);

impl VeloUpdateProgressController {
    fn new(version: &str, total_bytes: u64, mtm: MainThreadMarker) -> Retained<Self> {
        let win_w = 420.0;
        let win_h = 152.0;
        let rect = if let Some(screen) = NSScreen::mainScreen(mtm) {
            let vf = screen.visibleFrame();
            CGRect::new(
                CGPoint::new(
                    vf.origin.x + (vf.size.width - win_w) * 0.5,
                    vf.origin.y + (vf.size.height - win_h) * 0.55,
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
        window.setTitle(&NSString::from_str("正在更新 Velo"));
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.11, 0.115, 0.13, 1.0,
        )));
        if let Some(dark) = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) } {
            window.setAppearance(Some(&dark));
        }
        unsafe { window.setReleasedWhenClosed(false) };

        let content = window
            .contentView()
            .expect("progress window must have contentView");

        // Left app icon
        if let Some(icon_img) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            let icon_view = NSImageView::imageViewWithImage(&icon_img, mtm);
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            icon_view.setFrame(CGRect::new(
                CGPoint::new(22.0, 68.0),
                CGSize::new(56.0, 56.0),
            ));
            content.addSubview(&icon_view);
        }

        // Heading
        let title_label = NSTextField::labelWithString(
            &NSString::from_str(&format!("正在下载 Velo v{version}…")),
            mtm,
        );
        let title_font = NSFont::systemFontOfSize_weight(14.0, unsafe {
            objc2_app_kit::NSFontWeightSemibold
        });
        title_label.setFont(Some(&title_font));
        title_label.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.96, 0.99)));
        title_label.setAlignment(NSTextAlignment::Left);
        title_label.setFrame(CGRect::new(
            CGPoint::new(94.0, 106.0),
            CGSize::new(304.0, 22.0),
        ));
        content.addSubview(&title_label);

        // Progress bar
        let progress_bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(94.0, 78.0), CGSize::new(304.0, 18.0)),
        );
        progress_bar.setStyle(NSProgressIndicatorStyle::Bar);
        progress_bar.setMinValue(0.0);
        progress_bar.setMaxValue(100.0);
        progress_bar.setIndeterminate(true);
        unsafe { progress_bar.startAnimation(None) };
        content.addSubview(&progress_bar);

        // Live monospaced detail line
        let detail_init = if total_bytes > 0 {
            format!("正在连接 GitHub Releases…（共 {}）", format_file_size(total_bytes))
        } else {
            "正在连接 GitHub Releases…".to_string()
        };
        let detail_label = NSTextField::labelWithString(&NSString::from_str(&detail_init), mtm);
        let detail_font = NSFont::monospacedDigitSystemFontOfSize_weight(11.5, unsafe {
            objc2_app_kit::NSFontWeightRegular
        });
        detail_label.setFont(Some(&detail_font));
        detail_label.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.70, 0.96)));
        detail_label.setAlignment(NSTextAlignment::Left);
        detail_label.setFrame(CGRect::new(
            CGPoint::new(94.0, 52.0),
            CGSize::new(304.0, 18.0),
        ));
        content.addSubview(&detail_label);

        // Cancel button (target wired right after init)
        let cancel_button = unsafe {
            let title = NSString::from_str("取消");
            let btn = NSButton::buttonWithTitle_target_action(&title, None, None, mtm);
            btn.setBezelStyle(NSBezelStyle::Push);
            btn.setControlSize(NSControlSize::Regular);
            btn.setFrame(CGRect::new(
                CGPoint::new(318.0, 14.0),
                CGSize::new(80.0, 28.0),
            ));
            btn
        };
        content.addSubview(&cancel_button);

        let this = mtm.alloc::<Self>().set_ivars(ProgressControllerIvars {
            window,
            title_label,
            detail_label,
            progress_bar,
            cancel_button,
            active_session: RefCell::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };

        let target: &AnyObject = &ctrl;
        unsafe {
            ctrl.ivars().cancel_button.setTarget(Some(target));
            ctrl.ivars()
                .cancel_button
                .setAction(Some(objc2::sel!(veloCancelUpdate:)));
        }

        ctrl.ivars().window.makeKeyAndOrderFront(None);
        ctrl
    }

    fn set_session(&self, session: Retained<NSURLSession>) {
        *self.ivars().active_session.borrow_mut() = Some(session);
    }

    fn clear_session(&self) {
        let _ = self.ivars().active_session.borrow_mut().take();
    }

    fn cancelled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ivars().cancelled)
    }

    fn bring_to_front(&self) {
        self.ivars().window.makeKeyAndOrderFront(None);
    }

    fn update_download_progress(&self, received: u64, total: u64) {
        let bar = &self.ivars().progress_bar;
        if total > 0 {
            if bar.isIndeterminate() {
                unsafe { bar.stopAnimation(None) };
                bar.setIndeterminate(false);
            }
            let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
            bar.setDoubleValue(pct);
            let detail = format!(
                "{} / {}  ({:.0}%)",
                format_file_size(received),
                format_file_size(total),
                pct
            );
            self.ivars()
                .detail_label
                .setStringValue(&NSString::from_str(&detail));
        } else {
            let detail = format!("已下载 {}…", format_file_size(received));
            self.ivars()
                .detail_label
                .setStringValue(&NSString::from_str(&detail));
        }
    }

    fn set_phase_indeterminate(&self, title: &str, detail: &str, cancel_enabled: bool) {
        self.ivars()
            .title_label
            .setStringValue(&NSString::from_str(title));
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(detail));
        let bar = &self.ivars().progress_bar;
        bar.setIndeterminate(true);
        unsafe { bar.startAnimation(None) };
        self.ivars().cancel_button.setEnabled(cancel_enabled);
    }

    fn close(&self) {
        self.clear_session();
        unsafe { self.ivars().progress_bar.stopAnimation(None) };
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

// ---------------------------------------------------------------------------
// Streaming Download Delegate (`NSURLSessionDataDelegate`)
// ---------------------------------------------------------------------------

struct DownloadSharedState {
    expected_total: u64,
    buffer: Vec<u8>,
    http_error: Option<String>,
    last_ui_update: Instant,
    cancelled: Arc<AtomicBool>,
    manifest: Option<UpdateManifest>,
    target_app: PathBuf,
    open_files: Vec<PathBuf>,
}

struct DownloadDelegateIvars {
    state: Arc<Mutex<DownloadSharedState>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = DownloadDelegateIvars]
    struct VeloDownloadDelegate;

    unsafe impl NSObjectProtocol for VeloDownloadDelegate {}
    unsafe impl NSURLSessionDelegate for VeloDownloadDelegate {}

    unsafe impl NSURLSessionTaskDelegate for VeloDownloadDelegate {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn session_task_did_complete(
            &self,
            session: &NSURLSession,
            _task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            // Always invalidate the ephemeral session so Foundation releases its delegate cleanly.
            session.finishTasksAndInvalidate();

            let (cancelled, http_err, bytes, manifest_opt, target_app, open_files) = {
                let mut st = self.ivars().state.lock().unwrap();
                let cancelled = st.cancelled.load(Ordering::SeqCst);
                let http_err = st.http_error.take();
                let bytes = std::mem::take(&mut st.buffer);
                let manifest = st.manifest.take();
                (
                    cancelled,
                    http_err,
                    bytes,
                    manifest,
                    st.target_app.clone(),
                    st.open_files.clone(),
                )
            };

            if cancelled || error.is_some_and(|e| e.code() == NSURL_ERROR_CANCELLED) {
                DispatchQueue::main().exec_async(|| {
                    close_progress_window();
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

            // Transition progress UI to verification & staging phase
            DispatchQueue::main().exec_async(|| {
                ACTIVE_PROGRESS.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.clear_session();
                        ctrl.set_phase_indeterminate(
                            "正在校验签名并准备安装…",
                            "正在校验 Ed25519 数字签名、SHA-256 与应用完整性…",
                            false,
                        );
                    }
                });
            });

            // Verify & stage off the main thread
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
                            close_progress_window();
                            UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            show_error_with_releases_button("自动更新失败", &err, mtm);
                            terminate_if_no_visible_windows(mtm);
                        }
                        Ok(plan) => {
                            ACTIVE_PROGRESS.with(|cell| {
                                if let Some(ref ctrl) = *cell.borrow() {
                                    ctrl.set_phase_indeterminate(
                                        "更新准备就绪，即将重启 Velo…",
                                        "正在替换应用并恢复浏览窗口…",
                                        false,
                                    );
                                }
                            });
                            match spawn_atomic_swap_helper(&plan, &open_files) {
                                Ok(()) => {
                                    close_progress_window();
                                    UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                                    NSApplication::sharedApplication(mtm).terminate(None);
                                }
                                Err(err) => {
                                    cleanup_staged_plan(&plan);
                                    close_progress_window();
                                    UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                    show_error_with_releases_button("启动更新器失败", &err, mtm);
                                    terminate_if_no_visible_windows(mtm);
                                }
                            }
                        }
                    }
                });
            });
        }
    }

    unsafe impl NSURLSessionDataDelegate for VeloDownloadDelegate {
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
                if received >= total
                    || now.duration_since(st.last_ui_update).as_millis() >= 40
                {
                    st.last_ui_update = now;
                    Some((received, total))
                } else {
                    None
                }
            };

            if let Some((received, total)) = progress_update {
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_PROGRESS.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow() {
                            ctrl.update_download_progress(received, total);
                        }
                    });
                });
            }
        }
    }
);

impl VeloDownloadDelegate {
    fn new(state: Arc<Mutex<DownloadSharedState>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DownloadDelegateIvars { state });
        unsafe { msg_send![super(this), init] }
    }
}

fn finish_download_with_error(err: String) {
    DispatchQueue::main().exec_async(move || {
        close_progress_window();
        UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        if let Some(mtm) = MainThreadMarker::new() {
            show_error_with_releases_button("自动更新失败", &err, mtm);
            terminate_if_no_visible_windows(mtm);
        }
    });
}

fn download_and_apply_update(
    manifest: UpdateManifest,
    target_app: PathBuf,
    open_files: Vec<PathBuf>,
    mtm: MainThreadMarker,
) {
    let ns_url_str = NSString::from_str(&manifest.url);
    let Some(url) = NSURL::URLWithString(&ns_url_str) else {
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        show_error_with_releases_button("自动更新失败", "无效的更新包下载地址。", mtm);
        return;
    };

    UPDATE_DOWNLOADING.store(true, Ordering::SeqCst);
    let ctrl = VeloUpdateProgressController::new(&manifest.version, manifest.size, mtm);
    let cancelled = ctrl.cancelled_flag();

    let expected_total = manifest.size;
    let initial_cap = (expected_total as usize).min(MAX_UPDATE_ARCHIVE_BYTES);
    let shared = Arc::new(Mutex::new(DownloadSharedState {
        expected_total,
        buffer: Vec::with_capacity(initial_cap),
        http_error: None,
        last_ui_update: Instant::now() - std::time::Duration::from_secs(1),
        cancelled,
        manifest: Some(manifest),
        target_app,
        open_files,
    }));

    let delegate = VeloDownloadDelegate::new(shared);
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
            old.close();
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

/// Removes orphaned `.Velo.app.update-*` sibling directories left behind by a hard kill/power loss.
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
        if !name_str.starts_with(".Velo.app.update-") {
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

/// Runs off the main thread: verifies signature + SHA-256 in memory, extracts via `ditto`,
/// validates `CFBundleIdentifier`, `CFBundleShortVersionString`, and `codesign`, then stages
/// a sibling copy inside `target_app.parent()` so the final swap is an instant APFS rename.
fn stage_verified_update(
    zip_bytes: &[u8],
    manifest: &UpdateManifest,
    target_app: &Path,
) -> Result<StagedUpdatePlan, String> {
    // Defense-in-depth: re-verify manifest signature & downloaded zip digest before touching disk
    verify_manifest_with_pubkey(manifest, UPDATE_PUBLIC_KEY_HEX, current_release_arch())?;
    verify_archive_bytes(zip_bytes, manifest)?;

    let parent_dir = target_app
        .parent()
        .ok_or_else(|| "无法确定 Velo.app 所在目录".to_string())?;
    let pid = std::process::id();
    let ts = unix_now_secs() as u64;
    let temp_dir = std::env::temp_dir().join(format!("velo-update-{pid}-{ts}"));
    let unpack_dir = temp_dir.join("unpacked");
    fs::create_dir_all(&unpack_dir).map_err(|e| format!("创建临时更新目录失败：{e}"))?;

    let zip_path = temp_dir.join("update.zip");
    if let Err(e) = fs::write(&zip_path, zip_bytes) {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(format!("写入临时更新包失败：{e}"));
    }

    // Extract with macOS `ditto` (preserves symlinks/signatures and never adds com.apple.quarantine)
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

    let unpacked_app = unpack_dir.join("Velo.app");
    if !unpacked_app.join("Contents/MacOS/velo").is_file() {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err("更新包内未找到有效的 Velo.app 可执行文件".to_string());
    }

    // Validate bundle identifier & version via native NSBundle
    let ns_path = NSString::from_str(&unpacked_app.to_string_lossy());
    let Some(new_bundle) = NSBundle::bundleWithPath(&ns_path) else {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err("无法读取新版 Velo.app 的 Bundle 元数据".to_string());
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

    // Verify macOS code signature integrity of the unpacked app
    let cs_out = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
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

    // Stage into a hidden sibling inside target_app.parent() BEFORE terminating Velo,
    // ensuring we have real write permission & disk space and making the post-exit swap atomic.
    let staged_sibling_app = parent_dir.join(format!(".Velo.app.update-{pid}-{ts}"));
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

/// Spawns a detached POSIX shell script using positional parameters only (zero shell injection)
/// to wait for the current PID to exit, perform an atomic same-volume swap with rollback,
/// clean up temporary artifacts, and relaunch Velo with any previously open files.
fn spawn_atomic_swap_helper(
    plan: &StagedUpdatePlan,
    open_files: &[PathBuf],
) -> Result<(), String> {
    let script = r#"
pid="$1"
target_app="$2"
staged_app="$3"
temp_dir="$4"
shift 4

i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 150 ]; do
    sleep 0.1
    i=$((i + 1))
done

backup="${target_app}.velo-backup.$$"
rm -rf "$backup"

if mv "$target_app" "$backup"; then
    if mv "$staged_app" "$target_app"; then
        rm -rf "$backup" "$temp_dir"
        if [ "$#" -gt 0 ]; then
            /usr/bin/open -n "$target_app" --args "$@"
        else
            /usr/bin/open -n "$target_app"
        fi
    else
        mv "$backup" "$target_app" 2>/dev/null || true
        rm -rf "$staged_app" "$temp_dir"
    fi
else
    rm -rf "$staged_app" "$temp_dir"
fi
"#;

    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(script)
        .arg("velo-updater")
        .arg(std::process::id().to_string())
        .arg(&plan.target_app)
        .arg(&plan.staged_sibling_app)
        .arg(&plan.temp_dir);
    for file in open_files {
        cmd.arg(file);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("无法拉起原子替换进程：{e}"))
}

/// Performs an async HTTP GET via native macOS `NSURLSession` for the tiny `latest.json` manifest.
fn fetch_manifest_bytes(
    url_str: &str,
    timeout_secs: f64,
    on_complete: impl FnOnce(Result<Vec<u8>, String>) + 'static,
) {
    let ns_url_str = NSString::from_str(url_str);
    let Some(url) = NSURL::URLWithString(&ns_url_str) else {
        on_complete(Err("无效的更新地址".to_string()));
        return;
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
}

fn show_info_alert(title: &str, body: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str("好"));
    let _ = alert.runModal();
}

fn show_error_with_releases_button(title: &str, body: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str("前往发布页"));
    alert.addButtonWithTitle(&NSString::from_str("关闭"));
    if alert.runModal() == NSAlertFirstButtonReturn {
        open_external_url(RELEASES_PAGE_URL);
    }
}
