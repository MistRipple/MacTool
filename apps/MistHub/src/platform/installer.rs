use mistkit::{bundle, filesystem::Stage};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use misthub::core::catalog::{
    InstallSource, ManagedAppSpec, REGISTRY_RAW_JSON_URL, RemoteReleaseInfo, parse_registry_json,
};
use misthub::core::updater::{
    ArchiveFormat, MAX_ARCHIVE_BYTES, MISTHUB_ALLOWED_PREFIXES, MISTHUB_LATEST_MANIFEST_URL,
    MISTHUB_PUBLIC_KEY_HEX, MISTHUB_SIGNING_PREFIX, UpdateManifest, current_release_arch,
    detect_archive_format, is_newer_version, verify_manifest_with_pubkey,
};
use mistkit::updater::{Archive, transfer};

use crate::platform::{
    actions, load_cached_registry, remote_icon_cache_path, remote_screenshot_cache_path,
    save_cached_registry, terminate_running_app,
};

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

pub fn fetch_url_bytes_blocking(url: &str, timeout: f64, limit: usize) -> Result<Vec<u8>, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let _task = transfer::bytes(url, timeout, limit, false, move |result| {
        let _ = tx.send(result);
    });
    rx.recv().map_err(|_| "网络请求通道中断".to_string())?
}

/// Checks MistHub's own signed `latest.json` against the currently running version & build.
pub fn check_misthub_self_update_blocking(
    current_version: &str,
    current_build: u32,
) -> SelfUpdateCheckResult {
    if MISTHUB_PUBLIC_KEY_HEX.chars().all(|c| c == '0') {
        return SelfUpdateCheckResult::NotConfiguredYet;
    }
    let raw = match fetch_url_bytes_blocking(MISTHUB_LATEST_MANIFEST_URL, 10.0, 256 * 1024) {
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
        current_release_arch(),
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
    if let Ok(bytes) = fetch_url_bytes_blocking(&spec.icon_url, 8.0, 2 * 1024 * 1024)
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
    let bytes = fetch_url_bytes_blocking(url, 12.0, 8 * 1024 * 1024).ok()?;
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

fn fetch_release(spec: &ManagedAppSpec, arch: &str) -> Option<RemoteReleaseInfo> {
    cache_remote_icon_if_needed(spec);
    if !matches!(
        spec.check_platform_support(arch),
        misthub::core::catalog::PlatformSupport::Supported
    ) {
        return None;
    }
    let mut info = RemoteReleaseInfo {
        id: spec.id.clone(),
        name: spec.name.clone(),
        releases_url: spec.releases_url.clone(),
        downloads: spec.github_downloads.filter(|n| *n > 0),
        build: None,
        dmg_url: String::new(),
        zip_url: String::new(),
        version: String::new(),
        min_macos: String::new(),
        size_bytes: None,
        notes: None,
        verified_manifest: None,
    };
    match &spec.install_source {
        InstallSource::Ed25519Manifest {
            manifest_url,
            signing_prefix,
            public_key_hex,
            allowed_download_prefixes,
        } => {
            let raw = fetch_url_bytes_blocking(manifest_url, 10.0, 256 * 1024).ok()?;
            let manifest = UpdateManifest::from_json_bytes(&raw).ok()?;
            let prefixes = allowed_download_prefixes
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            verify_manifest_with_pubkey(&manifest, signing_prefix, public_key_hex, &prefixes, arch)
                .ok()?;
            info.version = manifest.version.clone();
            info.build = Some(manifest.build);
            info.zip_url = manifest.url.clone();
            info.size_bytes = Some(manifest.size);
            info.min_macos = manifest.min_macos.clone();
            info.notes = (!manifest.notes.trim().is_empty()).then(|| manifest.notes.clone());
            info.verified_manifest = Some(manifest);
        }
        InstallSource::VerifiedArchive { .. } | InstallSource::MultiArchArchive { .. } => {
            let asset = spec.resolved_archive_for(arch)?;
            info.version = asset.version;
            info.dmg_url = asset.download_url.clone();
            info.zip_url = asset.download_url;
            info.size_bytes = asset.size_bytes;
            info.min_macos = spec.min_macos.clone();
            info.notes = asset.notes;
        }
        InstallSource::ExternalOnly => return None,
    }
    Some(info)
}

/// Concurrently fetches `MistRipple/misthub-registry` `registry.json` (persisting a local disk
/// cache for offline fallback), every listed app's signed `latest.json` (or verified archive info),
/// remote icons, and MistHub's own update status.
pub fn fetch_all_updates_concurrent(misthub_ver: String, misthub_build: u32) -> SyncSnapshot {
    let arch = current_release_arch();

    // 1. Fetch live public registry and MistHub self-update in parallel
    let registry_handle = std::thread::spawn(|| {
        let raw = fetch_url_bytes_blocking(REGISTRY_RAW_JSON_URL, 9.0, 4 * 1024 * 1024).ok()?;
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

    // Bound simultaneous sessions even for a large community catalog. Each worker borrows
    // its spec, produces one release at a time and never holds the lock across I/O.
    let cursor = std::sync::atomic::AtomicUsize::new(0);
    let results = Mutex::new(HashMap::with_capacity(catalog.len()));
    std::thread::scope(|scope| {
        for _ in 0..catalog.len().min(4) {
            scope.spawn(|| {
                while let Some(spec) = catalog.get(cursor.fetch_add(1, Ordering::Relaxed)) {
                    if let Some(info) = fetch_release(spec, arch) {
                        results.lock().unwrap().insert(spec.id.clone(), info);
                    }
                }
            });
        }
    });
    let remote_map = results.into_inner().unwrap();
    let verified_manifests = remote_map.len();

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

fn download_archive_streaming(
    url: &str,
    expected: Option<u64>,
    cancelled: Arc<AtomicBool>,
    on_progress: ProgressFn,
) -> Result<Archive, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let start = Instant::now();
    let last = std::sync::atomic::AtomicU64::new(0);
    let task = transfer::file(
        url,
        expected,
        MAX_ARCHIVE_BYTES,
        false,
        Some(Box::new(move |count, total| {
            let elapsed = start.elapsed();
            let now = elapsed.as_millis() as u64;
            if count == total || now.saturating_sub(last.load(Ordering::Relaxed)) >= 60 {
                last.store(now, Ordering::Relaxed);
                on_progress(count, total, count as f64 / elapsed.as_secs_f64().max(0.05));
            }
        })),
        move |result| {
            let _ = tx.send(result);
        },
    );
    loop {
        if cancelled.load(Ordering::Acquire) {
            if let Some(task) = task.as_ref() {
                task.cancel();
            }
            return Err("__CANCELLED__".into());
        }
        match rx.recv_timeout(std::time::Duration::from_millis(80)) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return Err("下载会话异常中断".into()),
        }
    }
}

// Managed App Install / Upgrade Pipeline (Ed25519 Manifest OR Registry Verified Archive)
// ---------------------------------------------------------------------------

struct ResolvedDownloadPlan {
    version: String,
    download_url: String,
    expected_sha256: String,
    expected_size: Option<u64>,
    arch: String,
    min_macos: String,
    build: Option<u32>,
    strict_signed: bool,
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
    let support = spec.check_platform_support(arch);
    if !matches!(support, misthub::core::catalog::PlatformSupport::Supported) {
        let msg = spec
            .unsupported_reason_from(&support, misthub::core::Lang::Zh)
            .unwrap_or_else(|| "当前系统或芯片架构不支持此应用".to_string());
        on_stage(InstallStage::Failed(msg));
        return;
    }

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
                    let raw = match fetch_url_bytes_blocking(manifest_url, 12.0, 256 * 1024) {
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
            if let Err(e) = mistkit::bundle::platform(&manifest.arch, &manifest.min_macos) {
                on_stage(InstallStage::Failed(e));
                return;
            }
            ResolvedDownloadPlan {
                version: manifest.version,
                download_url: manifest.url,
                expected_sha256: manifest.sha256,
                expected_size: Some(manifest.size),
                arch: manifest.arch,
                min_macos: manifest.min_macos,
                build: Some(manifest.build),
                strict_signed: true,
            }
        }
        InstallSource::VerifiedArchive { .. } | InstallSource::MultiArchArchive { .. } => {
            let Some(asset) = spec.resolved_archive_for(arch) else {
                on_stage(InstallStage::Failed(
                    spec.unsupported_reason(misthub::core::Lang::Zh)
                        .unwrap_or_else(|| "当前芯片架构暂无可用安装包".to_string()),
                ));
                return;
            };
            ResolvedDownloadPlan {
                version: asset.version,
                download_url: asset.download_url,
                expected_sha256: asset.sha256,
                expected_size: asset.size_bytes,
                arch: asset.arch,
                min_macos: spec.min_macos.clone(),
                build: None,
                strict_signed: false,
            }
        }
        InstallSource::ExternalOnly => {
            on_stage(InstallStage::Failed(
                "该应用未配置校验直装源，请前往官网下载。".to_string(),
            ));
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

    let archive = match download_archive_streaming(
        &plan.download_url,
        plan.expected_size,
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
    let actual_sha = archive.sha256();
    let expected_sha = plan.expected_sha256.trim().to_ascii_lowercase();
    if actual_sha != expected_sha {
        emit(InstallStage::Failed(format!(
            "安装包 SHA-256 校验失败（预期 {expected_sha}，实际 {actual_sha}）"
        )));
        return;
    }

    emit(InstallStage::Extracting);
    match extract_and_atomic_install(&spec, archive.path(), &plan, &emit) {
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
        fs::create_dir_all(mount_point).map_err(|e| format!("无法创建 DMG 临时挂载点：{e}"))?;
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

fn unpack_dmg(stage: &Stage, dmg: &Path) -> Result<PathBuf, String> {
    let guard = DmgMountGuard::attach(dmg, &stage.path().join("dmg-mount"))?;
    let mounted = bundle::single_app(guard.mount_point())?;
    let incoming = stage
        .path()
        .join(mounted.file_name().ok_or("Invalid application name")?);
    let copy = Command::new("/usr/bin/ditto")
        .arg(&mounted)
        .arg(&incoming)
        .output()
        .map_err(|e| e.to_string())?;
    if !copy.status.success() {
        return Err(String::from_utf8_lossy(&copy.stderr).into_owned());
    }
    Ok(incoming)
}

/// Pin an existing installation to its directory. The exclusive stage itself
/// establishes writability, without a probe file or duplicate installation.
fn target_stage(
    system: &Path,
    user: Option<&Path>,
    name: &str,
) -> Result<(PathBuf, Stage), String> {
    if Path::new(name).file_name() != Some(name.as_ref()) || !name.ends_with(".app") {
        return Err("Invalid application name".into());
    }
    let occupied = |dir: &Path| match dir.join(name).symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    };
    let stage_at = |dir: &Path| {
        if !dir.symlink_metadata()?.is_dir() {
            return Err(std::io::Error::other("Invalid application directory"));
        }
        Stage::new(dir).map(|stage| (dir.join(name), stage))
    };
    let has_system = occupied(system)?;
    let has_user = user.map(occupied).transpose()?.unwrap_or(false);
    if has_system && has_user {
        return Err("检测到多个安装位置 / Multiple installed copies".into());
    }
    if !has_user {
        match stage_at(system) {
            Ok(t) => return Ok(t),
            Err(e) if !has_system && e.kind() == std::io::ErrorKind::PermissionDenied => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    let user = user.ok_or("Cannot locate the user Applications directory")?;
    fs::create_dir_all(user).map_err(|e| e.to_string())?;
    stage_at(user).map_err(|e| e.to_string())
}

fn check_upgrade(old: &bundle::Info, new: &bundle::Info) -> Result<(), String> {
    use mistkit::updater::manifest::parse_release_version;
    let parse = |v: &str| parse_release_version(v).ok_or("Cannot compare application versions");
    let order = parse(&new.version)?.cmp_precedence(&parse(&old.version)?);
    if order.is_lt()
        || (order.is_eq()
            && match (old.build, new.build) {
                (Some(a), Some(b)) => b < a,
                _ => return Err("Cannot compare application builds".into()),
            })
    {
        return Err("拒绝安装更低版本 / Refusing downgrade".into());
    }
    Ok(())
}

fn extract_and_atomic_install(
    spec: &ManagedAppSpec,
    archive: &Path,
    plan: &ResolvedDownloadPlan,
    emit: &impl Fn(InstallStage),
) -> Result<String, String> {
    let format = detect_archive_format(&plan.download_url)
        .ok_or_else(|| "不支持的安装包格式（仅支持 .zip 与 .dmg）".to_string())?;
    let user = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
    let (target_app, mut stage) = target_stage(
        Path::new("/Applications"),
        user.as_deref(),
        &spec.app_bundle_name,
    )?;
    let original = bundle::destination(&target_app, &spec.bundle_id)?;
    let old = original
        .map(|_| bundle::inspect(&target_app).ok_or("Cannot inspect installed application"))
        .transpose()?;
    let incoming = match format {
        ArchiveFormat::Zip => bundle::unpack_zip(&stage, archive)?,
        ArchiveFormat::Dmg => unpack_dmg(&stage, archive)?,
    };
    let verified = if plan.strict_signed {
        bundle::verify(
            &incoming,
            &spec.bundle_id,
            &plan.arch,
            &plan.version,
            plan.build,
            &plan.min_macos,
        )?
    } else {
        bundle::verify_community(&incoming, &spec.bundle_id, &plan.arch, &plan.min_macos)?
    };
    if let Some(installed) = &old {
        if plan.strict_signed {
            check_upgrade(installed, &verified)?;
        } else if let (Some(old_v), Some(new_v)) = (
            mistkit::updater::manifest::parse_release_version(&installed.version),
            mistkit::updater::manifest::parse_release_version(&verified.version),
        ) && new_v.cmp_precedence(&old_v).is_lt()
        {
            return Err("拒绝安装更低版本 / Refusing downgrade".into());
        }
    }
    emit(InstallStage::Installing);
    let was_running = crate::platform::is_app_running(&spec.bundle_id);
    if was_running {
        terminate_running_app(&spec.bundle_id);
        if !mistkit::bundle::wait_for_exit(|| crate::platform::is_app_running(&spec.bundle_id)) {
            return Err("应用仍在运行 / Application is still running".into());
        }
    }
    if bundle::destination(&target_app, &spec.bundle_id)? != original
        || bundle::inspect(&target_app) != old
    {
        return Err("目标已变化 / Destination changed".into());
    }
    mistkit::filesystem::install(&mut stage, &incoming, &target_app, original, || {
        if was_running {
            crate::platform::launch_app(&target_app)?;
            mistkit::updater::await_launch(&target_app, &spec.bundle_id)
        } else {
            Ok(())
        }
    })?;
    emit(InstallStage::PostSetup);
    actions::register_with_launch_services(&target_app);

    Ok(verified.version)
}

// ---------------------------------------------------------------------------
// MistHub Self-Update: Verified Download + Detached APFS Atomic Swap & Relaunch
// ---------------------------------------------------------------------------

pub fn stage_and_spawn_misthub_self_update(
    manifest: &UpdateManifest,
    running_bundle: &Path,
) -> Result<(), String> {
    use mistkit::bundle::origin::InstallOrigin;
    match mistkit::bundle::origin::detect(running_bundle, env!("CARGO_PKG_NAME")) {
        InstallOrigin::ReadOnly | InstallOrigin::Development => {
            return Err(
                "请从可写的安装位置启动 MistHub / Please use an installed copy of MistHub.".into(),
            );
        }
        InstallOrigin::Homebrew | InstallOrigin::StandaloneWritable => {}
    }
    verify_manifest_with_pubkey(
        manifest,
        MISTHUB_SIGNING_PREFIX,
        MISTHUB_PUBLIC_KEY_HEX,
        MISTHUB_ALLOWED_PREFIXES,
        current_release_arch(),
    )?;

    let cancelled = Arc::new(AtomicBool::new(false));
    let archive = download_archive_streaming(
        &manifest.url,
        Some(manifest.size),
        cancelled,
        Arc::new(|_, _, _| {}),
    )?;

    mistkit::updater::prepare(running_bundle, &archive, &manifest.to_pretty_json())?.commit(&[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_real_dmg_silent_mount_extract_and_detach() {
        let fixture = Stage::new(&std::env::temp_dir()).unwrap();
        let root = fixture.path();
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

        let stage = Stage::new(root).unwrap();
        let file = fs::File::open(&dmg_path).unwrap();
        let size = file.metadata().unwrap().len();
        let payload = Archive::read_exact(file, size).unwrap();
        let extracted_app = unpack_dmg(&stage, payload.path()).expect("unpack staged dmg");
        assert!(extracted_app.join("Contents/Info.plist").is_file());
        let mount_dir = stage.path().join("dmg-mount");
        assert!(
            !mount_dir.join("SampleRust.app").exists(),
            "DMG should be detached after extraction"
        );
    }

    #[test]
    fn target_is_unique_and_pinned_to_the_original_folder() {
        let fixture = Stage::new(&std::env::temp_dir()).unwrap();
        let s = fixture.path().join("system");
        let u = fixture.path().join("user");
        fs::create_dir(&s).unwrap();
        let target = || target_stage(&s, Some(&u), "A.app");
        assert_eq!(target().unwrap().0, s.join("A.app"));
        fs::create_dir_all(u.join("A.app")).unwrap();
        assert_eq!(target().unwrap().0, u.join("A.app"));
        fs::create_dir(s.join("A.app")).unwrap();
        assert!(target().is_err());
        assert!(target_stage(&s, None, "../A.app").is_err());
    }

    #[test]
    fn archive_downgrade_checked_against_actual_build() {
        let info = |version: &str, build| bundle::Info {
            id: "dev.example".into(),
            version: version.to_owned(),
            build,
            minimum: "13.0".into(),
            executable: "sample".into(),
        };
        let old = info("1.2.0", Some(6));
        assert!(check_upgrade(&old, &info("1.2", Some(5))).is_err());
        assert!(check_upgrade(&old, &info("1.2", None)).is_err());
        assert!(check_upgrade(&old, &info("invalid", Some(7))).is_err());
        assert!(check_upgrade(&old, &info("1.3", Some(1))).is_ok());
    }

    #[test]
    fn test_find_single_app_bundle_rejects_symlink_app() {
        let fixture = Stage::new(&std::env::temp_dir()).unwrap();
        let root = fixture.path();
        let real_dir = root.join("real");
        let scan_dir = root.join("scan");
        fs::create_dir_all(&real_dir).unwrap();
        fs::create_dir_all(&scan_dir).unwrap();
        std::os::unix::fs::symlink(&real_dir, scan_dir.join("Evil.app")).unwrap();

        assert!(bundle::single_app(&scan_dir).is_err());
        fs::create_dir(scan_dir.join("Valid.app")).unwrap();
        assert!(bundle::single_app(&scan_dir).is_err());
    }
}
