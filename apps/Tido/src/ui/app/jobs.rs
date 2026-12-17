use super::*;

impl Controller {
    pub(super) fn inspect_snapshot(
        &self,
        mode: Mode,
        root: Option<PathBuf>,
        snapshot: Option<&history::Snapshot>,
    ) {
        let v = self.ivars();
        let l = language();
        let mut panels = v.panels.borrow_mut();
        let prev_mode = panels.current.mode;
        if v.jobs.borrow().running(mode) {
            panels.switch(mode);
            drop(panels);
            if prev_mode != mode && v.jobs.borrow().running(prev_mode) {
                self.indicate(prev_mode, InlineFeedbackState::Loading);
            }
            self.indicate(mode, InlineFeedbackState::Idle);
            self.update_sidebar_selection(mode);
            self.render_body();
            if let Some(job) = v.jobs.borrow().0.get(&mode) {
                self.show_progress(job);
            }
            self.show_toast(
                l.t(
                    "已返回正在扫描的目录，完成后可复查历史记录",
                    "Scan still running. Revisit this snapshot after it finishes.",
                ),
                ToastTone::Info,
            );
            return;
        }
        if root
            .as_ref()
            .is_some_and(|p| !p.is_dir() || p.canonicalize().ok().as_ref() != Some(p))
        {
            drop(panels);
            self.show_toast(
                l.t("原目录已变更，无法复查", "Original folder has changed"),
                ToastTone::Warning,
            );
            return;
        }
        let changed = panels.prepare_recheck(mode, root, snapshot);
        drop(panels);
        self.update_sidebar_selection(mode);
        self.render_body();
        self.launch(vec![]);
        if changed {
            self.show_toast(
                l.t(
                    "保护路径已变化，本次使用当前保护规则",
                    "Protected paths changed. Using current protections.",
                ),
                ToastTone::Info,
            );
        }
    }
    pub(super) fn launch(&self, rows: Vec<Row>) {
        self.launch_with_restore(rows, None);
    }
    pub(super) fn launch_with_restore(&self, rows: Vec<Row>, restore_override: Option<PathBuf>) {
        let v = self.ivars();
        let mut s = self.state();
        let mode = s.mode;
        let scope = s.scope.clone();
        let navigated = restore_override.is_some();
        let restore = restore_override
            .or_else(|| s.released_path.clone())
            .unwrap_or_else(|| s.path().to_path_buf());
        let removing = !rows.is_empty();
        let p = Arc::new(Progress::default());
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            mode,
            Job {
                seq,
                progress: p.clone(),
                removing,
            },
        ) {
            s.message = language()
                .t("请等待清理任务完成。", "Wait for cleanup to finish.")
                .into();
            drop(s);
            self.render_body();
            return;
        }
        v.seq.set(seq);
        s.seq = seq;
        drop(s);
        // Active tab shows its primary spinner inside the body; keep the sidebar free of
        // a duplicate animated indicator until the user switches to another tab.
        self.indicate(mode, InlineFeedbackState::Idle);
        // Re-render current body so mutating controls disable cleanly during active scans/cleanup.
        self.render_body();
        self.progress(mode, seq);
        std::thread::spawn(move || {
            if !removing {
                scan::set_utility_qos();
            }
            objc2::rc::autoreleasepool(|_| {
                let start = Instant::now();
                let wait_feedback = |prog: &Progress, start: Instant| {
                    let wait = Duration::from_millis(420).saturating_sub(start.elapsed());
                    let step = Duration::from_millis(30);
                    let deadline = Instant::now() + wait;
                    while !prog.stop() {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        std::thread::sleep(rem.min(step));
                    }
                };
                let (report, outcome) = if removing {
                    let out = cleanup::apply(&rows, &scope, &p);
                    wait_feedback(&p, start);
                    (None, Some(out))
                } else {
                    let mut r = scan::run(mode, &scope, &p);
                    // Keep quick interactive feedback visible (~420 ms) and keep a
                    // cancelled fast scan out of on-disk history without delaying Changes.
                    if mode != Mode::Changes {
                        wait_feedback(&p, start);
                    }
                    if !p.stop() && mode != Mode::Changes {
                        r.notice = match history::record(&scope, mode, &r) {
                            Ok(()) => SnapshotNotice::None,
                            Err(notice) => notice,
                        };
                    }
                    if !p.stop() && mode == Mode::Space {
                        r.restore_path(&restore)
                    }
                    r.rows.shrink_to_fit();
                    (Some(r), None)
                };
                let retained = report.as_ref().map_or(0, Report::retained_bytes);
                later(0, move |c| {
                    let v = c.ivars();
                    if !v.jobs.borrow_mut().finish(mode, seq) {
                        return;
                    }
                    let l = language();
                    let moved_any = outcome.as_ref().is_some_and(|o| !o.moved.is_empty());
                    if removing && moved_any {
                        c.invalidate_panels(&scope.ignored);
                    }
                    let mut panels = v.panels.borrow_mut();
                    let active = panels.current.mode == mode;
                    let Some(s) = panels.get_mut(mode) else {
                        return;
                    };
                    if !removing && s.scope != scope {
                        drop(panels);
                        c.indicate(mode, InlineFeedbackState::Idle);
                        if active {
                            c.render_body();
                        }
                        return;
                    }
                    let mut ok = !p.stop();
                    let mut problems = String::new();
                    let mut finish_toast: Option<(String, ToastTone)> = None;
                    if let Some(o) = outcome {
                        if !o.moved.is_empty() {
                            s.clear_report();
                        }
                        let unprocessed = rows.len().saturating_sub(o.moved.len() + o.failed.len());
                        if o.cancelled {
                            s.message = format!(
                                "{} · {} {} ({}) · {} {}",
                                l.t("已取消剩余清理", "Cleanup cancelled"),
                                l.t("已移至废纸篓", "In Trash"),
                                o.moved.len(),
                                size(o.bytes),
                                l.t("未处理", "Remaining"),
                                unprocessed
                            );
                            finish_toast = Some((
                                format!(
                                    "{} · {} {} {}",
                                    l.t("已取消清理", "Cleanup cancelled"),
                                    l.t("已移至废纸篓", "In Trash"),
                                    o.moved.len(),
                                    l.t("项", "items")
                                ),
                                ToastTone::Info,
                            ));
                        } else {
                            let failed_cnt = o.failed.len();
                            s.message = format!(
                                "{} {} · {}  /  {} {}",
                                l.t("已移至废纸篓", "In Trash"),
                                o.moved.len(),
                                size(o.bytes),
                                l.t("跳过或失败", "Skipped or failed"),
                                failed_cnt
                            );
                            finish_toast = Some((
                                format!(
                                    "{} {} {} · {}",
                                    l.t("已移至废纸篓", "Moved to Trash"),
                                    o.moved.len(),
                                    l.t("项", "items"),
                                    size(o.bytes)
                                ),
                                if failed_cnt == 0 {
                                    ToastTone::Success
                                } else {
                                    ToastTone::Warning
                                },
                            ));
                        }
                        ok &= !o.cancelled && o.failed.is_empty();
                        if !o.failed.is_empty() {
                            problems = o
                                .failed
                                .iter()
                                .take(6)
                                .map(|f| {
                                    let name = f
                                        .path
                                        .file_name()
                                        .unwrap_or(f.path.as_os_str())
                                        .to_string_lossy();
                                    format!(
                                        "• {name} — {}\n  {}",
                                        f.reason.describe(l),
                                        f.path.display()
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                    } else if ok {
                        // Changes refreshes on every visit. Keep the user's place and filter
                        // unless this scan explicitly navigated to another Space subfolder.
                        if !navigated && (mode == Mode::Changes || s.released_path.take().is_some())
                        {
                            s.message.clear();
                        } else {
                            s.reset();
                        }
                        s.last_visit = Instant::now();
                        s.unviewed = !active && mode != Mode::Changes;
                        s.retained = retained;
                        s.report = report;
                    } else {
                        s.message = l
                            .t("已取消，保留原有结果", "Cancelled. Previous results kept.")
                            .to_string();
                        finish_toast =
                            Some((l.t("已取消扫描", "Scan cancelled").into(), ToastTone::Info));
                    }
                    drop(panels);
                    c.limit_reports(REPORT_BUDGET);
                    // Large scan frontiers and deduplication maps have been dropped by now.
                    if p.visited.load(Relaxed) >= 10_000 {
                        mistkit::memory::release_unused_pages();
                    }
                    if removing {
                        c.refresh_disk_space();
                    }
                    if active || removing {
                        c.render_body();
                    }
                    if (active || removing)
                        && let Some((msg, tone)) = finish_toast
                    {
                        c.show_toast(msg, tone);
                    }
                    if (active || removing) && !problems.is_empty() && v.window.isVisible() {
                        show_alert(
                            l.t("部分项目未移动", "Some items were skipped"),
                            &format!(
                                "{}\n\n{problems}",
                                l.t(
                                    "以下项目未能移至废纸篓（最多显示六项）。请按原因处理后重新扫描：",
                                    "The following items were not moved to Trash (showing up to six). Resolve and rescan:"
                                )
                            ),
                            NSAlertStyle::Warning,
                            l.t("好", "OK"),
                            c.mtm(),
                        );
                    }
                    if ok && !active {
                        // Keep green check on completed background scans until the user visits
                        // that tab; brief confirmation for background cleanup or Changes.
                        c.indicate(mode, InlineFeedbackState::Confirmed { seq, label: None });
                        if removing || mode == Mode::Changes {
                            later(1300, move |c| {
                                let v = c.ivars();
                                let panels = v.panels.borrow();
                                let panel = if panels.current.mode == mode {
                                    Some(&panels.current)
                                } else {
                                    panels.parked.get(&mode)
                                };
                                if panel.is_some_and(|p| p.seq == seq) {
                                    c.indicate(mode, InlineFeedbackState::Idle);
                                }
                            });
                        }
                    } else {
                        c.indicate(mode, InlineFeedbackState::Idle);
                    }
                    if v.quit_pending.get() && !c.busy() {
                        NSApplication::sharedApplication(c.mtm()).terminate(None);
                        return;
                    }
                    if !v.window.isVisible() && !v.window.isMiniaturized() && !c.busy() {
                        if updater_ui::busy() {
                            later(500, wait_for_close);
                        } else {
                            NSApplication::sharedApplication(c.mtm()).terminate(None);
                        }
                    }
                });
            })
        });
    }
}
