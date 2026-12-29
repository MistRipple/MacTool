//! Shared macOS installed-application inventory, bound-residual discovery,
//! and safe uninstall/cleanup execution shared by Tido and MistHub.
//!
//! Safety invariants:
//! - Only discovers regular, non-symlink `.app` bundles under `/Applications` and `~/Applications`.
//! - Counts installations across `/Applications`, `~/Applications`, `/System/Applications`,
//!   `/Library/Input Methods`, `~/Library/Input Methods`, and `/Library/PreferencePanes` so
//!   shared `~/Library` data is never unlocked when multiple copies share a Bundle ID.
//! - Protects Apple system bundles (`com.apple.*`) and social/messaging chat histories
//!   (WeChat, QQ, Telegram, Slack, Discord, Feishu, DingTalk, WhatsApp, LINE, Teams, Signal).
//! - Re-verifies `Identity` (dev/ino) and running-app state right before deletion, and keeps
//!   bound residuals intact if moving/deleting the `.app` itself fails.

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::macos::fs::MetadataExt as MacMeta,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

use objc2_app_kit::NSRunningApplication;
use objc2_foundation::{NSFileManager, NSString, NSURL};

use crate::{bundle, filesystem::Identity};

/// Standard `~/Library` subdirectories bound by Bundle ID.
pub const RESIDUAL_LIB_SUBDIRS: [&str; 10] = [
    "Caches",
    "Logs",
    "Preferences",
    "Application Support",
    "Saved Application State",
    "HTTPStorages",
    "WebKit",
    "Containers",
    "Application Scripts",
    "LaunchAgents",
];

/// Sensitive messaging/chat containers whose user chat histories are never auto-exposed
/// as disposable residual cleanup items.
pub const PROTECTED_SOCIAL_DATA: &[(&str, &[&str])] = &[
    (
        "WeChat",
        &[
            "Containers/com.tencent.xinWeChat",
            "Containers/com.tencent.WeChat",
            "Application Support/com.tencent.xinWeChat",
            "Group Containers/5A4RE8SF68.com.tencent.xinWeChat",
        ],
    ),
    (
        "WeCom",
        &[
            "Containers/com.tencent.WeWorkMac",
            "Group Containers/88L2Q4487U.com.tencent.WeWorkMac",
            "Application Support/WXWork",
        ],
    ),
    (
        "QQ",
        &[
            "Containers/com.tencent.qq",
            "Application Support/QQ",
            "Application Support/com.tencent.qq",
            "Containers/com.tencent.mqq",
        ],
    ),
    (
        "Telegram",
        &[
            "Application Support/Telegram Desktop",
            "Group Containers/6N38VWS5BX.ru.keepcoder.Telegram",
            "Containers/ru.keepcoder.Telegram",
            "Containers/org.telegram.desktop",
        ],
    ),
    (
        "Slack",
        &[
            "Application Support/Slack",
            "Containers/com.tinyspeck.slackmacgap",
        ],
    ),
    (
        "Discord",
        &[
            "Application Support/discord",
            "Application Support/discordptb",
            "Application Support/discordcanary",
        ],
    ),
    (
        "Feishu",
        &[
            "Application Support/LarkShell",
            "Application Support/Feishu",
            "Application Support/Lark",
            "Containers/com.bytedance.feishu",
            "Containers/com.bytedance.lark",
        ],
    ),
    (
        "DingTalk",
        &[
            "Containers/com.alibaba.DingTalkMac",
            "Application Support/DingTalkMac",
            "Application Support/DingTalk",
        ],
    ),
    (
        "WhatsApp",
        &[
            "Group Containers/group.net.whatsapp.WhatsApp.shared",
            "Containers/net.whatsapp.WhatsApp",
            "Application Support/WhatsApp",
        ],
    ),
    (
        "LINE",
        &[
            "Containers/jp.naver.line.mac",
            "Group Containers/VUTU7AKEUR.jp.naver.line.mac",
        ],
    ),
    (
        "Teams",
        &[
            "Group Containers/UBF8T346G9.com.microsoft.teams",
            "Containers/com.microsoft.teams2",
            "Application Support/Microsoft/Teams",
        ],
    ),
    ("Signal", &["Application Support/Signal"]),
];

pub fn valid_bundle_id(id: &str) -> bool {
    id.contains('.')
        && id.len() < 256
        && id.split('.').all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// Return `id` followed by any stripped host Bundle IDs for common updater/helper suffixes
/// (e.g. `com.microsoft.VSCode.ShipIt` -> `com.microsoft.VSCode`).
pub fn host_bundle_ids(id: &str) -> Vec<&str> {
    const HELPER_SUFFIXES: &[&str] = &[
        ".shipit",
        ".helper",
        ".renderer",
        ".gpu",
        ".plugin",
        ".alerts",
        ".updater",
        ".autoupdate",
        ".squirrel",
        ".lssharedfilelist",
    ];
    let mut out = Vec::with_capacity(3);
    if id.is_empty() {
        return out;
    }
    out.push(id);
    let mut cur = id;
    for _ in 0..2 {
        let lower = cur.to_ascii_lowercase();
        let Some(suffix) = HELPER_SUFFIXES.iter().find(|&&s| lower.ends_with(s)) else {
            break;
        };
        let prefix = &cur[..cur.len() - suffix.len()];
        if !valid_bundle_id(prefix) || prefix.matches('.').count() < 2 {
            break;
        }
        out.push(prefix);
        cur = prefix;
    }
    out
}

pub fn is_protected_bundle_id(id: &str) -> bool {
    let low = id.trim().to_ascii_lowercase();
    low.is_empty() || low == "com.apple" || low.starts_with("com.apple.")
}

fn starts_with_ci(rel: &Path, prefix: &str) -> bool {
    let mut rel_it = rel.components();
    for seg in Path::new(prefix).components() {
        let Some(cur) = rel_it.next() else {
            return false;
        };
        if !cur.as_os_str().eq_ignore_ascii_case(seg.as_os_str()) {
            return false;
        }
    }
    true
}

pub fn is_social_path(library_dir: &Path, path: &Path) -> bool {
    path.strip_prefix(library_dir).is_ok_and(|rel| {
        PROTECTED_SOCIAL_DATA
            .iter()
            .any(|(_, dirs)| dirs.iter().any(|d| starts_with_ci(rel, d)))
    })
}

pub fn is_social_container_id(bundle_id: &str) -> bool {
    let suffix = format!("/{}", bundle_id.to_ascii_lowercase());
    PROTECTED_SOCIAL_DATA.iter().any(|(_, dirs)| {
        dirs.iter()
            .any(|d| d.to_ascii_lowercase().ends_with(&suffix))
    })
}

pub fn is_bundle_running(bundle_id: &str) -> bool {
    if bundle_id.is_empty() {
        return false;
    }
    host_bundle_ids(bundle_id).into_iter().any(|candidate| {
        !NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
            candidate,
        ))
        .is_empty()
    })
}

pub fn terminate_bundle(bundle_id: &str) {
    if bundle_id.is_empty() {
        return;
    }
    for candidate in host_bundle_ids(bundle_id) {
        let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str(candidate),
        );
        for app in running.iter() {
            app.terminate();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResidualKind {
    ApplicationSupport,
    Preferences,
    Caches,
    Containers,
    GroupContainers,
    SavedState,
    Logs,
    LaunchAgents,
    HttpStorages,
    WebKit,
    ApplicationScripts,
}

impl ResidualKind {
    pub fn from_subdir(sub: &str) -> Option<Self> {
        match sub {
            "Application Support" => Some(Self::ApplicationSupport),
            "Preferences" => Some(Self::Preferences),
            "Caches" => Some(Self::Caches),
            "Containers" => Some(Self::Containers),
            "Group Containers" => Some(Self::GroupContainers),
            "Saved Application State" => Some(Self::SavedState),
            "Logs" => Some(Self::Logs),
            "LaunchAgents" => Some(Self::LaunchAgents),
            "HTTPStorages" => Some(Self::HttpStorages),
            "WebKit" => Some(Self::WebKit),
            "Application Scripts" => Some(Self::ApplicationScripts),
            _ => None,
        }
    }

    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::ApplicationSupport, true) => "应用数据",
            (Self::ApplicationSupport, false) => "App Support",
            (Self::Preferences, true) => "偏好配置",
            (Self::Preferences, false) => "Preferences",
            (Self::Caches, true) => "缓存",
            (Self::Caches, false) => "Caches",
            (Self::Containers, true) => "沙盒容器",
            (Self::Containers, false) => "Containers",
            (Self::GroupContainers, true) => "共享容器",
            (Self::GroupContainers, false) => "Group Containers",
            (Self::SavedState, true) => "窗口状态",
            (Self::SavedState, false) => "Saved State",
            (Self::Logs, true) => "日志",
            (Self::Logs, false) => "Logs",
            (Self::LaunchAgents, true) => "启动项",
            (Self::LaunchAgents, false) => "LaunchAgents",
            (Self::HttpStorages, true) => "网络缓存",
            (Self::HttpStorages, false) => "HTTPStorages",
            (Self::WebKit, true) => "WebKit 缓存",
            (Self::WebKit, false) => "WebKit",
            (Self::ApplicationScripts, true) => "应用脚本",
            (Self::ApplicationScripts, false) => "App Scripts",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidualEntry {
    pub kind: ResidualKind,
    pub path: PathBuf,
    pub bytes: u64,
    pub identity: Identity,
    pub from_curated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAppEntry {
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub path: PathBuf,
    pub app_bytes: u64,
    pub identity: Identity,
    pub sole_owner: bool,
    pub is_running: bool,
    pub is_user_dir: bool,
    pub residuals: Vec<ResidualEntry>,
}

impl InstalledAppEntry {
    pub fn residual_bytes(&self) -> u64 {
        self.residuals.iter().map(|r| r.bytes).sum()
    }

    pub fn total_bytes(&self) -> u64 {
        self.app_bytes.saturating_add(self.residual_bytes())
    }
}

#[derive(Debug, Clone, Default)]
pub struct AppInventoryReport {
    pub apps: Vec<InstalledAppEntry>,
    pub incomplete: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RemoveMode {
    #[default]
    Trash,
    Permanent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveFailure {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoveSummary {
    pub removed_count: usize,
    pub freed_bytes: u64,
    pub failures: Vec<RemoveFailure>,
}

/// Computes the exact list of Bundle-ID-bound `~/Library` candidate paths for an app,
/// honoring social container exclusions.
pub fn related_library_candidates(
    library_dir: &Path,
    bundle_id: &str,
) -> Vec<(ResidualKind, PathBuf)> {
    let mut out = Vec::with_capacity(RESIDUAL_LIB_SUBDIRS.len());
    if !valid_bundle_id(bundle_id) || is_protected_bundle_id(bundle_id) {
        return out;
    }
    let social_container = is_social_container_id(bundle_id);
    for sub in RESIDUAL_LIB_SUBDIRS {
        if matches!(sub, "Containers" | "Application Scripts") && social_container {
            continue;
        }
        let Some(kind) = ResidualKind::from_subdir(sub) else {
            continue;
        };
        let suffix = match sub {
            "Preferences" | "LaunchAgents" => ".plist",
            "Saved Application State" => ".savedState",
            _ => "",
        };
        let path = library_dir.join(sub).join(format!("{bundle_id}{suffix}"));
        if !is_social_path(library_dir, &path) {
            out.push((kind, path));
        }
    }
    out
}

fn is_cloud_stub(meta: &fs::Metadata) -> bool {
    // UF_DATALESS (0x4000_0000) marks dataless iCloud / FileProvider placeholders.
    const UF_DATALESS: u32 = 0x4000_0000;
    (meta.st_flags() & UF_DATALESS) != 0
}

fn entry_physical_bytes(meta: &fs::Metadata) -> u64 {
    let blocks = meta.blocks().saturating_mul(512);
    if blocks > 0 { blocks } else { meta.len() }
}

/// Computes disk size of a file or directory without following symlinks or downloading cloud stubs.
pub fn disk_usage_bounded(path: &Path, cancel: &AtomicBool) -> u64 {
    let Ok(meta) = path.symlink_metadata() else {
        return 0;
    };
    if meta.file_type().is_symlink() || is_cloud_stub(&meta) {
        return 0;
    }
    if meta.is_file() {
        return entry_physical_bytes(&meta);
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    let mut visited = 0usize;
    const MAX_ENTRIES: usize = 250_000;
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || visited >= MAX_ENTRIES {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited >= MAX_ENTRIES || cancel.load(Ordering::Relaxed) {
                break;
            }
            let p = entry.path();
            let Ok(m) = p.symlink_metadata() else {
                continue;
            };
            if m.file_type().is_symlink() || is_cloud_stub(&m) {
                continue;
            }
            if m.is_dir() {
                stack.push(p);
            } else if m.is_file() {
                total = total.saturating_add(entry_physical_bytes(&m));
            }
        }
    }
    total
}

fn is_safe_relative_library_path(rel: &str) -> Option<(ResidualKind, PathBuf)> {
    let clean = rel.trim();
    if clean.is_empty() || clean.starts_with('/') || clean.ends_with('/') || clean.contains('\\') {
        return None;
    }
    let parts: Vec<&str> = clean.split('/').collect();
    if parts.len() < 3 || parts[0] != "Library" {
        return None;
    }
    let kind = ResidualKind::from_subdir(parts[1])?;
    if parts
        .iter()
        .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return None;
    }
    let sub_rel: PathBuf = parts[1..].iter().collect();
    Some((kind, sub_rel))
}

struct ScanAcc<'a> {
    self_bundle_id: &'a str,
    counts: HashMap<String, usize>,
    targets: Vec<(PathBuf, bundle::Info, bool)>,
    cancel: &'a AtomicBool,
    incomplete: bool,
}

fn collect_apps_under(
    root: &Path,
    collect_targets: bool,
    is_user_dir: bool,
    acc: &mut ScanAcc<'_>,
) {
    let Ok(root_meta) = root.symlink_metadata() else {
        return;
    };
    if !root_meta.is_dir() {
        return;
    }
    // Scan top level plus one regular subfolder level (matching `/Applications/Utilities`, etc.).
    let mut dirs = vec![(root.to_path_buf(), 0u8)];
    while let Some((dir, depth)) = dirs.pop() {
        if acc.cancel.load(Ordering::Relaxed) {
            acc.incomplete = true;
            return;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            acc.incomplete = true;
            continue;
        };
        for entry in rd {
            if acc.cancel.load(Ordering::Relaxed) {
                acc.incomplete = true;
                return;
            }
            let Ok(e) = entry else {
                acc.incomplete = true;
                continue;
            };
            let path = e.path();
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() || is_cloud_stub(&meta) {
                continue;
            }
            let name = e.file_name();
            let is_app = path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("app"));
            if is_app {
                if let Some(info) = bundle::inspect(&path)
                    && valid_bundle_id(&info.id)
                {
                    let key = info.id.to_ascii_lowercase();
                    *acc.counts.entry(key.clone()).or_insert(0) += 1;
                    if collect_targets
                        && !is_protected_bundle_id(&info.id)
                        && !key.eq_ignore_ascii_case(acc.self_bundle_id)
                    {
                        acc.targets.push((path, info, is_user_dir));
                    }
                }
            } else if depth == 0
                && !name.to_string_lossy().starts_with('.')
                && path.extension().is_none()
            {
                dirs.push((path, 1));
            }
        }
    }
}

fn build_entry_for_bundle(
    path: PathBuf,
    info: bundle::Info,
    is_user_dir: bool,
    sole_owner: bool,
    library_dir: &Path,
    curated_residuals: &HashMap<String, Vec<String>>,
    cancel: &AtomicBool,
) -> Option<InstalledAppEntry> {
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&info.id)
        .to_string();
    let identity = Identity::read(&path).ok()?;
    let app_bytes = disk_usage_bounded(&path, cancel);
    let id_low = info.id.to_ascii_lowercase();

    let mut residuals = Vec::new();
    if sole_owner {
        let mut seen = HashSet::new();
        let mut push_candidate = |kind: ResidualKind, cand: PathBuf, from_curated: bool| {
            let Ok(meta) = cand.symlink_metadata() else {
                return;
            };
            if meta.file_type().is_symlink() || is_cloud_stub(&meta) {
                return;
            }
            if is_social_path(library_dir, &cand) {
                return;
            }
            let Ok(ident) = Identity::read(&cand) else {
                return;
            };
            let canon = cand.canonicalize().unwrap_or_else(|_| cand.clone());
            if !seen.insert(canon) {
                return;
            }
            let bytes = disk_usage_bounded(&cand, cancel);
            residuals.push(ResidualEntry {
                kind,
                path: cand,
                bytes,
                identity: ident,
                from_curated,
            });
        };

        for (kind, cand) in related_library_candidates(library_dir, &info.id) {
            push_candidate(kind, cand, false);
        }
        if let Some(extras) = curated_residuals.get(&id_low) {
            for rel in extras {
                if let Some((kind, sub_rel)) = is_safe_relative_library_path(rel) {
                    let cand = library_dir.join(sub_rel);
                    push_candidate(kind, cand, true);
                }
            }
        }
        residuals.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    }

    let version = if info.version.trim().is_empty() {
        "—".to_string()
    } else {
        info.version
    };
    Some(InstalledAppEntry {
        name,
        bundle_id: info.id.clone(),
        version,
        path,
        app_bytes,
        identity,
        sole_owner,
        is_running: is_bundle_running(&info.id),
        is_user_dir,
        residuals,
    })
}

/// Inspects a single `.app` bundle and its safely bound `~/Library` residuals using the
/// exact same multi-copy ownership check and social-data protection as `scan_installed_apps`.
pub fn inspect_single_app(
    app_path: &Path,
    home: &Path,
    self_bundle_id: &str,
    curated_residuals: &HashMap<String, Vec<String>>,
    cancel: &AtomicBool,
) -> Option<InstalledAppEntry> {
    let sys_apps = PathBuf::from("/Applications");
    let user_apps = home.join("Applications");
    let readonly_roots = [
        PathBuf::from("/System/Applications"),
        home.join("Library/Input Methods"),
        PathBuf::from("/Library/Input Methods"),
        PathBuf::from("/Library/PreferencePanes"),
    ];
    inspect_single_app_in_roots(
        app_path,
        home,
        &[(&sys_apps, false), (&user_apps, true)],
        &readonly_roots,
        self_bundle_id,
        curated_residuals,
        cancel,
    )
}

pub fn inspect_single_app_in_roots(
    app_path: &Path,
    home: &Path,
    target_roots: &[(&Path, bool)],
    readonly_owner_roots: &[PathBuf],
    self_bundle_id: &str,
    curated_residuals: &HashMap<String, Vec<String>>,
    cancel: &AtomicBool,
) -> Option<InstalledAppEntry> {
    let meta = app_path.symlink_metadata().ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() || is_cloud_stub(&meta) {
        return None;
    }
    let info = bundle::inspect(app_path)?;
    if !valid_bundle_id(&info.id)
        || is_protected_bundle_id(&info.id)
        || info.id.eq_ignore_ascii_case(self_bundle_id)
    {
        return None;
    }

    let mut acc = ScanAcc {
        self_bundle_id,
        counts: HashMap::new(),
        targets: Vec::new(),
        cancel,
        incomplete: false,
    };
    for (root, is_user_dir) in target_roots {
        collect_apps_under(root, false, *is_user_dir, &mut acc);
    }
    for root in readonly_owner_roots {
        collect_apps_under(root, false, false, &mut acc);
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let id_low = info.id.to_ascii_lowercase();
    let count = acc.counts.get(&id_low).copied().unwrap_or(0);
    let sole_owner = !acc.incomplete && count == 1;
    let user_apps = home.join("Applications");
    let is_user_dir = app_path.starts_with(&user_apps);
    let library_dir = home.join("Library");
    build_entry_for_bundle(
        app_path.to_path_buf(),
        info,
        is_user_dir,
        sole_owner,
        &library_dir,
        curated_residuals,
        cancel,
    )
}

/// Scans `/Applications` and `~/Applications` for third-party macOS apps along with
/// their safely verified, Bundle-ID-bound `~/Library` residuals.
pub fn scan_installed_apps(
    home: &Path,
    self_bundle_id: &str,
    curated_residuals: &HashMap<String, Vec<String>>,
    cancel: &AtomicBool,
    on_progress: impl Fn(&str, usize, usize),
) -> AppInventoryReport {
    let sys_apps = PathBuf::from("/Applications");
    let user_apps = home.join("Applications");
    let readonly_roots = [
        PathBuf::from("/System/Applications"),
        home.join("Library/Input Methods"),
        PathBuf::from("/Library/Input Methods"),
        PathBuf::from("/Library/PreferencePanes"),
    ];
    scan_installed_apps_in_roots(
        home,
        &[(&sys_apps, false), (&user_apps, true)],
        &readonly_roots,
        self_bundle_id,
        curated_residuals,
        cancel,
        on_progress,
    )
}

pub fn scan_installed_apps_in_roots(
    home: &Path,
    target_roots: &[(&Path, bool)],
    readonly_owner_roots: &[PathBuf],
    self_bundle_id: &str,
    curated_residuals: &HashMap<String, Vec<String>>,
    cancel: &AtomicBool,
    on_progress: impl Fn(&str, usize, usize),
) -> AppInventoryReport {
    let mut acc = ScanAcc {
        self_bundle_id,
        counts: HashMap::new(),
        targets: Vec::new(),
        cancel,
        incomplete: false,
    };

    for (root, is_user_dir) in target_roots {
        collect_apps_under(root, true, *is_user_dir, &mut acc);
    }
    for root in readonly_owner_roots {
        collect_apps_under(root, false, false, &mut acc);
    }
    let ScanAcc {
        counts,
        targets: mut raw_targets,
        mut incomplete,
        ..
    } = acc;
    if cancel.load(Ordering::Relaxed) {
        return AppInventoryReport {
            apps: Vec::new(),
            incomplete: true,
        };
    }

    raw_targets.sort_by_key(|(p, _, _)| p.file_name().unwrap_or_default().to_ascii_lowercase());
    let total_apps = raw_targets.len();
    let library_dir = home.join("Library");
    let mut apps = Vec::with_capacity(total_apps);

    for (idx, (path, info, is_user_dir)) in raw_targets.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            incomplete = true;
            break;
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&info.id)
            .to_string();
        on_progress(&name, idx + 1, total_apps);

        let id_low = info.id.to_ascii_lowercase();
        let sole_owner = !incomplete && counts.get(&id_low).copied().unwrap_or(0) == 1;
        if let Some(entry) = build_entry_for_bundle(
            path,
            info,
            is_user_dir,
            sole_owner,
            &library_dir,
            curated_residuals,
            cancel,
        ) {
            apps.push(entry);
        }
    }

    apps.sort_by(|a, b| {
        b.total_bytes().cmp(&a.total_bytes()).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });

    AppInventoryReport { apps, incomplete }
}

fn trash_path_native(path: &Path) -> Result<(), String> {
    let ns_path = NSString::from_str(&path.to_string_lossy());
    let url = NSURL::fileURLWithPath(&ns_path);
    let fm = NSFileManager::defaultManager();
    match fm.trashItemAtURL_resultingItemURL_error(&url, None) {
        Ok(()) => Ok(()),
        Err(err) => {
            // Fallback for root-owned `/Applications/*.app`: invoke Finder's Trash prompt.
            if path.starts_with("/Applications/") {
                let escaped = path
                    .to_string_lossy()
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"");
                let script = format!(
                    "tell application \"Finder\" to delete (POSIX file \"{escaped}\" as alias)"
                );
                let out = Command::new("/usr/bin/osascript")
                    .args(["-e", &script])
                    .output()
                    .map_err(|e| e.to_string())?;
                if out.status.success() {
                    return Ok(());
                }
            }
            Err(err.localizedDescription().to_string())
        }
    }
}

fn remove_path_permanent(path: &Path) -> Result<(), String> {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("拒绝非法路径".into());
    }
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("拒绝删除符号链接".into());
    }
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|e| e.to_string())
    } else {
        fs::remove_file(path).map_err(|e| e.to_string())
    }
}

fn execute_remove_one(path: &Path, expected: Identity, mode: RemoveMode) -> Result<(), String> {
    if !expected.same_object(path) {
        return Err("目标在扫描后已变化，已跳过以保护原件".into());
    }
    match mode {
        RemoveMode::Trash => trash_path_native(path),
        RemoveMode::Permanent => remove_path_permanent(path),
    }
}

/// Safely removes the selected `.app` bundle and/or selected bound residual entries.
/// Re-verifies running status and `Identity` (dev/ino) right before removal, and preserves
/// bound residuals if removing the parent `.app` fails.
pub fn remove_app_and_residuals(
    app: &InstalledAppEntry,
    remove_app: bool,
    selected_residuals: &[PathBuf],
    mode: RemoveMode,
    quit_running: bool,
) -> RemoveSummary {
    let mut summary = RemoveSummary::default();
    if !remove_app && selected_residuals.is_empty() {
        return summary;
    }

    if is_bundle_running(&app.bundle_id) {
        if quit_running {
            terminate_bundle(&app.bundle_id);
            let exited = bundle::wait_for_exit(|| is_bundle_running(&app.bundle_id));
            if !exited {
                summary.failures.push(RemoveFailure {
                    path: app.path.clone(),
                    reason: format!("{} 仍在运行，请先手动退出后再卸载", app.name),
                });
                return summary;
            }
        } else {
            summary.failures.push(RemoveFailure {
                path: app.path.clone(),
                reason: format!("{} 正在运行，请先退出", app.name),
            });
            return summary;
        }
    }

    if remove_app {
        match execute_remove_one(&app.path, app.identity, mode) {
            Ok(()) => {
                summary.removed_count += 1;
                summary.freed_bytes = summary.freed_bytes.saturating_add(app.app_bytes);
            }
            Err(reason) => {
                summary.failures.push(RemoveFailure {
                    path: app.path.clone(),
                    reason,
                });
                // ParentNotMoved invariant: never delete bound residuals when the app itself failed to move.
                return summary;
            }
        }
    }

    if !app.sole_owner && !selected_residuals.is_empty() {
        summary.failures.push(RemoveFailure {
            path: app.path.clone(),
            reason: "检测到多个同标识应用副本，已锁定关联残留数据".into(),
        });
        return summary;
    }

    let selected_set: HashSet<&Path> = selected_residuals.iter().map(PathBuf::as_path).collect();
    for res in &app.residuals {
        if !selected_set.contains(res.path.as_path()) {
            continue;
        }
        match execute_remove_one(&res.path, res.identity, mode) {
            Ok(()) => {
                summary.removed_count += 1;
                summary.freed_bytes = summary.freed_bytes.saturating_add(res.bytes);
            }
            Err(reason) => {
                summary.failures.push(RemoveFailure {
                    path: res.path.clone(),
                    reason,
                });
            }
        }
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::Stage;

    fn make_fake_app(dir: &Path, name: &str, bundle_id: &str, version: &str) -> PathBuf {
        let app = dir.join(name);
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::write(
            app.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{bundle_id}</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleExecutable</key><string>demo</string>
</dict></plist>"#
            ),
        )
        .unwrap();
        fs::write(app.join("Contents/MacOS/demo"), vec![0u8; 4096]).unwrap();
        app
    }

    #[test]
    fn scans_sole_owner_residuals_and_locks_duplicate_installs() {
        let stage = Stage::new(&std::env::temp_dir()).unwrap();
        let home = stage.path().join("home");
        let sys_apps = stage.path().join("Applications");
        let user_apps = home.join("Applications");
        let lib = home.join("Library");
        fs::create_dir_all(&sys_apps).unwrap();
        fs::create_dir_all(&user_apps).unwrap();
        fs::create_dir_all(lib.join("Caches/dev.demo.solo")).unwrap();
        fs::write(lib.join("Caches/dev.demo.solo/cache.bin"), vec![1u8; 8192]).unwrap();
        fs::create_dir_all(lib.join("Preferences")).unwrap();
        fs::write(lib.join("Preferences/dev.demo.solo.plist"), b"plist").unwrap();
        fs::create_dir_all(lib.join("Caches/dev.demo.dup")).unwrap();
        fs::write(lib.join("Caches/dev.demo.dup/shared.bin"), vec![2u8; 4096]).unwrap();

        make_fake_app(&sys_apps, "Solo.app", "dev.demo.solo", "1.2.0");
        make_fake_app(&sys_apps, "DupA.app", "dev.demo.dup", "1.0.0");
        make_fake_app(&user_apps, "DupB.app", "dev.demo.dup", "1.0.0");
        make_fake_app(&sys_apps, "Self.app", "dev.misthub.app", "0.2.17");
        make_fake_app(&sys_apps, "AppleTool.app", "com.apple.sample", "1.0");

        let cancel = AtomicBool::new(false);
        let report = scan_installed_apps_in_roots(
            &home,
            &[(&sys_apps, false), (&user_apps, true)],
            &[],
            "dev.misthub.app",
            &HashMap::new(),
            &cancel,
            |_, _, _| {},
        );
        assert!(!report.incomplete);
        assert_eq!(report.apps.len(), 3);

        let solo = report
            .apps
            .iter()
            .find(|a| a.bundle_id == "dev.demo.solo")
            .unwrap();
        assert!(solo.sole_owner);
        assert_eq!(solo.residuals.len(), 2);
        assert!(solo.residual_bytes() > 0);

        // Duplicate installs must lock residuals so shared data is never touched.
        for dup in report.apps.iter().filter(|a| a.bundle_id == "dev.demo.dup") {
            assert!(!dup.sole_owner);
            assert!(dup.residuals.is_empty());
        }

        // Permanent removal removes selected app + residuals and verifies clean state.
        let res_paths: Vec<PathBuf> = solo.residuals.iter().map(|r| r.path.clone()).collect();
        let res = remove_app_and_residuals(solo, true, &res_paths, RemoveMode::Permanent, false);
        assert!(res.failures.is_empty());
        assert_eq!(res.removed_count, 3);
        assert!(!solo.path.exists());
        assert!(!lib.join("Caches/dev.demo.solo").exists());
    }

    #[test]
    fn protects_social_data_and_host_bundle_helpers() {
        let lib = Path::new("/Users/test/Library");
        assert!(is_social_path(
            lib,
            Path::new("/Users/test/Library/Containers/com.tencent.xinWeChat/Data")
        ));
        assert!(is_social_container_id("com.tencent.xinWeChat"));
        assert_eq!(
            host_bundle_ids("com.microsoft.VSCode.ShipIt"),
            vec!["com.microsoft.VSCode.ShipIt", "com.microsoft.VSCode"]
        );
        assert!(valid_bundle_id("dev.zed.Zed"));
        assert!(!valid_bundle_id("Frame"));
    }

    #[test]
    fn inspect_single_app_discovers_residuals_and_respects_multi_copy_lock() {
        let stage = Stage::new(&std::env::temp_dir()).unwrap();
        let home = stage.path().join("home");
        let sys_apps = stage.path().join("Applications");
        let user_apps = home.join("Applications");
        let lib = home.join("Library");
        fs::create_dir_all(&sys_apps).unwrap();
        fs::create_dir_all(&user_apps).unwrap();
        fs::create_dir_all(lib.join("Caches/dev.cask.one")).unwrap();
        fs::write(lib.join("Caches/dev.cask.one/cache.bin"), vec![1u8; 4096]).unwrap();

        let solo_app = make_fake_app(&sys_apps, "CaskOne.app", "dev.cask.one", "1.0.0");
        let dup_a = make_fake_app(&sys_apps, "DupCask.app", "dev.cask.dup", "1.0.0");
        let _dup_b = make_fake_app(&user_apps, "DupCaskCopy.app", "dev.cask.dup", "1.0.0");
        fs::create_dir_all(lib.join("Caches/dev.cask.dup")).unwrap();
        fs::write(lib.join("Caches/dev.cask.dup/data"), vec![2u8; 2048]).unwrap();

        let cancel = AtomicBool::new(false);
        let entry = inspect_single_app_in_roots(
            &solo_app,
            &home,
            &[(&sys_apps, false), (&user_apps, true)],
            &[],
            "com.mistripple.misthub",
            &HashMap::new(),
            &cancel,
        )
        .expect("single cask app inspected");
        assert!(entry.sole_owner);
        assert_eq!(entry.residuals.len(), 1);

        let dup_entry = inspect_single_app_in_roots(
            &dup_a,
            &home,
            &[(&sys_apps, false), (&user_apps, true)],
            &[],
            "com.mistripple.misthub",
            &HashMap::new(),
            &cancel,
        )
        .expect("duplicate cask app inspected");
        assert!(!dup_entry.sole_owner);
        assert!(dup_entry.residuals.is_empty());
    }
}
