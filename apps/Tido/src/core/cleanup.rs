//! Only scan-issued rows can be moved. A saved report or history is never an action list.
use super::*;
use crate::platform;
use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;

pub const MAX_BATCH_DELETE_BYTES: u64 = 100 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    RunningApp(String),
    InUse,
    UsageUnknown,
    LaunchAgent,
    AgentsUnknown,
    TrashOnly,
    MountedImage,
    MountUnknown,
    ParentNotMoved,
    Protected,
    Changed,
    KeeperChanged,
    Reinstalled,
    InventoryIncomplete,
    BatchLimitExceeded,
    TrashError(String),
}
impl SkipReason {
    pub fn describe(&self, lang: Lang) -> String {
        match self {
            Self::RunningApp(id) => {
                let base = lang.t(
                    "相关应用正在运行，请先退出",
                    "App is running; quit it first",
                );
                if id.is_empty() {
                    base.into()
                } else {
                    format!("{base} ({id})")
                }
            }
            Self::InUse => lang
                .t(
                    "项目仍在使用，请先停止相关任务",
                    "Item in use. Stop the related task first.",
                )
                .into(),
            Self::LaunchAgent => Hold::LaunchAgent.reason(lang).into(),
            Self::AgentsUnknown => Hold::AgentsUnknown.reason(lang).into(),
            Self::TrashOnly => lang
                .t(
                    "临时解锁的项目只能移至废纸篓",
                    "Temporarily unlocked items can only be moved to Trash.",
                )
                .into(),
            Self::UsageUnknown => lang
                .t(
                    "无法确认项目是否正在使用，已保留",
                    "Could not check whether the item is in use. Kept.",
                )
                .into(),
            Self::MountUnknown => lang
                .t(
                    "无法确认映像挂载状态，已保留",
                    "Could not verify mount state. Image kept.",
                )
                .into(),
            Self::MountedImage => lang
                .t(
                    "磁盘映像正在挂载，请先在访达中推出后再清理",
                    "Disk image is currently mounted; eject it in Finder first",
                )
                .into(),
            Self::ParentNotMoved => lang
                .t(
                    "所属应用未移走，已保留关联数据",
                    "Parent app was not removed; related data kept",
                )
                .into(),
            Self::Protected => lang
                .t("位于受保护路径，已拦截", "Protected path; skipped")
                .into(),
            Self::Changed => lang
                .t(
                    "文件或目录在扫描后已变化，请重新扫描",
                    "Changed since scan; rescan required",
                )
                .into(),
            Self::KeeperChanged => lang
                .t(
                    "保留原件已变更或消失，已中止删除副本",
                    "Kept original changed or missing; copy kept",
                )
                .into(),
            Self::Reinstalled => lang
                .t(
                    "检测到对应应用仍已安装或重新安装",
                    "Matching app is still installed or was reinstalled",
                )
                .into(),
            Self::InventoryIncomplete => lang
                .t(
                    "应用盘点不完整，已锁定关联数据与残留",
                    "Incomplete app inventory; data locked",
                )
                .into(),
            Self::BatchLimitExceeded => lang
                .t(
                    "超出单次 100 GiB 安全清理上限，请分批处理",
                    "Exceeds 100 GiB single-batch safety limit; clean in smaller batches",
                )
                .into(),
            Self::TrashError(err) => err.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub path: PathBuf,
    pub reason: SkipReason,
}

fn check_image(
    row: &Row,
    read: impl FnOnce() -> Option<Vec<platform::MountedDiskImage>>,
) -> Result<(), SkipReason> {
    if !row.needs_image_check() {
        return Ok(());
    }
    let images = read().ok_or(SkipReason::MountUnknown)?;
    if row.mounted_image(&images) {
        return Err(SkipReason::MountedImage);
    }
    Ok(())
}

// Ask for PIDs only, scoped to this reviewed tree. Never collect unrelated
// file names or command lines. A warning can also produce exit status 1.
fn interpret_usage(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<(), SkipReason> {
    match (code, stdout, stderr) {
        (Some(1), [], []) => Ok(()),
        (Some(0 | 1), [b'p', ..], _) => Err(SkipReason::InUse),
        _ => Err(SkipReason::UsageUnknown),
    }
}

pub(super) fn check_tree_usage(
    path: &Path,
    stamp: &Stamp,
    project: Option<&Path>,
    prog: &Progress,
) -> Result<(), SkipReason> {
    let meta = path.symlink_metadata().map_err(|_| SkipReason::Changed)?;
    if Stamp::new(&meta) != *stamp || meta.is_symlink() || scan::cloud(&meta) || !exact(path) {
        return Err(SkipReason::Changed);
    }
    // libproc covers direct mappings. Still require a clean lsof result for
    // descendants, the project cwd and other visible file references.
    if prog.stop() {
        return Err(SkipReason::UsageUnknown);
    }
    if platform::path_in_use(path).ok_or(SkipReason::UsageUnknown)? {
        return Err(SkipReason::InUse);
    }
    let path = path.to_str().ok_or(SkipReason::UsageUnknown)?;
    // +D only works for directories. Installers and some cache entries are files.
    let selector = if meta.is_dir() { "+D" } else { "--" };
    let mut args = vec![
        "-i",
        "LC_ALL=C",
        "/usr/sbin/lsof",
        "-nP",
        "-Fp",
        selector,
        path,
    ];
    if let Some(project) = project {
        // A file selector already includes `--`. A second one would become
        // a literal path. Also match the project directory itself for cwd.
        if meta.is_dir() {
            args.push("--");
        }
        args.push(project.to_str().ok_or(SkipReason::UsageUnknown)?);
    }
    let out = platform::run_cmd_bounded(
        "/usr/bin/env",
        &args,
        std::time::Duration::from_secs(5),
        Some(prog),
    )
    .map_err(|_| SkipReason::UsageUnknown)?;
    interpret_usage(out.status.code(), &out.stdout, &out.stderr)
}

fn unchanged(path: &Path, stamp: &Stamp) -> bool {
    exact(path)
        && path.symlink_metadata().is_ok_and(|m| {
            !m.is_symlink()
                && !scan::cloud(&m)
                && (!m.is_file() || m.nlink() == 1)
                && Stamp::new(&m) == *stamp
        })
}

// No external commands between this check and the file operation. A keeper
// can disappear during a slow image/usage query even after a byte comparison.
fn check_entries(row: &Row, scope: &scan::Scope) -> Result<(), SkipReason> {
    if row.kind == Kind::Copy {
        let (other, stamp) = row.keeper.as_deref().ok_or(SkipReason::KeeperChanged)?;
        if scope.blocked(other) {
            return Err(SkipReason::Protected);
        }
        if !unchanged(other, stamp) {
            return Err(SkipReason::KeeperChanged);
        }
    }
    if !row.stamp.as_ref().is_some_and(|s| unchanged(&row.path, s)) {
        return Err(SkipReason::Changed);
    }
    Ok(())
}

/// A read-only worker result. Never put a candidate in the report until the
/// original scan row is matched and any unresolved files are acknowledged.
pub(crate) struct BuildReview(Row);

impl BuildReview {
    pub(crate) fn warning(&self, l: Lang) -> Option<String> {
        let invalid = self.0.reviewed_agents.as_ref()?;
        let files = invalid
            .keys()
            .take(3)
            .filter_map(|p| p.file_name())
            .map(|name| name.to_string_lossy().replace(char::is_control, " "))
            .collect::<Vec<_>>()
            .join("\n");
        let count = invalid.len();
        let path = self.0.path.display();
        Some(match l {
            Lang::Zh => format!(
                "{path}\n\n有 {count} 个用户启动项无法解析或使用动态命令，不能排除它们依赖此目录。移走目录可能导致后台任务无法启动。\n{files}\n\n仅在确认不再需要此目录时解锁。需另行勾选和核对，只能移至废纸篓。"
            ),
            Lang::En => format!(
                "{path}\n\nCould not fully check {count} user LaunchAgent file(s) due to parse errors or dynamic commands. Moving this folder may prevent a background job from starting.\n{files}\n\nUnlock only if this folder is no longer needed. Select and review it separately. Trash only."
            ),
        })
    }

    pub(crate) fn apply(self, original: &mut Row, confirmed: bool) -> bool {
        if !original.can_recheck_build()
            || (!confirmed && self.0.temporary_unlock())
            || original.path.as_os_str() != self.0.path.as_os_str()
            || original.kind != self.0.kind
            || original.stamp != self.0.stamp
            || original.tree != self.0.tree
        {
            return false;
        }
        *original = self.0;
        true
    }
}

pub(crate) fn recheck_build(
    mut row: Row,
    scope: &scan::Scope,
    prog: &Progress,
    l: Lang,
) -> Result<BuildReview, String> {
    if !row.can_recheck_build() || !scan::is_build_output(row.kind, &row.path, scope) || prog.stop()
    {
        return Err(SkipReason::Changed.describe(l));
    }
    if platform::running(&row.id) {
        return Err(SkipReason::RunningApp(row.id).describe(l));
    }
    // The worker owns this clone. Verify the original scan fingerprint, project
    // evidence, Git and mounts before considering an exception for unresolved jobs.
    row.hold = None;
    let mut guards = scan::Guards::default();
    match verify_with_guards(&row, scope, prog, &mut guards) {
        Ok(()) => (),
        Err(SkipReason::AgentsUnknown) => {
            let inventory = guards.inventory(scope, prog);
            let invalid = inventory
                .reviewable()
                .ok_or_else(|| inventory.reason(l).to_owned())?;
            row.reviewed_agents = Some(std::sync::Arc::new(invalid.clone()));
        }
        Err(reason) => return Err(reason.describe(l)),
    }
    let stamp = row
        .stamp
        .as_ref()
        .ok_or_else(|| SkipReason::Changed.describe(l))?;
    check_tree_usage(
        &row.path,
        stamp,
        scan::project_for_item(row.kind, &row.path, scope),
        prog,
    )
    .map_err(|e| e.describe(l))?;
    check_entries(&row, scope).map_err(|e| e.describe(l))?;
    if prog.stop() {
        return Err(SkipReason::Changed.describe(l));
    }
    Ok(BuildReview(row))
}

fn check_references(
    row: &Row,
    scope: &scan::Scope,
    prog: &Progress,
    guards: &mut scan::Guards,
) -> Result<(), SkipReason> {
    let project = scan::project_for_item(row.kind, &row.path, scope);
    match guards.hold(&row.path, project, scope, prog) {
        // If the unresolved set vanished or became readable after confirmation,
        // require a fresh scan instead of reusing an outdated exception.
        None if row.temporary_unlock() => Err(SkipReason::Changed),
        None => Ok(()),
        Some(Hold::LaunchAgent) => Err(SkipReason::LaunchAgent),
        Some(Hold::AgentsUnknown) => {
            if let Some(reviewed) = row.reviewed_agents.as_deref()
                && scan::is_build_output(row.kind, &row.path, scope)
                && guards.inventory(scope, prog).reviewable() == Some(reviewed)
            {
                Ok(())
            } else {
                Err(SkipReason::AgentsUnknown)
            }
        }
        _ => Err(SkipReason::Changed),
    }
}

pub fn verify_row(row: &Row, scope: &scan::Scope, prog: &Progress) -> Result<(), SkipReason> {
    verify_with_guards(row, scope, prog, &mut scan::Guards::default())
}

fn verify_with_guards(
    row: &Row,
    scope: &scan::Scope,
    prog: &Progress,
    guards: &mut scan::Guards,
) -> Result<(), SkipReason> {
    let Some(stamp) = &row.stamp else {
        return Err(SkipReason::Changed);
    };
    let p = &row.path;
    if prog.stop() {
        return Err(SkipReason::Changed);
    }
    if scope.blocked(p) {
        return Err(SkipReason::Protected);
    }
    if !row.selectable()
        || matches!(
            row.kind,
            Kind::Original | Kind::File | Kind::Folder | Kind::Social | Kind::Change
        )
        || p == &scope.home
        || p.parent().is_none()
    {
        return Err(SkipReason::Changed);
    }
    check_entries(row, scope)?;
    check_image(row, || platform::mounted_disk_images_detailed(prog))?;
    if row.kind == Kind::Copy {
        let (other, s) = row.keeper.as_deref().ok_or(SkipReason::KeeperChanged)?;
        let check_prog = prog.child_budget();
        if !duplicates::identical(p, stamp, other, s, &check_prog).unwrap_or(false) {
            return Err(SkipReason::KeeperChanged);
        }
    } else {
        let meta = p.symlink_metadata().map_err(|_| SkipReason::Changed)?;
        if row.kind == Kind::App
            && (platform::bundle_id(p).as_ref() != Some(&row.id)
                || !scope.apps.iter().any(|root| p.starts_with(root)))
        {
            return Err(SkipReason::Changed);
        }
        let mut report = Report::default();
        let measure_prog = prog.child_budget();
        let Some(measure) =
            scan::Meter::default().measure(p, &meta, row.kind, scope, &measure_prog, &mut report)
        else {
            return Err(SkipReason::Changed);
        };
        if measure.hold.is_some()
            || measure.contains_image != row.contains_image
            || (scan::is_build_output(row.kind, p, scope)
                && !row.active_build
                && scan::recent_build(measure.latest_modified))
            || Some(measure.fingerprint) != row.tree
            || report.skipped != 0
            || report.truncated
        {
            return Err(SkipReason::Changed);
        }
    }
    check_references(row, scope, prog, guards)?;
    // Re-discover ownership for each item, including after a successful app move.
    // Another installation may have appeared while reviewing or processing earlier rows.
    if matches!(row.kind, Kind::Related | Kind::Orphan) {
        let inv_prog = prog.child_budget();
        let Some(apps) = scan::installed_counts(scope, &inv_prog) else {
            return Err(SkipReason::InventoryIncomplete);
        };
        if scan::has_owner(&apps, &row.id) {
            return Err(SkipReason::Reinstalled);
        }
    }
    if prog.stop() {
        return Err(SkipReason::Changed);
    }
    check_entries(row, scope)
}

pub fn eligible(row: &Row, scope: &scan::Scope, prog: &Progress) -> bool {
    verify_row(row, scope, prog).is_ok()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeleteMode {
    #[default]
    Trash,
    Permanent,
}

#[derive(Default)]
pub struct Outcome {
    pub moved: Vec<PathBuf>,
    pub failed: Vec<Failure>,
    pub bytes: u64,
    pub cancelled: bool,
    /// A failed permanent removal may still have deleted part of a directory.
    /// Discard the old scan result and require a fresh scan in that case.
    pub rescan_required: bool,
    pub mode: DeleteMode,
}
pub fn apply(rows: &[Row], scope: &scan::Scope, prog: &Progress) -> Outcome {
    apply_with_mode(rows, scope, DeleteMode::Trash, prog)
}
pub fn apply_with_mode(
    rows: &[Row],
    scope: &scan::Scope,
    mode: DeleteMode,
    prog: &Progress,
) -> Outcome {
    match mode {
        DeleteMode::Trash => execute(rows, scope, mode, prog, platform::trash),
        DeleteMode::Permanent => execute(rows, scope, mode, prog, platform::remove_permanently),
    }
}
fn execute(
    rows: &[Row],
    scope: &scan::Scope,
    mode: DeleteMode,
    prog: &Progress,
    trash: impl FnMut(&Path) -> Result<(), String>,
) -> Outcome {
    execute_with_running(rows, scope, mode, prog, trash, platform::running)
}

fn execute_with_running(
    rows: &[Row],
    scope: &scan::Scope,
    mode: DeleteMode,
    prog: &Progress,
    mut trash: impl FnMut(&Path) -> Result<(), String>,
    mut is_running: impl FnMut(&str) -> bool,
) -> Outcome {
    let mut result = Outcome {
        mode,
        ..Outcome::default()
    };
    let planned_bytes = rows
        .iter()
        .fold(0u64, |acc, row| acc.saturating_add(row.bytes));
    let trash_only = mode == DeleteMode::Permanent && rows.iter().any(Row::temporary_unlock);
    if trash_only || planned_bytes > MAX_BATCH_DELETE_BYTES {
        result.failed = rows
            .iter()
            .map(|row| Failure {
                path: row.path.clone(),
                reason: if trash_only {
                    SkipReason::TrashOnly
                } else {
                    SkipReason::BatchLimitExceeded
                },
            })
            .collect();
        return result;
    }
    let mut apps = HashSet::new();
    let n_total = rows.len().max(1) as f64;
    prog.total.store(rows.len() as u64, Relaxed);
    prog.checked.store(0, Relaxed);
    prog.bytes_total.store(planned_bytes, Relaxed);
    prog.bytes_done.store(0, Relaxed);
    for (idx, row) in rows.iter().enumerate() {
        if prog.stop() {
            result.cancelled = true;
            break;
        }
        let name = row.name();
        prog.set_detail(format!("校验 · {name}"), format!("Verifying · {name}"));
        prog.set_fraction((idx as f64 + 0.15) / n_total);
        if row.kind == Kind::Related && !apps.contains(&row.id) {
            result.failed.push(Failure {
                path: row.path.clone(),
                reason: SkipReason::ParentNotMoved,
            });
            prog.checked.fetch_add(1, Relaxed);
            prog.set_fraction((idx + 1) as f64 / n_total);
            continue;
        }
        if is_running(&row.id) {
            result.failed.push(Failure {
                path: row.path.clone(),
                reason: SkipReason::RunningApp(row.id.clone()),
            });
            prog.checked.fetch_add(1, Relaxed);
            prog.set_fraction((idx + 1) as f64 / n_total);
            continue;
        }
        match verify_row(row, scope, prog).and_then(|()| {
            let stamp = row.stamp.as_ref().ok_or(SkipReason::Changed)?;
            let project = scan::project_for_item(row.kind, &row.path, scope);
            check_tree_usage(&row.path, stamp, project, prog)
        }) {
            Ok(()) if prog.stop() => {
                result.cancelled = true;
                break;
            }
            Ok(()) => {
                match mode {
                    DeleteMode::Trash => prog.set_detail(
                        format!("移至废纸篓 · {name}"),
                        format!("Moving to Trash · {name}"),
                    ),
                    DeleteMode::Permanent => prog.set_detail(
                        format!("彻底删除 · {name}"),
                        format!("Deleting permanently · {name}"),
                    ),
                }
                prog.set_fraction((idx as f64 + 0.65) / n_total);
                // A large duplicate comparison can take minutes. Refresh attachment state
                // after it, and recheck the directory entry after the system query.
                if let Err(reason) =
                    check_image(row, || platform::mounted_disk_images_detailed(prog)).and_then(
                        |()| {
                            // A job may have been added during a slow occupancy check.
                            if scan::is_build_output(row.kind, &row.path, scope) && !prog.stop() {
                                check_references(row, scope, prog, &mut scan::Guards::default())?;
                            }
                            Ok(())
                        },
                    )
                {
                    result.failed.push(Failure {
                        path: row.path.clone(),
                        reason,
                    });
                } else if prog.stop() {
                    result.cancelled = true;
                    break;
                } else if is_running(&row.id) {
                    // Full tree and duplicate checks can take a long time.
                    // Close the launch race at the last safe point.
                    result.failed.push(Failure {
                        path: row.path.clone(),
                        reason: SkipReason::RunningApp(row.id.clone()),
                    });
                } else if prog.stop() {
                    result.cancelled = true;
                    break;
                } else if let Err(reason) = check_entries(row, scope) {
                    result.failed.push(Failure {
                        path: row.path.clone(),
                        reason,
                    });
                } else if prog.stop() {
                    result.cancelled = true;
                    break;
                } else {
                    match trash(&row.path) {
                        Ok(()) => {
                            if row.kind == Kind::App {
                                apps.insert(row.id.clone());
                            }
                            result.moved.push(row.path.clone());
                            result.bytes = result.bytes.saturating_add(row.bytes);
                            prog.bytes_done.fetch_add(row.bytes, Relaxed);
                        }
                        Err(err) => {
                            if mode == DeleteMode::Permanent
                                && verify_row(row, scope, prog).is_err()
                            {
                                result.rescan_required = true;
                            }
                            result.failed.push(Failure {
                                path: row.path.clone(),
                                reason: SkipReason::TrashError(err),
                            });
                        }
                    }
                }
            }
            Err(_) if prog.stop() => {
                result.cancelled = true;
                break;
            }
            Err(reason) => result.failed.push(Failure {
                path: row.path.clone(),
                reason,
            }),
        }
        prog.checked.fetch_add(1, Relaxed);
        prog.set_fraction((idx + 1) as f64 / n_total);
    }
    if !result.cancelled {
        prog.set_fraction(1.0);
        prog.set_detail("清理完成", "Cleanup complete");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use scan::Scope;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::AtomicU64;
    use std::time::{Duration, SystemTime};

    static UNIQUE: AtomicU64 = AtomicU64::new(0);
    struct Fixture(Scope);
    impl Fixture {
        fn new() -> Self {
            let home = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "tido-check-{}-{}",
                std::process::id(),
                UNIQUE.fetch_add(1, Relaxed)
            ));
            fs::create_dir(&home).unwrap();
            let mut scope = Scope::local(home.clone(), Mode::Large);
            scope.apps = vec![home.join("Applications")];
            scope.owners.clear();
            scope.minimum = 2048;
            fs::create_dir(&scope.root).unwrap();
            Self(scope)
        }
        fn file(&self, name: &str, content: &[u8]) -> PathBuf {
            let path = self.0.home.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }
        fn app(&self, name: &str, id: &str) -> PathBuf {
            let p=self.file(&format!("Applications/{name}.app/Contents/Info.plist"),format!(r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></plist>"#).as_bytes());
            p.parent().unwrap().parent().unwrap().to_owned()
        }
        fn scan(&self, mode: Mode) -> Report {
            scan::run(mode, &self.0, &Progress::default())
        }
        fn trash(&self, p: &Path) -> Result<(), String> {
            assert!(p.starts_with(&self.0.home));
            let dir = self.0.home.join("MockTrash");
            fs::create_dir_all(&dir).unwrap();
            fs::rename(p, dir.join(p.file_name().unwrap())).map_err(|e| e.to_string())
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0.home).unwrap()
        }
    }
    #[test]
    fn disk_image_gate_fails_closed_independent_of_cleanup_category() {
        let f = Fixture::new();
        for name in [
            "Downloads/setup.DMG",
            "Downloads/large.iso",
            "Downloads/copy.dmg",
        ] {
            let p = f.file(name, b"fixture");
            let row = Row::display(p.clone(), Kind::Installer, 7);
            assert_eq!(check_image(&row, || None), Err(SkipReason::MountUnknown));
            assert_eq!(
                check_image(&row, || Some(vec![platform::MountedDiskImage {
                    image_path: p.clone(),
                    mounts: vec![]
                }])),
                Err(SkipReason::MountedImage)
            );
            assert_eq!(check_image(&row, || Some(vec![])), Ok(()));
            assert!(p.exists());
        }
    }

    #[test]
    fn mounted_image_inside_a_candidate_locks_the_whole_directory() {
        let f = Fixture::new();
        let parent = f.0.home.join("Library/Caches/dev.tidofixture.images");
        f.file(
            "Library/Caches/dev.tidofixture.images/data/Setup.DMG",
            b"disk",
        );
        f.file(
            "Library/Caches/dev.tidofixture.images2/data/data.bin",
            b"plain",
        );
        let report = f.scan(Mode::Smart);
        let row = report.rows.iter().find(|r| r.path == parent).unwrap();
        let other = report.rows.iter().find(|r| r.path != parent).unwrap();
        assert!(row.needs_image_check());
        assert_eq!(check_image(row, || None), Err(SkipReason::MountUnknown));
        let inventory = || {
            Some(vec![platform::MountedDiskImage {
                image_path: parent.join("DATA/setup.dmg"),
                mounts: vec![],
            }])
        };
        assert_eq!(check_image(row, inventory), Err(SkipReason::MountedImage));
        assert_eq!(check_image(row, || Some(vec![])), Ok(()));
        assert_eq!(
            check_image(other, || panic!("unnecessary image query")),
            Ok(())
        );
        assert!(!row.mounted_image(&[platform::MountedDiskImage {
            image_path: other.path.join("data/setup.dmg"),
            mounts: vec![],
        }]));
    }

    #[test]
    fn smart_only_lists_intended_files() {
        let f = Fixture::new();
        let old = f.file("Library/Logs/Test/old.log", b"123");
        fs::File::open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(8 * 86400))
            .unwrap();
        f.file("Library/Logs/active.log", b"123");
        f.file("Library/Caches/dev.example.cache/1", b"123");
        f.file("Library/Caches/com.apple.test/2", b"123");
        f.file("Downloads/old/Setup.DMG", b"123");
        f.file("Downloads/budget.xlsx", b"123");
        let report = f.scan(Mode::Smart);
        assert_eq!(report.rows.len(), 3);
        for kind in [Kind::Log, Kind::Cache, Kind::Installer] {
            assert!(report.rows.iter().any(|r| r.kind == kind))
        }
        let result = execute(
            &report.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |p| f.trash(p),
        );
        assert_eq!(result.moved.len(), 3);
        assert!(f.0.home.join("Downloads/budget.xlsx").exists());
    }
    #[test]
    fn changed_ancestor_symlink_and_protected_child_block_cleanup() {
        let mut f = Fixture::new();
        let file = f.file("Library/Caches/net.fixture.cache/a/item", b"xyz");
        let row = f.scan(Mode::Smart).rows.pop().unwrap();
        let prog = Progress::default();
        assert!(eligible(&row, &f.0, &prog));
        f.0.ignored.push(file.clone());
        assert!(!eligible(&row, &f.0, &prog));
        f.0.ignored.clear();
        fs::write(file, b"changed").unwrap();
        assert!(!eligible(&row, &f.0, &prog));
        let old = f.0.home.join("outside-cache");
        fs::rename(&row.path, &old).unwrap();
        symlink(old, &row.path).unwrap();
        assert!(!eligible(&row, &f.0, &prog));
        assert!(f.scan(Mode::Smart).rows.is_empty());
    }
    #[test]
    fn same_prefix_and_size_do_not_make_duplicates() {
        let f = Fixture::new();
        let mut data = vec![7; 50000];
        let a = f.file("Downloads/1", &data);
        f.file("Downloads/2", &data);
        data[49999] = 8;
        f.file("Downloads/3", &data);
        symlink(&a, f.0.root.join("link")).unwrap();
        let r = f.scan(Mode::Duplicates);
        assert_eq!(r.rows.len(), 2);
        assert!(!r.rows[0].selectable());
        assert!(eligible(&r.rows[1], &f.0, &Progress::default()));
        fs::remove_file(a).unwrap();
        let o = execute(
            &r.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |_| panic!("lost keeper"),
        );
        assert_eq!(o.failed.len(), 2);
    }
    #[test]
    fn large_and_space_respect_links_and_packages() {
        let f = Fixture::new();
        let orig = f.file("Downloads/a", &[1; 4096]);
        fs::hard_link(&orig, f.0.root.join("b")).unwrap();
        f.file("Downloads/image", [7; 2048].as_slice());
        f.file("Downloads/note", b"small");
        f.file("Downloads/Photos.photoslibrary/secret", &[0; 5000]);
        let large = f.scan(Mode::Large);
        assert_eq!(large.rows.len(), 1);
        assert_eq!(large.rows[0].name(), "image");
        let space = f.scan(Mode::Space);
        assert!(space.rows.iter().all(|r| !r.selectable()));
        assert_eq!(
            space
                .rows
                .iter()
                .filter(|r| matches!(r.name().as_str(), "a" | "b"))
                .map(|r| r.bytes)
                .sum::<u64>(),
            orig.metadata().unwrap().blocks() * 512
        );
    }
    #[test]
    fn developer_markers_and_source_protection() {
        let f = Fixture::new();
        for name in [
            "a/Cargo.toml",
            "a/target/release/out",
            "b/target/picture",
            "c/package.json",
            "c/node_modules/x",
            "d/__pycache__/out",
            "e/build.gradle",
            "e/build/out",
            "c/.next/cache",
            "z/package.json",
            "z/node_modules/payload",
        ] {
            f.file(&format!("Downloads/{name}"), b"test");
        }
        f.file("Downloads/c/package-lock.json", b"{}\n");
        f.file(".cargo/registry/cache/pkg", b"pkg");
        let r = f.scan(Mode::Dev);
        assert_eq!(r.rows.len(), 6);
        assert!(
            r.rows
                .iter()
                .all(|r| !r.path.starts_with(f.0.root.join("b")))
        );
    }
    #[test]
    fn chat_content_stays_read_only() {
        let f = Fixture::new();
        f.file(
            "Library/Containers/com.tencent.xinWeChat/Data/chat.db",
            b"data",
        );
        f.file("Library/Application Support/Slack/db", b"more");
        let report = f.scan(Mode::Social);
        assert_eq!(report.rows.len(), 2);
        assert!(
            report
                .rows
                .iter()
                .all(|r| !eligible(r, &f.0, &Progress::default()))
        );
    }
    #[test]
    fn app_and_data_exact_matching_and_failure_order() {
        let f = Fixture::new();
        let app = f.app("Test", "dev.tidofixture.sample");
        f.app("OS", "com.apple.example");
        f.app("Self", "dev.tido.app");
        f.file("Library/Preferences/dev.tidofixture.sample.plist", b"pref");
        f.file(
            "Library/Application Support/dev.tidofixture.sample/copied",
            b"data",
        );
        let beta = f.file(
            "Library/Preferences/dev.tidofixture.sample.beta.plist",
            b"pref2",
        );
        let report = f.scan(Mode::Apps);
        assert_eq!(report.rows.len(), 4);
        assert_eq!(report.rows[0].path, app);
        assert_eq!(report.rows[3].kind, Kind::Orphan);
        assert_eq!(report.rows[3].path, beta);
        let remnants = f.scan(Mode::Orphans);
        assert_eq!(remnants.rows.len(), 1);
        assert_eq!(remnants.rows[0].path, beta);
        let app_bundle: Vec<Row> = report
            .rows
            .iter()
            .filter(|r| r.group == 1)
            .cloned()
            .collect();
        assert_eq!(app_bundle.len(), 3);
        let fail = execute(
            &app_bundle,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |p| {
                assert_eq!(p, app);
                Err("denied".into())
            },
        );
        assert_eq!(fail.failed.len(), 3);
        let ok = execute(
            &app_bundle,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |p| f.trash(p),
        );
        assert_eq!(ok.moved.len(), 3);
        assert!(beta.exists());
    }
    #[test]
    fn duplicate_app_ids_leave_shared_data_alone() {
        let f = Fixture::new();
        f.app("A", "dev.test.a");
        f.app("B", "dev.test.a");
        f.file("Library/Preferences/dev.test.a.plist", b"data");
        assert!(f.scan(Mode::Apps).rows.iter().all(|r| r.kind == Kind::App));
    }
    #[test]
    fn snapshots_detect_growth_and_removal_and_skip_partial() {
        let f = Fixture::new();
        let a = f.file("Downloads/a", &[1; 4096]);
        history::record(&f.0, Mode::Space, &f.scan(Mode::Space)).unwrap();
        assert!(history::changes(&f.0).baseline);
        fs::remove_file(a).unwrap();
        f.file("Downloads/b", &[2; 8192]);
        history::record(&f.0, Mode::Space, &f.scan(Mode::Space)).unwrap();
        let mut partial = Report::default();
        partial.skipped += 1;
        assert!(history::record(&f.0, Mode::Space, &partial).is_err());
        let diff = history::changes(&f.0);
        assert!(diff.rows.iter().any(|r| r.name() == "a" && r.delta < 0));
        assert!(diff.rows.iter().any(|r| r.name() == "b" && r.delta > 0));
    }
    #[test]
    fn cancellation_never_moves_anything() {
        let f = Fixture::new();
        f.file("Downloads/a.pkg", b"123");
        let p = Progress::default();
        p.cancel();
        assert!(scan::run(Mode::Smart, &f.0, &p).rows.is_empty());
        execute(
            &f.scan(Mode::Smart).rows,
            &f.0,
            DeleteMode::Trash,
            &p,
            |_| panic!("cancelled"),
        );
    }

    #[test]
    fn reinstalls_protect_previously_orphaned_preferences() {
        let f = Fixture::new();
        let prefs = f.file(
            "Library/Preferences/dev.tidofixture.back.plist",
            b"old prefs",
        );
        let rows = f.scan(Mode::Orphans).rows;
        assert_eq!(rows.len(), 1);
        f.app("Reinstalled", "dev.tidofixture.back");
        let result = execute(&rows, &f.0, DeleteMode::Trash, &Progress::default(), |_| {
            panic!("reinstalled since scan")
        });
        assert_eq!(result.failed.len(), 1);
        assert_eq!(result.failed[0].path, prefs);
        assert_eq!(result.failed[0].reason, SkipReason::Reinstalled);
    }

    #[test]
    fn keep_another_copy_preserves_the_new_keeper_and_rechecks_it() {
        let f = Fixture::new();
        f.file("Downloads/copy", b"identical");
        let original = f.file("Downloads/original", b"identical");
        f.file("Downloads/third", b"identical");
        let mut r = f.scan(Mode::Duplicates);
        r.keep_copy(1);
        assert!(!r.rows[1].selectable());
        for i in [0, 2] {
            assert!(eligible(&r.rows[i], &f.0, &Progress::default()));
            assert_eq!(r.rows[i].keeper_path(), Some(original.as_path()));
        }
        fs::write(original, b"different").unwrap();
        for i in [0, 2] {
            assert!(!eligible(&r.rows[i], &f.0, &Progress::default()));
        }
    }

    #[test]
    fn space_navigation_uses_only_the_tree_even_when_the_root_disappears() {
        let mut f = Fixture::new();
        let old = f.file("Downloads/a/sub/data", &[8; 8192]);
        f.file("Downloads/z/tiny", b"x");
        let ignored = f.file("Downloads/a/sub/ignored", b"protected");
        f.0.ignored.push(ignored);
        symlink(&f.0.root, f.0.root.join("a/sub/loop")).unwrap();
        let mut r = f.scan(Mode::Space);
        let root_size = r.total();
        let folder = r.rows.iter().position(|r| r.name() == "a").unwrap();
        assert_eq!(r.rows.len(), 2);
        fs::rename(&f.0.root, f.0.home.join("offline")).unwrap();
        for _ in 0..3 {
            assert!(r.enter(folder));
            assert_eq!(r.rows[0].name(), "sub");
            assert!(r.enter(0));
            assert_eq!(r.rows.len(), 1);
            assert_eq!(r.rows[0].path, old);
            assert!(!r.rows[0].selectable());
            assert!(!r.enter(0));
            assert_eq!(r.space_path(), old.parent());
            assert!(r.back());
            assert!(r.back());
            assert!(!r.back());
            assert_eq!(r.total(), root_size);
        }
    }
    #[test]
    fn space_refresh_tracks_new_entries_and_falls_back_to_surviving_parent() {
        let f = Fixture::new();
        let path = f.file("Downloads/a/sub/b", b"old");
        let mut r = f.scan(Mode::Space);
        assert!(r.enter(0) && r.enter(0));
        f.file("Downloads/a/sub/new", b"new");
        assert_eq!(r.rows.len(), 1);
        let mut fresh = f.scan(Mode::Space);
        fresh.restore_path(r.space_path().unwrap());
        assert_eq!(fresh.rows.len(), 2);
        fs::rename(path.parent().unwrap(), f.0.home.join("moved")).unwrap();
        let mut latest = f.scan(Mode::Space);
        latest.restore_path(fresh.space_path().unwrap());
        assert_eq!(latest.space_path(), Some(f.0.root.join("a").as_path()));
        assert!(latest.rows.is_empty());
        assert!(latest.back());
    }
    #[test]
    fn overlapping_workers_do_not_lose_snapshot_writes() {
        let f = Fixture::new();
        f.file("Downloads/test", &[9; 4096]);
        let modes = [Mode::Smart, Mode::Space, Mode::Large, Mode::Duplicates];
        let barrier = std::sync::Barrier::new(modes.len());
        std::thread::scope(|pool| {
            for mode in modes {
                let (fixture, start) = (&f, &barrier);
                pool.spawn(move || {
                    let report = fixture.scan(mode);
                    start.wait();
                    history::record(&fixture.0, mode, &report).unwrap();
                });
            }
        });
        assert_eq!(history::changes(&f.0).rows.len(), modes.len());
    }

    // Regression checks for visibility, scope and eligibility. Never call system Trash.
    fn approved_paths(f: &Fixture, rows: &[Row]) -> Vec<PathBuf> {
        let mut calls = vec![];
        execute(
            rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |path| {
                assert!(path.starts_with(&f.0.home));
                calls.push(path.to_path_buf());
                Ok(())
            },
        );
        calls
    }

    #[test]
    fn review_linked_app_is_not_an_orphan() {
        let f = Fixture::new();
        let id = "dev.tidoprobe.indirect";
        let app = f.app("Bridge", id);
        let bundle = f.0.home.join("vendor/Bridge.app");
        fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        fs::rename(&app, &bundle).unwrap();
        symlink(&bundle, &app).unwrap();
        assert_eq!(platform::bundle_id(&bundle).as_deref(), Some(id));
        f.file(
            "Library/Application Support/dev.tidoprobe.indirect/data.db",
            &[1; 8192],
        );
        let r = f.scan(Mode::Orphans);
        assert!(
            approved_paths(&f, &r.rows).is_empty(),
            "Application Support for a linked app is still eligible"
        );
    }

    #[test]
    fn review_unresolved_bundle_cannot_justify_removing_data() {
        let f = Fixture::new();
        let id = "dev.tidoprobe.metadata";
        let app = f.app("Sample", id);
        f.file(
            "Library/Preferences/dev.tidoprobe.metadata.plist",
            b"settings",
        );
        assert!(f.scan(Mode::Orphans).rows.is_empty());
        let plist = app.join("Contents/Info.plist");
        let other = app.join("Contents/Metadata.plist");
        fs::rename(&plist, &other).unwrap();
        symlink(&other, &plist).unwrap();
        let r = f.scan(Mode::Orphans);
        assert!(r.inventory_incomplete);
        assert_eq!(r.rows.len(), 1);
        assert_eq!(r.rows[0].hold, Some(Hold::UnverifiedOwner));
        assert!(!r.rows[0].selectable());
        assert!(history::record(&f.0, Mode::Orphans, &r).is_err());
        assert!(
            approved_paths(&f, &r.rows).is_empty(),
            "Unknown app identity must not authorize removing its preferences"
        );
    }

    #[test]
    fn review_reinstall_mid_batch() {
        let f = Fixture::new();
        for n in ["first", "second"] {
            f.file(
                &format!("Library/Preferences/dev.tidoreview.{n}.plist"),
                b"preference value",
            );
        }
        let r = f.scan(Mode::Orphans);
        assert_eq!(r.rows.len(), 2);
        let mut calls = vec![];
        let second_id = &r.rows[1].id;
        execute(
            &r.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |p| {
                calls.push(p.to_owned());
                if calls.len() == 1 {
                    f.app("InstalledDuringReview", second_id);
                    assert_eq!(
                        scan::installed_counts(&f.0, &Progress::default())
                            .unwrap()
                            .get(second_id),
                        Some(&1)
                    );
                }
                Ok(())
            },
        );
        assert!(
            !calls.contains(&r.rows[1].path),
            "Mid-batch installation must protect the second app"
        );
    }

    #[test]
    fn review_do_not_trash_nested_source_tree() {
        let f = Fixture::new();
        f.file(
            "Downloads/rust/Cargo.toml",
            b"[package]\nname='example'\nversion='0.1.0'",
        );
        f.file("Downloads/rust/target/.git/HEAD", b"ref: refs/heads/main");
        let src = f.file("Downloads/rust/target/src/main.rs", b"fn main(){}");
        f.file(
            "Downloads/rust/target/Cargo.toml",
            b"[package]\nname='nested'\nversion='0.1.0'",
        );
        let r = f.scan(Mode::Dev);
        assert!(
            !approved_paths(&f, &r.rows)
                .iter()
                .any(|p| src.starts_with(p)),
            "An entire independent source tree was approved"
        );
    }

    #[test]
    fn usage_probe_requires_an_unambiguous_no_match() {
        assert_eq!(interpret_usage(Some(1), b"", b""), Ok(()));
        for code in [Some(0), Some(1)] {
            assert_eq!(interpret_usage(code, b"p42\n", b""), Err(SkipReason::InUse));
        }
        for (code, stdout, stderr) in [
            (None, "", ""),
            (Some(0), "", ""),
            (Some(1), "", "unreadable"),
            (Some(1), "unexpected", ""),
            (Some(2), "", ""),
        ] {
            assert_eq!(
                interpret_usage(code, stdout.as_bytes(), stderr.as_bytes()),
                Err(SkipReason::UsageUnknown)
            );
        }
    }

    #[test]
    fn mapped_file_stays_in_use_after_descriptor_is_closed() {
        use std::os::fd::AsRawFd;
        let f = Fixture::new();
        let path = f.file("Downloads/内存映射.bin", &[7; 4096]);
        let stamp = Stamp::new(&path.symlink_metadata().unwrap());
        let prog = Progress::default();
        let file = fs::File::open(&path).unwrap();
        // SAFETY: a private, read-only mapping of the generated file. The file
        // stays unchanged until the mapping is released below.
        let addr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                4096,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        assert_ne!(addr, libc::MAP_FAILED);
        drop(file);
        let direct = platform::path_in_use(&path);
        let combined = check_tree_usage(&path, &stamp, None, &prog);
        // SAFETY: exactly the live range returned by mmap above.
        assert_eq!(unsafe { libc::munmap(addr, 4096) }, 0);
        assert_eq!(direct, Some(true));
        assert_eq!(combined, Err(SkipReason::InUse));
        assert_eq!(check_tree_usage(&path, &stamp, None, &prog), Ok(()));
        prog.cancel();
        assert_eq!(
            check_tree_usage(&path, &stamp, None, &prog),
            Err(SkipReason::UsageUnknown)
        );
        assert_eq!(platform::path_in_use(Path::new("relative")), None);
    }

    #[test]
    fn open_build_artifact_or_package_is_kept_until_closed() {
        let f = Fixture::new();
        f.file("Downloads/项目 [1]/Cargo.toml", b"[workspace]");
        let artifact = f.file("Downloads/项目 [1]/target/debug/data.bin", b"artifact");
        let package = f.file(".npm/_cacache/nested/data.bin", b"package");
        let report = f.scan(Mode::Dev);
        assert_eq!(report.rows.len(), 2);
        let held = [
            fs::File::open(&artifact).unwrap(),
            fs::File::open(&package).unwrap(),
        ];
        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let outcome = execute(&report.rows, &f.0, mode, &Progress::default(), |_| {
                panic!("open file")
            });
            assert_eq!(outcome.failed.len(), 2);
            assert!(
                outcome.failed.iter().all(|f| f.reason == SkipReason::InUse),
                "{:?}",
                outcome.failed
            );
        }
        drop(held);
        assert!(artifact.is_file() && package.is_file());
        assert_eq!(approved_paths(&f, &report.rows).len(), 2);
    }

    #[test]
    fn build_review_is_explicit_bound_to_one_row_and_trash_only() {
        let f = Fixture::new();
        for name in ["alpha", "beta"] {
            f.file(&format!("Downloads/{name}/Cargo.toml"), b"[package]");
            f.file(&format!("Downloads/{name}/target/debug/run"), b"artifact");
        }
        f.file(".npm/_cacache/cache.bin", b"cache");
        f.file("Library/LaunchAgents/corrupt.plist", b"<invalid>");
        f.file("Library/LaunchAgents/script.plist", br#"<plist version="1.0"><dict>
            <key>ProgramArguments</key><array><string>/bin/zsh</string><string>-lc</string><string>private-argument</string></array>
            <key>EnvironmentVariables</key><dict><key>PRIVATE</key><string>private-value</string></dict>
            </dict></plist>"#);
        let report = f.scan(Mode::Dev);
        let find = |suffix: &str| {
            report
                .rows
                .iter()
                .find(|r| r.path.ends_with(suffix))
                .unwrap()
                .clone()
        };
        let mut row = find("alpha/target");
        let mut other = find("beta/target");
        let cache = find("_cacache");
        assert!(cache.selectable() && !cache.can_recheck_build());
        assert!(row.can_recheck_build() && !row.selectable());
        let review =
            |r: &Row| recheck_build(r.clone(), &f.0, &Progress::default(), Lang::En).unwrap();
        let result = review(&row);
        for l in [Lang::Zh, Lang::En] {
            let body = result.warning(l).unwrap();
            assert!(body.contains("corrupt.plist") && body.contains("script.plist"));
            assert!(!body.contains("private-argument") && !body.contains("private-value"));
            let trash = l.t("废纸篓", "Trash");
            assert!(body.contains(trash) && SkipReason::TrashOnly.describe(l).contains(trash));
        }
        assert!(!result.apply(&mut row, false));
        assert!(!review(&row).apply(&mut other, true));
        assert!(row.can_recheck_build() && other.can_recheck_build());
        assert!(review(&row).apply(&mut row, true));
        assert!(row.selectable() && row.temporary_unlock() && !row.bulk_selectable());
        assert_eq!(row.safety_tier(), SafetyTier::ReviewRequired);
        assert!(!other.selectable() && !other.temporary_unlock());
        let mixed = [cache, row.clone()];
        let outcome = execute(
            &mixed,
            &f.0,
            DeleteMode::Permanent,
            &Progress::default(),
            |_| panic!("mixed permanent batch"),
        );
        assert!(outcome.moved.is_empty());
        assert_eq!(outcome.failed.len(), mixed.len());
        assert!(
            outcome
                .failed
                .iter()
                .all(|x| x.reason == SkipReason::TrashOnly && x.path.exists())
        );
        let outcome = execute(
            std::slice::from_ref(&row),
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |p| f.trash(p),
        );
        assert_eq!(outcome.moved, [row.path]);
        assert!(f.0.home.join("MockTrash/target/debug/run").is_file() && other.path.is_dir());
    }

    #[test]
    fn launch_agent_type_and_interpreter_edges_remain_locked_or_reviewable() {
        let f = Fixture::new();
        f.file("Downloads/project/Cargo.toml", b"[package]");
        f.file("Downloads/project/target/debug/run", b"artifact");
        let agent = f.file(
            "Library/LaunchAgents/dev.fixture.plist",
            br#"<plist version="1.0"><dict><key>Program</key><string>/usr/bin/true</string></dict></plist>"#,
        );
        let target = f.0.root.join("project/target");
        let hold = || {
            f.scan(Mode::Dev)
                .rows
                .into_iter()
                .find(|row| row.path == target)
                .unwrap()
        };

        // Empty and metadata-only jobs are valid. A boolean KeepAlive and
        // disabled globbing are also fully understood.
        fs::write(&agent, br#"<plist version="1.0"><dict/></plist>"#).unwrap();
        assert!(hold().selectable());
        fs::write(
            &agent,
            br#"<plist version="1.0"><dict><key>Label</key><string>dev.fixture</string></dict></plist>"#,
        )
        .unwrap();
        assert!(hold().selectable());
        fs::write(
            &agent,
            br#"<plist version="1.0"><dict><key>Label</key><string>dev.fixture</string><key>KeepAlive</key><false/><key>EnableGlobbing</key><false/></dict></plist>"#,
        )
        .unwrap();
        assert!(hold().selectable());
        fs::write(
            &agent,
            format!(
                r#"<plist version="1.0"><dict><key>KeepAlive</key><dict><key>PathState</key><dict><key>{}</key><false/></dict><key>OtherJobEnabled</key><dict><key>dev.other</key><true/></dict><key>AfterInitialDemand</key><true/><key>SuccessfulExit</key><false/><key>NetworkState</key><true/><key>Crashed</key><false/></dict></dict></plist>"#,
                f.0.home.join("Library/LaunchAgents/other.plist").display()
            ),
        )
        .unwrap();
        assert!(hold().selectable());

        // Correctly typed but dynamic jobs can be reviewed one build at a time.
        for args in [
            r#"<array><string>/usr/bin/python3.12</string><string>worker.py</string></array>"#,
            r#"<array><string>/usr/bin/python3.12</string><string>-m</string><string>worker</string></array>"#,
            r#"<array><string>/usr/bin/python3.12</string><string>-OOcprint('x')</string></array>"#,
        ] {
            fs::write(
                &agent,
                format!(
                    r#"<plist version="1.0"><dict><key>ProgramArguments</key>{args}</dict></plist>"#
                ),
            )
            .unwrap();
            let row = hold();
            assert_eq!(row.hold, Some(Hold::AgentsUnknown), "{args}");
            assert!(row.can_recheck_build(), "{args}");
        }

        // A true glob setting may change which files launchd supplies to a
        // program. It remains an unresolved inventory even without a literal
        // path that can be tied to this project.
        fs::write(
            &agent,
            br#"<plist version="1.0"><dict><key>Program</key><string>/usr/bin/true</string><key>EnableGlobbing</key><true/></dict></plist>"#,
        )
        .unwrap();
        assert!(hold().can_recheck_build());

        // Invalid field types are not eligible for manual override because
        // the parser cannot establish launchd's interpretation of the job.
        for field in [
            r#"<key>KeepAlive</key><integer>1</integer>"#,
            r#"<key>KeepAlive</key><dict><key>PathState</key><dict><key>/tmp/unused</key><string>true</string></dict></dict>"#,
            r#"<key>EnableGlobbing</key><string>true</string>"#,
        ] {
            fs::write(
                &agent,
                format!(
                    r#"<plist version="1.0"><dict><key>Program</key><string>/usr/bin/true</string>{field}</dict></plist>"#
                ),
            )
            .unwrap();
            let row = hold();
            assert_eq!(row.hold, Some(Hold::AgentsUnknown), "{field}");
            assert!(row.can_recheck_build(), "{field}");
            assert!(
                recheck_build(row, &f.0, &Progress::default(), Lang::En).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn review_expires_on_changed_launch_agents_and_preserves_definite_references() {
        let f = Fixture::new();
        f.file("Downloads/app/Cargo.toml", b"[package]");
        f.file("Downloads/app/target/debug/bin", b"artifact");
        let bad = f.file("Library/LaunchAgents/unknown.plist", b"<invalid>");
        let locked = f.scan(Mode::Dev).rows.remove(0);
        let review =
            || recheck_build(locked.clone(), &f.0, &Progress::default(), Lang::Zh).unwrap();
        let mut unlocked = locked.clone();
        assert!(review().apply(&mut unlocked, true));
        let verify = || verify_row(&unlocked, &f.0, &Progress::default());
        let additional = f.file("Library/LaunchAgents/other.plist", b"<broken>");
        assert_eq!(verify(), Err(SkipReason::AgentsUnknown));
        fs::write(&additional, format!(r#"<plist version="1.0"><dict><key>Program</key><string>{}/debug/bin</string></dict></plist>"#, locked.path.display())).unwrap();
        assert_eq!(verify(), Err(SkipReason::LaunchAgent));
        assert!(!f.scan(Mode::Dev).rows[0].can_recheck_build());
        assert!(recheck_build(locked.clone(), &f.0, &Progress::default(), Lang::En).is_err());
        fs::remove_file(additional).unwrap();
        assert_eq!(verify(), Ok(()));
        fs::write(&bad, b"<changed>").unwrap();
        assert_eq!(verify(), Err(SkipReason::AgentsUnknown));
        let replacement = f.file("replacement", b"<invalid>");
        fs::rename(replacement, &bad).unwrap();
        assert_eq!(verify(), Err(SkipReason::AgentsUnknown));
        fs::remove_file(bad).unwrap();
        assert_eq!(verify(), Err(SkipReason::Changed));
        let mut resolved = locked.clone();
        let clean = review();
        assert!(clean.warning(Lang::En).is_none());
        assert!(clean.apply(&mut resolved, false));
        assert!(resolved.selectable() && !resolved.temporary_unlock());
    }

    #[test]
    fn build_review_never_overrides_incomplete_inventory_usage_git_or_tree_changes() {
        let f = Fixture::new();
        let project = f.0.root.join("app");
        f.file("Downloads/app/Cargo.toml", b"[package]");
        let artifact = f.file("Downloads/app/target/debug/bin", b"artifact");
        fixture_git(&project, &["init", "-q"]);
        fixture_git(&project, &["add", "Cargo.toml"]);
        let bad = f.file("Library/LaunchAgents/unknown.plist", b"<invalid>");
        let locked = f.scan(Mode::Dev).rows.remove(0);
        let review =
            |scope: &Scope, p: &Progress| recheck_build(locked.clone(), scope, p, Lang::En);
        let p = Progress::default();
        let mut row = locked.clone();
        assert!(review(&f.0, &p).unwrap().apply(&mut row, true));
        let cancel = Progress::default();
        cancel.cancel();
        assert!(review(&f.0, &cancel).is_err());
        let mut protected = f.0.clone();
        protected.ignored.push(bad.clone());
        assert!(review(&protected, &p).is_err());
        assert_eq!(
            verify_row(&row, &protected, &p),
            Err(SkipReason::AgentsUnknown)
        );
        protected.ignored = vec![artifact.clone()];
        assert!(review(&protected, &p).is_err());
        assert_eq!(verify_row(&row, &protected, &p), Err(SkipReason::Protected));
        let link = bad.with_file_name("unreadable.plist");
        symlink("missing", &link).unwrap();
        assert!(review(&f.0, &p).is_err());
        assert_eq!(verify_row(&row, &f.0, &p), Err(SkipReason::AgentsUnknown));
        fs::remove_file(&link).unwrap();
        fs::write(&link, vec![b'x'; 256 * 1024 + 1]).unwrap();
        assert!(review(&f.0, &p).is_err());
        fs::write(
            &link,
            br#"<plist version="1.0"><dict><key>Program</key><integer>5</integer></dict></plist>"#,
        )
        .unwrap();
        assert!(review(&f.0, &p).is_err());
        fs::remove_file(&link).unwrap();
        let open = fs::File::open(&artifact).unwrap();
        assert!(review(&f.0, &p).is_err());
        let outcome = execute(
            std::slice::from_ref(&row),
            &f.0,
            DeleteMode::Trash,
            &p,
            |_| panic!("in use"),
        );
        assert_eq!(outcome.failed[0].reason, SkipReason::InUse);
        drop(open);
        let mut with_image = row.clone();
        with_image.contains_image = true;
        assert_eq!(
            check_image(&with_image, || None),
            Err(SkipReason::MountUnknown)
        );
        fixture_git(&project, &["add", "target/debug/bin"]);
        assert!(review(&f.0, &p).is_err());
        assert_eq!(verify_row(&row, &f.0, &p), Err(SkipReason::Changed));
        fixture_git(&project, &["rm", "--cached", "target/debug/bin"]);
        assert_eq!(verify_row(&row, &f.0, &p), Ok(()));
        fs::write(&artifact, b"rebuilt").unwrap();
        assert!(review(&f.0, &p).is_err());
        assert_eq!(verify_row(&row, &f.0, &p), Err(SkipReason::Changed));
        assert!(artifact.is_file());
    }

    #[test]
    fn idle_launch_agents_protect_referenced_builds_and_are_rechecked_before_cleanup() {
        let f = Fixture::new();
        for name in ["runner", "runner-next"] {
            f.file(&format!("Downloads/{name}/Cargo.toml"), b"[package]");
            f.file(&format!("Downloads/{name}/target/debug/run"), b"product");
        }
        let project = f.0.root.join("runner");
        let review = f.scan(Mode::Dev);
        assert_eq!(review.rows.len(), 2);
        let row = review
            .rows
            .iter()
            .find(|r| r.path == project.join("target"))
            .unwrap();
        assert!(row.selectable());
        for (fields, other_hold) in [
            (
                "<key>Program</key><string>ROOT/target/debug/run</string>",
                None,
            ),
            (
                "<key>Program</key><string>/bin/sh</string><key>WorkingDirectory</key><string>ROOT</string>",
                None,
            ),
            (
                "<key>ProgramArguments</key><array><string>/bin/sh</string><string>ROOT/scripts/agent</string></array>",
                Some(Hold::AgentsUnknown),
            ),
            (
                "<key>Program</key><string>/usr/bin/example</string><key>ProgramArguments</key><array><string>/usr/bin/example</string><string>--config=ROOT/target/debug/run</string></array>",
                None,
            ),
            (
                "<key>Program</key><string>/bin/sh</string><key>EnvironmentVariables</key><dict><key>PATH</key><string>/usr/bin:ROOT/target/debug</string></dict>",
                None,
            ),
            (
                "<key>Program</key><string>/usr/bin/example</string><key>EnvironmentVariables</key><dict><key>APP_SCRIPT</key><string>ROOT/target/debug/run</string></dict>",
                None,
            ),
            (
                "<key>Program</key><string>/usr/bin/example</string><key>EnvironmentVariables</key><dict><key>APP_URL</key><string>file://ROOT/target/debug/run</string></dict>",
                None,
            ),
        ] {
            let fields = fields.replace("ROOT", project.to_str().unwrap());
            f.file(
                "Library/LaunchAgents/dev.fixture.plist",
                format!(r#"<plist version="1.0"><dict>{fields}</dict></plist>"#).as_bytes(),
            );
            let scan = f.scan(Mode::Dev);
            assert!(scan.rows.iter().any(|r| r.path == row.path
                && r.hold == Some(Hold::LaunchAgent)
                && !r.selectable()));
            assert_eq!(
                scan.rows
                    .iter()
                    .find(|r| r.path.ends_with("runner-next/target"))
                    .unwrap()
                    .hold,
                other_hold
            );
            for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
                let outcome = execute(
                    std::slice::from_ref(row),
                    &f.0,
                    mode,
                    &Progress::default(),
                    |_| panic!("protected build"),
                );
                assert_eq!(outcome.failed[0].reason, SkipReason::LaunchAgent);
            }
        }
    }

    #[test]
    fn xcode_only_offers_build_and_incomplete_launch_agent_inventory_blocks_cleanup() {
        let mut f = Fixture::new();
        f.file(
            "Library/Developer/Xcode/DerivedData/Project/Build/Products/a",
            b"built",
        );
        f.file(
            "Library/Developer/Xcode/DerivedData/Project/LocalNotes/keep.bin",
            b"keep",
        );
        let reviewed = f.scan(Mode::Dev);
        assert_eq!(reviewed.rows.len(), 1);
        let row = &reviewed.rows[0];
        assert!(row.path.ends_with("Project/Build") && row.selectable());
        let path = f.file("Library/LaunchAgents/bad.plist", b"<invalid>");
        assert_eq!(f.scan(Mode::Smart).rows[0].hold, Some(Hold::AgentsUnknown));
        assert_eq!(
            verify_row(row, &f.0, &Progress::default()),
            Err(SkipReason::AgentsUnknown)
        );
        fs::write(&path, br#"<plist version="1.0"><dict><key>Program</key><string>/bin/sh</string></dict></plist>"#).unwrap();
        assert!(eligible(row, &f.0, &Progress::default()));
        f.0.ignored.push(path);
        assert_eq!(
            verify_row(row, &f.0, &Progress::default()),
            Err(SkipReason::AgentsUnknown)
        );
    }

    #[test]
    fn xcode_activity_and_working_directory_protect_build_in_both_views() {
        let f = Fixture::new();
        let project = "Library/Developer/Xcode/DerivedData/项目 [space]";
        f.file(&format!("{project}/Build/Products/recent.o"), b"obj");
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("15")
            .current_dir(f.0.home.join(project))
            .spawn()
            .unwrap();
        let rows = [Mode::Smart, Mode::Dev].map(|mode| f.scan(mode).rows);
        let check = |rows: &[Row], mode| {
            execute_with_running(
                rows,
                &f.0,
                mode,
                &Progress::default(),
                |_| Ok(()),
                |_| false,
            )
        };
        let outcomes = rows
            .each_ref()
            .map(|rows| check(rows, DeleteMode::Permanent));
        let _ = child.kill();
        child.wait().unwrap();
        for (rows, outcome) in rows.iter().zip(outcomes) {
            assert_eq!(rows.len(), 1);
            let row = &rows[0];
            assert!(row.selectable() && row.active_build && !row.bulk_selectable());
            assert_eq!(outcome.failed.len(), 1);
            assert_eq!(outcome.failed[0].reason, SkipReason::InUse);
            assert_eq!(
                check(rows, DeleteMode::Trash).moved,
                std::slice::from_ref(&row.path)
            );
        }
    }

    #[test]
    fn launch_agents_and_git_recognize_equivalent_macos_path_spellings() {
        let f = Fixture::new();
        let name = "项目 Cafe\u{301}";
        for folder in [name.to_owned(), format!("{name}-other")] {
            f.file(&format!("Downloads/{folder}/Cargo.toml"), b"[package]");
            f.file(&format!("Downloads/{folder}/target/debug/demo"), b"product");
        }
        let before = f.scan(Mode::Dev);
        let row = before
            .rows
            .iter()
            .find(|r| r.path == f.0.root.join(name).join("target"))
            .unwrap();
        // No file at this path, so canonicalize cannot supply the disk spelling.
        let arg = f.0.root.join("项目 CAFÉ/target/debug/not-built-yet");
        let agent = f.file("Library/LaunchAgents/dev.fixture.plist", format!(
            r#"<plist version="1.0"><dict><key>ProgramArguments</key><array><string>/bin/sh</string><string>--script={}</string></array></dict></plist>"#, arg.display()
        ).as_bytes());
        assert_eq!(
            verify_row(row, &f.0, &Progress::default()),
            Err(SkipReason::LaunchAgent)
        );
        let assert_held = |expected| {
            let report = f.scan(Mode::Dev);
            assert_eq!(report.rows.len(), 2);
            for r in report.rows {
                if r.path == row.path {
                    assert_eq!(r.hold, Some(expected));
                } else {
                    assert!(r.selectable());
                }
            }
        };
        assert_held(Hold::LaunchAgent);
        fs::remove_file(agent).unwrap();
        fixture_git(&f.0.root, &["init", "-q"]);
        fixture_git(
            &f.0.root,
            &[
                "-c",
                "core.precomposeUnicode=true",
                "add",
                "--",
                &format!("{name}/target/debug/demo"),
            ],
        );
        assert_held(Hold::Tracked);
        assert_eq!(
            verify_row(row, &f.0, &Progress::default()),
            Err(SkipReason::Changed)
        );
    }

    #[test]
    fn node_requires_matching_manager_records_and_locks_post_install_edits() {
        let f = Fixture::new();
        f.file("Downloads/site/package.json", b"{}");
        f.file("Downloads/site/yarn.lock", b"lock");
        let js = f.file("Downloads/site/node_modules/pkg/index.js", b"original");
        let check = |expected| {
            let report = f.scan(Mode::Dev);
            assert_eq!(report.rows.len(), 1);
            assert_eq!(report.rows[0].hold, expected);
            assert_eq!(report.rows[0].selectable(), expected.is_none());
            report.rows
        };
        check(Some(Hold::UnverifiedInstall));
        f.file("Downloads/site/node_modules/.modules.yaml", b"pnpm");
        check(Some(Hold::UnverifiedInstall));
        let record = f.file("Downloads/site/node_modules/.yarn-state.yml", b"installed");
        let newer = SystemTime::now() + Duration::from_secs(30);
        for name in [
            ".vite/deps/index.js",
            ".cache/x",
            ".vite-temp/config",
            ".vitest-cache/results.json",
            "pkg/.DS_Store",
        ] {
            let path = f.file(&format!("Downloads/site/node_modules/{name}"), b"cache");
            fs::File::open(path).unwrap().set_modified(newer).unwrap();
        }
        let reviewed = check(None);
        fs::File::open(&js).unwrap().set_modified(newer).unwrap();
        check(Some(Hold::ModifiedDependency));
        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let out = execute(&reviewed, &f.0, mode, &Progress::default(), |_| {
                panic!("edited dependency")
            });
            assert_eq!(out.failed[0].reason, SkipReason::Changed);
        }
        fs::File::open(&record)
            .unwrap()
            .set_modified(newer)
            .unwrap();
        let reviewed = check(None);
        fs::remove_file(&record).unwrap();
        symlink(".modules.yaml", &record).unwrap();
        check(Some(Hold::UnverifiedInstall));
        assert!(!eligible(&reviewed[0], &f.0, &Progress::default()));
    }

    #[test]
    fn project_manifests_and_keypair_names_are_kept_even_in_tool_caches() {
        let f = Fixture::new();
        for name in [
            "Downloads/rust/Cargo.toml",
            "Downloads/rust/target/debug/build/local-keypair.json",
            "Downloads/java/build.gradle",
            "Downloads/java/build/pom.xml",
            "Downloads/site/package.json",
            "Downloads/site/package-lock.json",
            "Downloads/site/node_modules/.cache/tmp/demo-KEYPAIR.JSON",
            "Downloads/site/node_modules/.package-lock.json",
            ".npm/_cacache/nested/user-keypair.json",
        ] {
            f.file(name, b"fixture");
        }
        let rows = f.scan(Mode::Dev).rows;
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r.hold == Some(Hold::PossibleSource)));
        assert!(approved_paths(&f, &rows).is_empty());
    }

    #[test]
    fn working_directory_alone_protects_the_project_including_split_swift_outputs() {
        let f = Fixture::new();
        f.file("Downloads/project space/Cargo.toml", b"[package]");
        f.file("Downloads/project space/target/debug/a", b"artifact");
        f.file("Downloads/project space/Package.swift", b"package");
        f.file("Downloads/project space/.build/workspace-state.json", b"{}");
        f.file(
            "Downloads/project space/.build/index-build/arm64-apple-macosx/debug/a.o",
            b"obj",
        );
        let rows = f.scan(Mode::Dev).rows;
        assert_eq!(rows.len(), 2);
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("10")
            .current_dir(f.0.root.join("project space"))
            .spawn()
            .unwrap();
        let outcome = execute(
            &rows,
            &f.0,
            DeleteMode::Permanent,
            &Progress::default(),
            |_| Err("unexpected".into()),
        );
        let _ = child.kill();
        child.wait().unwrap();
        assert_eq!(outcome.failed.len(), 2);
        assert!(
            outcome.failed.iter().all(|e| e.reason == SkipReason::InUse),
            "{:?}",
            outcome.failed
        );
        assert_eq!(approved_paths(&f, &rows).len(), 2);
    }

    #[test]
    fn open_app_cache_is_kept_even_without_a_running_bundle() {
        let f = Fixture::new();
        let cache = f.file(
            "Library/Caches/org.example.Editor/nested/data.bin",
            b"app cache",
        );
        let report = f.scan(Mode::Smart);
        assert_eq!(report.rows.len(), 1);
        let held = fs::File::open(&cache).unwrap();
        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let outcome = execute_with_running(
                &report.rows,
                &f.0,
                mode,
                &Progress::default(),
                |_| panic!("open cache"),
                |_| false,
            );
            assert_eq!(outcome.failed[0].reason, SkipReason::InUse);
        }
        drop(held);
        assert_eq!(
            approved_paths(&f, &report.rows),
            vec![report.rows[0].path.clone()]
        );
    }

    fn fixture_git(repo: &Path, args: &[&str]) {
        let result = std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn cache_checks_cover_app_and_developer_paths_in_both_scan_modes() {
        let f = Fixture::new();
        let app = "Library/Caches/org.example.Cache/fixture.bin";
        let dev = ".npm/_cacache/fixture.bin";
        f.file(app, b"application data");
        f.file(dev, b"developer data");
        f.file(
            "Library/Caches/org.example.Nested/fixture/.git/HEAD",
            b"ref: refs/heads/main",
        );
        let git = |args: &[&str]| fixture_git(&f.0.home, args);
        git(&["init", "-q"]);
        let before = f.scan(Mode::Smart);
        let candidates = before
            .rows
            .iter()
            .filter(|r| r.selectable())
            .collect::<Vec<_>>();
        assert_eq!(candidates.len(), 2);
        assert!(before.rows.iter().any(
            |r| r.path.ends_with("org.example.Nested") && r.hold == Some(Hold::PossibleSource)
        ));
        git(&["add", "-f", "--", app, dev]);
        for row in candidates {
            assert_eq!(
                verify_row(row, &f.0, &Progress::default()),
                Err(SkipReason::Changed)
            );
        }
        for (mode, count) in [(Mode::Smart, 2), (Mode::Dev, 1)] {
            let after = f.scan(mode);
            assert_eq!(
                after
                    .rows
                    .iter()
                    .filter(|r| r.hold == Some(Hold::Tracked))
                    .count(),
                count
            );
            assert!(after.rows.iter().all(|r| !r.selectable()));
        }
    }

    #[test]
    fn installers_check_file_and_bundle_usage_and_all_ancestor_indices() {
        let f = Fixture::new();
        let file = f.file("Downloads/repo/example.pkg", b"installer");
        let bundle = f.file("Downloads/repo/demo.mpkg/Contents/Info.plist", b"manifest");
        fixture_git(&f.0.home, &["init", "-q"]);
        let before = f.scan(Mode::Smart);
        assert_eq!(before.rows.len(), 2);
        let held = [
            fs::File::open(&file).unwrap(),
            fs::File::open(&bundle).unwrap(),
        ];
        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let result = execute(&before.rows, &f.0, mode, &Progress::default(), |_| {
                panic!("installer in use")
            });
            assert_eq!(result.failed.len(), 2);
            assert!(
                result
                    .failed
                    .iter()
                    .all(|item| item.reason == SkipReason::InUse),
                "{:?}",
                result.failed
            );
        }
        drop(held);
        assert_eq!(approved_paths(&f, &before.rows).len(), 2);
        fixture_git(&f.0.home, &["add", "Downloads/repo"]);
        fixture_git(file.parent().unwrap(), &["init", "-q"]);
        assert!(approved_paths(&f, &before.rows).is_empty());
        let after = f.scan(Mode::Smart);
        assert_eq!(after.rows.len(), 2);
        assert!(after.rows.iter().all(|r| r.hold == Some(Hold::Tracked)));
    }

    #[test]
    fn file_guards_follow_the_same_installer_across_views_and_keeper_changes() {
        let f = Fixture::new();
        let path = f.file("Downloads/tool-copy.pkg", &[9; 8192]);
        let original = f.file("Downloads/tool.pkg", &[9; 8192]);
        let views = || {
            [Mode::Smart, Mode::Large, Mode::Duplicates].map(|mode| {
                f.scan(mode)
                    .rows
                    .into_iter()
                    .find(|r| r.path == path)
                    .unwrap()
            })
        };
        let before = views();
        assert_eq!(
            before.each_ref().map(|r| r.kind),
            [Kind::Installer, Kind::Large, Kind::Copy]
        );
        assert!(before.iter().all(Row::selectable));
        let check = |reason: SkipReason| {
            for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
                for row in &before {
                    let outcome = execute(
                        std::slice::from_ref(row),
                        &f.0,
                        mode,
                        &Progress::default(),
                        |_| panic!("protected file reached removal"),
                    );
                    assert_eq!(outcome.failed.len(), 1);
                    assert_eq!(outcome.failed[0].reason, reason, "{:?}", row.kind);
                }
            }
        };
        let held = fs::File::open(&path).unwrap();
        check(SkipReason::InUse);
        drop(held);
        assert_eq!(approved_paths(&f, &before), vec![path.clone(); 3]);
        let agent = f.file("Library/LaunchAgents/test.plist", format!(
            r#"<plist version="1.0"><dict><key>Program</key><string>{}</string></dict></plist>"#, path.display()
        ).as_bytes());
        check(SkipReason::LaunchAgent);
        assert!(
            views()
                .iter()
                .all(|row| row.hold == Some(Hold::LaunchAgent))
        );
        fs::remove_file(agent).unwrap();
        fixture_git(&f.0.root, &["init", "-q"]);
        fixture_git(&f.0.root, &["add", "--", "tool-copy.pkg", "tool.pkg"]);
        check(SkipReason::Changed);
        assert!(views().iter().all(|row| row.hold == Some(Hold::Tracked)));
        let mut report = f.scan(Mode::Duplicates);
        assert_eq!(report.rows[0].path, original);
        report.keep_copy(1);
        assert_eq!(report.rows[0].kind, Kind::Copy);
        assert_eq!(report.rows[0].hold, Some(Hold::Tracked));
        assert!(!report.rows[0].selectable());
        assert!(original.exists() && path.exists());
    }

    #[test]
    fn nested_product_files_use_the_outer_project_even_below_the_scan_root() {
        let mut f = Fixture::new();
        let project = f.0.root.join("demo");
        f.file("Downloads/demo/Cargo.toml", b"[package]");
        let path = f.file(
            "Downloads/demo/target/debug/build/tool-copy.pkg",
            &[7; 8192],
        );
        f.file("Downloads/demo/target/debug/a.bin", &[7; 8192]);
        f.0.root = project.join("target/debug");
        let views = || {
            [Mode::Smart, Mode::Large, Mode::Duplicates].map(|mode| {
                f.scan(mode)
                    .rows
                    .into_iter()
                    .find(|r| r.path == path)
                    .unwrap()
            })
        };
        let rows = views();
        assert!(
            rows.iter()
                .all(|r| r.active_build && r.selectable() && !r.bulk_selectable())
        );
        let mut process = std::process::Command::new("/bin/sleep")
            .arg("15")
            .current_dir(&project)
            .spawn()
            .unwrap();
        let result = execute(
            &rows,
            &f.0,
            DeleteMode::Permanent,
            &Progress::default(),
            |_| Ok(()),
        );
        let _ = process.kill();
        process.wait().unwrap();
        assert_eq!(result.failed.len(), 3);
        assert!(result.failed.iter().all(|f| f.reason == SkipReason::InUse));
        assert_eq!(approved_paths(&f, &rows).len(), 3);
        f.file("Library/LaunchAgents/x.plist", format!(
            r#"<plist version="1.0"><dict><key>Program</key><string>/bin/sh</string><key>WorkingDirectory</key><string>{}</string></dict></plist>"#, project.display()
        ).as_bytes());
        assert!(views().iter().all(|r| r.hold == Some(Hold::LaunchAgent)));
        assert!(approved_paths(&f, &rows).is_empty());
    }

    #[test]
    fn relative_job_paths_watch_paths_and_queues_protect_files_with_spaces() {
        let f = Fixture::new();
        for name in ["run me", "input", "watched", "queued", "unrelated"] {
            f.file(&format!("Downloads/{name}.pkg"), &[1; 8192]);
        }
        f.file("Library/LaunchAgents/job.plist", format!(r#"<plist version="1.0"><dict>
            <key>WorkingDirectory</key><string>{}</string>
            <key>ProgramArguments</key><array><string>/bin/sh</string><string>./run me.pkg</string><string>--input=input.pkg</string></array>
            <key>WatchPaths</key><array><string>watched.pkg</string></array>
            <key>QueueDirectories</key><array><string>queued.pkg</string></array>
            </dict></plist>"#, f.0.root.display()).as_bytes());
        let report = f.scan(Mode::Large);
        assert_eq!(report.rows.len(), 5);
        for row in &report.rows {
            if row.name() == "unrelated.pkg" {
                assert!(row.selectable());
            } else {
                assert_eq!(row.hold, Some(Hold::LaunchAgent), "{:?}", row.path);
            }
        }
    }

    #[test]
    fn installer_bundles_are_never_split_into_individual_cleanup_candidates() {
        let mut f = Fixture::new();
        for name in ["one.pkg", "two.MPKG"] {
            f.file(&format!("Downloads/{name}/Contents/blob"), &[1; 8192]);
        }
        assert_eq!(f.scan(Mode::Smart).rows.len(), 2);
        for mode in [Mode::Large, Mode::Duplicates] {
            assert!(f.scan(mode).rows.is_empty());
        }
        f.0.root = f.0.root.join("one.pkg/Contents");
        assert!(!scan::folder_supported(&f.0, Mode::Large, &f.0.root));
        assert!(f.scan(Mode::Large).rows.is_empty());
    }

    #[test]
    fn last_check_catches_keeper_or_copy_replaced_after_comparison() {
        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            for replace_original in [true, false] {
                let f = Fixture::new();
                let original = f.file("Downloads/a", &[1; 8192]);
                let copy = f.file("Downloads/b", &[1; 8192]);
                let report = f.scan(Mode::Duplicates);
                let replacement = f.file("new", &[1; 8192]);
                let mut checks = 0;
                let result = execute_with_running(
                    &report.rows[1..],
                    &f.0,
                    mode,
                    &Progress::default(),
                    |_| panic!("identity changed"),
                    |_| {
                        checks += 1;
                        if checks == 2 {
                            fs::rename(
                                &replacement,
                                if replace_original { &original } else { &copy },
                            )
                            .unwrap();
                        }
                        false
                    },
                );
                assert_eq!(checks, 2);
                assert_eq!(
                    result.failed[0].reason,
                    if replace_original {
                        SkipReason::KeeperChanged
                    } else {
                        SkipReason::Changed
                    }
                );
                assert!(original.is_file() && copy.is_file());
            }
        }
    }

    #[test]
    fn nested_repositories_and_swift_dependencies_survive_cleanup() {
        let f = Fixture::new();
        let marker = f.file("Downloads/sw/Package.swift", b"package");
        for name in [
            "Downloads/sw/.build/workspace-state.json",
            "Downloads/sw/.build/checkouts/lib/local.swift",
            "Downloads/sw/.build/index-build/repositories/bare/HEAD",
            "Downloads/sw/.build/artifacts/library",
            "Downloads/site/package.json",
            "Downloads/site/package-lock.json",
            "Downloads/site/node_modules/local/.git/HEAD",
            ".npm/_cacache/fixture/.GIT",
            "Downloads/backup.mpkg/nested/.hg/branch",
        ] {
            f.file(name, b"keep");
        }
        for name in [
            "Downloads/sw/.build/arm64-apple-macosx/debug/main.o",
            "Downloads/sw/.build/index-build/x86_64-apple-macosx/debug/main.o",
        ] {
            f.file(name, b"generated");
        }
        symlink("checkouts", f.0.root.join("sw/.build/release")).unwrap();
        let report = f.scan(Mode::Dev);
        let paths = approved_paths(&f, &report.rows);
        assert_eq!(paths.len(), 2);
        assert!(
            paths
                .iter()
                .all(|p| p.ends_with(".build/arm64-apple-macosx")
                    || p.ends_with(".build/index-build/x86_64-apple-macosx"))
        );
        assert!(f.scan(Mode::Smart).rows.iter().all(|r| !r.selectable()));
        fs::write(marker, b"changed").unwrap();
        assert!(approved_paths(&f, &report.rows).is_empty());
    }

    #[test]
    fn git_index_is_rechecked_even_if_no_build_file_changed() {
        let f = Fixture::new();
        let repo = f.0.root.join("repo with [brackets]");
        f.file("Downloads/repo with [brackets]/Cargo.toml", b"[workspace]");
        let artifact = f.file(
            "Downloads/repo with [brackets]/target/debug/snapshot.bin",
            b"committed fixture",
        );
        let git = |args: &[&str]| fixture_git(&repo, args);
        git(&["init", "-q"]);
        git(&["add", "Cargo.toml"]);
        let scanned = f.scan(Mode::Dev);
        assert!(scanned.rows[0].selectable());
        git(&["add", "target/debug/snapshot.bin"]);
        let after = f.scan(Mode::Dev);
        assert_eq!(after.rows[0].hold, Some(Hold::Tracked));
        assert!(!after.rows[0].selectable());
        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let out = execute(&scanned.rows, &f.0, mode, &Progress::default(), |_| {
                panic!("tracked file")
            });
            assert_eq!(out.failed[0].reason, SkipReason::Changed);
        }
        assert!(artifact.is_file());
        fs::write(repo.join(".git/index"), b"invalid index").unwrap();
        assert_eq!(f.scan(Mode::Dev).rows[0].hold, Some(Hold::Incomplete));
    }

    #[test]
    fn linked_worktree_checks_its_own_index_before_cleaning() {
        let f = Fixture::new();
        let repo = f.0.home.join("origin");
        let linked = f.0.root.join("linked checkout");
        f.file("origin/Cargo.toml", b"[workspace]");
        fixture_git(&repo, &["init", "-q"]);
        fixture_git(&repo, &["add", "Cargo.toml"]);
        fixture_git(
            &repo,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-qm",
                "fixture",
            ],
        );
        fixture_git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                "-q",
                linked.to_str().unwrap(),
            ],
        );
        assert!(linked.join(".git").is_file());
        let artifact = f.file("Downloads/linked checkout/target/debug/data.bin", b"test");
        let before = f.scan(Mode::Dev);
        assert_eq!(before.rows.len(), 1);
        assert!(before.rows[0].selectable());
        fixture_git(&linked, &["add", "target/debug/data.bin"]);
        assert_eq!(f.scan(Mode::Dev).rows[0].hold, Some(Hold::Tracked));
        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let out = execute(&before.rows, &f.0, mode, &Progress::default(), |_| {
                panic!("tracked file")
            });
            assert_eq!(out.failed[0].reason, SkipReason::Changed);
        }
        assert!(artifact.exists());
    }

    #[test]
    fn review_recheck_build_marker() {
        let f = Fixture::new();
        let marker = f.file(
            "Downloads/repo/Cargo.toml",
            b"[package]\nname='example'\nversion='0.1.0'",
        );
        f.file("Downloads/repo/target/debug/artifact", b"file");
        let r = f.scan(Mode::Dev);
        assert_eq!(approved_paths(&f, &r.rows).len(), 1);
        fs::rename(&marker, marker.with_extension("old")).unwrap();
        assert!(f.scan(Mode::Dev).rows.is_empty());
        assert!(
            approved_paths(&f, &r.rows).is_empty(),
            "The project marker disappeared after scanning"
        );
        fs::copy(marker.with_extension("old"), &marker).unwrap();
        assert!(approved_paths(&f, &r.rows).is_empty());
        assert_eq!(approved_paths(&f, &f.scan(Mode::Dev).rows).len(), 1);
        fs::remove_file(&marker).unwrap();
        symlink(marker.with_extension("old"), &marker).unwrap();
        assert!(f.scan(Mode::Dev).rows.is_empty());
    }

    #[test]
    fn saved_protections_match_macos_spellings_for_files_and_ancestors() {
        let mut f = Fixture::new();
        let dir = "Library/Caches/dev.tidofixture.keep";
        let name = "项目 Cafe\u{301}";
        let child = f.file(&format!("{dir}/{name}/keep.bin"), &[1; 65536]);
        f.file(&format!("{dir}/{name}-other/keep.bin"), &[2; 4096]);
        let before = f.scan(Mode::Smart);
        let row = before
            .rows
            .iter()
            .find(|r| r.path == f.0.home.join(dir))
            .unwrap();
        assert!(row.selectable());
        f.0.ignored.push(
            f.0.home
                .join("library/CACHES/dev.tidofixture.KEEP/项目 CAFÉ"),
        );
        assert!(f.0.excluded(&child));
        assert!(!f.0.blocked(&f.0.home.join(format!("{dir}/{name}-other"))));
        assert_eq!(
            verify_row(row, &f.0, &Progress::default()),
            Err(SkipReason::Protected)
        );
        let after = f.scan(Mode::Smart);
        let held = after.rows.iter().find(|r| r.path == row.path).unwrap();
        assert_eq!(held.hold, Some(Hold::Protected));
        assert!(held.bytes > 0 && held.bytes < row.bytes);

        f.file(&format!("Downloads/{name}.bin"), &[3; 8192]);
        let sibling = f.file(&format!("Downloads/{name}-other.bin"), &[3; 8192]);
        f.0.ignored.push(f.0.home.join("downloads/项目 CAFÉ.BIN"));
        assert!(f.scan(Mode::Duplicates).rows.is_empty());
        let large = f.scan(Mode::Large);
        assert_eq!(large.rows.len(), 1);
        assert_eq!(large.rows[0].path, sibling);
    }

    #[test]
    fn review_protected_child_skipped_during_measurement() {
        let mut f = Fixture::new();
        let child = f.file(
            "Library/Caches/dev.tidoprobe.tools/keep/archive",
            &[7; 65536],
        );
        f.file("Library/Caches/dev.tidoprobe.tools/tmp", b"x");
        let before = f.scan(Mode::Smart);
        f.0.ignored.push(child.parent().unwrap().to_owned());
        let after = f.scan(Mode::Smart);
        assert!(approved_paths(&f, &after.rows).is_empty());
        assert!(
            after.total() < before.total(),
            "Protected data is still included in the parent's byte count"
        );
    }

    #[test]
    fn review_nested_cache_counted_once() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        f.file(
            "go/pkg/mod/cache/download/demo/__pycache__/test.pyc",
            &[2; 65536],
        );
        let r = f.scan(Mode::Dev);
        assert_eq!(r.rows.len(), 1);
        assert_eq!(r.rows[0].kind, Kind::Package);
        assert!(
            r.total() <= f.scan(Mode::Space).total(),
            "Developer candidates count a subtree twice"
        );
    }

    #[test]
    fn review_history_ignores_its_own_writes() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        f.file("Library/Other.txt", b"nothing changed");
        for _ in 0..2 {
            history::record(&f.0, Mode::Space, &f.scan(Mode::Space)).unwrap();
        }
        let changes = history::changes(&f.0);
        assert!(
            changes.rows.iter().all(|r| r.delta == 0),
            "Only the snapshot itself changed"
        );
    }

    #[test]
    #[ignore = "Creates 100001 empty files in an isolated fixture"]
    fn review_wide_directory_retains_partial_results() {
        let f = Fixture::new();
        let dir = f.0.root.join("wide");
        fs::create_dir(&dir).unwrap();
        for i in 0..=scan::MAX_ROWS {
            fs::File::create(dir.join(i.to_string())).unwrap();
        }
        f.file("Downloads/other/sibling.bin", &[1; 4096]);
        let mut r = f.scan(Mode::Space);
        assert!(r.truncated);
        assert!(history::record(&f.0, Mode::Space, &r).is_err());
        let index = r.rows.iter().position(|item| item.path == dir).unwrap();
        assert!(r.enter(index));
        assert_eq!(r.rows.len(), scan::MAX_ROWS);
        assert!(r.back());
        let other = r
            .rows
            .iter()
            .position(|item| item.name() == "other")
            .unwrap();
        assert!(r.enter(other));
        assert_eq!(r.rows[0].name(), "sibling.bin");
        drop(r);

        // The same limit inside a cleanup candidate must prevent moving its parent.
        let cache = f.0.home.join("Library/Caches/dev.tidoprobe.wide");
        fs::create_dir_all(&cache).unwrap();
        f.file("Library/Caches/dev.tidoprobe.wide/known", b"payload");
        fs::rename(dir, cache.join("wide")).unwrap();
        let partial = f.scan(Mode::Smart);
        assert!(partial.truncated);
        assert_eq!(partial.rows.len(), 1);
        assert_eq!(partial.rows[0].hold, Some(Hold::Incomplete));
        assert!(approved_paths(&f, &partial.rows).is_empty());
    }

    #[test]
    fn generated_products_are_selectable_but_mixed_python_caches_are_locked() {
        let f = Fixture::new();
        for name in [
            "Downloads/ok/__pycache__/tool.cpython-312.pyc",
            "Downloads/mixed/__pycache__/tool.cpython-312.pyc",
            "Downloads/mixed/__pycache__/notes.txt",
            "Downloads/site/package.json",
            "Downloads/site/pnpm-lock.yaml",
            "Downloads/site/node_modules/a/package.json",
            "Downloads/site/node_modules/a/index.js",
            "Downloads/site/node_modules/a/reference.pdf",
            "Downloads/site/node_modules/.modules.yaml",
            "Library/Developer/Xcode/DerivedData/Project/Build/Products/Debug/My.app/Contents/MacOS/My",
            "Library/Developer/Xcode/DerivedData/Project/Index/records.sqlite",
        ] {
            f.file(name, b"sample");
        }
        let report = f.scan(Mode::Dev);
        assert_eq!(report.rows.len(), 4);
        let mixed = report
            .rows
            .iter()
            .find(|r| r.path.ends_with("mixed/__pycache__"))
            .unwrap();
        assert!(!mixed.selectable());
        assert_eq!(mixed.hold, Some(Hold::PossibleSource));
        let approved = approved_paths(&f, &report.rows);
        assert_eq!(approved.len(), 3);
        assert!(!approved.contains(&mixed.path));
    }

    #[test]
    fn reinstall_after_app_move_preserves_pending_related_data() {
        let f = Fixture::new();
        let id = "dev.tidoreview.returning";
        let app = f.app("Original", id);
        let prefs = f.file(
            "Library/Preferences/dev.tidoreview.returning.plist",
            b"settings",
        );
        let report = f.scan(Mode::Apps);
        assert_eq!(report.rows.len(), 2);
        let outcome = execute(
            &report.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |p| {
                assert_eq!(p, app);
                f.trash(p)?;
                f.app("NewInstall", id);
                Ok(())
            },
        );
        assert_eq!(outcome.moved, [app]);
        assert!(prefs.exists());
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].path, prefs);
        assert_eq!(outcome.failed[0].reason, SkipReason::Reinstalled);
    }

    #[test]
    fn incomplete_app_inventory_locks_related_data_but_keeps_verified_apps() {
        let f = Fixture::new();
        let app = f.app("Known", "dev.tidoreview.known");
        f.file(
            "Library/Preferences/dev.tidoreview.known.plist",
            b"settings",
        );
        symlink(
            f.0.home.join("missing"),
            f.0.home.join("Applications/Broken.app"),
        )
        .unwrap();
        let report = f.scan(Mode::Apps);
        assert!(report.inventory_incomplete);
        assert_eq!(report.rows.len(), 2);
        assert_eq!(report.rows[1].hold, Some(Hold::UnverifiedOwner));
        assert_eq!(approved_paths(&f, &report.rows), [app]);
    }

    #[test]
    fn protected_directories_are_not_opened_in_any_recursive_mode() {
        let mut f = Fixture::new();
        f.file("Downloads/hidden/copy.bin", &[1; 4096]);
        f.file("Downloads/hidden/installer.dmg", &[2; 4096]);
        f.file("Downloads/hidden/__pycache__/tool.pyc", b"compiled");
        let visible = f.file("Downloads/visible.bin", &[1; 4096]);
        f.0.ignored.push(f.0.root.join("hidden"));
        for mode in [
            Mode::Space,
            Mode::Large,
            Mode::Duplicates,
            Mode::Smart,
            Mode::Dev,
        ] {
            let report = f.scan(mode);
            assert_eq!(report.visited, 2, "{mode:?}");
            assert!(report.rows.iter().all(|r| r.path == visible));
        }
    }

    #[test]
    fn unresolved_embedded_extensions_do_not_authorize_orphan_cleanup() {
        let f = Fixture::new();
        f.app("Suite", "org.fixture.suite");
        f.file("Library/Preferences/org.fixture.service.plist", b"preserve");
        let before = f.scan(Mode::Orphans);
        assert_eq!(before.rows.len(), 1);
        assert!(before.rows[0].selectable());
        let plist = f.file(
            "Applications/Suite.app/Contents/PlugIns/Worker.appex/Contents/Info.plist",
            b"unreadable",
        );
        let incomplete = f.scan(Mode::Orphans);
        assert!(incomplete.inventory_incomplete);
        assert_eq!(incomplete.rows[0].hold, Some(Hold::UnverifiedOwner));
        assert_eq!(
            verify_row(&before.rows[0], &f.0, &Progress::default()),
            Err(SkipReason::InventoryIncomplete)
        );
        fs::write(plist, br#"<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>org.fixture.service</string></dict></plist>"#).unwrap();
        assert!(f.scan(Mode::Orphans).rows.is_empty());
        assert_eq!(
            verify_row(&before.rows[0], &f.0, &Progress::default()),
            Err(SkipReason::Reinstalled)
        );
    }

    #[test]
    fn nested_owners_and_unrecognized_products_are_never_disposable() {
        let f = Fixture::new();
        let app = f.app("Creative/Suite/Designer", "org.sample.designer");
        let protected = f.file(
            "Library/Application Support/org.sample.designer/project",
            b"mine",
        );
        assert!(f.scan(Mode::Apps).rows.iter().any(|row| row.path == app));
        assert!(
            approved_paths(&f, &f.scan(Mode::Orphans).rows)
                .iter()
                .all(|p| !protected.starts_with(p))
        );
        f.file("Downloads/team/Cargo.toml", b"[workspace]");
        f.file("Downloads/team/target/notes/client-notes.txt", b"notes");
        assert!(approved_paths(&f, &f.scan(Mode::Dev).rows).is_empty());
    }

    #[test]
    fn compiler_outputs_remain_selectable_without_swift_or_xcode_checkouts() {
        let f = Fixture::new();
        for name in [
            // Cargo target with rust-analyzer flycheck, build.rs codegen and cargo package
            "Downloads/rs/Cargo.toml",
            "Downloads/rs/target/CACHEDIR.TAG",
            "Downloads/rs/target/flycheck0/stderr",
            "Downloads/rs/target/debug/build/demo-123/out/bindings.rs",
            "Downloads/rs/target/package/demo-0.1.0/Cargo.toml",
            "Downloads/rs/target/package/demo-0.1.0/src/lib.rs",
            // Gradle build with generated Kotlin/Java and test reports
            "Downloads/gr/build.gradle.kts",
            "Downloads/gr/build/generated/source/BuildConfig.java",
            "Downloads/gr/build/reports/tests/summary.txt",
            // SwiftPM .build with checkouts git metadata
            "Downloads/sw/Package.swift",
            "Downloads/sw/.build/checkouts/dep/.git/HEAD",
            "Downloads/sw/.build/debug/Demo",
            // Xcode DerivedData with SwiftPM SourcePackages git checkouts
            "Library/Developer/Xcode/DerivedData/MyApp/SourcePackages/checkouts/pkg/.git/HEAD",
            "Library/Developer/Xcode/DerivedData/MyApp/Build/Products/Debug/MyApp.app/Contents/MacOS/MyApp",
        ] {
            f.file(name, b"generated");
        }
        // Negative cases that MUST stay locked
        for name in [
            "Downloads/bad_swift/Package.swift",
            "Downloads/bad_swift/.build/.git/HEAD",
            "Downloads/bad_rust/Cargo.toml",
            "Downloads/bad_rust/target/debug/personal.docx",
        ] {
            f.file(name, b"keep");
        }
        let report = f.scan(Mode::Dev);
        let approved = approved_paths(&f, &report.rows);
        assert!(approved.iter().any(|p| p.ends_with("rs/target")));
        assert!(approved.iter().any(|p| p.ends_with("gr/build")));
        assert!(approved.iter().any(|p| p.ends_with("sw/.build/debug")));
        assert!(
            approved
                .iter()
                .any(|p| p.ends_with("DerivedData/MyApp/Build"))
        );
        for file in [
            "Downloads/sw/.build/checkouts/dep/.git/HEAD",
            "Library/Developer/Xcode/DerivedData/MyApp/SourcePackages/checkouts/pkg/.git/HEAD",
        ] {
            let file = f.0.home.join(file);
            assert!(report.rows.iter().all(|row| !file.starts_with(&row.path)));
        }
        let derived = report
            .rows
            .iter()
            .find(|r| r.path.ends_with("DerivedData/MyApp/Build"))
            .unwrap();
        assert_eq!(derived.id, "com.apple.dt.Xcode");
        assert!(!approved.iter().any(|p| p.ends_with("bad_swift/.build")));
        assert!(!approved.iter().any(|p| p.ends_with("bad_rust/target")));
    }

    #[test]
    fn nested_app_extensions_and_input_methods_protect_orphan_data() {
        let mut f = Fixture::new();
        f.app("Host", "dev.host.app");
        f.file(
            "Applications/Host.app/Contents/PlugIns/Finder.appex/Contents/Info.plist",
            br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.host.app.finder</string></dict></plist>"#,
        );
        f.file(
            "Applications/Host.app/Contents/Library/LoginItems/Helper.app/Contents/Info.plist",
            br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.host.app.helper</string></dict></plist>"#,
        );
        f.file(
            "Library/Input Methods/DemoIM.app/Contents/Info.plist",
            br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.demo.im</string></dict></plist>"#,
        );
        f.0.owners = vec![f.0.home.join("Library/Input Methods")];
        f.file("Library/Preferences/dev.host.app.finder.plist", b"ext");
        f.file("Library/Caches/dev.host.app.helper/cache.bin", b"helper");
        f.file("Library/Preferences/dev.demo.im.plist", b"im");
        let orphan = f.file("Library/Preferences/dev.removed.orphan.plist", b"gone");

        let report = f.scan(Mode::Orphans);
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].path, orphan);
    }

    #[test]
    fn case_insensitive_dev_root_and_cache_normalize_cleanly() {
        let f = Fixture::new();
        // Create `Code` (capital C) and lowercase `yarn` cache on APFS.
        f.file(
            "Code/demo/Cargo.toml",
            b"[package]\nname='demo'\nversion='0.1.0'",
        );
        f.file("Code/demo/target/debug/out", b"bin");
        f.file("Library/Caches/yarn/pkg.tgz", b"pkg");
        let mut scope = Scope::local(f.0.home.clone(), Mode::Dev);
        scope.apps = vec![f.0.home.join("Applications")];
        scope.owners.clear();
        let report = scan::run(Mode::Dev, &scope, &Progress::default());
        assert_eq!(report.skipped, 0);
        assert!(report.rows.iter().any(|r| r.path.ends_with("demo/target")));
        assert!(report.rows.iter().any(|r| {
            r.path
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("library/caches/yarn")
        }));
    }

    #[test]
    fn batch_limit_skip_reasons_and_clean_cancel_are_enforced() {
        let f = Fixture::new();
        let app = f.app("Demo", "dev.tidoreview.demo");
        let prefs = f.file("Library/Preferences/dev.tidoreview.demo.plist", b"pref");
        let mut report = f.scan(Mode::Apps);
        assert_eq!(report.rows.len(), 2);

        // Parent failure yields TrashError on app and ParentNotMoved on related data.
        let fail = execute(
            &report.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |_| Err("Operation not permitted".into()),
        );
        assert_eq!(fail.failed.len(), 2);
        assert_eq!(
            fail.failed[0].reason,
            SkipReason::TrashError("Operation not permitted".into())
        );
        assert_eq!(fail.failed[1].path, prefs);
        assert_eq!(fail.failed[1].reason, SkipReason::ParentNotMoved);
        assert!(!fail.cancelled);

        // Cancelled cleanup sets `cancelled = true` without misreporting failures.
        let p = Progress::default();
        p.cancel();
        let cancelled = execute(&report.rows, &f.0, DeleteMode::Trash, &p, |_| {
            panic!("cancelled")
        });
        assert!(cancelled.cancelled);
        assert!(cancelled.failed.is_empty());

        // Single-batch 100 GiB guardrail blocks oversized batches cleanly.
        report.rows[0].bytes = MAX_BATCH_DELETE_BYTES + 1;
        let blocked = execute(
            &report.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |_| panic!("exceeded guardrail"),
        );
        assert_eq!(blocked.moved.len(), 0);
        assert_eq!(blocked.failed.len(), 2);
        assert_eq!(blocked.failed[0].path, app);
        assert_eq!(blocked.failed[0].reason, SkipReason::BatchLimitExceeded);
    }

    #[test]
    fn duplicates_prefer_non_copy_anchor_and_pnpm_hardlinks_both_count() {
        let f = Fixture::new();
        f.file("Downloads/Archives/2026/Hero-Banner-copy.png", &[5; 10_000]);
        let clean = f.file("Downloads/Design/Hero-Banner.png", &[5; 10_000]);
        let dup = f.scan(Mode::Duplicates);
        assert_eq!(dup.rows.len(), 2);
        assert_eq!(dup.rows[0].kind, Kind::Original);
        assert_eq!(dup.rows[0].path, clean);
        assert_eq!(dup.rows[0].group, 1);
        assert_eq!(dup.rows[1].kind, Kind::Copy);
        assert_eq!(dup.rows[1].group, 1);

        // Hardlinked pnpm node_modules across two projects should both report non-zero size.
        let store = f.file("Downloads/store/pkg.js", &[3; 8192]);
        f.file("Downloads/p1/package.json", b"{}");
        f.file("Downloads/p2/package.json", b"{}");
        f.file("Downloads/p1/package-lock.json", b"{}\n");
        fs::create_dir_all(f.0.root.join("p1/node_modules/pkg")).unwrap();
        fs::create_dir_all(f.0.root.join("p2/node_modules/pkg")).unwrap();
        f.file(
            "Downloads/p2/node_modules/.modules.yaml",
            b"storeDir: fixture\n",
        );
        fs::hard_link(&store, f.0.root.join("p1/node_modules/pkg/index.js")).unwrap();
        fs::hard_link(&store, f.0.root.join("p2/node_modules/pkg/index.js")).unwrap();
        let dev = f.scan(Mode::Dev);
        let nm: Vec<_> = dev
            .rows
            .iter()
            .filter(|r| r.name() == "node_modules")
            .collect();
        assert_eq!(nm.len(), 2);
        assert!(nm.iter().all(|r| r.bytes > 0));
    }

    #[test]
    fn history_normalizes_ignored_order_and_folder_guard_and_mpkg_bundle() {
        let mut f = Fixture::new();
        f.file("Downloads/item.bin", &[1; 4096]);
        let a = f.0.home.join("keep-a");
        let b = f.0.home.join("keep-b");
        f.0.ignored = vec![a.clone(), b.clone()];
        history::record(&f.0, Mode::Space, &f.scan(Mode::Space)).unwrap();
        f.file("Downloads/item2.bin", &[2; 8192]);
        f.0.ignored = vec![b, a];
        history::record(&f.0, Mode::Space, &f.scan(Mode::Space)).unwrap();
        let changes = history::changes(&f.0);
        assert!(!changes.baseline);
        assert!(
            changes
                .rows
                .iter()
                .any(|r| r.name() == "item2.bin" && r.delta > 0)
        );

        // Folder eligibility blocks ~/Library and /System but allows project Library subdirs.
        assert!(!scan::folder_supported(
            &f.0,
            Mode::Large,
            &f.0.home.join("Library")
        ));
        assert!(!scan::folder_supported(
            &f.0,
            Mode::Dev,
            Path::new("/System")
        ));
        let proj_lib = f.0.home.join("code/Game/Library");
        assert!(scan::folder_supported(&f.0, Mode::Large, &proj_lib));

        // Directory-style .mpkg installer bundle is detected in Smart Clean.
        f.file("Downloads/Suite.mpkg/Contents/distribution.dist", b"<xml/>");
        let smart = f.scan(Mode::Smart);
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.kind == Kind::Installer && r.name() == "Suite.mpkg")
        );
    }

    #[test]
    fn depth_limit_truncates_deeply_nested_directories() {
        let f = Fixture::new();
        let mut cur = f.0.root.clone();
        for i in 0..165 {
            cur.push(format!("d{i}"));
            fs::create_dir(&cur).unwrap();
        }
        fs::write(cur.join("leaf.bin"), b"deep").unwrap();
        let report = f.scan(Mode::Space);
        assert!(report.truncated);
        assert!(report.skipped > 0);
        assert_eq!(
            history::record(&f.0, Mode::Space, &report),
            Err(SnapshotNotice::LimitReached)
        );
    }

    #[test]
    fn smart_covers_installed_apps_browsers_extended_logs_xip_and_unifies_dev_caches() {
        let f = Fixture::new();
        f.app("Notion", "notion.id");
        f.file("Library/Caches/Notion/index.db", b"cache");
        f.file("Library/Caches/Arc/cache.bin", b"arc");
        f.file("Library/Caches/Microsoft Edge/Default/data", b"edge");
        f.file("Library/Caches/Google/Chrome Canary/Cache/obj", b"canary");
        // System caches without `com.apple.` prefix must stay untouched.
        f.file("Library/Caches/CloudKit/db", b"sys");
        f.file("Library/Caches/GeoServices/tiles", b"sys");
        // Developer package caches are now unified inside Mode::Smart (and never duplicated).
        f.file("Library/Caches/cargo-build/target.o", b"dev");
        f.file("Library/Caches/Homebrew/bottle.tar.gz", b"dev");

        let old_time = SystemTime::now() - Duration::from_secs(9 * 86400);
        for rel in [
            "Library/Logs/App/trace.LOG.12.gz",
            "Library/Logs/DiagnosticReports/app.ips.synced",
            "Library/Logs/DiagnosticReports/freeze.hang",
        ] {
            let p = f.file(rel, b"old-log");
            fs::File::open(&p).unwrap().set_modified(old_time).unwrap();
        }
        f.file("Downloads/Xcode_16.xip", b"installer");

        let smart = f.scan(Mode::Smart);
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.kind == Kind::Cache && r.name() == "Notion" && r.id == "notion.id")
        );
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.kind == Kind::Cache && r.name() == "Arc")
        );
        assert!(smart.rows.iter().any(|r| {
            r.kind == Kind::Cache && r.name() == "Microsoft Edge" && r.id == "com.microsoft.edgemac"
        }));
        assert!(smart.rows.iter().any(|r| {
            r.kind == Kind::Cache
                && r.name() == "Chrome Canary"
                && r.id == "com.google.Chrome.canary"
        }));
        assert!(
            smart
                .rows
                .iter()
                .all(|r| !matches!(r.name().as_str(), "CloudKit" | "GeoServices"))
        );
        let cargo_rows: Vec<_> = smart
            .rows
            .iter()
            .filter(|r| r.name() == "cargo-build")
            .collect();
        assert_eq!(cargo_rows.len(), 1);
        assert_eq!(cargo_rows[0].kind, Kind::Package);
        assert_eq!(
            SmartCategory::classify(cargo_rows[0]),
            SmartCategory::DevCache
        );
        assert_eq!(cargo_rows[0].safety_tier(), SafetyTier::ReviewRequired);
        assert_eq!(
            smart.rows.iter().filter(|r| r.name() == "Homebrew").count(),
            1
        );
        assert_eq!(smart.rows.iter().filter(|r| r.kind == Kind::Log).count(), 3);
        let xip = smart
            .rows
            .iter()
            .find(|r| r.kind == Kind::Installer && r.name() == "Xcode_16.xip")
            .unwrap();
        assert_eq!(xip.safety_tier(), SafetyTier::ReviewRequired);
    }

    #[test]
    fn smart_accuracy_shipit_browser_profiles_electron_modern_leaves_and_containers() {
        let f = Fixture::new();
        // 1. ShipIt updater cache strips `.ShipIt` so running-app check matches host bundle ID.
        f.file(
            "Library/Caches/com.anthropic.claudefordesktop.ShipIt/update.zip",
            b"upd",
        );
        f.file("Library/Caches/claude-cli-nodejs/cache.json", b"cli");
        f.file("Library/Caches/Codex/index.bin", b"codex");

        // 2. Chromium browser root & profile cache leaves ONLY; user data untouched.
        f.file(
            "Library/Application Support/Google/Chrome/GrShaderCache/gpu.bin",
            b"shader",
        );
        f.file(
            "Library/Application Support/Google/Chrome/GPUPersistentCache/p.bin",
            b"gpu",
        );
        f.file(
            "Library/Application Support/Google/Chrome/Default/Code Cache/js.bin",
            b"cc",
        );
        f.file(
            "Library/Application Support/Google/Chrome/Profile 1/Service Worker/CacheStorage/c",
            b"sw",
        );
        f.file(
            "Library/Application Support/Google/Chrome/Profile 1/Service Worker/ScriptCache/c",
            b"worker",
        );
        f.file(
            "Library/Application Support/Google/Chrome/Default/Cookies",
            b"secret-cookie",
        );
        f.file(
            "Library/Application Support/Google/Chrome/Default/Login Data",
            b"secret-pw",
        );
        f.file(
            "Library/Application Support/Google/Chrome/Default/Bookmarks",
            b"bm",
        );
        f.file(
            "Library/Application Support/Google/Chrome/Default/Local Storage/leveldb/001",
            b"ls",
        );

        // 3. Modern Electron leaf caches; Crashpad settings untouched.
        f.file(
            "Library/Application Support/Claude/Cache.noindex/blob",
            b"idx",
        );
        f.file(
            "Library/Application Support/Claude/GraphiteDawnCache/g",
            b"gd",
        );
        f.file(
            "Library/Application Support/Claude/CachedData/cd.bin",
            b"cd",
        );
        f.file(
            "Library/Application Support/Claude/Crashpad/completed/dump.dmp",
            b"dmp",
        );
        f.file(
            "Library/Application Support/Claude/Crashpad/settings.dat",
            b"cfg",
        );

        // 4. Third-party sandboxed container cache; Apple & WeChat containers protected.
        f.file(
            "Library/Containers/com.example.tool/Data/Library/Caches/com.example.tool/a.bin",
            b"ok",
        );
        f.file(
            "Library/Containers/com.apple.Safari/Data/Library/Caches/com.apple.Safari/a.bin",
            b"sys",
        );
        f.file(
            "Library/Containers/com.tencent.xinWeChat/Data/Library/Caches/com.tencent.xinWeChat/a.bin",
            b"chat",
        );

        let smart = f.scan(Mode::Smart);

        let shipit = smart
            .rows
            .iter()
            .find(|r| r.name() == "com.anthropic.claudefordesktop.ShipIt")
            .expect("ShipIt cache should be found");
        assert_eq!(shipit.id, "com.anthropic.claudefordesktop");
        assert_eq!(SmartCategory::classify(shipit), SmartCategory::Ai);

        let cli = smart
            .rows
            .iter()
            .find(|r| r.name() == "claude-cli-nodejs")
            .expect("AI CLI cache should be found");
        assert_eq!(SmartCategory::classify(cli), SmartCategory::Ai);

        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.path.ends_with("Google/Chrome/GrShaderCache"))
        );
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.path.ends_with("Google/Chrome/GPUPersistentCache"))
        );
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.path.ends_with("Google/Chrome/Default/Code Cache"))
        );
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.path.ends_with("Profile 1/Service Worker/CacheStorage"))
        );
        let service_cache = smart
            .rows
            .iter()
            .find(|r| r.path.ends_with("Profile 1/Service Worker/CacheStorage"))
            .unwrap();
        assert_eq!(service_cache.safety_tier(), SafetyTier::ReviewRequired);
        assert!(
            smart
                .rows
                .iter()
                .all(|r| !r.path.ends_with("Service Worker/ScriptCache"))
        );
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.path.ends_with("Claude/Cache.noindex"))
        );
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.path.ends_with("Claude/GraphiteDawnCache"))
        );
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.path.ends_with("Claude/CachedData"))
        );
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.path.ends_with("Claude/Crashpad/completed"))
        );
        assert!(smart.rows.iter().any(|r| {
            r.path
                .ends_with("com.example.tool/Data/Library/Caches/com.example.tool")
        }));

        // Protected user data, Apple containers, and chat containers must NEVER appear.
        for forbidden in [
            "Cookies",
            "Login Data",
            "Bookmarks",
            "Local Storage",
            "settings.dat",
            "com.apple.Safari",
            "com.tencent.xinWeChat",
        ] {
            assert!(
                smart
                    .rows
                    .iter()
                    .all(|r| !r.path.to_string_lossy().contains(forbidden)),
                "forbidden path appeared in Smart scan: {forbidden}"
            );
        }
        assert!(smart.rows.iter().all(|r| match r.kind {
            Kind::Cache if r.path.ends_with("Service Worker/CacheStorage") => {
                r.safety_tier() == SafetyTier::ReviewRequired
            }
            Kind::Cache => r.safety_tier() == SafetyTier::SafeCache,
            Kind::Package => r.safety_tier() == SafetyTier::ReviewRequired,
            _ => false,
        }));
    }

    #[test]
    fn dev_walk_prunes_jetbrains_and_poetry_virtualenvs_but_scans_poetry_caches() {
        let mut f = Fixture::new();
        let caches = f.0.home.join("Library/Caches");
        f.0.root = caches.clone();
        f.file(
            "Library/Caches/JetBrains/IdeaIC2024.3/system/index/file",
            b"index",
        );
        f.file(
            "Library/Caches/pypoetry/virtualenvs/app-py3.13/bin/python",
            b"live interpreter",
        );
        f.file(
            "Library/Caches/pypoetry/artifacts/hash/archive",
            b"artifact",
        );
        f.file(
            "Library/Caches/pypoetry/cache/repository/metadata",
            b"metadata",
        );

        let report = f.scan(Mode::Dev);
        assert!(
            report.rows.iter().any(|row| {
                row.path.ends_with("pypoetry/artifacts") && row.kind == Kind::Package
            })
        );
        assert!(
            report
                .rows
                .iter()
                .any(|row| { row.path.ends_with("pypoetry/cache") && row.kind == Kind::Package })
        );
        assert!(report.rows.iter().all(|row| {
            !row.path.to_string_lossy().contains("/JetBrains/")
                && !row
                    .path
                    .to_string_lossy()
                    .contains("/pypoetry/virtualenvs/")
        }));
        assert!(
            report
                .rows
                .iter()
                .all(|row| row.safety_tier() == SafetyTier::ReviewRequired)
        );
    }

    #[test]
    fn smart_sweeps_electron_leaf_caches_and_classifies_mole_categories() {
        let f = Fixture::new();
        f.file("Library/Application Support/Cursor/GPUCache/data_0", b"gpu");
        f.file(
            "Library/Application Support/Cursor/User/settings.json",
            b"{}",
        );
        f.file("Library/Application Support/Notion/Code Cache/js", b"code");
        f.file("Library/Caches/Arc/cache.bin", b"arc");

        let smart = f.scan(Mode::Smart);
        let cursor_gpu = smart
            .rows
            .iter()
            .find(|r| r.path.ends_with("Cursor/GPUCache"))
            .expect("Cursor GPUCache should be discovered");
        assert_eq!(SmartCategory::classify(cursor_gpu), SmartCategory::Ai);

        let notion_code = smart
            .rows
            .iter()
            .find(|r| r.path.ends_with("Notion/Code Cache"))
            .expect("Notion Code Cache should be discovered");
        assert_eq!(
            SmartCategory::classify(notion_code),
            SmartCategory::AppCache
        );

        let arc = smart
            .rows
            .iter()
            .find(|r| r.name() == "Arc")
            .expect("Arc cache should be discovered");
        assert_eq!(SmartCategory::classify(arc), SmartCategory::Browser);

        // User settings must never be listed or deleted.
        assert!(
            smart
                .rows
                .iter()
                .all(|r| !r.path.ends_with("settings.json") && !r.path.ends_with("Cursor/User"))
        );
        let out = execute(
            &smart.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |p| f.trash(p),
        );
        assert_eq!(out.moved.len(), 3);
        assert!(
            f.0.home
                .join("Library/Application Support/Cursor/User/settings.json")
                .exists()
        );
    }

    #[test]
    fn orphans_ignore_helper_and_updater_caches_of_installed_apps() {
        let f = Fixture::new();
        f.file("Library/Caches/com.example.editor.ShipIt/update.zip", b"u");
        f.file("Library/Preferences/com.example.editor.Helper.plist", b"p");
        let before = f.scan(Mode::Orphans);
        assert_eq!(before.rows.len(), 2);
        assert!(before.rows.iter().all(Row::selectable));
        f.app("Editor", "com.example.editor");
        for row in &before.rows {
            assert_eq!(
                verify_row(row, &f.0, &Progress::default()),
                Err(SkipReason::Reinstalled)
            );
        }
        let orphans = f.scan(Mode::Orphans);
        assert!(
            orphans.rows.is_empty(),
            "installed app updater/helper data was flagged as orphan: {:?}",
            orphans.rows
        );
    }

    #[test]
    fn dev_discovers_modern_build_outputs_and_expanded_caches_with_source_protection() {
        let f = Fixture::new();
        f.file("Downloads/web/package.json", b"{}");
        f.file("Downloads/web/.nuxt/dist/server.mjs", b"gen");
        f.file("Downloads/web/.svelte-kit/output/app.js", b"gen");
        f.file("Downloads/py/pyproject.toml", b"[project]");
        f.file("Downloads/py/.ruff_cache/0.8/cache", b"gen");
        f.file("Downloads/ios/Podfile", b"platform :ios");
        f.file("Downloads/ios/Pods/AFNetworking/lib.a", b"gen");
        f.file("Downloads/ios/Pods/secret.pdf", b"user-doc");
        f.file(".cache/uv/wheels/pkg.whl", b"wheel");

        let report = f.scan(Mode::Dev);
        assert_eq!(report.rows.len(), 5);
        let pods = report.rows.iter().find(|r| r.name() == "Pods").unwrap();
        assert_eq!(pods.hold, Some(Hold::PossibleSource));
        assert!(!pods.selectable());
        for name in [".nuxt", ".svelte-kit", ".ruff_cache", "uv"] {
            let row = report.rows.iter().find(|r| r.name() == name).unwrap();
            assert!(row.selectable(), "{name} should be selectable");
        }
    }

    #[test]
    fn social_covers_wecom_line_teams_signal_read_only() {
        let f = Fixture::new();
        f.file("Library/Containers/com.tencent.WeWorkMac/Data/db", b"1");
        f.file("Library/Containers/jp.naver.line.mac/Data/db", b"2");
        f.file("Library/Containers/com.microsoft.teams2/Data/db", b"3");
        f.file("Library/Application Support/Signal/sql/db.sqlite", b"4");
        let report = f.scan(Mode::Social);
        assert_eq!(report.rows.len(), 4);
        assert!(
            report
                .rows
                .iter()
                .all(|r| r.kind == Kind::Social && !eligible(r, &f.0, &Progress::default()))
        );
    }

    #[test]
    fn smart_unifies_dev_builds_and_caches_in_one_scan() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        f.file("Library/Caches/dev.example.cache/a", b"cache");
        f.file("code/demo/Cargo.toml", b"[package]\nname = \"demo\"\n");
        f.file("code/demo/target/debug/app.o", b"object");
        let report = f.scan(Mode::Smart);
        assert_eq!(report.rows.len(), 2);
        let cache = report.rows.iter().find(|r| r.kind == Kind::Cache).unwrap();
        assert_eq!(cache.safety_tier(), SafetyTier::SafeCache);
        let build = report.rows.iter().find(|r| r.kind == Kind::Build).unwrap();
        assert_eq!(SmartCategory::classify(build), SmartCategory::DevCache);
        assert_eq!(build.safety_tier(), SafetyTier::ReviewRequired);
        let out = execute(
            &report.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |p| f.trash(p),
        );
        assert_eq!(out.moved.len(), 2);
    }

    #[test]
    fn cleanup_execute_reports_accurate_progress_and_bytes() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        f.file("Library/Caches/dev.example.one/a", b"hello-world");
        f.file("Library/Caches/dev.example.two/b", b"second-cache-payload");
        let report = f.scan(Mode::Smart);
        assert_eq!(report.rows.len(), 2);
        let expected_bytes: u64 = report.rows.iter().map(|r| r.bytes).sum();
        let prog = Progress::default();
        let out = execute(&report.rows, &f.0, DeleteMode::Trash, &prog, |p| f.trash(p));
        assert_eq!(out.moved.len(), 2);
        assert_eq!(prog.total.load(Relaxed), 2);
        assert_eq!(prog.checked.load(Relaxed), 2);
        assert_eq!(prog.bytes_total.load(Relaxed), expected_bytes);
        assert_eq!(prog.bytes_done.load(Relaxed), out.bytes);
        assert_eq!(prog.fraction(), Some(1.0));
        assert!(!prog.detail(crate::core::i18n::Lang::Zh).is_empty());
        assert!(!prog.detail(crate::core::i18n::Lang::En).is_empty());
    }

    #[test]
    fn permanent_delete_mode_removes_verified_fixtures_and_tracks_progress() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        let a = f.file("Library/Caches/dev.example.perm/a", b"permanent-payload-1");
        let b = f.file("Library/Caches/dev.example.perm2/b", b"permanent-payload-2");
        let report = f.scan(Mode::Smart);
        assert_eq!(report.rows.len(), 2);
        let expected_bytes: u64 = report.rows.iter().map(|r| r.bytes).sum();

        let prog = Progress::default();
        let out = apply_with_mode(&report.rows, &f.0, DeleteMode::Permanent, &prog);
        assert_eq!(out.mode, DeleteMode::Permanent);
        assert_eq!(out.moved.len(), 2);
        assert!(out.failed.is_empty());
        assert!(!a.exists());
        assert!(!b.exists());
        assert_eq!(prog.bytes_done.load(Relaxed), expected_bytes);
        assert_eq!(prog.fraction(), Some(1.0));
    }

    #[test]
    fn malformed_protection_preference_fails_closed_for_existing_rows() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        let target = f.file("Library/Caches/dev.example.keep/a", b"keep this cache");
        let report = f.scan(Mode::Smart);
        assert_eq!(report.rows.len(), 1);

        // The UI substitutes `/` when the saved protected-path JSON is corrupt.
        f.0.ignored = vec![PathBuf::from("/")];
        let out = execute(
            &report.rows,
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |_| panic!("a fail-closed protection list must block the operation"),
        );
        assert!(out.moved.is_empty());
        assert_eq!(out.failed[0].reason, SkipReason::Protected);
        assert!(target.exists());
    }

    #[test]
    fn node_modules_requires_an_install_record_and_rechecks_it_before_cleanup() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        f.file(
            "Downloads/site/package.json",
            b"{\"dependencies\":{\"fixture\":\"*\"}}\n",
        );
        let lockfile = f.file("Downloads/site/pnpm-lock.yaml", b"lockfileVersion: '9'\n");
        f.file(
            "Downloads/site/node_modules/fixture/index.js",
            b"module.exports = 1;\n",
        );
        f.file(
            "Downloads/site/node_modules/.modules.yaml",
            b"storeDir: fixture\n",
        );
        f.file("Downloads/untracked/package.json", b"{}\n");
        f.file("Downloads/untracked/node_modules/handmade.js", b"keep me\n");

        let report = f.scan(Mode::Dev);
        let node_modules = report
            .rows
            .iter()
            .find(|row| row.path.ends_with("site/node_modules"))
            .expect("installed dependency tree should be visible");
        assert!(
            report
                .rows
                .iter()
                .all(|row| !row.path.ends_with("untracked/node_modules"))
        );
        assert!(eligible(node_modules, &f.0, &Progress::default()));

        fs::remove_file(lockfile).unwrap();
        assert_eq!(
            verify_row(node_modules, &f.0, &Progress::default()),
            Err(SkipReason::Changed)
        );
    }

    #[test]
    fn saved_state_child_changes_invalidate_the_related_data_row() {
        let f = Fixture::new();
        f.app("Fixture", "dev.fixture.savedstate");
        let child = f.file(
            "Library/Saved Application State/dev.fixture.savedstate.savedState/window.data",
            b"old window state",
        );
        let report = f.scan(Mode::Apps);
        let saved = report
            .rows
            .iter()
            .find(|row| {
                row.kind == Kind::Related && row.path.to_string_lossy().ends_with(".savedState")
            })
            .unwrap_or_else(|| {
                panic!(
                    "saved application state should be linked to its app, rows were {:?}",
                    report
                        .rows
                        .iter()
                        .map(|row| (&row.path, row.kind, row.hold))
                        .collect::<Vec<_>>()
                )
            });

        fs::write(child, b"new window state with a different size").unwrap();
        assert_eq!(
            verify_row(saved, &f.0, &Progress::default()),
            Err(SkipReason::Changed)
        );
    }

    #[test]
    fn failed_partial_permanent_delete_invalidates_the_old_scan_result() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        let first = f.file("Library/Caches/dev.example.partial/first", b"first");
        let second = f.file("Library/Caches/dev.example.partial/second", b"second");
        let report = f.scan(Mode::Smart);
        let row = report
            .rows
            .first()
            .expect("fixture cache should be scanned");

        let out = execute(
            std::slice::from_ref(row),
            &f.0,
            DeleteMode::Permanent,
            &Progress::default(),
            |_| {
                fs::remove_file(&first).unwrap();
                Err("fixture partial delete".into())
            },
        );
        assert_eq!(out.failed.len(), 1);
        assert!(out.rescan_required);
        assert!(!first.exists());
        assert!(second.exists());
    }

    #[test]
    fn app_started_during_verification_is_caught_before_the_operation() {
        let mut f = Fixture::new();
        f.0.root = f.0.home.clone();
        let target = f.file("Library/Caches/dev.example.race/cache", b"cache");
        let report = f.scan(Mode::Smart);
        let row = report
            .rows
            .first()
            .expect("fixture cache should be scanned");
        let mut running_checks = 0;

        let out = execute_with_running(
            std::slice::from_ref(row),
            &f.0,
            DeleteMode::Trash,
            &Progress::default(),
            |_| panic!("a newly running app must block the operation"),
            |_| {
                running_checks += 1;
                running_checks == 2
            },
        );
        assert_eq!(running_checks, 2);
        assert_eq!(out.failed.len(), 1);
        assert_eq!(
            out.failed[0].reason,
            SkipReason::RunningApp("dev.example.race".into())
        );
        assert!(target.exists());
    }
}
