//! User-level macOS maintenance and read-only system checks.
//! Read-only scan first, zero pre-selection, Trash-first file removal, honest Terminal
//! commands for root-only tasks. Never rebuilds LaunchServices (`lsregister -r`).

mod database;
mod overrides;
use std::collections::HashMap;
use std::fs;
use std::os::macos::fs::MetadataExt as MacMeta;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use objc2_foundation::{NSData, NSPropertyListMutabilityOptions, NSPropertyListSerialization};

use crate::core::scan::{self, Scope};
use crate::core::{Kind, Progress, Report, Stamp, exact, now, resolve_or_raw, size};
use crate::platform;

const STALE_SAVED_STATE_SECS: i64 = 30 * 86_400;
const MAX_PLIST_LINT_FILES: usize = 400;
const MIN_SQLITE_RECLAIM_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OptimizeId {
    SavedAppState,
    BrokenPreferences,
    SqliteVacuum,
    QuarantineHistory,
    NetworkUsbDsStore,
    IdleDiskImages,
    BrokenLaunchAgentsAudit,
    LegacyOverridesAudit,
    AdminDnsFlush,
    AdminTimeMachineSnapshots,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Ready,
    Healthy,
    BlockedByApp,
    ReadOnlyFinding,
    AdminCommand,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Reviewed {
    File(Stamp),
    SavedState { root: Stamp, tree: [u8; 32] },
    Finder(StoreFlags),
}

#[derive(Clone, Debug)]
pub struct OptimizeItem {
    pub id: OptimizeId,
    pub state: TaskState,
    pub title_zh: String,
    pub title_en: String,
    pub detail_zh: String,
    pub detail_en: String,
    pub bytes: u64,
    pub count: usize,
    pub reveal_path: Option<PathBuf>,
    pub terminal_command: Option<String>,
    reviewed: HashMap<PathBuf, Reviewed>,
    mounts: HashMap<PathBuf, Attachment>,
    pub target_paths: Vec<PathBuf>,
}

impl OptimizeItem {
    pub fn selectable(&self) -> bool {
        self.state == TaskState::Ready
    }
}

#[derive(Clone, Debug, Default)]
pub struct OptimizeReport {
    pub items: Vec<OptimizeItem>,
    pub scanned_at: u64,
}

#[derive(Clone, Debug, Default)]
pub struct OptimizeOutcome {
    // Count each selected task at most once. A task may succeed for only
    // some of its targets, which are counted separately.
    pub applied: usize,
    pub skipped: usize,
    pub skipped_targets: usize,
    pub freed_bytes: u64,
    pub cancelled: bool,
    pub history_not_compacted: bool,
    pub needs_review: bool,
    pub quick_look: Option<QuickLookResult>,
}

fn protected_pref_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with("com.apple.") || low.starts_with("dev.tido.") || low.starts_with("group.")
}

const SAVED_STATES: &str = "Library/Saved Application State";

// An in-place write to an existing window file need not touch its parent.
// Distinguish an ineligible state from a tree we could not fully inspect.
fn inspect_saved_state(
    path: &Path,
    scope: &Scope,
    prog: &Progress,
    running: impl Fn(&str) -> bool,
) -> Result<Option<(Reviewed, u64)>, ()> {
    let Some(id) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|s| s.strip_suffix(".savedState"))
    else {
        return Ok(None);
    };
    if !platform::valid_id(id) || protected_pref_name(id) || scope.blocked(path) {
        return Ok(None);
    }
    if prog.stop()
        || path.parent() != Some(resolve_or_raw(&scope.home, Path::new(SAVED_STATES)).as_path())
    {
        return Err(());
    }
    let cutoff = (now() as i64).saturating_sub(STALE_SAVED_STATE_SECS);
    let meta = path.symlink_metadata().map_err(|_| ())?;
    if !meta.is_dir() || meta.mtime() >= cutoff || running(id) {
        return Ok(None);
    }
    if !exact(path) || scan::cloud(&meta) {
        return Err(());
    }
    let root = Stamp::new(&meta);
    let mut report = Report::default();
    let measured = scan::Meter::default()
        .measure(path, &meta, Kind::Related, scope, prog, &mut report)
        .ok_or(())?;
    if report.skipped != 0
        || report.truncated
        || measured.hold.is_some()
        || !measured.regular_tree
        || measured.contains_image
    {
        return Err(());
    }
    if measured.latest_modified >= cutoff || running(id) {
        return Ok(None);
    }
    if prog.stop()
        || !exact(path)
        || !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && !scan::cloud(&m) && Stamp::new(&m) == root)
    {
        return Err(());
    }
    Ok(Some((
        Reviewed::SavedState {
            root,
            tree: measured.fingerprint,
        },
        measured.bytes,
    )))
}

// Check usage before the final content/owner verification so a slow lsof
// cannot leave that verification stale. Only scan-issued identities qualify.
fn idle_for_change(path: &Path, stamp: &Stamp, scope: &Scope, prog: &Progress) -> bool {
    !prog.stop()
        && !scope.blocked(path)
        && exact(path)
        && scan::Guards::default()
            .hold(path, None, scope, prog)
            .is_none()
        && super::cleanup::check_tree_usage(path, stamp, None, prog).is_ok()
}

fn move_saved_state(
    path: &Path,
    item: &OptimizeItem,
    scope: &Scope,
    prog: &Progress,
    running: impl Fn(&str) -> bool,
    trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Option<u64> {
    let expected @ Reviewed::SavedState { root, .. } = item.reviewed.get(path)? else {
        return None;
    };
    if !idle_for_change(path, root, scope, prog) {
        return None;
    }
    let (current, bytes) =
        inspect_saved_state(path, scope, &prog.child_budget(), running).ok()??;
    if &current != expected || prog.stop() {
        return None;
    }
    trash(path).ok()?;
    Some(bytes)
}

fn scan_saved_app_states(scope: &Scope, prog: &Progress) -> OptimizeItem {
    let dir = resolve_or_raw(&scope.home, Path::new(SAVED_STATES));
    let mut targets = Vec::new();
    let mut reviewed = HashMap::new();
    let mut bytes = 0u64;
    let mut candidates = Vec::new();
    let mut stats = scan::ReadStats::default();
    let inventory = scan::BulkReader::new().read_dir(&dir, scope, prog, &mut stats, |entry, _| {
        if entry.is_dir() && entry.name.ends_with(b".savedState") {
            candidates.push(dir.join(entry.name_os()));
        }
        true
    });
    let mut incomplete = matches!(
        inventory,
        scan::ReadOutcome::Error | scan::ReadOutcome::Excluded
    ) || stats.skipped != 0
        || stats.truncated;
    let mut guards = scan::Guards::default();
    for path in candidates {
        if prog.stop() {
            incomplete = true;
            break;
        }
        match inspect_saved_state(&path, scope, prog, platform::running) {
            Ok(Some((state, alloc))) => {
                if guards.hold(&path, None, scope, prog).is_some() {
                    continue;
                }
                reviewed.insert(path.clone(), state);
                bytes = bytes.saturating_add(alloc);
                targets.push(path);
            }
            Ok(None) => (),
            Err(()) => incomplete = true,
        }
    }
    let count = targets.len();
    let (state, mut detail_zh, mut detail_en) = if count != 0 {
        (
            TaskState::Ready,
            format!("发现 {count} 项超过 30 天未修改的窗口状态，可移至废纸篓"),
            format!("{count} saved states untouched for 30+ days (Trash)"),
        )
    } else if incomplete || prog.stop() {
        (
            TaskState::ReadOnlyFinding,
            "未能完整检查窗口状态，已保留".into(),
            "Could not fully check saved states. No changes available.".into(),
        )
    } else {
        (
            TaskState::Healthy,
            "未发现可清理的过期窗口状态".into(),
            "No eligible stale saved states found".into(),
        )
    };
    if incomplete && count != 0 {
        detail_zh.push_str("，已跳过未完整检查的项目");
        detail_en.push_str(". Unverified states skipped.");
    }
    OptimizeItem {
        id: OptimizeId::SavedAppState,
        state,
        title_zh: "过期应用窗口状态".into(),
        title_en: "Stale Saved App States".into(),
        detail_zh,
        detail_en,
        bytes,
        count,
        reveal_path: (count != 0).then_some(dir),
        terminal_command: None,
        reviewed,
        mounts: HashMap::new(),
        target_paths: targets,
    }
}

// Both plist checks need a bounded, complete read of the same regular file.
fn preference_bytes(path: &Path) -> Result<(Stamp, Vec<u8>), ()> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    const MAX_BYTES: u64 = 4 * 1024 * 1024;
    let stamp = file_stamp(path).ok_or(())?;
    if !(1..=MAX_BYTES).contains(&stamp.len) {
        return Err(());
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| ())?;
    let meta = file.metadata().map_err(|_| ())?;
    if Stamp::new(&meta) != stamp || meta.mode() & 0o444 == 0 {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(stamp.len + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 != stamp.len || file_stamp(path).as_ref() != Some(&stamp) {
        return Err(());
    }
    Ok((stamp, bytes))
}

// The Cocoa corrupt-data error is distinct from permission, format-version and I/O errors.
fn inspect_preference(
    path: &Path,
    scope: &Scope,
    prog: &Progress,
    running: impl Fn(&str) -> bool,
) -> Result<Option<Stamp>, ()> {
    const READ_CORRUPT: isize = 3840;
    let id = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".plist"))
        .ok_or(())?;
    if prog.stop()
        || !platform::valid_id(id)
        || protected_pref_name(id)
        || scope.blocked(path)
        || path.parent() != Some(scope.home.join("Library/Preferences").as_path())
        || running(id)
    {
        return Err(());
    }
    let (stamp, bytes) = preference_bytes(path)?;
    let corrupt = objc2::rc::autoreleasepool(|_| unsafe {
        match NSPropertyListSerialization::propertyListWithData_options_format_error(
            &NSData::with_bytes(&bytes),
            NSPropertyListMutabilityOptions::Immutable,
            std::ptr::null_mut(),
        ) {
            Ok(_) => Ok(false),
            Err(e)
                if e.code() == READ_CORRUPT
                    && &*e.domain() == objc2_foundation::NSCocoaErrorDomain =>
            {
                Ok(true)
            }
            Err(_) => Err(()),
        }
    })?;
    if prog.stop() || file_stamp(path).as_ref() != Some(&stamp) || (corrupt && running(id)) {
        return Err(());
    }
    Ok(corrupt.then_some(stamp))
}

fn move_preference(
    path: &Path,
    item: &OptimizeItem,
    scope: &Scope,
    prog: &Progress,
    running: impl Fn(&str) -> bool,
    trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Option<u64> {
    let Reviewed::File(expected) = item.reviewed.get(path)? else {
        return None;
    };
    if !idle_for_change(path, expected, scope, prog) {
        return None;
    }
    let size = path
        .symlink_metadata()
        .ok()?
        .st_blocks()
        .saturating_mul(512);
    if &inspect_preference(path, scope, prog, running).ok()?? != expected || prog.stop() {
        return None;
    }
    trash(path).ok()?;
    Some(size)
}

fn scan_broken_preferences(scope: &Scope, prog: &Progress) -> OptimizeItem {
    let dir = resolve_or_raw(&scope.home, Path::new("Library/Preferences"));
    let mut candidates = Vec::new();
    let mut stats = scan::ReadStats::default();
    let inventory =
        scan::BulkReader::new().read_dir(&dir, scope, prog, &mut stats, |entry, stats| {
            if !entry.name.ends_with(b".plist") {
                return true;
            }
            let Some(name) = entry.name_str() else {
                stats.skipped += 1;
                return true;
            };
            let Some(id) = name.strip_suffix(".plist") else {
                return true;
            };
            if protected_pref_name(id) || !platform::valid_id(id) {
                return true;
            }
            if !entry.is_file() || entry.is_cloud() || entry.nlink != 1 {
                stats.skipped += 1;
                return true;
            }
            if candidates.len() >= MAX_PLIST_LINT_FILES {
                stats.truncated = true;
                return false;
            }
            candidates.push((dir.join(entry.name_os()), entry.alloc_bytes));
            true
        });
    let mut incomplete = matches!(
        inventory,
        scan::ReadOutcome::Error | scan::ReadOutcome::Excluded
    ) || stats.skipped != 0
        || stats.truncated;
    let total_cands = candidates.len();
    let mut corrupt = Vec::new();
    let mut reviewed = HashMap::new();
    let mut bytes = 0u64;
    let mut checked = 0usize;
    let mut guards = scan::Guards::default();
    for (j, (p, alloc)) in candidates.into_iter().enumerate() {
        if prog.stop() {
            break;
        }
        prog.set_detail(
            format!("校验偏好设置 ({}/{total_cands})", j + 1),
            format!("Linting preferences ({}/{total_cands})", j + 1),
        );
        let total = prog.total.load(Relaxed);
        if total > 0 {
            let partial = (j + 1) as f64 / total_cands as f64;
            prog.set_fraction((prog.checked.load(Relaxed) as f64 + partial) / total as f64);
        }
        match inspect_preference(&p, scope, prog, platform::running) {
            Ok(Some(stamp)) if guards.hold(&p, None, scope, prog).is_none() => {
                reviewed.insert(p.clone(), Reviewed::File(stamp));
                bytes = bytes.saturating_add(alloc);
                corrupt.push(p);
                checked += 1;
            }
            Ok(None) => checked += 1,
            _ => incomplete = true,
        }
    }
    incomplete |= prog.stop();
    let count = corrupt.len();
    let (state, mut detail_zh, mut detail_en) = if count > 0 {
        (
            TaskState::Ready,
            format!("已确认 {count} 个损坏的第三方 plist，可移至废纸篓"),
            format!("{count} corrupt third-party plists eligible for Trash"),
        )
    } else if incomplete {
        (
            TaskState::ReadOnlyFinding,
            format!("检查不完整，已核实 {checked} 项，其余文件已保留"),
            format!("Incomplete check. Verified {checked} files. Others kept."),
        )
    } else {
        (
            TaskState::Healthy,
            format!("检查了 {checked} 项，未发现损坏文件"),
            format!("Checked {checked} files. No corruption found."),
        )
    };
    if incomplete && count > 0 {
        detail_zh.push_str("，已跳过未核实项");
        detail_en.push_str(". Unverified files skipped.");
    }
    OptimizeItem {
        id: OptimizeId::BrokenPreferences,
        state,
        title_zh: "损坏的偏好设置 (plist)".into(),
        title_en: "Corrupted Preferences".into(),
        detail_zh,
        detail_en,
        bytes,
        count,
        reveal_path: corrupt.first().cloned(),
        terminal_command: None,
        reviewed,
        mounts: HashMap::new(),
        target_paths: corrupt,
    }
}

fn file_stamp(path: &Path) -> Option<Stamp> {
    let m = path.symlink_metadata().ok()?;
    (m.is_file() && m.nlink() == 1 && !scan::cloud(&m) && exact(path)).then(|| Stamp::new(&m))
}

struct DatabaseInventory {
    candidates: Vec<(PathBuf, &'static str, &'static str)>,
    incomplete: bool,
}

fn sqlite_db_candidates(scope: &Scope, prog: &Progress) -> DatabaseInventory {
    let home = &scope.home;
    let mut list = vec![
        (
            resolve_or_raw(home, Path::new("Library/Safari/History.db")),
            "com.apple.Safari",
            "Safari",
        ),
        (
            resolve_or_raw(home, Path::new("Library/Messages/chat.db")),
            "com.apple.MobileSMS",
            "Messages",
        ),
    ];
    let mail_dir = resolve_or_raw(home, Path::new("Library/Mail"));
    let mut stats = scan::ReadStats::default();
    let inventory =
        scan::BulkReader::new().read_dir(&mail_dir, scope, prog, &mut stats, |entry, stats| {
            if entry.name_str().is_some_and(|s| {
                s.len() > 1 && s.starts_with('V') && s[1..].bytes().all(|b| b.is_ascii_digit())
            }) {
                if !entry.is_dir() || entry.is_cloud() {
                    stats.skipped += 1;
                } else {
                    let version = mail_dir.join(entry.name_os());
                    let index = resolve_or_raw(&version, Path::new("MailData/Envelope Index"));
                    list.push((index, "com.apple.mail", "Mail"));
                }
            }
            true
        });
    DatabaseInventory {
        candidates: list,
        incomplete: matches!(
            inventory,
            scan::ReadOutcome::Error | scan::ReadOutcome::Excluded
        ) || prog.stop()
            || stats.skipped != 0
            || stats.truncated,
    }
}

fn scan_sqlite_vacuum(scope: &Scope, prog: &Progress) -> OptimizeItem {
    let mut targets = Vec::new();
    let mut reviewed = HashMap::new();
    let mut running_apps = Vec::new();
    let mut reclaim = 0u64;

    let mut guards = scan::Guards::default();
    let inventory = sqlite_db_candidates(scope, prog);
    let mut incomplete = inventory.incomplete;
    for (db, bundle_id, label) in inventory.candidates {
        if prog.stop() || scope.blocked(&db) {
            incomplete = true;
            continue;
        }
        match db.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(m) if m.is_file() && !scan::cloud(&m) && exact(&db) => (),
            _ => {
                incomplete = true;
                continue;
            }
        }
        if platform::running(bundle_id) {
            if !running_apps.contains(&label) {
                running_apps.push(label);
            }
            continue;
        }
        if guards.hold(&db, None, scope, prog).is_some() {
            incomplete = true;
            continue;
        }
        let Some((stamp, free)) = database::inspect(&db, false, prog) else {
            incomplete = true;
            continue;
        };
        if free >= MIN_SQLITE_RECLAIM_BYTES {
            reclaim = reclaim.saturating_add(free);
            reviewed.insert(db.clone(), Reviewed::File(stamp));
            targets.push(db);
        }
    }

    let (state, mut detail_zh, mut detail_en) = if !targets.is_empty() {
        let extra = if running_apps.is_empty() {
            String::new()
        } else {
            format!("（{} 正在运行将跳过）", running_apps.join("、"))
        };
        (
            TaskState::Ready,
            format!(
                "{} 个数据库可压缩整理，预计回收 ~{}{extra}",
                targets.len(),
                size(reclaim)
            ),
            format!(
                "{} databases ready to VACUUM (~{})",
                targets.len(),
                size(reclaim)
            ),
        )
    } else if !running_apps.is_empty() {
        (
            TaskState::BlockedByApp,
            format!("请先退出 {} 后再执行数据库压缩", running_apps.join("、")),
            format!(
                "Quit {} before optimizing databases",
                running_apps.join(", ")
            ),
        )
    } else if incomplete {
        (
            TaskState::ReadOnlyFinding,
            "部分数据库受保护、正在使用或无法核实，已跳过".into(),
            "Skipped protected, active or unverified databases.".into(),
        )
    } else {
        (
            TaskState::Healthy,
            "未发现需要压缩的数据库".into(),
            "No databases need compaction.".into(),
        )
    };
    if incomplete && state != TaskState::ReadOnlyFinding {
        detail_zh.push_str("，已跳过未核实项");
        detail_en.push_str(". Unverified databases skipped.");
    }

    OptimizeItem {
        id: OptimizeId::SqliteVacuum,
        state,
        title_zh: "系统应用数据库压缩".into(),
        title_en: "Database Optimization (VACUUM)".into(),
        detail_zh,
        detail_en,
        bytes: reclaim,
        count: targets.len(),
        reveal_path: targets.first().cloned(),
        terminal_command: None,
        reviewed,
        mounts: HashMap::new(),
        target_paths: targets,
    }
}

fn scan_quarantine_history(scope: &Scope, prog: &Progress) -> OptimizeItem {
    let db = resolve_or_raw(
        &scope.home,
        Path::new("Library/Preferences/com.apple.LaunchServices.QuarantineEventsV2"),
    );
    let mut reviewed = HashMap::new();
    let mut count = 0;
    let mut verified = false;
    if !scope.blocked(&db) && !prog.stop() {
        if db
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            verified = true;
        } else if scan::Guards::default()
            .hold(&db, None, scope, prog)
            .is_none()
            && let Some((stamp, n)) = database::inspect(&db, true, prog)
        {
            verified = true;
            count = n as usize;
            if count > 0 {
                reviewed.insert(db.clone(), Reviewed::File(stamp));
            }
        }
    }
    let ready = count > 0;
    OptimizeItem {
        id: OptimizeId::QuarantineHistory,
        state: if !verified {
            TaskState::ReadOnlyFinding
        } else if ready {
            TaskState::Ready
        } else {
            TaskState::Healthy
        },
        title_zh: "下载来源追踪记录".into(),
        title_en: "Download Quarantine History".into(),
        detail_zh: if !verified {
            "无法核实下载来源数据库，已保留记录".into()
        } else if ready {
            format!("包含 {count} 条历史记录，永久删除记录，不更改文件隔离标记")
        } else {
            "未发现可安全清理的下载来源记录".into()
        },
        detail_en: if !verified {
            "Cannot verify download history. Records kept.".into()
        } else if ready {
            format!("{count} records; permanent removal keeps file quarantine flags intact")
        } else {
            "No eligible download history".into()
        },
        // The database survives deletion. Its full size cannot be counted as reclaimable.
        bytes: 0,
        count,
        reveal_path: None,
        terminal_command: None,
        reviewed,
        mounts: HashMap::new(),
        target_paths: if ready { vec![db] } else { Vec::new() },
    }
}

const FINDER_DOMAIN: &str = "com.apple.desktopservices";
const STORE_KEYS: [&str; 2] = ["DSDontWriteNetworkStores", "DSDontWriteUSBStores"];

// A missing key defaults to false for display, but setting it explicitly to
// false after the check is a user change. Keep that distinction until apply.
type StoreFlags = [Option<bool>; 2];

fn store_flags(bytes: &[u8]) -> Option<StoreFlags> {
    preference_flags(bytes, STORE_KEYS)
}

fn preference_flags<const N: usize>(bytes: &[u8], keys: [&str; N]) -> Option<[Option<bool>; N]> {
    use objc2_foundation::{NSDictionary, NSNumber, NSString};
    objc2::rc::autoreleasepool(|_| {
        let obj = unsafe {
            NSPropertyListSerialization::propertyListWithData_options_format_error(
                &NSData::with_bytes(bytes),
                NSPropertyListMutabilityOptions::Immutable,
                std::ptr::null_mut(),
            )
        }
        .ok()?;
        let dict = obj.downcast::<NSDictionary>().ok()?;
        let mut flags = [None; N];
        for (i, key) in keys.iter().enumerate() {
            if let Some(value) = dict.objectForKey(&NSString::from_str(key)) {
                flags[i] = match value.downcast::<NSNumber>().ok()?.doubleValue() {
                    1.0 => Some(true),
                    0.0 => Some(false),
                    _ => return None,
                };
            }
        }
        Some(flags)
    })
}

fn finder_plist(scope: &Scope) -> PathBuf {
    scope
        .home
        .join("Library/Preferences/com.apple.desktopservices.plist")
}

fn read_store_flags(scope: &Scope, prog: &Progress) -> Option<StoreFlags> {
    if scope.blocked(&finder_plist(scope)) || prog.stop() {
        return None;
    }
    let out = platform::run_cmd_bounded(
        "/usr/bin/defaults",
        &["export", FINDER_DOMAIN, "-"],
        Duration::from_secs(3),
        Some(prog),
    )
    .ok()?;
    if prog.stop() || !out.status.success() || !out.stderr.is_empty() {
        return None;
    }
    store_flags(&out.stdout)
}

fn scan_dsstore_pref(scope: &Scope, flags: Option<StoreFlags>) -> OptimizeItem {
    let (state, zh, en) = match flags.map(|values| values.map(Option::unwrap_or_default)) {
        None => (
            TaskState::ReadOnlyFinding,
            "无法核实访达偏好设置，已禁止写入",
            "Cannot verify Finder preferences. Changes disabled.",
        ),
        Some([true, true]) => (
            TaskState::Healthy,
            "访达已停用网络和 U 盘上的 .DS_Store 文件",
            "Finder preference is already enabled",
        ),
        Some([true, false]) => (
            TaskState::Ready,
            "仅需开启 U 盘选项，网络选项已启用",
            "Enable the USB option only. The network option is already on.",
        ),
        Some([false, true]) => (
            TaskState::Ready,
            "仅需开启网络选项，U 盘选项已启用",
            "Enable the network option only. The USB option is already on.",
        ),
        Some([false, false]) => (
            TaskState::Ready,
            "仅开启尚未启用的选项，避免在网络或 U 盘写入 .DS_Store",
            "Enable missing Finder preferences to skip .DS_Store on SMB/USB",
        ),
    };
    OptimizeItem {
        id: OptimizeId::NetworkUsbDsStore,
        state,
        title_zh: "禁止在网络与 U 盘生成 .DS_Store".into(),
        title_en: "Stop .DS_Store on Network & USB".into(),
        detail_zh: zh.into(),
        detail_en: en.into(),
        bytes: 0,
        count: usize::from(state == TaskState::Ready),
        reveal_path: None,
        terminal_command: None,
        reviewed: flags
            .map(|values| (finder_plist(scope), Reviewed::Finder(values)))
            .into_iter()
            .collect(),
        mounts: HashMap::new(),
        target_paths: Vec::new(),
    }
}

fn reviewed_flags(item: &OptimizeItem, scope: &Scope) -> Option<StoreFlags> {
    match item.reviewed.get(&finder_plist(scope))? {
        Reviewed::Finder(flags) => Some(*flags),
        _ => None,
    }
}

// A preference changed since the check may reflect a deliberate choice.
// Never expand the approved change to another key. Verify each write later.
fn enable_store_flags(
    reviewed: Option<StoreFlags>,
    mut read: impl FnMut() -> Option<StoreFlags>,
    prog: &Progress,
    mut write: impl FnMut(&str) -> bool,
) -> [bool; 2] {
    let mut written = [false; 2];
    let Some(mut expected) = reviewed else {
        return written;
    };
    for (i, key) in STORE_KEYS.into_iter().enumerate() {
        if expected[i] == Some(true) {
            continue;
        }
        // The two defaults writes are separate processes. Require the first
        // write to be visible and the second key still unchanged before proceeding.
        if prog.stop() || read() != Some(expected) || prog.stop() {
            break;
        }
        if write(key) {
            written[i] = true;
            expected[i] = Some(true);
        }
    }
    written
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Attachment {
    image: PathBuf,
    image_id: mistkit::filesystem::Identity,
    device: PathBuf,
    node: (u64, u64, i64, i64),
    volume: (u64, u64),
}

fn attachments(scope: &Scope, prog: &Progress) -> Option<HashMap<PathBuf, Attachment>> {
    use std::os::unix::fs::FileTypeExt;
    let mut out = HashMap::new();
    for image in platform::mounted_disk_images_detailed(prog)? {
        if scope.blocked(&image.image_path) || !exact(&image.image_path) {
            continue;
        }
        let Ok(image_id) = mistkit::filesystem::Identity::read(&image.image_path) else {
            continue;
        };
        for (mp, device) in image.mounts {
            if scope.blocked(&mp)
                || !exact(&mp)
                || !mp.starts_with("/Volumes")
                || mp == Path::new("/Volumes")
            {
                continue;
            }
            let m = mp.symlink_metadata().ok()?;
            let d = device.symlink_metadata().ok()?;
            if !m.is_dir() || !d.file_type().is_block_device() || d.rdev() != m.dev() {
                continue;
            }
            let a = Attachment {
                image: image.image_path.clone(),
                image_id,
                device,
                node: (d.rdev(), d.ino(), d.ctime(), d.ctime_nsec()),
                volume: (m.dev(), m.ino()),
            };
            if out.insert(mp, a).is_some() {
                return None;
            }
        }
    }
    Some(out)
}

fn detach_reviewed(
    mp: &Path,
    expected: &Attachment,
    live: Option<HashMap<PathBuf, Attachment>>,
    detach: impl FnOnce(&str) -> bool,
) -> bool {
    live.as_ref().and_then(|list| list.get(mp)) == Some(expected)
        && expected.device.to_str().is_some_and(detach)
}

fn scan_idle_disk_images(scope: &Scope, prog: &Progress) -> OptimizeItem {
    let inventory = attachments(scope, prog);
    let unknown = inventory.is_none();
    let reviewed = inventory.unwrap_or_default();
    let mut mounts: Vec<_> = reviewed.keys().cloned().collect();
    mounts.sort();
    let count = mounts.len();
    let ready = count > 0;
    let first = mounts.first().cloned();
    OptimizeItem {
        id: OptimizeId::IdleDiskImages,
        state: if unknown {
            TaskState::ReadOnlyFinding
        } else if ready {
            TaskState::Ready
        } else {
            TaskState::Healthy
        },
        title_zh: "已挂载的磁盘映像 (.dmg)".into(),
        title_en: "Mounted Disk Images".into(),
        detail_zh: if unknown {
            "无法验证挂载状态，已禁止推出".into()
        } else if ready {
            let names: Vec<String> = mounts
                .iter()
                .take(3)
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .collect();
            format!(
                "检测到 {count} 个挂载卷：{}（安全推出，不强制卸载）",
                names.join("、")
            )
        } else {
            "当前没有已挂载的 DMG / ISO 磁盘映像".into()
        },
        detail_en: if unknown {
            "Cannot verify mounts. Eject disabled".into()
        } else if ready {
            format!("{count} mounted image volumes (safe detach, never forced)")
        } else {
            "No mounted DMG or ISO disk images".into()
        },
        bytes: 0,
        count,
        reveal_path: first,
        terminal_command: None,
        reviewed: HashMap::new(),
        mounts: reviewed,
        target_paths: mounts,
    }
}

fn scan_broken_launch_agents(scope: &Scope, prog: &Progress) -> OptimizeItem {
    let inventory = super::launch_agents::Inventory::read(scope, prog);
    let mut incomplete = inventory.incomplete();
    let mut dangling = Vec::new();
    for (plist, exe) in inventory.programs {
        if prog.stop() {
            incomplete = true;
            break;
        }
        // A disconnected volume can look exactly like a deleted program. Do
        // not trigger a network mount or count an offline target as missing.
        if scope.blocked(&exe) || super::starts_with_ci(&exe, "/Volumes") {
            incomplete = true;
            continue;
        }
        match exe.try_exists() {
            Ok(false) => dangling.push(plist),
            Ok(true) => (),
            Err(_) => incomplete = true,
        }
    }
    let count = dangling.len();
    let found = count > 0;
    OptimizeItem {
        id: OptimizeId::BrokenLaunchAgentsAudit,
        state: if found || incomplete {
            TaskState::ReadOnlyFinding
        } else {
            TaskState::Healthy
        },
        title_zh: "失效的启动项审计 (LaunchAgents)".into(),
        title_en: "LaunchAgents Audit".into(),
        detail_zh: if incomplete {
            format!("用户启动项检查不完整，已确认 {count} 个目标缺失（仅供查看）")
        } else if found {
            format!("发现 {count} 个指向已删除程序的启动配置（只读审计，不自动删除）")
        } else {
            "未发现程序路径缺失的用户启动项".into()
        },
        detail_en: if incomplete {
            format!(
                "User LaunchAgent check incomplete. {count} missing targets confirmed (read-only)."
            )
        } else if found {
            format!("{count} LaunchAgents point to missing binaries (read-only)")
        } else {
            "No missing user LaunchAgent program paths found".into()
        },
        bytes: 0,
        count,
        reveal_path: dangling.first().cloned(),
        terminal_command: None,
        reviewed: HashMap::new(),
        mounts: HashMap::new(),
        target_paths: Vec::new(),
    }
}

fn snapshot_count(output: &[u8]) -> Option<usize> {
    let mut lines = std::str::from_utf8(output)
        .ok()?
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let header = lines.next()?;
    if !header.starts_with("Snapshots for ") || !header.ends_with(':') {
        return None;
    }
    let mut count = 0;
    for line in lines {
        if line.starts_with("com.apple.TimeMachine.") {
            count += 1;
        } else if !line.starts_with("com.apple.os.update-") {
            return None;
        }
    }
    Some(count)
}

fn scan_tm_snapshots(prog: &Progress) -> OptimizeItem {
    let snapshots = platform::run_cmd_bounded(
        "/usr/bin/tmutil",
        &["listlocalsnapshots", "/"],
        Duration::from_secs(5),
        Some(prog),
    )
    .ok()
    .filter(|o| !prog.stop() && o.status.success() && o.stderr.is_empty())
    .and_then(|o| snapshot_count(&o.stdout));
    snapshot_item(snapshots)
}

fn snapshot_item(snapshots: Option<usize>) -> OptimizeItem {
    let count = snapshots.unwrap_or_default();
    OptimizeItem {
        id: OptimizeId::AdminTimeMachineSnapshots,
        state: if snapshots.is_none() {
            TaskState::ReadOnlyFinding
        } else if count > 0 {
            TaskState::AdminCommand
        } else {
            TaskState::Healthy
        },
        title_zh: "Time Machine 本地快照瘦身".into(),
        title_en: "Time Machine Local Snapshots".into(),
        detail_zh: if snapshots.is_none() {
            "无法确认本地快照数量，请稍后重新检测".into()
        } else if count > 0 {
            format!("检测到 {count} 份本地快照；Tido 不提权，可一键复制终端命令手动精简")
        } else {
            "当前无 Time Machine 本地快照".into()
        },
        detail_en: if snapshots.is_none() {
            "Could not verify local snapshots. Check again later.".into()
        } else if count > 0 {
            format!("{count} local snapshots; copy Terminal command to thin (no sudo in Tido)")
        } else {
            "No Time Machine local snapshots".into()
        },
        bytes: 0,
        count,
        reveal_path: None,
        terminal_command: (count > 0)
            .then(|| "sudo tmutil thinlocalsnapshots / 10000000000 4".to_string()),
        reviewed: HashMap::new(),
        mounts: HashMap::new(),
        target_paths: Vec::new(),
    }
}

// QuickLook has no reliable health signal. Keep this explicit repair independent
// of both the read-only checks and their reviewed deletion targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickLookResult {
    Refreshed,
    CacheOnly,
    GeneratorsOnly,
    Failed,
    Cancelled,
}

pub fn refresh_quick_look(prog: &Progress) -> OptimizeOutcome {
    refresh_with(prog, |args| {
        platform::run_cmd_bounded(
            "/usr/bin/qlmanage",
            args,
            Duration::from_secs(15),
            Some(prog),
        )
        .is_ok_and(|o| o.status.success())
    })
}

fn refresh_with(prog: &Progress, mut run: impl FnMut(&[&str]) -> bool) -> OptimizeOutcome {
    prog.clear_fraction();
    prog.checked.store(0, Relaxed);
    prog.total.store(2, Relaxed);
    prog.set_detail(
        "刷新 QuickLook 缩略图缓存",
        "Refreshing QuickLook thumbnails",
    );
    let cache = !prog.stop() && run(&["-r", "cache"]);
    if cache || !prog.stop() {
        prog.checked.store(1, Relaxed);
    }
    let generators = !prog.stop() && {
        prog.set_detail("重置 QuickLook 生成器", "Resetting QuickLook generators");
        run(&["-r"])
    };
    let result = match (cache, generators) {
        (true, true) => QuickLookResult::Refreshed,
        (true, false) => QuickLookResult::CacheOnly,
        (false, true) => QuickLookResult::GeneratorsOnly,
        (false, false) if prog.stop() => QuickLookResult::Cancelled,
        (false, false) => QuickLookResult::Failed,
    };
    // A successful final command is conclusive even if cancellation arrived
    // while the worker was collecting its exit status.
    let finished = generators || !prog.stop();
    if finished {
        prog.checked.store(2, Relaxed);
        prog.set_detail("QuickLook 刷新操作已结束", "QuickLook steps finished");
    }
    OptimizeOutcome {
        applied: usize::from(result == QuickLookResult::Refreshed),
        skipped: usize::from(finished && result != QuickLookResult::Refreshed),
        cancelled: !finished,
        quick_look: Some(result),
        ..Default::default()
    }
}

const CHECKS: &[(OptimizeId, &str, &str)] = &[
    (
        OptimizeId::SavedAppState,
        "检测过期应用窗口状态",
        "Checking stale saved states",
    ),
    (
        OptimizeId::BrokenPreferences,
        "校验第三方偏好设置",
        "Linting third-party preferences",
    ),
    (
        OptimizeId::SqliteVacuum,
        "检测系统应用数据库碎片",
        "Checking SQLite databases",
    ),
    (
        OptimizeId::QuarantineHistory,
        "检测下载来源追踪记录",
        "Checking download quarantine DB",
    ),
    (
        OptimizeId::NetworkUsbDsStore,
        "检测访达 .DS_Store 偏好",
        "Checking Finder .DS_Store preference",
    ),
    (
        OptimizeId::IdleDiskImages,
        "检测已挂载磁盘映像",
        "Checking mounted disk images",
    ),
    (
        OptimizeId::BrokenLaunchAgentsAudit,
        "审计用户启动项",
        "Auditing user LaunchAgents",
    ),
    (
        OptimizeId::LegacyOverridesAudit,
        "检查 App Nap 与磁盘映像验证偏好",
        "Checking App Nap and disk image verification preferences",
    ),
    (
        OptimizeId::AdminTimeMachineSnapshots,
        "检测 Time Machine 本地快照",
        "Checking Time Machine snapshots",
    ),
];

fn check(id: OptimizeId, scope: &Scope, prog: &Progress) -> OptimizeItem {
    match id {
        OptimizeId::SavedAppState => scan_saved_app_states(scope, prog),
        OptimizeId::BrokenPreferences => scan_broken_preferences(scope, prog),
        OptimizeId::SqliteVacuum => scan_sqlite_vacuum(scope, prog),
        OptimizeId::QuarantineHistory => scan_quarantine_history(scope, prog),
        OptimizeId::NetworkUsbDsStore => scan_dsstore_pref(scope, read_store_flags(scope, prog)),
        OptimizeId::IdleDiskImages => scan_idle_disk_images(scope, prog),
        OptimizeId::BrokenLaunchAgentsAudit => scan_broken_launch_agents(scope, prog),
        OptimizeId::LegacyOverridesAudit => overrides::audit(scope, prog),
        OptimizeId::AdminTimeMachineSnapshots => scan_tm_snapshots(prog),
        OptimizeId::AdminDnsFlush => OptimizeItem {
            id: OptimizeId::AdminDnsFlush,
            state: TaskState::AdminCommand,
            title_zh: "刷新系统 DNS 缓存".into(),
            title_en: "Flush System DNS Cache".into(),
            detail_zh: "需管理员权限；Tido 不使用提权助手，请复制命令至终端执行".into(),
            detail_en: "Requires sudo; copy command to run in Terminal".into(),
            bytes: 0,
            count: 0,
            reveal_path: None,
            terminal_command: Some(
                "sudo dscacheutil -flushcache && sudo /bin/launchctl kill SIGHUP system/com.apple.mDNSResponder"
                    .to_string(),
            ),
            reviewed: HashMap::new(),
            mounts: HashMap::new(),
            target_paths: Vec::new(),
        },
    }
}

/// Only actual read-only checks contribute to progress. DNS is a static command.
pub fn scan(scope: &Scope, prog: &Progress) -> OptimizeReport {
    prog.total.store(CHECKS.len() as u64, Relaxed);
    prog.checked.store(0, Relaxed);
    prog.visited.store(0, Relaxed);
    prog.set_fraction(0.0);
    let mut items = Vec::with_capacity(CHECKS.len() + 1);
    for &(id, zh, en) in CHECKS {
        if prog.stop() {
            break;
        }
        prog.set_detail(zh, en);
        let item = check(id, scope, prog);
        if prog.stop() {
            break;
        }
        items.push(item);
        prog.checked.store(items.len() as u64, Relaxed);
        prog.set_fraction(items.len() as f64 / CHECKS.len() as f64);
    }
    if !prog.stop() {
        items.push(check(OptimizeId::AdminDnsFlush, scope, prog));
        prog.set_detail("检测完成", "Check complete");
    }
    OptimizeReport {
        items,
        scanned_at: now(),
    }
}

// A cancelled recheck cannot leave an already attempted deletion plan actionable.
fn recheck(item: &mut OptimizeItem, scope: &Scope, prog: &Progress) -> bool {
    if !prog.stop() {
        prog.set_detail(
            format!("复核 · {}", item.title_zh),
            format!("Verifying · {}", item.title_en),
        );
        let updated = check(item.id, scope, &prog.child_budget());
        if !prog.stop() {
            *item = updated;
            return true;
        }
    }
    item.state = TaskState::ReadOnlyFinding;
    item.detail_zh = "复核已取消，请重新检测后查看当前状态".into();
    item.detail_en = "Verification cancelled. Recheck for current status.".into();
    item.bytes = 0;
    item.count = 0;
    item.reveal_path = None;
    item.reviewed.clear();
    item.mounts.clear();
    item.target_paths.clear();
    false
}

/// Execute only explicitly user-selected `Ready` optimization tasks.
pub fn apply(
    ids: &[OptimizeId],
    report: &mut OptimizeReport,
    scope: &Scope,
    prog: &Progress,
) -> OptimizeOutcome {
    let mut outcome = OptimizeOutcome::default();
    let n_tasks = ids.len().max(1) as f64;
    prog.total.store(ids.len() as u64, Relaxed);
    prog.checked.store(0, Relaxed);
    prog.bytes_done.store(0, Relaxed);

    for (idx, id) in ids.iter().enumerate() {
        if prog.stop() {
            outcome.cancelled = true;
            break;
        }
        let Some(item) = report
            .items
            .iter_mut()
            .find(|it| it.id == *id && it.selectable())
        else {
            outcome.skipped += 1;
            prog.checked.fetch_add(1, Relaxed);
            prog.set_fraction((idx + 1) as f64 / n_tasks);
            continue;
        };
        prog.set_detail(&item.title_zh, &item.title_en);
        prog.set_fraction((idx as f64 + 0.1) / n_tasks);
        let mut applied = false;
        let mut finder_writes = [false; 2];
        match id {
            OptimizeId::SavedAppState | OptimizeId::BrokenPreferences => {
                let m = item.target_paths.len().max(1) as f64;
                for (j, p) in item.target_paths.iter().enumerate() {
                    if prog.stop() {
                        break;
                    }
                    prog.set_detail(
                        format!("{} ({}/{})", item.title_zh, j + 1, item.target_paths.len()),
                        format!("{} ({}/{})", item.title_en, j + 1, item.target_paths.len()),
                    );
                    prog.set_fraction((idx as f64 + 0.1 + 0.8 * (j as f64 + 0.5) / m) / n_tasks);
                    let size = if *id == OptimizeId::SavedAppState {
                        move_saved_state(p, item, scope, prog, platform::running, platform::trash)
                    } else {
                        move_preference(p, item, scope, prog, platform::running, platform::trash)
                    };
                    if let Some(sz) = size {
                        applied = true;
                        outcome.freed_bytes = outcome.freed_bytes.saturating_add(sz);
                        prog.bytes_done.fetch_add(sz, Relaxed);
                    } else if !prog.stop() {
                        outcome.skipped_targets += 1;
                    }
                }
            }
            OptimizeId::SqliteVacuum | OptimizeId::QuarantineHistory => {
                let known = if *id == OptimizeId::SqliteVacuum {
                    sqlite_db_candidates(scope, prog).candidates
                } else {
                    Vec::new()
                };
                for db in &item.target_paths {
                    if prog.stop() {
                        break;
                    }
                    let owner = known.iter().find(|(p, _, _)| p == db).map(|(_, id, _)| *id);
                    let expected = if *id == OptimizeId::SqliteVacuum {
                        owner.is_some()
                    } else {
                        db == &scope
                            .home
                            .join("Library/Preferences/com.apple.LaunchServices.QuarantineEventsV2")
                            && owner.is_none()
                    };
                    if expected
                        && let Some(Reviewed::File(stamp)) = item.reviewed.get(db)
                        && idle_for_change(db, stamp, scope, prog)
                        && let Some(commit) = database::maintain(db, stamp, owner, prog, || {})
                    {
                        outcome.freed_bytes = outcome.freed_bytes.saturating_add(commit.freed);
                        prog.bytes_done.fetch_add(commit.freed, Relaxed);
                        outcome.history_not_compacted |= !commit.compacted;
                        applied = true;
                    } else if !prog.stop() {
                        outcome.skipped_targets += 1;
                    }
                }
            }
            OptimizeId::NetworkUsbDsStore => {
                finder_writes = enable_store_flags(
                    reviewed_flags(item, scope),
                    || read_store_flags(scope, prog),
                    prog,
                    |key| {
                        platform::run_cmd_bounded(
                            "/usr/bin/defaults",
                            &["write", FINDER_DOMAIN, key, "-bool", "true"],
                            Duration::from_secs(3),
                            Some(prog),
                        )
                        .is_ok_and(|o| o.status.success())
                    },
                );
            }
            OptimizeId::IdleDiskImages => {
                let m = item.target_paths.len().max(1) as f64;
                for (j, mp) in item.target_paths.iter().enumerate() {
                    if prog.stop() {
                        break;
                    }
                    prog.set_detail(
                        format!("{} ({}/{})", item.title_zh, j + 1, item.target_paths.len()),
                        format!("{} ({}/{})", item.title_en, j + 1, item.target_paths.len()),
                    );
                    prog.set_fraction((idx as f64 + 0.1 + 0.8 * (j as f64 + 0.5) / m) / n_tasks);
                    if let Some(expected) = item.mounts.get(mp)
                        && detach_reviewed(mp, expected, attachments(scope, prog), |device| {
                            !prog.stop()
                                && platform::run_cmd_bounded(
                                    "/usr/bin/hdiutil",
                                    &["detach", device],
                                    Duration::from_secs(10),
                                    Some(prog),
                                )
                                .is_ok_and(|o| o.status.success())
                        })
                    {
                        applied = true;
                    } else if !prog.stop() {
                        outcome.skipped_targets += 1;
                    }
                }
            }
            OptimizeId::BrokenLaunchAgentsAudit
            | OptimizeId::LegacyOverridesAudit
            | OptimizeId::AdminDnsFlush
            | OptimizeId::AdminTimeMachineSnapshots => {}
        }
        prog.set_fraction((idx as f64 + 0.9) / n_tasks);
        let verified = recheck(item, scope, prog);
        // Count only confirmed Finder changes. Managed preferences may keep
        // a key disabled even after a successful defaults write.
        if *id == OptimizeId::NetworkUsbDsStore && verified {
            applied = reviewed_flags(item, scope).is_some_and(|flags| {
                finder_writes
                    .into_iter()
                    .zip(flags)
                    .any(|(written, enabled)| written && enabled == Some(true))
            });
        }
        if applied {
            outcome.applied += 1;
        } else if verified {
            outcome.skipped += 1;
        }
        if !verified {
            outcome.cancelled = true;
            break;
        }
        outcome.needs_review |= item.state != TaskState::Healthy;
        prog.checked.fetch_add(1, Relaxed);
        prog.set_fraction((idx + 1) as f64 / n_tasks);
    }
    if !outcome.cancelled {
        prog.set_fraction(1.0);
        prog.set_detail("已结束执行", "Finished running tasks");
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn database_maintenance_keeps_open_and_newly_referenced_files() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let db = scope
            .home
            .join("Library/Preferences/com.apple.LaunchServices.QuarantineEventsV2");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let fixture = platform::run_cmd_bounded(
            "/usr/bin/sqlite3",
            &[
                "-init",
                "/dev/null",
                db.to_str().unwrap(),
                "CREATE TABLE LSQuarantineEvent(data); INSERT INTO LSQuarantineEvent VALUES(1);",
            ],
            Duration::from_secs(5),
            None,
        )
        .unwrap();
        assert!(fixture.status.success());
        let item = scan_quarantine_history(&scope, &Progress::default());
        assert!(item.selectable());
        let report = OptimizeReport {
            items: vec![item],
            ..Default::default()
        };
        let verify_kept = || {
            let out = apply(
                &[OptimizeId::QuarantineHistory],
                &mut report.clone(),
                &scope,
                &Progress::default(),
            );
            assert_eq!((out.applied, out.skipped), (0, 1));
            assert_eq!(
                database::inspect(&db, true, &Progress::default())
                    .unwrap()
                    .1,
                1
            );
        };
        let open = fs::File::open(&db).unwrap();
        verify_kept();
        drop(open);
        let agent = scope.home.join("Library/LaunchAgents/dev.fixture.plist");
        fs::create_dir_all(agent.parent().unwrap()).unwrap();
        fs::write(agent, format!("<plist version=\"1.0\"><dict><key>Program</key><string>/bin/true</string><key>WatchPaths</key><array><string>{}</string></array></dict></plist>", db.display())).unwrap();
        verify_kept();
        assert!(!scan_quarantine_history(&scope, &Progress::default()).selectable());
    }

    #[test]
    fn eject_requires_original_image_volume_and_device() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let path = tmp.path().to_owned();
        let a = Attachment {
            image: path.clone(),
            image_id: mistkit::filesystem::Identity::read(&path).unwrap(),
            device: "/dev/disk42s1".into(),
            node: (1, 2, 3, 4),
            volume: (1, 5),
        };
        let inventory = |v| Some(HashMap::from([(path.clone(), v)]));
        assert!(detach_reviewed(&path, &a, inventory(a.clone()), |d| d == "/dev/disk42s1"));
        let mut replaced = a.clone();
        replaced.node.1 += 1;
        assert!(!detach_reviewed(
            &path,
            &a,
            inventory(replaced),
            |_| panic!()
        ));
        assert!(!detach_reviewed(&path, &a, None, |_| panic!()));
    }

    #[test]
    fn plist_cleanup_requires_positive_diagnosis_original_identity_and_idle_owner() {
        use std::os::unix::fs::PermissionsExt;
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let dir = tmp.path().join("Library/Preferences");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dev.fixture.corrupt.plist");
        let prog = Progress::default();
        let broken = b"<plist><broken>";
        fs::write(&path, broken).unwrap();
        let old = scan_broken_preferences(&scope, &prog);
        assert_eq!(old.count, 1);
        let denied = |_: &Path| panic!("unexpected trash");
        let opened = fs::File::open(&path).unwrap();
        assert_eq!(
            move_preference(&path, &old, &scope, &prog, |_| false, denied),
            None
        );
        drop(opened);
        let dir = tmp.path().join("Library/LaunchAgents");
        fs::create_dir(&dir).unwrap();
        let job = dir.join("pref.plist");
        fs::write(&job, format!(r#"<plist version="1.0"><dict><key>Program</key><string>/bin/sh</string><key>StandardInPath</key><string>{}</string></dict></plist>"#, path.display())).unwrap();
        assert_eq!(
            move_preference(&path, &old, &scope, &prog, |_| false, denied),
            None
        );
        assert_eq!(scan_broken_preferences(&scope, &prog).count, 0);
        fs::remove_file(job).unwrap();
        assert_eq!(
            move_preference(&path, &old, &scope, &prog, |_| true, denied),
            None
        );
        fs::rename(&path, tmp.path().join("old")).unwrap();
        fs::write(&path, broken).unwrap();
        assert_eq!(
            move_preference(&path, &old, &scope, &prog, |_| false, denied),
            None
        );
        let fresh = scan_broken_preferences(&scope, &prog);
        assert!(
            move_preference(
                &path,
                &fresh,
                &scope,
                &prog,
                |_| false,
                |p| fs::rename(p, tmp.path().join("mock-trash")).map_err(|e| e.to_string())
            )
            .is_some()
        );
        fs::write(&path, b"<plist version=\"1.0\"><dict/></plist>").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            scan_broken_preferences(&scope, &prog).state,
            TaskState::ReadOnlyFinding
        );
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("old"), &path).unwrap();
        assert_eq!(scan_broken_preferences(&scope, &prog).count, 0);
    }

    #[test]
    fn saved_states_require_a_complete_idle_unchanged_tree() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let mut scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let state = scope
            .home
            .join(SAVED_STATES)
            .join("dev.fixture.window.savedState");
        let nested = state.join("windows");
        let child = nested.join("window.data");
        fs::create_dir_all(&nested).unwrap();
        fs::write(&child, b"new").unwrap();
        let age = |path: &Path| {
            fs::File::open(path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(now() - 40 * 86_400))
                .unwrap()
        };
        age(&nested);
        age(&state);
        let prog = Progress::default();
        assert_eq!(scan_saved_app_states(&scope, &prog).count, 0);
        age(&child);
        let reviewed = scan_saved_app_states(&scope, &prog);
        assert_eq!(reviewed.count, 1);
        let denied = |_: &Path| panic!("unexpected trash");
        let idle = |_: &str| false;
        let opened = fs::File::open(&child).unwrap();
        assert_eq!(
            move_saved_state(&state, &reviewed, &scope, &prog, idle, denied),
            None
        );
        drop(opened);
        let calls = std::cell::Cell::new(0);
        let launches = |_: &str| {
            calls.set(calls.get() + 1);
            calls.get() == 2
        };
        assert_eq!(
            move_saved_state(&state, &reviewed, &scope, &prog, launches, denied),
            None
        );
        assert_eq!(calls.get(), 2);
        scope.ignored.push(child.clone());
        assert_eq!(
            move_saved_state(&state, &reviewed, &scope, &prog, idle, denied),
            None
        );
        scope.ignored.clear();
        let root = Stamp::new(&state.symlink_metadata().unwrap());
        fs::write(&child, b"updated window").unwrap();
        assert_eq!(Stamp::new(&state.symlink_metadata().unwrap()), root);
        assert_eq!(
            move_saved_state(&state, &reviewed, &scope, &prog, idle, denied),
            None
        );
        // Even a backdated edit must invalidate the review.
        age(&child);
        assert_eq!(
            move_saved_state(&state, &reviewed, &scope, &prog, idle, denied),
            None
        );
        let fresh = scan_saved_app_states(&scope, &prog);
        let cancelled = Progress::default();
        cancelled.cancel();
        assert_eq!(
            move_saved_state(&state, &fresh, &scope, &cancelled, idle, denied),
            None
        );
        let dest = tmp.path().join("mock-trash");
        assert_eq!(
            move_saved_state(&state, &fresh, &scope, &prog, idle, |p| fs::rename(
                p, &dest
            )
            .map_err(|e| e.to_string())),
            Some(fresh.bytes)
        );
        assert_eq!(
            fs::read(dest.join("windows/window.data")).unwrap(),
            b"updated window"
        );
    }

    #[test]
    fn incomplete_saved_state_scans_do_not_report_health_or_offer_cleanup() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let state = scope
            .home
            .join(SAVED_STATES)
            .join("dev.fixture.partial.savedState");
        fs::create_dir_all(&state).unwrap();
        std::os::unix::fs::symlink(tmp.path(), state.join("link")).unwrap();
        fs::File::open(&state)
            .unwrap()
            .set_modified(UNIX_EPOCH)
            .unwrap();
        let item = scan_saved_app_states(&scope, &Progress::default());
        assert_eq!(item.state, TaskState::ReadOnlyFinding);
        assert!(!item.selectable());
        assert!(item.target_paths.is_empty());
        fs::remove_file(state.join("link")).unwrap();
        fs::File::open(&state)
            .unwrap()
            .set_modified(UNIX_EPOCH)
            .unwrap();
        let exhausted = Progress::default();
        exhausted
            .visited
            .store(u64::MAX / 2, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            scan_saved_app_states(&scope, &exhausted).state,
            TaskState::ReadOnlyFinding
        );
    }

    #[test]
    fn saved_states_broken_plists_and_launch_agents_audit_work_on_fixtures() {
        let home = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-opt-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let states = home.join("Library/Saved Application State");
        let prefs = home.join("Library/Preferences");
        let agents = home.join("Library/LaunchAgents");
        fs::create_dir_all(&states).unwrap();
        fs::create_dir_all(&prefs).unwrap();
        fs::create_dir_all(&agents).unwrap();

        // Stale third-party saved state (>30d), fresh state, Apple state
        let stale = states.join("dev.fixture.stale.savedState");
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("data.data"), vec![1u8; 4096]).unwrap();
        let old_time = UNIX_EPOCH + Duration::from_secs(now().saturating_sub(40 * 86_400));
        fs::File::open(stale.join("data.data"))
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        fs::File::open(&stale)
            .unwrap()
            .set_modified(old_time)
            .unwrap();

        let fresh = states.join("dev.fixture.fresh.savedState");
        fs::create_dir_all(&fresh).unwrap();
        fs::write(fresh.join("data.data"), vec![1u8; 1024]).unwrap();

        let apple = states.join("com.apple.Finder.savedState");
        fs::create_dir_all(&apple).unwrap();
        fs::File::open(&apple)
            .unwrap()
            .set_modified(old_time)
            .unwrap();

        let _ = SystemTime::now();

        let mut scope = Scope::local(home.clone(), crate::core::Mode::Optimize);
        scope.ignored.clear();
        let prog = Progress::default();

        let st_item = scan_saved_app_states(&scope, &prog);
        assert_eq!(st_item.state, TaskState::Ready);
        assert_eq!(st_item.count, 1);
        assert_eq!(st_item.target_paths, vec![stale]);

        // Broken vs valid plist vs Apple plist
        let bad_plist = prefs.join("dev.fixture.bad.plist");
        fs::write(&bad_plist, b"<plist><broken>").unwrap();
        let good_plist = prefs.join("dev.fixture.good.plist");
        fs::write(
            &good_plist,
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict/></plist>",
        )
        .unwrap();
        let apple_bad = prefs.join("com.apple.bad.plist");
        fs::write(&apple_bad, b"<broken").unwrap();

        let p_item = scan_broken_preferences(&scope, &prog);
        assert_eq!(p_item.state, TaskState::Ready);
        assert_eq!(p_item.count, 1);
        assert_eq!(p_item.target_paths, vec![bad_plist]);

        // Dangling vs valid LaunchAgent
        fs::write(
            agents.join("dev.fixture.dead.plist"),
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>ProgramArguments</key><array><string>/nonexistent/tido-dead-bin</string></array></dict></plist>",
        )
        .unwrap();
        fs::write(
            agents.join("dev.fixture.alive.plist"),
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>Program</key><string>/usr/bin/true</string></dict></plist>",
        )
        .unwrap();

        let a_item = scan_broken_launch_agents(&scope, &Progress::default());
        assert_eq!(a_item.state, TaskState::ReadOnlyFinding);
        assert_eq!(a_item.count, 1);
        fs::write(agents.join("dev.fixture.dead.plist"), b"invalid").unwrap();
        let incomplete = scan_broken_launch_agents(&scope, &Progress::default());
        assert_eq!(incomplete.state, TaskState::ReadOnlyFinding);
        assert!(incomplete.detail_en.contains("incomplete"));
        assert_eq!(incomplete.count, 0);

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn offline_volumes_and_unresolved_program_names_are_not_broken_launch_agents() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let agents = tmp.path().join("Library/LaunchAgents");
        fs::create_dir_all(&agents).unwrap();
        for program in [
            "/Volumes/Offline Fixture/agent",
            "/volumes/Offline Fixture/agent",
            "fixture-agent",
        ] {
            fs::write(agents.join("dev.fixture.agent.plist"), format!(r#"<plist version="1.0"><dict><key>ProgramArguments</key><array><string>{program}</string></array></dict></plist>"#)).unwrap();
            let result = scan_broken_launch_agents(&scope, &Progress::default());
            assert_eq!(result.state, TaskState::ReadOnlyFinding);
            assert_eq!(result.count, 0);
            assert!(result.target_paths.is_empty() && result.reveal_path.is_none());
        }
    }

    #[test]
    fn quick_look_is_an_explicit_two_step_repair() {
        use QuickLookResult::*;
        for (cache, generators, expected) in [
            (true, true, Refreshed),
            (true, false, CacheOnly),
            (false, true, GeneratorsOnly),
            (false, false, Failed),
        ] {
            let prog = Progress::default();
            let mut calls = 0;
            let out = refresh_with(&prog, |args| {
                calls += 1;
                if calls == 1 {
                    assert_eq!(args, ["-r", "cache"]);
                    assert_eq!(prog.fraction(), Some(0.));
                    cache
                } else {
                    assert_eq!(args, ["-r"]);
                    assert_eq!(prog.fraction(), Some(0.5));
                    generators
                }
            });
            assert_eq!(calls, 2);
            assert_eq!(out.quick_look, Some(expected));
            assert_eq!(out.applied, usize::from(cache && generators));
            assert_eq!(out.skipped, usize::from(!cache || !generators));
            assert_eq!(prog.fraction(), Some(1.));
        }
        let prog = Progress::default();
        let out = refresh_with(&prog, |args| {
            assert_eq!(args, ["-r", "cache"]);
            prog.cancel();
            true
        });
        assert!(out.cancelled);
        assert_eq!(out.quick_look, Some(CacheOnly));
        assert_eq!(
            refresh_with(&prog, |_| panic!()).quick_look,
            Some(Cancelled)
        );
    }

    #[test]
    fn late_cancel_cannot_undo_a_completed_quick_look_refresh() {
        let prog = Progress::default();
        let out = refresh_with(&prog, |args| {
            if args == ["-r"] {
                prog.cancel();
            }
            true
        });
        assert!(prog.stop());
        assert_eq!(prog.checked.load(Relaxed), 2);
        assert_eq!(out.quick_look, Some(QuickLookResult::Refreshed));
        assert!(!out.cancelled);
        assert_eq!((out.applied, out.skipped), (1, 0));
    }

    #[test]
    fn apply_rechecks_only_the_selection_and_cancel_drops_stale_targets() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let path = tmp
            .path()
            .join("Library/Preferences/dev.fixture.test.plist");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let second = path.with_file_name("dev.fixture.second.plist");
        fs::write(&path, b"<plist><broken>").unwrap();
        fs::write(&second, b"<plist><broken>").unwrap();
        let mut item = scan_broken_preferences(&scope, &Progress::default());
        assert!(item.selectable());
        assert_eq!(item.target_paths.len(), 2);
        let mut report = OptimizeReport {
            items: vec![item.clone(), snapshot_item(Some(91))],
            scanned_at: 55,
        };
        let cancel = Progress::default();
        cancel.cancel();
        assert!(!recheck(&mut item, &scope, &cancel));
        assert_eq!(item.state, TaskState::ReadOnlyFinding);
        assert!(item.target_paths.is_empty() && item.reviewed.is_empty());
        assert!(item.reveal_path.is_none());
        fs::write(&path, br#"<plist version="1.0"><dict/></plist>"#).unwrap();
        fs::remove_file(second).unwrap();
        let prog = Progress::default();
        let out = apply(&[OptimizeId::BrokenPreferences], &mut report, &scope, &prog);
        assert!(path.exists());
        assert_eq!((out.applied, out.skipped), (0, 1));
        assert_eq!(out.skipped_targets, 2);
        assert_eq!(report.items[0].state, TaskState::Healthy);
        assert!(report.items[0].target_paths.is_empty());
        assert_eq!(report.items[1].count, 91);
        assert_eq!(report.scanned_at, 55);
        assert_eq!(prog.total.load(Relaxed), 1);
        assert_eq!(prog.checked.load(Relaxed), 1);
        assert_eq!(prog.fraction(), Some(1.));
    }

    #[test]
    fn unverified_preferences_cannot_authorize_writes() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let prog = Progress::default();
        for bad in [b"<broken>".as_slice(), b"<array/>", br#"<plist version="1.0"><dict><key>DSDontWriteUSBStores</key><string>unrecognized</string></dict></plist>"#] {
            let flags = store_flags(bad);
            assert_eq!(flags, None);
            assert_eq!(scan_dsstore_pref(&scope, flags).state, TaskState::ReadOnlyFinding);
            assert_eq!(enable_store_flags(flags, || panic!(), &prog, |_| panic!()), [false; 2]);
        }
        let flags = store_flags(br#"<plist version="1.0"><dict><key>DSDontWriteNetworkStores</key><true/></dict></plist>"#);
        assert_eq!(flags, Some([Some(true), None]));
        let item = scan_dsstore_pref(&scope, flags);
        assert!(item.selectable());
        let reviewed = reviewed_flags(&item, &scope);
        assert_eq!(reviewed, flags);
        for changed in [
            None,
            Some([Some(false), Some(true)]),
            Some([Some(false); 2]),
        ] {
            assert_eq!(
                enable_store_flags(reviewed, || changed, &prog, |_| panic!()),
                [false; 2]
            );
        }
        assert_eq!(
            enable_store_flags(
                reviewed,
                || flags,
                &prog,
                |key| {
                    assert_eq!(key, STORE_KEYS[1]);
                    true
                }
            ),
            [false, true]
        );
        let enabled = Some([Some(true); 2]);
        assert_eq!(scan_dsstore_pref(&scope, enabled).state, TaskState::Healthy);
        assert_eq!(
            enable_store_flags(enabled, || panic!(), &prog, |_| panic!()),
            [false; 2]
        );
        let unset = store_flags(br#"<plist version="1.0"><dict/></plist>"#);
        assert_eq!(
            enable_store_flags(unset, || unset, &prog, |key| key == STORE_KEYS[0]),
            [true, false]
        );
        assert_eq!(
            enable_store_flags(
                unset,
                || unset,
                &prog,
                |key| {
                    assert_eq!(key, STORE_KEYS[0]);
                    prog.cancel();
                    true
                }
            ),
            [true, false]
        );
    }

    #[test]
    fn finder_rechecks_each_write_and_distinguishes_unset_from_explicit_false() {
        let unset = store_flags(b"<plist><dict/></plist>");
        let disabled =
            store_flags(b"<plist><dict><key>DSDontWriteUSBStores</key><false/></dict></plist>");
        assert_eq!(unset, Some([None; 2]));
        assert_eq!(disabled, Some([None, Some(false)]));
        let prog = Progress::default();
        for (before, after) in [(unset, disabled), (disabled, unset)] {
            assert_eq!(
                enable_store_flags(before, || after, &prog, |_| panic!()),
                [false; 2]
            );
        }

        for (after_first, allow_second) in [
            (Some([Some(true), None]), true),
            (Some([Some(true), Some(false)]), false),
            (Some([Some(true); 2]), false),
            (unset, false),
            (None, false),
        ] {
            let mut reads = [unset, after_first].into_iter();
            let mut keys = vec![];
            let written = enable_store_flags(
                unset,
                || reads.next().unwrap(),
                &prog,
                |key| {
                    keys.push(key.to_owned());
                    true
                },
            );
            assert_eq!(written, [true, allow_second]);
            assert_eq!(keys, STORE_KEYS[..1 + usize::from(allow_second)]);
        }

        assert_eq!(
            enable_store_flags(
                unset,
                || {
                    prog.cancel();
                    unset
                },
                &prog,
                |_| panic!()
            ),
            [false; 2]
        );
    }

    #[test]
    fn snapshot_health_requires_a_recognized_complete_listing() {
        let header = "Snapshots for volume group containing disk /:\n";
        for bad in ["", "not available", &format!("{header}error\n")] {
            let item = snapshot_item(snapshot_count(bad.as_bytes()));
            assert_eq!(item.state, TaskState::ReadOnlyFinding);
            assert!(item.terminal_command.is_none());
        }
        assert_eq!(
            snapshot_item(snapshot_count(header.as_bytes())).state,
            TaskState::Healthy
        );
        let listing = format!(
            "{header}com.apple.TimeMachine.2026-01-01-000000.local\ncom.apple.os.update-abc\n"
        );
        let item = snapshot_item(snapshot_count(listing.as_bytes()));
        assert_eq!(item.count, 1);
        assert!(item.terminal_command.is_some());
        assert_eq!(item.state, TaskState::AdminCommand);
    }

    #[test]
    fn unverifiable_databases_are_not_empty_or_healthy() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let prog = Progress::default();
        assert_eq!(
            scan_quarantine_history(&scope, &prog).state,
            TaskState::Healthy
        );
        assert_eq!(scan_sqlite_vacuum(&scope, &prog).state, TaskState::Healthy);
        let prefs = tmp.path().join("Library/Preferences");
        fs::create_dir_all(&prefs).unwrap();
        fs::write(
            prefs.join("com.apple.LaunchServices.QuarantineEventsV2"),
            b"malformed",
        )
        .unwrap();
        fs::write(tmp.path().join("Library/Mail"), b"not a directory").unwrap();
        for item in [
            scan_quarantine_history(&scope, &prog),
            scan_sqlite_vacuum(&scope, &prog),
        ] {
            assert_eq!(item.state, TaskState::ReadOnlyFinding);
            assert!(item.target_paths.is_empty() && item.reviewed.is_empty());
        }
    }

    #[test]
    fn truncated_plist_inventory_does_not_claim_health() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let dir = tmp.path().join("Library/Preferences");
        fs::create_dir_all(&dir).unwrap();
        for n in 0..=MAX_PLIST_LINT_FILES {
            fs::write(
                dir.join(format!("dev.fixture.{n}.plist")),
                br#"<plist version="1.0"><dict/></plist>"#,
            )
            .unwrap();
        }
        let item = scan_broken_preferences(&scope, &Progress::default());
        assert_eq!(item.state, TaskState::ReadOnlyFinding);
        assert!(item.detail_en.contains(&MAX_PLIST_LINT_FILES.to_string()));
        assert!(item.target_paths.is_empty());
    }

    #[test]
    fn optimize_scan_and_apply_report_progress_and_cancellation() {
        let home = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-opt-prog-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("Library/Preferences")).unwrap();
        let mut scope = Scope::local(home.clone(), crate::core::Mode::Optimize);
        scope.ignored.clear();

        let scan_prog = Progress::default();
        let mut report = scan(&scope, &scan_prog);
        assert_eq!(scan_prog.total.load(Relaxed), CHECKS.len() as u64);
        assert_eq!(scan_prog.checked.load(Relaxed), CHECKS.len() as u64);
        assert_eq!(scan_prog.fraction(), Some(1.0));
        assert_eq!(report.items.len(), CHECKS.len() + 1);
        assert!(
            report
                .items
                .iter()
                .all(|item| !item.title_en.contains("QuickLook"))
        );
        assert_eq!(report.items.last().unwrap().id, OptimizeId::AdminDnsFlush);

        let apply_prog = Progress::default();
        let out_empty = apply(&[], &mut report, &scope, &apply_prog);
        assert!(!out_empty.cancelled);
        assert_eq!(apply_prog.fraction(), Some(1.0));

        let cancel_prog = Progress::default();
        cancel_prog.cancel();
        let out_cancel = apply(
            &[OptimizeId::SavedAppState],
            &mut report,
            &scope,
            &cancel_prog,
        );
        assert!(out_cancel.cancelled);
        assert_eq!(out_cancel.applied, 0);
        assert_eq!(out_cancel.skipped, 0);

        let _ = fs::remove_dir_all(&home);
    }
}
