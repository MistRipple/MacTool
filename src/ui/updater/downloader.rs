use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, define_class, msg_send};
use objc2_app_kit::NSApplication;
use objc2_foundation::{
    NSBundle, NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL,
    NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask,
    NSURLSessionDelegate, NSURLSessionResponseDisposition, NSURLSessionTask,
    NSURLSessionTaskDelegate,
};

use crate::core::i18n::{Lang, current_lang, tr};
use crate::core::updater::{
    EXPECTED_BUNDLE_ID, MAX_UPDATE_ARCHIVE_BYTES, UPDATE_PUBLIC_KEY_HEX, UpdateManifest,
    current_release_arch, verify_archive_bytes, verify_manifest_with_pubkey,
};

use super::progress_window::VeloUpdateProgressController;
use super::{
    ACTIVE_PROGRESS, UPDATE_DOWNLOADING, UPDATE_IN_PROGRESS, close_progress_window,
    read_bundle_string, show_error_with_releases_button, terminate_if_no_visible_windows,
    unix_now_secs,
};

const STALE_STAGE_MAX_AGE_SECS: u64 = 3600;
const NSURL_ERROR_CANCELLED: isize = -999;

struct DownloadSharedState {
    expected_total: u64,
    buffer: Vec<u8>,
    http_error: Option<String>,
    started_at: Instant,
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
                    close_progress_window(true);
                    UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    if let Some(mtm) = MainThreadMarker::new() {
                        terminate_if_no_visible_windows(mtm);
                    }
                });
                return;
            }

            let lang = current_lang();
            if let Some(err_msg) = http_err {
                let msg = match lang {
                    Lang::Zh => format!("下载更新包失败：{err_msg}"),
                    Lang::En => format!("Failed to download update: {err_msg}"),
                };
                finish_download_with_error(msg);
                return;
            }
            if let Some(err) = error {
                let msg = match lang {
                    Lang::Zh => format!("下载更新包失败：{}", err.localizedDescription()),
                    Lang::En => format!("Failed to download update: {}", err.localizedDescription()),
                };
                finish_download_with_error(msg);
                return;
            }

            let Some(manifest) = manifest_opt else {
                finish_download_with_error(
                    lang.pick("内部状态异常：缺少更新清单", "Internal error: missing manifest")
                        .to_string(),
                );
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
                                tr("自动更新失败", "Auto-Update Failed"),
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
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(350));
                                DispatchQueue::main().exec_async(move || {
                                    let Some(mtm) = MainThreadMarker::new() else {
                                        cleanup_staged_plan(&plan);
                                        UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                                        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                        return;
                                    };
                                    match spawn_atomic_swap_helper(&plan, &open_files) {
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
                                                tr("启动更新器失败", "Failed to Launch Updater"),
                                                &err,
                                                mtm,
                                            );
                                            terminate_if_no_visible_windows(mtm);
                                        }
                                    }
                                });
                            });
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
                        st.http_error = Some(format!("HTTP {status}"));
                        allow = false;
                    } else {
                        let expected = response.expectedContentLength();
                        if expected > MAX_UPDATE_ARCHIVE_BYTES as i64 {
                            st.http_error = Some(
                                tr(
                                    "更新包响应体积超过安全上限",
                                    "Archive exceeds safety size limit",
                                )
                                .to_string(),
                            );
                            allow = false;
                        } else if expected > 0 && st.expected_total == 0 {
                            st.expected_total = expected as u64;
                        }
                    }
                } else {
                    st.http_error = Some(
                        tr("未收到有效的 HTTP 响应", "Invalid HTTP response").to_string(),
                    );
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
                    st.http_error = Some(
                        tr("下载体积超过安全上限", "Download exceeds safety size limit")
                            .to_string(),
                    );
                    data_task.cancel();
                    return;
                }
                // Zero-copy direct slice copy from NSData (avoids intermediate Vec heap allocation).
                let chunk = unsafe { data.as_bytes_unchecked() };
                st.buffer.extend_from_slice(chunk);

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

impl VeloDownloadDelegate {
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
            show_error_with_releases_button(tr("自动更新失败", "Auto-Update Failed"), &err, mtm);
            terminate_if_no_visible_windows(mtm);
        }
    });
}

pub(super) fn download_and_apply_update(
    manifest: UpdateManifest,
    target_app: PathBuf,
    open_files: Vec<PathBuf>,
    mtm: MainThreadMarker,
) {
    let ns_url_str = NSString::from_str(&manifest.url);
    let Some(url) = NSURL::URLWithString(&ns_url_str) else {
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        show_error_with_releases_button(
            tr("自动更新失败", "Auto-Update Failed"),
            tr("无效的更新包下载地址。", "Invalid update package URL."),
            mtm,
        );
        return;
    };

    UPDATE_DOWNLOADING.store(true, Ordering::SeqCst);
    let ctrl = VeloUpdateProgressController::new_downloading(&manifest.version, manifest.size, mtm);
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
            old.close_immediate();
        }
    });

    task.resume();
}

/// Removes orphaned `.Velo.app.update-*` sibling directories left behind by a hard kill/power loss.
pub(super) fn cleanup_stale_staged_updates(target_app: &Path) {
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

fn stage_verified_update(
    zip_bytes: &[u8],
    manifest: &UpdateManifest,
    target_app: &Path,
) -> Result<StagedUpdatePlan, String> {
    let is_en = current_lang() == Lang::En;
    verify_manifest_with_pubkey(manifest, UPDATE_PUBLIC_KEY_HEX, current_release_arch())
        .map_err(|e| e.localized(is_en))?;
    verify_archive_bytes(zip_bytes, manifest).map_err(|e| e.localized(is_en))?;

    let parent_dir = target_app
        .parent()
        .ok_or_else(|| tr("无法确定 Velo.app 所在目录", "Cannot determine Velo.app directory").to_string())?;
    let pid = std::process::id();
    let ts = unix_now_secs() as u64;
    let temp_dir = std::env::temp_dir().join(format!("velo-update-{pid}-{ts}"));
    let unpack_dir = temp_dir.join("unpacked");
    fs::create_dir_all(&unpack_dir).map_err(|e| format!("Failed to create staging dir: {e}"))?;

    let zip_path = temp_dir.join("update.zip");
    if let Err(e) = fs::write(&zip_path, zip_bytes) {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(format!("Failed to write staging archive: {e}"));
    }

    let ditto_out = Command::new("/usr/bin/ditto")
        .arg("-x")
        .arg("-k")
        .arg(&zip_path)
        .arg(&unpack_dir)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&temp_dir);
            format!("Failed to run ditto: {e}")
        })?;
    if !ditto_out.status.success() {
        let _ = fs::remove_dir_all(&temp_dir);
        let stderr = String::from_utf8_lossy(&ditto_out.stderr);
        return Err(format!("ditto extract failed: {}", stderr.trim()));
    }

    let unpacked_app = unpack_dir.join("Velo.app");
    if !unpacked_app.join("Contents/MacOS/velo").is_file() {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(tr(
            "更新包内未找到有效的 Velo.app 可执行文件",
            "No valid Velo.app executable found in archive",
        )
        .to_string());
    }

    let ns_path = NSString::from_str(&unpacked_app.to_string_lossy());
    let Some(new_bundle) = NSBundle::bundleWithPath(&ns_path) else {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(tr(
            "无法读取新版 Velo.app 的 Bundle 元数据",
            "Unable to read updated Velo.app bundle metadata",
        )
        .to_string());
    };
    let bundle_id = new_bundle
        .bundleIdentifier()
        .map(|s| s.to_string())
        .unwrap_or_default();
    if bundle_id != EXPECTED_BUNDLE_ID {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(format!("Bundle ID mismatch: {bundle_id}"));
    }
    let unpacked_ver =
        read_bundle_string(&new_bundle, "CFBundleShortVersionString").unwrap_or_default();
    if unpacked_ver.trim() != manifest.version.trim() {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(format!(
            "Version mismatch (bundle {unpacked_ver}, manifest {})",
            manifest.version
        ));
    }

    let cs_out = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&unpacked_app)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&temp_dir);
            format!("Failed to invoke codesign: {e}")
        })?;
    if !cs_out.status.success() {
        let _ = fs::remove_dir_all(&temp_dir);
        let stderr = String::from_utf8_lossy(&cs_out.stderr);
        return Err(format!("codesign verification failed: {}", stderr.trim()));
    }

    let staged_sibling_app = parent_dir.join(format!(".Velo.app.update-{pid}-{ts}"));
    let _ = fs::remove_dir_all(&staged_sibling_app);
    let stage_out = Command::new("/usr/bin/ditto")
        .arg(&unpacked_app)
        .arg(&staged_sibling_app)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&temp_dir);
            format!("Failed to stage updated bundle: {e}")
        })?;
    if !stage_out.status.success() {
        let _ = fs::remove_dir_all(&staged_sibling_app);
        let _ = fs::remove_dir_all(&temp_dir);
        let stderr = String::from_utf8_lossy(&stage_out.stderr);
        return Err(format!(
            "{}: {}",
            tr(
                "无法写入应用目录（可能缺少权限或空间不足）",
                "Cannot write to application directory (permission denied or disk full)",
            ),
            stderr.trim()
        ));
    }

    Ok(StagedUpdatePlan {
        target_app: target_app.to_path_buf(),
        staged_sibling_app,
        temp_dir,
    })
}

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
        .map_err(|e| format!("Failed to spawn updater helper: {e}"))
}

pub(super) fn fetch_manifest_bytes(
    url_str: &str,
    timeout_secs: f64,
    on_complete: impl FnOnce(Result<Vec<u8>, String>) + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    let ns_url_str = NSString::from_str(url_str);
    let Some(url) = NSURL::URLWithString(&ns_url_str) else {
        on_complete(Err(tr("无效的更新地址", "Invalid update URL").to_string()));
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
                            Err(format!("HTTP {status}"))
                        } else if let Some(data) = data_ptr.as_ref() {
                            if data.len() > MAX_UPDATE_ARCHIVE_BYTES {
                                Err(tr("响应体积超过安全上限", "Response exceeds safety limit")
                                    .to_string())
                            } else {
                                Ok(data.to_vec())
                            }
                        } else {
                            Err(tr("服务端返回了空数据", "Empty response body").to_string())
                        }
                    } else {
                        Err(tr("未收到有效的 HTTP 响应", "Invalid HTTP response").to_string())
                    }
                } else {
                    Err(tr("未收到服务器响应", "No response from server").to_string())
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
