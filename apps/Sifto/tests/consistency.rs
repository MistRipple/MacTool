use sifto::core::{
    index::{FreshChild, IndexEngine},
    model::{ScopeFilter, SortColumn, SortOrder, VolumeMeta},
    query::{
        NarrowingCache, ParsedQuery, ScopeCountCache, SearchOptions, SearchResult,
        execute_scope_counts, execute_search, materialize_row,
    },
    snapshot::{ROOT_PARENT, SnapshotBuilder},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64},
};

fn builder() -> SnapshotBuilder {
    SnapshotBuilder::new(
        VolumeMeta {
            uuid: "DEMO".into(),
            name: "Review".into(),
            mount_point: PathBuf::from("/"),
            online: true,
            removable: false,
            last_event_id: 5,
            indexed_at: 10000,
            node_count: 0,
            skipped_permission_dirs: 0,
        },
        std::env::temp_dir(),
    )
}
fn engine(b: SnapshotBuilder) -> IndexEngine {
    let mut e = IndexEngine::new();
    e.replace_volume_snapshot(b.build_in_memory().unwrap(), true);
    e
}
fn run(e: &IndexEngine, q: &str, c: Option<&mut NarrowingCache>) -> SearchResult {
    let o = SearchOptions {
        query: q.into(),
        scope: ScopeFilter::All,
        volume_uuid: None,
        show_hidden: false,
        pinyin_enabled: true,
        sort_col: SortColumn::Size,
        sort_order: SortOrder::Desc,
        limit: usize::MAX,
    };
    execute_search(e, &o, 1797408000, &AtomicU64::new(1), 1, c)
}
fn child(name: &str, is_dir: bool, size: u64, t: i64) -> FreshChild {
    FreshChild {
        id: Default::default(),
        name: name.into(),
        is_dir,
        is_hidden: false,
        is_symlink: false,
        is_dataless: false,
        size,
        mtime: t,
    }
}

#[test]
fn sidebar_counts_match_each_scope_after_query_and_index_changes() {
    let mut b = builder();
    for (name, dir, hidden) in [
        ("报销.pdf", false, false),
        ("report.txt", false, false),
        ("photo.png", false, false),
        ("music.mp3", false, false),
        ("archive.zip", false, false),
        ("main.rs", false, false),
        ("Example.app", true, false),
        ("Folder", true, false),
        ("unknown", false, false),
        (".secret.pdf", false, true),
    ] {
        b.push(
            Default::default(),
            ROOT_PARENT,
            name,
            dir,
            hidden,
            false,
            false,
            10,
            100,
            true,
        )
        .unwrap();
    }
    let mut e = engine(b);
    let mut cache = ScopeCountCache::default();
    let cancel = AtomicU64::new(1);
    let mut opts = SearchOptions {
        query: String::new(),
        scope: ScopeFilter::All,
        volume_uuid: None,
        show_hidden: false,
        pinyin_enabled: true,
        sort_col: SortColumn::Modified,
        sort_order: SortOrder::Desc,
        limit: 100,
    };
    let compare = |e: &IndexEngine, opts: &SearchOptions, now, cache: &mut ScopeCountCache| {
        let counts = execute_scope_counts(e, opts, now, &cancel, 1, cache).unwrap();
        for scope in ScopeFilter::ALL_SCOPES {
            let per_scope = SearchOptions {
                scope,
                ..opts.clone()
            };
            let actual = execute_search(e, &per_scope, now, &cancel, 1, None);
            assert_eq!(
                counts[scope as usize], actual.total_matched,
                "{:?} {:?}",
                opts.query, scope
            );
        }
        counts
    };
    let before = compare(&e, &opts, 1000, &mut cache);
    assert_eq!(before, [9, 2, 1, 1, 1, 1, 1, 1]);
    opts.show_hidden = true;
    assert_eq!(
        compare(&e, &opts, 1000, &mut cache)[ScopeFilter::Document as usize],
        3
    );
    for query in [
        "bx", "ext:pdf", "!photo", "folder:", "file:", "size:>1", "dm:today", "ext:",
    ] {
        opts.query = query.into();
        compare(&e, &opts, 1000, &mut cache);
    }
    opts.query.clear();
    opts.volume_uuid = Some("absent".into());
    assert_eq!(compare(&e, &opts, 1000, &mut cache), [0; 8]);
    opts.volume_uuid = None;
    opts.show_hidden = false;
    compare(&e, &opts, 1000, &mut cache);
    let updated = [
        child("new.png", false, 5, 50),
        child("report.txt", false, 10, 100),
    ];
    assert!(e.apply_dir_refresh("DEMO", Path::new("/"), Some(&updated), 6, false));
    let after = compare(&e, &opts, 1000, &mut cache);
    assert_eq!(after, [2, 1, 0, 1, 0, 0, 0, 0]);
    // A cancelled request must leave the previous valid cache untouched.
    cancel.store(2, std::sync::atomic::Ordering::Release);
    assert!(execute_scope_counts(&e, &opts, 1000, &cancel, 1, &mut cache).is_none());
    cancel.store(1, std::sync::atomic::Ordering::Release);
    assert_eq!(cache.get(&e, &opts, 1000), Some(after));
}

#[test]
fn invalid_sidebar_query_stays_empty_after_index_edits() {
    let mut b = builder();
    b.push(
        Default::default(),
        ROOT_PARENT,
        "first.pdf",
        false,
        false,
        false,
        false,
        10,
        100,
        true,
    )
    .unwrap();
    let mut e = engine(b);
    let opts = SearchOptions {
        query: "ext:".into(),
        scope: ScopeFilter::All,
        volume_uuid: None,
        show_hidden: false,
        pinyin_enabled: true,
        sort_col: SortColumn::Modified,
        sort_order: SortOrder::Desc,
        limit: 100,
    };
    let cancel = AtomicU64::new(1);
    let mut cache = ScopeCountCache::default();
    assert_eq!(
        execute_scope_counts(&e, &opts, 1000, &cancel, 1, &mut cache),
        Some([0; 8])
    );
    let updated = [
        child("first.pdf", false, 10, 100),
        child("second.png", false, 5, 50),
    ];
    assert!(e.apply_dir_refresh("DEMO", Path::new("/"), Some(&updated), 6, false));
    assert_eq!(
        execute_scope_counts(&e, &opts, 1000, &cancel, 1, &mut cache),
        Some([0; 8])
    );
    for scope in ScopeFilter::ALL_SCOPES {
        let per_scope = SearchOptions {
            scope,
            ..opts.clone()
        };
        assert_eq!(
            execute_search(&e, &per_scope, 1000, &cancel, 1, None).total_matched,
            0
        );
    }
}

#[test]
fn utf8_queries() {
    let mut b = builder();
    b.push(
        Default::default(),
        ROOT_PARENT,
        "合同📁文件.pdf",
        false,
        false,
        false,
        false,
        10,
        10,
        true,
    )
    .unwrap();
    let e = engine(b);
    for q in ["文件", "合同", "📁", "合同📁", "ht ext:pdf"] {
        assert_eq!(run(&e, q, None).total_matched, 1, "{q}");
    }
    for q in ["!排除", "a中文", "école", "公司", "/文件/"] {
        let _ = ParsedQuery::parse(q, 1797408000);
    }
}
#[test]
fn typing_equals_pasting() {
    let mut b = builder();
    for n in [
        "A.pdf",
        "B.png",
        "Z.log",
        "draft.txt",
        "draft.pdf",
        "bar.zip",
    ] {
        b.push(
            Default::default(),
            ROOT_PARENT,
            n,
            false,
            false,
            false,
            false,
            1,
            10,
            false,
        )
        .unwrap();
    }
    let e = engine(b);
    for (prev, next) in [
        ("ext:p", "ext:pdf"),
        ("!d", "!draft"),
        ("file", "file:"),
        ("ext", "ext:pdf"),
        ("size:<1", "size:<10"),
        ("a", "a."),
        ("/dra", "/draft/"),
        ("ext:pd", "ext:pd,png"),
        ("!d", "!dra"),
    ] {
        let mut c = NarrowingCache::default();
        let _ = run(&e, prev, Some(&mut c));
        let live = run(&e, next, Some(&mut c));
        let cold = run(&e, next, None);
        assert_eq!(live.hits, cold.hits, "{prev} -> {next}");
    }
}
#[test]
fn global_sort_and_narrowing_are_complete() {
    for count in [20_000u64, 81_000] {
        let mut b = builder();
        for i in 1..=count {
            b.push(
                Default::default(),
                ROOT_PARENT,
                &format!("item{i}.rs"),
                false,
                false,
                false,
                false,
                i,
                i as i64,
                false,
            )
            .unwrap();
        }
        let e = engine(b);
        for q in ["", "item", "ext:rs"] {
            let a = run(&e, q, None);
            let sizes: Vec<u64> = a
                .hits
                .iter()
                .map(|h| e.volumes[0].node_size(h.node_id))
                .collect();
            assert_eq!(a.total_matched as u64, count);
            assert_eq!(sizes[0], count);
            assert!(sizes.windows(2).all(|p| p[0] >= p[1]));
        }
        let mut c = NarrowingCache::default();
        let _ = run(&e, "item", Some(&mut c));
        assert_eq!(run(&e, "item20000", Some(&mut c)).total_matched, 1);
    }
}
#[test]
fn directory_mtime_preserves_descendants() {
    let tmp = tempfile::tempdir().unwrap();
    let mut b = builder();
    let f = b
        .push(
            Default::default(),
            ROOT_PARENT,
            "Docs",
            true,
            false,
            false,
            false,
            0,
            20,
            false,
        )
        .unwrap();
    b.push(
        Default::default(),
        f,
        "keep.txt",
        false,
        false,
        false,
        false,
        1,
        10,
        false,
    )
    .unwrap();
    let mut e = engine(b);
    let fresh = vec![child("Docs", true, 0, 21)];
    e.apply_dir_refresh("DEMO", Path::new("/"), Some(&fresh), 6, false);
    assert_eq!(run(&e, "keep.txt", None).total_matched, 1);
    e.compact_volume(0, tmp.path()).unwrap();
    assert_eq!(run(&e, "keep.txt", None).total_matched, 1);
}
#[test]
fn stale_hits_never_resolve_to_another_file() {
    let tmp = tempfile::tempdir().unwrap();
    let mut b = builder();
    b.push(
        Default::default(),
        ROOT_PARENT,
        "A.pdf",
        false,
        false,
        false,
        false,
        11,
        10,
        false,
    )
    .unwrap();
    b.push(
        Default::default(),
        ROOT_PARENT,
        "B.pdf",
        false,
        false,
        false,
        false,
        22,
        10,
        false,
    )
    .unwrap();
    let mut e = engine(b);
    let a = run(&e, "A.pdf", None).hits[0];
    let oldb = run(&e, "B.pdf", None).hits[0];
    let fresh = vec![child("B.pdf", false, 22, 10)];
    e.apply_dir_refresh("DEMO", Path::new("/"), Some(&fresh), 7, false);
    e.compact_volume(0, tmp.path()).unwrap();
    for hit in [a, oldb] {
        assert!(materialize_row(&e, hit, &[], false, None).is_none());
    }
}
fn volume(path: PathBuf) -> sifto::platform::volumes::MountedVolume {
    sifto::platform::volumes::MountedVolume {
        uuid: "TMP".into(),
        name: "tmp".into(),
        mount_point: path,
        removable: false,
    }
}
#[test]
fn missing_root_cannot_replace_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let vol = volume(tmp.path().join("absent"));
    let out = sifto::platform::scanner::scan_volume_to_snapshot(
        &vol,
        tmp.path(),
        &[],
        false,
        false,
        &AtomicBool::new(false),
        |_| {},
    );
    assert!(out.is_err());
}
#[test]
fn hidden_ancestry() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().canonicalize().unwrap().join("source");
    fs::create_dir_all(source.join(".hidden")).unwrap();
    fs::write(source.join(".hidden/visible.txt"), "abc").unwrap();
    let out = sifto::platform::scanner::scan_volume_to_snapshot(
        &volume(source),
        tmp.path(),
        &[],
        false,
        false,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    let mut e = IndexEngine::new();
    e.replace_volume_snapshot(out, true);
    assert_eq!(run(&e, "visible", None).total_matched, 0);
}

#[test]
fn cross_volume_top_k_includes_new_delta_and_is_stable_on_expansion() {
    let mut e = IndexEngine::new();
    for disk in ["a", "b"] {
        let mut b = builder();
        b.meta.uuid = disk.into();
        for i in 0..3001 {
            b.push(
                Default::default(),
                ROOT_PARENT,
                &format!("item{i}.txt"),
                false,
                false,
                false,
                false,
                i,
                i as i64,
                true,
            )
            .unwrap();
        }
        e.replace_volume_snapshot(b.build_in_memory().unwrap(), true);
    }
    let mut listing: Vec<_> = (0..3001)
        .map(|i| child(&format!("item{i}.txt"), false, i, i as i64))
        .collect();
    listing.push(child("item9999.txt", false, 9999, 9999));
    e.apply_dir_refresh("b", Path::new("/"), Some(&listing), 7, true);
    let full = run(&e, "item", None);
    assert_eq!(full.total_matched, 6003);
    let mut cache = NarrowingCache::default();
    for limit in [1, 127, 5000, 6003] {
        let opts = SearchOptions {
            query: "item".into(),
            scope: ScopeFilter::All,
            volume_uuid: None,
            show_hidden: false,
            pinyin_enabled: true,
            sort_col: SortColumn::Size,
            sort_order: SortOrder::Desc,
            limit,
        };
        let r = execute_search(
            &e,
            &opts,
            1797408000,
            &AtomicU64::new(1),
            1,
            Some(&mut cache),
        );
        assert_eq!(r.hits, full.hits[..limit]);
        assert_eq!(r.total_matched, 6003);
        assert_eq!(
            materialize_row(&e, r.hits[0], &[], true, None)
                .unwrap()
                .name,
            "item9999.txt"
        );
        assert_eq!(run(&e, "item0.", Some(&mut cache)).total_matched, 2);
    }
}
#[test]
fn every_character_and_backspace_matches_a_fresh_query() {
    let mut b = builder();
    for n in [
        "合同📁文件.pdf",
        "报销发票.pdf",
        "report123.txt",
        "test.zip",
    ] {
        b.push(
            Default::default(),
            ROOT_PARENT,
            n,
            false,
            false,
            false,
            false,
            1024,
            1797408000,
            true,
        )
        .unwrap();
    }
    let e = engine(b);
    for q in [
        "合同📁",
        "bx fp ext:pdf",
        "file: !合同",
        "size:>1kb",
        "dm:today",
        "/report[0-9]+/",
        "ext:txt|pdf",
        "ht|bx",
        "!report !报销",
    ] {
        let mut cache = NarrowingCache::default();
        let steps: Vec<_> = q
            .char_indices()
            .map(|(i, c)| &q[..i + c.len_utf8()])
            .collect();
        for query in steps.iter().chain(steps.iter().rev()) {
            let current = run(&e, query, Some(&mut cache));
            let cold = run(&e, query, None);
            assert_eq!(current.hits, cold.hits, "{query}");
            assert_eq!(current.invalid, cold.invalid);
        }
    }
}

#[test]
fn live_prefix_matches_full_ranking_after_edits_and_eviction() {
    let mut e = IndexEngine::new();
    for disk in ["a", "b"] {
        let mut b = builder();
        b.meta.uuid = disk.into();
        for i in 0..800 {
            b.push(
                Default::default(),
                ROOT_PARENT,
                &format!("item{i}.txt"),
                false,
                false,
                false,
                false,
                i,
                i as i64,
                true,
            )
            .unwrap();
        }
        b.push(
            Default::default(),
            ROOT_PARENT,
            "folder",
            true,
            false,
            false,
            false,
            0,
            1,
            true,
        )
        .unwrap();
        e.replace_volume_snapshot(b.build_in_memory().unwrap(), true);
    }
    let mut listing: Vec<_> = (0..800)
        .map(|i| child(&format!("item{i}.txt"), false, i, i as i64))
        .collect();
    listing.push(child("folder", true, 0, 1));
    let mut queries = Vec::new();
    for (q, sort_col) in [
        ("", SortColumn::Modified),
        ("item", SortColumn::Size),
        ("!ext:png", SortColumn::Name),
        ("ext:txt", SortColumn::Relevance),
        ("dm:today", SortColumn::Modified),
        ("folder:", SortColumn::Modified),
    ] {
        for sort_order in [SortOrder::Desc, SortOrder::Asc] {
            queries.push((
                SearchOptions {
                    query: q.into(),
                    scope: ScopeFilter::All,
                    volume_uuid: None,
                    show_hidden: false,
                    pinyin_enabled: true,
                    sort_col,
                    sort_order,
                    limit: 13,
                },
                NarrowingCache::default(),
            ));
        }
    }
    let check = |e: &IndexEngine, queries: &mut Vec<(SearchOptions, NarrowingCache)>| {
        for (o, c) in queries {
            let search = |cache| execute_search(e, o, 1797408000, &AtomicU64::new(3), 3, cache);
            let expected = search(None);
            let got = search(Some(c));
            assert_eq!(got.hits, expected.hits, "{o:?}");
            assert_eq!(got.total_matched, expected.total_matched, "{o:?}");
        }
    };
    check(&e, &mut queries);
    for i in 1..=20 {
        listing[800].mtime = if i % 2 == 0 { 1_797_408_000 + i } else { i };
        listing[799].size = if i % 2 == 0 { 0 } else { 5000 };
        listing[799].mtime = i;
        listing[35].name = format!("item-{i}.txt");
        listing[12].is_hidden = i % 2 == 0;
        listing[3].name = format!("alt-{i}.png");
        assert!(e.apply_dir_refresh("b", Path::new("/"), Some(&listing), i as u64 + 10, true));
        if i % 3 != 0 {
            check(&e, &mut queries);
        }
    }
    // Unknown tail after a large removal and a new low-ranked item.
    listing.truncate(2);
    listing.push(child("item0-low.txt", false, 1, 1));
    assert!(e.apply_dir_refresh("a", Path::new("/"), Some(&listing), 100, true));
    check(&e, &mut queries);
    listing.extend((0..4200).map(|i| child(&format!("z{i}.txt"), false, i, i as i64)));
    assert!(e.apply_dir_refresh("a", Path::new("/"), Some(&listing), 101, true));
    check(&e, &mut queries);
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(e.volumes.len(), 2);
    for i in 0..e.volumes.len() {
        let generation = e.generation();
        e.compact_volume(i, dir.path()).unwrap();
        assert_ne!(e.generation(), generation);
        check(&e, &mut queries);
    }
}
