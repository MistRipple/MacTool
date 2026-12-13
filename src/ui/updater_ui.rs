use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication,
    NSBackingStoreType, NSButton, NSColor, NSControlSize, NSFont, NSFontWeightRegular,
    NSFontWeightSemibold, NSProgressIndicator, NSProgressIndicatorStyle, NSScreen, NSTextAlignment,
    NSTextField, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSBundle, NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSTimer,
    NSURL, NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask,
    NSURLSessionDelegate, NSURLSessionResponseDisposition, NSURLSessionTask,
    NSURLSessionTaskDelegate, NSUserDefaults,
};

use crate::core::i18n::Lang;
use crate::core::model::format_byte_size;
use crate::core::updater::{
    HOMEBREW_UPGRADE_CMD, InstallOrigin, LATEST_MANIFEST_URL, MAX_UPDATE_ARCHIVE_BYTES,
    RELEASES_PAGE_URL, UPDATE_PUBLIC_KEY_HEX, UpdateCheckOutcome, UpdateManifest,
    current_release_arch, detect_install_origin, evaluate_manifest_json_in,
};
use crate::platform::pasteboard::{open_external_url, write_plain_text_to_pasteboard};
use crate::ui::glass::activate_reko_app;

const PREF_AUTO_CHECK_UPDATES: &str = "autoCheckUpdates";
const PREF_LAST_UPDATE_CHECK_TS: &str = "lastUpdateCheckTimestamp";
const AUTO_CHECK_INTERVAL_SECS: f64 = 24.0 * 3600.0;

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static UPDATE_IN_ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_update_language(lang: Lang) {
    UPDATE_IN_ENGLISH.store(lang == Lang::En, Ordering::Relaxed);
}

fn update_language() -> Lang {
    if UPDATE_IN_ENGLISH.load(Ordering::Relaxed) {
        Lang::En
    } else {
        Lang::Zh
    }
}

fn text(zh: &'static str, en: &'static str) -> &'static str {
    update_language().t(zh, en)
}

thread_local! {
    static AUTO_CHECK_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    static ACTIVE_PROGRESS: RefCell<Option<Retained<RekoUpdateProgressController>>> =
        const { RefCell::new(None) };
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
    maybe_schedule_daily_auto_check();
}

fn remaining_auto_check_delay(last: f64, now: f64) -> f64 {
    if last > 0.0 && last <= now {
        (AUTO_CHECK_INTERVAL_SECS - (now - last)).max(0.0)
    } else {
        0.0
    }
}

fn auto_check_delay() -> f64 {
    let key = NSString::from_str(PREF_LAST_UPDATE_CHECK_TS);
    let last = NSUserDefaults::standardUserDefaults().doubleForKey(&key);
    remaining_auto_check_delay(last, unix_now_secs())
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
    AUTO_CHECK_TIMER.with(|timer| {
        if let Some(previous) = timer.borrow_mut().take() {
            previous.invalidate();
        }
        if !load_auto_check_pref() {
            return;
        }
        let retry_delay = if UPDATE_IN_PROGRESS.load(Ordering::SeqCst) {
            60.0
        } else {
            4.0
        };
        let delay = auto_check_delay().max(retry_delay);
        let callback = RcBlock::new(|_: NonNull<NSTimer>| {
            if load_auto_check_pref() && auto_check_delay() <= 0.0 {
                start_update_check(false);
            }
            maybe_schedule_daily_auto_check();
        });
        let next = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(delay, false, &callback)
        };
        *timer.borrow_mut() = Some(next);
    });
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
    let (current_version, current_build, bundle_path) = current_bundle_info();

    let cancelled = if interactive && let Some(mtm) = MainThreadMarker::new() {
        let ctrl = RekoUpdateProgressController::new(
            text("检查更新", "Check for Updates"),
            text("正在检查 Reko 更新…", "Checking for Reko updates…"),
            &format!(
                "Reko v{current_version} · {}",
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
    let task_opt = fetch_manifest_bytes(LATEST_MANIFEST_URL, 12.0, move |result| {
        DispatchQueue::main().exec_async(move || {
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
                                text("无法获取版本清单。", "Couldn’t fetch the update manifest.")
                            ),
                            true,
                            mtm,
                        );
                    }
                }
                Ok(bytes) => {
                    match evaluate_manifest_json_in(
                        &bytes,
                        &current_version,
                        current_build,
                        UPDATE_PUBLIC_KEY_HEX,
                        current_release_arch(),
                        update_language(),
                    ) {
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
                            if interactive {
                                show_info_alert(
                                    text("当前已是最新版本", "Reko Is Up to Date"),
                                    &format!("Reko v{current_version} (Build {current_build})"),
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
    let origin = detect_install_origin(&bundle_path);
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
        "{} · Reko v{}",
        text("发现新版本", "Update Available"),
        manifest.version
    )));

    let guidance = match origin {
        InstallOrigin::StandaloneWritable => text(
            "应用内升级将验证 Ed25519 签名与 SHA-256，并在替换完成后自动重启 Reko。",
            "Reko will verify the Ed25519 signature and SHA-256 digest, install the update and restart.",
        ),
        InstallOrigin::Homebrew => text(
            "检测到通过 Homebrew Cask 安装，推荐使用 Homebrew 升级以保持记录一致。",
            "Homebrew manages this installation. Use Homebrew to keep its records in sync.",
        ),
        InstallOrigin::ReadOnly | InstallOrigin::Development => text(
            "当前运行位置不可原地覆盖，请通过发布页或 Homebrew 更新。",
            "Reko can’t update in this location. Download the latest release or use Homebrew.",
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
                    open_external_url(RELEASES_PAGE_URL);
                }
            }
        }
        InstallOrigin::Homebrew => {
            alert.addButtonWithTitle(&NSString::from_str(text(
                "复制 Homebrew 升级命令",
                "Copy Homebrew Upgrade Command",
            )));
            alert.addButtonWithTitle(&NSString::from_str(text(
                "直接应用内更新",
                "Update in Reko",
            )));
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
                open_external_url(RELEASES_PAGE_URL);
            } else if resp == NSAlertSecondButtonReturn {
                copy_upgrade_command(mtm);
            }
        }
    }
}

fn copy_upgrade_command(mtm: MainThreadMarker) {
    if write_plain_text_to_pasteboard(HOMEBREW_UPGRADE_CMD).is_ok() {
        show_info_alert(
            text("已复制升级命令", "Upgrade Command Copied"),
            &format!(
                "{}\n\n{HOMEBREW_UPGRADE_CMD}",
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
            HOMEBREW_UPGRADE_CMD,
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
    active_session: RefCell<Option<Retained<NSURLSession>>>,
    manifest_task: RefCell<Option<Retained<NSURLSessionDataTask>>>,
    cancelled: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ProgressIvars]
    struct RekoUpdateProgressController;

    unsafe impl NSObjectProtocol for RekoUpdateProgressController {}

    impl RekoUpdateProgressController {
        #[unsafe(method(rekoCancelUpdate:))]
        fn act_cancel(&self, _sender: Option<&AnyObject>) {
            self.ivars().cancelled.store(true, Ordering::SeqCst);
            if let Some(t) = self.ivars().manifest_task.borrow_mut().take() {
                t.cancel();
            }
            if let Some(s) = self.ivars().active_session.borrow_mut().take() {
                s.invalidateAndCancel();
            }
            // The completion callback releases the in-flight check after cancellation.
            close_progress_window();
        }
    }
);

impl RekoUpdateProgressController {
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
            active_session: RefCell::new(None),
            manifest_task: RefCell::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        unsafe {
            ctrl.ivars().action_button.setTarget(Some(&ctrl));
            ctrl.ivars()
                .action_button
                .setAction(Some(sel!(rekoCancelUpdate:)));
        }
        activate_reko_app(mtm);
        ctrl.ivars().window.orderFrontRegardless();
        ctrl.ivars().window.makeKeyAndOrderFront(None);
        ctrl
    }

    fn cancelled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ivars().cancelled)
    }

    fn set_manifest_task(&self, task: Retained<NSURLSessionDataTask>) {
        *self.ivars().manifest_task.borrow_mut() = Some(task);
    }

    fn set_session(&self, session: Retained<NSURLSession>) {
        *self.ivars().active_session.borrow_mut() = Some(session);
    }

    fn update_download_progress(&self, received: u64, total: u64) {
        if total > 0 {
            let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
            self.ivars().progress_bar.setIndeterminate(false);
            self.ivars().progress_bar.setDoubleValue(pct);
            let txt = format!(
                "{} {} / {} ({:.0}%)",
                text("已下载", "Downloaded"),
                format_byte_size(received as i64),
                format_byte_size(total as i64),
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

fn fetch_manifest_bytes(
    url_str: &str,
    timeout_secs: f64,
    on_done: impl FnOnce(Result<Vec<u8>, String>) + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url_str)) else {
        on_done(Err(
            text("更新清单地址无效", "Invalid update manifest URL").to_string()
        ));
        return None;
    };
    let req = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &ns_url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        timeout_secs,
    );
    let config = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let session = NSURLSession::sessionWithConfiguration(&config);
    let cb_cell = Mutex::new(Some(
        Box::new(on_done) as Box<dyn FnOnce(Result<Vec<u8>, String>)>
    ));
    let sess_ref = session.clone();

    let block = RcBlock::new(
        move |data: *mut NSData, resp: *mut NSURLResponse, err: *mut NSError| {
            sess_ref.finishTasksAndInvalidate();
            let res = if !err.is_null() {
                Err(unsafe { (*err).localizedDescription().to_string() })
            } else if !resp.is_null() {
                let status = unsafe {
                    if let Ok(http) = (&*resp).downcast_ref::<NSHTTPURLResponse>().ok_or(()) {
                        http.statusCode()
                    } else {
                        200
                    }
                };
                if !(200..300).contains(&status) {
                    Err(format!("HTTP {status}"))
                } else if !data.is_null() {
                    Ok(unsafe { (*data).to_vec() })
                } else {
                    Err(text("空响应", "The server returned an empty response.").to_string())
                }
            } else {
                Err(text("无服务器响应", "The server did not respond.").to_string())
            };
            if let Ok(mut guard) = cb_cell.lock()
                && let Some(cb) = guard.take()
            {
                cb(res);
            }
        },
    );

    let task = unsafe { session.dataTaskWithRequest_completionHandler(&req, &block) };
    task.resume();
    Some(task)
}

type DownloadCompleteCb = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

struct DownloadDelegateIvars {
    expected_total: u64,
    buffer: Mutex<Vec<u8>>,
    cancelled: Arc<AtomicBool>,
    on_complete: Mutex<Option<DownloadCompleteCb>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = DownloadDelegateIvars]
    struct RekoDownloadDelegate;

    unsafe impl NSObjectProtocol for RekoDownloadDelegate {}
    unsafe impl NSURLSessionDelegate for RekoDownloadDelegate {}

    unsafe impl NSURLSessionDataDelegate for RekoDownloadDelegate {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn did_receive_response(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionDataTask,
            response: &NSURLResponse,
            completion: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            let ok_status = response
                .downcast_ref::<NSHTTPURLResponse>()
                .map(|r| (200..300).contains(&r.statusCode()))
                .unwrap_or(true);
            if ok_status && !self.ivars().cancelled.load(Ordering::SeqCst) {
                completion.call((NSURLSessionResponseDisposition::Allow,));
            } else {
                completion.call((NSURLSessionResponseDisposition::Cancel,));
            }
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn did_receive_data(
            &self,
            _session: &NSURLSession,
            task: &NSURLSessionDataTask,
            data: &NSData,
        ) {
            if self.ivars().cancelled.load(Ordering::SeqCst) {
                task.cancel();
                return;
            }
            let received = if let Ok(mut buf) = self.ivars().buffer.lock() {
                let next = buf.len().saturating_add(data.len());
                if next > MAX_UPDATE_ARCHIVE_BYTES || next as u64 > self.ivars().expected_total {
                    task.cancel();
                    return;
                }
                buf.extend_from_slice(&data.to_vec());
                buf.len() as u64
            } else {
                return;
            };
            let total = self.ivars().expected_total;
            DispatchQueue::main().exec_async(move || {
                ACTIVE_PROGRESS.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.update_download_progress(received, total);
                    }
                });
            });
        }
    }

    unsafe impl NSURLSessionTaskDelegate for RekoDownloadDelegate {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn did_complete(
            &self,
            session: &NSURLSession,
            _task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            session.finishTasksAndInvalidate();
            let res = if self.ivars().cancelled.load(Ordering::SeqCst) {
                Err(text("已取消下载", "Download canceled.").to_string())
            } else if let Some(err) = error {
                Err(err.localizedDescription().to_string())
            } else if let Ok(mut buf) = self.ivars().buffer.lock() {
                Ok(std::mem::take(&mut *buf))
            } else {
                Err(text("读取下载缓存失败", "Couldn’t read the download buffer.").to_string())
            };

            if let Ok(mut guard) = self.ivars().on_complete.lock()
                && let Some(cb) = guard.take()
            {
                cb(res);
            }
        }
    }
);

fn download_and_apply_update(
    manifest: UpdateManifest,
    bundle_path: PathBuf,
    mtm: MainThreadMarker,
) {
    let ctrl = RekoUpdateProgressController::new(
        text("正在更新 Reko", "Updating Reko"),
        &format!(
            "{} Reko v{}…",
            text("正在下载", "Downloading"),
            manifest.version
        ),
        &format!(
            "{} {}",
            text("总计", "Total"),
            format_byte_size(manifest.size as i64)
        ),
        mtm,
    );
    let cancelled = ctrl.cancelled_flag();
    ACTIVE_PROGRESS.with(|cell| {
        if let Some(old) = cell.borrow_mut().replace(ctrl) {
            old.close();
        }
    });

    let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(&manifest.url)) else {
        close_progress_window();
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        return;
    };

    let manifest_clone = manifest.clone();
    let cancel_cb = Arc::clone(&cancelled);
    let del_alloc = RekoDownloadDelegate::alloc().set_ivars(DownloadDelegateIvars {
        expected_total: manifest.size,
        buffer: Mutex::new(Vec::with_capacity(
            manifest.size.min(8 * 1024 * 1024) as usize
        )),
        cancelled: Arc::clone(&cancelled),
        on_complete: Mutex::new(Some(Box::new(move |res| {
            DispatchQueue::main().exec_async(move || {
                if cancel_cb.load(Ordering::SeqCst) {
                    close_progress_window();
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    return;
                }
                match res {
                    Err(e) => {
                        close_progress_window();
                        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                        if let Some(m) = MainThreadMarker::new() {
                            show_error_alert(text("下载更新失败", "Download Failed"), &e, true, m);
                        }
                    }
                    Ok(bytes) => {
                        ACTIVE_PROGRESS.with(|c| {
                            if let Some(ref ctrl) = *c.borrow() {
                                ctrl.set_stage(
                                    text("正在校验签名与安装…", "Verifying the update…"),
                                    text("验证 SHA-256 与包签名，即将重启", "Checking the SHA-256 digest and code signature before restarting."),
                                );
                            }
                        });
                        std::thread::spawn(move || {
                            let stage_res =
                                mistkit::update::prepare(&bundle_path,&bytes,&manifest_clone.to_pretty_json()).and_then(|plan|plan.commit(&[]));
                            DispatchQueue::main().exec_async(move || match stage_res {
                                Ok(()) => {
                                    if let Some(m) = MainThreadMarker::new() {
                                        NSApplication::sharedApplication(m).terminate(None);
                                    }
                                }
                                Err(err) => {
                                    close_progress_window();
                                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                    if let Some(m) = MainThreadMarker::new() {
                                        show_error_alert(text("安装更新失败", "Installation Failed"), &err, true, m);
                                    }
                                }
                            });
                        });
                    }
                }
            });
        }))),
    });
    let delegate: Retained<RekoDownloadDelegate> = unsafe { msg_send![super(del_alloc), init] };

    let config = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let session = unsafe {
        NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
            &config,
            Some(ProtocolObject::from_ref(&*delegate)),
            None,
        )
    };
    ACTIVE_PROGRESS.with(|cell| {
        if let Some(ref ctrl) = *cell.borrow() {
            ctrl.set_session(session.clone());
        }
    });

    let req = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &ns_url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        60.0,
    );
    let task = session.dataTaskWithRequest(&req);
    task.resume();
}

pub(super) fn show_info_alert(title: &str, body: &str, mtm: MainThreadMarker) {
    activate_reko_app(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(text("好", "OK")));
    let _ = alert.runModal();
}

fn show_error_alert(title: &str, body: &str, with_releases: bool, mtm: MainThreadMarker) {
    activate_reko_app(mtm);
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
        open_external_url(RELEASES_PAGE_URL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_checks_observe_the_last_attempt_and_clock_changes() {
        let now = 2.0 * AUTO_CHECK_INTERVAL_SECS;
        assert_eq!(remaining_auto_check_delay(0.0, now), 0.0);
        assert_eq!(
            remaining_auto_check_delay(now, now),
            AUTO_CHECK_INTERVAL_SECS
        );
        assert_eq!(remaining_auto_check_delay(now + 1.0, now), 0.0);
        assert_eq!(
            remaining_auto_check_delay(now - AUTO_CHECK_INTERVAL_SECS, now),
            0.0
        );
        assert_eq!(
            remaining_auto_check_delay(now - AUTO_CHECK_INTERVAL_SECS + 1.0, now),
            1.0
        );
    }
}
