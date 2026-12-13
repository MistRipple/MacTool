use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use block2::{DynBlock, RcBlock};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, define_class, msg_send};
use objc2_app_kit::NSApplication;
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL, NSURLRequest,
    NSURLRequestCachePolicy, NSURLResponse, NSURLSession, NSURLSessionConfiguration,
    NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate,
    NSURLSessionResponseDisposition, NSURLSessionTask, NSURLSessionTaskDelegate,
};

use crate::core::i18n::{Lang, current_lang, tr};
use crate::core::updater::{MAX_UPDATE_ARCHIVE_BYTES, UpdateManifest};

use super::progress_window::VeloUpdateProgressController;
use super::{
    ACTIVE_PROGRESS, UPDATE_DOWNLOADING, UPDATE_IN_PROGRESS, close_progress_window,
    show_error_with_releases_button, terminate_if_no_visible_windows,
};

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
                    Lang::En => {
                        format!("Failed to download update: {}", err.localizedDescription())
                    }
                };
                finish_download_with_error(msg);
                return;
            }

            let Some(manifest) = manifest_opt else {
                finish_download_with_error(
                    lang.pick(
                        "内部状态异常：缺少更新清单",
                        "Internal error: missing manifest",
                    )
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
                let staged =
                    mistkit::update::prepare(&target_app, &bytes, &manifest.to_pretty_json());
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
                                        UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                                        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                        return;
                                    };
                                    match plan.commit(&open_files) {
                                        Ok(()) => {
                                            close_progress_window(false);
                                            UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
                                            NSApplication::sharedApplication(mtm).terminate(None);
                                        }
                                        Err(err) => {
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
                    st.http_error =
                        Some(tr("未收到有效的 HTTP 响应", "Invalid HTTP response").to_string());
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
