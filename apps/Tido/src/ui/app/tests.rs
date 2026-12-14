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
    assert_eq!(panels.trim(&jobs, 0, language()).len(), 1);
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
    let removed = panels.trim(&Jobs::default(), 200, language());
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].0, Mode::Space);
    let evicted = &panels.parked[&Mode::Space];
    assert_eq!(evicted.query, "demo");
    assert!(evicted.released_path.is_some());
    assert!(panels.parked[&Mode::Large].report.is_some());
    assert!(panels.trim(&Jobs::default(), 200, language()).is_empty());
}
