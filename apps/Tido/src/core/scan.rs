mod build;
pub(super) use build::{is_build_output, project_for_item};
mod bulk;
mod git;
mod scheduler;
mod traversal;
use super::*;
use crate::platform::{bundle_id, valid_id};
pub use bulk::set_utility_qos;
pub(super) use bulk::{BulkReader, ReadOutcome, ReadStats};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::os::macos::fs::MetadataExt as MacMeta;
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::Ordering::Relaxed;
pub(super) use traversal::Pending;

const LIMIT: u64 = 2_000_000;
pub(super) const MAX_ROWS: usize = 100_000;
const LIBS: [&str; 10] = [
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
const CHAT: &[(&str, &[&str])] = &[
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

// Compare saved exclusions using the same spelling rules as Git and launchd.
// Never use a folded name to access the filesystem. Most components are ASCII.
fn protected_name_eq(a: &OsStr, b: &OsStr) -> bool {
    a.eq_ignore_ascii_case(b)
        || ((!a.is_ascii() || !b.is_ascii())
            && protection_key(Path::new(a)) == protection_key(Path::new(b)))
}

pub(super) fn protected_suffix<'a>(path: &'a Path, base: &Path) -> Option<&'a Path> {
    let mut parts = path.components();
    for part in base.components() {
        if !protected_name_eq(parts.next()?.as_os_str(), part.as_os_str()) {
            return None;
        }
    }
    Some(parts.as_path())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub home: PathBuf,
    pub root: PathBuf,
    pub apps: Vec<PathBuf>,
    pub owners: Vec<PathBuf>,
    pub ignored: Vec<PathBuf>,
    pub minimum: u64,
}
impl Scope {
    pub(crate) fn default_root(home: &Path, mode: Mode) -> PathBuf {
        match mode {
            Mode::Large | Mode::Duplicates => resolve_under(home, Path::new("Downloads"))
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| home.join("Downloads")),
            Mode::Dev => ["code", "Developer", "Projects"]
                .iter()
                .find_map(|d| resolve_under(home, Path::new(d)).filter(|p| p.is_dir()))
                .unwrap_or_else(|| home.to_path_buf()),
            _ => home.to_path_buf(),
        }
    }
    pub fn local(home: PathBuf, mode: Mode) -> Self {
        let root = Self::default_root(&home, mode);
        let user_apps = resolve_under(&home, Path::new("Applications"))
            .unwrap_or_else(|| home.join("Applications"));
        let user_im = resolve_under(&home, Path::new("Library/Input Methods"))
            .unwrap_or_else(|| home.join("Library/Input Methods"));
        Self {
            root,
            apps: vec![
                "/Applications".into(),
                user_apps,
                "/System/Applications".into(),
            ],
            owners: vec![
                user_im,
                "/Library/Input Methods".into(),
                "/Library/PreferencePanes".into(),
            ],
            home,
            ignored: vec![],
            minimum: 100_000_000,
        }
    }
    pub(super) fn excluded(&self, p: &Path) -> bool {
        self.ignored
            .iter()
            .any(|x| protected_suffix(p, x).is_some())
            || self.own_data(p)
    }
    /// Direct child names inside `dir` that are excluded (assuming `dir` itself is not excluded).
    /// Computed once per directory so inner file loops avoid allocating child `PathBuf`s.
    pub(super) fn excluded_children(&self, dir: &Path) -> Vec<&OsStr> {
        let mut out = Vec::new();
        for x in &self.ignored {
            if let Some(rel) = protected_suffix(x, dir)
                && rel.parent() == Some(Path::new(""))
                && let Some(name) = rel.file_name()
            {
                out.push(name);
            }
        }
        if let Ok(rel) = dir.strip_prefix(&self.home) {
            if rel
                .as_os_str()
                .eq_ignore_ascii_case("Library/Application Support")
            {
                out.push(OsStr::new("Tido"));
            } else if rel.as_os_str().eq_ignore_ascii_case("Library/Caches") {
                out.push(OsStr::new("dev.tido.app"));
            } else if rel.as_os_str().eq_ignore_ascii_case("Library/Preferences") {
                out.push(OsStr::new("dev.tido.app.plist"));
            }
        }
        out
    }
    fn own_data(&self, p: &Path) -> bool {
        p.strip_prefix(&self.home).is_ok_and(|rel| {
            starts_with_ci(rel, "Library/Application Support/Tido")
                || starts_with_ci(rel, "Library/Caches/dev.tido.app")
                || starts_with_ci(rel, "Library/Preferences/dev.tido.app.plist")
        })
    }
    pub fn blocked(&self, p: &Path) -> bool {
        self.own_data(p)
            || self
                .ignored
                .iter()
                .any(|x| protected_suffix(p, x).is_some() || protected_suffix(x, p).is_some())
    }
}
pub(crate) fn cloud(m: &fs::Metadata) -> bool {
    m.st_flags() & 0x40000000 != 0
}
fn protected_id(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.starts_with("com.apple.")
        || id.starts_with("dev.tido.")
        || id.starts_with("group.")
        || id.starts_with("system.")
}
fn is_protected_cache_name(name: &str) -> bool {
    if protected_id(name) {
        return true;
    }
    const SYSTEM_CACHES: &[&str] = &[
        "cloudkit",
        "geoservices",
        "familycircle",
        "gamekit",
        "passkit",
        "mobilemeaccounts",
        "metadata",
        "apple",
        "coresymbolication",
        "fontregistry",
        "siri",
        "siritts",
        "voiceservices",
        "nsurlsessiond",
        "appstore",
        "oslog",
        "sharedfilelists",
        "crashreporter",
        "diagnosticmessages",
        "symbolication",
    ];
    SYSTEM_CACHES.iter().any(|&s| name.eq_ignore_ascii_case(s))
}
fn direct_browser_cache_id(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "firefox" => Some("org.mozilla.firefox"),
        "microsoft edge" => Some("com.microsoft.edgemac"),
        "microsoft edge beta" => Some("com.microsoft.edgemac.Beta"),
        "microsoft edge canary" => Some("com.microsoft.edgemac.Canary"),
        "microsoft edge dev" => Some("com.microsoft.edgemac.Dev"),
        "arc" => Some("company.thebrowser.Browser"),
        "dia" => Some("company.thebrowser.dia"),
        "vivaldi" => Some("com.vivaldi.Vivaldi"),
        "opera" => Some("com.operasoftware.Opera"),
        "zen" => Some("app.zen-browser.zen"),
        "chromium" => Some("org.chromium.Chromium"),
        "orion" => Some("com.kagi.kagimacOS"),
        "cursor" => Some("com.todesktop.230313mzl4w4u92"),
        "windsurf" => Some("com.exafunction.windsurf"),
        "chatgpt" => Some("com.openai.chat"),
        "claude" => Some("com.anthropic.claudefordesktop"),
        "ollama" => Some("com.electron.ollama"),
        "comet" => Some("ai.perplexity.comet"),
        "codex" => Some("com.openai.codex"),
        "unity" => Some("com.unity3d.unityhub"),
        "claude-hostloop-plugins" => Some(""),
        "jetbrains" => Some(""),
        _ => None,
    }
}

/// Strip Squirrel/ShipIt updater suffix so running-app checks match the real host app.
fn normalize_cache_owner_id(name: &str) -> String {
    if name.len() > 7 && name[name.len() - 7..].eq_ignore_ascii_case(".ShipIt") {
        let host = &name[..name.len() - 7];
        if valid_id(host) {
            return host.to_owned();
        }
    }
    name.to_owned()
}
fn ends_with_ci(haystack: &[u8], suffix: &[u8]) -> bool {
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}
fn ext_bytes(name: &[u8]) -> Option<&[u8]> {
    let dot = name.iter().rposition(|&b| b == b'.')?;
    (dot > 0 && dot + 1 < name.len()).then_some(&name[dot + 1..])
}
fn has_ext_ci(name: &[u8], ext: &[u8]) -> bool {
    ext_bytes(name).is_some_and(|e| e.eq_ignore_ascii_case(ext))
}
fn installer_bundle(name: &[u8]) -> bool {
    has_ext_ci(name, b"mpkg") || has_ext_ci(name, b"pkg")
}
fn is_package_name(name: &[u8]) -> bool {
    let Some(ext) = ext_bytes(name) else {
        return false;
    };
    const PACKAGES: &[&[u8]] = &[
        b"app",
        b"bundle",
        b"framework",
        b"photoslibrary",
        b"photolibrary",
        b"musiclibrary",
        b"imovielibrary",
        b"fcpbundle",
        b"sparsebundle",
        b"backupbundle",
        b"vmwarevm",
        b"pvm",
        b"xcodeproj",
        b"pages",
        b"key",
        b"numbers",
        b"rtfd",
        b"xpc",
        b"appex",
    ];
    PACKAGES.iter().any(|&p| ext.eq_ignore_ascii_case(p))
}
fn has_log_suffix(name: &[u8]) -> bool {
    const SUFFIXES: &[&[u8]] = &[
        b".log",
        b".log.gz",
        b".log.bz2",
        b".log.xz",
        b".log.zip",
        b".log.old",
        b".ips",
        b".ips.synced",
        b".crash",
        b".diag",
        b".hang",
        b".spin",
        b".panic",
    ];
    if SUFFIXES.iter().any(|&s| ends_with_ci(name, s)) {
        return true;
    }
    let trimmed = if ends_with_ci(name, b".gz") {
        &name[..name.len() - 3]
    } else {
        name
    };
    if let Some(dot) = trimmed.iter().rposition(|&b| b == b'.') {
        let num = &trimmed[dot + 1..];
        if !num.is_empty()
            && num.iter().all(u8::is_ascii_digit)
            && ends_with_ci(&trimmed[..dot], b".log")
        {
            return true;
        }
    }
    false
}
fn package(p: &Path) -> bool {
    p.file_name().is_some_and(|n| is_package_name(n.as_bytes()))
}
pub(super) fn user_path_within(s: &Scope, root: &Path, p: &Path) -> bool {
    let user_lib = s.home.join("Library");
    p.starts_with(root)
        && !p.starts_with(&user_lib)
        && !p.starts_with(s.home.join("Applications"))
        && (p.starts_with(&s.home) || p.starts_with("/Volumes") || p.starts_with("/Users/Shared"))
        && ![
            "/Applications",
            "/Library",
            "/System",
            "/usr",
            "/bin",
            "/opt",
            "/sbin",
            "/dev",
        ]
        .iter()
        .any(|d| p.starts_with(d))
        && !p.ancestors().any(|a| {
            a == user_lib
                || package(a)
                || a.file_name().is_some_and(|x| {
                    x.as_encoded_bytes().starts_with(b".")
                        || x == "Backups.backupdb"
                        || x == "node_modules"
                })
        })
}
fn user_path(s: &Scope, p: &Path) -> bool {
    user_path_within(s, &s.root, p)
}
/// Check whether a user-selected directory is eligible for folder-scoped cleanup modes
/// (`Large`, `Dev`, `Duplicates`). `Space` stays read-only and accepts any readable folder.
pub fn folder_supported(s: &Scope, mode: Mode, dir: &Path) -> bool {
    if mode == Mode::Space {
        return dir.is_dir();
    }
    user_path_within(s, dir, dir)
        && !dir.ancestors().any(|p| {
            p.file_name()
                .is_some_and(|n| installer_bundle(n.as_bytes()))
        })
}
#[derive(Default)]
pub(super) struct Meter {
    links: HashSet<(u64, u64)>,
}
pub(super) struct Measurement {
    pub bytes: u64,
    pub fingerprint: [u8; 32],
    pub hold: Option<Hold>,
    pub latest_modified: i64,
    pub regular_tree: bool,
    pub contains_image: bool,
}

pub(super) fn recent_build(modified: i64) -> bool {
    modified > (now() as i64).saturating_sub(7 * 86_400)
}

fn hash_entry_meta(digest: &mut Sha256, path: &Path, m: &fs::Metadata) {
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update([0]);
    for n in [
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime() as u64,
        m.mtime_nsec() as u64,
        m.ctime() as u64,
        m.ctime_nsec() as u64,
    ] {
        digest.update(n.to_le_bytes())
    }
}

fn hash_measured_entry(digest: &mut Sha256, path: &Path, e: &MeasuredEntry) {
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update([0]);
    for n in [
        e.dev,
        e.ino,
        u64::from(e.obj_type),
        e.len,
        e.mtime.0 as u64,
        e.mtime.1 as u64,
        e.ctime.0 as u64,
        e.ctime.1 as u64,
    ] {
        digest.update(n.to_le_bytes())
    }
}

struct MeasureCtx<'a> {
    scope: &'a Scope,
    prog: &'a Progress,
    report: &'a mut Report,
    reader: &'a mut BulkReader,
}

struct MeasuredEntry {
    name_range: std::ops::Range<usize>,
    dev: u64,
    ino: u64,
    obj_type: u32,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
    flags: u32,
    nlink: u64,
    alloc_bytes: u64,
}

impl MeasuredEntry {
    #[inline]
    fn is_file(&self) -> bool {
        self.obj_type == 1
    }
    #[inline]
    fn is_dir(&self) -> bool {
        self.obj_type == 2
    }
    #[inline]
    fn is_symlink(&self) -> bool {
        self.obj_type == 5
    }
    #[inline]
    fn is_cloud(&self) -> bool {
        (self.flags & bulk::SF_DATALESS) != 0
    }
}

impl Meter {
    fn bytes_meta(&mut self, m: &fs::Metadata) -> u64 {
        if m.is_file() && m.nlink() > 1 && !self.links.insert((m.dev(), m.ino())) {
            return 0;
        }
        m.blocks() * 512
    }

    #[inline]
    fn bytes_file(&mut self, dev: u64, ino: u64, nlink: u64, alloc_bytes: u64) -> u64 {
        if nlink > 1 && !self.links.insert((dev, ino)) {
            return 0;
        }
        alloc_bytes
    }

    pub(super) fn measure(
        &mut self,
        path: &Path,
        root: &fs::Metadata,
        kind: Kind,
        scope: &Scope,
        prog: &Progress,
        report: &mut Report,
    ) -> Option<Measurement> {
        let mut reader = BulkReader::new();
        let mut ctx = MeasureCtx {
            scope,
            prog,
            report,
            reader: &mut reader,
        };
        self.measure_with(path, root, kind, &mut ctx)
    }

    fn measure_with(
        &mut self,
        path: &Path,
        root: &fs::Metadata,
        kind: Kind,
        ctx: &mut MeasureCtx<'_>,
    ) -> Option<Measurement> {
        let mut digest = Sha256::new();
        let mut hold = None;
        let mut installed_at = None;
        if kind == Kind::Build {
            let (name, marker) = build::evidence(ctx.scope, path)?;
            if let Some(marker) = marker {
                hash_entry_meta(&mut digest, Path::new(name), &marker);
            }
            if path.file_name().is_some_and(|name| name == "node_modules") {
                if let Some(install) = build::node_install(ctx.scope, path) {
                    hash_entry_meta(&mut digest, &install.lock, &install.lock_meta);
                    hash_entry_meta(&mut digest, &install.record, &install.record_meta);
                    installed_at = Some((
                        install.record_meta.mtime(),
                        install.record_meta.mtime_nsec(),
                    ));
                } else {
                    hold = Some(Hold::UnverifiedInstall);
                }
            }
        }
        let mut bytes = self.bytes_meta(root);
        hash_entry_meta(&mut digest, path, root);
        let mut latest_modified = root.mtime();
        let mut regular_tree = true;
        let mut contains_image = false;
        if root.is_dir() {
            let check_suspicious = matches!(kind, Kind::Build | Kind::Package);
            let is_build = is_build_output(kind, path, ctx.scope);
            let root_dev = root.dev();
            let mut pending = Pending::new((), path);
            let mut entries: Vec<MeasuredEntry> = Vec::new();
            let mut names: Vec<u8> = Vec::new();
            let mut scratch_path = PathBuf::new();

            while let Some((_, dir, depth)) = pending.pop() {
                if ctx.prog.stop() {
                    return None;
                }
                if ctx.report.exhausted {
                    break;
                }
                entries.clear();
                names.clear();
                let mut stats = ReadStats::default();
                let outcome = ctx
                    .reader
                    .read_dir(&dir, ctx.scope, ctx.prog, &mut stats, |e, _| {
                        let start = names.len();
                        names.extend_from_slice(e.name);
                        let end = names.len();
                        entries.push(MeasuredEntry {
                            name_range: start..end,
                            dev: e.dev,
                            ino: e.ino,
                            obj_type: e.obj_type,
                            len: e.len,
                            mtime: e.mtime,
                            ctime: e.ctime,
                            flags: e.flags,
                            nlink: e.nlink,
                            alloc_bytes: e.alloc_bytes,
                        });
                        true
                    });
                stats.apply(ctx.report);
                match outcome {
                    ReadOutcome::Excluded | ReadOutcome::NotFound => {
                        // The path existed when measured, so a vanished or excluded directory
                        // is also an incomplete scan, even for optional roots.
                        ctx.report.skipped += 1;
                        continue;
                    }
                    ReadOutcome::Error => continue,
                    ReadOutcome::Read => {}
                }

                // Fingerprints must be independent of the order returned by the filesystem.
                entries.sort_unstable_by(|a, b| {
                    names[a.name_range.clone()].cmp(&names[b.name_range.clone()])
                });

                scratch_path.clone_from(&dir);
                for e in &entries {
                    if ctx.prog.stop() {
                        return None;
                    }
                    if e.dev != root_dev || e.is_cloud() {
                        ctx.report.skipped += 1;
                        continue;
                    }
                    let name_os = OsStr::from_bytes(&names[e.name_range.clone()]);
                    // Moving the enclosing directory also moves any disk image
                    // backing an attached volume. Reuse the fingerprint walk.
                    if !contains_image && !e.is_symlink() {
                        contains_image = crate::platform::image_path(Path::new(name_os));
                    }
                    // Reuse the fingerprint walk for activity. Finder metadata is
                    // still fingerprinted, but is not evidence of a recent build.
                    if !is_build || (e.is_file() && name_os != ".DS_Store") {
                        latest_modified = latest_modified.max(e.mtime.0);
                    }
                    regular_tree &= e.is_dir() || (e.is_file() && e.nlink == 1);
                    scratch_path.push(name_os);
                    if (matches!(
                        kind,
                        Kind::Cache | Kind::Installer | Kind::Related | Kind::Orphan
                    ) && build::vcs_marker(name_os))
                        || (check_suspicious
                            && build::suspicious(
                                kind,
                                path,
                                &scratch_path,
                                e.is_dir(),
                                e.is_file(),
                            ))
                    {
                        hold = Some(Hold::PossibleSource);
                    } else if hold.is_none()
                        && e.is_file()
                        && name_os != ".DS_Store"
                        && installed_at.is_some_and(|when| e.mtime > when)
                        && !build::node_tool_cache(path, &scratch_path)
                    {
                        hold = Some(Hold::ModifiedDependency);
                    }
                    hash_measured_entry(&mut digest, &scratch_path, e);
                    if e.is_symlink() {
                        scratch_path.pop();
                        continue;
                    }
                    if e.is_file() {
                        bytes += self.bytes_file(e.dev, e.ino, e.nlink, e.alloc_bytes);
                    } else if e.is_dir() && !ctx.report.exhausted {
                        pending.push((), scratch_path.clone(), depth + 1, ctx.report);
                    }
                    scratch_path.pop();
                }
            }
        }
        (!ctx.prog.stop()).then(|| Measurement {
            bytes,
            fingerprint: digest.finalize().into(),
            hold,
            latest_modified,
            regular_tree,
            contains_image,
        })
    }
}

#[derive(Default)]
struct Inventory {
    apps: Vec<(PathBuf, String)>,
    counts: HashMap<String, usize>,
    incomplete: bool,
}
impl Inventory {
    fn count(&mut self, id: &str) {
        *self.counts.entry(id.to_ascii_lowercase()).or_default() += 1;
    }
}
/// Scan and removal must recognize the same owner aliases, including a host
/// installed after a helper was initially reported as an orphan.
pub(super) fn has_owner(counts: &HashMap<String, usize>, id: &str) -> bool {
    crate::platform::host_bundle_ids(id)
        .iter()
        .any(|cand| counts.contains_key(&cand.to_ascii_lowercase()))
}

enum WalkAction {
    Descend(PathBuf),
    CheckDevBuild(PathBuf),
    Add(PathBuf, Kind),
}

enum AppAction {
    Symlink {
        path: PathBuf,
        is_app: bool,
        is_owner_bundle: bool,
    },
    Bundle {
        path: PathBuf,
        is_app: bool,
    },
    Descend(PathBuf),
}

/// One inventory per read-only scan. Cleanup constructs fresh guards per row,
/// even for duplicate copies and for jobs submitted from a different view.
#[derive(Default)]
pub(super) struct Guards {
    git: git::GitCheck,
    agents: std::cell::OnceCell<launch_agents::Inventory>,
}
impl Guards {
    pub(super) fn inventory(&self, scope: &Scope, prog: &Progress) -> &launch_agents::Inventory {
        self.agents
            .get_or_init(|| launch_agents::Inventory::read(scope, prog))
    }

    pub(super) fn hold(
        &mut self,
        path: &Path,
        project: Option<&Path>,
        scope: &Scope,
        prog: &Progress,
    ) -> Option<Hold> {
        let agent = self.inventory(scope, prog).hold(path, project, scope);
        // Uncertainty must never mask a tracked file or an unreadable index.
        if agent == Some(Hold::LaunchAgent) {
            return agent;
        }
        self.git.hold(path, scope, prog).or(agent)
    }

    fn protect(&mut self, row: &mut Row, scope: &Scope, prog: &Progress) {
        let project = project_for_item(row.kind, &row.path, scope);
        row.active_build = project.is_some() && recent_build(row.modified);
        row.hold = self.hold(&row.path, project, scope, prog);
    }
}

struct Scanner<'a> {
    s: &'a Scope,
    prog: &'a Progress,
    out: Report,
    reader: BulkReader,
    guards: Guards,
}
impl<'a> Scanner<'a> {
    fn new(s: &'a Scope, prog: &'a Progress) -> Self {
        Self {
            s,
            prog,
            out: Report::default(),
            reader: BulkReader::new(),
            guards: Guards::default(),
        }
    }
    fn add_swift_outputs(&mut self, root: &Path) {
        for parent in [root.to_owned(), root.join("index-build")] {
            if self.prog.stop()
                || self.out.exhausted
                || self.s.excluded(&parent)
                || !parent
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && !cloud(&m))
                || !exact(&parent)
            {
                continue;
            }
            for name in build::SWIFT_OUTPUTS {
                let path = parent.join(name);
                if !self.s.excluded(&path)
                    && let Ok(meta) = path.symlink_metadata()
                    && meta.is_dir()
                {
                    self.add_known(&path, meta, Kind::Build, "", 0);
                }
            }
        }
    }

    // A global DerivedData wipe would include checkouts, indexes and arbitrary
    // siblings. Only consider per-project compiler outputs.
    fn add_xcode_outputs(&mut self, root: &Path, id: &str) {
        let mut projects = Vec::new();
        let mut stats = ReadStats::default();
        self.reader
            .read_dir(root, self.s, self.prog, &mut stats, |e, _| {
                if e.is_dir() && !e.is_cloud() && !e.name.starts_with(b".") {
                    projects.push(root.join(e.name_os()));
                }
                true
            });
        stats.apply(&mut self.out);
        for project in projects {
            if self.prog.stop() || self.out.exhausted {
                break;
            }
            let path = project.join("Build");
            if !self.s.excluded(&path)
                && let Ok(meta) = path.symlink_metadata()
                && meta.is_dir()
            {
                self.add_known(&path, meta, Kind::Package, id, 0);
            }
        }
    }

    fn add(&mut self, p: &Path, k: Kind, id: &str, group: usize) {
        if self.prog.stop() || self.out.exhausted || self.s.excluded(p) {
            return;
        }
        let m = match p.symlink_metadata() {
            Ok(m) => m,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    self.out.skipped += 1;
                }
                return;
            }
        };
        if matches!(k, Kind::Build | Kind::Package) && m.is_dir() && !cloud(&m) && exact(p) {
            if k == Kind::Build && p.ends_with(".build") && build::swift_has_dependencies(self.s, p)
            {
                self.add_swift_outputs(p);
                return;
            }
            if k == Kind::Package && build::is_derived_data(self.s, p) {
                self.add_xcode_outputs(p, id);
                return;
            }
        }
        self.add_known(p, m, k, id, group);
    }
    // Directory walks have already checked exclusions and loaded the metadata.
    fn add_known(&mut self, p: &Path, m: fs::Metadata, k: Kind, id: &str, group: usize) {
        if self.out.rows.len() >= MAX_ROWS {
            self.out.exhaust();
            return;
        }
        if m.is_symlink() || cloud(&m) || (!m.is_dir() && !m.is_file()) || !exact(p) {
            self.out.skipped += 1;
            return;
        }
        let before = self.out.skipped;
        // Measure each independent candidate with its own hard-link set so two
        // build trees sharing a package store (e.g. pnpm) never drop one as 0 B.
        let mut meter = Meter::default();
        let mut ctx = MeasureCtx {
            scope: self.s,
            prog: self.prog,
            report: &mut self.out,
            reader: &mut self.reader,
        };
        let Some(measure) = meter.measure_with(p, &m, k, &mut ctx) else {
            return;
        };
        let bytes = measure.bytes;
        if bytes == 0 && !matches!(k, Kind::App | Kind::Folder | Kind::File | Kind::Large) {
            return;
        }
        let mut r = Row::display(p.into(), k, bytes);
        r.contains_image = measure.contains_image;
        r.id = id.into();
        r.group = group;
        let is_build = is_build_output(k, p, self.s);
        r.modified = if is_build {
            measure.latest_modified
        } else {
            m.mtime()
        };
        if matches!(k, Kind::Orphan | Kind::Related) && self.out.inventory_incomplete {
            r.hold = Some(Hold::UnverifiedOwner);
        } else if self.s.blocked(p) {
            r.hold = Some(Hold::Protected);
        } else if self.out.exhausted
            || before != self.out.skipped
            || m.is_file() && m.nlink() != 1
            || is_build && r.modified <= 0
        {
            r.hold = Some(Hold::Incomplete);
        } else if measure.hold.is_some() {
            r.hold = measure.hold;
        } else if !matches!(k, Kind::Social | Kind::File | Kind::Folder) {
            self.guards.protect(&mut r, self.s, self.prog);
            // Keep the original measurement for a read-only recheck. The hold
            // still prevents selection, including through other cleanup views.
            if r.hold.is_none() || (is_build && r.hold == Some(Hold::AgentsUnknown)) {
                r.stamp = Some(Stamp::new(&m));
                r.tree = Some(measure.fingerprint);
            }
        }
        self.out.rows.push(r);
    }
    fn walk(&mut self, root: &Path, mode: Mode) -> Vec<duplicates::Candidate> {
        if self.s.excluded(root)
            || mode == Mode::Dev && build::in_cache(self.s, root)
            || matches!(mode, Mode::Dev | Mode::Large | Mode::Duplicates)
                && !folder_supported(self.s, mode, root)
        {
            return vec![];
        }
        let mut pending = Pending::new((), root);
        let mut files = vec![];
        let Some(dev) = root
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_dir() && !cloud(m) && exact(root))
            .map(|m| m.dev())
        else {
            self.out.skipped += 1;
            return files;
        };
        let user_lib = resolve_or_raw(&self.s.home, Path::new("Library"));
        let logs_root = resolve_or_raw(&self.s.home, Path::new("Library/Logs"));
        let log_cutoff = now() as i64 - 604800;
        let min_large = self.s.minimum;
        let scope = self.s;
        let prog = self.prog;
        let mut actions: Vec<WalkAction> = Vec::new();

        while let Some((_, d, depth)) = pending.pop() {
            if prog.stop() || self.out.exhausted {
                break;
            }
            actions.clear();
            let in_logs = mode == Mode::Smart && d.starts_with(&logs_root);
            let dir_is_user =
                matches!(mode, Mode::Large | Mode::Duplicates) && user_path(scope, &d);
            let dir_is_home = d == scope.home;
            let has_ignored = !scope.ignored.is_empty();
            let mut stats = ReadStats::default();

            self.reader
                .read_dir(&d, scope, prog, &mut stats, |e, stats| {
                    if e.is_cloud() {
                        stats.skipped += 1;
                        return true;
                    }
                    if e.is_symlink() || e.dev != dev {
                        return true;
                    }
                    if (e.name.starts_with(b".")
                        && !(mode == Mode::Dev && build::is_dot_build_dir_name(e.name)))
                        || is_package_name(e.name)
                    {
                        return true;
                    }
                    if e.is_dir() {
                        if installer_bundle(e.name) {
                            if mode == Mode::Smart && !in_logs {
                                actions.push(WalkAction::Add(d.join(e.name_os()), Kind::Installer));
                            }
                            return true;
                        }
                        if mode == Mode::Dev && build::is_build_dir_name(e.name) {
                            let p = d.join(e.name_os());
                            if !build::in_cache(scope, &p) {
                                actions.push(WalkAction::CheckDevBuild(p));
                            }
                            return true;
                        }
                        if e.name != b"node_modules" && e.name != b"Backups.backupdb" {
                            let p = d.join(e.name_os());
                            if p != user_lib && !(mode == Mode::Dev && build::in_cache(scope, &p)) {
                                actions.push(WalkAction::Descend(p));
                            }
                        }
                        return true;
                    }
                    if !e.is_file() || e.nlink != 1 || e.len == 0 {
                        return true;
                    }
                    match mode {
                        Mode::Smart if in_logs => {
                            if e.mtime.0 < log_cutoff && has_log_suffix(e.name) {
                                actions.push(WalkAction::Add(d.join(e.name_os()), Kind::Log));
                            }
                        }
                        Mode::Smart
                            if !in_logs
                                && (has_ext_ci(e.name, b"dmg")
                                    || has_ext_ci(e.name, b"pkg")
                                    || has_ext_ci(e.name, b"mpkg")
                                    || has_ext_ci(e.name, b"xip")
                                    || has_ext_ci(e.name, b"iso")) =>
                        {
                            actions.push(WalkAction::Add(d.join(e.name_os()), Kind::Installer));
                        }
                        Mode::Large
                            if dir_is_user
                                && e.len >= min_large
                                && e.alloc_bytes >= min_large
                                && e.name != b"node_modules"
                                && e.name != b"Backups.backupdb"
                                && !(dir_is_home
                                    && (e.name == b"Library" || e.name == b"Applications")) =>
                        {
                            let p = d.join(e.name_os());
                            if user_path(scope, &p) {
                                actions.push(WalkAction::Add(p, Kind::Large));
                            }
                        }
                        Mode::Duplicates
                            if dir_is_user
                                && e.name != b"node_modules"
                                && e.name != b"Backups.backupdb"
                                && !(dir_is_home
                                    && (e.name == b"Library" || e.name == b"Applications")) =>
                        {
                            let p = d.join(e.name_os());
                            if !has_ignored || !scope.blocked(&p) {
                                if files.len() >= MAX_ROWS {
                                    stats.exhausted = true;
                                    stats.truncated = true;
                                    return false;
                                }
                                files.push(duplicates::Candidate::from_bulk(
                                    p,
                                    e.stamp(),
                                    e.alloc_bytes,
                                ));
                            }
                        }
                        _ => {}
                    }
                    true
                });
            stats.apply(&mut self.out);

            for action in actions.drain(..) {
                if prog.stop() || self.out.exhausted {
                    break;
                }
                match action {
                    WalkAction::Add(p, kind) => self.add(&p, kind, "", 0),
                    WalkAction::CheckDevBuild(p) => {
                        if build::evidence(scope, &p).is_some() {
                            self.add(&p, Kind::Build, "", 0);
                        } else if p.file_name() != Some(OsStr::new("node_modules"))
                            && p != user_lib
                            && !pending.push((), p, depth + 1, &mut self.out)
                        {
                            break;
                        }
                    }
                    WalkAction::Descend(p) => {
                        if !pending.push((), p, depth + 1, &mut self.out) {
                            break;
                        }
                    }
                }
            }
        }
        files
    }
    /// Count bundle IDs of nested helpers, LoginItems, PlugIns and XPCServices inside
    /// an installed `.app` so their Library data is never mistaken for an orphan leftover.
    fn collect_nested_owners(&self, app_bundle: &Path, inv: &mut Inventory) {
        const SUBS: &[&str] = &[
            "Contents/PlugIns",
            "Contents/Library/LoginItems",
            "Contents/Helpers",
            "Contents/XPCServices",
            "Contents/Frameworks",
        ];
        for sub in SUBS {
            if self.prog.stop() || inv.counts.len() >= MAX_ROWS {
                inv.incomplete = true;
                return;
            }
            let dir = app_bundle.join(sub);
            // An absent optional folder is normal. An unreadable one cannot
            // establish that its helpers have no claim on Library data.
            match dir.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Ok(m) if m.is_dir() && !cloud(&m) && !self.s.blocked(&dir) && exact(&dir) => (),
                _ => {
                    inv.incomplete = true;
                    continue;
                }
            }
            let Ok(reader) = fs::read_dir(&dir) else {
                inv.incomplete = true;
                continue;
            };
            for (index, entry) in reader.enumerate() {
                if self.prog.stop() || index >= MAX_ROWS || inv.counts.len() >= MAX_ROWS {
                    inv.incomplete = true;
                    return;
                }
                let Ok(entry) = entry else {
                    inv.incomplete = true;
                    continue;
                };
                let p = entry.path();
                if !p.extension().is_some_and(|e| {
                    e.eq_ignore_ascii_case("app")
                        || e.eq_ignore_ascii_case("appex")
                        || e.eq_ignore_ascii_case("xpc")
                }) {
                    continue;
                }
                if !self.s.blocked(&p)
                    && p.symlink_metadata().is_ok_and(|m| m.is_dir() && !cloud(&m))
                    && let Some(id) = bundle_id(&p)
                {
                    inv.count(&id);
                } else {
                    inv.incomplete = true;
                }
            }
        }
    }
    fn scan_app_root(&mut self, root: &Path, collect_apps: bool, inv: &mut Inventory) {
        if self.s.blocked(root) {
            // Excluding a bundle must not make its data look abandoned.
            inv.incomplete = true;
        }
        let mut dirs = Pending::new((), root);
        let mut actions: Vec<AppAction> = Vec::new();
        while let Some((_, dir, depth)) = dirs.pop() {
            if self.prog.stop() || self.out.exhausted {
                inv.incomplete = true;
                return;
            }
            actions.clear();
            let mut stats = ReadStats::default();
            self.reader
                .read_dir(&dir, self.s, self.prog, &mut stats, |e, stats| {
                    let is_app = has_ext_ci(e.name, b"app");
                    let is_owner_bundle =
                        is_app || has_ext_ci(e.name, b"appex") || has_ext_ci(e.name, b"prefpane");
                    if e.is_symlink() {
                        actions.push(AppAction::Symlink {
                            path: dir.join(e.name_os()),
                            is_app,
                            is_owner_bundle,
                        });
                        return true;
                    }
                    if !e.is_dir() {
                        return true;
                    }
                    if e.is_cloud() {
                        stats.skipped += 1;
                        return true;
                    }
                    if is_owner_bundle {
                        actions.push(AppAction::Bundle {
                            path: dir.join(e.name_os()),
                            is_app,
                        });
                    } else if !is_package_name(e.name) {
                        actions.push(AppAction::Descend(dir.join(e.name_os())));
                    }
                    true
                });
            stats.apply(&mut self.out);

            for action in actions.drain(..) {
                if self.prog.stop() || self.out.exhausted {
                    inv.incomplete = true;
                    return;
                }
                match action {
                    AppAction::Symlink {
                        path: p,
                        is_app,
                        is_owner_bundle,
                    } => {
                        if is_owner_bundle
                            && (inv.counts.len() >= MAX_ROWS || inv.apps.len() >= MAX_ROWS)
                        {
                            self.out.exhaust();
                            inv.incomplete = true;
                            return;
                        }
                        if !is_owner_bundle && p.metadata().map_or(true, |m| m.is_dir()) {
                            inv.incomplete = true;
                        }
                        // A linked bundle can establish ownership, but is never
                        // traversed for cleanup or offered as an uninstall target.
                        if is_owner_bundle {
                            let resolved = p.canonicalize().ok().filter(|target| {
                                !self.s.blocked(target)
                                    && target
                                        .symlink_metadata()
                                        .is_ok_and(|m| m.is_dir() && !cloud(&m))
                            });
                            if let Some(target) = resolved
                                && let Some(id) = bundle_id(&target)
                            {
                                inv.count(&id);
                                if is_app {
                                    self.collect_nested_owners(&target, inv);
                                }
                            } else {
                                inv.incomplete = true;
                            }
                        }
                    }
                    AppAction::Bundle { path: p, is_app } => {
                        if inv.counts.len() >= MAX_ROWS || inv.apps.len() >= MAX_ROWS {
                            self.out.exhaust();
                            inv.incomplete = true;
                            return;
                        }
                        if self.s.blocked(&p) {
                            inv.incomplete = true;
                            continue;
                        }
                        if let Some(id) = bundle_id(&p) {
                            inv.count(&id);
                            if is_app {
                                self.collect_nested_owners(&p, inv);
                                if collect_apps && !protected_id(&id) && !p.starts_with("/System") {
                                    inv.apps.push((p, id));
                                }
                            }
                        } else {
                            inv.incomplete = true;
                        }
                    }
                    AppAction::Descend(p) => {
                        if !dirs.push((), p, depth + 1, &mut self.out) {
                            break;
                        }
                    }
                }
            }
        }
    }
    fn installed(&mut self, collect_apps: bool) -> Inventory {
        let mut inv = Inventory::default();
        for root in &self.s.apps {
            self.scan_app_root(root, collect_apps, &mut inv);
            if self.prog.stop() || self.out.exhausted {
                return inv;
            }
        }
        // Additional read-only ownership roots (Input Methods, PreferencePanes) never
        // surface as uninstall targets, only protect active extensions from orphan scans.
        for root in &self.s.owners {
            self.scan_app_root(root, false, &mut inv);
            if self.prog.stop() || self.out.exhausted {
                return inv;
            }
        }
        inv.incomplete |= self.out.truncated || self.out.skipped != 0 || self.prog.stop();
        inv
    }
    fn app_rows(&mut self, include_apps: bool, include_orphans: bool) {
        self.prog
            .set_detail("发现已安装应用", "Discovering installed apps");
        let Inventory {
            mut apps,
            counts,
            incomplete,
        } = self.installed(include_apps);
        self.out.inventory_incomplete = incomplete;
        if self.prog.stop() || self.out.exhausted {
            return;
        }
        let lib = resolve_or_raw(&self.s.home, Path::new("Library"));
        let mut next_group = 1usize;
        if include_apps {
            apps.sort_by_key(|(p, _)| p.file_name().unwrap_or_default().to_ascii_lowercase());
            if !apps.is_empty() {
                self.prog.total.store(apps.len() as u64, Relaxed);
                self.prog.checked.store(0, Relaxed);
            }
            for (index, (path, id)) in apps.into_iter().enumerate() {
                if self.prog.stop() || self.out.exhausted {
                    break;
                }
                let app_name = path
                    .file_stem()
                    .or_else(|| path.file_name())
                    .map_or_else(|| id.clone(), |n| n.to_string_lossy().into_owned());
                self.prog.set_detail(
                    format!("分析应用 · {app_name}"),
                    format!("Analyzing · {app_name}"),
                );
                let group = index + 1;
                next_group = group + 1;
                self.add(&path, Kind::App, &id, group);
                if let Some(row) = self
                    .out
                    .rows
                    .last_mut()
                    .filter(|r| r.group == group && r.kind == Kind::App && r.selectable())
                {
                    let info = crate::core::thin::inspect_app_universal_overhead(&path, self.prog);
                    if info.reclaimable_bytes > 0 {
                        row.note = crate::core::thin::format_universal_note(&info);
                    }
                }
                self.prog.checked.store((index + 1) as u64, Relaxed);
                if counts[&id.to_ascii_lowercase()] != 1
                    || self
                        .out
                        .rows
                        .last()
                        .is_none_or(|r| r.group != group || !r.selectable())
                {
                    continue;
                }
                let id_lower = id.to_ascii_lowercase();
                for sub in LIBS {
                    if matches!(sub, "Containers" | "Application Scripts")
                        && CHAT.iter().any(|(_, dirs)| {
                            dirs.iter()
                                .any(|d| d.to_ascii_lowercase().ends_with(&format!("/{id_lower}")))
                        })
                    {
                        continue;
                    }
                    let suffix = match sub {
                        "Preferences" | "LaunchAgents" => ".plist",
                        "Saved Application State" => ".savedState",
                        _ => "",
                    };
                    let rel = format!("{sub}/{id}{suffix}");
                    let p = resolve_or_raw(&lib, Path::new(&rel));
                    if !social_path(&lib, &p) {
                        self.add(&p, Kind::Related, &id, group)
                    }
                }
            }
        }
        if include_orphans && !self.prog.stop() && !self.out.exhausted {
            self.prog.total.store(0, Relaxed);
            self.prog.clear_fraction();
            self.prog
                .set_detail("检查卸载残留数据", "Checking app leftovers");
            let mut candidates: Vec<(PathBuf, String)> = Vec::new();
            for sub in LIBS {
                // Require a confirmed host application for sensitive extension and service data.
                if matches!(sub, "LaunchAgents" | "Containers" | "Application Scripts") {
                    continue;
                }
                let dir = resolve_or_raw(&lib, Path::new(sub));
                candidates.clear();
                let mut stats = ReadStats::default();
                self.reader
                    .read_dir(&dir, self.s, self.prog, &mut stats, |e, _| {
                        let Some(name) = e.name_str() else {
                            return true;
                        };
                        let Some(id) = (match sub {
                            "Preferences" | "LaunchAgents" => name.strip_suffix(".plist"),
                            "Saved Application State" => name.strip_suffix(".savedState"),
                            _ => Some(name),
                        }) else {
                            return true;
                        };
                        if valid_id(id)
                            && id.matches('.').count() >= 2
                            && !protected_id(id)
                            && !has_owner(&counts, id)
                        {
                            let p = dir.join(e.name_os());
                            if !social_path(&lib, &p) {
                                candidates.push((p, id.to_owned()));
                            }
                        }
                        true
                    });
                stats.apply(&mut self.out);
                for (p, id) in candidates.drain(..) {
                    if self.prog.stop() || self.out.exhausted {
                        break;
                    }
                    let group = if include_apps {
                        let g = next_group;
                        next_group += 1;
                        g
                    } else {
                        0
                    };
                    self.add(&p, Kind::Orphan, &id, group);
                }
            }
        }
    }
}
pub(super) fn installed_counts(s: &Scope, prog: &Progress) -> Option<HashMap<String, usize>> {
    let mut scanner = Scanner::new(s, prog);
    let inventory = scanner.installed(false);
    (!prog.stop() && !scanner.out.truncated && !inventory.incomplete).then_some(inventory.counts)
}
fn social_path(lib: &Path, p: &Path) -> bool {
    p.strip_prefix(lib).is_ok_and(|rel| {
        CHAT.iter()
            .any(|(_, dirs)| dirs.iter().any(|d| starts_with_ci(rel, d)))
    })
}
/// Best-effort lowercase app-name -> Bundle ID lookup for installed third-party `.app` bundles.
/// Used to identify non-reverse-DNS caches in `~/Library/Caches` (e.g. `Notion`, `Cursor`, `Spotify`)
/// and attach their real Bundle ID for running-app checks, without polluting scan skip/visit counts.
fn installed_app_name_map(
    s: &Scope,
    prog: &Progress,
    reader: &mut BulkReader,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let probe = prog.child_budget();
    let mut apps: Vec<PathBuf> = Vec::new();
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for root in &s.apps {
        if prog.stop() || root.starts_with("/System") {
            continue;
        }
        apps.clear();
        subdirs.clear();
        let mut stats = ReadStats::default();
        reader.read_dir(root, s, &probe, &mut stats, |e, _| {
            if !e.is_dir() || e.is_symlink() || e.is_cloud() {
                return true;
            }
            if has_ext_ci(e.name, b"app") {
                apps.push(root.join(e.name_os()));
            } else if !is_package_name(e.name) && !e.name.starts_with(b".") {
                subdirs.push(root.join(e.name_os()));
            }
            true
        });
        for sub in subdirs.drain(..) {
            if prog.stop() {
                return map;
            }
            let mut sub_stats = ReadStats::default();
            reader.read_dir(&sub, s, &probe, &mut sub_stats, |e, _| {
                if e.is_dir() && !e.is_symlink() && !e.is_cloud() && has_ext_ci(e.name, b"app") {
                    apps.push(sub.join(e.name_os()));
                }
                true
            });
        }
        for app in apps.drain(..) {
            if prog.stop() {
                return map;
            }
            if let Some(stem) = app.file_stem().and_then(|n| n.to_str())
                && let Some(id) = bundle_id(&app)
                && !protected_id(&id)
            {
                let key = stem.to_ascii_lowercase();
                if key.len() >= 2 {
                    map.entry(key).or_insert(id);
                }
            }
        }
    }
    map
}

fn electron_app_support_id(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "cursor" => Some("com.todesktop.230313mzl4w4u92"),
        "windsurf" => Some("com.exafunction.windsurf"),
        "code" => Some("com.microsoft.VSCode"),
        "claude" => Some("com.anthropic.claudefordesktop"),
        "chatgpt" => Some("com.openai.chat"),
        "notion" => Some("notion.id"),
        "spotify" => Some("com.spotify.client"),
        "figma" => Some("com.figma.Desktop"),
        "obsidian" => Some("md.obsidian"),
        "linear" => Some("com.linear"),
        "postman" => Some("com.postmanlabs.mac"),
        "insomnia" => Some("com.insomnia.app"),
        "raycast" => Some("com.raycast.macos"),
        "arc" => Some("company.thebrowser.Browser"),
        "lm studio" => Some("ai.elementlabs.lmstudio"),
        "cherrystudio" | "cherry studio" => Some("com.kangfenmao.CherryStudio"),
        "zed" => Some("dev.zed.Zed"),
        "antigravity" => Some("com.google.antigravity"),
        _ => None,
    }
}

fn match_app_cache_owner(name: &str, app_names: &HashMap<String, String>) -> Option<String> {
    let low = name.to_ascii_lowercase();
    for cand in [
        Some(low.as_str()),
        low.strip_suffix(" cache"),
        low.strip_suffix("-cache"),
        low.strip_suffix("_cache"),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(id) = app_names.get(cand) {
            return Some(id.clone());
        }
    }
    None
}

pub fn run(mode: Mode, s: &Scope, prog: &Progress) -> Report {
    let Some(_permit) = scheduler::DISK.acquire(prog) else {
        return Report::default();
    };
    let mut x = Scanner::new(s, prog);
    let lib = resolve_or_raw(&s.home, Path::new("Library"));
    match mode {
        Mode::Smart => {
            let mut seen_paths: HashSet<PathBuf> = HashSet::new();
            let mut add_unique = |scanner: &mut Scanner<'_>, p: &Path, kind: Kind, id: &str| {
                let key = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
                if seen_paths.insert(key) {
                    scanner.add(p, kind, id, 0);
                }
            };

            prog.set_detail("扫描应用与浏览器缓存", "Scanning app & browser caches");
            let app_names = installed_app_name_map(s, prog, &mut x.reader);
            let caches_dir = resolve_or_raw(&lib, Path::new("Caches"));
            let mut direct_caches: Vec<(PathBuf, String)> = Vec::new();
            let mut browser_dirs: Vec<(PathBuf, String)> = Vec::new();
            let mut stats = ReadStats::default();
            x.reader.read_dir(&caches_dir, s, prog, &mut stats, |e, _| {
                if !e.is_dir() || e.is_symlink() {
                    return true;
                }
                let Some(name) = e.name_str() else {
                    return true;
                };
                if name.starts_with('.') || is_protected_cache_name(name) {
                    return true;
                }
                let p = caches_dir.join(e.name_os());
                if build::in_cache(s, &p) {
                    return true;
                }
                if matches!(name, "Google" | "BraveSoftware") {
                    browser_dirs.push((p, name.to_owned()));
                } else if let Some(id) = direct_browser_cache_id(name) {
                    direct_caches.push((p, id.to_owned()));
                } else if valid_id(name) {
                    direct_caches.push((p, normalize_cache_owner_id(name)));
                } else if let Some(id) = match_app_cache_owner(name, &app_names) {
                    direct_caches.push((p, id));
                }
                true
            });
            stats.apply(&mut x.out);
            for (p, name) in direct_caches {
                if prog.stop() || x.out.exhausted {
                    break;
                }
                add_unique(&mut x, &p, Kind::Cache, &name);
            }
            for (browser_dir, name) in browser_dirs {
                if prog.stop() || x.out.exhausted {
                    break;
                }
                let mut sub_caches: Vec<(PathBuf, &'static str)> = Vec::new();
                let mut sub_stats = ReadStats::default();
                x.reader
                    .read_dir(&browser_dir, s, prog, &mut sub_stats, |e, _| {
                        if !e.is_dir() || e.is_symlink() {
                            return true;
                        }
                        let id = match (name.as_str(), e.name_str()) {
                            ("Google", Some("Chrome")) => "com.google.Chrome",
                            ("Google", Some("Chrome Beta")) => "com.google.Chrome.beta",
                            ("Google", Some("Chrome Canary")) => "com.google.Chrome.canary",
                            ("Google", Some("Chrome Dev")) => "com.google.Chrome.dev",
                            ("Google", Some("Chrome-headless")) => "com.google.Chrome",
                            ("BraveSoftware", Some("Brave-Browser")) => "com.brave.Browser",
                            ("BraveSoftware", Some("Brave-Browser-Beta")) => {
                                "com.brave.Browser.beta"
                            }
                            ("BraveSoftware", Some("Brave-Browser-Nightly")) => {
                                "com.brave.Browser.nightly"
                            }
                            _ => return true,
                        };
                        sub_caches.push((browser_dir.join(e.name_os()), id));
                        true
                    });
                sub_stats.apply(&mut x.out);
                for (child, id) in sub_caches {
                    if prog.stop() || x.out.exhausted {
                        break;
                    }
                    add_unique(&mut x, &child, Kind::Cache, id);
                }
            }

            // Unified sweep: include package-manager & tool caches directly in Smart Clean.
            prog.set_detail("扫描开发工具与包缓存", "Scanning dev & package caches");
            for (path, host_id) in build::CACHES {
                if prog.stop() || x.out.exhausted {
                    break;
                }
                let resolved = resolve_or_raw(&s.home, Path::new(path));
                if resolved.exists() {
                    add_unique(&mut x, &resolved, Kind::Package, host_id);
                }
            }

            // Unified sweep (`mo clean` + `mo purge`): discover project build outputs
            // (`target`, `node_modules`, `.next`, `build`, `Pods`, etc.) in standard code roots.
            prog.set_detail("扫描项目构建产物", "Scanning project build outputs");
            const DEV_ROOTS: &[&str] = &[
                "code",
                "Developer",
                "Projects",
                "workspace",
                "Workspace",
                "src",
            ];
            let mut walked_dev: HashSet<PathBuf> = HashSet::new();
            for rel in DEV_ROOTS {
                if prog.stop() || x.out.exhausted {
                    break;
                }
                if let Some(dir) = resolve_under(&s.home, Path::new(rel)).filter(|p| p.is_dir())
                    && walked_dev.insert(dir.clone())
                {
                    x.walk(&dir, Mode::Dev);
                }
            }

            // Safe rebuildable Chromium/Electron cache leaves inside third-party Application Support dirs.
            prog.set_detail("扫描容器与桌面应用缓存", "Scanning container & app caches");
            let app_support_dir = resolve_or_raw(&lib, Path::new("Application Support"));
            if app_support_dir.is_dir() {
                const LEAF_CACHES: &[&str] = &[
                    "Cache",
                    "Cache.noindex",
                    "Code Cache",
                    "GPUCache",
                    "GPUPersistentCache",
                    "GrShaderCache",
                    "ShaderCache",
                    "GraphiteDawnCache",
                    "DawnGraphiteCache",
                    "DawnWebGPUCache",
                    "CachedData",
                    "CachedExtensionVSIXs",
                    "Extensions Update Cache",
                    "Crashpad/completed",
                ];
                let mut electron_roots: Vec<(PathBuf, String)> = Vec::new();
                let mut as_stats = ReadStats::default();
                x.reader
                    .read_dir(&app_support_dir, s, prog, &mut as_stats, |e, _| {
                        if !e.is_dir() || e.is_symlink() || e.is_cloud() {
                            return true;
                        }
                        let Some(name) = e.name_str() else {
                            return true;
                        };
                        if name.starts_with('.') || is_protected_cache_name(name) {
                            return true;
                        }
                        let app_dir = app_support_dir.join(e.name_os());
                        if social_path(&lib, &app_dir) || s.excluded(&app_dir) {
                            return true;
                        }
                        let owner = electron_app_support_id(name)
                            .map(str::to_owned)
                            .or_else(|| match_app_cache_owner(name, &app_names));
                        if let Some(id) = owner {
                            electron_roots.push((app_dir, id));
                        }
                        true
                    });
                as_stats.apply(&mut x.out);
                for (app_dir, id) in electron_roots {
                    if prog.stop() || x.out.exhausted {
                        break;
                    }
                    for leaf in LEAF_CACHES {
                        if prog.stop() || x.out.exhausted {
                            break;
                        }
                        let candidate = app_dir.join(leaf);
                        if candidate
                            .symlink_metadata()
                            .is_ok_and(|m| m.is_dir() && !m.is_symlink() && !cloud(&m))
                        {
                            add_unique(&mut x, &candidate, Kind::Cache, &id);
                        }
                    }
                }

                // Strictly rebuildable Chromium browser root & profile cache leaves only.
                // Never touches Cookies, Login Data, Bookmarks, History, Local Storage or IndexedDB.
                const CHROMIUM_ROOTS: &[(&str, &str)] = &[
                    ("Google/Chrome", "com.google.Chrome"),
                    ("Google/Chrome Beta", "com.google.Chrome.beta"),
                    ("Google/Chrome Canary", "com.google.Chrome.canary"),
                    ("BraveSoftware/Brave-Browser", "com.brave.Browser"),
                    ("Microsoft Edge", "com.microsoft.edgemac"),
                    ("Arc/User Data", "company.thebrowser.Browser"),
                    ("Vivaldi", "com.vivaldi.Vivaldi"),
                    ("Chromium", "org.chromium.Chromium"),
                ];
                const BROWSER_TOP_LEAVES: &[&str] = &[
                    "GrShaderCache",
                    "ShaderCache",
                    "GraphiteDawnCache",
                    "GPUPersistentCache",
                    "Crashpad/completed",
                ];
                const PROFILE_LEAVES: &[&str] = &[
                    "Code Cache",
                    "GPUCache",
                    "DawnGraphiteCache",
                    "DawnWebGPUCache",
                    "Service Worker/CacheStorage",
                ];
                for (rel_root, host_id) in CHROMIUM_ROOTS {
                    if prog.stop() || x.out.exhausted {
                        break;
                    }
                    let root_dir = resolve_or_raw(&app_support_dir, Path::new(rel_root));
                    if !root_dir
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_dir() && !m.is_symlink() && !cloud(&m))
                    {
                        continue;
                    }
                    for leaf in BROWSER_TOP_LEAVES {
                        if prog.stop() || x.out.exhausted {
                            break;
                        }
                        let candidate = root_dir.join(leaf);
                        if candidate
                            .symlink_metadata()
                            .is_ok_and(|m| m.is_dir() && !m.is_symlink() && !cloud(&m))
                        {
                            add_unique(&mut x, &candidate, Kind::Cache, host_id);
                        }
                    }
                    let mut profiles: Vec<PathBuf> = Vec::new();
                    let mut pr_stats = ReadStats::default();
                    x.reader
                        .read_dir(&root_dir, s, prog, &mut pr_stats, |e, _| {
                            if !e.is_dir() || e.is_symlink() || e.is_cloud() {
                                return true;
                            }
                            let Some(name) = e.name_str() else {
                                return true;
                            };
                            if name == "Default" || name.starts_with("Profile ") {
                                profiles.push(root_dir.join(e.name_os()));
                            }
                            true
                        });
                    pr_stats.apply(&mut x.out);
                    for profile_dir in profiles {
                        for leaf in PROFILE_LEAVES {
                            if prog.stop() || x.out.exhausted {
                                break;
                            }
                            let candidate = profile_dir.join(leaf);
                            if candidate
                                .symlink_metadata()
                                .is_ok_and(|m| m.is_dir() && !m.is_symlink() && !cloud(&m))
                            {
                                add_unique(&mut x, &candidate, Kind::Cache, host_id);
                            }
                        }
                    }
                }
            }

            // Safe third-party sandboxed container caches (`~/Library/Containers/<id>/Data/Library/Caches/<id>`).
            let containers_dir = resolve_or_raw(&lib, Path::new("Containers"));
            if containers_dir.is_dir() {
                let mut container_caches: Vec<(PathBuf, String)> = Vec::new();
                let mut c_stats = ReadStats::default();
                x.reader
                    .read_dir(&containers_dir, s, prog, &mut c_stats, |e, _| {
                        if !e.is_dir() || e.is_symlink() || e.is_cloud() {
                            return true;
                        }
                        let Some(id) = e.name_str() else {
                            return true;
                        };
                        if !valid_id(id) || protected_id(id) {
                            return true;
                        }
                        let container = containers_dir.join(e.name_os());
                        if social_path(&lib, &container) || s.excluded(&container) {
                            return true;
                        }
                        let cache = container.join("Data/Library/Caches").join(id);
                        if cache
                            .symlink_metadata()
                            .is_ok_and(|m| m.is_dir() && !m.is_symlink() && !cloud(&m))
                        {
                            container_caches.push((cache, id.to_owned()));
                        }
                        true
                    });
                c_stats.apply(&mut x.out);
                for (cache, id) in container_caches {
                    if prog.stop() || x.out.exhausted {
                        break;
                    }
                    add_unique(&mut x, &cache, Kind::Cache, &id);
                }
            }

            prog.set_detail("扫描日志与安装包", "Scanning logs & installers");
            for path in [
                resolve_or_raw(&lib, Path::new("Logs")),
                resolve_or_raw(&s.home, Path::new("Downloads")),
                resolve_or_raw(&s.home, Path::new("Desktop")),
            ] {
                if !matches!(path.try_exists(), Ok(false)) {
                    x.walk(&path, mode);
                }
            }
        }
        Mode::Space => return space::build(s, prog),
        Mode::Large => {
            x.walk(&s.root, mode);
        }
        Mode::Dev => {
            for (path, host_id) in build::CACHES {
                let resolved = resolve_or_raw(&s.home, Path::new(path));
                x.add(&resolved, Kind::Package, host_id, 0);
            }
            x.walk(&s.root, mode);
        }
        Mode::Apps => x.app_rows(true, true),
        Mode::Orphans => x.app_rows(false, true),
        Mode::Duplicates => {
            let files = x.walk(&s.root, mode);
            duplicates::groups(files, prog, &mut x.out);
            // Keep protection attached to the path when the user switches keepers.
            for row in &mut x.out.rows {
                x.guards.protect(row, s, prog);
            }
        }
        Mode::Social => {
            for (i, (name, dirs)) in CHAT.iter().enumerate() {
                for d in *dirs {
                    let resolved = resolve_or_raw(&lib, Path::new(d));
                    x.add(&resolved, Kind::Social, name, i + 1);
                }
            }
        }
        Mode::Changes => return history::changes(s),
        Mode::Optimize | Mode::Monitor | Mode::Brew | Mode::Settings => {}
    }
    if x.out.rows.iter().any(|row| {
        (row.selectable() || row.can_recheck_build() || row.kind == Kind::Original)
            && row.needs_image_check()
    }) {
        let images = crate::platform::mounted_disk_images_detailed(prog);
        for row in &mut x.out.rows {
            if (row.selectable()
                || row.can_recheck_build()
                || (row.kind == Kind::Original && row.hold.is_none()))
                && row.needs_image_check()
            {
                row.hold = match &images {
                    None => Some(Hold::Incomplete),
                    Some(list) if row.mounted_image(list) => Some(Hold::MountedImage),
                    _ => row.hold,
                };
            }
        }
    }
    if !matches!(mode, Mode::Apps | Mode::Duplicates) {
        x.out.rows.sort_by_key(|r| std::cmp::Reverse(r.bytes));
    }
    x.out.visited = prog.visited.load(Relaxed);
    x.out
}
