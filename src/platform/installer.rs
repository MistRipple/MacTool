use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DeclaredClass, define_class, msg_send};
use objc2_foundation::{
    NSBundle, NSBundleExecutableArchitectureARM64, NSBundleExecutableArchitectureX86_64, NSData,
    NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL, NSURLRequest,
    NSURLRequestCachePolicy, NSURLResponse, NSURLSession, NSURLSessionConfiguration,
    NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate,
    NSURLSessionResponseDisposition, NSURLSessionTask, NSURLSessionTaskDelegate,
};

use misthub::core::catalog::{
    InstallSource, ManagedAppSpec, REGISTRY_RAW_JSON_URL, RemoteReleaseInfo, parse_registry_json,
};
use misthub::core::updater::{
    ArchiveFormat, MAX_ARCHIVE_BYTES, MISTHUB_ALLOWED_PREFIXES, MISTHUB_BUNDLE_ID,
    MISTHUB_PUBLIC_KEY_HEX, MISTHUB_SIGNING_PREFIX, UpdateManifest, current_release_arch,
    detect_archive_format, is_newer_version, misthub_manifest_url, sha256_hex,
    verify_archive_bytes, verify_manifest_with_pubkey,
};

use crate::platform::{
    actions, load_cached_registry, read_app_plist_info, remote_icon_cache_path,
    remote_screenshot_cache_path, save_cached_registry, terminate_running_app,
};

const NSURL_ERROR_CANCELLED: isize = -999;

#[derive(Debug, Clone)]
pub enum InstallStage {
    FetchingManifest,
    Downloading {
        received: u64,
        total: u64,
        speed: f64,
    },
    Verifying,
    Extracting,
    Installing,
    PostSetup,
    Completed {
        version: String,
    },
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum SelfUpdateCheckResult {
    UpToDate,
    UpdateAvailable(UpdateManifest),
    NotConfiguredYet,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct SyncSnapshot {
    pub catalog: Vec<ManagedAppSpec>,
    pub remote_apps: HashMap<String, RemoteReleaseInfo>,
    pub synced_registry: bool,
    pub verified_manifests: usize,
    pub self_update: SelfUpdateCheckResult,
}

// ---------------------------------------------------------------------------
// Native NSURLSession GET helper
// ---------------------------------------------------------------------------

pub fn fetch_url_bytes_blocking(url_str: &str, timeout_secs: f64) -> Result<Vec<u8>, String> {
    let ns_url_str = NSString::from_str(url_str);
    let url = NSURL::URLWithString(&ns_url_str)
        .ok_or_else(|| format!("无效的 URL：{url_str}"))?;

    let req = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        timeout_secs,
    );

    let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let session = NSURLSession::sessionWithConfiguration(&cfg);

    let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<u8>, String>>();
    let tx_mutex = Mutex::new(Some(tx));
    let session_ref = session.clone();

    let block = RcBlock::new(
        move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
            session_ref.finishTasksAndInvalidate();
            let result = if !error.is_null() {
                let err = unsafe { &*error };
                Err(err.localizedDescription().to_string())
            } else {
                let status = if !response.is_null() {
                    let resp = unsafe { &*response };
                    resp.downcast_ref::<NSHTTPURLResponse>()
                        .map(|h| h.statusCode())
                        .unwrap_or(200)
                } else {
                    200
                };
                if status != 200 {
                    Err(format!("HTTP {status}"))
                } else if data.is_null() {
                    Err("空响应体".to_string())
                } else {
                    let d = unsafe { &*data };
                    Ok(d.to_vec())
                }
            };
            if let Some(sender) = tx_mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = sender.send(result);
            }
        },
    );

    let task = unsafe { session.dataTaskWithRequest_completionHandler(&req, &block) };
    task.resume();

    rx.recv()
        .map_err(|_| "网络请求通道中断".to_string())?
}

/// Checks MistHub's own signed `latest.json` against the currently running version & build.
pub fn check_misthub_self_update_blocking(
    current_version: &str,
    current_build: u32,
) -> SelfUpdateCheckResult {
    if MISTHUB_PUBLIC_KEY_HEX.chars().all(|c| c == '0') {
        return SelfUpdateCheckResult::NotConfiguredYet;
    }
    let arch = current_release_arch();
    let raw = match fetch_url_bytes_blocking(misthub_manifest_url(arch), 10.0) {
        Ok(b) => b,
        Err(e) => return SelfUpdateCheckResult::Failed(e),
    };
    let manifest = match UpdateManifest::from_json_bytes(&raw) {
        Ok(m) => m,
        Err(e) => return SelfUpdateCheckResult::Failed(e),
    };
    if let Err(e) = verify_manifest_with_pubkey(
        &manifest,
        MISTHUB_SIGNING_PREFIX,
        MISTHUB_PUBLIC_KEY_HEX,
        MISTHUB_ALLOWED_PREFIXES,
        arch,
    ) {
        return SelfUpdateCheckResult::Failed(e);
    }
    if is_newer_version(
        current_version,
        current_build,
        &manifest.version,
        Some(manifest.build),
    ) {
        SelfUpdateCheckResult::UpdateAvailable(manifest)
    } else {
        SelfUpdateCheckResult::UpToDate
    }
}

fn cache_remote_icon_if_needed(spec: &ManagedAppSpec) {
    if !spec.icon_url.starts_with("https://") {
        return;
    }
    let Some(cache_path) = remote_icon_cache_path(&spec.id) else {
        return;
    };
    // Refresh cached remote icon if missing or older than 12 hours so icon updates propagate cleanly
    let is_fresh = fs::metadata(&cache_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mt| SystemTime::now().duration_since(mt).ok())
        .is_some_and(|age| age < std::time::Duration::from_secs(12 * 3600));
    if is_fresh {
        return;
    }
    if let Ok(bytes) = fetch_url_bytes_blocking(&spec.icon_url, 8.0)
        && !bytes.is_empty()
        && bytes.len() <= 2 * 1024 * 1024
        && let Some(parent) = cache_path.parent()
    {
        let _ = fs::create_dir_all(parent);
        let tmp = cache_path.with_extension("tmp");
        if fs::write(&tmp, &bytes).is_ok() {
            let _ = fs::rename(&tmp, &cache_path);
        }
    }
}

/// On-demand downloads and caches a README screenshot for an app's Detail view (24h freshness, <= 8 MiB).
pub fn fetch_screenshot_to_cache(app_id: &str, idx: usize, url: &str) -> Option<PathBuf> {
    if !url.starts_with("https://") {
        return None;
    }
    let cache_path = remote_screenshot_cache_path(app_id, idx, url)?;
    let is_fresh = fs::metadata(&cache_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mt| SystemTime::now().duration_since(mt).ok())
        .is_some_and(|age| age < std::time::Duration::from_secs(24 * 3600));
    if is_fresh {
        return Some(cache_path);
    }
    let bytes = fetch_url_bytes_blocking(url, 12.0).ok()?;
    if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
        return None;
    }
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = cache_path.with_extension("tmp");
    fs::write(&tmp, &bytes).ok()?;
    fs::rename(&tmp, &cache_path).ok()?;
    Some(cache_path)
}

/// Concurrently fetches `MistRipple/misthub-registry` `registry.json` (persisting a local disk
/// cache for offline fallback), every listed app's signed `latest.json` (or verified archive info),
/// remote icons, and MistHub's own update status.
pub fn fetch_all_updates_concurrent(misthub_ver: String, misthub_build: u32) -> SyncSnapshot {
    let arch = current_release_arch();

    // 1. Fetch live public registry and MistHub self-update in parallel
    let registry_handle = std::thread::spawn(|| {
        let raw = fetch_url_bytes_blocking(REGISTRY_RAW_JSON_URL, 9.0).ok()?;
        let parsed = parse_registry_json(&raw).ok()?;
        Some((raw, parsed))
    });

    let self_handle =
        std::thread::spawn(move || check_misthub_self_update_blocking(&misthub_ver, misthub_build));

    let (catalog, synced_registry) = match registry_handle.join().ok().flatten() {
        Some((raw, remote_specs)) if !remote_specs.is_empty() => {
            save_cached_registry(&raw);
            (remote_specs, true)
        }
        _ => (load_cached_registry().unwrap_or_default(), false),
    };

    // 2. Concurrently verify each app's latest.json & cache community icons
    let mut app_handles = Vec::with_capacity(catalog.len());
    for spec in &catalog {
        let spec_clone = spec.clone();
        app_handles.push(std::thread::spawn(move || {
            cache_remote_icon_if_needed(&spec_clone);
            match &spec_clone.install_source {
                InstallSource::Ed25519Manifest {
                    manifest_url,
                    signing_prefix,
                    public_key_hex,
                    allowed_download_prefixes,
                } => {
                    let raw = fetch_url_bytes_blocking(manifest_url, 10.0).ok()?;
                    let manifest = UpdateManifest::from_json_bytes(&raw).ok()?;
                    let prefixes: Vec<&str> = allowed_download_prefixes
                        .iter()
                        .map(String::as_str)
                        .collect();
                    verify_manifest_with_pubkey(
                        &manifest,
                        signing_prefix,
                        public_key_hex,
                        &prefixes,
                        arch,
                    )
                    .ok()?;
                    Some((
                        spec_clone.id,
                        spec_clone.name,
                        spec_clone.releases_url,
                        Some(manifest),
                        None,
                    ))
                }
                InstallSource::VerifiedArchive {
                    version,
                    download_url,
                    size_bytes,
                    notes,
                    ..
                } => Some((
                    spec_clone.id.clone(),
                    spec_clone.name.clone(),
                    spec_clone.releases_url.clone(),
                    None,
                    Some((
                        version.clone(),
                        download_url.clone(),
                        *size_bytes,
                        notes.clone(),
                    )),
                )),
                InstallSource::ExternalOnly | InstallSource::UnsupportedArchitecture => None,
            }
        }));
    }

    let mut remote_map: HashMap<String, RemoteReleaseInfo> = HashMap::new();

    let mut verified_manifests = 0usize;
    for handle in app_handles {
        if let Ok(Some((id, name, releases_url, manifest_opt, archive_opt))) = handle.join() {
            if let Some(manifest) = manifest_opt {
                verified_manifests += 1;
                let entry = remote_map
                    .entry(id.clone())
                    .or_insert_with(|| RemoteReleaseInfo {
                        id,
                        name,
                        version: manifest.version.clone(),
                        build: Some(manifest.build),
                        dmg_url: String::new(),
                        zip_url: manifest.url.clone(),
                        releases_url,
                        size_bytes: Some(manifest.size),
                        min_macos: manifest.min_macos.clone(),
                        notes: (!manifest.notes.trim().is_empty()).then(|| manifest.notes.clone()),
                        downloads: None,
                        verified_manifest: None,
                    });

                entry.version = manifest.version.clone();
                entry.build = Some(manifest.build);
                entry.zip_url = manifest.url.clone();
                entry.size_bytes = Some(manifest.size);
                entry.min_macos = manifest.min_macos.clone();
                if !manifest.notes.trim().is_empty() {
                    entry.notes = Some(manifest.notes.clone());
                }
                entry.verified_manifest = Some(manifest);
            } else if let Some((version, download_url, size_bytes, notes)) = archive_opt {
                verified_manifests += 1;
                let entry = remote_map
                    .entry(id.clone())
                    .or_insert_with(|| RemoteReleaseInfo {
                        id,
                        name,
                        version: version.clone(),
                        build: None,
                        dmg_url: download_url.clone(),
                        zip_url: download_url.clone(),
                        releases_url,
                        size_bytes,
                        min_macos: "13.0".to_string(),
                        notes: notes.clone(),
                        downloads: None,
                        verified_manifest: None,
                    });
                entry.version = version;
                entry.size_bytes = size_bytes.or(entry.size_bytes);
                if notes.is_some() {
                    entry.notes = notes;
                }
            }
        }
    }

    // Backfill GitHub Release download counts from registry `githubStats` for community & official apps
    for spec in &catalog {
        if let Some(gh_dl) = spec.github_downloads
            && gh_dl > 0
            && let Some(entry) = remote_map.get_mut(&spec.id)
        {
            entry.downloads = Some(entry.downloads.unwrap_or(0).max(gh_dl));
        }
    }

    let self_update = self_handle
        .join()
        .unwrap_or_else(|_| SelfUpdateCheckResult::Failed("检查线程异常退出".to_string()));

    SyncSnapshot {
        catalog,
        remote_apps: remote_map,
        synced_registry,
        verified_manifests,
        self_update,
    }
}

// ---------------------------------------------------------------------------
// Streaming NSURLSession Downloader with progress & cancel support
// ---------------------------------------------------------------------------

type ProgressFn = Arc<dyn Fn(u64, u64, f64) + Send + Sync>;

struct StreamState {
    buffer: Vec<u8>,
    expected_total: u64,
    http_error: Option<String>,
    started_at: Instant,
    last_report: Instant,
    cancelled: Arc<AtomicBool>,
    on_progress: ProgressFn,
    done_tx: Option<std::sync::mpsc::Sender<Result<Vec<u8>, String>>>,
}

struct StreamDelegateIvars {
    state: Arc<Mutex<StreamState>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = StreamDelegateIvars]
    struct HubDownloadDelegate;

    unsafe impl NSObjectProtocol for HubDownloadDelegate {}
    unsafe impl NSURLSessionDelegate for HubDownloadDelegate {}

    unsafe impl NSURLSessionTaskDelegate for HubDownloadDelegate {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn did_complete(
            &self,
            session: &NSURLSession,
            _task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            session.finishTasksAndInvalidate();
            let mut st = self
                .ivars()
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let cancelled = st.cancelled.load(Ordering::SeqCst);
            let result = if cancelled || error.is_some_and(|e| e.code() == NSURL_ERROR_CANCELLED) {
                Err("__CANCELLED__".to_string())
            } else if let Some(err_msg) = st.http_error.take() {
                Err(err_msg)
            } else if let Some(err) = error {
                Err(err.localizedDescription().to_string())
            } else {
                Ok(std::mem::take(&mut st.buffer))
            };
            if let Some(tx) = st.done_tx.take() {
                let _ = tx.send(result);
            }
        }
    }

    unsafe impl NSURLSessionDataDelegate for HubDownloadDelegate {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn did_receive_response(
            &self,
            _session: &NSURLSession,
            _data_task: &NSURLSessionDataTask,
            response: &NSURLResponse,
            completion_handler: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            let mut allow = true;
            {
                let mut st = self
                    .ivars()
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if st.cancelled.load(Ordering::SeqCst) {
                    allow = false;
                } else if let Some(http) = response.downcast_ref::<NSHTTPURLResponse>() {
                    let status = http.statusCode();
                    if status != 200 {
                        st.http_error = Some(format!("下载失败：HTTP {status}"));
                        allow = false;
                    } else {
                        let expected = response.expectedContentLength();
                        if expected > MAX_ARCHIVE_BYTES as i64 {
                            st.http_error = Some("下载包体积超过安全上限".to_string());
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
            let disp = if allow {
                NSURLSessionResponseDisposition::Allow
            } else {
                NSURLSessionResponseDisposition::Cancel
            };
            completion_handler.call((disp,));
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn did_receive_data(
            &self,
            _session: &NSURLSession,
            data_task: &NSURLSessionDataTask,
            data: &NSData,
        ) {
            let report = {
                let mut st = self
                    .ivars()
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if st.cancelled.load(Ordering::SeqCst) {
                    data_task.cancel();
                    return;
                }
                let incoming = data.len();
                if st.buffer.len().saturating_add(incoming) > MAX_ARCHIVE_BYTES {
                    st.http_error = Some("下载体积超过安全上限".to_string());
                    data_task.cancel();
                    return;
                }
                // Zero-copy slice read directly from NSData into pre-allocated buffer
                let chunk = unsafe { data.as_bytes_unchecked() };
                st.buffer.extend_from_slice(chunk);
                let received = st.buffer.len() as u64;
                let total = st.expected_total;
                let now = Instant::now();
                let elapsed = now.duration_since(st.started_at).as_secs_f64().max(0.05);
                let speed = received as f64 / elapsed;
                if received >= total || now.duration_since(st.last_report).as_millis() >= 60 {
                    st.last_report = now;
                    Some((Arc::clone(&st.on_progress), received, total, speed))
                } else {
                    None
                }
            };
            if let Some((cb, received, total, speed)) = report {
                cb(received, total, speed);
            }
        }
    }
);

impl HubDownloadDelegate {
    fn new(state: Arc<Mutex<StreamState>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(StreamDelegateIvars { state });
        unsafe { msg_send![super(this), init] }
    }
}

fn download_archive_streaming(
    url_str: &str,
    expected_total: u64,
    cancelled: Arc<AtomicBool>,
    on_progress: ProgressFn,
) -> Result<Vec<u8>, String> {
    let ns_url_str = NSString::from_str(url_str);
    let url = NSURL::URLWithString(&ns_url_str)
        .ok_or_else(|| format!("无效的下载地址：{url_str}"))?;

    let (tx, rx) = std::sync::mpsc::channel();
    let now = Instant::now();
    let state = Arc::new(Mutex::new(StreamState {
        buffer: Vec::with_capacity((expected_total as usize).min(MAX_ARCHIVE_BYTES)),
        expected_total,
        http_error: None,
        started_at: now,
        last_report: now,
        cancelled: Arc::clone(&cancelled),
        on_progress,
        done_tx: Some(tx),
    }));

    let delegate = HubDownloadDelegate::new(state);
    let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let session = unsafe {
        let proto: &ProtocolObject<dyn NSURLSessionDelegate> = ProtocolObject::from_ref(&*delegate);
        NSURLSession::sessionWithConfiguration_delegate_delegateQueue(&cfg, Some(proto), None)
    };
    let req = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        120.0,
    );
    let task = session.dataTaskWithRequest(&req);
    task.resume();

    loop {
        if cancelled.load(Ordering::SeqCst) {
            task.cancel();
        }
        match rx.recv_timeout(std::time::Duration::from_millis(80)) {
            Ok(res) => return res,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("下载会话异常中断".to_string());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Managed App Install / Upgrade Pipeline (Ed25519 Manifest OR Registry Verified Archive)
// ---------------------------------------------------------------------------

struct ResolvedDownloadPlan {
    version: String,
    download_url: String,
    expected_sha256: String,
    expected_size: Option<u64>,
    enforce_exact_version: bool,
}

pub fn install_or_upgrade_app<F>(
    spec: ManagedAppSpec,
    preverified_manifest: Option<UpdateManifest>,
    cancelled: Arc<AtomicBool>,
    mut on_stage: F,
) where
    F: FnMut(InstallStage) + Send + 'static,
{
    let arch = current_release_arch();

    let plan = match &spec.install_source {
        InstallSource::Ed25519Manifest {
            manifest_url,
            signing_prefix,
            public_key_hex,
            allowed_download_prefixes,
        } => {
            let prefixes: Vec<&str> = allowed_download_prefixes
                .iter()
                .map(String::as_str)
                .collect();
            let manifest = match preverified_manifest {
                Some(m) => {
                    if let Err(err) = verify_manifest_with_pubkey(
                        &m,
                        signing_prefix,
                        public_key_hex,
                        &prefixes,
                        arch,
                    ) {
                        on_stage(InstallStage::Failed(err));
                        return;
                    }
                    m
                }
                None => {
                    on_stage(InstallStage::FetchingManifest);
                    let raw = match fetch_url_bytes_blocking(manifest_url, 12.0) {
                        Ok(b) => b,
                        Err(e) => {
                            on_stage(InstallStage::Failed(format!("拉取签名清单失败：{e}")));
                            return;
                        }
                    };
                    if cancelled.load(Ordering::SeqCst) {
                        on_stage(InstallStage::Cancelled);
                        return;
                    }
                    let parsed = match UpdateManifest::from_json_bytes(&raw) {
                        Ok(m) => m,
                        Err(e) => {
                            on_stage(InstallStage::Failed(e));
                            return;
                        }
                    };
                    if let Err(e) = verify_manifest_with_pubkey(
                        &parsed,
                        signing_prefix,
                        public_key_hex,
                        &prefixes,
                        arch,
                    ) {
                        on_stage(InstallStage::Failed(e));
                        return;
                    }
                    parsed
                }
            };
            ResolvedDownloadPlan {
                version: manifest.version,
                download_url: manifest.url,
                expected_sha256: manifest.sha256,
                expected_size: Some(manifest.size),
                enforce_exact_version: true,
            }
        }
        InstallSource::VerifiedArchive {
            version,
            download_url,
            sha256,
            size_bytes,
            ..
        } => ResolvedDownloadPlan {
            version: version.clone(),
            download_url: download_url.clone(),
            expected_sha256: sha256.clone(),
            expected_size: *size_bytes,
            enforce_exact_version: false,
        },
        InstallSource::ExternalOnly => {
            on_stage(InstallStage::Failed(
                "该应用未配置校验直装源，请前往官网下载。".to_string(),
            ));
            return;
        }
        InstallSource::UnsupportedArchitecture => {
            on_stage(InstallStage::Failed(format!("该应用暂无 {arch} 版本。")));
            return;
        }
    };

    if cancelled.load(Ordering::SeqCst) {
        on_stage(InstallStage::Cancelled);
        return;
    }

    let expected_total = plan.expected_size.unwrap_or(0);
    on_stage(InstallStage::Downloading {
        received: 0,
        total: expected_total,
        speed: 0.0,
    });
    let stage_cb = Arc::new(Mutex::new(on_stage));
    let stage_cb_dl = Arc::clone(&stage_cb);
    let progress_fn: ProgressFn = Arc::new(move |received, total, speed| {
        if let Ok(mut cb) = stage_cb_dl.lock() {
            cb(InstallStage::Downloading {
                received,
                total,
                speed,
            });
        }
    });

    let archive_bytes = match download_archive_streaming(
        &plan.download_url,
        expected_total,
        Arc::clone(&cancelled),
        progress_fn,
    ) {
        Ok(b) => b,
        Err(e) if e == "__CANCELLED__" => {
            if let Ok(mut cb) = stage_cb.lock() {
                cb(InstallStage::Cancelled);
            }
            return;
        }
        Err(e) => {
            if let Ok(mut cb) = stage_cb.lock() {
                cb(InstallStage::Failed(format!("下载安装包失败：{e}")));
            }
            return;
        }
    };

    let emit = |stage: InstallStage| {
        if let Ok(mut cb) = stage_cb.lock() {
            cb(stage);
        }
    };

    if cancelled.load(Ordering::SeqCst) {
        emit(InstallStage::Cancelled);
        return;
    }

    emit(InstallStage::Verifying);
    if let Some(expected_len) = plan.expected_size
        && archive_bytes.len() as u64 != expected_len
    {
        emit(InstallStage::Failed(format!(
            "安装包体积不匹配（预期 {} 字节，实际 {} 字节）",
            expected_len,
            archive_bytes.len()
        )));
        return;
    }
    let actual_sha = sha256_hex(&archive_bytes);
    let expected_sha = plan.expected_sha256.trim().to_ascii_lowercase();
    if actual_sha != expected_sha {
        emit(InstallStage::Failed(format!(
            "安装包 SHA-256 校验失败（预期 {expected_sha}，实际 {actual_sha}）"
        )));
        return;
    }

    emit(InstallStage::Extracting);
    match extract_and_atomic_install(&spec, &archive_bytes, &plan, &emit) {
        Ok(installed_ver) => {
            emit(InstallStage::Completed {
                version: installed_ver,
            });
        }
        Err(e) => {
            emit(InstallStage::Failed(e));
        }
    }
}

/// RAII guard ensuring a silently mounted `.dmg` is always detached even on error/early return.
struct DmgMountGuard {
    mount_point: PathBuf,
    mounted: bool,
}

impl DmgMountGuard {
    fn attach(dmg_path: &Path, mount_point: &Path) -> Result<Self, String> {
        fs::create_dir_all(mount_point)
            .map_err(|e| format!("无法创建 DMG 临时挂载点：{e}"))?;
        let out = Command::new("/usr/bin/hdiutil")
            .args([
                "attach",
                "-nobrowse",
                "-readonly",
                "-noverify",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(mount_point)
            .arg(dmg_path)
            .output()
            .map_err(|e| format!("调用 hdiutil 挂载 DMG 失败：{e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!("挂载 DMG 镜像失败：{}", stderr.trim()));
        }
        Ok(Self {
            mount_point: mount_point.to_path_buf(),
            mounted: true,
        })
    }

    fn mount_point(&self) -> &Path {
        &self.mount_point
    }
}

impl Drop for DmgMountGuard {
    fn drop(&mut self) {
        if self.mounted {
            let status = Command::new("/usr/bin/hdiutil")
                .args(["detach", "-quiet"])
                .arg(&self.mount_point)
                .status();
            if !status.is_ok_and(|s| s.success()) {
                let _ = Command::new("/usr/bin/hdiutil")
                    .args(["detach", "-force", "-quiet"])
                    .arg(&self.mount_point)
                    .status();
            }
            self.mounted = false;
        }
    }
}

fn find_single_app_bundle(dir: &Path) -> Result<PathBuf, String> {
    let mut found_apps: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if !meta.file_type().is_symlink()
                && meta.is_dir()
                && p.extension().and_then(|e| e.to_str()) == Some("app")
            {
                found_apps.push(p);
            }
        }
    }
    if found_apps.len() != 1 {
        return Err(format!(
            "安装包结构异常：期望 1 个 .app，实际发现 {} 个",
            found_apps.len()
        ));
    }
    Ok(found_apps.remove(0))
}

fn unpack_archive_to_app(
    archive_bytes: &[u8],
    format: ArchiveFormat,
    staging_root: &Path,
) -> Result<PathBuf, String> {
    let extract_dir = staging_root.join("extracted");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("无法创建临时解压目录：{e}"))?;

    match format {
        ArchiveFormat::Zip => {
            let zip_file = staging_root.join("archive.zip");
            fs::write(&zip_file, archive_bytes)
                .map_err(|e| format!("写入临时 ZIP 归档失败：{e}"))?;
            let ditto_out = Command::new("/usr/bin/ditto")
                .args(["-x", "-k"])
                .arg(&zip_file)
                .arg(&extract_dir)
                .output()
                .map_err(|e| format!("调用 ditto 解压失败：{e}"))?;
            if !ditto_out.status.success() {
                let stderr = String::from_utf8_lossy(&ditto_out.stderr);
                return Err(format!("解压 ZIP 安装包失败：{}", stderr.trim()));
            }
            find_single_app_bundle(&extract_dir)
        }
        ArchiveFormat::Dmg => {
            let dmg_file = staging_root.join("package.dmg");
            let mount_dir = staging_root.join("dmg-mount");
            fs::write(&dmg_file, archive_bytes)
                .map_err(|e| format!("写入临时 DMG 镜像失败：{e}"))?;
            let guard = DmgMountGuard::attach(&dmg_file, &mount_dir)?;
            let mounted_app = find_single_app_bundle(guard.mount_point())?;
            let app_name = mounted_app
                .file_name()
                .ok_or_else(|| "DMG 中 .app 名称无效".to_string())?;
            let staged_app = extract_dir.join(app_name);
            let cp_out = Command::new("/usr/bin/ditto")
                .arg(&mounted_app)
                .arg(&staged_app)
                .output()
                .map_err(|e| format!("从 DMG 复制应用失败：{e}"))?;
            drop(guard);
            if !cp_out.status.success() {
                let stderr = String::from_utf8_lossy(&cp_out.stderr);
                return Err(format!("从 DMG 提取应用失败：{}", stderr.trim()));
            }
            Ok(staged_app)
        }
    }
}

fn verify_bundle_architecture(app: &Path, expected_arch: &str) -> Result<(), String> {
    let expected = match expected_arch {
        "arm64" => NSBundleExecutableArchitectureARM64,
        "x86_64" => NSBundleExecutableArchitectureX86_64,
        _ => return Err(format!("不支持的 Mac 架构：{expected_arch}")),
    };
    let check = |bundle_path: &Path| {
        let matches = NSURL::from_file_path(bundle_path)
            .and_then(|url| NSBundle::bundleWithURL(&url))
            .and_then(|bundle| bundle.executableArchitectures())
            .is_some_and(|slices| {
                (0..slices.count())
                    .any(|index| slices.objectAtIndex(index).unsignedIntValue() == expected)
            });
        if matches {
            Ok(())
        } else {
            Err(format!(
                "应用或扩展架构不匹配（需要 {expected_arch}）：{}",
                bundle_path.display()
            ))
        }
    };
    check(app)?;
    let entries = match fs::read_dir(app.join("Contents/PlugIns")) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("无法检查应用扩展：{err}")),
    };
    for entry in entries {
        let path = entry.map_err(|err| format!("无法检查应用扩展：{err}"))?.path();
        if path.extension().is_some_and(|ext| ext == "appex") {
            check(&path)?;
        }
    }
    Ok(())
}

fn extract_and_verify_bundle(
    archive_bytes: &[u8],
    format: ArchiveFormat,
    expected_bundle_id: &str,
    expected_version: Option<&str>,
    expected_arch: &str,
    tag_prefix: &str,
) -> Result<(PathBuf, PathBuf, String), String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let staging_root = std::env::temp_dir().join(format!("misthub-stage-{tag_prefix}-{stamp}"));

    let cleanup = |p: &Path| {
        let _ = fs::remove_dir_all(p);
    };

    let staged_app = match unpack_archive_to_app(archive_bytes, format, &staging_root) {
        Ok(app) => app,
        Err(e) => {
            cleanup(&staging_root);
            return Err(e);
        }
    };

    let Some((bid, ver, _build)) = read_app_plist_info(&staged_app) else {
        cleanup(&staging_root);
        return Err("无法读取新应用 Info.plist".to_string());
    };
    if bid != expected_bundle_id {
        cleanup(&staging_root);
        return Err(format!(
            "应用 Bundle ID 不匹配（预期 {expected_bundle_id}，实际 {bid}）"
        ));
    }
    if let Some(exp_ver) = expected_version
        && ver.trim() != exp_ver.trim()
    {
        cleanup(&staging_root);
        return Err(format!(
            "应用版本号与签名清单不一致（预期 {exp_ver}，实际 {ver}）"
        ));
    }

    if let Err(err) = verify_bundle_architecture(&staged_app, expected_arch) {
        cleanup(&staging_root);
        return Err(err);
    }

    let cs = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&staged_app)
        .output()
        .map_err(|e| {
            cleanup(&staging_root);
            format!("调用 codesign 校验失败：{e}")
        })?;
    if !cs.status.success() {
        let stderr = String::from_utf8_lossy(&cs.stderr);
        cleanup(&staging_root);
        return Err(format!("应用代码签名校验未通过：{}", stderr.trim()));
    }

    let _ = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&staged_app)
        .output();

    Ok((staging_root, staged_app, ver))
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".misthub-write-probe-{}", std::process::id()));
    if fs::write(&probe, b"").is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

/// Resolves the target Applications directory:
/// - Keeps existing `~/Applications/<App>.app` upgrades in place when not in `/Applications`.
/// - Prefers `/Applications` whenever writable by the current user.
/// - Gracefully falls back to `~/Applications` for non-admin standard macOS accounts.
fn resolve_install_target_dir(app_bundle_name: &str) -> Result<PathBuf, String> {
    let system_apps = PathBuf::from("/Applications");
    let user_apps = std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join("Applications"));

    if !system_apps.join(app_bundle_name).exists()
        && let Some(ref ua) = user_apps
        && ua.join(app_bundle_name).exists()
    {
        return Ok(ua.clone());
    }

    if is_dir_writable(&system_apps) {
        return Ok(system_apps);
    }

    if let Some(ua) = user_apps {
        fs::create_dir_all(&ua)
            .map_err(|e| format!("无法创建用户应用程序目录 {}：{e}", ua.display()))?;
        return Ok(ua);
    }

    Err("无法写入 /Applications 目录且无法定位用户主目录".to_string())
}

fn extract_and_atomic_install(
    spec: &ManagedAppSpec,
    archive_bytes: &[u8],
    plan: &ResolvedDownloadPlan,
    emit: &impl Fn(InstallStage),
) -> Result<String, String> {
    let format = detect_archive_format(&plan.download_url)
        .ok_or_else(|| "不支持的安装包格式（仅支持 .zip 与 .dmg）".to_string())?;
    let target_dir = resolve_install_target_dir(&spec.app_bundle_name)?;
    let target_app = target_dir.join(&spec.app_bundle_name);
    let expected_ver = plan.enforce_exact_version.then_some(plan.version.as_str());
    let (staging_root, staged_app, actual_ver) = extract_and_verify_bundle(
        archive_bytes,
        format,
        &spec.bundle_id,
        expected_ver,
        current_release_arch(),
        &spec.id,
    )?;

    let cleanup = |p: &Path| {
        let _ = fs::remove_dir_all(p);
    };

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    emit(InstallStage::Installing);
    let was_running = crate::platform::is_app_running(&spec.bundle_id);
    terminate_running_app(&spec.bundle_id);
    std::thread::sleep(std::time::Duration::from_millis(260));

    let sibling_new = target_dir.join(format!(".{}.misthub-new-{stamp}", spec.app_bundle_name));
    let sibling_old = target_dir.join(format!(".{}.misthub-old-{stamp}", spec.app_bundle_name));

    let cp_out = Command::new("/usr/bin/ditto")
        .arg(&staged_app)
        .arg(&sibling_new)
        .output()
        .map_err(|e| {
            cleanup(&staging_root);
            format!("无法复制到 /Applications 目录（请确认写入权限）：{e}")
        })?;
    if !cp_out.status.success() {
        let stderr = String::from_utf8_lossy(&cp_out.stderr);
        let _ = fs::remove_dir_all(&sibling_new);
        cleanup(&staging_root);
        return Err(format!("写入 /Applications 失败：{}", stderr.trim()));
    }

    let had_existing = target_app.exists();
    if had_existing && let Err(e) = fs::rename(&target_app, &sibling_old) {
        let _ = fs::remove_dir_all(&sibling_new);
        cleanup(&staging_root);
        return Err(format!("无法备份旧版应用：{e}"));
    }

    if let Err(e) = fs::rename(&sibling_new, &target_app) {
        if had_existing {
            let _ = fs::rename(&sibling_old, &target_app);
        }
        let _ = fs::remove_dir_all(&sibling_new);
        cleanup(&staging_root);
        return Err(format!("替换应用失败（已自动回滚）：{e}"));
    }

    if had_existing {
        let _ = fs::remove_dir_all(&sibling_old);
    }
    cleanup(&staging_root);

    emit(InstallStage::PostSetup);
    actions::register_with_launch_services(&target_app);
    if was_running {
        let _ = crate::platform::launch_app(&target_app);
    }

    Ok(actual_ver)
}

// ---------------------------------------------------------------------------
// MistHub Self-Update: Verified Download + Detached APFS Atomic Swap & Relaunch
// ---------------------------------------------------------------------------

pub fn stage_and_spawn_misthub_self_update(
    manifest: &UpdateManifest,
    running_bundle: &Path,
) -> Result<(), String> {
    if running_bundle.extension().and_then(|e| e.to_str()) != Some("app") {
        return Err(
            "当前在开发目录直接运行二进制，不支持原地自更新；请从 MistHub.app 启动或重新打包。"
                .to_string(),
        );
    }
    let Some(parent_dir) = running_bundle.parent() else {
        return Err("无法解析当前 MistHub.app 所在目录".to_string());
    };

    verify_manifest_with_pubkey(
        manifest,
        MISTHUB_SIGNING_PREFIX,
        MISTHUB_PUBLIC_KEY_HEX,
        MISTHUB_ALLOWED_PREFIXES,
        current_release_arch(),
    )?;

    let cancelled = Arc::new(AtomicBool::new(false));
    let zip_bytes = download_archive_streaming(
        &manifest.url,
        manifest.size,
        cancelled,
        Arc::new(|_, _, _| {}),
    )?;
    verify_archive_bytes(&zip_bytes, manifest)?;

    let format = detect_archive_format(&manifest.url)
        .ok_or_else(|| "不支持的 MistHub 更新包格式（仅支持 .zip 与 .dmg）".to_string())?;
    let (staging_root, staged_app, _) = extract_and_verify_bundle(
        &zip_bytes,
        format,
        MISTHUB_BUNDLE_ID,
        Some(&manifest.version),
        current_release_arch(),
        "self",
    )?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let sibling_new = parent_dir.join(format!(".MistHub.app.new-{stamp}"));
    let sibling_old = parent_dir.join(format!(".MistHub.app.old-{stamp}"));

    let cp = Command::new("/usr/bin/ditto")
        .arg(&staged_app)
        .arg(&sibling_new)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&staging_root);
            format!("无法将新版 MistHub 写入目标目录：{e}")
        })?;
    let _ = fs::remove_dir_all(&staging_root);
    if !cp.status.success() {
        let _ = fs::remove_dir_all(&sibling_new);
        return Err("目标目录不可写，无法原地更新 MistHub".to_string());
    }

    let pid = std::process::id();
    let script = r#"
PID="$1"
TARGET="$2"
NEW_APP="$3"
OLD_APP="$4"

for _ in $(seq 1 80); do
  if ! kill -0 "$PID" 2>/dev/null; then
    break
  fi
  sleep 0.1
done

if mv "$TARGET" "$OLD_APP"; then
  if mv "$NEW_APP" "$TARGET"; then
    rm -rf "$OLD_APP"
    /usr/bin/open "$TARGET"
    exit 0
  else
    mv "$OLD_APP" "$TARGET" || true
  fi
fi
rm -rf "$NEW_APP"
exit 1
"#;

    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("misthub-self-updater")
        .arg(pid.to_string())
        .arg(running_bundle)
        .arg(&sibling_new)
        .arg(&sibling_old)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&sibling_new);
            format!("启动自更新脚本失败：{e}")
        })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a locally built application archive"]
    fn verify_pilot_archive() {
        let archive_path = std::env::var("MISTHUB_TEST_ARCHIVE").expect("MISTHUB_TEST_ARCHIVE");
        let bundle_id = std::env::var("MISTHUB_TEST_BUNDLE_ID").expect("MISTHUB_TEST_BUNDLE_ID");
        let arch = std::env::var("MISTHUB_TEST_ARCH").expect("MISTHUB_TEST_ARCH");
        let format = detect_archive_format(&archive_path).expect("ZIP or DMG archive");
        let bytes = fs::read(&archive_path).expect("read packaged archive");
        let (staging_root, _, _) =
            extract_and_verify_bundle(&bytes, format, &bundle_id, None, &arch, "pilot-test")
                .expect("validate archive, app architecture and signature");
        fs::remove_dir_all(staging_root).expect("clean up staged pilot test archive");

        let other_arch = if arch == "arm64" { "x86_64" } else { "arm64" };
        let result = extract_and_verify_bundle(
            &bytes, format, &bundle_id, None, other_arch, "pilot-test-reject",
        );
        assert!(matches!(result, Err(err) if err.contains("架构不匹配")));
    }

    #[test]
    fn test_real_dmg_silent_mount_extract_and_detach() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("misthub-dmg-test-{stamp}"));
        let src_dir = root.join("src");
        let dummy_app = src_dir.join("SampleRust.app/Contents");
        fs::create_dir_all(&dummy_app).unwrap();
        fs::write(dummy_app.join("Info.plist"), b"dummy-plist").unwrap();

        let dmg_path = root.join("SampleRust.dmg");
        let create = Command::new("/usr/bin/hdiutil")
            .args(["create", "-volname", "SampleRust", "-srcfolder"])
            .arg(&src_dir)
            .args(["-ov", "-format", "UDZO"])
            .arg(&dmg_path)
            .output()
            .expect("hdiutil create");
        assert!(
            create.status.success(),
            "hdiutil create failed: {}",
            String::from_utf8_lossy(&create.stderr)
        );

        let dmg_bytes = fs::read(&dmg_path).unwrap();
        let stage_dir = root.join("stage");
        let extracted_app =
            unpack_archive_to_app(&dmg_bytes, ArchiveFormat::Dmg, &stage_dir).expect("unpack dmg");
        assert!(extracted_app.join("Contents/Info.plist").is_file());
        let mount_dir = stage_dir.join("dmg-mount");
        assert!(
            !mount_dir.join("SampleRust.app").exists(),
            "DMG should be detached after extraction"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_find_single_app_bundle_rejects_symlink_app() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("misthub-symlink-app-test-{stamp}"));
        let real_dir = root.join("real");
        let scan_dir = root.join("scan");
        fs::create_dir_all(&real_dir).unwrap();
        fs::create_dir_all(&scan_dir).unwrap();
        std::os::unix::fs::symlink(&real_dir, scan_dir.join("Evil.app")).unwrap();

        assert!(find_single_app_bundle(&scan_dir).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
