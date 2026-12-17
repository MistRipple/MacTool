//! Opt-in deterministic profiling. Gates let an external read-only sampler
//! separate setup, immutable publication, and persistence on the same fixture.
use super::*;
use crate::core::{
    index::FreshChild,
    model::FileId,
    snapshot::{ROOT_PARENT, SnapshotBuilder},
};
use std::{fs, path::Path};

fn gate(dir: &Path, name: &str, action: impl FnOnce()) {
    let wait = |suffix: &str| {
        let until = Instant::now() + Duration::from_secs(30);
        while !dir.join(format!("{name}.{suffix}")).exists() {
            assert!(
                Instant::now() < until,
                "external sampler did not acknowledge phase"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    fs::write(
        dir.join(format!("{name}.ready")),
        std::process::id().to_string(),
    )
    .unwrap();
    wait("go");
    action();
    fs::write(dir.join(format!("{name}.done")), b"done").unwrap();
    wait("ack");
}

#[test]
#[ignore = "requires SIFTO_PROFILE_DIR and an external resource sampler"]
fn profile_publication_and_persistence() {
    let dir = PathBuf::from(
        std::env::var_os("SIFTO_PROFILE_DIR").expect("new private profiling directory"),
    );
    let out = dir.join("volumes");
    fs::create_dir(&out).unwrap();
    let meta = VolumeMeta {
        uuid: "PROFILE".into(),
        name: "Fixture".into(),
        mount_point: "/".into(),
        online: true,
        removable: false,
        last_event_id: 1,
        indexed_at: 1,
        node_count: 0,
        skipped_permission_dirs: 0,
    };
    let mut builder = SnapshotBuilder::new(meta, &out);
    let active = builder
        .push(
            Default::default(),
            ROOT_PARENT,
            "active",
            true,
            false,
            false,
            false,
            0,
            1,
            false,
        )
        .unwrap();
    builder
        .push(
            Default::default(),
            active,
            "seed",
            false,
            false,
            false,
            false,
            1,
            1,
            false,
        )
        .unwrap();
    let stable = builder
        .push(
            Default::default(),
            ROOT_PARENT,
            "stable",
            true,
            false,
            false,
            false,
            0,
            1,
            false,
        )
        .unwrap();
    for i in 0..999_997 {
        builder
            .push(
                FileId { dev: 1, ino: i },
                stable,
                &format!("stable-{i}.txt"),
                false,
                false,
                false,
                false,
                i,
                1,
                false,
            )
            .unwrap();
    }
    let path = snapshot_path_for_uuid(&out, "PROFILE");
    let base = builder.write_atomic_and_open(&path).unwrap();
    assert_eq!(base.len(), 1_000_000);
    let mut index = IndexEngine::new();
    index.replace_volume_snapshot(base, true);
    let mut children = Vec::new();
    for i in 0..8000 {
        children.push(FreshChild {
            id: FileId {
                dev: 1,
                ino: 2_000_000 + i,
            },
            name: format!("new-{i}.txt"),
            is_dir: false,
            is_hidden: false,
            is_symlink: false,
            is_dataless: false,
            size: 1,
            mtime: 1,
        });
    }
    let listing = |children: Vec<FreshChild>| {
        let scope = Scope::Names(children.iter().map(|c| c.name.clone()).collect());
        [(
            PathBuf::from("/active"),
            Some(crate::core::index::Listing { scope, children }),
        )]
    };
    index.apply_dir_refresh_batch("PROFILE", &listing(children.clone()), 2, false);
    let service = Arc::new(IndexService::default());
    let mut writer = Writer::new(&service, AppConfig::default(), out, &|_| {});
    writer.index = Arc::new(index);
    gate(&dir, "edits", || {
        for i in 0..2000 {
            let before = Arc::clone(&writer.index);
            let child = &mut children[i % 8000];
            child.size = i as u64 + 2;
            child.mtime = i as i64 + 2;
            assert!(Arc::make_mut(&mut writer.index).apply_dir_refresh_batch(
                "PROFILE",
                &listing(vec![child.clone()]),
                i as u64 + 3,
                false
            ));
            assert_eq!(before.volumes[0].live_node_count(), 1_008_000);
        }
    });
    assert_eq!(writer.index.total_live_nodes(), 1_008_000);
    let due = writer.next_deadline().unwrap();
    gate(&dir, "save", || {
        assert!(writer.persist_due(due));
    });
    assert_eq!(writer.next_deadline(), None);
    let mut reopened = IndexEngine::new();
    reopened.load_saved_snapshots(&writer.dir, &HashSet::from(["PROFILE".to_owned()]));
    assert_eq!(reopened.total_live_nodes(), writer.index.total_live_nodes());
    let options = crate::core::query::SearchOptions {
        query: "new-".into(),
        scope: crate::core::model::ScopeFilter::All,
        volume_uuid: None,
        show_hidden: false,
        pinyin_enabled: false,
        sort_col: crate::core::model::SortColumn::Size,
        sort_order: crate::core::model::SortOrder::Desc,
        limit: 9000,
    };
    let search = |e: &IndexEngine| {
        crate::core::query::execute_search(
            e,
            &options,
            100,
            &std::sync::atomic::AtomicU64::new(1),
            1,
            None,
        )
    };
    let old = search(&writer.index);
    let restored = search(&reopened);
    assert_eq!(old.total_matched, 8000);
    assert_eq!(old.total_matched, restored.total_matched);
    let rows = |e: &IndexEngine, hits: Vec<crate::core::query::HitRef>| {
        hits.into_iter()
            .map(|h| {
                let v = &e.volumes[0];
                (
                    v.reconstruct_path(h.node_id),
                    v.node_size(h.node_id),
                    v.node_mtime(h.node_id),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows(&writer.index, old.hits),
        rows(&reopened, restored.hits)
    );
    println!(
        "PROFILE correctness passed, base_bytes={}, total_nodes={}",
        fs::metadata(path).unwrap().len(),
        reopened.total_live_nodes()
    );
}
