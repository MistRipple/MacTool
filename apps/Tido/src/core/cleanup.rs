//! Only scan-issued rows can be moved. A saved report or history is never an action list.
use super::*;
use crate::platform;
use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;

pub const MAX_BATCH_DELETE_BYTES: u64 = 100 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    RunningApp(String),
    MountedImage,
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

pub fn verify_row(row: &Row, scope: &scan::Scope, prog: &Progress) -> Result<(), SkipReason> {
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
    if !exact(p)
        || !row.selectable()
        || matches!(
            row.kind,
            Kind::Original | Kind::File | Kind::Folder | Kind::Social | Kind::Change
        )
        || p == &scope.home
        || p.parent().is_none()
    {
        return Err(SkipReason::Changed);
    }
    let unchanged = |m: &fs::Metadata| {
        !m.is_symlink()
            && !scan::cloud(m)
            && (!m.is_file() || m.nlink() == 1)
            && Stamp::new(m) == *stamp
    };
    let Ok(meta) = p.symlink_metadata() else {
        return Err(SkipReason::Changed);
    };
    if !unchanged(&meta) {
        return Err(SkipReason::Changed);
    }
    if row.kind == Kind::Copy {
        let Some((other, s)) = row.keeper.as_deref() else {
            return Err(SkipReason::KeeperChanged);
        };
        if scope.blocked(other) {
            return Err(SkipReason::Protected);
        }
        let keeper_ok = || {
            exact(other)
                && other
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.nlink() == 1 && Stamp::new(&m) == *s)
        };
        if !keeper_ok() {
            return Err(SkipReason::KeeperChanged);
        }
        let check_prog = prog.child_budget();
        let same = duplicates::identical(p, stamp, other, s, &check_prog).unwrap_or(false);
        if !same || prog.stop() || !keeper_ok() {
            return Err(SkipReason::KeeperChanged);
        }
        if !p.symlink_metadata().is_ok_and(|m| unchanged(&m)) || !exact(p) {
            return Err(SkipReason::Changed);
        }
        return Ok(());
    }
    if row.kind == Kind::Installer
        && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dmg"))
        && platform::mounted_disk_images().contains(p)
    {
        return Err(SkipReason::MountedImage);
    }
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
    if measure.suspicious
        || Some(measure.fingerprint) != row.tree
        || report.skipped != 0
        || report.truncated
    {
        return Err(SkipReason::Changed);
    }
    // Re-discover ownership for each item, including after a successful app move.
    // Another installation may have appeared while reviewing or processing earlier rows.
    if matches!(row.kind, Kind::Related | Kind::Orphan) {
        let inv_prog = prog.child_budget();
        let Some(apps) = scan::installed_counts(scope, &inv_prog) else {
            return Err(SkipReason::InventoryIncomplete);
        };
        if apps.contains_key(&row.id.to_ascii_lowercase()) {
            return Err(SkipReason::Reinstalled);
        }
    }
    if !prog.stop() && exact(p) && p.symlink_metadata().is_ok_and(|m| unchanged(&m)) {
        Ok(())
    } else {
        Err(SkipReason::Changed)
    }
}

pub fn eligible(row: &Row, scope: &scan::Scope, prog: &Progress) -> bool {
    verify_row(row, scope, prog).is_ok()
}

#[derive(Default)]
pub struct Outcome {
    pub moved: Vec<PathBuf>,
    pub failed: Vec<Failure>,
    pub bytes: u64,
    pub cancelled: bool,
}
pub fn apply(rows: &[Row], scope: &scan::Scope, prog: &Progress) -> Outcome {
    execute(rows, scope, prog, platform::trash)
}
fn execute(
    rows: &[Row],
    scope: &scan::Scope,
    prog: &Progress,
    mut trash: impl FnMut(&Path) -> Result<(), String>,
) -> Outcome {
    let mut result = Outcome::default();
    let planned_bytes = rows
        .iter()
        .fold(0u64, |acc, row| acc.saturating_add(row.bytes));
    if planned_bytes > MAX_BATCH_DELETE_BYTES {
        result.failed = rows
            .iter()
            .map(|row| Failure {
                path: row.path.clone(),
                reason: SkipReason::BatchLimitExceeded,
            })
            .collect();
        return result;
    }
    let mut apps = HashSet::new();
    prog.total.store(rows.len() as u64, Relaxed);
    for row in rows {
        if prog.stop() {
            result.cancelled = true;
            break;
        }
        if row.kind == Kind::Related && !apps.contains(&row.id) {
            result.failed.push(Failure {
                path: row.path.clone(),
                reason: SkipReason::ParentNotMoved,
            });
            prog.checked.fetch_add(1, Relaxed);
            continue;
        }
        if platform::running(&row.id) {
            result.failed.push(Failure {
                path: row.path.clone(),
                reason: SkipReason::RunningApp(row.id.clone()),
            });
            prog.checked.fetch_add(1, Relaxed);
            continue;
        }
        match verify_row(row, scope, prog) {
            Ok(()) if prog.stop() => {
                result.cancelled = true;
                break;
            }
            Ok(()) => match trash(&row.path) {
                Ok(()) => {
                    if row.kind == Kind::App {
                        apps.insert(row.id.clone());
                    }
                    result.moved.push(row.path.clone());
                    result.bytes = result.bytes.saturating_add(row.bytes);
                }
                Err(err) => result.failed.push(Failure {
                    path: row.path.clone(),
                    reason: SkipReason::TrashError(err),
                }),
            },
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
        let result = execute(&report.rows, &f.0, &Progress::default(), |p| f.trash(p));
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
        let o = execute(&r.rows, &f.0, &Progress::default(), |_| {
            panic!("lost keeper")
        });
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
        ] {
            f.file(&format!("Downloads/{name}"), b"test");
        }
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
        assert_eq!(report.rows.len(), 3);
        assert_eq!(report.rows[0].path, app);
        let remnants = f.scan(Mode::Orphans);
        assert_eq!(remnants.rows.len(), 1);
        assert_eq!(remnants.rows[0].path, beta);
        let fail = execute(&report.rows, &f.0, &Progress::default(), |p| {
            assert_eq!(p, app);
            Err("denied".into())
        });
        assert_eq!(fail.failed.len(), 3);
        let ok = execute(&report.rows, &f.0, &Progress::default(), |p| f.trash(p));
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
        execute(&f.scan(Mode::Smart).rows, &f.0, &p, |_| panic!("cancelled"));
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
        let result = execute(&rows, &f.0, &Progress::default(), |_| {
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
        execute(rows, &f.0, &Progress::default(), |path| {
            assert!(path.starts_with(&f.0.home));
            calls.push(path.to_path_buf());
            Ok(())
        });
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
        execute(&r.rows, &f.0, &Progress::default(), |p| {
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
        });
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
            "Downloads/site/node_modules/a/package.json",
            "Downloads/site/node_modules/a/index.js",
            "Downloads/site/node_modules/a/reference.pdf",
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
        let outcome = execute(&report.rows, &f.0, &Progress::default(), |p| {
            assert_eq!(p, app);
            f.trash(p)?;
            f.app("NewInstall", id);
            Ok(())
        });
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
    fn real_world_cargo_gradle_swiftpm_and_derived_data_are_selectable() {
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
        assert!(approved.iter().any(|p| p.ends_with("sw/.build")));
        assert!(approved.iter().any(|p| p.ends_with("Xcode/DerivedData")));
        let derived = report
            .rows
            .iter()
            .find(|r| r.path.ends_with("Xcode/DerivedData"))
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
        let fail = execute(&report.rows, &f.0, &Progress::default(), |_| {
            Err("Operation not permitted".into())
        });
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
        let cancelled = execute(&report.rows, &f.0, &p, |_| panic!("cancelled"));
        assert!(cancelled.cancelled);
        assert!(cancelled.failed.is_empty());

        // Single-batch 100 GiB guardrail blocks oversized batches cleanly.
        report.rows[0].bytes = MAX_BATCH_DELETE_BYTES + 1;
        let blocked = execute(&report.rows, &f.0, &Progress::default(), |_| {
            panic!("exceeded guardrail")
        });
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
        fs::create_dir_all(f.0.root.join("p1/node_modules/pkg")).unwrap();
        fs::create_dir_all(f.0.root.join("p2/node_modules/pkg")).unwrap();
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
    fn smart_covers_installed_apps_browsers_extended_logs_xip_and_protects_system_and_dev_caches() {
        let f = Fixture::new();
        f.app("Notion", "notion.id");
        f.file("Library/Caches/Notion/index.db", b"cache");
        f.file("Library/Caches/Arc/cache.bin", b"arc");
        f.file("Library/Caches/Microsoft Edge/Default/data", b"edge");
        f.file("Library/Caches/Google/Chrome Canary/Cache/obj", b"canary");
        // System caches without `com.apple.` prefix must stay untouched.
        f.file("Library/Caches/CloudKit/db", b"sys");
        f.file("Library/Caches/GeoServices/tiles", b"sys");
        // Developer caches belong to Mode::Dev, not Mode::Smart.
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
        assert!(smart.rows.iter().all(|r| !matches!(
            r.name().as_str(),
            "CloudKit" | "GeoServices" | "cargo-build" | "Homebrew"
        )));
        assert_eq!(smart.rows.iter().filter(|r| r.kind == Kind::Log).count(), 3);
        assert!(
            smart
                .rows
                .iter()
                .any(|r| r.kind == Kind::Installer && r.name() == "Xcode_16.xip")
        );

        let dev = f.scan(Mode::Dev);
        assert!(
            dev.rows
                .iter()
                .any(|r| r.kind == Kind::Package && r.name() == "cargo-build")
        );
        assert!(
            dev.rows
                .iter()
                .any(|r| r.kind == Kind::Package && r.name() == "Homebrew")
        );
    }

    #[test]
    fn orphans_ignore_helper_and_updater_caches_of_installed_apps() {
        let f = Fixture::new();
        f.app("Editor", "com.example.editor");
        f.file("Library/Caches/com.example.editor.ShipIt/update.zip", b"u");
        f.file("Library/Preferences/com.example.editor.Helper.plist", b"p");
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
}
