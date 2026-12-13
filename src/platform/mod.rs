pub mod actions;
pub mod github_auth;
pub mod installer;

use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSRunningApplication, NSWorkspace};
use objc2_foundation::{
    NSBundle, NSData, NSDictionary, NSFileManager, NSNumber, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString, NSURL, NSUserDefaults,
};

use misthub::core::Lang;
use misthub::core::catalog::{LocalAppInfo, ManagedAppSpec};

const PREF_LANGUAGE: &str = "misthubLanguage";

pub fn load_language_pref() -> Lang {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_LANGUAGE);
    if let Some(val) = defaults.stringForKey(&key) {
        return Lang::from_code(&val.to_string());
    }
    Lang::Zh
}

pub fn save_language_pref(lang: Lang) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_LANGUAGE);
    let val = NSString::from_str(lang.as_code());
    unsafe {
        defaults.setObject_forKey(Some(&val), &key);
    }
}

/// Reads MistHub's own `(CFBundleShortVersionString, CFBundleVersion, bundlePath)`.
pub fn current_bundle_info() -> (String, u32, PathBuf) {
    let bundle = NSBundle::mainBundle();
    let bundle_path = PathBuf::from(bundle.bundlePath().to_string());
    let short_ver = read_ns_bundle_string(&bundle, "CFBundleShortVersionString")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let build_num = read_ns_bundle_string(&bundle, "CFBundleVersion")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(1);
    (short_ver, build_num, bundle_path)
}

fn read_ns_bundle_string(bundle: &NSBundle, key: &str) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let val = bundle.objectForInfoDictionaryKey(&ns_key)?;
    val.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// Reads any XML or binary `.plist` directly in-process via `NSPropertyListSerialization`
/// (zero subprocess forks and zero `NSBundle` stale caching).
fn read_plist_dict(plist_path: &Path) -> Result<Retained<NSDictionary>, String> {
    let bytes = fs::read(plist_path).map_err(|e| format!("无法读取 Info.plist：{e}"))?;
    let data = NSData::with_bytes(&bytes);
    let obj = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            NSPropertyListMutabilityOptions::Immutable,
            std::ptr::null_mut(),
        )
    }
    .map_err(|e| format!("Info.plist 解析失败：{}", e.localizedDescription()))?;
    obj.downcast::<NSDictionary>()
        .map_err(|_| "Info.plist 根节点不是字典结构。".to_string())
}

fn plist_string(dict: &NSDictionary, key: &str) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let key_obj: &AnyObject = &ns_key;
    let val = dict.objectForKey(key_obj)?;
    if let Ok(s) = val.clone().downcast::<NSString>() {
        return Some(s.to_string());
    }
    if let Ok(n) = val.downcast::<NSNumber>() {
        return Some(n.stringValue().to_string());
    }
    None
}

fn plist_subdict(dict: &NSDictionary, key: &str) -> Option<Retained<NSDictionary>> {
    let ns_key = NSString::from_str(key);
    let key_obj: &AnyObject = &ns_key;
    let val = dict.objectForKey(key_obj)?;
    val.downcast::<NSDictionary>().ok()
}

/// Freshly reads `Contents/Info.plist` natively in-process (zero forks, zero `NSBundle` cache).
pub fn read_app_plist_info(app_path: &Path) -> Option<(String, String, u32)> {
    let plist_path = app_path.join("Contents/Info.plist");
    if !plist_path.is_file() {
        return None;
    }
    let dict = read_plist_dict(&plist_path).ok()?;
    let bundle_id = plist_string(&dict, "CFBundleIdentifier")?;
    let short_ver =
        plist_string(&dict, "CFBundleShortVersionString").unwrap_or_else(|| "0.0.0".to_string());
    let build = plist_string(&dict, "CFBundleVersion")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(1);
    Some((bundle_id, short_ver, build))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedAppBundle {
    pub bundle_name: String,
    pub display_name: String,
    pub bundle_id: String,
    pub version: String,
    pub min_macos: Option<String>,
    pub is_signed: bool,
    pub finder_sync_ext_id: Option<String>,
}

/// Inspects a user-selected local `.app` bundle natively via `NSPropertyListSerialization`
/// so developers can auto-fill exact `CFBundleIdentifier` and display name when submitting.
pub fn inspect_app_bundle_for_submission(app_path: &Path) -> Result<InspectedAppBundle, String> {
    let ext = app_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if !ext.eq_ignore_ascii_case("app") || !app_path.is_dir() {
        return Err("请选择扩展名为 .app 的 macOS 应用包。".to_string());
    }
    let plist_path = app_path.join("Contents/Info.plist");
    if !plist_path.is_file() {
        return Err("所选 .app 缺少 Contents/Info.plist，无法读取 Bundle ID。".to_string());
    }

    let dict = read_plist_dict(&plist_path)?;

    let bundle_id = plist_string(&dict, "CFBundleIdentifier")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Contents/Info.plist 中未找到 CFBundleIdentifier。".to_string())?;

    let bundle_name = app_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("App.app")
        .to_string();
    let stem = app_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("App")
        .to_string();

    let display_name = plist_string(&dict, "CFBundleDisplayName")
        .or_else(|| plist_string(&dict, "CFBundleName"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(stem);

    let version = plist_string(&dict, "CFBundleShortVersionString")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0.1.0".to_string());

    let min_macos = plist_string(&dict, "LSMinimumSystemVersion")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let is_signed = verify_codesign_integrity(app_path);

    // Optional check: detect embedded Finder Sync extension in Contents/PlugIns/*.appex (zero forks)
    let mut finder_sync_ext_id = None;
    let plugins_dir = app_path.join("Contents/PlugIns");
    if let Ok(entries) = fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("appex") {
                let ext_plist = p.join("Contents/Info.plist");
                if let Ok(ext_dict) = read_plist_dict(&ext_plist)
                    && let Some(ns_ext) = plist_subdict(&ext_dict, "NSExtension")
                    && plist_string(&ns_ext, "NSExtensionPointIdentifier").as_deref()
                        == Some("com.apple.FinderSync")
                    && let Some(eid) = plist_string(&ext_dict, "CFBundleIdentifier")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                {
                    finder_sync_ext_id = Some(eid);
                    break;
                }
            }
        }
    }

    Ok(InspectedAppBundle {
        bundle_name,
        display_name,
        bundle_id,
        version,
        min_macos,
        is_signed,
        finder_sync_ext_id,
    })
}

pub fn is_app_running(bundle_id: &str) -> bool {
    let ns_id = NSString::from_str(bundle_id);
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&ns_id);
    !apps.is_empty()
}

pub fn terminate_running_app(bundle_id: &str) {
    let ns_id = NSString::from_str(bundle_id);
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&ns_id);
    for i in 0..apps.count() {
        let app = apps.objectAtIndex(i);
        let _ = app.terminate();
    }
}

pub fn candidate_app_paths(bundle_name: &str) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("/Applications").join(bundle_name)];
    if let Ok(home) = std::env::var("HOME") {
        paths.push(PathBuf::from(home).join("Applications").join(bundle_name));
    }
    paths
}

pub fn inspect_local_app(spec: &ManagedAppSpec) -> Option<LocalAppInfo> {
    for path in candidate_app_paths(&spec.app_bundle_name) {
        if !path.is_dir() {
            continue;
        }
        if let Some((bid, version, build)) = read_app_plist_info(&path)
            && (bid.eq_ignore_ascii_case(&spec.bundle_id) || spec.bundle_id.is_empty())
        {
            let has_quarantine = has_quarantine_flag(&path);
            return Some(LocalAppInfo {
                via_homebrew: mistkit::origin::managed_by_homebrew(&path, &spec.cask_name),
                path,
                version,
                build,
                has_quarantine,
            });
        }
    }
    None
}

pub fn scan_local_apps(specs: &[ManagedAppSpec]) -> HashMap<String, LocalAppInfo> {
    let mut map = HashMap::new();
    for spec in specs {
        if let Some(info) = inspect_local_app(spec) {
            map.insert(spec.id.clone(), info);
        }
    }
    map
}

pub fn launch_app(app_path: &Path) -> Result<(), String> {
    let out = Command::new("/usr/bin/open")
        .arg(app_path)
        .output()
        .map_err(|e| format!("无法启动应用: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("启动应用失败: {}", stderr.trim()));
    }
    Ok(())
}

pub fn reveal_in_finder(path: &Path) -> bool {
    Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .status()
        .is_ok_and(|s| s.success())
}

pub fn open_external_url(url_str: &str) -> bool {
    let ns_str = NSString::from_str(url_str);
    let Some(url) = NSURL::URLWithString(&ns_str) else {
        return false;
    };
    NSWorkspace::sharedWorkspace().openURL(&url)
}

pub fn copy_text_to_pasteboard(text: &str) -> bool {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let ns_str = NSString::from_str(text);
    unsafe { pb.setString_forType(&ns_str, NSPasteboardTypeString) }
}

// ---------------------------------------------------------------------------
// App Launch Health Diagnostics, Quarantine Repair & Store Cache Management
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppHealthReport {
    pub app_id: String,
    pub name: String,
    pub path: PathBuf,
    pub has_quarantine: bool,
    pub signature_ok: bool,
}

impl AppHealthReport {
    pub fn is_healthy(&self) -> bool {
        !self.has_quarantine && self.signature_ok
    }
}

/// Checks whether a `.app` bundle carries `com.apple.quarantine` directly via Darwin `getxattr`
/// (zero subprocess forks, ~0.01ms syscall).
pub fn has_quarantine_flag(path: &Path) -> bool {
    unsafe extern "C" {
        fn getxattr(
            path: *const std::ffi::c_char,
            name: *const std::ffi::c_char,
            value: *mut std::ffi::c_void,
            size: usize,
            position: u32,
            options: std::ffi::c_int,
        ) -> isize;
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe {
        getxattr(
            c_path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            0,
        ) >= 0
    }
}

/// Verifies strict Mach-O code signature integrity (`codesign --verify --deep --strict`).
pub fn verify_codesign_integrity(path: &Path) -> bool {
    Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(path)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Builds a copy-ready Terminal command to clear `com.apple.quarantine` on an app bundle.
pub fn quarantine_fix_command(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
    {
        format!("xattr -dr com.apple.quarantine {s}")
    } else {
        let escaped = s.replace('\'', "'\\''");
        format!("xattr -dr com.apple.quarantine '{escaped}'")
    }
}

/// User-initiated removal of `com.apple.quarantine` on a specific `.app` bundle.
/// Tries direct user-level `xattr -dr` first (succeeds immediately for user-owned apps);
/// if permissions block it (e.g., root-owned bundle), transparently falls back to macOS's
/// native Touch ID / administrator authorization prompt via `osascript` using `argv`
/// (zero shell/AppleScript string interpolation).
pub fn clear_quarantine_flag(path: &Path) -> Result<(), String> {
    let out = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(path)
        .output()
        .map_err(|e| format!("无法执行 xattr：{e}"))?;

    if out.status.success() && !has_quarantine_flag(path) {
        return Ok(());
    }

    // Fallback: native macOS admin/Touch ID authorization dialog when the app bundle requires elevation
    if has_quarantine_flag(path) && is_valid_app_bundle_path(path) {
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let script = r#"on run argv
    set targetPath to item 1 of argv
    do shell script "/usr/bin/xattr -dr com.apple.quarantine " & quoted form of targetPath with administrator privileges
end run"#;
        let osa = Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(script)
            .arg("--")
            .arg(&canonical)
            .output()
            .map_err(|e| format!("无法调起系统管理员授权窗口：{e}"))?;

        if !osa.status.success() {
            let stderr = String::from_utf8_lossy(&osa.stderr);
            if stderr.contains("-128") || stderr.to_ascii_lowercase().contains("user canceled") {
                return Err("已取消系统管理员授权".to_string());
            }
            let msg = stderr.trim();
            if !msg.is_empty() {
                return Err(format!("管理员授权解除隔离失败：{msg}"));
            }
        }
    }

    if has_quarantine_flag(path) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        if !msg.is_empty() {
            return Err(format!("解除隔离标记失败：{msg}"));
        }
        return Err("隔离标记仍存在（请检查应用目录权限或复制命令在终端运行）".to_string());
    }
    Ok(())
}

fn is_valid_app_bundle_path(path: &Path) -> bool {
    path.is_dir() && path.extension().and_then(|e| e.to_str()) == Some("app")
}

/// Opens macOS System Settings -> Privacy & Security so users can click "Open Anyway".
pub fn open_privacy_security_settings() -> bool {
    for url in [
        "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension",
        "x-apple.systempreferences:com.apple.preference.security?Privacy",
        "x-apple.systempreferences:com.apple.preference.security",
    ] {
        if open_external_url(url) {
            return true;
        }
    }
    false
}

/// Scans MistHub itself plus every installed catalog app for quarantine flags & signature integrity.
pub fn diagnose_all_installed_apps(
    specs: &[ManagedAppSpec],
    local_map: &HashMap<String, LocalAppInfo>,
) -> Vec<AppHealthReport> {
    let mut reports = Vec::new();

    // 1. MistHub itself (prefer /Applications/MistHub.app if installed, else running bundle)
    let (_, _, running_bundle) = current_bundle_info();
    let self_path = if Path::new("/Applications/MistHub.app").is_dir() {
        PathBuf::from("/Applications/MistHub.app")
    } else {
        running_bundle
    };
    if self_path.is_dir() && self_path.extension().is_some_and(|e| e == "app") {
        reports.push(AppHealthReport {
            app_id: "misthub".to_string(),
            name: "MistHub".to_string(),
            has_quarantine: has_quarantine_flag(&self_path),
            signature_ok: verify_codesign_integrity(&self_path),
            path: self_path,
        });
    }

    // 2. All installed catalog apps
    for spec in specs {
        if let Some(local) = local_map.get(&spec.id) {
            reports.push(AppHealthReport {
                app_id: spec.id.clone(),
                name: spec.name.clone(),
                has_quarantine: has_quarantine_flag(&local.path),
                signature_ok: verify_codesign_integrity(&local.path),
                path: local.path.clone(),
            });
        }
    }

    reports
}

pub fn store_cache_dir() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    Some(PathBuf::from(home).join("Library/Caches/dev.misthub.app"))
}

pub fn registry_cache_path() -> Option<PathBuf> {
    store_cache_dir().map(|d| d.join("registry_cache.json"))
}

pub fn load_cached_registry() -> Option<Vec<ManagedAppSpec>> {
    let path = registry_cache_path()?;
    let bytes = fs::read(path).ok()?;
    misthub::core::catalog::parse_registry_json(&bytes).ok()
}

pub fn save_cached_registry(raw: &[u8]) {
    let Some(path) = registry_cache_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, raw).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

pub fn store_cache_size_bytes() -> u64 {
    store_cache_dir().map(|p| dir_or_file_size(&p)).unwrap_or(0)
}

pub fn clear_store_cache() -> Result<u64, String> {
    let Some(dir) = store_cache_dir() else {
        return Ok(0);
    };
    if !dir.exists() {
        return Ok(0);
    }
    let before = dir_or_file_size(&dir);
    let entries = fs::read_dir(&dir).map_err(|e| format!("读取缓存目录失败：{e}"))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let _ = fs::remove_dir_all(&p);
        } else {
            let _ = fs::remove_file(&p);
        }
    }
    Ok(before)
}

#[derive(Debug, Clone)]
pub struct ResidualItem {
    reviewed: mistkit::files::Reviewed,
    pub path: PathBuf,
    pub display_path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ResidualScan {
    pub items: Vec<ResidualItem>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UninstallMode {
    AppOnly,
    AppAndData,
}

#[derive(Debug, Clone, Copy)]
pub struct UninstallReport {
    pub skipped: usize,
    pub trashed_residuals: usize,
}

/// Exact, allowlisted per-app residual paths inside `~/Library` (never fuzzy-matched).
fn exact_residual_candidates(spec: &ManagedAppSpec, home: &Path) -> Vec<PathBuf> {
    if !spec.residual_paths.is_empty() {
        return spec
            .residual_paths
            .iter()
            .filter(|p| misthub::core::catalog::is_safe_residual_path(p))
            .map(|p| home.join(p))
            .collect();
    }
    let lib = home.join("Library");
    vec![
        lib.join("Application Support").join(&spec.name),
        lib.join("Preferences")
            .join(format!("{}.plist", spec.bundle_id)),
        lib.join("Caches").join(&spec.bundle_id),
        lib.join("Saved Application State")
            .join(format!("{}.savedState", spec.bundle_id)),
    ]
}

pub fn remote_icon_cache_path(app_id: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let safe_id: String = app_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe_id.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join("Library/Caches/dev.misthub.app/icons")
            .join(format!("{safe_id}.png")),
    )
}

pub fn screenshot_ext_from_url(url: &str) -> &'static str {
    let clean = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if clean.ends_with(".png") {
        "png"
    } else if clean.ends_with(".webp") {
        "webp"
    } else if clean.ends_with(".gif") {
        "gif"
    } else {
        "jpg"
    }
}

pub fn remote_screenshot_cache_path(app_id: &str, idx: usize, url: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let safe_id: String = app_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe_id.is_empty() {
        return None;
    }
    let ext = screenshot_ext_from_url(url);
    Some(
        PathBuf::from(home)
            .join("Library/Caches/dev.misthub.app/screenshots")
            .join(format!("{safe_id}_{idx}.{ext}")),
    )
}

fn dir_or_file_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return meta.len();
    }
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        if visited > 10_000 {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            let p = entry.path();
            let Ok(m) = fs::symlink_metadata(&p) else {
                continue;
            };
            if m.file_type().is_symlink() || m.is_file() {
                total = total.saturating_add(m.len());
            } else if m.is_dir() {
                stack.push(p);
            }
        }
    }
    total
}

pub fn scan_app_residuals(spec: &ManagedAppSpec) -> ResidualScan {
    let Ok(home_str) = std::env::var("HOME") else {
        return ResidualScan {
            items: Vec::new(),
            total_bytes: 0,
        };
    };
    let home = PathBuf::from(&home_str);
    let mut items = Vec::new();
    let mut total_bytes = 0u64;

    for candidate in exact_residual_candidates(spec, &home) {
        if fs::symlink_metadata(&candidate).is_err() {
            continue;
        }
        let Ok(reviewed) = mistkit::files::Reviewed::capture(&candidate) else {
            continue;
        };
        let size_bytes = reviewed.bytes;
        total_bytes = total_bytes.saturating_add(size_bytes);
        let display_path = candidate
            .strip_prefix(&home)
            .map(|rel| format!("~/{}", rel.display()))
            .unwrap_or_else(|_| candidate.display().to_string());
        items.push(ResidualItem {
            reviewed,
            path: candidate,
            display_path,
            size_bytes,
        });
    }

    ResidualScan { items, total_bytes }
}

fn trash_path(path: &Path) -> Result<(), String> {
    let path_str = path.to_string_lossy();
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path_str));
    let fm = NSFileManager::defaultManager();
    fm.trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| {
            format!(
                "移入废纸篓失败（{}）：{}",
                path.display(),
                e.localizedDescription()
            )
        })
}

/// Gracefully terminates the running app and safely moves the `.app` (and optionally
/// its exact scanned residuals) into Trash.
pub fn uninstall_app_to_trash(
    spec: &ManagedAppSpec,
    app_path: &Path,
    mode: UninstallMode,
    original: mistkit::files::Identity,
    residuals: &[ResidualItem],
) -> Result<UninstallReport, String> {
    let validate = || {
        mistkit::bundle::destination(app_path, &spec.bundle_id).is_ok_and(|v| v == Some(original))
    };
    if !validate() {
        return Err("应用路径已变化，请重新检查 / Application changed".into());
    }
    let unique = || {
        std::env::var_os("HOME").is_some_and(|h| {
            mistkit::bundle::exclusive_owner(
                app_path,
                std::slice::from_ref(&spec.bundle_id),
                Path::new(&h),
            )
        })
    };
    if is_app_running(&spec.bundle_id) {
        if !unique() {
            return Err("请先退出应用的所有副本 / Quit all copies first".into());
        }
        terminate_running_app(&spec.bundle_id);
    }
    if !mistkit::bundle::wait_for_exit(|| is_app_running(&spec.bundle_id)) || !validate() {
        return Err("应用已更改或仍在运行 / App changed or still running".into());
    }
    trash_path(app_path)?;
    let mut report = UninstallReport {
        trashed_residuals: 0,
        skipped: 0,
    };
    if mode == UninstallMode::AppAndData {
        for item in residuals {
            if unique()
                && matches!(app_path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
                && !is_app_running(&spec.bundle_id)
                && item.reviewed.matches(&item.path)
                && trash_path(&item.path).is_ok()
            {
                report.trashed_residuals += 1
            } else {
                report.skipped += 1
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quarantine_fix_command_quoting() {
        assert_eq!(
            quarantine_fix_command(Path::new("/Applications/MistHub.app")),
            "xattr -dr com.apple.quarantine /Applications/MistHub.app"
        );
        assert_eq!(
            quarantine_fix_command(Path::new("/Applications/My Rust App.app")),
            "xattr -dr com.apple.quarantine '/Applications/My Rust App.app'"
        );
    }

    #[test]
    fn test_inspect_app_bundle_for_submission() {
        let tmp = std::env::temp_dir().join(format!("misthub_inspect_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let app_dir = tmp.join("DemoRust.app");
        let contents = app_dir.join("Contents");
        fs::create_dir_all(&contents).unwrap();
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.mistripple.demorust</string>
  <key>CFBundleDisplayName</key><string>DemoRust</string>
  <key>CFBundleShortVersionString</key><string>1.2.3</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
</dict>
</plist>"#;
        fs::write(contents.join("Info.plist"), plist).unwrap();

        let info = inspect_app_bundle_for_submission(&app_dir).unwrap();
        assert_eq!(info.bundle_name, "DemoRust.app");
        assert_eq!(info.display_name, "DemoRust");
        assert_eq!(info.bundle_id, "dev.mistripple.demorust");
        assert_eq!(info.version, "1.2.3");
        assert_eq!(info.min_macos.as_deref(), Some("13.0"));
        assert!(info.finder_sync_ext_id.is_none());

        assert!(inspect_app_bundle_for_submission(&tmp).is_err());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_is_valid_app_bundle_path() {
        let tmp = std::env::temp_dir().join("misthub-valid-app-path-test");
        let _ = fs::remove_dir_all(&tmp);
        let app_dir = tmp.join("Sample.app");
        let plain_dir = tmp.join("PlainFolder");
        let fake_file = tmp.join("NotADir.app");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&plain_dir).unwrap();
        fs::write(&fake_file, b"nope").unwrap();

        assert!(is_valid_app_bundle_path(&app_dir));
        assert!(!is_valid_app_bundle_path(&plain_dir));
        assert!(!is_valid_app_bundle_path(&fake_file));

        let _ = fs::remove_dir_all(&tmp);
    }
}
