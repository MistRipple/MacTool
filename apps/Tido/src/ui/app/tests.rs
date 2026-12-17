use super::*;
fn panel_set() -> Panels {
    Panels {
        current: State::new("/example".into(), Mode::Space, vec![]),
        parked: HashMap::new(),
    }
}
fn job(seq: u64, removing: bool) -> Job {
    Job {
        seq,
        progress: Arc::new(Progress::default()),
        removing,
    }
}
#[test]
fn background_completion_uses_its_own_panel_and_preserves_other_work() {
    let mut panels = panel_set();
    let mut jobs = Jobs::default();
    assert!(jobs.start(Mode::Space, job(1, false)));
    panels.current.map = false;
    panels.current.scope.root = "/example/dir".into();
    panels.switch(Mode::Large);
    panels.current.scroll_y = 307.5;
    panels.current.sort.select(sort::Field::Time);
    panels.current.query = "abc".into();
    panels.current.selected.insert(5);
    assert!(jobs.finish(Mode::Space, 1));
    panels.get_mut(Mode::Space).unwrap().report = Some(Report::default());
    assert_eq!(panels.current.mode, Mode::Large);
    assert!(panels.current.report.is_none());
    panels.switch(Mode::Space);
    assert!(panels.current.report.is_some());
    assert!(!panels.current.map);
    assert_eq!(panels.current.path(), Path::new("/example/dir"));
    panels.switch(Mode::Large);
    assert_eq!(panels.current.query, "abc");
    assert_eq!(panels.current.scroll_y, 307.5);
    assert_eq!(panels.current.sort.field, sort::Field::Time);
    assert!(panels.current.selected.contains(&5));
}
#[test]
fn history_restores_its_threshold_and_keeps_current_protection() {
    let mut panels = panel_set();
    panels.current.scope.ignored = vec![PathBuf::from("/example/protected")];
    panels.current.scope.minimum = 99;
    panels.switch(Mode::Large);
    panels.current.report = Some(Report::default());
    panels.current.selected.insert(0);
    panels.switch(Mode::Space);
    let frame = history::Snapshot {
        root: "/example/other".into(),
        minimum: 1234,
        ignored: vec![],
    };
    assert!(panels.prepare_recheck(Mode::Large, Some(frame.root.clone()), Some(&frame)));
    assert_eq!(panels.current.scope.root, frame.root);
    assert_eq!(panels.current.scope.minimum, 1234);
    assert_eq!(
        panels.current.scope.ignored,
        vec![PathBuf::from("/example/protected")]
    );
    assert!(panels.current.report.is_none() && panels.current.selected.is_empty());
    panels.switch(Mode::Space);
    assert_eq!(panels.current.scope.minimum, 99);
}
#[test]
fn review_scroll_is_independent_and_reset_clears_both_positions() {
    let mut panel = panel_set().current;
    *panel.offset() = 1550.;
    panel.review = true;
    assert_eq!(*panel.offset(), 0.);
    *panel.offset() = 245.;
    panel.review = false;
    assert_eq!(*panel.offset(), 1550.);
    panel.reset();
    assert_eq!(panel.scroll_y, 0.);
    assert_eq!(panel.review_y, 0.);
}
#[test]
fn overlapping_scans_have_separate_cancellation_and_generation_guards() {
    let mut jobs = Jobs::default();
    assert!(jobs.start(Mode::Space, job(1, false)));
    assert!(!jobs.start(Mode::Space, job(2, false)));
    assert!(jobs.start(Mode::Duplicates, job(3, false)));
    jobs.0[&Mode::Space].progress.cancel();
    assert!(!jobs.0[&Mode::Duplicates].progress.stop());
    assert!(jobs.finish(Mode::Space, 1));
    assert!(jobs.start(Mode::Space, job(4, false)));
    assert!(!jobs.finish(Mode::Space, 1));
    assert!(jobs.running(Mode::Space) && jobs.running(Mode::Duplicates));
    assert!(jobs.finish(Mode::Space, 4));
    assert!(jobs.finish(Mode::Duplicates, 3));
    assert!(jobs.0.is_empty());
}
#[test]
fn mutating_jobs_are_exclusive_but_not_navigation() {
    let mut panels = panel_set();
    let mut jobs = Jobs::default();
    assert!(jobs.start(Mode::Space, job(1, false)));
    assert!(!jobs.start(Mode::Smart, job(2, true)));
    assert!(jobs.finish(Mode::Space, 1));
    assert!(jobs.start(Mode::Smart, job(3, true)));
    panels.switch(Mode::Settings);
    assert_eq!(panels.current.mode, Mode::Settings);
    assert!(!jobs.start(Mode::Large, job(4, false)));
    assert!(jobs.finish(Mode::Smart, 3));
}
#[test]
fn launch_options_ignore_mac_psn_and_parse_panel_and_scan() {
    let dir = std::env::temp_dir();
    let opts = parse_launch_options([
        "-psn_0_12345".into(),
        "--panel".into(),
        "duplicates".into(),
        "--path".into(),
        dir.to_string_lossy().into_owned(),
        "--scan".into(),
    ]);
    assert_eq!(opts.panel, Some(Mode::Duplicates));
    assert_eq!(opts.root.as_deref(), Some(dir.as_path()));
    assert!(opts.auto_scan);
}

#[test]
fn pressure_preserves_active_selected_and_scanning_panels() {
    let mut panels = panel_set();
    let mut jobs = Jobs::default();
    for mode in [Mode::Space, Mode::Large, Mode::Duplicates, Mode::Smart] {
        panels.switch(mode);
        panels.current.report = Some(Report::default());
        panels.current.retained = 100;
    }
    panels
        .parked
        .get_mut(&Mode::Large)
        .unwrap()
        .selected
        .insert(0);
    jobs.0.insert(Mode::Duplicates, job(1, false));
    let removed = panels.trim(&jobs, 0, language());
    assert_eq!(removed.len(), 1);
    assert!(matches!(removed[0], ReleasedReport::Full(Mode::Space, _)));
    assert!(panels.current.report.is_some());
    assert!(panels.parked[&Mode::Space].report.is_none());
    assert!(panels.parked[&Mode::Large].report.is_some());
    assert!(panels.parked[&Mode::Duplicates].report.is_some());
}

#[test]
fn budget_evicts_oldest_unselected_report_and_keeps_view_context() {
    let mut panels = panel_set();
    for mode in [Mode::Space, Mode::Large, Mode::Smart] {
        panels.switch(mode);
        panels.current.report = Some(Report::default());
        panels.current.query = "demo".into();
        panels.current.retained = 100;
    }
    panels.parked.get_mut(&Mode::Space).unwrap().last_visit =
        Instant::now() - Duration::from_secs(5);
    let removed = panels.trim(&Jobs::default(), 100, language());
    assert_eq!(removed.len(), 1);
    assert!(matches!(removed[0], ReleasedReport::Full(Mode::Space, _)));
    let evicted = &panels.parked[&Mode::Space];
    assert_eq!(evicted.query, "demo");
    assert!(evicted.released_path.is_some());
    assert!(panels.parked[&Mode::Large].report.is_some());
    assert!(panels.trim(&Jobs::default(), 100, language()).is_empty());
}

#[test]
fn switching_tabs_preserves_large_space_and_other_reports_under_default_budget() {
    let mut panels = panel_set();
    let jobs = Jobs::default();
    let sizes = [
        (Mode::Smart, 64 * 1024),
        (Mode::Space, 90 * 1024 * 1024),
        (Mode::Large, 256 * 1024),
        (Mode::Duplicates, 512 * 1024),
    ];
    for (mode, retained) in sizes {
        panels.switch(mode);
        panels.current.report = Some(Report::default());
        panels.current.retained = retained;
        assert!(panels.trim(&jobs, REPORT_BUDGET, language()).is_empty());
    }
    for (mode, _) in sizes {
        panels.switch(mode);
        assert!(panels.trim(&jobs, REPORT_BUDGET, language()).is_empty());
        assert!(panels.current.report.is_some(), "{mode:?} lost its report");
    }
}

#[test]
fn pressure_releases_space_index_while_preserving_visible_rows_and_lightweight_tabs() {
    let root = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("tido-ui-pressure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("proj/sub")).unwrap();
    std::fs::write(root.join("proj/sub/file.bin"), vec![7u8; 4096]).unwrap();

    let mut panels = Panels {
        current: State::new(root.clone(), Mode::Space, vec![]),
        parked: HashMap::new(),
    };
    let mut scope = Scope::local(root.clone(), Mode::Space);
    scope.root = root.clone();
    let mut space_report = scan::run(Mode::Space, &scope, &Progress::default());
    let proj_idx = space_report
        .rows
        .iter()
        .position(|r| r.kind == Kind::Folder)
        .unwrap();
    assert!(space_report.enter(proj_idx));
    let expected_path = space_report.space_path().unwrap().to_path_buf();
    let expected_rows = space_report.rows.len();
    panels.current.report = Some(space_report);
    panels.current.retained = 60 * 1024 * 1024;

    panels.switch(Mode::Smart);
    panels.current.report = Some(Report::default());
    panels.current.retained = 48 * 1024;

    panels.switch(Mode::Apps);
    panels.current.report = Some(Report::default());
    panels.current.retained = 128 * 1024;

    // Even a large active panel must not cause lightweight parked tabs to be evicted.
    panels.switch(Mode::Large);
    panels.current.report = Some(Report::default());
    panels.current.retained = 50 * 1024 * 1024;

    let released = panels.trim(&Jobs::default(), PRESSURE_REPORT_BUDGET, language());
    assert_eq!(released.len(), 1);
    assert!(matches!(released[0], ReleasedReport::SpaceIndex(_)));

    assert!(panels.parked[&Mode::Smart].report.is_some());
    assert!(panels.parked[&Mode::Apps].report.is_some());
    let space = &panels.parked[&Mode::Space];
    let space_r = space.report.as_ref().unwrap();
    assert!(!space_r.has_space_index());
    assert_eq!(space_r.rows.len(), expected_rows);
    assert_eq!(space.path(), expected_path.as_path());
    assert!(space.can_go_back());
    assert!(space.retained < 1024 * 1024);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn trim_reclaims_heavy_reports_before_lightweight_tabs() {
    let mut panels = panel_set();
    for (mode, retained) in [
        (Mode::Smart, 48 * 1024),
        (Mode::Apps, 128 * 1024),
        (Mode::Duplicates, 20 * 1024 * 1024),
        (Mode::Large, 0),
    ] {
        panels.switch(mode);
        if retained > 0 {
            panels.current.report = Some(Report::default());
            panels.current.retained = retained;
        }
    }
    let now = Instant::now();
    panels.parked.get_mut(&Mode::Smart).unwrap().last_visit = now - Duration::from_secs(30);
    panels.parked.get_mut(&Mode::Apps).unwrap().last_visit = now - Duration::from_secs(20);
    panels.parked.get_mut(&Mode::Duplicates).unwrap().last_visit = now - Duration::from_secs(1);

    let removed = panels.trim(&Jobs::default(), PRESSURE_REPORT_BUDGET, language());
    assert_eq!(removed.len(), 1);
    assert!(matches!(
        removed[0],
        ReleasedReport::Full(Mode::Duplicates, _)
    ));
    assert!(panels.parked[&Mode::Smart].report.is_some());
    assert!(panels.parked[&Mode::Apps].report.is_some());
}

#[test]
fn unviewed_background_completion_is_protected_until_visited() {
    let mut panels = panel_set();
    panels.switch(Mode::Large);
    panels.current.report = Some(Report::default());
    panels.current.retained = 10 * 1024 * 1024;
    panels.switch(Mode::Smart);
    panels.parked.get_mut(&Mode::Large).unwrap().unviewed = true;

    assert!(
        panels
            .trim(&Jobs::default(), PRESSURE_REPORT_BUDGET, language())
            .is_empty()
    );
    assert!(panels.parked[&Mode::Large].report.is_some());

    // Visiting the panel clears `unviewed`; parking it again allows pressure eviction if over budget.
    panels.switch(Mode::Large);
    assert!(!panels.current.unviewed);
    panels.switch(Mode::Smart);
    let removed = panels.trim(&Jobs::default(), PRESSURE_REPORT_BUDGET, language());
    assert_eq!(removed.len(), 1);
    assert!(matches!(removed[0], ReleasedReport::Full(Mode::Large, _)));
}

#[test]
fn deselecting_filtered_app_cascades_hidden_related_rows() {
    let home = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("tido-ui-sel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let plist = home.join("Applications/Alpha.app/Contents/Info.plist");
    std::fs::create_dir_all(plist.parent().unwrap()).unwrap();
    std::fs::write(
        &plist,
        r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.example.alpha</string></dict></plist>"#,
    )
    .unwrap();
    let pref = home.join("Library/Preferences/dev.example.alpha.plist");
    std::fs::create_dir_all(pref.parent().unwrap()).unwrap();
    std::fs::write(&pref, b"pref").unwrap();

    let mut scope = Scope::local(home.clone(), Mode::Apps);
    scope.apps = vec![home.join("Applications")];
    scope.owners.clear();
    let report = scan::run(Mode::Apps, &scope, &Progress::default());
    assert_eq!(report.rows.len(), 2);
    assert_eq!(report.rows[0].kind, Kind::App);
    assert_eq!(report.rows[1].kind, Kind::Related);

    let mut panel = State::new(home.clone(), Mode::Apps, vec![]);
    panel.report = Some(report);
    panel.selected.extend([0, 1]);
    // Search matches only the app bundle (index 0), hiding its related row (index 1).
    panel.toggle_visible_selection(&[0]);
    assert!(panel.selected.is_empty());
    assert!(!panel.review);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn now_date_marks_missing_timestamps_explicitly() {
    assert_eq!(now_date(0), "—");
    assert_eq!(now_date(-100), "—");
    assert_ne!(now_date(1_700_000_000), "—");
}

#[test]
fn invalidate_returns_evicted_reports_and_resets_retained() {
    let mut panels = panel_set();
    panels.current.report = Some(Report::default());
    panels.current.retained = 512;
    panels.switch(Mode::Large);
    panels.current.report = Some(Report::default());
    panels.current.retained = 1024;
    let dropped = panels.invalidate(&[PathBuf::from("/example/keep")]);
    assert_eq!(dropped.len(), 2);
    assert_eq!(panels.current.retained, 0);
    assert_eq!(panels.parked[&Mode::Space].retained, 0);
}

#[test]
fn large_category_and_scope_filters_preserve_cross_filter_selection() {
    assert_eq!(
        large_category(Path::new("/a/movie.MP4")),
        LargeFilter::Video
    );
    assert_eq!(
        large_category(Path::new("/a/Xcode.xip")),
        LargeFilter::PackageArchive
    );
    assert_eq!(
        large_category(Path::new("/a/archive.tar.gz")),
        LargeFilter::PackageArchive
    );
    assert_eq!(
        large_category(Path::new("/a/dataset.parquet")),
        LargeFilter::Other
    );

    let home = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("tido-ui-large-filter-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("Downloads")).unwrap();
    std::fs::write(home.join("Downloads/clip.mov"), vec![1u8; 4096]).unwrap();
    std::fs::write(home.join("Downloads/bundle.zip"), vec![2u8; 4096]).unwrap();
    std::fs::write(home.join("Downloads/raw.bin"), vec![3u8; 4096]).unwrap();

    let mut scope = Scope::local(home.clone(), Mode::Large);
    scope.minimum = 2048;
    let report = scan::run(Mode::Large, &scope, &Progress::default());
    assert_eq!(report.rows.len(), 3);

    let mut panel = State::new(home.clone(), Mode::Large, vec![]);
    panel.report = Some(report);
    let vid_idx = panel
        .report
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .position(|r| r.name() == "clip.mov")
        .unwrap();
    panel.selected.insert(vid_idx);

    panel.large_filter = LargeFilter::PackageArchive;
    let visible = panel.visible(Lang::Zh);
    assert_eq!(visible.len(), 1);
    assert_eq!(
        panel.report.as_ref().unwrap().rows[visible[0]].name(),
        "bundle.zip"
    );
    // Selection in Videos remains intact across filter switches and is counted in total selected.
    assert!(panel.selected.contains(&vid_idx));
    let _ = std::fs::remove_dir_all(&home);
}
