use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle,
    NSAlertThirdButtonReturn, NSAppearanceCustomization, NSApplication, NSBackingStoreType,
    NSBezelStyle, NSButton, NSColor, NSFont, NSFontWeightRegular, NSFontWeightSemibold,
    NSModalResponse, NSProgressIndicator, NSProgressIndicatorStyle, NSScreen, NSTextAlignment,
    NSTextField, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSBundle, NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSOperationQueue,
    NSProcessInfo, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer, NSURL, NSURLRequest,
    NSURLRequestCachePolicy, NSURLResponse, NSURLSession, NSURLSessionConfiguration,
    NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate,
    NSURLSessionResponseDisposition, NSURLSessionTask, NSURLSessionTaskDelegate, NSUserDefaults,
};
use objc2_quartz_core::{
    CAAnimation, CABasicAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction, CATransaction,
    CATransform3D, NSValueCATransform3DAdditions, kCAFilterTrilinear, kCAGravityResizeAspect,
};

use crate::core::i18n::{self, Lang};
use crate::core::theme::{self, ResolvedTheme};
use crate::core::updater::{
    EXPECTED_BUNDLE_ID, HOMEBREW_UPGRADE_CMD, ISSUES_PAGE_URL, InstallOrigin, LATEST_MANIFEST_URL,
    MAX_UPDATE_ARCHIVE_BYTES, RELEASES_PAGE_URL, UPDATE_PUBLIC_KEY_HEX, UpdateCheckOutcome,
    UpdateManifest, cleanup_orphaned_staged_updates, current_release_arch, detect_install_origin,
    evaluate_manifest_json, format_download_progress, verify_archive_bytes,
    verify_manifest_with_pubkey,
};
use crate::ui::{copy_text_to_pasteboard, glass, open_external_url, screen_for_mouse, tile_layer};

const PREF_AUTO_CHECK_UPDATES: &str = "autoCheckUpdates";
const PREF_LAST_UPDATE_CHECK_TS: &str = "lastUpdateCheckTimestamp";
const AUTO_CHECK_INTERVAL_SECS: f64 = 24.0 * 3600.0;

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static UPDATE_APPLYING: AtomicBool = AtomicBool::new(false);

/// Returns `true` while an update archive is actively downloading or being staged for atomic swap.
/// Callers such as `applicationShouldTerminateAfterLastWindowClosed:` can consult this so closing
/// a window never accidentally aborts an in-flight update (explicit `⌘Q` still terminates immediately).
pub fn is_update_applying() -> bool {
    UPDATE_APPLYING.load(Ordering::SeqCst)
}

type SheetHostProvider = Rc<dyn Fn(MainThreadMarker) -> Option<Retained<NSWindow>>>;
type ModalGuardSetter = Rc<dyn Fn(bool)>;
type CancelCallback = Box<dyn Fn()>;
type DownloadCompleteCallback = Box<dyn FnOnce(DownloadOutcome) + Send>;

enum DownloadOutcome {
    Ok(Vec<u8>),
    Cancelled,
    Err(String),
}

struct UpdatePresenter {
    prepare_sheet_host: SheetHostProvider,
    set_modal_open: ModalGuardSetter,
}

thread_local! {
    /// Main-thread presenter hooks registered once by `PanoAppDelegate` so every update dialog
    /// renders as a non-blocking native Sheet above Pano's level-19/28 windows (zero `runModal()`).
    static PRESENTER: RefCell<Option<UpdatePresenter>> = const { RefCell::new(None) };
    /// Active borderless frosted-glass progress HUD card shown while downloading & verifying an update.
    static ACTIVE_PROGRESS: RefCell<Option<Retained<UpdateProgressController>>> = const { RefCell::new(None) };
}

/// Registers Pano's unified Sheet host hooks on the main thread.
pub fn register_presenter(
    prepare_sheet_host: impl Fn(MainThreadMarker) -> Option<Retained<NSWindow>> + 'static,
    set_modal_open: impl Fn(bool) + 'static,
) {
    PRESENTER.with(|slot| {
        *slot.borrow_mut() = Some(UpdatePresenter {
            prepare_sheet_host: Rc::new(prepare_sheet_host),
            set_modal_open: Rc::new(set_modal_open),
        });
    });
}

fn with_presenter<R>(f: impl FnOnce(&UpdatePresenter) -> R) -> Option<R> {
    PRESENTER.with(|slot| slot.borrow().as_ref().map(f))
}

fn close_active_progress() {
    ACTIVE_PROGRESS.with(|slot| {
        if let Some(ctrl) = slot.borrow_mut().take() {
            ctrl.close_animated();
        }
    });
}

fn close_active_progress_immediately() {
    ACTIVE_PROGRESS.with(|slot| {
        if let Some(ctrl) = slot.borrow_mut().take() {
            ctrl.close_immediately();
        }
    });
}

/// Refreshes any currently visible update HUD card border when the app theme changes live.
pub fn apply_active_theme(resolved: ResolvedTheme) {
    ACTIVE_PROGRESS.with(|slot| {
        if let Some(ref ctrl) = *slot.borrow() {
            ctrl.apply_theme(resolved);
        }
    });
}

fn update_active_progress_stage(status: &str, cancel_enabled: bool) {
    ACTIVE_PROGRESS.with(|slot| {
        if let Some(ref ctrl) = *slot.borrow() {
            ctrl.set_indeterminate_status(status);
            ctrl.set_cancel_enabled(cancel_enabled);
        }
    });
}

fn update_active_download_progress(received: u64, total: u64) {
    ACTIVE_PROGRESS.with(|slot| {
        if let Some(ref ctrl) = *slot.borrow() {
            ctrl.set_download_progress(received, total);
        }
    });
}

fn run_on_main_thread(f: impl FnOnce() + Send + 'static) {
    let cell = RefCell::new(Some(f));
    let block = RcBlock::new(move || {
        if let Some(cb) = cell.borrow_mut().take() {
            cb();
        }
    });
    let queue = NSOperationQueue::mainQueue();
    unsafe {
        queue.addOperationWithBlock(&block);
    }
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

/// Returns a concise version string such as `"0.1.5"` for menus.
pub fn app_short_version() -> String {
    current_bundle_info().0
}

/// Returns a full version + build label such as `"v0.1.5 (Build 6)"` for product info surfaces.
pub fn app_version_label() -> String {
    let (ver, build, _) = current_bundle_info();
    format!("v{ver} (Build {build})")
}

/// Shows a native non-blocking "About Pano" Sheet displaying exact version, build, architecture,
/// macOS version, install origin, and one-click buttons to copy diagnostic info or open Issues.
pub fn show_about_sheet(mtm: MainThreadMarker) {
    let lang = i18n::active_lang();
    let (ver, build, bundle_path) = current_bundle_info();
    let arch = current_release_arch();
    let os_ver = NSProcessInfo::processInfo()
        .operatingSystemVersionString()
        .to_string();
    let origin_label = match detect_install_origin(&bundle_path) {
        InstallOrigin::Homebrew => "Homebrew Cask",
        InstallOrigin::StandaloneWritable => lang.pick("独立应用 (.app)", "Standalone App (.app)"),
        InstallOrigin::ReadOnly => lang.pick("只读位置", "Read-only Volume"),
        InstallOrigin::Development => lang.pick("开发环境", "Development Build"),
    };
    let diagnostic = match lang {
        Lang::Zh => format!(
            "Pano v{ver} (Build {build})\n架构：{arch}\n系统：macOS {os_ver}\n安装方式：{origin_label}"
        ),
        Lang::En => format!(
            "Pano v{ver} (Build {build})\nArchitecture: {arch}\nOS: macOS {os_ver}\nInstall: {origin_label}"
        ),
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(&format!("Pano v{ver}")));
    let info = match lang {
        Lang::Zh => format!(
            "原生纯 Rust macOS 经典启动台\n\n版本号：v{ver} (Build {build})\n架构：{arch}\n系统：macOS {os_ver}\n安装方式：{origin_label}\n\n反馈问题时可点击「复制版本信息」一键附带环境信息。"
        ),
        Lang::En => format!(
            "Native Pure-Rust Classic macOS Launchpad\n\nVersion: v{ver} (Build {build})\nArchitecture: {arch}\nOS: macOS {os_ver}\nInstall: {origin_label}\n\nClick \"Copy Diagnostics\" when reporting an issue to include environment details."
        ),
    };
    alert.setInformativeText(&NSString::from_str(&info));
    let ok_btn = alert.addButtonWithTitle(&NSString::from_str(lang.pick("好", "OK")));
    ok_btn.setKeyEquivalent(&NSString::from_str("\r"));
    alert.addButtonWithTitle(&NSString::from_str(
        lang.pick("复制版本信息", "Copy Diagnostics"),
    ));
    alert.addButtonWithTitle(&NSString::from_str(
        lang.pick("问题反馈", "Report Issue"),
    ));

    let _ = present_sheet_alert(alert, mtm, move |resp, mtm| {
        if resp == NSAlertSecondButtonReturn {
            let _ = copy_text_to_pasteboard(&diagnostic);
            let lang = i18n::active_lang();
            let body = match lang {
                Lang::Zh => format!("以下环境信息已复制到剪贴板，可直接粘贴至反馈页面：\n\n{diagnostic}"),
                Lang::En => format!("Copied to clipboard for issue reports:\n\n{diagnostic}"),
            };
            show_info_sheet(
                lang.pick("已复制版本信息", "Diagnostics Copied"),
                &body,
                mtm,
            );
        } else if resp == NSAlertThirdButtonReturn {
            open_external_url(ISSUES_PAGE_URL);
        }
    });
}

fn read_bundle_string(bundle: &NSBundle, key: &str) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let val = bundle.objectForInfoDictionaryKey(&ns_key)?;
    val.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// Schedules a silent daily (24h) background update check after launch if the user opted in.
pub fn maybe_schedule_daily_auto_check() {
    if !should_run_auto_check_now() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(4));
        run_on_main_thread(move || {
            start_update_check(false);
        });
    });
}

/// Starts an asynchronous update check via native `NSURLSession`.
/// When `interactive` is `true` (manual menu/settings action), shows up-to-date and error sheets.
/// When `interactive` is `false` (opt-in daily auto-check), only prompts when a verified update exists.
pub fn start_update_check(interactive: bool) {
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        if interactive && let Some(mtm) = MainThreadMarker::new() {
            let lang = i18n::active_lang();
            show_info_sheet(
                lang.pick("正在检查或下载更新", "Update in Progress"),
                lang.pick(
                    "已有更新任务正在进行中，请稍候片刻。",
                    "An update check or download is already in progress. Please wait.",
                ),
                mtm,
            );
        }
        return;
    }

    let (current_version, current_build, bundle_path) = current_bundle_info();
    // Opportunistically reap any orphaned `.Pano.app.update-*` / temp dirs from prior crash or power loss.
    cleanup_orphaned_staged_updates(&bundle_path);

    let check_cancelled = Arc::new(AtomicBool::new(false));
    let check_task_slot: Rc<RefCell<Option<Retained<NSURLSessionDataTask>>>> =
        Rc::new(RefCell::new(None));

    // Manual "检查更新…" shows an immediate frosted-glass animated checking HUD with Cancel support
    // so slow networks never feel unresponsive; silent daily checks stay 100% invisible.
    if interactive && let Some(mtm) = MainThreadMarker::new() {
        let lang = i18n::active_lang();
        with_presenter(|p| (p.set_modal_open)(true));
        let cancel_flag = Arc::clone(&check_cancelled);
        let cancel_task = Rc::clone(&check_task_slot);
        let check_ctrl = UpdateProgressController::new(
            lang.pick("正在检查 Pano 更新", "Checking for Updates"),
            lang.pick(
                "正在连接 GitHub Releases 获取最新版本…",
                "Contacting GitHub Releases for the latest version…",
            ),
            move || {
                cancel_flag.store(true, Ordering::SeqCst);
                if let Some(task) = cancel_task.borrow_mut().take() {
                    task.cancel();
                }
                close_active_progress();
                with_presenter(|p| (p.set_modal_open)(false));
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            },
            mtm,
        );
        check_ctrl.show(mtm);
        ACTIVE_PROGRESS.with(|slot| {
            if let Some(prev) = slot.borrow_mut().replace(check_ctrl) {
                prev.close_immediately();
            }
        });
    }

    let cancelled_for_cb = Arc::clone(&check_cancelled);
    let task_opt = fetch_url_bytes(LATEST_MANIFEST_URL, 12.0, move |result| {
        run_on_main_thread(move || {
            if cancelled_for_cb.load(Ordering::SeqCst) {
                return;
            }
            if interactive {
                close_active_progress();
                with_presenter(|p| (p.set_modal_open)(false));
            }

            let Some(mtm) = MainThreadMarker::new() else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                return;
            };

            record_check_timestamp();

            match result {
                Err(err) => {
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    if interactive {
                        let lang = i18n::active_lang();
                        let body = match lang {
                            Lang::Zh => format!("无法连接 GitHub Releases 获取版本信息：{err}"),
                            Lang::En => format!("Couldn't reach GitHub Releases: {err}"),
                        };
                        show_error_with_releases_button(
                            lang.pick("检查更新失败", "Update Check Failed"),
                            &body,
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
                                show_error_with_releases_button(
                                    i18n::t("更新校验失败", "Update Verification Failed"),
                                    &err,
                                    mtm,
                                );
                            }
                        }
                        Ok(UpdateCheckOutcome::UpToDate { current_version }) => {
                            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            if interactive {
                                let lang = i18n::active_lang();
                                let body = match lang {
                                    Lang::Zh => format!("Pano v{current_version} 已经是最新版本。"),
                                    Lang::En => format!("Pano v{current_version} is already up to date."),
                                };
                                show_info_sheet(
                                    lang.pick("当前已是最新版本", "You're Up to Date"),
                                    &body,
                                    mtm,
                                );
                            }
                        }
                        Ok(UpdateCheckOutcome::UpdateAvailable {
                            current_version,
                            manifest,
                        }) => {
                            prompt_for_update(&current_version, manifest, bundle_path, mtm);
                        }
                    }
                }
            }
        });
    });
    *check_task_slot.borrow_mut() = task_opt;
}

fn present_sheet_alert(
    alert: Retained<NSAlert>,
    mtm: MainThreadMarker,
    on_response: impl FnOnce(NSModalResponse, MainThreadMarker) + 'static,
) -> bool {
    let presenter_handles = with_presenter(|p| {
        let host = (p.prepare_sheet_host)(mtm)?;
        (p.set_modal_open)(true);
        Some((host, Rc::clone(&p.set_modal_open)))
    })
    .flatten();

    let Some((host, set_modal_open)) = presenter_handles else {
        return false;
    };

    let alert_win = alert.window();
    alert_win.setAppearance(crate::ui::system_ns_appearance().as_deref());
    let cb_cell = RefCell::new(Some(on_response));
    let block = RcBlock::new(move |resp: NSModalResponse| {
        alert_win.orderOut(None);
        set_modal_open(false);
        if let Some(cb) = cb_cell.borrow_mut().take()
            && let Some(mtm) = MainThreadMarker::new()
        {
            cb(resp, mtm);
        }
    });
    alert.beginSheetModalForWindow_completionHandler(&host, Some(&block));
    true
}

fn prompt_for_update(
    current_version: &str,
    manifest: UpdateManifest,
    bundle_path: PathBuf,
    mtm: MainThreadMarker,
) {
    let lang = i18n::active_lang();
    let origin = detect_install_origin(&bundle_path);
    let size_mb = manifest.size as f64 / (1024.0 * 1024.0);
    let notes_section = if manifest.notes.trim().is_empty() {
        lang.pick("包含性能改进与问题修复。", "Performance improvements and bug fixes.")
            .to_string()
    } else {
        manifest.notes.trim().to_string()
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    let title = match lang {
        Lang::Zh => format!("发现新版本 Pano v{}", manifest.version),
        Lang::En => format!("Pano v{} is Available", manifest.version),
    };
    alert.setMessageText(&NSString::from_str(&title));

    match origin {
        InstallOrigin::StandaloneWritable => {
            let info = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n应用内升级将自动完成 Ed25519 数字签名与 SHA-256 校验，并在替换完成后自动重启 Pano。",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} ({size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\nThe in-app updater verifies both the Ed25519 signature and SHA-256 checksum, then restarts Pano automatically.",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&info));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("立即更新并重启", "Update & Restart"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("前往发布页", "Open Releases"),
            ));
            let later_btn =
                alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
            later_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));

            let shown = present_sheet_alert(alert, mtm, move |resp, mtm| {
                if resp == NSAlertFirstButtonReturn {
                    download_and_apply_update(manifest, bundle_path, mtm);
                } else {
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    if resp == NSAlertSecondButtonReturn {
                        open_external_url(RELEASES_PAGE_URL);
                    }
                }
            });
            if !shown {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            }
        }
        InstallOrigin::Homebrew => {
            let info = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n检测到你通过 Homebrew 安装了 Pano。推荐使用 Homebrew 升级以保持版本记录同步；也可以直接执行应用内一键替换升级。",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} ({size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\nHomebrew installation detected. Upgrading via Homebrew keeps your Cask state in sync, or you can update directly in-app.",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&info));
            alert.addButtonWithTitle(&NSString::from_str(lang.pick(
                "复制 Homebrew 升级命令",
                "Copy Homebrew Command",
            )));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("直接应用内更新", "Update In-App"),
            ));
            let later_btn =
                alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
            later_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));

            let shown = present_sheet_alert(alert, mtm, move |resp, mtm| {
                if resp == NSAlertFirstButtonReturn {
                    let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    let lang = i18n::active_lang();
                    let body = match lang {
                        Lang::Zh => format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
                        Lang::En => format!("Paste and run in Terminal:\n\n{HOMEBREW_UPGRADE_CMD}"),
                    };
                    show_info_sheet(
                        lang.pick("已复制升级命令", "Command Copied"),
                        &body,
                        mtm,
                    );
                } else if resp == NSAlertSecondButtonReturn {
                    download_and_apply_update(manifest, bundle_path, mtm);
                } else {
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                }
            });
            if !shown {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            }
        }
        InstallOrigin::ReadOnly | InstallOrigin::Development => {
            let reason = if origin == InstallOrigin::Development {
                lang.pick(
                    "当前处于开发运行环境，无法直接覆盖安装包。",
                    "Running from a development build — in-place replacement is disabled.",
                )
            } else {
                lang.pick(
                    "当前 Pano 位于只读目录或无写权限位置，无法直接原地替换。",
                    "Pano is located on a read-only or non-writable volume and cannot replace itself in place.",
                )
            };
            let info = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n{reason}",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} ({size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\n{reason}",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&info));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("前往发布页", "Open Releases"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(lang.pick(
                "复制 Homebrew 升级命令",
                "Copy Homebrew Command",
            )));
            let later_btn =
                alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
            later_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));

            let shown = present_sheet_alert(alert, mtm, move |resp, mtm| {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                if resp == NSAlertFirstButtonReturn {
                    open_external_url(RELEASES_PAGE_URL);
                } else if resp == NSAlertSecondButtonReturn {
                    let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                    let lang = i18n::active_lang();
                    let body = match lang {
                        Lang::Zh => format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
                        Lang::En => format!("Paste and run in Terminal:\n\n{HOMEBREW_UPGRADE_CMD}"),
                    };
                    show_info_sheet(
                        lang.pick("已复制升级命令", "Command Copied"),
                        &body,
                        mtm,
                    );
                }
            });
            if !shown {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            }
        }
    }
}

define_class!(
    /// Borderless HUD window accepting key focus so the "取消" button renders with active macOS chrome.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    struct ProgressHudWindow;

    unsafe impl NSObjectProtocol for ProgressHudWindow {}

    impl ProgressHudWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

struct ProgressControllerIvars {
    window: Retained<ProgressHudWindow>,
    content_view: Retained<NSVisualEffectView>,
    icon_layer: Retained<CALayer>,
    status_label: Retained<NSTextField>,
    progress_bar: Retained<NSProgressIndicator>,
    cancel_btn: Retained<NSButton>,
    is_indeterminate: Cell<bool>,
    on_cancel: RefCell<Option<CancelCallback>>,
}

define_class!(
    /// Sleek borderless dark frosted-glass floating HUD card matching Pano's `SettingsPanelWindow`,
    /// with Plan A ("Quiet Fluid") bloom-in/fade-out animations, pure-GPU breathing app icon,
    /// real-time byte download progress, verification phases, and a Cancel action.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ProgressControllerIvars]
    struct UpdateProgressController;

    unsafe impl NSObjectProtocol for UpdateProgressController {}

    impl UpdateProgressController {
        #[unsafe(method(onCancelClicked:))]
        fn on_cancel_clicked(&self, _sender: Option<&AnyObject>) {
            if let Some(cb) = self.ivars().on_cancel.borrow_mut().take() {
                cb();
            }
        }
    }
);

fn centered_hud_scale(layer: &CALayer, s: f64) -> CATransform3D {
    let b = layer.bounds();
    let cx = b.size.width * 0.5;
    let cy = b.size.height * 0.5;
    CATransform3D::new_translation(-cx, -cy, 0.0)
        .concat(CATransform3D::new_scale(s, s, 1.0))
        .concat(CATransform3D::new_translation(cx, cy, 0.0))
}

impl UpdateProgressController {
    fn new(
        title_text: &str,
        initial_status: &str,
        on_cancel: impl Fn() + 'static,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let w = 424.0;
        let h = 128.0;
        let frame = CGRect::new(CGPoint::new(300.0, 300.0), CGSize::new(w, h));
        let window: Retained<ProgressHudWindow> = unsafe {
            msg_send![
                mtm.alloc::<ProgressHudWindow>(),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(true);
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        // Level 29 floats cleanly above PanoWindow (19), MenuBarCover (26), and Settings (28).
        window.setLevel(29);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );

        let content = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)),
        );
        let corner_radius = 20.0;
        content.setMaterial(NSVisualEffectMaterial::HUDWindow);
        content.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        content.setState(NSVisualEffectState::Active);
        if let Some(mask) = glass::rounded_mask_image(w, h, corner_radius) {
            content.setMaskImage(Some(&mask));
        }
        content.setWantsLayer(true);
        if let Some(layer) = content.layer() {
            layer.setCornerRadius(corner_radius);
            layer.setMasksToBounds(true);
            layer.setBorderWidth(1.0);
            layer.setBorderColor(Some(&tile_layer::rgba_tuple_cgcolor(
                theme::active_theme().palette().card_border,
            )));
        }

        // Left Pano app icon CALayer with pure-GPU gentle breathing animation (0.0% CPU)
        let scale = screen_for_mouse(mtm)
            .or_else(|| NSScreen::mainScreen(mtm))
            .map(|s| s.backingScaleFactor())
            .unwrap_or(2.0);
        let icon_size = 54.0;
        let icon_layer = CALayer::layer();
        icon_layer.setBounds(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(icon_size, icon_size),
        ));
        icon_layer.setPosition(CGPoint::new(22.0 + icon_size * 0.5, h * 0.5));
        icon_layer.setContentsScale(scale);
        icon_layer.setContentsGravity(unsafe { kCAGravityResizeAspect });
        icon_layer.setMinificationFilter(unsafe { kCAFilterTrilinear });
        if let Some(app_icon) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            let mut proposed = CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(icon_size * scale, icon_size * scale),
            );
            let cg_ptr: *mut objc2_core_graphics::CGImage = unsafe {
                msg_send![
                    &*app_icon,
                    CGImageForProposedRect: &mut proposed as *mut CGRect,
                    context: std::ptr::null::<AnyObject>(),
                    hints: std::ptr::null::<AnyObject>()
                ]
            };
            if !cg_ptr.is_null() {
                unsafe {
                    icon_layer.setContents(Some(&*(cg_ptr as *const AnyObject)));
                }
            }
        }
        if let Some(root_layer) = content.layer() {
            root_layer.addSublayer(&icon_layer);
        }

        let right_x = 92.0;
        let right_pad = 22.0;
        let right_w = w - right_x - right_pad;

        let title = NSTextField::labelWithString(&NSString::from_str(title_text), mtm);
        title.setFrame(CGRect::new(
            CGPoint::new(right_x, h - 38.0),
            CGSize::new(right_w, 20.0),
        ));
        title.setFont(Some(&NSFont::systemFontOfSize_weight(14.5, unsafe {
            NSFontWeightSemibold
        })));
        title.setTextColor(Some(&NSColor::labelColor()));
        title.setAlignment(NSTextAlignment::Left);
        content.addSubview(&title);

        let progress_bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(right_x, 60.0), CGSize::new(right_w, 14.0)),
        );
        progress_bar.setStyle(NSProgressIndicatorStyle::Bar);
        progress_bar.setMinValue(0.0);
        progress_bar.setMaxValue(100.0);
        progress_bar.setIndeterminate(true);
        unsafe {
            progress_bar.startAnimation(None);
        }
        content.addSubview(&progress_bar);

        let cancel_w = 68.0;
        let status_label = NSTextField::labelWithString(&NSString::from_str(initial_status), mtm);
        status_label.setFrame(CGRect::new(
            CGPoint::new(right_x, 23.0),
            CGSize::new(right_w - cancel_w - 8.0, 18.0),
        ));
        status_label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            12.0,
            unsafe { NSFontWeightRegular },
        )));
        status_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        status_label.setAlignment(NSTextAlignment::Left);
        content.addSubview(&status_label);

        let cancel_btn = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(
                CGPoint::new(w - right_pad - cancel_w, 18.0),
                CGSize::new(cancel_w, 26.0),
            ),
        );
        cancel_btn.setBezelStyle(NSBezelStyle::Push);
        cancel_btn.setTitle(&NSString::from_str(i18n::t("取消", "Cancel")));
        content.addSubview(&cancel_btn);

        window.setContentView(Some(&content));
        window.invalidateShadow();

        let this = mtm.alloc::<Self>().set_ivars(ProgressControllerIvars {
            window,
            content_view: content,
            icon_layer,
            status_label,
            progress_bar,
            cancel_btn,
            is_indeterminate: Cell::new(true),
            on_cancel: RefCell::new(Some(Box::new(on_cancel))),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        unsafe {
            ctrl.ivars().cancel_btn.setTarget(Some(&*ctrl));
            ctrl.ivars()
                .cancel_btn
                .setAction(Some(sel!(onCancelClicked:)));
        }
        ctrl
    }

    fn start_icon_breathing(&self) {
        let icon = &self.ivars().icon_layer;
        let scale_anim =
            CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("transform.scale")));
        let v0 = objc2_foundation::NSNumber::new_f64(1.0);
        let v1 = objc2_foundation::NSNumber::new_f64(1.055);
        unsafe {
            scale_anim.setFromValue(Some(v0.as_ref()));
            scale_anim.setToValue(Some(v1.as_ref()));
        }
        scale_anim.setDuration(1.05);
        scale_anim.setAutoreverses(true);
        scale_anim.setRepeatCount(f32::INFINITY);
        let ease = CAMediaTimingFunction::functionWithControlPoints(0.42, 0.0, 0.58, 1.0);
        scale_anim.setTimingFunction(Some(&ease));
        let base: &CAAnimation = scale_anim.as_ref();
        icon.addAnimation_forKey(base, Some(&NSString::from_str("pano.hud.breathe")));
    }

    fn show(&self, mtm: MainThreadMarker) {
        let win = &self.ivars().window;
        if let Some(screen) = screen_for_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm)) {
            let sf = screen.frame();
            let wf = win.frame();
            let x = (sf.origin.x + (sf.size.width - wf.size.width) * 0.5).round();
            let y = (sf.origin.y + (sf.size.height - wf.size.height) * 0.56).round();
            win.setFrameOrigin(CGPoint::new(x, y));
        }

        // Plan A ("Quiet Fluid") bloom-in animation: 0.95 -> 1.0 + opacity 0 -> 1 (zero overshoot)
        win.makeKeyAndOrderFront(None);
        if let Some(layer) = self.ivars().content_view.layer() {
            let timing = tile_layer::apple_fluid_timing();
            let t_from = centered_hud_scale(&layer, 0.95);
            let t_to = CATransform3D::new_scale(1.0, 1.0, 1.0);

            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layer.setTransform(t_to);
            layer.setOpacity(1.0);

            let scale_anim =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("transform")));
            unsafe {
                let v0 = objc2_foundation::NSValue::valueWithCATransform3D(t_from);
                let v1 = objc2_foundation::NSValue::valueWithCATransform3D(t_to);
                scale_anim.setFromValue(Some(v0.as_ref()));
                scale_anim.setToValue(Some(v1.as_ref()));
            }
            scale_anim.setDuration(tile_layer::motion::DUR_ENTER);
            scale_anim.setTimingFunction(Some(&timing));
            layer.addAnimation_forKey(
                scale_anim.as_ref(),
                Some(&NSString::from_str("pano.hud.enter.scale")),
            );

            let op_anim =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
            let o0 = objc2_foundation::NSNumber::new_f32(0.0);
            let o1 = objc2_foundation::NSNumber::new_f32(1.0);
            unsafe {
                op_anim.setFromValue(Some(o0.as_ref()));
                op_anim.setToValue(Some(o1.as_ref()));
            }
            op_anim.setDuration(tile_layer::motion::DUR_EXIT);
            op_anim.setTimingFunction(Some(&timing));
            layer.addAnimation_forKey(
                op_anim.as_ref(),
                Some(&NSString::from_str("pano.hud.enter.opacity")),
            );
            CATransaction::commit();
        }
        self.start_icon_breathing();
    }

    fn set_download_progress(&self, received: u64, total: u64) {
        let (pct, text) = format_download_progress(received, total);
        self.ivars()
            .status_label
            .setStringValue(&NSString::from_str(&text));
        if total > 0 {
            if self.ivars().is_indeterminate.get() {
                unsafe {
                    self.ivars().progress_bar.stopAnimation(None);
                }
                self.ivars().progress_bar.setIndeterminate(false);
                self.ivars().is_indeterminate.set(false);
            }
            self.ivars().progress_bar.setDoubleValue(pct);
        }
    }

    fn set_indeterminate_status(&self, text: &str) {
        self.ivars()
            .status_label
            .setStringValue(&NSString::from_str(text));
        if !self.ivars().is_indeterminate.get() {
            self.ivars().progress_bar.setIndeterminate(true);
            unsafe {
                self.ivars().progress_bar.startAnimation(None);
            }
            self.ivars().is_indeterminate.set(true);
        }
    }

    fn set_cancel_enabled(&self, enabled: bool) {
        self.ivars().cancel_btn.setEnabled(enabled);
    }

    fn apply_theme(&self, resolved: ResolvedTheme) {
        if let Some(layer) = self.ivars().content_view.layer() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layer.setBorderColor(Some(&tile_layer::rgba_tuple_cgcolor(
                resolved.palette().card_border,
            )));
            CATransaction::commit();
        }
        self.ivars().window.invalidateShadow();
    }

    fn close_animated(&self) {
        *self.ivars().on_cancel.borrow_mut() = None;
        self.ivars()
            .icon_layer
            .removeAnimationForKey(&NSString::from_str("pano.hud.breathe"));
        unsafe {
            self.ivars().progress_bar.stopAnimation(None);
        }

        if let Some(layer) = self.ivars().content_view.layer() {
            let timing = tile_layer::apple_fluid_timing();
            let t_from = CATransform3D::new_scale(1.0, 1.0, 1.0);
            let t_to = centered_hud_scale(&layer, 0.96);
            let dur = 0.16;

            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layer.setTransform(t_to);
            layer.setOpacity(0.0);

            let scale_anim =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("transform")));
            unsafe {
                let v0 = objc2_foundation::NSValue::valueWithCATransform3D(t_from);
                let v1 = objc2_foundation::NSValue::valueWithCATransform3D(t_to);
                scale_anim.setFromValue(Some(v0.as_ref()));
                scale_anim.setToValue(Some(v1.as_ref()));
            }
            scale_anim.setDuration(dur);
            scale_anim.setTimingFunction(Some(&timing));
            layer.addAnimation_forKey(
                scale_anim.as_ref(),
                Some(&NSString::from_str("pano.hud.exit.scale")),
            );

            let op_anim =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
            let o0 = objc2_foundation::NSNumber::new_f32(1.0);
            let o1 = objc2_foundation::NSNumber::new_f32(0.0);
            unsafe {
                op_anim.setFromValue(Some(o0.as_ref()));
                op_anim.setToValue(Some(o1.as_ref()));
            }
            op_anim.setDuration(dur);
            op_anim.setTimingFunction(Some(&timing));
            layer.addAnimation_forKey(
                op_anim.as_ref(),
                Some(&NSString::from_str("pano.hud.exit.opacity")),
            );
            CATransaction::commit();

            let win = self.ivars().window.clone();
            let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
                win.orderOut(None);
            });
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(dur + 0.02, false, &block)
            };
            unsafe {
                NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            }
        } else {
            self.ivars().window.orderOut(None);
        }
    }

    fn close_immediately(&self) {
        *self.ivars().on_cancel.borrow_mut() = None;
        self.ivars()
            .icon_layer
            .removeAnimationForKey(&NSString::from_str("pano.hud.breathe"));
        unsafe {
            self.ivars().progress_bar.stopAnimation(None);
        }
        self.ivars().window.orderOut(None);
    }
}

struct DownloadDelegateIvars {
    expected_total: AtomicU64,
    buffer: Mutex<Vec<u8>>,
    failure_msg: Mutex<Option<String>>,
    cancelled: Arc<AtomicBool>,
    on_complete: Mutex<Option<DownloadCompleteCallback>>,
}

define_class!(
    /// Thread-safe `NSURLSessionDataDelegate` running on `NSURLSession`'s background serial queue:
    /// accumulates chunks off the main thread, enforces `MAX_UPDATE_ARCHIVE_BYTES` mid-stream,
    /// dispatches real-time byte progress to the HUD card, and supports instant cancellation.
    #[unsafe(super(NSObject))]
    #[thread_kind = AnyThread]
    #[ivars = DownloadDelegateIvars]
    struct UpdateDownloadDelegate;

    unsafe impl NSObjectProtocol for UpdateDownloadDelegate {}

    unsafe impl NSURLSessionDelegate for UpdateDownloadDelegate {}

    unsafe impl NSURLSessionTaskDelegate for UpdateDownloadDelegate {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn url_session_task_did_complete(
            &self,
            session: &NSURLSession,
            _task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            // Release the delegate retain cycle immediately upon task completion.
            session.finishTasksAndInvalidate();

            let outcome = if self.ivars().cancelled.load(Ordering::SeqCst) {
                DownloadOutcome::Cancelled
            } else if let Some(msg) = self
                .ivars()
                .failure_msg
                .lock()
                .ok()
                .and_then(|mut g| g.take())
            {
                DownloadOutcome::Err(msg)
            } else if let Some(err) = error {
                if err.code() == -999 {
                    DownloadOutcome::Cancelled
                } else {
                    DownloadOutcome::Err(err.localizedDescription().to_string())
                }
            } else {
                let bytes = self
                    .ivars()
                    .buffer
                    .lock()
                    .map(|mut g| std::mem::take(&mut *g))
                    .unwrap_or_default();
                if bytes.is_empty() {
                    DownloadOutcome::Err("服务端返回了空数据".to_string())
                } else {
                    DownloadOutcome::Ok(bytes)
                }
            };

            if let Some(cb) = self
                .ivars()
                .on_complete
                .lock()
                .ok()
                .and_then(|mut g| g.take())
            {
                cb(outcome);
            }
        }
    }

    unsafe impl NSURLSessionDataDelegate for UpdateDownloadDelegate {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn url_session_data_task_did_receive_response(
            &self,
            _session: &NSURLSession,
            _data_task: &NSURLSessionDataTask,
            response: &NSURLResponse,
            completion_handler: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            if let Some(http) = response.downcast_ref::<NSHTTPURLResponse>() {
                let status = http.statusCode();
                if status != 200 {
                    if let Ok(mut g) = self.ivars().failure_msg.lock() {
                        *g = Some(format!("HTTP 状态码 {status}"));
                    }
                    completion_handler.call((NSURLSessionResponseDisposition::Cancel,));
                    return;
                }
                let content_len = response.expectedContentLength();
                if content_len > 0 {
                    let len_u64 = content_len as u64;
                    if len_u64 as usize > MAX_UPDATE_ARCHIVE_BYTES {
                        if let Ok(mut g) = self.ivars().failure_msg.lock() {
                            *g = Some("响应体积超过安全上限".to_string());
                        }
                        completion_handler.call((NSURLSessionResponseDisposition::Cancel,));
                        return;
                    }
                    self.ivars().expected_total.store(len_u64, Ordering::SeqCst);
                }
                let total = self.ivars().expected_total.load(Ordering::SeqCst);
                let cancelled = Arc::clone(&self.ivars().cancelled);
                run_on_main_thread(move || {
                    if !cancelled.load(Ordering::SeqCst) {
                        update_active_download_progress(0, total);
                    }
                });
                completion_handler.call((NSURLSessionResponseDisposition::Allow,));
            } else {
                if let Ok(mut g) = self.ivars().failure_msg.lock() {
                    *g = Some("未收到有效的 HTTP 响应".to_string());
                }
                completion_handler.call((NSURLSessionResponseDisposition::Cancel,));
            }
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn url_session_data_task_did_receive_data(
            &self,
            _session: &NSURLSession,
            data_task: &NSURLSessionDataTask,
            data: &NSData,
        ) {
            if self.ivars().cancelled.load(Ordering::SeqCst)
                || self
                    .ivars()
                    .failure_msg
                    .lock()
                    .ok()
                    .is_some_and(|g| g.is_some())
            {
                return;
            }
            let chunk = data.to_vec();
            let new_len = {
                let Ok(mut buf) = self.ivars().buffer.lock() else {
                    return;
                };
                if buf.len().saturating_add(chunk.len()) > MAX_UPDATE_ARCHIVE_BYTES {
                    if let Ok(mut g) = self.ivars().failure_msg.lock() {
                        *g = Some("响应体积超过安全上限".to_string());
                    }
                    data_task.cancel();
                    return;
                }
                buf.extend_from_slice(&chunk);
                buf.len() as u64
            };
            let total = self.ivars().expected_total.load(Ordering::SeqCst);
            let cancelled = Arc::clone(&self.ivars().cancelled);
            run_on_main_thread(move || {
                if !cancelled.load(Ordering::SeqCst) {
                    update_active_download_progress(new_len, total);
                }
            });
        }
    }
);

impl UpdateDownloadDelegate {
    fn new(
        expected_total: u64,
        cancelled: Arc<AtomicBool>,
        on_complete: impl FnOnce(DownloadOutcome) + Send + 'static,
    ) -> Retained<Self> {
        let initial_cap = (expected_total as usize).min(MAX_UPDATE_ARCHIVE_BYTES);
        let this = Self::alloc().set_ivars(DownloadDelegateIvars {
            expected_total: AtomicU64::new(expected_total),
            buffer: Mutex::new(Vec::with_capacity(initial_cap)),
            failure_msg: Mutex::new(None),
            cancelled,
            on_complete: Mutex::new(Some(Box::new(on_complete))),
        });
        unsafe { msg_send![super(this), init] }
    }
}

fn download_and_apply_update(
    manifest: UpdateManifest,
    target_app: PathBuf,
    mtm: MainThreadMarker,
) {
    UPDATE_APPLYING.store(true, Ordering::SeqCst);

    let ns_url_str = NSString::from_str(&manifest.url);
    let Some(url) = NSURL::URLWithString(&ns_url_str) else {
        UPDATE_APPLYING.store(false, Ordering::SeqCst);
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        let lang = i18n::active_lang();
        show_error_with_releases_button(
            lang.pick("自动更新失败", "Update Failed"),
            lang.pick("无效的更新地址", "Invalid update URL."),
            mtm,
        );
        return;
    };

    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        60.0,
    );

    let cancelled_flag = Arc::new(AtomicBool::new(false));
    let session_slot: Rc<RefCell<Option<Retained<NSURLSession>>>> = Rc::new(RefCell::new(None));

    let cancel_session = Rc::clone(&session_slot);
    let cancel_flag_ui = Arc::clone(&cancelled_flag);
    let lang = i18n::active_lang();
    let hud_title = match lang {
        Lang::Zh => format!("正在更新 Pano v{}", manifest.version),
        Lang::En => format!("Updating Pano to v{}", manifest.version),
    };
    let progress_ctrl = UpdateProgressController::new(
        &hud_title,
        lang.pick("正在连接更新服务器…", "Connecting to update server…"),
        move || {
            cancel_flag_ui.store(true, Ordering::SeqCst);
            if let Some(s) = cancel_session.borrow_mut().take() {
                s.invalidateAndCancel();
            }
            close_active_progress();
            UPDATE_APPLYING.store(false, Ordering::SeqCst);
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        },
        mtm,
    );
    progress_ctrl.show(mtm);
    ACTIVE_PROGRESS.with(|slot| {
        if let Some(prev) = slot.borrow_mut().replace(progress_ctrl) {
            prev.close_immediately();
        }
    });

    let delegate = UpdateDownloadDelegate::new(
        manifest.size,
        Arc::clone(&cancelled_flag),
        move |outcome| match outcome {
            DownloadOutcome::Cancelled => {
                run_on_main_thread(|| {
                    close_active_progress();
                    UPDATE_APPLYING.store(false, Ordering::SeqCst);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                });
            }
            DownloadOutcome::Err(err) => {
                run_on_main_thread(move || {
                    close_active_progress();
                    UPDATE_APPLYING.store(false, Ordering::SeqCst);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    if let Some(mtm) = MainThreadMarker::new() {
                        let lang = i18n::active_lang();
                        let body = match lang {
                            Lang::Zh => format!("下载更新包失败：{err}"),
                            Lang::En => format!("Download failed: {err}"),
                        };
                        show_error_with_releases_button(
                            lang.pick("自动更新失败", "Update Failed"),
                            &body,
                            mtm,
                        );
                    }
                });
            }
            DownloadOutcome::Ok(zip_bytes) => {
                run_on_main_thread(|| {
                    update_active_progress_stage(
                        i18n::t(
                            "正在校验 Ed25519 数字签名与 SHA-256…",
                            "Verifying Ed25519 signature & SHA-256…",
                        ),
                        false,
                    );
                });
                let staged = stage_verified_update(&zip_bytes, &manifest, &target_app);
                run_on_main_thread(move || {
                    let Some(mtm) = MainThreadMarker::new() else {
                        close_active_progress();
                        UPDATE_APPLYING.store(false, Ordering::SeqCst);
                        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                        return;
                    };

                    match staged {
                        Err(err) => {
                            close_active_progress();
                            UPDATE_APPLYING.store(false, Ordering::SeqCst);
                            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            show_error_with_releases_button(
                                i18n::t("自动更新失败", "Update Failed"),
                                &err,
                                mtm,
                            );
                        }
                        Ok(plan) => {
                            update_active_progress_stage(
                                i18n::t("正在替换并重启 Pano…", "Replacing & restarting Pano…"),
                                false,
                            );
                            match spawn_atomic_swap_helper(&plan) {
                                Ok(()) => {
                                    close_active_progress_immediately();
                                    // Terminate cleanly (exit code 0 -> LaunchAgent SuccessfulExit=false won't interfere)
                                    // so the detached helper performs the atomic APFS swap & relaunch.
                                    NSApplication::sharedApplication(mtm).terminate(None);
                                }
                                Err(err) => {
                                    cleanup_staged_plan(&plan);
                                    close_active_progress();
                                    UPDATE_APPLYING.store(false, Ordering::SeqCst);
                                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                    show_error_with_releases_button(
                                        i18n::t("启动更新器失败", "Failed to Launch Updater"),
                                        &err,
                                        mtm,
                                    );
                                }
                            }
                        }
                    }
                });
            }
        },
    );

    let config = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let proto: &ProtocolObject<dyn NSURLSessionDelegate> = ProtocolObject::from_ref(&*delegate);
    let session = unsafe {
        NSURLSession::sessionWithConfiguration_delegate_delegateQueue(&config, Some(proto), None)
    };
    let task = session.dataTaskWithRequest(&request);
    *session_slot.borrow_mut() = Some(session);
    task.resume();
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

    run_on_main_thread(|| {
        update_active_progress_stage(
            i18n::t("正在解压并校验应用签名…", "Extracting & verifying code signature…"),
            false,
        );
    });

    let parent_dir = target_app
        .parent()
        .ok_or_else(|| "无法确定 Pano.app 所在目录".to_string())?;
    let pid = std::process::id();
    let ts = unix_now_secs() as u64;
    let temp_dir = std::env::temp_dir().join(format!("pano-update-{pid}-{ts}"));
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

    let unpacked_app = unpack_dir.join("Pano.app");
    if !unpacked_app.join("Contents/MacOS/pano").is_file() {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err("更新包内未找到有效的 Pano.app 可执行文件".to_string());
    }

    // Validate bundle identifier & version via native NSBundle
    let ns_path = NSString::from_str(&unpacked_app.to_string_lossy());
    let Some(new_bundle) = NSBundle::bundleWithPath(&ns_path) else {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err("无法读取新版 Pano.app 的 Bundle 元数据".to_string());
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

    run_on_main_thread(|| {
        update_active_progress_stage(
            i18n::t("正在准备原子替换并重启…", "Preparing atomic swap & restart…"),
            false,
        );
    });

    // Stage into a hidden sibling inside target_app.parent() BEFORE terminating Pano,
    // ensuring we have real write permission & disk space and making the post-exit swap atomic.
    let staged_sibling_app = parent_dir.join(format!(".Pano.app.update-{pid}-{ts}"));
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
/// to wait for the current PID to exit, perform an atomic same-volume APFS swap with rollback,
/// clean up temporary artifacts, and relaunch Pano.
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

backup="${target_app}.pano-backup.$$"
rm -rf "$backup"

if mv "$target_app" "$backup"; then
    if mv "$staged_app" "$target_app"; then
        rm -rf "$backup" "$temp_dir"
        /usr/bin/open -n "$target_app"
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
        .arg("pano-updater")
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

/// Performs an async HTTP GET via native macOS `NSURLSession` (respects system proxies & TLS)
/// for lightweight JSON manifest fetches, returning the active task so callers can cancel it.
fn fetch_url_bytes(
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

fn show_info_sheet(title: &str, body: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    let ok_btn = alert.addButtonWithTitle(&NSString::from_str(i18n::t("好", "OK")));
    ok_btn.setKeyEquivalent(&NSString::from_str("\r"));
    let _ = present_sheet_alert(alert, mtm, |_resp, _mtm| {});
}

fn show_error_with_releases_button(title: &str, body: &str, mtm: MainThreadMarker) {
    let lang = i18n::active_lang();
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(
        lang.pick("前往发布页", "Open Releases"),
    ));
    let close_btn = alert.addButtonWithTitle(&NSString::from_str(lang.pick("关闭", "Close")));
    close_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    let _ = present_sheet_alert(alert, mtm, |resp, _mtm| {
        if resp == NSAlertFirstButtonReturn {
            open_external_url(RELEASES_PAGE_URL);
        }
    });
}
