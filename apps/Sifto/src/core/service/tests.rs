use super::volumes::{access_expanded, same_topology};
use super::*;
use crate::core::model::{FLAG_IS_HIDDEN, FLAG_IS_SYMLINK, FileId, FileTarget};
use std::{fs, os::unix::fs::symlink, path::Path};

#[test]
fn permission_gaps_do_not_force_repeated_rebuilds() {
    use super::super::snapshot::{ROOT_PARENT, SnapshotBuilder};
    let dir = tempfile::tempdir().unwrap();
    for access in [false, true] {
        let meta = VolumeMeta {
            uuid: "permission-test".into(),
            name: "sample".into(),
            mount_point: "/".into(),
            online: true,
            removable: false,
            last_event_id: 4,
            indexed_at: 12,
            node_count: 1,
            skipped_permission_dirs: 959,
        };
        let mut b = SnapshotBuilder::new(meta, std::env::temp_dir());
        b.scanned_with_full_access = access;
        b.push(
            Default::default(),
            ROOT_PARENT,
            "a.txt",
            false,
            false,
            false,
            false,
            12,
            34,
            false,
        )
        .unwrap();
        let mut index = IndexEngine::new();
        let v = index.replace_volume_snapshot(b.build_in_memory().unwrap(), true);
        assert!(!access_expanded(v, false));
        assert_eq!(access_expanded(v, true), !access);
        index.compact_volume(0, dir.path()).unwrap();
        let v = &index.volumes[0];
        let snapshot =
            VolumeSnapshot::open_mmap(&snapshot_path_for_uuid(dir.path(), &v.meta.uuid)).unwrap();
        assert_eq!(snapshot.meta.skipped_permission_dirs, 959);
        assert_eq!(snapshot.scanned_with_full_access, access);
        assert_eq!(access_expanded(v, true), !access);
    }
}

fn scan(root: &Path, out: &Path) -> IndexEngine {
    let vol = MountedVolume {
        uuid: "TEST".into(),
        name: "Disk".into(),
        mount_point: root.into(),
        removable: true,
    };
    let snapshot =
        scan_volume_to_snapshot(&vol, out, &[], true, false, &AtomicBool::new(false), |_| {})
            .unwrap();
    let mut index = IndexEngine::new();
    index.replace_volume_snapshot(snapshot, true);
    index
}
fn paths(e: &IndexEngine) -> BTreeSet<PathBuf> {
    let v = &e.volumes[0];
    let n = v.base.as_ref().unwrap().len();
    (0..n + v.delta.len())
        .map(|i| {
            if i < n {
                i as u32
            } else {
                super::super::index::make_delta_id(i - n)
            }
        })
        .filter(|&i| v.live(i))
        .map(|i| v.reconstruct_path(i))
        .collect()
}
#[test]
fn batches_include_all_directories_and_replay_the_persisted_event() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("disk");
    let out = tmp.path().join("snapshots");
    let dirs: Vec<_> = (0..200).map(|i| root.join(format!("d{i}"))).collect();
    for p in &dirs {
        fs::create_dir_all(p).unwrap();
    }
    let mut index = scan(&root, &out);
    let start = replay_from(&index).unwrap();
    let mut pending = Pending::default();
    for (i, p) in dirs.iter().enumerate() {
        fs::write(p.join("合同.txt"), "v1").unwrap();
        pending.push(Changes {
            dirs: [p.clone(), p.clone()].into_iter().collect(),
            max_event_id: start + i as u64 + 1,
            ..Default::default()
        });
    }
    assert_eq!(pending.dirs.len(), 200);
    let svc = IndexService::default();
    svc.publish(&Arc::new(index.clone()));
    let before = svc.view();
    assert!(
        refresh_volume(
            &mut index.volumes[0],
            &[],
            true,
            &pending.dirs,
            pending.event,
            &AtomicBool::new(false)
        )
        .unwrap()
    );
    svc.publish(&Arc::new(index.clone()));
    assert_eq!(before.total_live_nodes(), 200);
    assert_eq!(svc.view().total_live_nodes(), 400);
    index.compact_volume(0, &out).unwrap();
    let mut reopened = IndexEngine::new();
    reopened.load_saved_snapshots(&out, &HashSet::from(["TEST".to_string()]));
    assert_eq!(replay_from(&reopened), Some(start + 200));
    assert_eq!(
        paths(&reopened),
        paths(&scan(&root, &tmp.path().join("other")))
    );
    let v = &reopened.volumes[0];
    for i in 0..v.base.as_ref().unwrap().len() as u32 {
        let path = v.reconstruct_path(i);
        let m = path.symlink_metadata().unwrap();
        let id = v.node_identity(i);
        assert_eq!(
            id,
            FileId {
                dev: m.dev(),
                ino: m.ino()
            }
        );
        FileTarget {
            volume: v.meta.uuid.clone(),
            path,
            id,
            dataless: false,
            symlink: false,
        }
        .verify()
        .unwrap();
    }
    assert!(!reopened.remove_volume_snapshot("TEST", &out).unwrap());
    reopened.set_volume_online("TEST", false);
    assert!(reopened.remove_volume_snapshot("TEST", &out).unwrap());
    assert!(reopened.volumes.is_empty());
}
#[test]
fn incremental_tree_matches_rescan_after_rename_delete_and_hidden_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("disk");
    fs::create_dir(&root).unwrap();
    let out = tmp.path().join("snapshots");
    let mut index = scan(&root, &out);
    let apply = |index: &mut IndexEngine| {
        assert!(
            refresh_volume(
                &mut index.volumes[0],
                &[],
                true,
                &[root.clone()].into_iter().collect(),
                7,
                &AtomicBool::new(false)
            )
            .unwrap()
        );
        index.compact_volume(0, &out).unwrap();
        assert_eq!(paths(index), paths(&scan(&root, &tmp.path().join("other"))));
    };
    fs::create_dir_all(root.join("docs/sub")).unwrap();
    fs::write(root.join("docs/sub/report.txt"), "1").unwrap();
    fs::create_dir_all(root.join(".git/objects")).unwrap();
    symlink(&root, root.join("docs/loop")).unwrap();
    apply(&mut index);
    assert_eq!(index.total_live_nodes(), 4);
    fs::rename(root.join("docs"), root.join(".docs")).unwrap();
    apply(&mut index);
    let v = &index.volumes[0];
    assert!((0..4).all(|i| v.node_flags(i) & FLAG_IS_HIDDEN != 0));
    assert!((0..4).any(|i| v.node_flags(i) & FLAG_IS_SYMLINK != 0));
    fs::remove_dir_all(root.join(".docs")).unwrap();
    apply(&mut index);
    assert!(paths(&index).is_empty());
}
#[test]
fn named_events_match_a_fresh_scan_without_retiring_unrelated_siblings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("root");
    fs::create_dir(&root).unwrap();
    let out = tmp.path().join("index");
    for i in 0..1024 {
        fs::write(root.join(format!("file{i}")), "old").unwrap();
    }
    let mut index = scan(&root, &out);
    let apply = |index: &mut IndexEngine, names: &[&str]| {
        let mut dirs = DirtyDirs::default();
        for name in names {
            dirs.mark(&root, Some(name));
        }
        refresh_volume(
            &mut index.volumes[0],
            &[],
            true,
            &dirs,
            77,
            &AtomicBool::new(false),
        )
        .unwrap();
        let fresh = scan(&root, &tmp.path().join("comparison"));
        assert_eq!(paths(index), paths(&fresh));
        assert_eq!(index.total_live_nodes(), fresh.total_live_nodes());
    };
    fs::rename(root.join("file3"), root.join("Résumé.txt")).unwrap();
    fs::remove_file(root.join("file1")).unwrap();
    fs::write(root.join("file7"), "new update").unwrap();
    symlink("file2", root.join("link")).unwrap();
    apply(
        &mut index,
        &["file3", "Résumé.txt", "file1", "file7", "link"],
    );
    let previous = index.clone();
    let cursor = previous.volumes[0].cursor();
    index.release_caches();
    let v = &index.volumes[0];
    assert!(Arc::ptr_eq(&previous.volumes[0].delta, &v.delta));
    assert_eq!(v.edits_since(cursor).unwrap().count(), 0);
    assert_eq!(v.tombstoned_count, 3);
    assert_eq!(
        v.delta.sizes[v
            .delta
            .names
            .iter()
            .position(|name| &**name == "file7")
            .unwrap()],
        10
    );
    fs::create_dir_all(root.join("folder/children")).unwrap();
    fs::write(root.join("folder/children/leaf"), "yes").unwrap();
    apply(&mut index, &["folder"]);
    fs::remove_dir_all(root.join("folder")).unwrap();
    apply(&mut index, &["folder"]);
}
#[test]
fn transient_mounts_do_not_reload_a_stable_volume() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("root");
    fs::create_dir(&root).unwrap();
    let index = scan(&root, &temp.path().join("index"));
    let mut mounts = [MountedVolume {
        uuid: "TEST".into(),
        name: "Disk".into(),
        mount_point: root.clone(),
        removable: true,
    }];
    assert!(same_topology(&mounts, &index));
    assert!(!same_topology(&[], &index));
    mounts[0].uuid = "NEW-DISK".into();
    assert!(!same_topology(&mounts, &index));
    mounts[0].uuid = "TEST".into();
    mounts[0].mount_point = root.join("other");
    assert!(!same_topology(&mounts, &index));
    let mut pending = Pending::default();
    pending.push(Changes {
        topology: true,
        root_changed: true,
        ..Default::default()
    });
    pending.push(Changes {
        topology: true,
        ..Default::default()
    });
    assert!(pending.root_changed);
}

#[test]
fn coalesced_events_refresh_deep_edits_and_only_the_named_tree() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("volume");
    let branch = root.join("branch");
    fs::create_dir_all(branch.join("a/b")).unwrap();
    fs::create_dir_all(root.join("outside")).unwrap();
    fs::write(branch.join("a/b/before"), "1").unwrap();
    let mut index = scan(&root, &temp.path().join("snapshots"));
    fs::remove_file(branch.join("a/b/before")).unwrap();
    fs::write(branch.join("a/b/after"), "2").unwrap();
    fs::write(root.join("outside/unreported"), "3").unwrap();
    let mut edits = DirtyDirs::default();
    edits.subtree(&branch);
    edits.mark(&branch, None);
    assert!(
        refresh_volume(
            &mut index.volumes[0],
            &[],
            true,
            &edits,
            455,
            &AtomicBool::new(false)
        )
        .unwrap()
    );
    let found = paths(&index);
    assert!(found.contains(&branch.join("a/b/after")));
    assert!(!found.contains(&branch.join("a/b/before")));
    assert!(!found.contains(&root.join("outside/unreported")));
}

#[test]
fn deadlines_are_bounded_and_resume_consumes_exactly_one_refresh() {
    let svc = IndexService::default();
    let event = |i| Changes {
        dirs: [PathBuf::from("/docs")].into_iter().collect(),
        max_event_id: i,
        ..Default::default()
    };
    let deadline = || svc.pending.lock().unwrap().work.deadline.unwrap();
    let before = Instant::now();
    svc.enqueue(event(1), Some(0));
    let first = deadline();
    assert!(first >= before + BACKGROUND_BATCH);
    for i in 2..10000 {
        svc.enqueue(event(i), Some(0));
        assert!(!svc.wants_update());
    }
    assert_eq!(deadline(), first);
    assert!(svc.set_visible(true));
    assert!(!svc.set_visible(true));
    let batch = svc.wait(None).unwrap();
    assert_eq!(batch.event, 9999);
    assert_eq!(batch.dirs.len(), 1);
    assert!(svc.wants_update());
    svc.enqueue(event(10000), Some(0));
    assert!(deadline() <= Instant::now() + QUIET);
    svc.changed(event(10001));
    assert!(deadline() <= Instant::now());
    assert_eq!(svc.wait(None).unwrap().event, 10001);
    svc.set_visible(false);
    svc.enqueue(
        Changes {
            gaps: Gaps {
                stream: Some(Gap::Stream),
                ..Default::default()
            },
            ..Default::default()
        },
        Some(0),
    );
    assert_eq!(svc.wait(None).unwrap().gaps.stream, Some(Gap::Stream));
}
#[test]
fn overload_and_history_gap_require_a_new_baseline() {
    let mut p = Pending::default();
    p.push(Changes {
        dirs: (0..=MAX_PENDING)
            .map(|i| PathBuf::from(format!("/d{i}")))
            .collect(),
        ..Default::default()
    });
    assert!(p.gaps.stream == Some(Gap::QueueLimit) && p.dirs.is_empty());
    let mut p = Pending::default();
    p.push(Changes {
        gaps: Gaps {
            stream: Some(Gap::Stream),
            ..Default::default()
        },
        ..Default::default()
    });
    assert_eq!(p.gaps.stream, Some(Gap::Stream));
    let svc = IndexService::default();
    svc.stop();
    assert!(svc.wait(None).is_none());
    assert!(!permits_dir(
        Path::new("/Volumes/external"),
        Path::new("/"),
        &[]
    ));
    assert!(!permits_dir(
        Path::new("/System/Volumes/Data"),
        Path::new("/"),
        &[]
    ));
}
#[test]
fn cancelled_or_missing_root_preserves_the_last_good_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("disk");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), "x").unwrap();
    let out = tmp.path().join("snapshots");
    let mut index = scan(&root, &out);
    let snap = snapshot_path_for_uuid(&out, "TEST");
    let bytes = fs::read(&snap).unwrap();
    let original = replay_from(&index);
    fs::rename(&root, root.with_extension("gone")).unwrap();
    for cancel in [true, false] {
        assert!(
            refresh_volume(
                &mut index.volumes[0],
                &[],
                true,
                &[root.clone()].into_iter().collect(),
                u64::MAX,
                &AtomicBool::new(cancel)
            )
            .is_err()
        );
        assert_eq!(original, replay_from(&index));
        let vol = MountedVolume {
            uuid: "TEST".into(),
            name: "Disk".into(),
            mount_point: root.clone(),
            removable: true,
        };
        assert!(
            scan_volume_to_snapshot(
                &vol,
                &out,
                &[],
                true,
                false,
                &AtomicBool::new(cancel),
                |_| {}
            )
            .is_err()
        );
        assert_eq!(fs::read(&snap).unwrap(), bytes);
    }
}

fn fixture_volume(parent: &Path, tag: &str, removable: bool) -> MountedVolume {
    let mount_point = parent.join(tag);
    fs::create_dir(&mount_point).unwrap();
    fs::write(mount_point.join("sample"), b"1").unwrap();
    MountedVolume {
        uuid: tag.to_string(),
        name: tag.to_string(),
        mount_point,
        removable,
    }
}
fn with_writer(f: impl FnOnce(&mut Writer<'_>, MountedVolume, MountedVolume)) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    let main = fixture_volume(&path, "main", false);
    for n in 1..64 {
        fs::write(main.mount_point.join(format!("probe-{n}")), b"x").unwrap();
    }
    let extra = fixture_volume(&path, "extra", true);
    let svc = Arc::new(IndexService::default());
    let mut writer = Writer::new(&svc, AppConfig::default(), path.join("snapshots"), &|_| {});
    writer.excluded.clear();
    objc2::rc::autoreleasepool(|_| {
        writer.reconcile(
            Trigger::Startup,
            std::slice::from_ref(&main),
            || false,
            Instant::now(),
        );
        assert_eq!(writer.index.total_live_nodes(), 64);
        assert!(writer.watcher.is_some());
        f(&mut writer, main, extra);
    });
    svc.stop();
}
fn change_test_file(writer: &mut Writer<'_>, vol: &MountedVolume, n: usize) {
    fs::write(vol.mount_point.join("sample"), vec![1; n]).unwrap();
    let mut dirs = DirtyDirs::default();
    dirs.mark(&vol.mount_point, Some("sample"));
    assert!(writer.apply_changes(&dirs, current_event_id()));
}
#[test]
fn replacing_the_snapshot_discards_its_previous_dirty_age() {
    with_writer(|w, main, _| {
        // Simulate a change two seconds before the old 2h deadline. On a
        // recently booted Mac the original deadline can be further away.
        let now = Instant::now();
        let first = now.checked_sub(Duration::from_secs(7198)).unwrap_or(now);
        Arc::make_mut(&mut w.index).volumes[0]
            .maintenance
            .changed(first);
        change_test_file(w, &main, 2);
        let old = w.next_deadline().unwrap();
        assert!(old <= first + Duration::from_secs(7200));
        let before = w.index.volumes[0].revision;
        w.reconcile(
            Trigger::Manual,
            std::slice::from_ref(&main),
            || false,
            Instant::now(),
        );
        assert_ne!(w.index.volumes[0].revision, before);
        assert_eq!(w.next_deadline(), None);
        let now = Instant::now();
        change_test_file(w, &main, 3);
        let due = w.next_deadline().unwrap();
        assert!(due >= now + Duration::from_secs(600));
        assert!(!w.persist_due(due - Duration::from_millis(1)));
        assert!(w.persist_due(due));
        assert_eq!(w.next_deadline(), None);
        println!(
            "PASS snapshot age: old deadline {:.3}s, new deadline {:.3}s, no early write, one due write",
            old.saturating_duration_since(now).as_secs_f64(),
            due.duration_since(now).as_secs_f64()
        );
    });
}
#[test]
fn attaching_during_a_gap_cannot_bypass_recovery_or_rescan_a_new_volume_twice() {
    with_writer(|w, main, extra| {
        let primary = w.index.volumes[0].revision;
        w.reconcile(
            Trigger::Manual,
            std::slice::from_ref(&main),
            || false,
            Instant::now(),
        );
        let recovered = w.index.volumes[0].revision;
        assert_ne!(recovered, primary);
        w.schedule_recovery(&Gaps {
            stream: Some(Gap::Stream),
            ..Default::default()
        });
        let deadline = w.next_deadline().unwrap();
        assert!(deadline > Instant::now() + Duration::from_secs(110));
        let mounts = [main, extra];
        for trigger in [Trigger::Mounts, Trigger::Root, Trigger::Settings] {
            w.reconcile(trigger, &mounts, || false, Instant::now());
            assert_eq!(w.index.volumes[0].revision, recovered);
            assert_eq!(w.index.volumes.len(), 2);
            assert_eq!(w.next_deadline(), Some(deadline));
            assert!(w.service.incomplete.load(Ordering::Acquire));
        }
        let attached = w.index.volumes[1].revision;
        println!(
            "PASS topology: remaining {:.3}s, unchanged primary, one new mount scan",
            deadline
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
        );
        w.reconcile(Trigger::Timer, &mounts, || false, deadline);
        assert_ne!(w.index.volumes[0].revision, recovered);
        assert_eq!(w.index.volumes[1].revision, attached);
        assert!(!w.service.incomplete.load(Ordering::Acquire));
        assert_eq!(w.next_deadline(), None);
    });
}
#[test]
fn only_the_volume_due_is_checkpointed_and_remaining_deadline_survives() {
    with_writer(|w, main, extra| {
        let mounts = [main, extra];
        w.reconcile(Trigger::Mounts, &mounts, || false, Instant::now());
        let before = w
            .index
            .volumes
            .iter()
            .map(|v| v.revision)
            .collect::<Vec<_>>();
        let base = snapshot_path_for_uuid(&w.dir, &mounts[0].uuid);
        let original = fs::read(&base).unwrap();
        change_test_file(w, &mounts[0], 2);
        let due = w.next_deadline().unwrap();
        change_test_file(w, &mounts[1], 3);
        let later = w.index.volumes[1].maintenance.deadline().unwrap();
        assert!(later > due);
        assert!(w.persist_due(due));
        assert_eq!(w.index.volumes[0].revision, before[0]);
        assert_eq!(fs::read(&base).unwrap(), original);
        assert!(base.with_extension("sdelta").is_file());
        assert!(
            !snapshot_path_for_uuid(&w.dir, &mounts[1].uuid)
                .with_extension("sdelta")
                .exists()
        );
        assert_eq!(w.index.volumes[1].revision, before[1]);
        assert_eq!(w.next_deadline(), Some(later));
        assert!(w.persist_due(later));
        assert_eq!(w.next_deadline(), None);
        assert!(!w.persist_due(later));
    });
}
#[test]
fn config_and_overflow_do_not_turn_into_a_manual_rebuild() {
    let svc = IndexService::default();
    svc.enqueue(
        Changes {
            gaps: Gaps {
                stream: Some(Gap::Stream),
                ..Default::default()
            },
            ..Default::default()
        },
        Some(0),
    );
    svc.request(AppConfig::default(), Request::Settings);
    let p = svc.wait(None).unwrap();
    assert_eq!(p.gaps.stream, Some(Gap::Stream));
    assert!(!p.manual);
    svc.request(AppConfig::default(), Request::Manual);
    svc.request(AppConfig::default(), Request::Settings);
    assert!(svc.wait(None).unwrap().manual);
}

fn diagnostics(w: &Writer<'_>) -> Vec<serde_json::Value> {
    let text = w.service.diagnostics();
    for name in ["sample", "probe-", "extra", "main", "/private/"] {
        assert!(!text.contains(name));
    }
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    json["events"].as_array().unwrap().clone()
}

#[test]
fn root_loss_and_checkpoint_are_independent_across_mounts() {
    with_writer(|w, main, extra| {
        let mounts = [main, extra];
        w.reconcile(Trigger::Mounts, &mounts, || false, Instant::now());
        let extra_before = w.index.volumes[1].revision;
        change_test_file(w, &mounts[1], 2);
        let mut updates = Pending::default();
        updates.gaps.roots.insert(mounts[1].mount_point.clone());
        updates.dirs.mark(&mounts[0].mount_point, Some("sample"));
        fs::write(mounts[0].mount_point.join("sample"), b"two").unwrap();
        w.process(updates);
        assert!(!w.index.volumes[0].maintenance.gap());
        assert!(w.index.volumes[1].maintenance.gap());
        let recovery = w.next_deadline().unwrap();
        let write = w.index.volumes[0].maintenance.deadline().unwrap();
        assert!(w.persist_due(write));
        assert_eq!(w.index.volumes[1].revision, extra_before);
        let primary = w.index.volumes[0].revision;
        assert_eq!(w.next_deadline(), Some(recovery));
        w.reconcile(Trigger::Timer, &mounts, || false, recovery);
        assert_eq!(w.index.volumes[0].revision, primary);
        assert_ne!(w.index.volumes[1].revision, extra_before);
        assert_eq!(w.next_deadline(), None);
        let events = diagnostics(w);
        let tasks: Vec<_> = events.iter().map(|v| v["task"].as_str().unwrap()).collect();
        assert_eq!(tasks, ["scan", "scan", "queued", "checkpoint", "recover"]);
        assert_eq!(events[3]["reason"], "Idle");
        assert_eq!(events[4]["reason"], "Root");
        assert_eq!(events[4]["base"], extra_before);
    });
}

#[test]
fn callback_races_cannot_assign_an_old_stream_loss_to_a_new_mount() {
    with_writer(|w, main, extra| {
        let old = w.service.pending.lock().unwrap().subscription;
        let dropped = || Changes {
            gaps: Gaps {
                stream: Some(Gap::KernelDropped),
                ..Default::default()
            },
            ..Default::default()
        };
        w.service.enqueue(dropped(), Some(old));
        w.service.release_pages();
        w.service.request(AppConfig::default(), Request::Settings);
        w.reconcile(Trigger::Mounts, &[main, extra], || false, Instant::now());
        assert!(w.index.volumes[0].maintenance.gap());
        assert!(!w.index.volumes[1].maintenance.gap());
        w.service.enqueue(dropped(), Some(old));
        let pending = w.service.wait(None).unwrap();
        assert!(pending.gaps.is_empty());
        assert!(pending.pressure && pending.reload.is_some());
        let events = diagnostics(w);
        assert_eq!(events.iter().filter(|v| v["task"] == "queued").count(), 1);
        assert_eq!(events[1]["reason"], "KernelDropped");
    });
}

#[test]
fn failed_save_preserves_the_base_and_an_unrelated_volume_can_commit() {
    with_writer(|w, main, extra| {
        let mounts = [main, extra];
        w.reconcile(Trigger::Mounts, &mounts, || false, Instant::now());
        let persisted = snapshot_path_for_uuid(&w.dir, &mounts[0].uuid);
        let original = fs::read(&persisted).unwrap();
        let initial = w.index.volumes[0].revision;
        change_test_file(w, &mounts[0], 2);
        let due = w.next_deadline().unwrap();
        change_test_file(w, &mounts[1], 3);
        let other = w.index.volumes[1].maintenance.deadline().unwrap();
        let generation = w.index.generation();
        let real_dir = std::mem::replace(&mut w.dir, persisted.clone());
        assert!(!w.persist_due(due));
        w.dir = real_dir;
        assert_eq!(fs::read(&persisted).unwrap(), original);
        assert_eq!(w.index.generation(), generation);
        assert_eq!(w.index.volumes[0].revision, initial);
        assert!(w.service.incomplete.load(Ordering::Acquire));
        let retry = w.index.volumes[0].maintenance.deadline().unwrap();
        assert!(retry >= due + Duration::from_secs(60));
        assert!(!w.persist_due(due));
        assert!(w.persist_due(other));
        assert_eq!(w.index.volumes[0].revision, initial);
        assert!(w.service.incomplete.load(Ordering::Acquire));
        assert!(w.persist_due(retry));
        assert!(!w.service.incomplete.load(Ordering::Acquire));
        assert_eq!(w.next_deadline(), None);
        let tasks = diagnostics(w);
        assert_ne!(tasks[2]["result"], "ok");
        assert_eq!(tasks[4]["reason"], "Retry");
        assert_eq!(tasks[4]["result"], "ok");
    });
}

#[test]
fn disconnected_pending_volume_never_spins_or_rescans_the_primary() {
    with_writer(|w, main, extra| {
        let mounts = [main, extra];
        w.reconcile(Trigger::Mounts, &mounts, || false, Instant::now());
        let before = w.index.volumes[0].revision;
        change_test_file(w, &mounts[1], 2);
        w.schedule_recovery(&Gaps {
            roots: BTreeSet::from([mounts[1].mount_point.clone()]),
            ..Default::default()
        });
        assert!(w.next_deadline().is_some());
        w.reconcile(Trigger::Mounts, &mounts[..1], || false, Instant::now());
        assert_eq!(w.next_deadline(), None);
        assert!(!w.recovery_due(Instant::now() + Duration::from_secs(7200)));
        assert!(!w.index.volumes[1].meta.online);
        w.reconcile(Trigger::Mounts, &mounts, || false, Instant::now());
        assert_eq!(w.index.volumes[0].revision, before);
        assert_eq!(w.next_deadline(), None);
        assert_eq!(diagnostics(w).last().unwrap()["reason"], "Reconnected");
    });
}

#[test]
fn failed_read_keeps_cursor_and_unrelated_mounts_do_not_retry_it() {
    with_writer(|w, main, extra| {
        let mounts = [main, extra];
        w.reconcile(Trigger::Mounts, &mounts, || false, Instant::now());
        let before = w.index.volumes[1].revision;
        let cursor = w.index.volumes[1].meta.last_event_id;
        let missing = mounts[1].mount_point.with_extension("away");
        fs::rename(&mounts[1].mount_point, &missing).unwrap();
        fs::write(mounts[0].mount_point.join("sample"), "changed").unwrap();
        let dirs = mounts.iter().map(|m| m.mount_point.clone()).collect();
        assert!(w.apply_changes(&dirs, current_event_id()));
        assert!(w.index.volumes[0].pending_edits() > 0);
        assert_eq!(w.index.volumes[1].meta.last_event_id, cursor);
        assert_eq!(w.index.volumes[1].pending_edits(), 0);
        assert!(w.service.incomplete.load(Ordering::Acquire));
        fs::rename(&missing, &mounts[1].mount_point).unwrap();
        w.reconcile(
            Trigger::Mounts,
            &mounts,
            || panic!("unchanged topology should not probe permissions"),
            Instant::now(),
        );
        w.reconcile(Trigger::Root, &mounts, || false, Instant::now());
        assert_eq!(w.index.volumes[1].revision, before);
        assert!(w.service.incomplete.load(Ordering::Acquire));
        change_test_file(w, &mounts[1], 3);
        assert_eq!(w.index.volumes[1].meta.last_event_id, cursor);
        assert_eq!(
            diagnostics(w)
                .iter()
                .filter(|v| v["task"] == "read")
                .count(),
            1
        );
        w.reconcile(Trigger::Manual, &mounts, || false, Instant::now());
        assert!(!w.service.incomplete.load(Ordering::Acquire));
        assert_ne!(w.index.volumes[1].revision, before);
    });
}

#[test]
fn recovery_and_manual_scans_keep_the_live_stream_until_its_configuration_changes() {
    with_writer(|w, main, extra| {
        let subscription = w.service.pending.lock().unwrap().subscription;
        let roots = [main.mount_point.clone()];
        assert!(w.watcher.as_ref().unwrap().monitors(&roots, &[]));
        for trigger in [Trigger::Root, Trigger::Settings, Trigger::Manual] {
            w.reconcile(
                trigger,
                std::slice::from_ref(&main),
                || false,
                Instant::now(),
            );
            assert_eq!(w.service.pending.lock().unwrap().subscription, subscription);
        }
        w.schedule_recovery(&Gaps {
            stream: Some(Gap::UserDropped),
            ..Default::default()
        });
        let due = w.next_deadline().unwrap();
        let revision = w.index.volumes[0].revision;
        w.reconcile(Trigger::Timer, std::slice::from_ref(&main), || false, due);
        assert_ne!(w.index.volumes[0].revision, revision);
        assert_eq!(w.service.pending.lock().unwrap().subscription, subscription);
        assert!(!w.index.volumes[0].maintenance.gap());
        w.reconcile(Trigger::Mounts, &[main, extra], || false, due);
        assert_ne!(w.service.pending.lock().unwrap().subscription, subscription);
    });
}

#[test]
#[ignore = "requires live macOS FSEvents and 17000 disposable files"]
fn a_live_stream_reconciles_external_edits_made_during_enumeration() {
    objc2::rc::autoreleasepool(|_| {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("disk");
        fs::create_dir(&root).unwrap();
        for n in 0..17_000 {
            fs::write(root.join(format!("file-{n}.txt")), b"original").unwrap();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let _watcher = FsEventsWatcher::start(
            std::slice::from_ref(&root),
            &[],
            Some(current_event_id()),
            move |batch| tx.send(batch).unwrap(),
        )
        .unwrap();
        let received = Mutex::new((rx, Vec::new()));
        let edited = AtomicBool::new(false);
        let mount = MountedVolume {
            uuid: "DURING-SCAN".into(),
            name: "Disposable".into(),
            mount_point: root.clone(),
            removable: true,
        };
        let snapshot = scan_volume_to_snapshot(
            &mount,
            &tmp.path().join("snapshots"),
            &[],
            true,
            false,
            &AtomicBool::new(false),
            |_| {
                if edited.swap(true, Ordering::AcqRel) {
                    return;
                }
                // Pause enumeration through its ordinary progress callback.
                // A child process is required because the stream ignores self.
                assert!(
                    std::process::Command::new("/bin/sh")
                        .args([
                            "-c",
                            "mv \"$1/file-1.txt\" \"$1/renamed.txt\" && rm \"$1/file-2.txt\" && printf updated > \"$1/file-3.txt\" && printf new > \"$1/created.txt\"",
                            "sh",
                        ])
                        .arg(&root)
                        .status()
                        .unwrap()
                        .success()
                );
                let mut received = received.lock().unwrap();
                let first = received.0.recv_timeout(Duration::from_secs(15)).unwrap();
                received.1.push(first);
                while let Ok(batch) = received.0.recv_timeout(Duration::from_secs(3)) {
                    received.1.push(batch);
                }
            },
        )
        .unwrap();
        assert!(edited.load(Ordering::Acquire));
        let mut index = IndexEngine::new();
        index.replace_volume_snapshot(snapshot, true);
        let mut work = Pending::default();
        for batch in received.into_inner().unwrap().1 {
            assert!(batch.gaps.is_empty());
            work.push(batch);
        }
        assert!(work.dirs.paths().any(|p| p == &root));
        refresh_volume(
            &mut index.volumes[0],
            &[],
            true,
            &work.dirs,
            work.event,
            &AtomicBool::new(false),
        )
        .unwrap();
        let fresh = scan(&root, &tmp.path().join("fresh"));
        assert_eq!(paths(&index), paths(&fresh));
        assert_eq!(index.total_live_nodes(), 17_000);
        assert!(!paths(&index).contains(&root.join("file-1.txt")));
        assert!(!paths(&index).contains(&root.join("file-2.txt")));
        let v = &index.volumes[0];
        let n = v.base.as_ref().unwrap().len();
        let id = (0..n + v.delta.len())
            .map(|i| {
                if i < n {
                    i as u32
                } else {
                    super::super::index::make_delta_id(i - n)
                }
            })
            .find(|&i| v.live(i) && v.reconstruct_path(i) == root.join("file-3.txt"))
            .unwrap();
        assert_eq!(v.node_size(id), 7);
    });
}

#[test]
fn large_overlay_still_compacts_and_replaces_the_layout_once() {
    with_writer(|w, main, _| {
        let base_path = snapshot_path_for_uuid(&w.dir, &main.uuid);
        let original = fs::read(&base_path).unwrap();
        let revision = w.index.volumes[0].revision;
        let mut children = Vec::new();
        for n in 0..super::super::maintenance::MAX_EDITS {
            children.push(crate::core::index::FreshChild {
                id: FileId {
                    dev: 1,
                    ino: n as u64,
                },
                name: format!("new-{n}"),
                is_dir: false,
                is_hidden: false,
                is_symlink: false,
                is_dataless: false,
                size: n as u64,
                mtime: 1,
            });
        }
        Arc::make_mut(&mut w.index).volumes[0].apply_dir_refresh(
            &main.mount_point,
            Some(&children),
            current_event_id(),
            false,
        );
        assert!(w.persist_due(Instant::now()));
        assert_ne!(w.index.volumes[0].revision, revision);
        assert_ne!(fs::read(&base_path).unwrap(), original);
        assert!(w.index.volumes[0].delta.is_empty());
        assert!(!base_path.with_extension("sdelta").exists());
        assert_eq!(w.index.volumes[0].live_node_count(), children.len() as u64);
        assert_eq!(w.next_deadline(), None);
        assert_eq!(diagnostics(w).last().unwrap()["task"], "compact");
    });
}
