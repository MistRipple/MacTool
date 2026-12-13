mod build;
mod scheduler;
mod traversal;
use super::*;
use crate::platform::{bundle_id, valid_id};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::os::macos::fs::MetadataExt as MacMeta;
use std::sync::atomic::Ordering::Relaxed;
pub(super) use traversal::{Directory, Pending};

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
        "QQ",
        &[
            "Containers/com.tencent.qq",
            "Application Support/QQ",
            "Containers/com.tencent.mqq",
        ],
    ),
    (
        "Telegram",
        &[
            "Application Support/Telegram Desktop",
            "Group Containers/6N38VWS5BX.ru.keepcoder.Telegram",
            "Containers/ru.keepcoder.Telegram",
        ],
    ),
    (
        "Slack",
        &[
            "Application Support/Slack",
            "Containers/com.tinyspeck.slackmacgap",
        ],
    ),
    ("Discord", &["Application Support/discord"]),
    (
        "Feishu",
        &[
            "Application Support/LarkShell",
            "Application Support/Feishu",
        ],
    ),
    (
        "DingTalk",
        &[
            "Containers/com.alibaba.DingTalkMac",
            "Application Support/DingTalkMac",
        ],
    ),
    (
        "WhatsApp",
        &[
            "Group Containers/group.net.whatsapp.WhatsApp.shared",
            "Containers/net.whatsapp.WhatsApp",
        ],
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub home: PathBuf,
    pub root: PathBuf,
    pub apps: Vec<PathBuf>,
    pub ignored: Vec<PathBuf>,
    pub minimum: u64,
}
impl Scope {
    pub fn local(home: PathBuf, mode: Mode) -> Self {
        let root = match mode {
            Mode::Large | Mode::Duplicates => home.join("Downloads"),
            Mode::Dev => ["code", "Developer", "Projects"]
                .iter()
                .map(|d| home.join(d))
                .find(|p| p.is_dir())
                .unwrap_or_else(|| home.clone()),
            _ => home.clone(),
        };
        Self {
            root,
            apps: vec![
                "/Applications".into(),
                home.join("Applications"),
                "/System/Applications".into(),
            ],
            home,
            ignored: vec![],
            minimum: 100_000_000,
        }
    }
    pub(super) fn excluded(&self, p: &Path) -> bool {
        self.ignored.iter().any(|x| p.starts_with(x)) || self.own_data(p)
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
fn package(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "app"
            | "bundle"
            | "framework"
            | "photoslibrary"
            | "photolibrary"
            | "musiclibrary"
            | "imovielibrary"
            | "fcpbundle"
            | "sparsebundle"
            | "backupbundle"
            | "vmwarevm"
            | "pvm"
            | "xcodeproj"
            | "pages"
            | "key"
            | "numbers"
            | "rtfd"
            | "xpc"
            | "appex"
    )
}
fn user_path(s: &Scope, p: &Path) -> bool {
    p.starts_with(&s.root)
        && !p.starts_with(s.home.join("Library"))
        && !p.starts_with(s.home.join("Applications"))
        && (p.starts_with(&s.home) || p.starts_with("/Volumes"))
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
            package(a)
                || a.file_name().is_some_and(|x| {
                    x.as_encoded_bytes().starts_with(b".")
                        || x == "Library"
                        || x == "Backups.backupdb"
                        || x == "node_modules"
                })
        })
}
fn tick(prog: &Progress, report: &mut Report) -> bool {
    if prog.stop() || report.exhausted {
        return false;
    }
    if prog.visited.fetch_add(1, Relaxed) >= LIMIT {
        report.exhaust();
        return false;
    }
    true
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

fn hash_entry(digest: &mut Sha256, path: &Path, m: &fs::Metadata) {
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

impl Meter {
    pub(super) fn bytes(&mut self, m: &fs::Metadata) -> u64 {
        if m.is_file() && m.nlink() > 1 && !self.links.insert((m.dev(), m.ino())) {
            return 0;
        }
        m.blocks() * 512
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
        let mut digest = Sha256::new();
        if kind == Kind::Build {
            let (name, marker) = build::evidence(scope, path)?;
            if let Some(marker) = marker {
                hash_entry(&mut digest, Path::new(name), &marker);
            }
        }
        let mut bytes = self.bytes(root);
        hash_entry(&mut digest, path, root);
        let mut suspicious = false;
        if root.is_dir() {
            let mut pending = Pending::new((), path);
            while let Some((_, p)) = pending.pop() {
                if prog.stop() {
                    return None;
                }
                if report.exhausted {
                    break;
                }
                if p != path {
                    let Ok(m) = p.symlink_metadata() else {
                        report.skipped += 1;
                        continue;
                    };
                    if m.dev() != root.dev() || cloud(&m) {
                        report.skipped += 1;
                        continue;
                    }
                    if matches!(kind, Kind::Build | Kind::Package)
                        && build::suspicious(kind, path, &p, &m)
                    {
                        suspicious = true;
                    }
                    hash_entry(&mut digest, &p, &m);
                    if m.is_symlink() {
                        continue;
                    }
                    bytes += self.bytes(&m);
                    if !m.is_dir() {
                        continue;
                    }
                }
                let skipped = report.skipped;
                if let Some(entries) = Directory::open(&p, scope, prog, report) {
                    pending.push_sorted(entries, report);
                } else if report.skipped == skipped {
                    // The path existed when measured, so a vanished directory
                    // is also an incomplete scan, even for optional roots.
                    report.skipped += 1;
                }
            }
        }
        (!prog.stop()).then(|| Measurement {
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
struct Scanner<'a> {
    s: &'a Scope,
    prog: &'a Progress,
    out: Report,
    meter: Meter,
}
impl<'a> Scanner<'a> {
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
        let Some(measure) = self
            .meter
            .measure(p, &m, k, self.s, self.prog, &mut self.out)
        else {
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
    fn entries(&mut self, p: &Path) -> Option<Directory<'a>> {
        Directory::open(p, self.s, self.prog, &mut self.out)
    }
    fn walk(&mut self, root: &Path, mode: Mode) -> Vec<Row> {
        if self.s.excluded(root) || mode == Mode::Dev && build::in_cache(self.s, root) {
            return vec![];
        }
        let mut pending = Pending::new((), root);
        let mut files = vec![];
        let Some(dev) = root
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_dir() && !cloud(m))
            .map(|m| m.dev())
        else {
            self.out.skipped += 1;
            return files;
        };
        while let Some((_, d)) = pending.pop() {
            if self.prog.stop() || self.out.exhausted {
                break;
            }
            let Some(mut entries) = self.entries(&d) else {
                continue;
            };
            while let Some(p) = entries.next(&mut self.out) {
                let Ok(m) = p.symlink_metadata() else {
                    self.out.skipped += 1;
                    continue;
                };
                if cloud(&m) {
                    self.out.skipped += 1;
                    continue;
                }
                if m.is_symlink()
                    || m.dev() != dev
                    || mode == Mode::Dev && m.is_dir() && build::in_cache(self.s, &p)
                {
                    continue;
                }
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                if (name.starts_with('.') && !(mode == Mode::Dev && name == ".next")) || package(&p)
                {
                    continue;
                }
                if m.is_dir() {
                    if mode == Mode::Dev && build::evidence(self.s, &p).is_some() {
                        self.add_known(&p, m, Kind::Build, "", 0);
                        continue;
                    }
                    if name != "node_modules"
                        && name != "Library"
                        && name != "Backups.backupdb"
                        && !pending.push((), p, &mut self.out)
                    {
                        break;
                    }
                    continue;
                }
                if !m.is_file() || m.nlink() != 1 || m.len() == 0 {
                    continue;
                }
                match mode {
                    Mode::Smart if p.starts_with(self.s.home.join("Library/Logs")) => {
                        if m.mtime() < now() as i64 - 604800
                            && [".log", ".log.gz", ".ips", ".crash", ".log.1"]
                                .iter()
                                .any(|s| name.ends_with(s))
                        {
                            self.add_known(&p, m, Kind::Log, "", 0)
                        }
                    }
                    Mode::Smart
                        if ["dmg", "pkg", "mpkg"]
                            .iter()
                            .any(|s| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(s))) =>
                    {
                        self.add_known(&p, m, Kind::Installer, "", 0)
                    }
                    Mode::Large if m.len() >= self.s.minimum && user_path(self.s, &p) => {
                        self.add_known(&p, m, Kind::Large, "", 0)
                    }
                    Mode::Duplicates if user_path(self.s, &p) && !self.s.blocked(&p) => {
                        if files.len() >= MAX_ROWS {
                            self.out.exhaust();
                            break;
                        }
                        let mut row = Row::display(p, Kind::Copy, m.blocks() * 512);
                        row.stamp = Some(Stamp::new(&m));
                        row.modified = m.mtime();
                        files.push(row);
                    }
                    _ => {}
                }
            }
        }
        files
    }
    fn installed(&mut self, collect_apps: bool) -> Inventory {
        let mut inv = Inventory::default();
        for root in &self.s.apps {
            if self.s.blocked(root) {
                // Excluding a bundle must not make its data look abandoned.
                inv.incomplete = true;
            }
            let mut dirs = Pending::new((), root);
            while let Some((_, dir)) = dirs.pop() {
                if self.prog.stop() || self.out.exhausted {
                    inv.incomplete = true;
                    return inv;
                }
                let Some(mut entries) = self.entries(&dir) else {
                    continue;
                };
                while let Some(p) = entries.next(&mut self.out) {
                    let is_app = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"));
                    if is_app && (inv.counts.len() >= MAX_ROWS || inv.apps.len() >= MAX_ROWS) {
                        self.out.exhaust();
                        inv.incomplete = true;
                        return inv;
                    }
                    let Ok(meta) = p.symlink_metadata() else {
                        self.out.skipped += 1;
                        continue;
                    };
                    if meta.is_symlink() {
                        if !is_app && p.metadata().map_or(true, |m| m.is_dir()) {
                            inv.incomplete = true;
                        }
                        // A linked bundle can establish ownership, but is never
                        // traversed for cleanup or offered as an uninstall target.
                        if is_app {
                            let id = p
                                .canonicalize()
                                .ok()
                                .filter(|target| {
                                    !self.s.blocked(target)
                                        && target
                                            .symlink_metadata()
                                            .is_ok_and(|m| m.is_dir() && !cloud(&m))
                                })
                                .and_then(|target| bundle_id(&target));
                            if let Some(id) = id {
                                inv.count(&id);
                            } else {
                                inv.incomplete = true;
                            }
                        }
                        continue;
                    }
                    if !meta.is_dir() {
                        continue;
                    }
                    if cloud(&meta) {
                        self.out.skipped += 1;
                        continue;
                    }
                    if is_app {
                        if self.s.blocked(&p) {
                            inv.incomplete = true;
                            continue;
                        }
                        if let Some(id) = bundle_id(&p) {
                            inv.count(&id);
                            if collect_apps && !protected_id(&id) && !p.starts_with("/System") {
                                inv.apps.push((p, id));
                            }
                        } else {
                            inv.incomplete = true;
                        }
                    } else if !package(&p) && !dirs.push((), p, &mut self.out) {
                        break;
                    }
                }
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
        let lib = self.s.home.join("Library");
        if orphan {
            for sub in LIBS {
                // Require a confirmed host application for sensitive extension and service data.
                if matches!(sub, "LaunchAgents" | "Containers" | "Application Scripts") {
                    continue;
                }
                let Some(mut entries) = self.entries(&lib.join(sub)) else {
                    continue;
                };
                while let Some(p) = entries.next(&mut self.out) {
                    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    let Some(id) = (match sub {
                        "Preferences" | "LaunchAgents" => name.strip_suffix(".plist"),
                        "Saved Application State" => name.strip_suffix(".savedState"),
                        _ => Some(name),
                    }) else {
                        continue;
                    };
                    if valid_id(id)
                        && id.matches('.').count() >= 2
                        && !protected_id(id)
                        && !counts.contains_key(&id.to_ascii_lowercase())
                        && !social_path(&lib, &p)
                    {
                        self.add(&p, Kind::Orphan, id, 0);
                    }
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
                for sub in LIBS {
                    if matches!(sub, "Containers" | "Application Scripts")
                        && CHAT
                            .iter()
                            .any(|(_, dirs)| dirs.iter().any(|d| d.ends_with(&format!("/{id}"))))
                    {
                        continue;
                    }
                    let suffix = match sub {
                        "Preferences" | "LaunchAgents" => ".plist",
                        "Saved Application State" => ".savedState",
                        _ => "",
                    };
                    let p = lib.join(sub).join(format!("{id}{suffix}"));
                    if !social_path(&lib, &p) {
                        self.add(&p, Kind::Related, &id, group)
                    }
                }
            }
        }
    }
}
pub(super) fn installed_counts(s: &Scope, prog: &Progress) -> Option<HashMap<String, usize>> {
    let mut scanner = Scanner {
        s,
        prog,
        out: Report::default(),
        meter: Meter::default(),
    };
    let inventory = scanner.installed(false);
    (!prog.stop() && !scanner.out.truncated && !inventory.incomplete).then_some(inventory.counts)
}
fn social_path(lib: &Path, p: &Path) -> bool {
    CHAT.iter()
        .any(|(_, dirs)| dirs.iter().any(|d| p.starts_with(lib.join(d))))
}
pub fn run(mode: Mode, s: &Scope, prog: &Progress) -> Report {
    let Some(_permit) = scheduler::DISK.acquire(prog) else {
        return Report::default();
    };
    let mut x = Scanner {
        s,
        prog,
        out: Report::default(),
        meter: Meter::default(),
    };
    let lib = s.home.join("Library");
    match mode {
        Mode::Smart => {
            let mut cache_dir = x.entries(&lib.join("Caches"));
            while let Some(p) = cache_dir.as_mut().and_then(|d| d.next(&mut x.out)) {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                if valid_id(&name) && !protected_id(&name) && p.is_dir() && !p.is_symlink() {
                    x.add(&p, Kind::Cache, &name, 0)
                } else if ["Google", "Firefox", "BraveSoftware", "Microsoft Edge"]
                    .contains(&name.as_ref())
                {
                    let Some(mut entries) = x.entries(&p) else {
                        continue;
                    };
                    while let Some(child) = entries.next(&mut x.out) {
                        if child.is_dir() {
                            let id = match name.as_ref() {
                                "Firefox" => "org.mozilla.firefox",
                                "BraveSoftware" => "com.brave.Browser",
                                "Microsoft Edge" => "com.microsoft.edgemac",
                                "Google" if child.ends_with("Chrome") => "com.google.Chrome",
                                _ => continue,
                            };
                            x.add(&child, Kind::Cache, id, 0)
                        }
                    }
                }
            }
            for path in [lib.join("Logs"), s.home.join("Downloads")] {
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
            for path in build::CACHES {
                x.add(&s.home.join(path), Kind::Package, "", 0);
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
                    x.add(&lib.join(d), Kind::Social, name, i + 1);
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
