use super::*;

pub(super) const TAG_SCAN: isize = 20;
pub(super) const TAG_CANCEL: isize = 21;
pub(super) const TAG_CHOOSE_FOLDER: isize = 22;
pub(super) const TAG_BACK: isize = 23;
pub(super) const TAG_REVIEW: isize = 26;
pub(super) const TAG_TRASH: isize = 27;
pub(super) const TAG_DESELECT: isize = 28;
pub(super) const TAG_CLEAR_PROTECTED: isize = 30;
pub(super) const TAG_CLEAR_FILTER: isize = 31;
pub(super) const TAG_TOGGLE_MAP: isize = 32;
pub(super) const TAG_SORT_BASE: isize = 36;
pub(super) const TAG_SELECT_ALL: isize = 38;
pub(super) const TAG_FOCUS_SEARCH: isize = 39;
pub(super) const TAG_OPT_APPLY: isize = 40;
pub(super) const TAG_OPT_DESELECT: isize = 41;
pub(super) const TAG_QUICK_LOOK: isize = 42;
pub(super) const TAG_DELETE_MODE_TRASH: isize = 43;
pub(super) const TAG_DELETE_MODE_PERMANENT: isize = 44;
pub(super) const TAG_SPACE_LOC_BASE: isize = 45;
pub(super) const TAG_COPY_SELECTED_PATHS: isize = 55;
pub(super) const TAG_LANG_BASE: isize = 60;
pub(super) const TAG_THEME_BASE: isize = 63;
pub(super) const TAG_CHECK_UPDATES: isize = 67;
pub(super) const TAG_RELEASES: isize = 68;
pub(super) const TAG_LARGE_MIN_BASE: isize = 70;
pub(super) const TAG_VIEW_MODE_BASE: isize = 73;
pub(super) const TAG_AUTO_UPDATE_BASE: isize = 160;
pub(super) const TAG_SMART_FILTER_BASE: isize = 77;
pub(super) const TAG_CHANGE_FILTER_BASE: isize = 164;
pub(super) const TAG_CLEAR_ACTIVITY: isize = 86;
pub(super) const TAG_CLEAR_SNAPSHOTS: isize = 87;
pub(super) const TAG_DEV_FILTER_BASE: isize = 88;
pub(super) const TAG_LARGE_FILTER_BASE: isize = 91;
pub(super) const TAG_APPS_FILTER_BASE: isize = 95;
pub(super) const TAG_MENUBAR_ENABLED_BASE: isize = 170;
pub(super) const TAG_MENUBAR_METRIC_BASE: isize = 100; // 100..=106 (7 bits)
pub(super) const TAG_MENUBAR_SHOW_ICON: isize = 107;
pub(super) const TAG_SECTION_BASE: isize = 110; // 110..=116
pub(super) const TAG_SAFETY_FILTER_BASE: isize = 130; // 130..=132
pub(super) const TAG_SIZE_FILTER_BASE: isize = 135; // 135..=138
pub(super) const TAG_AGE_FILTER_BASE: isize = 140; // 140..=142
pub(super) const TAG_SELECT_SAFE: isize = 145;
pub(super) const TAG_MENUBAR_PRESET_BASE: isize = 148; // 148..=150
pub(super) const TAG_OPEN_FILTER_MENU: isize = 152;
pub(super) const ROW_TAG_BASE: isize = 200;
pub(super) const ROW_TAG_STRIDE: isize = 12;
pub(super) const ROW_TOGGLE: isize = 0;
pub(super) const ROW_REVEAL: isize = 1;
pub(super) const ROW_ENTER: isize = 2;
pub(super) const ROW_INFO: isize = 3;
pub(super) const ROW_PROTECT: isize = 4;
pub(super) const ROW_APP_BUNDLE: isize = 5;
pub(super) const ROW_KEEP_COPY: isize = 6;
pub(super) const ROW_INSPECT_SPACE: isize = 7;
pub(super) const ROW_RECHECK_SOURCE: isize = 8;
pub(super) const ROW_SLIM_APP: isize = 9;
pub(super) const ROW_COPY_PATH: isize = 10;
pub(super) const ROW_RECHECK_BUILD: isize = 11;

pub(super) const fn row_tag(index: usize, sub: isize) -> isize {
    ROW_TAG_BASE + index as isize * ROW_TAG_STRIDE + sub
}
pub(super) const fn decode_row_tag(tag: isize) -> Option<(usize, isize)> {
    if tag < ROW_TAG_BASE {
        return None;
    }
    let rel = tag - ROW_TAG_BASE;
    Some(((rel / ROW_TAG_STRIDE) as usize, rel % ROW_TAG_STRIDE))
}

impl Controller {
    pub(super) fn show_filter_menu(&self) {
        if self.current_busy() {
            return;
        }
        let mtm = self.mtm();
        let l = language();
        let Some(anchor) = self.ivars().body.borrow().filter_btn.clone() else {
            return;
        };
        let (safety, min_sz, min_age, sort, has_filter) = {
            let s = self.state();
            let hf = s.smart_category.is_some()
                || s.safety_filter != SafetyFilter::All
                || s.min_size_bytes > 0
                || s.min_age_days > 0
                || !s.query.is_empty();
            (
                s.safety_filter,
                s.min_size_bytes,
                s.min_age_days,
                s.sort,
                hf,
            )
        };
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(l.t("筛选", "Filter")));
        let add_header = |title: &str| {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &ns(title),
                    None,
                    &ns(""),
                )
            };
            mi.setEnabled(false);
            menu.addItem(&mi);
        };
        let add_item = |title: &str, tag: isize, checked: bool| {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &ns(title),
                    Some(sel!(tidoClick:)),
                    &ns(""),
                )
            };
            mi.setTag(tag);
            mi.setState(if checked { 1 } else { 0 });
            unsafe { mi.setTarget(Some(self)) };
            menu.addItem(&mi);
        };

        add_header(l.t("安全级别", "Safety Tier"));
        add_item(
            l.t("全部", "All"),
            TAG_SAFETY_FILTER_BASE,
            safety == SafetyFilter::All,
        );
        add_item(
            l.t("安全缓存", "Safe Caches"),
            TAG_SAFETY_FILTER_BASE + 1,
            safety == SafetyFilter::SafeOnly,
        );
        add_item(
            l.t("需核对", "Review Required"),
            TAG_SAFETY_FILTER_BASE + 2,
            safety == SafetyFilter::ReviewOnly,
        );

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_header(l.t("文件大小", "Minimum Size"));
        add_item(l.t("不限", "Any Size"), TAG_SIZE_FILTER_BASE, min_sz == 0);
        add_item("≥ 50 MB", TAG_SIZE_FILTER_BASE + 1, min_sz == 50_000_000);
        add_item("≥ 200 MB", TAG_SIZE_FILTER_BASE + 2, min_sz == 200_000_000);
        add_item("≥ 1 GB", TAG_SIZE_FILTER_BASE + 3, min_sz == 1_000_000_000);

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_header(l.t("修改时间", "Last Modified"));
        add_item(l.t("不限", "Any Time"), TAG_AGE_FILTER_BASE, min_age == 0);
        add_item(
            l.t("≥ 30 天未动", "30+ Days Old"),
            TAG_AGE_FILTER_BASE + 1,
            min_age == 30,
        );
        add_item(
            l.t("≥ 90 天未动", "90+ Days Old"),
            TAG_AGE_FILTER_BASE + 2,
            min_age == 90,
        );

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_header(l.t("排序", "Sort By"));
        add_item(
            l.t("按体积排序", "Sort by Size"),
            TAG_SORT_BASE,
            sort.field == sort::Field::Size,
        );
        add_item(
            l.t("按时间排序", "Sort by Time"),
            TAG_SORT_BASE + 1,
            sort.field == sort::Field::Time,
        );

        if has_filter {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add_item(
                l.t("清除全部筛选", "Clear All Filters"),
                TAG_CLEAR_FILTER,
                false,
            );
        }

        let _ = menu.popUpMenuPositioningItem_atLocation_inView(
            None,
            CGPoint::new(0.0, anchor.bounds().size.height + 4.0),
            Some(&anchor),
        );
    }

    pub(super) fn show_clean_mode_menu(&self) {
        if self.current_busy() {
            return;
        }
        let mtm = self.mtm();
        let l = language();
        let Some(anchor) = self.ivars().body.borrow().clean_split_btn.clone() else {
            return;
        };
        if self.state().trash_only() {
            return;
        }
        let cur = self.state().delete_mode;
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(l.t("清理方式", "Clean Mode")));
        let add_item = |title: &str, tag: isize, checked: bool| {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &ns(title),
                    Some(sel!(tidoClick:)),
                    &ns(""),
                )
            };
            mi.setTag(tag);
            mi.setState(if checked { 1 } else { 0 });
            unsafe { mi.setTarget(Some(self)) };
            menu.addItem(&mi);
        };
        add_item(
            l.t("移至废纸篓（可恢复）", "Move to Trash (Recoverable)"),
            TAG_DELETE_MODE_TRASH,
            cur == cleanup::DeleteMode::Trash,
        );
        add_item(
            l.t(
                "彻底清理（永久删除，不可恢复）",
                "Delete Permanently (Irreversible)",
            ),
            TAG_DELETE_MODE_PERMANENT,
            cur == cleanup::DeleteMode::Permanent,
        );
        let _ = menu.popUpMenuPositioningItem_atLocation_inView(
            None,
            CGPoint::new(0.0, anchor.bounds().size.height + 4.0),
            Some(&anchor),
        );
    }

    pub(super) fn jump_breadcrumb(&self, depth: usize) {
        if self.current_busy() {
            return;
        }
        let l = language();
        let mut s = self.state();
        if s.mode != Mode::Space {
            return;
        }
        if s.navigate_to_depth(depth) {
            drop(s);
            self.render_body();
        } else if s.report.as_ref().is_some_and(|r| !r.has_space_index())
            && let Ok(rel) = s.path().strip_prefix(&s.scope.root)
        {
            let mut target = s.scope.root.clone();
            for comp in rel.components().take(depth) {
                target.push(comp.as_os_str());
            }
            if target != s.path() {
                drop(s);
                self.show_toast(
                    l.t(
                        "目录索引已释放，正在重新扫描目标目录…",
                        "Directory index was released; rescanning folder…",
                    ),
                    ToastTone::Info,
                );
                self.launch_with_restore(vec![], Some(target));
            }
        }
    }

    fn show_row_info(&self, row: &Row, l: Lang, recheck: Option<(usize, ReviewContext)>) {
        let body = format!(
            "{}\n{} · {}\n{}\n\n{}",
            row.path.display(),
            size(row.bytes),
            row.id,
            if row.modified > 0 {
                now_date(row.modified)
            } else {
                String::new()
            },
            row.hold
                .map_or_else(|| row.kind.impact(l), |hold| hold.reason(l))
        );
        let body = if let Some(path) = row.keeper_path() {
            format!("{body}\n{}  {}", l.t("保留", "Keep"), path.display())
        } else {
            body
        };
        if let Some((index, context)) = recheck {
            let body = format!(
                "{body}\n{}",
                l.t(
                    "复查会重新检查目录和启动项，不会移动文件。",
                    "Recheck the folder and LaunchAgents without moving any files."
                )
            );
            match three_way_alert(
                row.kind.label(l),
                &body,
                l.t("复查解锁…", "Recheck…"),
                l.t("复制路径", "Copy Path"),
                l.t("取消", "Cancel"),
                NSAlertStyle::Informational,
                self.mtm(),
            ) {
                ThreeWayChoice::First => return self.recheck_build(index, context),
                ThreeWayChoice::Second => (),
                ThreeWayChoice::Cancel => return,
            }
        } else if confirm_alert(
            row.kind.label(l),
            &body,
            l.t("好", "OK"),
            l.t("复制路径", "Copy Path"),
            NSAlertStyle::Informational,
            self.mtm(),
        ) {
            return;
        }
        let path_str = row.path.display().to_string();
        if platform::write_plain_text_to_pasteboard(&path_str).is_ok() {
            self.show_toast(l.t("已复制路径", "Path copied"), ToastTone::Success);
        }
    }

    pub(super) fn act(&self, tag: isize) {
        let v = self.ivars();
        if v.quit_pending.get() || v.terminating.get() {
            return;
        }
        let l = language();
        if (TAG_SECTION_BASE..TAG_SECTION_BASE + NAV_SECTIONS.len() as isize).contains(&tag) {
            let sec = NAV_SECTIONS[(tag - TAG_SECTION_BASE) as usize];
            let target_mode = v
                .last_sub_mode
                .borrow()
                .get(&sec)
                .copied()
                .unwrap_or_else(|| sec.default_mode());
            self.act(target_mode as isize);
            return;
        }
        if (0..MODES.len() as isize).contains(&tag) {
            let mode = MODES[tag as usize];
            let prev_mode = v.panels.borrow().current.mode;
            if prev_mode == Mode::Settings {
                self.save_settings_scroll();
            }
            self.cancel_folder_request();
            v.panels.borrow_mut().switch(mode);
            if prev_mode != mode && v.jobs.borrow().running(prev_mode) {
                self.indicate(prev_mode, InlineFeedbackState::Loading);
            }
            self.indicate(mode, InlineFeedbackState::Idle);
            self.limit_reports(REPORT_BUDGET);
            self.update_nav_selection(mode);
            self.render_body();
            if let Some(job) = v.jobs.borrow().0.get(&mode) {
                self.show_progress(job);
            }
            if mode == Mode::Settings {
                self.probe_protected_paths(ignored());
            } else if mode == Mode::Changes && !self.current_busy() && !v.jobs.borrow().removing() {
                self.launch(vec![]);
            } else if mode == Mode::Brew {
                self.maybe_lazy_load_brew();
            }
            if prev_mode == Mode::Brew && mode != Mode::Brew {
                v.brew_load_cancelled.set(false);
            }
            if prev_mode == Mode::Monitor && mode != Mode::Monitor {
                v.monitor_show_all.set(false);
            }
            if prev_mode != mode
                && matches!(
                    prev_mode,
                    Mode::Monitor
                        | Mode::Space
                        | Mode::Apps
                        | Mode::Brew
                        | Mode::Smart
                        | Mode::Large
                        | Mode::Duplicates
                )
            {
                mistkit::memory::release_unused_pages();
            }
            if prev_mode == Mode::Settings
                || mode == Mode::Settings
                || prev_mode == Mode::Monitor
                || mode == Mode::Monitor
            {
                self.restart_telemetry_schedule();
            }
            return;
        }
        if tag == TAG_CHECK_UPDATES {
            if v.panels.borrow().current.mode != Mode::Settings {
                self.act(Mode::Settings as isize);
            }
            updater_ui::start_update_check(true);
            return;
        }
        if tag == TAG_COPY_SELECTED_PATHS {
            let s = self.state();
            let text = if !s.selected.is_empty()
                && let Some(r) = s.report.as_ref()
            {
                s.selected
                    .iter()
                    .filter_map(|&i| r.rows.get(i))
                    .map(|row| row.path.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
            } else if s.mode.folder() {
                s.path().display().to_string()
            } else {
                String::new()
            };
            drop(s);
            if !text.is_empty() && platform::write_plain_text_to_pasteboard(&text).is_ok() {
                self.show_toast(
                    l.t("已复制路径到剪贴板", "Path copied to clipboard"),
                    ToastTone::Success,
                );
            }
            return;
        }
        if tag == TAG_RELEASES {
            platform::open_external_url(crate::core::updater::RELEASES_PAGE_URL);
            return;
        }
        if tag == TAG_FOCUS_SEARCH {
            if let Some(field) = v.body.borrow().search_field.as_ref() {
                v.window.makeFirstResponder(Some(field));
            }
            return;
        }
        if self.current_busy() {
            if tag == TAG_CANCEL
                && let Some(job) = v.jobs.borrow().0.get(&v.panels.borrow().current.mode)
                && !maintenance_finished(job.kind, &job.progress)
            {
                job.progress.cancel();
                self.show_progress(job);
            } else if let Some((index, sub)) = decode_row_tag(tag) {
                let row = self
                    .state()
                    .report
                    .as_ref()
                    .and_then(|r| r.rows.get(index))
                    .cloned();
                if let Some(row) = row {
                    match sub {
                        ROW_REVEAL => self.reveal_path(
                            row.path,
                            l.t(
                                "该路径当前已不存在（可能已被清理或移动）",
                                "Path no longer exists on disk",
                            ),
                            false,
                        ),
                        ROW_INFO => self.show_row_info(&row, l, None),
                        _ => {}
                    }
                }
            }
            return;
        }
        let mut s = self.state();
        // Read-only workers may overlap. Keep destructive operations and changes to
        // the protection list exclusive so no result can outlive a changed policy.
        if self.busy()
            && (matches!(
                tag,
                TAG_TRASH
                    | TAG_CLEAR_PROTECTED
                    | TAG_CLEAR_SNAPSHOTS
                    | TAG_CLEAR_ACTIVITY
                    | TAG_OPT_APPLY
                    | TAG_QUICK_LOOK
            ) || decode_row_tag(tag).is_some_and(|(_, sub)| sub == ROW_PROTECT))
        {
            drop(s);
            show_alert(
                l.t("仍有后台任务", "Background tasks in progress"),
                l.t(
                    "请等待后台任务完成或取消任务，再执行此操作。",
                    "Finish or cancel background tasks before continuing.",
                ),
                NSAlertStyle::Informational,
                l.t("好", "OK"),
                self.mtm(),
            );
            return;
        }
        match tag {
            TAG_SCAN => {
                if s.mode == Mode::Settings {
                    return;
                }
                if s.mode == Mode::Monitor {
                    drop(s);
                    self.monitor_force_refresh();
                    return;
                }
                if s.mode == Mode::Optimize {
                    drop(s);
                    self.launch_optimize_scan();
                    return;
                }
                if s.mode == Mode::Brew {
                    drop(s);
                    self.launch_brew_load();
                    return;
                }
                drop(s);
                self.launch(vec![]);
            }
            TAG_OPT_DESELECT => {
                s.opt_selected.clear();
                drop(s);
                self.render_body();
            }
            TAG_QUICK_LOOK if s.mode == Mode::Optimize => {
                drop(s);
                if confirm_alert(
                    l.t("刷新 QuickLook 缩略图？", "Refresh QuickLook thumbnails?"),
                    l.t(
                        "预览显示异常时，可清空缩略图缓存并重置预览生成器。访达会按需重新生成缩略图。此操作不会执行列表中勾选的任务。",
                        "If previews are incorrect, clear the thumbnail cache and reset preview generators. Finder rebuilds thumbnails on demand. Selected tasks will stay untouched.",
                    ),
                    l.t("刷新", "Refresh"),
                    l.t("取消", "Cancel"),
                    NSAlertStyle::Informational,
                    self.mtm(),
                ) {
                    self.launch_optimize_apply(OptimizeAction::QuickLook);
                }
            }
            TAG_OPT_APPLY => {
                let Some(rep) = s.opt_report.clone() else {
                    return;
                };
                let ids: Vec<_> = s.selected_optimizations().map(|it| it.id).collect();
                if ids.is_empty() {
                    return;
                }
                let mut body = rep
                    .items
                    .iter()
                    .filter(|item| ids.contains(&item.id))
                    .map(|item| format!("• {}", l.t(&item.title_zh, &item.title_en)))
                    .collect::<Vec<_>>()
                    .join("\n");
                if ids.contains(&optimize::OptimizeId::QuarantineHistory) {
                    body.push_str(l.t(
                        "\n\n下载来源记录将永久删除，无法撤销。",
                        "\n\nDeleting download history is permanent.",
                    ));
                }
                body.push_str(l.t("\n\n仅执行并复核以上任务。取消只停止剩余操作。", "\n\nOnly these tasks will run and be rechecked. Cancelling stops remaining work."));
                drop(s);
                if confirm_alert(
                    l.t("执行已选的系统优化？", "Run selected optimizations?"),
                    &body,
                    l.t("开始执行", "Run Now"),
                    l.t("取消", "Cancel"),
                    NSAlertStyle::Informational,
                    self.mtm(),
                ) {
                    self.launch_optimize_apply(OptimizeAction::Selected { ids, report: rep });
                }
            }
            tag if (TAG_SPACE_LOC_BASE..=TAG_SPACE_LOC_BASE + 3).contains(&tag) => {
                let home = s.scope.home.clone();
                let target = match tag - TAG_SPACE_LOC_BASE {
                    1 => home.join("Library"),
                    2 => PathBuf::from("/Applications"),
                    3 => PathBuf::from("/Volumes"),
                    _ => home,
                };
                drop(s);
                self.resolve_folder(target, FolderRequest::Location);
            }
            TAG_CHOOSE_FOLDER => {
                let panel = NSOpenPanel::openPanel(self.mtm());
                panel.setCanChooseFiles(false);
                panel.setCanChooseDirectories(true);
                panel.setAllowsMultipleSelection(false);
                panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&ns(&s
                    .path()
                    .to_string_lossy()))));
                drop(s);
                if panel.runModal() == NSModalResponseOK
                    && let Some(p) = panel.URL().and_then(|u| u.path())
                {
                    self.resolve_folder(PathBuf::from(p.to_string()), FolderRequest::Choose);
                }
            }
            TAG_BACK => {
                if s.space_large {
                    if let Some(r) = s.report.as_mut() {
                        r.show_space_directory();
                    }
                    s.space_large = false;
                    s.selected.clear();
                    s.selection_changed();
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_body();
                    return;
                }
                if s.navigate(None) {
                    drop(s);
                    self.render_body();
                } else if s.can_go_back()
                    && let Some(parent) = s.path().parent().map(Path::to_path_buf)
                {
                    drop(s);
                    self.show_toast(
                        l.t(
                            "目录索引已释放，正在重新扫描返回上一级…",
                            "Directory index was released; rescanning parent…",
                        ),
                        ToastTone::Info,
                    );
                    self.launch_with_restore(vec![], Some(parent));
                }
            }
            TAG_REVIEW => {
                s.review = !s.review;
                if !s.review {
                    s.delete_mode = cleanup::DeleteMode::Trash;
                }
                s.review_y = 0.;
                drop(s);
                self.render_body();
            }
            TAG_DELETE_MODE_TRASH | TAG_DELETE_MODE_PERMANENT => {
                let next = if tag == TAG_DELETE_MODE_PERMANENT {
                    if s.trash_only() {
                        return;
                    }
                    cleanup::DeleteMode::Permanent
                } else {
                    cleanup::DeleteMode::Trash
                };
                s.delete_mode = next;
                let was_review = s.review;
                drop(s);
                if was_review {
                    self.render_body();
                } else {
                    self.refresh_selection_ui();
                }
            }
            TAG_TRASH => {
                let rows = s.chosen();
                let all_safe = rows
                    .iter()
                    .all(|r| r.safety_tier() == SafetyTier::SafeCache);
                if rows.is_empty() || (!s.review && !all_safe) {
                    return;
                }
                let delete_mode = s.delete_mode;
                if delete_mode == cleanup::DeleteMode::Permanent && s.trash_only() {
                    return;
                }
                let planned_bytes: u64 =
                    rows.iter().fold(0u64, |acc, r| acc.saturating_add(r.bytes));
                if planned_bytes > cleanup::MAX_BATCH_DELETE_BYTES {
                    drop(s);
                    show_alert(
                        l.t("超出单次安全清理上限", "Single-Batch Limit Exceeded"),
                        &format!(
                            "{} ({})。\n\n{}",
                            l.t(
                                "当前已选总量超过 100 GiB 单次保护上限",
                                "Selected total exceeds the 100 GiB single-batch safety limit",
                            ),
                            size(planned_bytes),
                            l.t(
                                "请取消勾选部分大项，分批核对后再清理。",
                                "Uncheck some large items and clean them in smaller batches.",
                            ),
                        ),
                        NSAlertStyle::Warning,
                        l.t("好", "OK"),
                        self.mtm(),
                    );
                    return;
                }
                let bytes = size(planned_bytes);
                let context = s.review_context();
                drop(s);
                let still_reviewed = || {
                    let s = self.state();
                    s.review_context() == context
                        && s.delete_mode == delete_mode
                        && (s.review || all_safe)
                        && !v.quit_pending.get()
                        && !v.terminating.get()
                        && v.window.isVisible()
                };
                if delete_mode == cleanup::DeleteMode::Permanent {
                    let mut preview: Vec<String> = rows
                        .iter()
                        .take(5)
                        .map(|r| format!("• {}", r.name()))
                        .collect();
                    if rows.len() > 5 {
                        preview.push(if l == Lang::Zh {
                            format!("… 等共 {} 项", rows.len())
                        } else {
                            format!("… and {} more", rows.len() - 5)
                        });
                    }
                    let body = format!(
                        "{} {} · {bytes}\n\n{}\n\n{}",
                        l.t("即将永久删除", "Will permanently delete"),
                        if l == Lang::Zh {
                            format!("{} 项", rows.len())
                        } else {
                            format!("{} item(s)", rows.len())
                        },
                        preview.join("\n"),
                        l.t(
                            "警告：彻底清理会直接删除文件与目录，不会经过废纸篓，且无法恢复。请确认已核对清单并退出相关应用。",
                            "Warning: Permanent deletion bypasses Trash and cannot be undone. Confirm you reviewed every item and quit affected apps."
                        ),
                    );
                    if confirm_destructive_alert(
                        l.t(
                            "彻底清理已选项目？（不可恢复）",
                            "Permanently delete selected items?",
                        ),
                        &body,
                        l.t("彻底清理", "Delete Permanently"),
                        l.t("取消", "Cancel"),
                        self.mtm(),
                    ) && still_reviewed()
                    {
                        self.launch_clean(rows, cleanup::DeleteMode::Permanent);
                    } else if still_reviewed() {
                        self.state().delete_mode = cleanup::DeleteMode::Trash;
                        self.render_body();
                    }
                } else {
                    let body = format!(
                        "{} · {bytes}\n\n{}",
                        rows.len(),
                        l.t(
                            "请确认已核对列表并退出相关应用。清倒废纸篓后才会释放空间。",
                            "Review the list and quit affected apps. Space is reclaimed after emptying Trash."
                        )
                    );
                    if confirm_alert(
                        l.t(
                            "将已核对的项目移至废纸篓？",
                            "Move reviewed items to Trash?",
                        ),
                        &body,
                        l.t("移至废纸篓", "Move to Trash"),
                        l.t("取消", "Cancel"),
                        NSAlertStyle::Warning,
                        self.mtm(),
                    ) && still_reviewed()
                    {
                        self.launch_clean(rows, cleanup::DeleteMode::Trash);
                    }
                }
            }
            TAG_DESELECT => {
                let was_review = s.review;
                s.selected.clear();
                s.selection_changed();
                drop(s);
                if was_review {
                    self.render_body();
                } else {
                    self.refresh_selection_ui();
                }
            }
            TAG_CLEAR_PROTECTED => {
                drop(s);
                if !confirm_alert(
                    l.t("清空所有受保护路径？", "Clear all protected paths?"),
                    l.t(
                        "下次扫描将重新包括这些项目。",
                        "These items will be included in future scans.",
                    ),
                    l.t("全部清空", "Clear All"),
                    l.t("取消", "Cancel"),
                    NSAlertStyle::Warning,
                    self.mtm(),
                ) {
                    return;
                }
                save_ignore(&[]);
                v.protected_probes.borrow_mut().clear();
                self.invalidate_panels(&[]);
                self.render_body();
                self.show_toast(
                    l.t("已清空受保护路径列表", "Protected paths cleared"),
                    ToastTone::Success,
                );
            }
            tag if tag == TAG_SORT_BASE || tag == TAG_SORT_BASE + 1 => {
                s.sort.select(if tag == TAG_SORT_BASE {
                    sort::Field::Size
                } else {
                    sort::Field::Time
                });
                s.scroll_y = 0.;
                s.review_y = 0.;
                drop(s);
                self.render_results_only();
            }
            TAG_SELECT_ALL => {
                let indices = s.visible(l);
                let was_review = s.review;
                s.toggle_visible_selection(&indices);
                let now_review = s.review;
                drop(s);
                if was_review || now_review {
                    self.render_body();
                } else {
                    self.refresh_selection_ui();
                }
            }
            tag if (TAG_LARGE_MIN_BASE..=TAG_LARGE_MIN_BASE + 2).contains(&tag) => {
                let next_min = space::LARGE_THRESHOLDS[(tag - TAG_LARGE_MIN_BASE) as usize];
                if s.scope.minimum != next_min {
                    s.scope.minimum = next_min;
                    if s.mode == Mode::Space && s.space_large {
                        if let Some(r) = s.report.as_mut() {
                            r.show_space_large_files(next_min);
                        }
                        s.selected.clear();
                        s.selection_changed();
                        s.scroll_y = 0.;
                        drop(s);
                        self.render_results_only();
                    } else {
                        let had_report = s.report.is_some();
                        s.clear_report();
                        drop(s);
                        self.render_body();
                        if had_report {
                            self.launch(vec![]);
                        }
                    }
                }
            }
            tag if (TAG_VIEW_MODE_BASE..=TAG_VIEW_MODE_BASE + 2).contains(&tag) => {
                let idx = tag - TAG_VIEW_MODE_BASE;
                if idx == 2 {
                    if !s.space_large {
                        let min_b = s.scope.minimum;
                        let ok = s
                            .report
                            .as_mut()
                            .is_some_and(|r| r.show_space_large_files(min_b));
                        if !ok {
                            drop(s);
                            self.show_toast(
                                l.t(
                                    "目录索引已释放，点击「重新扫描」可查看大文件",
                                    "Directory index released; rescan to inspect large files",
                                ),
                                ToastTone::Info,
                            );
                            return;
                        }
                        s.space_large = true;
                        s.selected.clear();
                        s.selection_changed();
                        s.scroll_y = 0.;
                        s.large_filter = LargeFilter::All;
                        drop(s);
                        self.render_body();
                    }
                } else {
                    let want_map = idx == 0;
                    if s.space_large || s.map != want_map {
                        if s.space_large {
                            if let Some(r) = s.report.as_mut() {
                                r.show_space_directory();
                            }
                            s.space_large = false;
                            s.selected.clear();
                            s.selection_changed();
                            s.scroll_y = 0.;
                        }
                        s.map = want_map;
                        drop(s);
                        self.render_body();
                    }
                }
            }
            tag if tag == TAG_AUTO_UPDATE_BASE || tag == TAG_AUTO_UPDATE_BASE + 1 => {
                let enabled = tag == TAG_AUTO_UPDATE_BASE + 1;
                updater_ui::save_auto_check_pref(enabled);
                drop(s);
                self.render_body();
                self.show_toast(
                    if enabled {
                        l.t("已开启每日自动检查更新", "Daily update checks enabled")
                    } else {
                        l.t("已关闭自动检查更新", "Automatic update checks disabled")
                    },
                    ToastTone::Info,
                );
            }
            tag if (TAG_SMART_FILTER_BASE..=TAG_SMART_FILTER_BASE + 6).contains(&tag) => {
                let idx = (tag - TAG_SMART_FILTER_BASE) as usize;
                let next = if idx == 0 {
                    None
                } else {
                    SmartCategory::ALL.get(idx - 1).copied()
                };
                if s.smart_category != next {
                    s.smart_category = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
                }
            }
            tag if (TAG_SAFETY_FILTER_BASE..=TAG_SAFETY_FILTER_BASE + 2).contains(&tag) => {
                let next = match tag - TAG_SAFETY_FILTER_BASE {
                    1 => SafetyFilter::SafeOnly,
                    2 => SafetyFilter::ReviewOnly,
                    _ => SafetyFilter::All,
                };
                if s.safety_filter != next {
                    s.safety_filter = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
                }
            }
            tag if (TAG_SIZE_FILTER_BASE..=TAG_SIZE_FILTER_BASE + 3).contains(&tag) => {
                let next = match tag - TAG_SIZE_FILTER_BASE {
                    1 => 50_000_000,
                    2 => 200_000_000,
                    3 => 1_000_000_000,
                    _ => 0,
                };
                if s.min_size_bytes != next {
                    s.min_size_bytes = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
                }
            }
            tag if (TAG_AGE_FILTER_BASE..=TAG_AGE_FILTER_BASE + 2).contains(&tag) => {
                let next = match tag - TAG_AGE_FILTER_BASE {
                    1 => 30,
                    2 => 90,
                    _ => 0,
                };
                if s.min_age_days != next {
                    s.min_age_days = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
                }
            }
            TAG_OPEN_FILTER_MENU => {
                drop(s);
                self.show_filter_menu();
            }
            TAG_SELECT_SAFE => {
                let indices = s.visible(l);
                if let Some(report) = s.report.as_ref() {
                    let safe_indices: Vec<usize> = indices
                        .into_iter()
                        .filter(|&i| report.rows[i].safety_tier() == SafetyTier::SafeCache)
                        .collect();
                    if safe_indices.is_empty() {
                        drop(s);
                        self.show_toast(
                            l.t(
                                "当前筛选下没有可勾选的安全缓存",
                                "No safe caches in current view",
                            ),
                            ToastTone::Info,
                        );
                        return;
                    }
                    let all_safe_selected = safe_indices.iter().all(|i| s.selected.contains(i));
                    if all_safe_selected {
                        for i in safe_indices {
                            s.selected.remove(&i);
                        }
                    } else {
                        for i in safe_indices {
                            s.selected.insert(i);
                        }
                    }
                    s.selection_changed();
                    drop(s);
                    self.refresh_selection_ui();
                }
            }
            tag if (TAG_DEV_FILTER_BASE..=TAG_DEV_FILTER_BASE + 2).contains(&tag) => {
                let next = match tag - TAG_DEV_FILTER_BASE {
                    1 => Some(Kind::Build),
                    2 => Some(Kind::Package),
                    _ => None,
                };
                if s.kind_filter != next {
                    s.kind_filter = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
                }
            }
            tag if (TAG_LARGE_FILTER_BASE..=TAG_LARGE_FILTER_BASE + 3).contains(&tag) => {
                let next = match tag - TAG_LARGE_FILTER_BASE {
                    1 => LargeFilter::Video,
                    2 => LargeFilter::PackageArchive,
                    3 => LargeFilter::Other,
                    _ => LargeFilter::All,
                };
                if s.large_filter != next {
                    s.large_filter = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
                }
            }
            tag if (TAG_APPS_FILTER_BASE..=TAG_APPS_FILTER_BASE + 2).contains(&tag) => {
                let next = match tag - TAG_APPS_FILTER_BASE {
                    1 => AppsFilter::Universal,
                    2 => AppsFilter::Orphans,
                    _ => AppsFilter::All,
                };
                if s.apps_filter != next {
                    s.apps_filter = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
                }
            }
            tag if tag == TAG_MENUBAR_ENABLED_BASE || tag == TAG_MENUBAR_ENABLED_BASE + 1 => {
                let enabled = tag == TAG_MENUBAR_ENABLED_BASE + 1;
                set_bool_pref("tidoMenuBarEnabled", enabled);
                drop(s);
                self.apply_menu_bar_pref(enabled);
                self.render_body();
                self.show_toast(
                    if enabled {
                        l.t("已开启状态栏常驻", "Menu bar residency enabled")
                    } else {
                        l.t("已关闭状态栏常驻", "Menu bar residency disabled")
                    },
                    ToastTone::Info,
                );
            }
            TAG_MENUBAR_SHOW_ICON => {
                let metrics = menu_bar_metrics();
                if !telemetry::menu_bar_slot_specs(metrics, v.has_battery.get()).is_empty() {
                    set_menu_bar_show_icon(!menu_bar_show_icon());
                    drop(s);
                    self.apply_menu_bar_metrics(metrics);
                    self.render_body();
                }
            }
            tag if (TAG_MENUBAR_METRIC_BASE..TAG_MENUBAR_METRIC_BASE + 7).contains(&tag) => {
                let idx = (tag - TAG_MENUBAR_METRIC_BASE) as usize;
                if let Some(&(bit, _, _)) = telemetry::MenuBarMetrics::ITEMS.get(idx) {
                    let next = menu_bar_metrics().toggle(bit);
                    set_menu_bar_metrics(next);
                    drop(s);
                    self.apply_menu_bar_metrics(next);
                    self.render_body();
                }
            }
            tag if (TAG_MENUBAR_PRESET_BASE..=TAG_MENUBAR_PRESET_BASE + 2).contains(&tag) => {
                let has_bat = v.has_battery.get();
                let next = match tag - TAG_MENUBAR_PRESET_BASE {
                    0 => telemetry::MenuBarMetrics::from_raw(telemetry::MenuBarMetrics::NONE),
                    1 => telemetry::MenuBarMetrics::from_raw(
                        telemetry::MenuBarMetrics::CPU
                            | telemetry::MenuBarMetrics::MEM
                            | telemetry::MenuBarMetrics::DISK,
                    ),
                    _ => telemetry::MenuBarMetrics::from_raw(if has_bat {
                        telemetry::MenuBarMetrics::ALL_MASK
                    } else {
                        telemetry::MenuBarMetrics::ALL_MASK & !telemetry::MenuBarMetrics::BATTERY
                    }),
                };
                let is_icon_preset = tag == TAG_MENUBAR_PRESET_BASE;
                if is_icon_preset {
                    set_menu_bar_show_icon(true);
                }
                if !is_icon_preset && menu_bar_metrics() == next {
                    return;
                }
                set_menu_bar_metrics(next);
                drop(s);
                self.apply_menu_bar_metrics(next);
                self.render_body();
            }
            tag if (TAG_CHANGE_FILTER_BASE..=TAG_CHANGE_FILTER_BASE + 3).contains(&tag) => {
                let next = match tag - TAG_CHANGE_FILTER_BASE {
                    1 => ChangeFilter::Grown,
                    2 => ChangeFilter::Shrunk,
                    3 => ChangeFilter::Activity,
                    _ => ChangeFilter::All,
                };
                if s.change_filter != next {
                    let change_list = (s.change_filter == ChangeFilter::Activity)
                        != (next == ChangeFilter::Activity);
                    s.change_filter = next;
                    s.scroll_y = 0.;
                    if change_list {
                        s.query.clear();
                    }
                    drop(s);
                    if change_list {
                        self.render_body();
                    } else {
                        self.render_results_only();
                    }
                }
            }
            TAG_CLEAR_SNAPSHOTS | TAG_CLEAR_ACTIVITY if s.mode == Mode::Changes => {
                let activity = tag == TAG_CLEAR_ACTIVITY;
                if activity != (s.change_filter == ChangeFilter::Activity) {
                    return;
                }
                let scope = s.scope.clone();
                drop(s);
                let (title, details, confirm) = if activity {
                    (
                        l.t("清空所有本地操作记录？", "Clear all local activity?"),
                        l.t("仅删除 operations.json，无法撤销。快照和已执行的操作不受影响。", "Permanently deletes operations.json. Snapshots and completed operations are unaffected."),
                        l.t("清空操作记录", "Clear Activity"),
                    )
                } else {
                    (
                        l.t("清空所有本地快照历史？", "Clear all local snapshots?"),
                        l.t("仅删除 usage.json，无法撤销。操作记录和实际文件不受影响。", "Permanently deletes usage.json. Activity and your files are unaffected."),
                        l.t("清空快照", "Clear Snapshots"),
                    )
                };
                if confirm_alert(
                    title,
                    details,
                    confirm,
                    l.t("取消", "Cancel"),
                    NSAlertStyle::Warning,
                    self.mtm(),
                ) {
                    self.clear_history(scope, activity);
                }
            }
            TAG_TOGGLE_MAP => {
                s.map = !s.map;
                drop(s);
                self.render_body();
            }
            TAG_CLEAR_FILTER => {
                s.query.clear();
                s.kind_filter = None;
                s.smart_category = None;
                s.safety_filter = SafetyFilter::All;
                s.min_size_bytes = 0;
                s.min_age_days = 0;
                s.large_filter = LargeFilter::All;
                s.change_filter = ChangeFilter::All;
                s.apps_filter = AppsFilter::All;
                s.scroll_y = 0.;
                drop(s);
                if let Some(field) = v.body.borrow().search_field.as_ref() {
                    field.setStringValue(&ns(""));
                }
                self.render_results_only();
            }
            tag if (TAG_LANG_BASE..=TAG_LANG_BASE + 2).contains(&tag) => {
                set_pref("tidoLanguage", tag - TAG_LANG_BASE);
                self.menu();
                s.message.clear();
                let next_l = language();
                drop(s);
                self.render_full();
                self.refresh_popover_ui();
                self.show_toast(
                    next_l.t("界面语言已切换为简体中文", "Language switched to English"),
                    ToastTone::Success,
                );
            }
            tag if (TAG_THEME_BASE..=TAG_THEME_BASE + 2).contains(&tag) => {
                set_pref("tidoTheme", tag - TAG_THEME_BASE);
                self.appearance();
                drop(s);
                self.render_body();
                self.refresh_popover_ui();
                self.show_toast(
                    match tag - TAG_THEME_BASE {
                        1 => l.t("已切换为浅色外观", "Switched to Light appearance"),
                        2 => l.t("已切换为深色外观", "Switched to Dark appearance"),
                        _ => l.t("外观已设为跟随系统", "Appearance set to Auto"),
                    },
                    ToastTone::Info,
                );
            }
            tag if decode_row_tag(tag).is_some() => {
                let (index, sub) = decode_row_tag(tag).unwrap();
                if s.mode == Mode::Optimize {
                    let Some(item) = s
                        .opt_report
                        .as_ref()
                        .and_then(|r| r.items.get(index))
                        .cloned()
                    else {
                        return;
                    };
                    match sub {
                        ROW_TOGGLE if item.selectable() => {
                            if !s.opt_selected.remove(&index) {
                                s.opt_selected.insert(index);
                            }
                            drop(s);
                            self.render_body();
                        }
                        ROW_REVEAL => {
                            if let Some(p) = item.reveal_path {
                                drop(s);
                                self.reveal_path(
                                    p,
                                    l.t("路径已不存在", "Path no longer exists"),
                                    false,
                                );
                            }
                        }
                        ROW_COPY_PATH => {
                            if let Some(cmd) = item.terminal_command {
                                drop(s);
                                if platform::write_plain_text_to_pasteboard(&cmd).is_ok() {
                                    self.show_toast(
                                        l.t(
                                            "已复制终端命令到剪贴板",
                                            "Terminal command copied to clipboard",
                                        ),
                                        ToastTone::Success,
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                let Some(row) = s.report.as_ref().and_then(|r| r.rows.get(index)).cloned() else {
                    return;
                };
                match sub {
                    ROW_TOGGLE if row.selectable() => {
                        let was_review = s.review;
                        if !s.selected.remove(&index) {
                            if row.kind == Kind::Related {
                                let parent = s
                                    .report
                                    .as_ref()
                                    .unwrap()
                                    .rows
                                    .iter()
                                    .position(|r| r.kind == Kind::App && r.group == row.group);
                                if !parent.is_some_and(|i| s.selected.contains(&i)) {
                                    drop(s);
                                    self.refresh_selection_ui();
                                    self.show_toast(
                                        l.t("请先勾选所属应用", "Select the app first"),
                                        ToastTone::Warning,
                                    );
                                    return;
                                }
                            }
                            s.selected.insert(index);
                        } else if row.kind == Kind::App {
                            let mut selected = std::mem::take(&mut s.selected);
                            selected
                                .retain(|&i| s.report.as_ref().unwrap().rows[i].group != row.group);
                            s.selected = selected;
                        }
                        s.selection_changed();
                        s.message.clear();
                        let now_review = s.review;
                        drop(s);
                        if was_review || now_review {
                            self.render_body();
                        } else {
                            self.refresh_selection_ui();
                        }
                    }
                    ROW_REVEAL => {
                        drop(s);
                        self.reveal_path(
                            row.path,
                            l.t(
                                "该路径当前已不存在（可能已被清理或移动）",
                                "Path no longer exists on disk",
                            ),
                            false,
                        );
                    }
                    ROW_INSPECT_SPACE if row.kind == Kind::Change => {
                        drop(s);
                        self.resolve_folder(row.path, FolderRequest::Inspect);
                    }
                    ROW_RECHECK_SOURCE if row.kind == Kind::Change => {
                        let Some(&mode) = MODES.get(row.group) else {
                            return;
                        };
                        let Some(snapshot) = row.snapshot else { return };
                        drop(s);
                        if mode.folder() {
                            self.resolve_folder(
                                snapshot.root.clone(),
                                FolderRequest::Recheck(mode, snapshot),
                            );
                        } else {
                            self.inspect_snapshot(mode, None, Some(&snapshot));
                        }
                    }
                    ROW_ENTER if row.kind == Kind::Folder => {
                        if s.navigate(Some(index)) {
                            drop(s);
                            self.render_body();
                        } else if s.mode == Mode::Space
                            && s.report.as_ref().is_some_and(|r| !r.has_space_index())
                        {
                            drop(s);
                            self.show_toast(
                                l.t(
                                    "目录索引已释放，正在重新扫描子目录…",
                                    "Directory index was released; rescanning folder…",
                                ),
                                ToastTone::Info,
                            );
                            self.launch_with_restore(vec![], Some(row.path));
                        }
                    }
                    ROW_RECHECK_BUILD if row.can_recheck_build() && !s.review => {
                        let context = s.review_context();
                        drop(s);
                        self.recheck_build(index, context);
                    }
                    ROW_INFO => {
                        let recheck = (row.can_recheck_build() && !s.review)
                            .then_some((index, s.review_context()));
                        drop(s);
                        self.show_row_info(&row, l, recheck);
                    }
                    ROW_PROTECT if row.selectable() => {
                        let protected_name = row.name();
                        let mut paths = s.scope.ignored.clone();
                        if !paths.contains(&row.path) {
                            paths.push(row.path);
                        }
                        save_ignore(&paths);
                        drop(s);
                        self.invalidate_panels(&paths);
                        self.render_body();
                        self.show_toast(
                            format!("{} · {protected_name}", l.t("已保护路径", "Protected")),
                            ToastTone::Success,
                        );
                        self.launch(vec![]);
                    }
                    ROW_KEEP_COPY if row.kind == Kind::Copy && !s.review => {
                        let kept_name = row.name();
                        if let Some(report) = s.report.as_mut() {
                            report.keep_copy(index);
                        }
                        s.selected.remove(&index);
                        s.selection_changed();
                        drop(s);
                        self.render_body();
                        self.show_toast(
                            format!("{} · {kept_name}", l.t("已锁定保留", "Keeping")),
                            ToastTone::Success,
                        );
                    }
                    ROW_APP_BUNDLE if row.kind == Kind::App => {
                        let choices = s
                            .report
                            .as_ref()
                            .unwrap()
                            .rows
                            .iter()
                            .enumerate()
                            .filter(|(_, r)| r.group == row.group && r.selectable())
                            .map(|(i, _)| i)
                            .collect::<Vec<_>>();
                        s.selected.extend(choices);
                        s.selection_changed();
                        s.review = true;
                        s.review_y = 0.;
                        drop(s);
                        self.render_body();
                    }
                    ROW_SLIM_APP if row.kind == Kind::App && row.selectable() => {
                        let Some((est, mas)) = thin::parse_universal_note(&row.note) else {
                            return;
                        };
                        if mas || est == 0 {
                            return;
                        }
                        let app_name = row.name();
                        let scope = s.scope.clone();
                        let body = format!(
                            "{app_name} · ~{}\n\n{}",
                            size(est),
                            l.t(
                                "仅在临时副本上移除 Intel x86_64 切片，并严格校验 Developer ID 签名与 Gatekeeper 公证通过后才替换。原应用将保留在废纸篓中，可随时恢复。",
                                "Removes Intel x86_64 slices on a staged APFS clone and verifies Developer ID signature + Gatekeeper before replacing. Original app is kept in Trash for rollback.",
                            )
                        );
                        drop(s);
                        if confirm_alert(
                            l.t("瘦身此通用架构应用？", "Slim this Universal app?"),
                            &body,
                            l.t("开始瘦身", "Slim App"),
                            l.t("取消", "Cancel"),
                            NSAlertStyle::Informational,
                            self.mtm(),
                        ) {
                            self.launch_slim_app(row, scope);
                        }
                    }
                    _ => (),
                }
            }
            _ => (),
        }
    }

    pub(super) fn monitor_select_tab(&self, idx: isize) {
        let v = self.ivars();
        let tab = match idx {
            1 => telemetry::MonitorTab::Memory,
            2 => telemetry::MonitorTab::Network,
            3 => telemetry::MonitorTab::PowerDisk,
            _ => telemetry::MonitorTab::Cpu,
        };
        v.monitor_tab.set(tab);
        match tab {
            telemetry::MonitorTab::Cpu => {
                v.monitor_sort.set(telemetry::MonitorSort::Cpu);
                v.monitor_sort_desc.set(true);
            }
            telemetry::MonitorTab::Memory => {
                v.monitor_sort.set(telemetry::MonitorSort::Memory);
                v.monitor_sort_desc.set(true);
            }
            telemetry::MonitorTab::Network => {
                if v.monitor_view.get() == telemetry::MonitorViewMode::Ports {
                    v.monitor_sort.set(telemetry::MonitorSort::Port);
                    v.monitor_sort_desc.set(false);
                }
            }
            telemetry::MonitorTab::PowerDisk => {
                if v.monitor_view.get() == telemetry::MonitorViewMode::Apps {
                    v.monitor_sort.set(telemetry::MonitorSort::DiskIo);
                    v.monitor_sort_desc.set(true);
                }
            }
        }
        v.monitor_scroll_y.set(0.0);
        self.refresh_monitor_live_ui();
    }

    pub(super) fn monitor_select_view(&self, idx: isize) {
        let v = self.ivars();
        let next = if idx == 1 {
            telemetry::MonitorViewMode::Ports
        } else {
            telemetry::MonitorViewMode::Apps
        };
        if v.monitor_view.get() == next {
            return;
        }
        v.monitor_view.set(next);
        match next {
            telemetry::MonitorViewMode::Ports => {
                v.monitor_sort.set(telemetry::MonitorSort::Port);
                v.monitor_sort_desc.set(false);
            }
            telemetry::MonitorViewMode::Apps => {
                let sort = match v.monitor_tab.get() {
                    telemetry::MonitorTab::Memory => telemetry::MonitorSort::Memory,
                    telemetry::MonitorTab::PowerDisk => telemetry::MonitorSort::DiskIo,
                    _ => telemetry::MonitorSort::Cpu,
                };
                v.monitor_sort.set(sort);
                v.monitor_sort_desc.set(true);
            }
        }
        v.monitor_scroll_y.set(0.0);
        self.refresh_monitor_live_ui();
    }

    pub(super) fn monitor_select_sort(&self, idx: isize) {
        let v = self.ivars();
        let next = match idx {
            1 => telemetry::MonitorSort::Memory,
            2 => telemetry::MonitorSort::DiskIo,
            3 => telemetry::MonitorSort::Port,
            4 => telemetry::MonitorSort::Name,
            _ => telemetry::MonitorSort::Cpu,
        };
        if v.monitor_sort.get() == next {
            v.monitor_sort_desc.set(!v.monitor_sort_desc.get());
        } else {
            v.monitor_sort.set(next);
            v.monitor_sort_desc.set(!matches!(
                next,
                telemetry::MonitorSort::Port | telemetry::MonitorSort::Name
            ));
        }
        v.monitor_scroll_y.set(0.0);
        self.refresh_monitor_live_ui();
    }

    pub(super) fn monitor_toggle_pause(&self) {
        let v = self.ivars();
        let paused = !v.monitor_paused.get();
        v.monitor_paused.set(paused);
        let l = language();
        if let Some(btn) = v.body.borrow().monitor_pause_btn.as_ref() {
            btn.set_title(l.t(
                if paused { "继续" } else { "暂停" },
                if paused { "Resume" } else { "Pause" },
            ));
        }
        self.restart_telemetry_schedule();
    }

    pub(super) fn monitor_force_refresh(&self) {
        let v = self.ivars();
        let epoch = v.telemetry_gen.get().wrapping_add(1);
        v.telemetry_gen.set(epoch);
        self.run_monitor_telemetry_tick(epoch, true);
    }

    pub(super) fn monitor_toggle_show_all(&self) {
        let v = self.ivars();
        v.monitor_show_all.set(!v.monitor_show_all.get());
        self.refresh_monitor_live_ui();
    }

    pub(super) fn monitor_toggle_expand(&self, idx: usize) {
        let (key, currently_expanded) = {
            let targets = self.ivars().monitor_action_targets.borrow();
            match targets.get(idx) {
                Some(MonitorRowTarget::Group { key, expanded, .. }) => (key.clone(), *expanded),
                _ => return,
            }
        };
        let mut expanded = self.ivars().monitor_expanded.borrow_mut();
        let mut collapsed = self.ivars().monitor_collapsed.borrow_mut();
        if currently_expanded {
            expanded.remove(&key);
            collapsed.insert(key);
        } else {
            collapsed.remove(&key);
            expanded.insert(key);
        }
        drop(collapsed);
        drop(expanded);
        self.refresh_monitor_live_ui();
    }

    pub(super) fn monitor_request_stop(&self, idx: usize, mode: telemetry::StopMode) {
        let l = language();
        let target = self
            .ivars()
            .monitor_action_targets
            .borrow()
            .get(idx)
            .cloned();
        let Some(target) = target else {
            return;
        };

        let (name, primary_pid, start_us, port) = match target {
            MonitorRowTarget::Group {
                name,
                primary_pid,
                primary_start_us,
                single: true,
                ..
            } => (name, primary_pid, primary_start_us, None),
            MonitorRowTarget::Process {
                name,
                pid,
                start_us,
                port,
            } => (name, pid, start_us, port),
            MonitorRowTarget::Group { .. } => return,
        };
        if start_us == 0 {
            return;
        }
        let label = format!("{name} (PID {primary_pid})");
        if mode == telemetry::StopMode::Force {
            let title = if l == Lang::Zh {
                format!("强制终止「{label}」？")
            } else {
                format!("Force stop “{label}”?")
            };
            let body = l.t(
                "强制停止会立即发送 SIGKILL / forceTerminate，未保存的数据可能丢失。确定继续吗？",
                "Force stopping immediately sends SIGKILL / forceTerminate. Any unsaved data may be lost.",
            );
            if !confirm_alert(
                &title,
                body,
                l.t("强制终止", "Force Stop"),
                l.t("取消", "Cancel"),
                NSAlertStyle::Warning,
                self.mtm(),
            ) {
                return;
            }
        }

        if !self
            .ivars()
            .monitor_stopping
            .borrow_mut()
            .insert(primary_pid)
        {
            return;
        }
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || {
                platform::telemetry::stop_process_verified(
                    primary_pid,
                    start_us,
                    port.as_ref().map(|(s, n)| (s.as_str(), *n)),
                    mode,
                )
            },
            move |outcome, _| {
                let Some(ctrl) = weak.load() else { return };
                ctrl.ivars()
                    .monitor_stopping
                    .borrow_mut()
                    .remove(&primary_pid);
                let l = language();
                use telemetry::StopOutcome;
                if matches!(outcome, StopOutcome::Stopped { .. }) {
                    let msg = if mode == telemetry::StopMode::Force {
                        format!("{} · {label}", l.t("已强制终止", "Force stopped"))
                    } else {
                        format!("{} · {label}", l.t("已发送停止请求", "Stop requested"))
                    };
                    ctrl.show_toast(msg, ToastTone::Success);
                    later(450, |c| {
                        if c.ivars().panels.borrow().current.mode == Mode::Monitor {
                            c.monitor_force_refresh();
                        }
                    });
                } else if matches!(outcome, StopOutcome::AlreadyExited { .. }) {
                    ctrl.show_toast(
                        format!("{} · {label}", l.t("进程已退出", "Already exited")),
                        ToastTone::Info,
                    );
                    ctrl.monitor_force_refresh();
                } else if matches!(outcome, StopOutcome::PidReused { .. }) {
                    ctrl.show_toast(
                        l.t(
                            "进程身份或端口归属已变化，已取消停止",
                            "Process or port ownership changed. Stop cancelled",
                        ),
                        ToastTone::Warning,
                    );
                    ctrl.monitor_force_refresh();
                } else if matches!(outcome, StopOutcome::Locked { .. }) {
                    ctrl.show_toast(
                        l.t(
                            "受系统安全保护，已阻止停止操作",
                            "Protected process; stop action blocked",
                        ),
                        ToastTone::Warning,
                    );
                } else if matches!(outcome, StopOutcome::PermissionDenied { .. }) {
                    ctrl.show_toast(
                        l.t(
                            "权限不足（不提权 sudo），无法停止该进程",
                            "Permission denied (no sudo)",
                        ),
                        ToastTone::Warning,
                    );
                } else {
                    ctrl.show_toast(
                        format!("{} · {label}", l.t("停止失败", "Failed to stop")),
                        ToastTone::Warning,
                    );
                }
            },
        );
    }

    pub(super) fn maybe_lazy_load_brew(&self) {
        let v = self.ivars();
        if v.brew_snapshot.borrow().is_some()
            || v.brew_load_cancelled.get()
            || v.jobs.borrow().running(Mode::Brew)
            || v.jobs.borrow().removing()
        {
            return;
        }
        let home = v.panels.borrow().current.scope.home.clone();
        if brew::detect(&home).is_none() {
            v.brew_not_installed.set(true);
            return;
        }
        v.brew_not_installed.set(false);
        self.launch_brew_load();
    }

    pub(super) fn brew_select_tab(&self, idx: isize) {
        let next = match idx {
            1 => BrewTab::Outdated,
            2 => BrewTab::Discover,
            3 => BrewTab::Services,
            _ => BrewTab::Installed,
        };
        let v = self.ivars();
        if v.brew_tab.get() == next {
            return;
        }
        v.brew_tab.set(next);
        v.brew_selected_key.replace(None);
        v.brew_scroll_y.set(0.0);
        self.render_body();
    }

    pub(super) fn brew_select_row(&self, idx: usize) {
        let v = self.ivars();
        let Some(key) = v.brew_list_keys.borrow().get(idx).cloned() else {
            return;
        };
        if v.brew_selected_key.borrow().as_deref() == Some(key.as_str()) {
            return;
        }
        v.brew_selected_key.replace(Some(key.clone()));
        {
            let bv = v.body.borrow();
            for (row_key, sel_bg) in &bv.brew_list_rows {
                sel_bg.setHidden(*row_key != key);
            }
        }
        self.render_brew_detail_only();
    }

    pub(super) fn brew_open_detail_homepage(&self) {
        let url = self.ivars().brew_detail_homepage.borrow().clone();
        if !url.is_empty() {
            platform::open_external_url(&url);
        }
    }

    pub(super) fn brew_reveal_detail_path(&self) {
        let l = language();
        let Some(path) = self.ivars().brew_detail_reveal_path.borrow().clone() else {
            return;
        };
        self.reveal_path(
            path,
            l.t("目标路径当前已不存在", "Target path no longer exists"),
            false,
        );
    }

    pub(super) fn brew_copy_detail_cmd(&self) {
        let l = language();
        let cmd = self.ivars().brew_detail_copy_cmd.borrow().clone();
        if !cmd.is_empty() && platform::write_plain_text_to_pasteboard(&cmd).is_ok() {
            self.show_toast(
                l.t("已复制命令到剪贴板", "Command copied to clipboard"),
                ToastTone::Success,
            );
        }
    }

    pub(super) fn brew_trigger_quick_search(&self, idx: usize) {
        let q = self
            .ivars()
            .body
            .borrow()
            .brew_quick_queries
            .get(idx)
            .cloned();
        if let Some(q) = q
            && !q.is_empty()
            && !self.current_busy()
        {
            self.launch_brew_discover(q);
        }
    }

    pub(super) fn brew_select_filter(&self, idx: isize) {
        let v = self.ivars();
        match v.brew_tab.get() {
            BrewTab::Installed | BrewTab::Outdated => {
                let next = match idx {
                    1 => BrewFilter::Formula,
                    2 => BrewFilter::Cask,
                    3 => BrewFilter::Leaves,
                    4 => BrewFilter::Orphan,
                    _ => BrewFilter::All,
                };
                if v.brew_filter.get() == next {
                    return;
                }
                v.brew_filter.set(next);
            }
            BrewTab::Discover => {
                let next = match idx {
                    1 => BrewDiscoverFilter::Formula,
                    2 => BrewDiscoverFilter::Cask,
                    3 => BrewDiscoverFilter::NotInstalled,
                    _ => BrewDiscoverFilter::All,
                };
                if v.brew_discover_filter.get() == next {
                    return;
                }
                v.brew_discover_filter.set(next);
            }
            BrewTab::Services => {
                let next = match idx {
                    1 => BrewServiceFilter::Running,
                    2 => BrewServiceFilter::Stopped,
                    _ => BrewServiceFilter::All,
                };
                if v.brew_service_filter.get() == next {
                    return;
                }
                v.brew_service_filter.set(next);
            }
        }
        v.brew_scroll_y.set(0.0);
        self.refresh_brew_list_only();
    }

    pub(super) fn brew_select_sort(&self, idx: isize) {
        let next = if idx == 1 {
            BrewSort::Name
        } else {
            BrewSort::Size
        };
        let v = self.ivars();
        if v.brew_sort.get() == next {
            return;
        }
        v.brew_sort.set(next);
        v.brew_scroll_y.set(0.0);
        self.refresh_brew_list_only();
    }

    pub(super) fn brew_copy_install_cmd(&self) {
        let l = language();
        if platform::write_plain_text_to_pasteboard(brew::OFFICIAL_INSTALL_CMD).is_ok() {
            self.show_toast(
                l.t(
                    "已复制 Homebrew 官方安装命令，请在终端中运行",
                    "Copied official Homebrew install command — run it in Terminal",
                ),
                ToastTone::Success,
            );
        }
    }

    pub(super) fn brew_show_cleanup_menu(&self) {
        if self.current_busy() {
            return;
        }
        let mtm = self.mtm();
        let l = language();
        let Some(anchor) = self.ivars().body.borrow().brew_cleanup_btn.clone() else {
            return;
        };
        let (clean_count, clean_bytes, auto_count) = self
            .ivars()
            .brew_snapshot
            .borrow()
            .as_ref()
            .map_or((0, 0, 0), |snap| {
                (
                    snap.cleanup_item_count,
                    snap.cleanup_reclaimable_bytes,
                    snap.autoremove_names.len(),
                )
            });

        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(l.t("清理维护", "Maintenance")));
        let clean_title = if clean_bytes > 0 {
            format!(
                "{} ({})",
                l.t("清理旧版本与缓存…", "Clean old versions & cache…"),
                size(clean_bytes)
            )
        } else if clean_count > 0 {
            format!(
                "{} ({clean_count})",
                l.t("清理旧版本与缓存…", "Clean old versions & cache…")
            )
        } else {
            l.t("清理旧版本与缓存…", "Clean old versions & cache…")
                .into()
        };
        let mi_clean = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &ns(&clean_title),
                Some(sel!(tidoBrewCleanup:)),
                &ns(""),
            )
        };
        unsafe { mi_clean.setTarget(Some(self)) };
        menu.addItem(&mi_clean);

        let auto_title = if auto_count > 0 {
            format!(
                "{} ({auto_count})",
                l.t("移除孤儿依赖…", "Autoremove unused deps…")
            )
        } else {
            l.t("移除孤儿依赖…", "Autoremove unused deps…").into()
        };
        let mi_auto = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &ns(&auto_title),
                Some(sel!(tidoBrewAutoremove:)),
                &ns(""),
            )
        };
        unsafe { mi_auto.setTarget(Some(self)) };
        menu.addItem(&mi_auto);

        let pt = CGPoint::new(0.0, anchor.bounds().size.height + 4.0);
        let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, pt, Some(&anchor));
    }

    pub(super) fn brew_confirm_upgrade_all(&self) {
        let l = language();
        let count = self
            .ivars()
            .brew_snapshot
            .borrow()
            .as_ref()
            .map_or(0, brew::BrewSnapshot::outdated_count);
        if count == 0 {
            return;
        }
        let body = if l == Lang::Zh {
            format!(
                "将通过 `brew upgrade` 升级全部 {count} 个可更新软件包。过程中可随时取消；若个别 Cask 需要管理员密码，会提示复制终端命令。"
            )
        } else {
            format!(
                "Runs `brew upgrade` for {count} outdated package(s). You can cancel anytime; if a Cask requires sudo, Tido will offer a copyable Terminal command."
            )
        };
        if confirm_alert(
            l.t("升级全部可更新包？", "Upgrade all outdated packages?"),
            &body,
            l.t("全部升级", "Upgrade All"),
            l.t("取消", "Cancel"),
            NSAlertStyle::Informational,
            self.mtm(),
        ) {
            self.launch_brew_op(brew::BrewOp::UpgradeAll);
        }
    }

    pub(super) fn brew_confirm_cleanup(&self) {
        let l = language();
        let (count, bytes) = self
            .ivars()
            .brew_snapshot
            .borrow()
            .as_ref()
            .map_or((0, 0), |s| {
                (s.cleanup_item_count, s.cleanup_reclaimable_bytes)
            });
        let body = if l == Lang::Zh {
            if bytes > 0 {
                format!(
                    "将运行 `brew cleanup`，删除旧版本与下载缓存（预计约 {count} 项，释放 {}）。",
                    size(bytes)
                )
            } else {
                "将运行 `brew cleanup`，删除旧版本、过期链接和下载缓存。".into()
            }
        } else if bytes > 0 {
            format!(
                "Runs `brew cleanup` to remove old versions and cached downloads (~{count} item(s), approx. {}).",
                size(bytes)
            )
        } else {
            "Runs `brew cleanup` to remove old versions, stale symlinks, and cached downloads."
                .into()
        };
        if confirm_alert(
            l.t(
                "清理 Homebrew 缓存与旧版？",
                "Clean Homebrew old versions & cache?",
            ),
            &body,
            l.t("立即清理", "Clean Now"),
            l.t("取消", "Cancel"),
            NSAlertStyle::Informational,
            self.mtm(),
        ) {
            self.launch_brew_op(brew::BrewOp::Cleanup);
        }
    }

    pub(super) fn brew_confirm_autoremove(&self) {
        let l = language();
        let names = self
            .ivars()
            .brew_snapshot
            .borrow()
            .as_ref()
            .map(|s| s.autoremove_names.clone())
            .unwrap_or_default();
        if names.is_empty() {
            self.show_toast(
                l.t(
                    "当前没有可安全移除的孤儿依赖",
                    "No unused dependencies to autoremove",
                ),
                ToastTone::Info,
            );
            return;
        }
        let preview = if names.len() > 8 {
            format!("{} … (+{})", names[..8].join(", "), names.len() - 8)
        } else {
            names.join(", ")
        };
        let body = if l == Lang::Zh {
            format!(
                "将运行 `brew autoremove`，移除不再被任何包依赖的 {} 个 Formula：\n{preview}",
                names.len()
            )
        } else {
            format!(
                "Runs `brew autoremove` to remove {} unused formulae:\n{preview}",
                names.len()
            )
        };
        if confirm_alert(
            l.t("移除孤儿依赖？", "Autoremove unused dependencies?"),
            &body,
            l.t("确认移除", "Remove"),
            l.t("取消", "Cancel"),
            NSAlertStyle::Warning,
            self.mtm(),
        ) {
            self.launch_brew_op(brew::BrewOp::Autoremove);
        }
    }

    pub(super) fn brew_trigger_row_action(&self, idx: usize) {
        let action = self.ivars().brew_row_actions.borrow().get(idx).cloned();
        let Some(action) = action else {
            return;
        };
        let l = language();
        match action {
            BrewRowAction::Upgrade { name, kind } => {
                self.launch_brew_op(brew::BrewOp::Upgrade { name, kind });
            }
            BrewRowAction::Install {
                name,
                kind,
                local_app_path,
            } => {
                if let Some(path) = local_app_path {
                    let title = if l == Lang::Zh {
                        format!("改由 Homebrew 安装「{name}」？")
                    } else {
                        format!("Install “{name}” via Homebrew?")
                    };
                    let body = if l == Lang::Zh {
                        format!(
                            "本机已存在 {}（非 Homebrew 管理）。继续执行 `brew install --{} {name}` 可能会被 Homebrew 拒绝或覆盖已有应用。",
                            path.display(),
                            if kind == brew::BrewKind::Cask {
                                "cask"
                            } else {
                                "formula"
                            }
                        )
                    } else {
                        format!(
                            "{} already exists outside Homebrew. Running `brew install --{} {name}` may fail or replace the existing app.",
                            path.display(),
                            if kind == brew::BrewKind::Cask {
                                "cask"
                            } else {
                                "formula"
                            }
                        )
                    };
                    if !confirm_alert(
                        &title,
                        &body,
                        l.t("仍要安装", "Install Anyway"),
                        l.t("取消", "Cancel"),
                        NSAlertStyle::Warning,
                        self.mtm(),
                    ) {
                        return;
                    }
                }
                self.launch_brew_op(brew::BrewOp::Install { name, kind });
            }
            BrewRowAction::Pin { name } => {
                self.launch_brew_op(brew::BrewOp::Pin { name });
            }
            BrewRowAction::Unpin { name } => {
                self.launch_brew_op(brew::BrewOp::Unpin { name });
            }
            BrewRowAction::Service { name, action } => {
                self.launch_brew_op(brew::BrewOp::Service { name, action });
            }
            BrewRowAction::Uninstall {
                name,
                kind,
                used_by,
            } => {
                let kind_lbl = kind.label();
                let title = if l == Lang::Zh {
                    format!("卸载 {kind_lbl}「{name}」？")
                } else {
                    format!("Uninstall {kind_lbl} “{name}”?")
                };
                let body = if !used_by.is_empty() {
                    let list = used_by.join(", ");
                    if l == Lang::Zh {
                        format!(
                            "注意：以下已安装包仍依赖「{name}」：{list}\nHomebrew 默认会阻止卸载仍在被依赖的 Formula。建议先卸载上层包。"
                        )
                    } else {
                        format!(
                            "Warning: “{name}” is still required by: {list}\nHomebrew blocks uninstalling required formulae by default."
                        )
                    }
                } else if l == Lang::Zh {
                    format!(
                        "将执行 `brew uninstall --{} {name}`。",
                        if kind == brew::BrewKind::Cask {
                            "cask"
                        } else {
                            "formula"
                        }
                    )
                } else {
                    format!(
                        "Runs `brew uninstall --{} {name}`.",
                        if kind == brew::BrewKind::Cask {
                            "cask"
                        } else {
                            "formula"
                        }
                    )
                };
                let style = if used_by.is_empty() {
                    NSAlertStyle::Warning
                } else {
                    NSAlertStyle::Critical
                };
                if confirm_alert(
                    &title,
                    &body,
                    l.t("确认卸载", "Uninstall"),
                    l.t("取消", "Cancel"),
                    style,
                    self.mtm(),
                ) {
                    self.launch_brew_op(brew::BrewOp::Uninstall { name, kind });
                }
            }
        }
    }
}

#[cfg(test)]
mod tag_tests {
    use super::*;

    #[test]
    fn action_tag_ranges_do_not_overlap() {
        let ranges = [
            ("view", TAG_VIEW_MODE_BASE, TAG_VIEW_MODE_BASE + 2),
            ("history", TAG_CLEAR_ACTIVITY, TAG_CLEAR_SNAPSHOTS),
            (
                "auto-update",
                TAG_AUTO_UPDATE_BASE,
                TAG_AUTO_UPDATE_BASE + 1,
            ),
            (
                "smart-filter",
                TAG_SMART_FILTER_BASE,
                TAG_SMART_FILTER_BASE + 6,
            ),
            (
                "change-filter",
                TAG_CHANGE_FILTER_BASE,
                TAG_CHANGE_FILTER_BASE + 3,
            ),
            (
                "apps-filter",
                TAG_APPS_FILTER_BASE,
                TAG_APPS_FILTER_BASE + 2,
            ),
            (
                "menubar",
                TAG_MENUBAR_ENABLED_BASE,
                TAG_MENUBAR_ENABLED_BASE + 1,
            ),
            (
                "metrics",
                TAG_MENUBAR_METRIC_BASE,
                TAG_MENUBAR_METRIC_BASE + 6,
            ),
            (
                "section",
                TAG_SECTION_BASE,
                TAG_SECTION_BASE + (NAV_SECTIONS.len() as isize - 1),
            ),
            ("safety", TAG_SAFETY_FILTER_BASE, TAG_SAFETY_FILTER_BASE + 2),
            ("size", TAG_SIZE_FILTER_BASE, TAG_SIZE_FILTER_BASE + 3),
            ("age", TAG_AGE_FILTER_BASE, TAG_AGE_FILTER_BASE + 2),
            (
                "presets",
                TAG_MENUBAR_PRESET_BASE,
                TAG_MENUBAR_PRESET_BASE + 2,
            ),
        ];
        for (i, (name, start, end)) in ranges.iter().enumerate() {
            assert!(end < &ROW_TAG_BASE, "{name} overlaps row action tags");
            for (other, other_start, other_end) in &ranges[i + 1..] {
                assert!(
                    end < other_start || other_end < start,
                    "{name} overlaps {other}"
                );
            }
        }
    }
}
