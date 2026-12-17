pub mod cleanup;
mod duplicates;
pub mod history;
pub mod i18n;
pub mod scan;
pub(crate) mod sort;
pub(crate) mod space;
pub mod updater;
use i18n::Lang;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Mode {
    Smart,
    Space,
    Large,
    Dev,
    Apps,
    Orphans,
    Duplicates,
    Social,
    Changes,
    Settings,
}
pub const MODES: [Mode; 10] = [
    Mode::Smart,
    Mode::Space,
    Mode::Large,
    Mode::Dev,
    Mode::Apps,
    Mode::Orphans,
    Mode::Duplicates,
    Mode::Social,
    Mode::Changes,
    Mode::Settings,
];
impl Mode {
    pub fn title(self, l: Lang) -> &'static str {
        match self {
            Self::Smart => l.t("智能清理", "Smart Clean"),
            Self::Space => l.t("空间分析", "Disk Usage"),
            Self::Large => l.t("大型文件", "Large Files"),
            Self::Dev => l.t("开发者清理", "Developer"),
            Self::Apps => l.t("应用卸载", "Uninstall"),
            Self::Orphans => l.t("应用残留", "Leftovers"),
            Self::Duplicates => l.t("重复文件", "Duplicates"),
            Self::Social => l.t("社交软件", "Chat Storage"),
            Self::Changes => l.t("空间变化", "Changes"),
            Self::Settings => l.t("偏好设置", "Settings"),
        }
    }
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Smart => "sparkles",
            Self::Space => "chart.pie",
            Self::Large => "doc",
            Self::Dev => "chevron.left.forwardslash.chevron.right",
            Self::Apps => "square.grid.2x2",
            Self::Orphans => "shippingbox",
            Self::Duplicates => "doc.on.doc",
            Self::Social => "bubble.left.and.bubble.right",
            Self::Changes => "chart.xyaxis.line",
            Self::Settings => "gearshape",
        }
    }
    pub fn folder(self) -> bool {
        matches!(
            self,
            Self::Space | Self::Dev | Self::Large | Self::Duplicates
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Cache,
    Log,
    Installer,
    Folder,
    File,
    Large,
    Build,
    Package,
    App,
    Related,
    Orphan,
    Original,
    Copy,
    Social,
    Change,
}
impl Kind {
    pub fn label(self, l: Lang) -> &'static str {
        match self {
            Self::Cache => l.t("应用缓存", "App cache"),
            Self::Log => l.t("旧日志", "Old log"),
            Self::Installer => l.t("安装包", "Installer"),
            Self::Folder => l.t("文件夹", "Folder"),
            Self::File => l.t("文件", "File"),
            Self::Large => l.t("大文件", "Large file"),
            Self::Build => l.t("构建产物", "Build"),
            Self::Package => l.t("开发缓存", "Dev cache"),
            Self::App => l.t("应用", "App"),
            Self::Related => l.t("关联数据", "App data"),
            Self::Orphan => l.t("疑似残留", "Possible leftover"),
            Self::Original => l.t("保留", "Keep"),
            Self::Copy => l.t("重复副本", "Copy"),
            Self::Social => l.t("仅分析", "Read only"),
            Self::Change => l.t("变化", "Change"),
        }
    }
    pub fn impact(self, l: Lang) -> &'static str {
        match self {
            Self::Cache | Self::Package => l.t(
                "可能需要重新下载或生成缓存。请先退出相关应用。",
                "May require another download or rebuild. Quit the app first.",
            ),
            Self::Log => l.t(
                "会移走七天前的日志，可能影响后续排错。",
                "Logs older than 7 days may be useful for diagnostics.",
            ),
            Self::Installer | Self::Large => l.t(
                "这是个人文件，请核实内容和备份。",
                "Personal file. Check its contents and backups.",
            ),
            Self::Build => l.t(
                "将移走整个构建目录。请确认没有手动保存的文件，下次需重建。",
                "Entire build folder. Check for personal files. Rebuild required.",
            ),
            Self::App => l.t(
                "卸载此应用。关联数据另行勾选。",
                "Uninstalls the app. Select associated data separately.",
            ),
            Self::Related | Self::Orphan => l.t(
                "可能包含个人数据、账号或设置，请先确认备份。",
                "May contain personal data, accounts or settings. Check backups first.",
            ),
            Self::Copy => l.t(
                "保留已锁定的文件，移走前再次逐字节比对。",
                "Keeps the locked file. Bytes are checked again before moving.",
            ),
            _ => l.t("此项仅供查看。", "For review only."),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
    len: u64,
}
impl Stamp {
    fn new(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
            len: m.len(),
        }
    }
}
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Hold {
    UnverifiedOwner,
    PossibleSource,
    Protected,
    Incomplete,
    MountedImage,
}
impl Hold {
    pub fn reason(self, lang: Lang) -> &'static str {
        match self {
            Self::UnverifiedOwner => lang.t(
                "应用归属未确认，仅供查看",
                "App ownership unverified. Read only.",
            ),
            Self::PossibleSource => lang.t(
                "可能含源码或个人文件，已锁定",
                "Possible source or personal files. Locked.",
            ),
            Self::Protected => lang.t(
                "包含受保护路径，已锁定",
                "Contains a protected path. Locked.",
            ),
            Self::Incomplete => lang.t("未完整检查，已锁定", "Not fully verified. Locked."),
            Self::MountedImage => lang.t(
                "磁盘映像正在挂载，请先推出",
                "Disk image is mounted. Eject first.",
            ),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Row {
    node: Option<u32>,
    pub path: PathBuf,
    pub kind: Kind,
    pub bytes: u64,
    pub note: String,
    pub group: usize,
    pub delta: i64,
    pub id: String,
    stamp: Option<Stamp>,
    keeper: Option<std::sync::Arc<(PathBuf, Stamp)>>,
    tree: Option<[u8; 32]>,
    pub modified: i64,
    pub hold: Option<Hold>,
    pub snapshot: Option<std::sync::Arc<history::Snapshot>>,
}
impl Row {
    fn display(path: PathBuf, kind: Kind, bytes: u64) -> Self {
        Self {
            node: None,
            path,
            kind,
            bytes,
            note: String::new(),
            id: String::new(),
            group: 0,
            delta: 0,
            stamp: None,
            keeper: None,
            tree: None,
            modified: 0,
            hold: None,
            snapshot: None,
        }
    }
    pub fn node_id(&self) -> Option<u32> {
        self.node
    }
    pub fn keeper_path(&self) -> Option<&Path> {
        self.keeper.as_deref().map(|(p, _)| p.as_path())
    }
    pub fn selectable(&self) -> bool {
        self.hold.is_none() && self.stamp.is_some()
    }
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotNotice {
    #[default]
    None,
    LimitReached,
    SkippedEntries,
    TooManyRows,
    StoreError,
}
impl SnapshotNotice {
    pub fn active(self) -> bool {
        self != Self::None
    }
    pub fn message(self, skipped: usize, lang: Lang) -> String {
        match self {
            Self::None => String::new(),
            Self::LimitReached => format!(
                "{} {skipped} · {}",
                lang.t("跳过", "Skipped"),
                lang.t(
                    "已达扫描上限，结果不完整，未保存快照",
                    "Scan limit reached. Partial results; snapshot not saved.",
                )
            ),
            Self::SkippedEntries => format!(
                "{} {skipped} · {}",
                lang.t("跳过", "Skipped"),
                lang.t(
                    "部分受限或云端项目已跳过，未保存快照",
                    "Some restricted or cloud items were skipped; snapshot not saved.",
                )
            ),
            Self::TooManyRows => lang
                .t(
                    "当前条目超过 10,000 项，未保存历史快照",
                    "Over 10,000 items; snapshot skipped to keep history compact.",
                )
                .into(),
            Self::StoreError => lang
                .t(
                    "历史快照文件无法读写，请检查磁盘空间与权限",
                    "Could not read or write local snapshot history. Check disk space and permissions.",
                )
                .into(),
        }
    }
}
#[derive(Default, Debug)]
pub struct Report {
    space: Option<space::Tree>,
    pub rows: Vec<Row>,
    pub skipped: usize,
    pub visited: u64,
    pub truncated: bool,
    exhausted: bool,
    pub inventory_incomplete: bool,
    pub notice: SnapshotNotice,
    pub baseline: bool,
}
impl Report {
    /// Estimate owned allocations once on the worker. Account shared objects
    /// only once, without walking the full index on every tab change.
    pub fn retained_bytes(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        let mut bytes = self.rows.capacity() * size_of::<Row>();
        for row in &self.rows {
            bytes += row.path.capacity() + row.note.capacity() + row.id.capacity();
            if let Some(keeper) = &row.keeper
                && seen.insert(std::sync::Arc::as_ptr(keeper).cast::<()>())
            {
                bytes +=
                    keeper.0.capacity() + size_of::<(PathBuf, Stamp)>() + 2 * size_of::<usize>();
            }
            if let Some(snapshot) = &row.snapshot
                && seen.insert(std::sync::Arc::as_ptr(snapshot).cast::<()>())
            {
                bytes += size_of::<history::Snapshot>()
                    + snapshot.root.capacity()
                    + snapshot.ignored.capacity() * size_of::<PathBuf>()
                    + snapshot
                        .ignored
                        .iter()
                        .map(PathBuf::capacity)
                        .sum::<usize>();
            }
        }
        bytes + self.space.as_ref().map_or(0, space::Tree::retained_bytes)
    }

    fn exhaust(&mut self) {
        self.truncated = true;
        self.exhausted = true;
    }
    /// Change the protected member without issuing a new capability for any other file.
    pub fn keep_copy(&mut self, index: usize) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let (Kind::Copy, Some(stamp), Some(old)) =
            (row.kind, row.stamp.clone(), row.keeper.clone())
        else {
            return;
        };
        let group = row.group;
        let (old_path, old_stamp) = old.as_ref();
        let new = std::sync::Arc::new((row.path.clone(), stamp));
        for (i, entry) in self
            .rows
            .iter_mut()
            .enumerate()
            .filter(|(_, r)| r.group == group)
        {
            if i == index {
                entry.kind = Kind::Original;
                entry.stamp = None;
                entry.keeper = None;
            } else {
                if &entry.path == old_path {
                    entry.kind = Kind::Copy;
                    entry.stamp = Some(old_stamp.clone());
                }
                entry.keeper = Some(new.clone());
            }
        }
    }
    pub fn total(&self) -> u64 {
        self.rows
            .iter()
            .filter(|r| r.kind != Kind::Original)
            .map(|r| r.bytes)
            .sum()
    }
}
pub struct Progress {
    cancelled: std::sync::Arc<AtomicBool>,
    pub waiting: AtomicBool,
    pub visited: AtomicU64,
    pub checked: AtomicU64,
    pub total: AtomicU64,
}
impl Default for Progress {
    fn default() -> Self {
        Self {
            cancelled: std::sync::Arc::new(AtomicBool::new(false)),
            waiting: AtomicBool::new(false),
            visited: AtomicU64::new(0),
            checked: AtomicU64::new(0),
            total: AtomicU64::new(0),
        }
    }
}
impl Progress {
    pub fn stop(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
    /// Share cancellation state while giving each per-row verification an isolated visit budget.
    pub(crate) fn child_budget(&self) -> Self {
        Self {
            cancelled: std::sync::Arc::clone(&self.cancelled),
            waiting: AtomicBool::new(false),
            visited: AtomicU64::new(0),
            checked: AtomicU64::new(0),
            total: AtomicU64::new(0),
        }
    }
}
pub fn size(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if v < 1000.0 || unit == "TB" {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{v:.1} {unit}")
            };
        }
        v /= 1000.0;
    }
    unreachable!()
}
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn exact(p: &Path) -> bool {
    p.is_absolute()
        && p.to_str().is_some()
        && p.canonicalize()
            .is_ok_and(|x| x.as_os_str() == p.as_os_str())
}
/// Resolve a relative subpath under a canonical base without traversing symlinks,
/// normalizing on-disk casing on case-insensitive macOS APFS volumes.
pub(crate) fn resolve_under(base: &Path, rel: &Path) -> Option<PathBuf> {
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        let std::path::Component::Normal(part) = comp else {
            return None;
        };
        cur.push(part);
        if cur.symlink_metadata().ok()?.is_symlink() {
            return None;
        }
    }
    let resolved = cur.canonicalize().ok()?;
    (resolved.starts_with(base) && exact(&resolved)).then_some(resolved)
}
pub(crate) fn resolve_or_raw(base: &Path, rel: &Path) -> PathBuf {
    resolve_under(base, rel).unwrap_or_else(|| base.join(rel))
}
/// Allocation-free case-insensitive path-prefix check on component boundaries.
pub(crate) fn starts_with_ci(path: &Path, prefix: &str) -> bool {
    let mut lhs = path.components();
    for rhs in Path::new(prefix).components() {
        let Some(left) = lhs.next() else {
            return false;
        };
        if !left
            .as_os_str()
            .as_encoded_bytes()
            .eq_ignore_ascii_case(rhs.as_os_str().as_encoded_bytes())
        {
            return false;
        }
    }
    true
}
