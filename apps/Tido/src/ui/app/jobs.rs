use super::*;

pub(super) enum FolderRequest {
    Launch(bool),
    Choose,
    Location,
    Inspect,
    Recheck(Mode, Arc<history::Snapshot>),
}

#[derive(Debug, PartialEq)]
pub(super) enum FolderError {
    Unavailable,
    Unsupported,
    Changed,
}

impl FolderRequest {
    pub(super) fn resolve(
        &self,
        scope: &Scope,
        current: Mode,
        mut path: PathBuf,
    ) -> Result<PathBuf, FolderError> {
        let mode = match self {
            Self::Recheck(mode, _) => *mode,
            Self::Inspect | Self::Location => Mode::Space,
            _ => current,
        };
        if !mode.folder() {
            return Err(FolderError::Unsupported);
        }
        if matches!(self, Self::Inspect) && !path.is_dir() && !path.pop() {
            return Err(FolderError::Unavailable);
        }
        let canonical = path
            .canonicalize()
            .ok()
            .filter(|p| p.is_dir())
            .ok_or(FolderError::Unavailable)?;
        // A historical location must not silently follow a new symlink.
        if matches!(self, Self::Recheck(..) | Self::Inspect)
            && canonical.as_os_str() != path.as_os_str()
        {
            return Err(FolderError::Changed);
        }
        if !scan::folder_supported(scope, mode, &canonical) {
            return Err(FolderError::Unsupported);
        }
        Ok(canonical)
    }
}

pub(super) fn activity_feedback(
    mut msg: String,
    tone: ToastTone,
    failed: bool,
    l: Lang,
) -> (String, ToastTone) {
    if failed {
        msg.push_str(l.t(" · 操作记录未保存", " · Activity could not be saved"));
        (msg, ToastTone::Warning)
    } else {
        (msg, tone)
    }
}

pub(super) fn optimization_activity(
    outcome: &optimize::OptimizeOutcome,
    l: Lang,
) -> Option<oplog::OpEntry> {
    use optimize::QuickLookResult::*;
    let (summary, items) = match outcome.quick_look {
        Some(Refreshed) => ("QuickLook", 1),
        Some(CacheOnly) => (
            l.t(
                "QuickLook · 仅刷新缩略图缓存",
                "QuickLook · Thumbnail cache only",
            ),
            1,
        ),
        Some(GeneratorsOnly) => (
            l.t("QuickLook · 仅重置生成器", "QuickLook · Generators only"),
            1,
        ),
        None if outcome.applied > 0 => (l.t("系统优化", "System optimization"), outcome.applied),
        _ => return None,
    };
    Some(oplog::OpEntry::new(
        oplog::OpKind::Optimize,
        summary,
        items,
        outcome.freed_bytes,
    ))
}

pub(super) fn maintenance_indicator(
    active: bool,
    seq: u64,
    tone: ToastTone,
) -> InlineFeedbackState {
    if !active && tone == ToastTone::Success {
        InlineFeedbackState::Confirmed { seq, label: None }
    } else {
        InlineFeedbackState::Idle
    }
}

pub(super) fn optimization_feedback(
    outcome: &optimize::OptimizeOutcome,
    l: Lang,
) -> (String, ToastTone) {
    use optimize::QuickLookResult::*;
    if let Some(result) = outcome.quick_look {
        let (text, tone) = match result {
            Refreshed => (
                l.t(
                    "QuickLook 缓存已刷新，生成器已重置",
                    "QuickLook cache refreshed and generators reset",
                ),
                ToastTone::Success,
            ),
            CacheOnly => (
                l.t(
                    "QuickLook 缓存已刷新，生成器未完成重置",
                    "QuickLook cache refreshed. Generator reset incomplete.",
                ),
                ToastTone::Warning,
            ),
            GeneratorsOnly => (
                l.t(
                    "QuickLook 缓存刷新失败，仅重置了生成器",
                    "QuickLook cache refresh failed. Only generators were reset.",
                ),
                ToastTone::Warning,
            ),
            Failed => (
                l.t(
                    "QuickLook 刷新失败，请稍后重试",
                    "QuickLook refresh failed. Try again later.",
                ),
                ToastTone::Warning,
            ),
            Cancelled => (
                l.t("已取消 QuickLook 刷新", "QuickLook refresh cancelled"),
                ToastTone::Info,
            ),
        };
        return (text.into(), tone);
    }
    let mut msg = format!(
        "{} {} · {} {}",
        l.t("任务已执行", "Tasks applied"),
        outcome.applied,
        l.t("跳过", "Skipped"),
        outcome.skipped
    );
    if outcome.skipped_targets > 0 {
        msg.push_str(&format!(
            " · {} {}",
            l.t("未处理目标", "Skipped targets"),
            outcome.skipped_targets
        ));
    }
    let tone = if outcome.cancelled {
        msg = format!(
            "{} · {msg}",
            l.t("已取消剩余优化", "Optimization cancelled")
        );
        ToastTone::Info
    } else if outcome.needs_review {
        msg.push_str(l.t(" · 请查看复核结果", " · Review the updated results"));
        ToastTone::Warning
    } else if outcome.skipped > 0
        || outcome.skipped_targets > 0
        || outcome.applied == 0
        || outcome.history_not_compacted
    {
        ToastTone::Warning
    } else {
        ToastTone::Success
    };
    if outcome.freed_bytes > 0 {
        msg.push_str(&format!(" · {}", size(outcome.freed_bytes)));
    }
    (msg, tone)
}

impl Controller {
    pub(super) fn cancel_folder_request(&self) {
        let seq = &self.ivars().folder_seq;
        seq.set(seq.get().wrapping_add(1));
    }

    pub(super) fn resolve_folder(&self, path: PathBuf, request: FolderRequest) {
        let v = self.ivars();
        self.cancel_folder_request();
        let seq = v.folder_seq.get();
        let (mode, scope) = {
            let s = self.state();
            (s.mode, s.scope.clone())
        };
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || {
                let resolved = request.resolve(&scope, mode, path);
                (request, resolved)
            },
            move |(request, resolved), _| {
                let Some(ctrl) = weak.load() else { return };
                let v = ctrl.ivars();
                if v.terminating.get()
                    || v.quit_pending.get()
                    || v.folder_seq.get() != seq
                    || v.panels.borrow().current.mode != mode
                    || ctrl.current_busy()
                    || v.jobs.borrow().removing()
                {
                    return;
                }
                let l = language();
                let root = match resolved {
                    Ok(root) => root,
                    Err(error) => {
                        let msg = match error {
                        FolderError::Unavailable => l.t("目标目录当前不可用，未开始扫描", "Folder unavailable. Scan not started."),
                        FolderError::Changed => l.t("原目录已变更，无法复查", "Original folder has changed"),
                        FolderError::Unsupported => l.t("此模式不支持所选目录，可在「空间分析」中只读查看", "Folder unsupported in this mode. Inspect it read-only in Disk Usage."),
                    };
                        ctrl.show_toast(msg, ToastTone::Warning);
                        return;
                    }
                };
                match request {
                    FolderRequest::Inspect => ctrl.inspect_snapshot(Mode::Space, Some(root), None),
                    FolderRequest::Recheck(target, snapshot) => {
                        ctrl.inspect_snapshot(target, Some(root), Some(&snapshot))
                    }
                    _ => {
                        let mut s = ctrl.state();
                        if matches!(request, FolderRequest::Location) && s.scope.root == root {
                            return;
                        }
                        let scan = matches!(request, FolderRequest::Launch(true))
                            || (matches!(request, FolderRequest::Choose) && s.report.is_some());
                        s.scope.root = root;
                        s.clear_report();
                        drop(s);
                        if scan {
                            ctrl.launch(vec![]);
                        } else {
                            ctrl.render_body();
                        }
                    }
                }
            },
        );
    }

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
            self.update_nav_selection(mode);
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
        let changed = panels.prepare_recheck(mode, root, snapshot);
        drop(panels);
        self.indicate(mode, InlineFeedbackState::Idle);
        self.update_nav_selection(mode);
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
    pub(super) fn recheck_build(&self, index: usize, context: ReviewContext) {
        let v = self.ivars();
        let mut s = self.state();
        if s.review
            || s.review_context() != context
            || !matches!(s.mode, Mode::Dev | Mode::Smart)
            || v.quit_pending.get()
            || v.terminating.get()
            || !v.window.isVisible()
        {
            return;
        }
        let Some(row) = s
            .report
            .as_ref()
            .and_then(|r| r.rows.get(index))
            .filter(|r| r.can_recheck_build())
            .cloned()
        else {
            return;
        };
        let mode = s.mode;
        let scope = s.scope.clone();
        let p = Arc::new(Progress::default());
        p.set_detail(
            "正在复查构建目录和启动项…",
            "Rechecking build folder and LaunchAgents…",
        );
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            mode,
            Job {
                seq,
                progress: p.clone(),
                kind: JobKind::RecheckBuild,
            },
        ) {
            drop(s);
            self.show_toast(
                language().t("请等待当前任务完成", "Wait for the current task to finish"),
                ToastTone::Info,
            );
            return;
        }
        self.cancel_folder_request();
        v.seq.set(seq);
        s.seq = seq;
        let pending = s.review_context();
        drop(s);
        self.render_body();
        self.progress(mode, seq);
        let l = language();
        std::thread::spawn(move || {
            scan::set_utility_qos();
            let result = objc2::rc::autoreleasepool(|_| cleanup::recheck_build(row, &scope, &p, l));
            later(0, move |c| {
                let v = c.ivars();
                // Keep the job registered through modal confirmation. AppKit
                // can dispatch cancellation, quit or panel changes in the dialog.
                let current = || {
                    let s = c.state();
                    s.review_context() == pending
                        && s.scope == scope
                        && !s.review
                        && !p.stop()
                        && !v.quit_pending.get()
                        && !v.terminating.get()
                        && v.window.isVisible()
                        && v.jobs.borrow().0.get(&mode).is_some_and(|j| j.seq == seq)
                };
                if current() {
                    match result {
                        Err(reason) => show_alert(
                            l.t("仍然锁定", "Still Locked"),
                            &reason,
                            NSAlertStyle::Warning,
                            l.t("好", "OK"),
                            c.mtm(),
                        ),
                        Ok(review) => {
                            let warning = review.warning(l);
                            let confirmed = warning.as_ref().is_some_and(|body| {
                                confirm_destructive_alert(
                                    l.t("仅本次解锁此目录？", "Unlock This Folder Once?"),
                                    body,
                                    l.t("仅本次解锁", "Unlock Once"),
                                    l.t("取消", "Cancel"),
                                    c.mtm(),
                                )
                            });
                            if current()
                                && let Some(row) = c
                                    .state()
                                    .report
                                    .as_mut()
                                    .and_then(|r| r.rows.get_mut(index))
                                && review.apply(row, confirmed)
                            {
                                c.show_toast(
                                    l.t(
                                        "已解锁，请手动勾选",
                                        "Unlocked. Select the folder to continue.",
                                    ),
                                    ToastTone::Success,
                                );
                            }
                        }
                    }
                }
                if v.jobs.borrow_mut().finish(mode, seq) {
                    c.indicate(mode, InlineFeedbackState::Idle);
                    if v.panels.borrow().current.mode == mode && !v.terminating.get() {
                        c.render_body();
                    }
                    c.finish_pending_quit();
                }
            });
        });
    }

    pub(super) fn launch(&self, rows: Vec<Row>) {
        self.launch_with_restore_mode(rows, None, cleanup::DeleteMode::Trash);
    }
    pub(super) fn launch_clean(&self, rows: Vec<Row>, delete_mode: cleanup::DeleteMode) {
        self.launch_with_restore_mode(rows, None, delete_mode);
    }
    pub(super) fn launch_with_restore(&self, rows: Vec<Row>, restore_override: Option<PathBuf>) {
        self.launch_with_restore_mode(rows, restore_override, cleanup::DeleteMode::Trash);
    }
    fn launch_with_restore_mode(
        &self,
        rows: Vec<Row>,
        restore_override: Option<PathBuf>,
        delete_mode: cleanup::DeleteMode,
    ) {
        if rows.is_empty() && self.state().mode == Mode::Optimize {
            self.launch_optimize_scan();
            return;
        }
        let v = self.ivars();
        let mut s = self.state();
        let mode = s.mode;
        s.delete_mode = cleanup::DeleteMode::Trash;
        let scope = s.scope.clone();
        let navigated = restore_override.is_some();
        let restore = restore_override
            .or_else(|| s.released_path.clone())
            .unwrap_or_else(|| s.path().to_path_buf());
        let removing = !rows.is_empty();
        let label = mode.title(language());
        let p = Arc::new(Progress::default());
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            mode,
            Job {
                seq,
                progress: p.clone(),
                kind: if removing {
                    JobKind::Clean
                } else {
                    JobKind::Scan
                },
            },
        ) {
            s.message = language()
                .t("请等待清理任务完成。", "Wait for cleanup to finish.")
                .into();
            drop(s);
            self.render_body();
            return;
        }
        self.cancel_folder_request();
        v.seq.set(seq);
        s.seq = seq;
        // The worker owns the reviewed clones. A failed or cancelled cleanup
        // or rescan must not leave the old exception reusable in this panel.
        s.relock_builds();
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
                let mut log_failed = false;
                let (report, outcome) = if removing {
                    let out = cleanup::apply_with_mode(&rows, &scope, delete_mode, &p);
                    wait_feedback(&p, start);
                    if !out.moved.is_empty() {
                        let kind = if mode == Mode::Apps {
                            oplog::OpKind::Uninstall
                        } else {
                            oplog::OpKind::Clean
                        };
                        log_failed = oplog::append(
                            &scope.home,
                            oplog::OpEntry::new(kind, label, out.moved.len(), out.bytes),
                        )
                        .is_err();
                    }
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
                        let prev = history::snapshot_entries(
                            &scope,
                            Mode::Space,
                            r.notice == SnapshotNotice::None,
                        );
                        r.apply_space_deltas(&prev);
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
                        if let Some(ref o) = outcome
                            && mode == Mode::Apps
                        {
                            let removed = o.moved.clone();
                            let home = scope.home.clone();
                            let weak = objc2::rc::Weak::new(c);
                            mistkit::app::background(
                                c.mtm(),
                                move || {
                                    config_refs::scan_removed_references(
                                        &home,
                                        &removed,
                                        &[
                                            PathBuf::from("/opt/homebrew/bin"),
                                            PathBuf::from("/usr/local/bin"),
                                        ],
                                    )
                                },
                                move |audit, _| {
                                    let Some(ctrl) = weak.load() else { return };
                                    if audit.is_empty() || !ctrl.ivars().window.isVisible() {
                                        return;
                                    }
                                    let l = language();
                                    let text = audit.format_report(l);
                                    if !confirm_alert(
                                        l.t(
                                            "发现残留引用提示（未自动修改）",
                                            "Lingering References Found (Read-Only)",
                                        ),
                                        &text,
                                        l.t("好", "OK"),
                                        l.t("复制清单", "Copy List"),
                                        NSAlertStyle::Informational,
                                        ctrl.mtm(),
                                    ) {
                                        let _ = platform::write_plain_text_to_pasteboard(&text);
                                    }
                                },
                            );
                        }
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
                    let mut fail_mode = delete_mode;
                    if let Some(o) = outcome {
                        fail_mode = o.mode;
                        if !o.moved.is_empty() || o.rescan_required {
                            s.clear_report();
                        }
                        let done_label = match o.mode {
                            cleanup::DeleteMode::Trash => l.t("已移至废纸篓", "In Trash"),
                            cleanup::DeleteMode::Permanent => {
                                l.t("已彻底清理", "Permanently deleted")
                            }
                        };
                        let done_toast_label = match o.mode {
                            cleanup::DeleteMode::Trash => l.t("已移至废纸篓", "Moved to Trash"),
                            cleanup::DeleteMode::Permanent => {
                                l.t("已彻底清理", "Permanently deleted")
                            }
                        };
                        let unprocessed = rows.len().saturating_sub(o.moved.len() + o.failed.len());
                        if o.cancelled {
                            s.message = format!(
                                "{} · {done_label} {} ({}) · {} {}",
                                l.t("已取消剩余清理", "Cleanup cancelled"),
                                o.moved.len(),
                                size(o.bytes),
                                l.t("未处理", "Remaining"),
                                unprocessed
                            );
                            finish_toast = Some((
                                format!(
                                    "{} · {done_label} {} {}",
                                    l.t("已取消清理", "Cleanup cancelled"),
                                    o.moved.len(),
                                    l.t("项", "items")
                                ),
                                ToastTone::Info,
                            ));
                        } else {
                            let failed_cnt = o.failed.len();
                            s.message = format!(
                                "{done_label} {} · {}  /  {} {}{}",
                                o.moved.len(),
                                size(o.bytes),
                                l.t("跳过或失败", "Skipped or failed"),
                                failed_cnt,
                                if o.rescan_required {
                                    l.t(
                                        " · 目录状态已变化，请重新扫描",
                                        " · Directory changed, rescan required",
                                    )
                                } else {
                                    ""
                                }
                            );
                            finish_toast = Some((
                                format!(
                                    "{done_toast_label} {} {} · {}",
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
                        if let Some(ref rep) = report {
                            c.sync_reclaimable_from_report(mode, rep);
                        }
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
                    mistkit::memory::release_unused_pages();
                    if removing {
                        c.refresh_disk_space();
                        c.refresh_visible_history();
                    }
                    if active || removing {
                        c.render_body();
                    }
                    if (active || removing)
                        && let Some((msg, tone)) = finish_toast
                    {
                        let (msg, tone) = activity_feedback(msg, tone, log_failed, l);
                        c.show_toast(msg, tone);
                    }
                    if (active || removing) && !problems.is_empty() && v.window.isVisible() {
                        let (title, lead) = match fail_mode {
                            cleanup::DeleteMode::Trash => (
                                l.t("部分项目未移动", "Some items were skipped"),
                                l.t(
                                    "以下项目未能移至废纸篓（最多显示六项）。请按原因处理后重新扫描：",
                                    "The following items were not moved to Trash (showing up to six). Resolve and rescan:",
                                ),
                            ),
                            cleanup::DeleteMode::Permanent => (
                                l.t("部分项目未删除", "Some items were skipped"),
                                l.t(
                                    "以下项目未能彻底删除（最多显示六项）。请按原因处理后重新扫描：",
                                    "The following items were not permanently deleted (showing up to six). Resolve and rescan:",
                                ),
                            ),
                        };
                        show_alert(
                            title,
                            &format!("{lead}\n\n{problems}"),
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
                    c.finish_pending_quit();
                });
            })
        });
    }

    // A visit during an exclusive job could not start a Changes scan. Refresh
    // it now, even after a maintenance action that processed zero bytes.
    fn refresh_visible_history(&self) {
        let v = self.ivars();
        if !v.quit_pending.get()
            && v.window.isVisible()
            && v.panels.borrow().current.mode == Mode::Changes
            && !self.busy()
        {
            self.launch(vec![]);
        }
    }

    pub(super) fn clear_history(&self, scope: Scope, activity: bool) {
        let v = self.ivars();
        let seq = v.seq.get() + 1;
        let progress = Arc::new(Progress::default());
        if v.quit_pending.get()
            || self.state().mode != Mode::Changes
            || !v.jobs.borrow_mut().start(
                Mode::Changes,
                Job {
                    seq,
                    progress: progress.clone(),
                    kind: JobKind::ClearHistory,
                },
            )
        {
            return;
        }
        v.seq.set(seq);
        self.render_body();
        self.progress(Mode::Changes, seq);
        std::thread::spawn(move || {
            let result = if activity {
                oplog::clear_with_progress(&scope.home, &progress)
            } else {
                history::clear_with_progress(&scope, &progress)
            };
            later(0, move |c| {
                let v = c.ivars();
                if !v.jobs.borrow_mut().finish(Mode::Changes, seq) {
                    return;
                }
                let l = language();
                c.indicate(Mode::Changes, InlineFeedbackState::Idle);
                let (msg, tone) = match result {
                    Ok(()) => {
                        if let Some(panel) = v.panels.borrow_mut().get_mut(Mode::Changes) {
                            panel.query.clear();
                            panel.scroll_y = 0.;
                            if let Some(report) = &mut panel.report {
                                if activity {
                                    report.activity = Some(Vec::new());
                                } else {
                                    panel.change_filter = ChangeFilter::All;
                                    report.rows.clear();
                                    report.baseline = false;
                                    report.notice = SnapshotNotice::None;
                                }
                            }
                        }
                        let msg = if activity {
                            l.t("已清空操作记录", "Activity cleared")
                        } else {
                            l.t(
                                "已清空快照，下次扫描将建立新基线",
                                "Snapshots cleared. Next scan sets a new baseline.",
                            )
                        };
                        (msg, ToastTone::Success)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted && progress.stop() => {
                        (l.t("已取消", "Cancelled"), ToastTone::Info)
                    }
                    Err(_) => (
                        l.t(
                            "清空失败，请检查本地历史文件后重试",
                            "Could not clear history. Check local history files and try again.",
                        ),
                        ToastTone::Warning,
                    ),
                };
                if v.panels.borrow().current.mode == Mode::Changes {
                    c.render_body();
                }
                c.show_toast(msg, tone);
                c.finish_pending_quit();
            });
        });
    }

    pub(super) fn finish_pending_quit(&self) {
        let v = self.ivars();
        if v.quit_pending.get() && !self.busy() {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
            return;
        }
        if !menu_bar_enabled()
            && !v.window.isVisible()
            && !v.window.isMiniaturized()
            && !self.busy()
        {
            if updater_ui::busy() {
                later(500, wait_for_close);
            } else {
                NSApplication::sharedApplication(self.mtm()).terminate(None);
            }
        }
    }

    pub(super) fn launch_optimize_scan(&self) {
        let v = self.ivars();
        let scope = self.state().scope.clone();
        let p = Arc::new(Progress::default());
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            Mode::Optimize,
            Job {
                seq,
                progress: p.clone(),
                kind: JobKind::OptimizeScan,
            },
        ) {
            return;
        }
        self.cancel_folder_request();
        v.seq.set(seq);
        self.indicate(Mode::Optimize, InlineFeedbackState::Idle);
        self.render_body();
        self.progress(Mode::Optimize, seq);
        std::thread::spawn(move || {
            scan::set_utility_qos();
            let start = Instant::now();
            let rep = objc2::rc::autoreleasepool(|_| optimize::scan(&scope, &p));
            let wait = Duration::from_millis(320).saturating_sub(start.elapsed());
            let deadline = Instant::now() + wait;
            while !p.stop() {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                std::thread::sleep(rem.min(Duration::from_millis(30)));
            }
            later(0, move |c| {
                let v = c.ivars();
                if !v.jobs.borrow_mut().finish(Mode::Optimize, seq) {
                    return;
                }
                let l = language();
                let mut panels = v.panels.borrow_mut();
                let active = panels.current.mode == Mode::Optimize;
                let cancelled = p.stop();
                if let Some(s) = panels.get_mut(Mode::Optimize)
                    && !cancelled
                {
                    s.opt_selected.clear();
                    s.opt_report = Some(rep);
                    s.seq = seq;
                }
                drop(panels);
                if active {
                    c.render_body();
                    if cancelled {
                        c.show_toast(
                            l.t(
                                "已取消检测，保留原有结果",
                                "Check cancelled; previous results kept",
                            ),
                            ToastTone::Info,
                        );
                    }
                }
                if !cancelled && !active {
                    c.indicate(
                        Mode::Optimize,
                        InlineFeedbackState::Confirmed { seq, label: None },
                    );
                } else {
                    c.indicate(Mode::Optimize, InlineFeedbackState::Idle);
                }
                mistkit::memory::release_unused_pages();
                c.finish_pending_quit();
            });
        });
    }

    pub(super) fn launch_optimize_apply(&self, action: OptimizeAction) {
        let v = self.ivars();
        let scope = {
            let s = self.state();
            if s.mode != Mode::Optimize || v.quit_pending.get() {
                return;
            }
            s.scope.clone()
        };
        let p = Arc::new(Progress::default());
        let (kind, count) = match &action {
            OptimizeAction::QuickLook => (JobKind::QuickLook, 2),
            OptimizeAction::Selected { ids, .. } => (JobKind::OptimizeApply, ids.len()),
        };
        p.total.store(count as u64, Relaxed);
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            Mode::Optimize,
            Job {
                seq,
                progress: p.clone(),
                kind,
            },
        ) {
            self.show_toast(
                language().t(
                    "后台任务尚未结束，未开始优化",
                    "Background task in progress. Optimization did not start.",
                ),
                ToastTone::Info,
            );
            return;
        }
        self.cancel_folder_request();
        v.seq.set(seq);
        self.indicate(Mode::Optimize, InlineFeedbackState::Idle);
        self.render_body();
        self.progress(Mode::Optimize, seq);
        let lang = language();
        std::thread::spawn(move || {
            let start = Instant::now();
            let (outcome, updated) = objc2::rc::autoreleasepool(|_| match action {
                OptimizeAction::QuickLook => (optimize::refresh_quick_look(&p), None),
                OptimizeAction::Selected { ids, mut report } => {
                    let outcome = optimize::apply(&ids, &mut report, &scope, &p);
                    (outcome, Some(report))
                }
            });
            let wait = Duration::from_millis(380).saturating_sub(start.elapsed());
            let deadline = Instant::now() + wait;
            while !p.stop() {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                std::thread::sleep(rem.min(Duration::from_millis(30)));
            }
            let log_failed = optimization_activity(&outcome, lang)
                .is_some_and(|entry| oplog::append(&scope.home, entry).is_err());
            later(0, move |c| {
                let v = c.ivars();
                if !v.jobs.borrow_mut().finish(Mode::Optimize, seq) {
                    return;
                }
                let l = language();
                let active = v.panels.borrow().current.mode == Mode::Optimize;
                let (msg, tone) = optimization_feedback(&outcome, l);
                let (msg, tone) = activity_feedback(msg, tone, log_failed, l);
                v.panels.borrow_mut().finish_maintenance(seq, updated);
                c.indicate(Mode::Optimize, maintenance_indicator(active, seq, tone));
                if outcome.freed_bytes > 0 {
                    c.refresh_disk_space();
                }
                c.refresh_visible_history();
                if active {
                    c.render_body();
                }
                if outcome.history_not_compacted {
                    show_alert(
                        l.t(
                            "下载记录已删除，未完成压缩",
                            "History deleted, compaction incomplete",
                        ),
                        &msg,
                        NSAlertStyle::Warning,
                        l.t("好", "OK"),
                        c.mtm(),
                    );
                } else {
                    c.show_toast(msg, tone);
                }
                mistkit::memory::release_unused_pages();
                c.finish_pending_quit();
            });
        });
    }

    pub(super) fn launch_slim_app(&self, row: Row, scope: Scope) {
        let v = self.ivars();
        let p = Arc::new(Progress::default());
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            Mode::Apps,
            Job {
                seq,
                progress: p.clone(),
                kind: JobKind::Slim,
            },
        ) {
            return;
        }
        self.cancel_folder_request();
        v.seq.set(seq);
        self.indicate(Mode::Apps, InlineFeedbackState::Idle);
        self.render_body();
        self.progress(Mode::Apps, seq);
        std::thread::spawn(move || {
            let res = objc2::rc::autoreleasepool(|_| thin::slim_app(&row, &scope, &p));
            let log_failed = res.as_ref().is_ok_and(|ok| {
                let name = ok
                    .app
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                oplog::append(
                    &scope.home,
                    oplog::OpEntry::new(
                        oplog::OpKind::Slim,
                        name,
                        ok.files_thinned,
                        ok.saved_bytes,
                    ),
                )
                .is_err()
            });
            later(0, move |c| {
                let v = c.ivars();
                if !v.jobs.borrow_mut().finish(Mode::Apps, seq) {
                    return;
                }
                let l = language();
                match res {
                    Ok(ok) => {
                        c.invalidate_panels(&scope.ignored);
                        c.refresh_disk_space();
                        let (msg, tone) = activity_feedback(
                            format!(
                                "{} · {} {}",
                                l.t("瘦身完成，原应用已移至废纸篓", "Slimmed. Original in Trash"),
                                l.t("节省", "Saved"),
                                size(ok.saved_bytes)
                            ),
                            ToastTone::Success,
                            log_failed,
                            l,
                        );
                        c.show_toast(msg, tone);
                        if v.panels.borrow().current.mode == Mode::Apps {
                            c.render_body();
                            if !v.quit_pending.get()
                                && (v.window.isVisible() || v.window.isMiniaturized())
                            {
                                c.launch(vec![]);
                            }
                        }
                    }
                    Err(thin::SlimError::Cancelled) => {
                        if v.panels.borrow().current.mode == Mode::Apps {
                            c.render_body();
                        }
                        c.show_toast(thin::SlimError::Cancelled.describe(l), ToastTone::Info);
                    }
                    Err(err) => {
                        if v.panels.borrow().current.mode == Mode::Apps {
                            c.render_body();
                        }
                        show_alert(
                            l.t("应用瘦身未完成", "App Slimming Skipped"),
                            &err.describe(l),
                            NSAlertStyle::Warning,
                            l.t("好", "OK"),
                            c.mtm(),
                        );
                    }
                }
                mistkit::memory::release_unused_pages();
                c.refresh_visible_history();
                c.finish_pending_quit();
            });
        });
    }

    pub(super) fn launch_brew_load(&self) {
        let v = self.ivars();
        let home = v.panels.borrow().current.scope.home.clone();
        let p = Arc::new(Progress::default());
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            Mode::Brew,
            Job {
                seq,
                progress: p.clone(),
                kind: JobKind::BrewScan,
            },
        ) {
            return;
        }
        v.seq.set(seq);
        v.brew_load_cancelled.set(false);
        self.indicate(Mode::Brew, InlineFeedbackState::Idle);
        self.render_body();
        self.progress(Mode::Brew, seq);
        std::thread::spawn(move || {
            scan::set_utility_qos();
            let res = objc2::rc::autoreleasepool(|_| brew::load_snapshot(&home, &p));
            later(0, move |c| {
                let v = c.ivars();
                if !v.jobs.borrow_mut().finish(Mode::Brew, seq) {
                    return;
                }
                let l = language();
                let active = v.panels.borrow().current.mode == Mode::Brew;
                match res {
                    Ok(snap) => {
                        v.brew_not_installed.set(false);
                        v.brew_load_cancelled.set(false);
                        brew::sync_catalog_install_states(
                            &mut v.brew_discover_results.borrow_mut(),
                            &snap.packages,
                        );
                        v.brew_snapshot.replace(Some(snap));
                        let pending_q = v.brew_pending_discover_query.borrow_mut().take();
                        if active {
                            if let Some(q) = pending_q.filter(|s| !s.trim().is_empty()) {
                                c.launch_brew_discover(q);
                            } else {
                                c.render_body();
                            }
                        } else {
                            c.indicate(
                                Mode::Brew,
                                InlineFeedbackState::Confirmed { seq, label: None },
                            );
                        }
                    }
                    Err(err) if err == "Homebrew not installed" => {
                        v.brew_not_installed.set(true);
                        v.brew_snapshot.replace(None);
                        v.brew_pending_discover_query.replace(None);
                        if active {
                            c.render_body();
                        }
                    }
                    Err(err) if err == "cancelled" => {
                        if v.brew_snapshot.borrow().is_none() {
                            v.brew_load_cancelled.set(true);
                        }
                        v.brew_pending_discover_query.replace(None);
                        if active {
                            c.render_body();
                            c.show_toast(
                                l.t("已取消读取 Homebrew", "Cancelled Homebrew refresh"),
                                ToastTone::Info,
                            );
                        }
                    }
                    Err(err) => {
                        if active {
                            c.render_body();
                            c.show_toast(
                                format!("{}: {err}", l.t("读取失败", "Load failed")),
                                ToastTone::Warning,
                            );
                        }
                    }
                }
                mistkit::memory::release_unused_pages();
                c.finish_pending_quit();
            });
        });
    }

    pub(super) fn launch_brew_discover(&self, query: String) {
        let v = self.ivars();
        let trimmed = query.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let home = v.panels.borrow().current.scope.home.clone();
        let (env, installed) = match v.brew_snapshot.borrow().as_ref() {
            Some(snap) => (snap.env.clone(), snap.packages.clone()),
            None => match brew::detect(&home) {
                Some(e) => (e, Vec::new()),
                None => {
                    v.brew_not_installed.set(true);
                    self.render_body();
                    return;
                }
            },
        };
        let p = Arc::new(Progress::default());
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            Mode::Brew,
            Job {
                seq,
                progress: p.clone(),
                kind: JobKind::BrewScan,
            },
        ) {
            return;
        }
        v.seq.set(seq);
        v.brew_tab.set(BrewTab::Discover);
        v.brew_discover_query.replace(trimmed.clone());
        self.indicate(Mode::Brew, InlineFeedbackState::Idle);
        self.render_body();
        self.progress(Mode::Brew, seq);
        std::thread::spawn(move || {
            scan::set_utility_qos();
            let res = objc2::rc::autoreleasepool(|_| {
                brew::search_catalog(&home, &env, &installed, &trimmed, &p)
            });
            later(0, move |c| {
                let v = c.ivars();
                if !v.jobs.borrow_mut().finish(Mode::Brew, seq) {
                    return;
                }
                let l = language();
                let active = v.panels.borrow().current.mode == Mode::Brew;
                match res {
                    Ok(items) => {
                        v.brew_discover_results.replace(items);
                        v.brew_discover_searched.set(true);
                        v.brew_discover_filter.set(BrewDiscoverFilter::All);
                        v.brew_selected_key.replace(None);
                        v.brew_scroll_y.set(0.0);
                        if active {
                            c.render_body();
                        }
                    }
                    Err(err) if err == "cancelled" => {
                        if active {
                            c.render_body();
                        }
                    }
                    Err(err) => {
                        if active {
                            c.render_body();
                            c.show_toast(
                                format!("{}: {err}", l.t("搜索失败", "Search failed")),
                                ToastTone::Warning,
                            );
                        }
                    }
                }
                mistkit::memory::release_unused_pages();
                c.finish_pending_quit();
            });
        });
    }

    pub(super) fn launch_brew_op(&self, op: brew::BrewOp) {
        let v = self.ivars();
        let home = v.panels.borrow().current.scope.home.clone();
        let scope_ignored = v.panels.borrow().current.scope.ignored.clone();
        let Some(env) = v
            .brew_snapshot
            .borrow()
            .as_ref()
            .map(|s| s.env.clone())
            .or_else(|| brew::detect(&home))
        else {
            v.brew_not_installed.set(true);
            self.render_body();
            return;
        };
        let p = Arc::new(Progress::default());
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            Mode::Brew,
            Job {
                seq,
                progress: p.clone(),
                kind: JobKind::BrewMutate,
            },
        ) {
            self.show_toast(
                language().t(
                    "请等待当前任务完成后再执行 Homebrew 操作",
                    "Wait for active tasks before running Homebrew",
                ),
                ToastTone::Warning,
            );
            return;
        }
        v.seq.set(seq);
        let touches_apps = matches!(
            op,
            brew::BrewOp::UpgradeAll
                | brew::BrewOp::Install {
                    kind: brew::BrewKind::Cask,
                    ..
                }
                | brew::BrewOp::Uninstall {
                    kind: brew::BrewKind::Cask,
                    ..
                }
                | brew::BrewOp::Upgrade {
                    kind: brew::BrewKind::Cask,
                    ..
                }
        );
        self.indicate(Mode::Brew, InlineFeedbackState::Idle);
        self.render_body();
        self.progress(Mode::Brew, seq);
        std::thread::spawn(move || {
            let outcome = objc2::rc::autoreleasepool(|_| brew::execute_op(&env, &op, &p));
            later(0, move |c| {
                let v = c.ivars();
                if !v.jobs.borrow_mut().finish(Mode::Brew, seq) {
                    return;
                }
                let l = language();
                let active = v.panels.borrow().current.mode == Mode::Brew;
                if outcome.ok {
                    c.show_toast(
                        l.t(&outcome.summary_zh, &outcome.summary_en),
                        ToastTone::Success,
                    );
                    if touches_apps {
                        c.invalidate_panels(&scope_ignored);
                    }
                    c.refresh_disk_space();
                    mistkit::memory::release_unused_pages();
                    if !v.quit_pending.get() && (v.window.isVisible() || v.window.isMiniaturized())
                    {
                        c.launch_brew_load();
                        return;
                    }
                } else if outcome.cancelled {
                    if active {
                        c.render_body();
                    }
                    c.show_toast(
                        l.t(&outcome.summary_zh, &outcome.summary_en),
                        ToastTone::Info,
                    );
                } else if outcome.needs_sudo {
                    if active {
                        c.render_body();
                    }
                    let msg = if l == Lang::Zh {
                        format!(
                            "该操作需要管理员权限（Tido 不执行 sudo 提权），请复制以下命令在终端中运行：\n\n{}\n\n{}",
                            outcome.terminal_cmd, outcome.detail
                        )
                    } else {
                        format!(
                            "This operation requires administrator privileges (Tido never invokes sudo). Run this command in Terminal:\n\n{}\n\n{}",
                            outcome.terminal_cmd, outcome.detail
                        )
                    };
                    if confirm_alert(
                        l.t("需要在终端中执行", "Run in Terminal"),
                        &msg,
                        l.t("复制命令", "Copy Command"),
                        l.t("关闭", "Close"),
                        NSAlertStyle::Warning,
                        c.mtm(),
                    ) {
                        let _ = platform::write_plain_text_to_pasteboard(&outcome.terminal_cmd);
                        c.show_toast(
                            l.t("已复制命令到剪贴板", "Command copied to clipboard"),
                            ToastTone::Success,
                        );
                    }
                } else {
                    if active {
                        c.render_body();
                    }
                    let detail = if outcome.detail.is_empty() {
                        outcome.terminal_cmd.clone()
                    } else {
                        format!("{}\n\n{}", outcome.terminal_cmd, outcome.detail)
                    };
                    show_alert(
                        l.t(&outcome.summary_zh, &outcome.summary_en),
                        &detail,
                        NSAlertStyle::Warning,
                        l.t("好", "OK"),
                        c.mtm(),
                    );
                }
                mistkit::memory::release_unused_pages();
                c.finish_pending_quit();
            });
        });
    }
}
