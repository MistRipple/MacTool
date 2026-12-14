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
        if v.jobs.borrow().running(mode) {
            panels.switch(mode);
            drop(panels);
            self.render();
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
        self.render();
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
        let v = self.ivars();
        let mut s = self.state();
        let mode = s.mode;
        let scope = s.scope.clone();
        let restore = s
            .released_path
            .clone()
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
            self.render();
            return;
        }
        v.seq.set(seq);
        s.seq = seq;
        drop(s);
        self.indicate(mode, InlineFeedbackState::Loading);
        self.progress(mode, seq);
        std::thread::spawn(move || {
            objc2::rc::autoreleasepool(|_| {
                let start = Instant::now();
                let (report, outcome) = if removing {
                    (None, Some(cleanup::apply(&rows, &scope, &p)))
                } else {
                    let mut r = scan::run(mode, &scope, &p);
                    // Keep a cancelled fast scan out of the on-disk history as well.
                    std::thread::sleep(Duration::from_millis(420).saturating_sub(start.elapsed()));
                    if !p.stop() && mode != Mode::Changes {
                        r.warning = history::record(&scope, mode, &r).is_err()
                    }
                    if !p.stop() && mode == Mode::Space {
                        r.restore_path(&restore)
                    }
                    r.rows.shrink_to_fit();
                    (Some(r), None)
                };
                std::thread::sleep(Duration::from_millis(420).saturating_sub(start.elapsed()));
                let retained = report.as_ref().map_or(0, Report::retained_bytes);
                later(0, move |c| {
                    let v = c.ivars();
                    if !v.jobs.borrow_mut().finish(mode, seq) {
                        return;
                    }
                    let l = language();
                    let mut panels = v.panels.borrow_mut();
                    let active = panels.current.mode == mode;
                    if removing {
                        panels.invalidate(&scope.ignored)
                    }
                    let Some(s) = panels.get_mut(mode) else {
                        return;
                    };
                    if !removing && s.scope != scope {
                        drop(panels);
                        c.indicate(mode, InlineFeedbackState::Idle);
                        if active {
                            c.render()
                        }
                        return;
                    }
                    let mut ok = !p.stop();
                    let mut problems = String::new();
                    let mut finish_toast: Option<(String, ToastTone)> = None;
                    if let Some(o) = outcome {
                        s.reset();
                        s.report = None;
                        let skipped = o.failed.len()
                            + rows.len().saturating_sub(o.moved.len() + o.failed.len());
                        s.message = format!(
                            "{} {} · {}  /  {} {}",
                            l.t("已移至废纸篓", "In Trash"),
                            o.moved.len(),
                            size(o.bytes),
                            l.t("跳过或失败", "Skipped or failed"),
                            skipped
                        );
                        finish_toast = Some((
                            format!(
                                "{} {} {} · {}",
                                l.t("已移至废纸篓", "Moved to Trash"),
                                o.moved.len(),
                                l.t("项", "items"),
                                size(o.bytes)
                            ),
                            if skipped == 0 {
                                ToastTone::Success
                            } else {
                                ToastTone::Warning
                            },
                        ));
                        ok &= o.failed.is_empty();
                        if !o.failed.is_empty() {
                            problems = o
                                .failed
                                .iter()
                                .take(6)
                                .map(|p| p.display().to_string())
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                    } else if ok {
                        // Changes refreshes on every visit. Keep the user's place and filter.
                        if mode == Mode::Changes || s.released_path.take().is_some() {
                            s.message.clear();
                        } else {
                            s.reset();
                        }
                        s.retained = retained;
                        s.report = report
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
                    if active || removing {
                        c.render()
                    }
                    if active && let Some((msg, tone)) = finish_toast {
                        c.show_toast(msg, tone);
                    }
                    if active && !problems.is_empty() && v.window.isVisible() {
                        show_alert(l.t("部分项目未移动","Some items were skipped"),&format!("{}\n\n{problems}",l.t("文件可能已改变、正在使用或没有权限。请重新扫描。最多显示六项。","Files may have changed, be in use or require access. Rescan to retry. Showing up to six.")),NSAlertStyle::Warning,l.t("好","OK"),c.mtm());
                    }
                    if ok && !active {
                        // Background scan completed in another panel: show brief green check in sidebar.
                        c.indicate(mode, InlineFeedbackState::Confirmed { seq, label: None });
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
                    } else {
                        c.indicate(mode, InlineFeedbackState::Idle);
                    }
                    if !v.window.isVisible()
                        && !v.window.isMiniaturized()
                        && !c.busy()
                        && !updater_ui::busy()
                    {
                        NSApplication::sharedApplication(c.mtm()).terminate(None)
                    }
                });
            })
        });
    }
}
