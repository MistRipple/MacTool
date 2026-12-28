use super::*;
fn panel_set() -> Panels {
    Panels::local("/example".into(), Mode::Space, vec![])
}
fn job(seq: u64, removing: bool) -> Job {
    Job {
        seq,
        progress: Arc::new(Progress::default()),
        kind: if removing {
            JobKind::Clean
        } else {
            JobKind::Scan
        },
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
fn permanent_delete_choice_resets_when_leaving_its_panel() {
    let mut panels = panel_set();
    panels.current.delete_mode = cleanup::DeleteMode::Permanent;
    panels.switch(Mode::Large);
    assert_eq!(
        panels.parked[&Mode::Space].delete_mode,
        cleanup::DeleteMode::Trash
    );
    panels.switch(Mode::Space);
    assert_eq!(panels.current.delete_mode, cleanup::DeleteMode::Trash);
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
        (Mode::Space, 32 * 1024 * 1024),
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
    panels.switch(Mode::Space);
    panels.current.retained = 60 * 1024 * 1024;
    panels.switch(Mode::Smart);
    let evicted = panels.trim(&jobs, REPORT_BUDGET, language());
    assert_eq!(evicted.len(), 1);
    assert!(matches!(evicted[0], ReleasedReport::Full(Mode::Space, _)));
    assert!(panels.parked[&Mode::Space].report.is_none());
}

#[test]
fn background_teardown_evicts_active_and_parked_idle_reports_and_opt_report() {
    let mut panels = panel_set();
    let mut jobs = Jobs::default();

    // Parked tab with an active selection must stay protected.
    panels.switch(Mode::Smart);
    panels.current.report = Some(Report::default());
    panels.current.retained = 64 * 1024;
    panels.current.selected.insert(0);

    // Parked tab with a running job must stay protected.
    panels.switch(Mode::Apps);
    panels.current.report = Some(Report::default());
    panels.current.retained = 128 * 1024;
    assert!(jobs.start(Mode::Apps, job(1, false)));

    // Parked Optimize tab with empty selection should evict opt_report.
    panels.switch(Mode::Optimize);
    panels.current.opt_report = Some(optimize::OptimizeReport::default());

    // Active (current) tab with no selection and no running job should be evicted cleanly.
    panels.switch(Mode::Space);
    panels.current.report = Some(Report::default());
    panels.current.retained = 12 * 1024 * 1024;
    panels.current.message = "stale".into();

    panels.parked.get_mut(&Mode::Smart).unwrap().delete_mode = cleanup::DeleteMode::Permanent;
    let (released, opt_released) = panels.evict_for_background(&jobs);
    assert_eq!(
        panels.parked[&Mode::Smart].delete_mode,
        cleanup::DeleteMode::Trash
    );
    assert_eq!(released.len(), 1);
    assert!(matches!(released[0], ReleasedReport::Full(Mode::Space, _)));
    assert_eq!(opt_released.len(), 1);

    assert!(panels.current.report.is_none());
    assert_eq!(panels.current.retained, 0);
    assert!(panels.current.message.is_empty());
    assert!(panels.parked[&Mode::Optimize].opt_report.is_none());
    assert!(panels.parked[&Mode::Smart].report.is_some());
    assert!(panels.parked[&Mode::Apps].report.is_some());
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

    let mut panels = Panels::local(root.clone(), Mode::Space, vec![]);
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
    assert!(space_report.show_space_large_files(scope.minimum));
    assert!(space_report.rows.is_empty());
    panels.current.space_large = true;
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
    assert!(!space.space_large);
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

    let mut panel = State::new(Scope::local(home.clone(), Mode::Apps), Mode::Apps);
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

    let mut panel = State::new(Scope::local(home.clone(), Mode::Large), Mode::Large);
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

#[test]
fn format_progress_status_handles_all_job_kinds_and_states() {
    let p = Progress::default();
    let (txt, step) = format_progress_status(JobKind::Scan, &p, Lang::Zh);
    assert_eq!(txt, "正在准备…");
    assert_eq!(step, None);

    p.visited.store(4200, Relaxed);
    p.set_detail("扫描项目构建产物", "Scanning project build outputs");
    let (txt, step) = format_progress_status(JobKind::Scan, &p, Lang::Zh);
    assert!(txt.contains("4,200") && txt.contains("扫描项目构建产物"));
    assert_eq!(step, None);

    p.waiting.store(true, Relaxed);
    let (txt, step) = format_progress_status(JobKind::Scan, &p, Lang::En);
    assert_eq!(txt, "Waiting for a scan slot…");
    assert_eq!(step, None);
    p.waiting.store(false, Relaxed);

    p.total.store(10, Relaxed);
    p.checked.store(3, Relaxed);
    p.set_fraction(0.35);
    p.bytes_done.store(5_000_000, Relaxed);
    p.set_detail("移至废纸篓 · cache", "Moving to Trash · cache");
    let (txt, step) = format_progress_status(JobKind::Clean, &p, Lang::Zh);
    assert!(txt.contains("正在清理 3 / 10 (35%)"));
    assert!(txt.contains("已处理 5.0 MB"));
    assert!(txt.contains("移至废纸篓 · cache"));
    assert_eq!(step, Some(350));

    let (txt_en, _) = format_progress_status(JobKind::Slim, &p, Lang::En);
    assert!(txt_en.contains("Slimming 3 / 10 (35%)"));
    assert!(txt_en.contains("Saved 5.0 MB"));

    let (txt_opt, _) = format_progress_status(JobKind::OptimizeScan, &p, Lang::Zh);
    assert!(txt_opt.contains("正在检测优化项 4 / 10 (35%)"));
    assert!(!txt_opt.contains("已处理"));
    p.set_detail("复核 · 窗口状态", "Verifying · Saved states");
    let (txt_run, _) = format_progress_status(JobKind::OptimizeApply, &p, Lang::Zh);
    assert_eq!(
        txt_run,
        "正在执行优化 · 已完成 3 / 10 (35%) · 已处理 5.0 MB · 复核 · 窗口状态"
    );

    p.bytes_done.store(0, Relaxed);
    let (txt_apply, _) = format_progress_status(JobKind::OptimizeApply, &p, Lang::En);
    assert!(txt_apply.contains("Optimizing · Completed 3 / 10 (35%)"));

    p.cancel();
    let (txt_cancel, step_cancel) = format_progress_status(JobKind::Clean, &p, Lang::Zh);
    assert_eq!(txt_cancel, "正在取消…");
    assert_eq!(step_cancel, Some(350));
}

#[test]
fn quick_look_keeps_the_report_and_selection_even_after_switching_panels() {
    for active in [true, false] {
        let mut panels = panel_set();
        panels.switch(Mode::Optimize);
        let report = |scanned_at| optimize::OptimizeReport {
            scanned_at,
            ..Default::default()
        };
        panels.finish_maintenance(5, Some(report(101)));
        panels.current.opt_selected.extend([0, 2]);
        if !active {
            panels.switch(Mode::Smart);
            panels.current.selected.insert(6);
            panels.current.seq = 9;
        }
        panels.finish_maintenance(10, None);
        let s = panels.get_mut(Mode::Optimize).unwrap();
        assert_eq!(s.opt_selected, BTreeSet::from([0, 2]));
        assert_eq!(s.opt_report.as_ref().unwrap().scanned_at, 101);
        assert_eq!(s.seq, 5);

        panels.finish_maintenance(11, Some(report(102)));
        let s = panels.get_mut(Mode::Optimize).unwrap();
        assert!(s.opt_selected.is_empty());
        assert_eq!(s.opt_report.as_ref().unwrap().scanned_at, 102);
        assert_eq!(s.seq, 11);
        if !active {
            assert_eq!(panels.current.mode, Mode::Smart);
            assert_eq!(panels.current.selected, BTreeSet::from([6]));
            assert_eq!(panels.current.seq, 9);
        }
    }
}

#[test]
fn maintenance_confirms_only_successful_background_work() {
    use super::jobs::{maintenance_indicator, optimization_feedback};
    use ToastTone::{Info, Success, Warning};
    use optimize::{OptimizeOutcome, QuickLookResult::*};
    let mut outcome = OptimizeOutcome::default();
    for (result, expected) in [
        (Refreshed, Success),
        (CacheOnly, Warning),
        (GeneratorsOnly, Warning),
        (Failed, Warning),
        (Cancelled, Info),
    ] {
        outcome.quick_look = Some(result);
        for lang in [Lang::En, Lang::Zh] {
            let (msg, tone) = optimization_feedback(&outcome, lang);
            assert!(msg.contains("QuickLook"));
            assert_eq!(tone, expected);
            assert_eq!(
                maintenance_indicator(true, 3, tone),
                InlineFeedbackState::Idle
            );
            assert_eq!(
                maintenance_indicator(false, 3, tone),
                if result == Refreshed {
                    InlineFeedbackState::Confirmed {
                        seq: 3,
                        label: None,
                    }
                } else {
                    InlineFeedbackState::Idle
                }
            );
        }
    }
    outcome.quick_look = None;
    outcome.applied = 1;
    assert_eq!(optimization_feedback(&outcome, Lang::En).1, Success);
    outcome.skipped_targets = 2;
    for l in [Lang::Zh, Lang::En] {
        let (msg, tone) = optimization_feedback(&outcome, l);
        assert_eq!(tone, Warning);
        assert!(msg.contains(l.t("任务已执行 1 · 跳过 0", "Tasks applied 1 · Skipped 0")));
        assert!(msg.contains(l.t("未处理目标 2", "Skipped targets 2")));
    }
    outcome.skipped_targets = 0;
    outcome.needs_review = true;
    let (msg, tone) = optimization_feedback(&outcome, Lang::Zh);
    assert_eq!(tone, Warning);
    assert!(msg.contains("复核"));
    outcome.cancelled = true;
    assert_eq!(optimization_feedback(&outcome, Lang::En).1, Info);
}

#[test]
fn quick_look_has_its_own_progress_and_excludes_other_work() {
    let mut jobs = Jobs::default();
    let repair = || Job {
        kind: JobKind::QuickLook,
        ..job(7, false)
    };
    assert!(jobs.start(Mode::Smart, job(6, false)));
    assert!(!jobs.start(Mode::Optimize, repair()));
    assert!(jobs.finish(Mode::Smart, 6));
    assert!(jobs.start(Mode::Optimize, repair()));
    assert!(jobs.removing());
    assert!(!jobs.start(Mode::Smart, job(8, false)));
    let progress = &jobs.0[&Mode::Optimize].progress;
    progress.total.store(2, Relaxed);
    progress.checked.store(1, Relaxed);
    assert_eq!(
        format_progress_status(JobKind::QuickLook, progress, Lang::Zh),
        ("QuickLook 刷新 · 已完成 1 / 2 (50%)".into(), Some(500))
    );
    assert!(!jobs.finish(Mode::Optimize, 6));
    assert!(jobs.finish(Mode::Optimize, 7));
}

#[test]
fn invalidation_discards_ready_optimizations_even_when_parked() {
    for mode in [Mode::Optimize, Mode::Smart] {
        let mut panels = panel_set();
        panels.switch(Mode::Optimize);
        panels.current.opt_report = Some(optimize::OptimizeReport::default());
        panels.current.opt_selected.insert(0);
        panels.switch(mode);
        panels.invalidate(&[]);
        let s = panels.get_mut(Mode::Optimize).unwrap();
        assert!(s.opt_selected.is_empty() && s.opt_report.is_none());
    }
}

#[test]
fn active_builds_require_individual_selection_and_new_activity_invalidates_an_old_scan() {
    let home = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("tido-activity-{}", std::process::id()));
    std::fs::create_dir(&home).unwrap();
    let mut panel = State::new(Scope::local(home.clone(), Mode::Dev), Mode::Dev);
    let old = std::time::UNIX_EPOCH + Duration::from_secs(now() - 14 * 86400);
    let age = |path: &Path| {
        std::fs::File::open(path)
            .unwrap()
            .set_modified(old)
            .unwrap()
    };
    for project in ["recent", "old"] {
        let base = home.join(project);
        let target = base.join("target");
        let output = target.join("debug/app.o");
        std::fs::create_dir_all(target.join("debug")).unwrap();
        std::fs::write(base.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(&output, b"object").unwrap();
        if project == "old" {
            age(&output);
        }
        std::fs::write(target.join("debug/.DS_Store"), b"finder").unwrap();
        age(&target.join("debug"));
        age(&target);
    }
    let report = scan::run(Mode::Dev, &panel.scope, &Progress::default());
    assert_eq!(report.rows.len(), 2);
    let recent = report
        .rows
        .iter()
        .position(|r| r.path.ends_with("recent/target"))
        .unwrap();
    let old = 1 - recent;
    assert!(report.rows[recent].active_build && report.rows[recent].selectable());
    assert!(!report.rows[old].active_build);
    assert!(cleanup::eligible(
        &report.rows[recent],
        &panel.scope,
        &Progress::default()
    ));
    panel.report = Some(report);
    panel.toggle_visible_selection(&[recent]);
    assert!(panel.selected.is_empty());
    panel.toggle_visible_selection(&[recent, old]);
    assert_eq!(panel.selected, BTreeSet::from([old]));
    assert!(panel.all_visible_selectable_selected(&[recent, old]));
    panel.selected.insert(recent);
    panel.delete_mode = cleanup::DeleteMode::Permanent;
    panel.toggle_visible_selection(&[recent, old]);
    assert_eq!(panel.selected, BTreeSet::from([recent]));
    assert_eq!(panel.delete_mode, cleanup::DeleteMode::Trash);
    panel.selected.clear();
    panel.review = true;
    panel.delete_mode = cleanup::DeleteMode::Permanent;
    panel.selection_changed();
    assert!(!panel.review);
    assert_eq!(panel.delete_mode, cleanup::DeleteMode::Trash);
    std::fs::write(home.join("old/target/debug/app.o"), b"rebuilt").unwrap();
    let row = &panel.report.as_ref().unwrap().rows[old];
    assert_eq!(
        cleanup::verify_row(row, &panel.scope, &Progress::default()),
        Err(cleanup::SkipReason::Changed)
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn manually_unlocked_builds_stay_individual_and_relock_on_panel_reset_or_rescan() {
    let home = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("tido-unlock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("project/target/debug")).unwrap();
    std::fs::create_dir_all(home.join("Library/LaunchAgents")).unwrap();
    std::fs::write(home.join("project/Cargo.toml"), "[package]").unwrap();
    std::fs::write(home.join("project/target/debug/app"), b"artifact").unwrap();
    std::fs::write(
        home.join("Library/LaunchAgents/broken.plist"),
        b"<invalid plist>",
    )
    .unwrap();

    let mut panels = Panels::local(home.clone(), Mode::Dev, vec![]);
    let report = scan::run(Mode::Dev, &panels.current.scope, &Progress::default());
    let index = report
        .rows
        .iter()
        .position(|row| row.path.ends_with("project/target"))
        .unwrap();
    let mut candidate = report.rows[index].clone();
    assert_eq!(candidate.hold, Some(Hold::AgentsUnknown));
    let review = cleanup::recheck_build(
        candidate.clone(),
        &panels.current.scope,
        &Progress::default(),
        Lang::En,
    )
    .unwrap();
    assert!(review.apply(&mut candidate, true));
    assert!(candidate.selectable() && candidate.temporary_unlock());
    assert!(!candidate.bulk_selectable());

    panels.current.report = Some(report);
    panels.current.report.as_mut().unwrap().rows[index] = candidate;
    assert!(!panels.current.all_visible_selectable_selected(&[index]));
    // Header action cannot select a temporary unlock by itself.
    panels.current.toggle_visible_selection(&[index]);
    assert!(panels.current.selected.is_empty());

    // Simulate the row checkbox. It is allowed only after the explicit review.
    panels.current.selected.insert(index);
    panels.current.selection_changed();
    assert!(panels.current.trash_only());
    assert!(panels.current.all_visible_selectable_selected(&[index]));
    let pending = panels.current.review_context();
    panels.current.toggle_visible_selection(&[index]);
    assert!(panels.current.selected.is_empty());
    assert!(!panels.current.trash_only());
    assert_ne!(panels.current.review_context(), pending);

    panels.current.selected.insert(index);
    panels.current.selection_changed();
    let pending = panels.current.review_context();
    panels.current.seq = panels.current.seq.wrapping_add(1);
    assert_ne!(panels.current.review_context(), pending);
    let pending = panels.current.review_context();
    panels.current.reset();
    assert_ne!(panels.current.review_context(), pending);
    assert_eq!(
        panels.current.report.as_ref().unwrap().rows[index].hold,
        Some(Hold::AgentsUnknown)
    );
    assert!(!panels.current.report.as_ref().unwrap().rows[index].selectable());

    // Switching away also invalidates a pending confirmation and re-locks the
    // temporary row, so returning to the tab cannot preserve the old grant.
    let mut candidate = panels.current.report.as_ref().unwrap().rows[index].clone();
    let review = cleanup::recheck_build(
        candidate.clone(),
        &panels.current.scope,
        &Progress::default(),
        Lang::En,
    )
    .unwrap();
    assert!(review.apply(&mut candidate, true));
    panels.current.report.as_mut().unwrap().rows[index] = candidate;
    let pending = panels.current.review_context();
    panels.switch(Mode::Large);
    panels.switch(Mode::Dev);
    assert_ne!(panels.current.review_context(), pending);
    let locked = &panels.current.report.as_ref().unwrap().rows[index];
    assert_eq!(locked.hold, Some(Hold::AgentsUnknown));
    assert!(!locked.temporary_unlock() && panels.current.selected.is_empty());

    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn navigation_exposes_every_mode_once_with_consistent_action_tags() {
    let mut seen = std::collections::HashSet::new();
    for section in NAV_SECTIONS {
        assert_eq!(section.default_mode(), section.sub_modes()[0]);
        for &mode in section.sub_modes() {
            assert_eq!(NavSection::from_mode(mode), section);
            assert_eq!(MODES[mode as usize], mode);
            assert!(seen.insert(mode));
        }
    }
    assert_eq!(seen.len(), MODES.len());
    assert_eq!(NavSection::Clean.default_mode(), Mode::Smart);
    assert_eq!(NavSection::Space.default_mode(), Mode::Space);
    assert_eq!(NavSection::Apps.default_mode(), Mode::Apps);
}

#[test]
fn clearing_one_mode_does_not_hide_another_modes_background_scan() {
    let mut states = HashMap::from([
        (Mode::Dev, InlineFeedbackState::Loading),
        (
            Mode::Smart,
            InlineFeedbackState::Confirmed {
                seq: 4,
                label: None,
            },
        ),
    ]);
    assert_eq!(
        NavSection::Clean.feedback(&states),
        InlineFeedbackState::Loading
    );
    states.remove(&Mode::Smart);
    assert_eq!(
        NavSection::Clean.feedback(&states),
        InlineFeedbackState::Loading
    );
    assert_eq!(
        NavSection::Space.feedback(&states),
        InlineFeedbackState::Idle
    );
}

#[test]
fn launch_and_recheck_never_fall_back_to_a_different_scan_root() {
    use super::jobs::FolderError;
    use std::fs;
    let home = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("tido-folders-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    let downloads = home.join("Downloads");
    let project = home.join("Projects");
    let library = home.join("Library");
    for path in [&downloads, &project, &library] {
        fs::create_dir(path).unwrap();
    }
    let mut panels = Panels::local(home.clone(), Mode::Large, vec![]);
    assert_eq!(panels.current.scope.root, downloads);
    panels.switch(Mode::Dev);
    assert_eq!(panels.current.scope.root, project);
    let scope = &panels.current.scope;
    let launch = FolderRequest::Launch(true);
    let invalid = home.join("does not exist");
    let args = parse_launch_options([
        "--panel=dev".into(),
        format!("--path={}", invalid.display()),
        "--scan".into(),
    ]);
    assert_eq!(
        launch.resolve(scope, Mode::Dev, args.root.unwrap()),
        Err(FolderError::Unavailable)
    );
    assert_eq!(
        launch.resolve(scope, Mode::Dev, library.clone()),
        Err(FolderError::Unsupported)
    );
    assert_eq!(
        launch.resolve(scope, Mode::Space, library.clone()),
        Ok(library)
    );
    let file = project.join("test.txt");
    fs::write(&file, "fixture").unwrap();
    assert_eq!(
        FolderRequest::Inspect.resolve(scope, Mode::Changes, file),
        Ok(project.clone())
    );
    let snapshot = Arc::new(history::Snapshot {
        root: downloads.clone(),
        minimum: 123,
        ignored: vec![],
    });
    let recheck = FolderRequest::Recheck(Mode::Duplicates, snapshot);
    assert_eq!(
        recheck.resolve(scope, Mode::Changes, downloads.clone()),
        Ok(downloads.clone())
    );
    fs::remove_dir(&downloads).unwrap();
    std::os::unix::fs::symlink(&project, &downloads).unwrap();
    for action in [recheck, FolderRequest::Inspect] {
        assert_eq!(
            action.resolve(scope, Mode::Changes, downloads.clone()),
            Err(FolderError::Changed)
        );
    }
    assert_eq!(scope.root, project);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn protection_changes_are_exclusive_and_resolved_as_one_selection() {
    let mut jobs = Jobs::default();
    let protect = || Job {
        kind: JobKind::Protect,
        ..job(2, false)
    };
    assert!(jobs.start(Mode::Space, job(1, false)));
    assert!(!jobs.start(Mode::Settings, protect()));
    assert!(jobs.finish(Mode::Space, 1));
    assert!(jobs.start(Mode::Settings, protect()));
    assert!(!jobs.removing());
    assert!(!jobs.start(Mode::Large, job(3, false)));
    assert!(!jobs.start(Mode::Dev, job(4, true)));
    assert!(!jobs.finish(Mode::Settings, 1));
    assert!(jobs.finish(Mode::Settings, 2));
    let dir = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("tido-protect-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let alias = dir.join("alias");
    std::os::unix::fs::symlink(&dir, &alias).unwrap();
    let progress = Progress::default();
    assert_eq!(
        resolve_protections(vec![alias.clone()], &progress),
        Some(vec![dir.clone()])
    );
    assert!(resolve_protections(vec![alias.clone(), dir.join("missing")], &progress).is_none());
    progress.cancel();
    assert!(resolve_protections(vec![alias], &progress).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn maintenance_steps_track_real_completion_in_both_languages() {
    let p = Progress::default();
    p.total.store(1, Relaxed);
    p.set_fraction(0.9);
    p.set_detail("复核", "Verifying");
    for l in [Lang::Zh, Lang::En] {
        let (scan, _) = format_progress_status(JobKind::OptimizeScan, &p, l);
        let (run, bar) = format_progress_status(JobKind::OptimizeApply, &p, l);
        assert!(scan.contains("1 / 1"));
        assert!(run.contains("0 / 1") && run.contains(l.t("复核", "Verifying")));
        assert_eq!(bar, Some(900));
        assert_eq!(maintenance_step(0, 1, false, l), l.t("已结束", "Finished"));
        assert_eq!(
            maintenance_step(1, 1, false, l),
            l.t("进行中", "In progress")
        );
        assert_eq!(maintenance_step(2, 1, false, l), l.t("等待中", "Waiting"));
        assert_eq!(
            maintenance_step(1, 1, true, l),
            l.t("正在取消…", "Cancelling…")
        );
        assert_eq!(
            maintenance_step(2, 1, true, l),
            l.t("未开始", "Not started")
        );
    }
}

#[test]
fn only_finished_maintenance_finalizes_even_if_a_late_cancel_arrives() {
    for kind in [JobKind::OptimizeApply, JobKind::QuickLook] {
        let p = Progress::default();
        assert!(!maintenance_finished(kind, &p));
        p.total.store(2, Relaxed);
        p.checked.store(1, Relaxed);
        assert!(!maintenance_finished(kind, &p));
        p.checked.store(2, Relaxed);
        assert!(maintenance_finished(kind, &p));
        assert!(!maintenance_finished(JobKind::OptimizeScan, &p));
        p.cancel();
        for l in [Lang::Zh, Lang::En] {
            let (label, bar) = format_progress_status(kind, &p, l);
            assert!(label.contains(l.t("正在整理结果", "Finalizing results")));
            assert_eq!(bar, Some(1000));
        }
    }
}

#[test]
fn zero_byte_maintenance_records_only_completed_work_and_reports_write_failures() {
    use jobs::{activity_feedback, optimization_activity};
    use optimize::{OptimizeOutcome, QuickLookResult::*};
    for l in [Lang::En, Lang::Zh] {
        for result in [Refreshed, CacheOnly, GeneratorsOnly, Failed, Cancelled] {
            let outcome = OptimizeOutcome {
                quick_look: Some(result),
                ..Default::default()
            };
            let activity = optimization_activity(&outcome, l);
            if matches!(result, Failed | Cancelled) {
                assert!(activity.is_none());
            } else {
                let entry = activity.unwrap();
                assert_eq!(entry.bytes, 0);
                assert_eq!(entry.items, 1);
                assert_eq!(entry.summary == "QuickLook", result == Refreshed);
            }
        }
        let outcome = OptimizeOutcome {
            applied: 1,
            ..Default::default()
        };
        assert_eq!(optimization_activity(&outcome, l).unwrap().bytes, 0);
        let (message, tone) = jobs::optimization_feedback(&outcome, l);
        assert_eq!(
            activity_feedback(message.clone(), tone, false, l),
            (message.clone(), ToastTone::Success)
        );
        let (warning, tone) = activity_feedback(message.clone(), tone, true, l);
        assert_eq!(tone, ToastTone::Warning);
        assert!(
            warning.starts_with(&message)
                && warning.contains(l.t("操作记录未保存", "could not be saved"))
        );
    }
}

#[test]
fn history_empty_and_error_states_are_storage_specific() {
    use render::history_notice;
    for l in [Lang::En, Lang::Zh] {
        let mut report = Report::default();
        report.activity = Some(vec![]);
        let notice = |r: &Report, filter| history_notice(r, filter, l).unwrap();
        let idle = notice(&report, ChangeFilter::Activity);
        let empty = notice(&report, ChangeFilter::All);
        assert_ne!(idle.1, empty.1);
        report.notice = SnapshotNotice::StoreError;
        assert_eq!(idle, notice(&report, ChangeFilter::Activity));
        let damaged = notice(&report, ChangeFilter::All);
        assert_ne!(damaged.0, empty.0);
        report.activity = None;
        let failed = notice(&report, ChangeFilter::Activity);
        assert_eq!(failed.0, damaged.0);
        assert_ne!(failed.1, damaged.1);
        report.activity = Some(vec![oplog::OpEntry::new(
            oplog::OpKind::Optimize,
            "QuickLook",
            1,
            0,
        )]);
        assert!(history_notice(&report, ChangeFilter::Activity, l).is_none());
    }
}

#[test]
fn clearing_history_excludes_workers_that_might_replace_it() {
    let mut jobs = Jobs::default();
    let clear = || Job {
        kind: JobKind::ClearHistory,
        ..job(2, false)
    };
    assert!(jobs.start(Mode::Space, job(1, false)));
    assert!(!jobs.start(Mode::Changes, clear()));
    assert!(jobs.finish(Mode::Space, 1));
    assert!(jobs.start(Mode::Changes, clear()));
    assert!(jobs.removing());
    assert!(!jobs.start(Mode::Smart, job(3, false)));
    assert!(jobs.finish(Mode::Changes, 2));
    assert!(jobs.start(Mode::Smart, job(4, false)));
}
