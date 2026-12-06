use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication,
    NSModalResponse, NSWindow,
};
use objc2_foundation::{
    NSBundle, NSData, NSError, NSHTTPURLResponse, NSOperationQueue, NSString, NSURL, NSURLRequest,
    NSURLRequestCachePolicy, NSURLResponse, NSURLSession, NSUserDefaults,
};

use crate::core::updater::{
    EXPECTED_BUNDLE_ID, HOMEBREW_UPGRADE_CMD, InstallOrigin, LATEST_MANIFEST_URL,
    MAX_UPDATE_ARCHIVE_BYTES, RELEASES_PAGE_URL, UPDATE_PUBLIC_KEY_HEX, UpdateCheckOutcome,
    UpdateManifest, cleanup_orphaned_staged_updates, current_release_arch, detect_install_origin,
    evaluate_manifest_json, verify_archive_bytes, verify_manifest_with_pubkey,
};
use crate::ui::{copy_text_to_pasteboard, open_external_url};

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

struct UpdatePresenter {
    prepare_sheet_host: SheetHostProvider,
    set_modal_open: ModalGuardSetter,
}

thread_local! {
    /// Main-thread presenter hooks registered once by `PanoAppDelegate` so every update dialog
    /// renders as a non-blocking native Sheet above Pano's level-19/28 windows (zero `runModal()`).
    static PRESENTER: RefCell<Option<UpdatePresenter>> = const { RefCell::new(None) };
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
            show_info_sheet(
                "正在检查或下载更新",
                "已有更新任务正在进行中，请稍候片刻。",
                mtm,
            );
        }
        return;
    }

    let (current_version, current_build, bundle_path) = current_bundle_info();
    // Opportunistically reap any orphaned `.Pano.app.update-*` / temp dirs from prior crash or power loss.
    cleanup_orphaned_staged_updates(&bundle_path);
    fetch_url_bytes(LATEST_MANIFEST_URL, 12.0, move |result| {
        run_on_main_thread(move || {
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
                                show_info_sheet(
                                    "当前已是最新版本",
                                    &format!("Pano v{current_version} 已经是最新版本。"),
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
        "发现新版本 Pano v{}",
        manifest.version
    )));

    match origin {
        InstallOrigin::StandaloneWritable => {
            alert.setInformativeText(&NSString::from_str(&format!(
                "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n应用内升级将自动完成 Ed25519 数字签名与 SHA-256 校验，并在替换完成后自动重启 Pano。",
                manifest.version
            )));
            alert.addButtonWithTitle(&NSString::from_str("立即更新并重启"));
            alert.addButtonWithTitle(&NSString::from_str("前往发布页"));
            let later_btn = alert.addButtonWithTitle(&NSString::from_str("稍后"));
            later_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));

            let shown = present_sheet_alert(alert, mtm, move |resp, _mtm| {
                if resp == NSAlertFirstButtonReturn {
                    download_and_apply_update(manifest, bundle_path);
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
            alert.setInformativeText(&NSString::from_str(&format!(
                "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n检测到你通过 Homebrew 安装了 Pano。推荐使用 Homebrew 升级以保持版本记录同步；也可以直接执行应用内一键替换升级。",
                manifest.version
            )));
            alert.addButtonWithTitle(&NSString::from_str("复制 Homebrew 升级命令"));
            alert.addButtonWithTitle(&NSString::from_str("直接应用内更新"));
            let later_btn = alert.addButtonWithTitle(&NSString::from_str("稍后"));
            later_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));

            let shown = present_sheet_alert(alert, mtm, move |resp, mtm| {
                if resp == NSAlertFirstButtonReturn {
                    let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    show_info_sheet(
                        "已复制升级命令",
                        &format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
                        mtm,
                    );
                } else if resp == NSAlertSecondButtonReturn {
                    download_and_apply_update(manifest, bundle_path);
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
                "当前处于开发运行环境，无法直接覆盖安装包。"
            } else {
                "当前 Pano 位于只读目录或无写权限位置，无法直接原地替换。"
            };
            alert.setInformativeText(&NSString::from_str(&format!(
                "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n{reason}",
                manifest.version
            )));
            alert.addButtonWithTitle(&NSString::from_str("前往发布页"));
            alert.addButtonWithTitle(&NSString::from_str("复制 Homebrew 升级命令"));
            let later_btn = alert.addButtonWithTitle(&NSString::from_str("稍后"));
            later_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));

            let shown = present_sheet_alert(alert, mtm, move |resp, mtm| {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                if resp == NSAlertFirstButtonReturn {
                    open_external_url(RELEASES_PAGE_URL);
                } else if resp == NSAlertSecondButtonReturn {
                    let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                    show_info_sheet(
                        "已复制升级命令",
                        &format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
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

fn download_and_apply_update(manifest: UpdateManifest, target_app: PathBuf) {
    UPDATE_APPLYING.store(true, Ordering::SeqCst);
    let url = manifest.url.clone();
    fetch_url_bytes(&url, 60.0, move |result| {
        let staged = match result {
            Err(err) => Err(format!("下载更新包失败：{err}")),
            Ok(zip_bytes) => stage_verified_update(&zip_bytes, &manifest, &target_app),
        };

        run_on_main_thread(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                UPDATE_APPLYING.store(false, Ordering::SeqCst);
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                return;
            };

            match staged {
                Err(err) => {
                    UPDATE_APPLYING.store(false, Ordering::SeqCst);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    show_error_with_releases_button("自动更新失败", &err, mtm);
                }
                Ok(plan) => match spawn_atomic_swap_helper(&plan) {
                    Ok(()) => {
                        // Terminate cleanly (exit code 0 -> LaunchAgent SuccessfulExit=false won't interfere)
                        // so the detached helper performs the atomic APFS swap & relaunch.
                        NSApplication::sharedApplication(mtm).terminate(None);
                    }
                    Err(err) => {
                        cleanup_staged_plan(&plan);
                        UPDATE_APPLYING.store(false, Ordering::SeqCst);
                        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                        show_error_with_releases_button("启动更新器失败", &err, mtm);
                    }
                },
            }
        });
    });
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

/// Performs an async HTTP GET via native macOS `NSURLSession` (respects system proxies & TLS).
fn fetch_url_bytes(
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

fn show_info_sheet(title: &str, body: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    let ok_btn = alert.addButtonWithTitle(&NSString::from_str("好"));
    ok_btn.setKeyEquivalent(&NSString::from_str("\r"));
    let _ = present_sheet_alert(alert, mtm, |_resp, _mtm| {});
}

fn show_error_with_releases_button(title: &str, body: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str("前往发布页"));
    let close_btn = alert.addButtonWithTitle(&NSString::from_str("关闭"));
    close_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    let _ = present_sheet_alert(alert, mtm, |resp, _mtm| {
        if resp == NSAlertFirstButtonReturn {
            open_external_url(RELEASES_PAGE_URL);
        }
    });
}
