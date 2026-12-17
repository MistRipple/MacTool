mod build;
mod bulk;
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
    pub fn local(home: PathBuf, mode: Mode) -> Self {
        let root = match mode {
            Mode::Large | Mode::Duplicates => resolve_under(&home, Path::new("Downloads"))
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| home.join("Downloads")),
            Mode::Dev => ["code", "Developer", "Projects"]
                .iter()
                .find_map(|d| resolve_under(&home, Path::new(d)).filter(|p| p.is_dir()))
                .unwrap_or_else(|| home.clone()),
            _ => home.clone(),
        };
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
        self.ignored.iter().any(|x| p.starts_with(x)) || self.own_data(p)
    }
    /// Direct child names inside `dir` that are excluded (assuming `dir` itself is not excluded).
    /// Computed once per directory so inner file loops avoid allocating child `PathBuf`s.
    pub(super) fn excluded_children(&self, dir: &Path) -> Vec<&OsStr> {
        let mut out = Vec::new();
        for x in &self.ignored {
            if x.parent() == Some(dir)
                && let Some(name) = x.file_name()
            {
                out.push(name);
            }
        }
        if let Ok(rel) = dir.strip_prefix(&self.home) {
            if rel == Path::new("Library/Application Support") {
                out.push(OsStr::new("Tido"));
            } else if rel == Path::new("Library/Caches") {
                out.push(OsStr::new("dev.tido.app"));
            } else if rel == Path::new("Library/Preferences") {
                out.push(OsStr::new("dev.tido.app.plist"));
            }
        }
        out
    }
    fn own_data(&self, p: &Path) -> bool {
        p.strip_prefix(&self.home).is_ok_and(|rel| {
            rel.starts_with("Library/Application Support/Tido")
                || rel.starts_with("Library/Caches/dev.tido.app")
                || rel == Path::new("Library/Preferences/dev.tido.app.plist")
        })
    }
    pub fn blocked(&self, p: &Path) -> bool {
        self.own_data(p)
            || self
                .ignored
                .iter()
                .any(|x| p.starts_with(x) || x.starts_with(p))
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
        _ => None,
    }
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
fn user_path_within(s: &Scope, root: &Path, p: &Path) -> bool {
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
}
#[derive(Default)]
pub(super) struct Meter {
    links: HashSet<(u64, u64)>,
}
pub(super) struct Measurement {
    bytes: u64,
    pub fingerprint: [u8; 32],
    pub suspicious: bool,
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
        if kind == Kind::Build {
            let (name, marker) = build::evidence(ctx.scope, path)?;
            if let Some(marker) = marker {
                hash_entry_meta(&mut digest, Path::new(name), &marker);
            }
        }
        let mut bytes = self.bytes_meta(root);
        hash_entry_meta(&mut digest, path, root);
        let mut suspicious = false;
        if root.is_dir() {
            let check_suspicious = matches!(kind, Kind::Build | Kind::Package);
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
                    scratch_path.push(name_os);
                    if check_suspicious
                        && build::suspicious(kind, path, &scratch_path, e.is_dir(), e.is_file())
                    {
                        suspicious = true;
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
            suspicious,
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

struct Scanner<'a> {
    s: &'a Scope,
    prog: &'a Progress,
    out: Report,
    reader: BulkReader,
}
impl<'a> Scanner<'a> {
    fn new(s: &'a Scope, prog: &'a Progress) -> Self {
        Self {
            s,
            prog,
            out: Report::default(),
            reader: BulkReader::new(),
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
        r.id = id.into();
        r.group = group;
        r.modified = m.mtime();
        if matches!(k, Kind::Orphan | Kind::Related) && self.out.inventory_incomplete {
            r.hold = Some(Hold::UnverifiedOwner);
        } else if self.s.blocked(p) {
            r.hold = Some(Hold::Protected);
        } else if self.out.exhausted || before != self.out.skipped || m.is_file() && m.nlink() != 1
        {
            r.hold = Some(Hold::Incomplete);
        } else if measure.suspicious {
            r.hold = Some(Hold::PossibleSource);
        } else if !matches!(k, Kind::Social | Kind::File | Kind::Folder) {
            r.stamp = Some(Stamp::new(&m));
            r.tree = Some(measure.fingerprint)
        }
        self.out.rows.push(r);
    }
    fn walk(&mut self, root: &Path, mode: Mode) -> Vec<duplicates::Candidate> {
        if self.s.excluded(root) || mode == Mode::Dev && build::in_cache(self.s, root) {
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
                        if mode == Mode::Smart && !in_logs && has_ext_ci(e.name, b"mpkg") {
                            actions.push(WalkAction::Add(d.join(e.name_os()), Kind::Installer));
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
                                    || has_ext_ci(e.name, b"xip")) =>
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
                return;
            }
            let Some(dir) = resolve_under(app_bundle, Path::new(sub)) else {
                continue;
            };
            let Ok(reader) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in reader.flatten() {
                if self.prog.stop() || inv.counts.len() >= MAX_ROWS {
                    return;
                }
                let p = entry.path();
                let is_nested = p.extension().is_some_and(|e| {
                    e.eq_ignore_ascii_case("app")
                        || e.eq_ignore_ascii_case("appex")
                        || e.eq_ignore_ascii_case("xpc")
                });
                if !is_nested {
                    continue;
                }
                if p.symlink_metadata().is_ok_and(|m| m.is_dir() && !cloud(&m))
                    && let Some(id) = bundle_id(&p)
                {
                    inv.count(&id);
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
                    let is_owner_bundle = is_app
                        || (!collect_apps
                            && (has_ext_ci(e.name, b"appex") || has_ext_ci(e.name, b"prefpane")));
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
    fn app_rows(&mut self, orphan: bool) {
        let Inventory {
            mut apps,
            counts,
            incomplete,
        } = self.installed(!orphan);
        self.out.inventory_incomplete = incomplete;
        if self.prog.stop() || self.out.exhausted {
            return;
        }
        let lib = resolve_or_raw(&self.s.home, Path::new("Library"));
        if orphan {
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
                            && !crate::platform::host_bundle_ids(id)
                                .iter()
                                .any(|cand| counts.contains_key(&cand.to_ascii_lowercase()))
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
                    self.add(&p, Kind::Orphan, &id, 0);
                }
            }
        } else {
            apps.sort_by_key(|(p, _)| p.file_name().unwrap_or_default().to_ascii_lowercase());
            for (index, (path, id)) in apps.into_iter().enumerate() {
                if self.prog.stop() || self.out.exhausted {
                    break;
                }
                let group = index + 1;
                self.add(&path, Kind::App, &id, group);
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
                    direct_caches.push((p, name.to_owned()));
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
                x.add(&p, Kind::Cache, &name, 0);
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
                    x.add(&child, Kind::Cache, id, 0);
                }
            }
            for path in [
                resolve_or_raw(&lib, Path::new("Logs")),
                resolve_or_raw(&s.home, Path::new("Downloads")),
            ] {
                if !matches!(path.try_exists(), Ok(false)) {
                    x.walk(&path, mode);
                }
            }
            if x.out.rows.iter().any(|r| {
                r.kind == Kind::Installer
                    && r.path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("dmg"))
            }) {
                let mounted = crate::platform::mounted_disk_images();
                if !mounted.is_empty() {
                    for row in &mut x.out.rows {
                        if row.kind == Kind::Installer
                            && row.hold.is_none()
                            && mounted.contains(&row.path)
                        {
                            row.hold = Some(Hold::MountedImage);
                        }
                    }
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
        Mode::Apps | Mode::Orphans => x.app_rows(mode == Mode::Orphans),
        Mode::Duplicates => {
            let files = x.walk(&s.root, mode);
            duplicates::groups(files, prog, &mut x.out);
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
        Mode::Settings => {}
    }
    if !matches!(mode, Mode::Apps | Mode::Duplicates) {
        x.out.rows.sort_by_key(|r| std::cmp::Reverse(r.bytes));
    }
    x.out.visited = prog.visited.load(Relaxed);
    x.out
}
