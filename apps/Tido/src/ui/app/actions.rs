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
pub(super) const TAG_LANG_BASE: isize = 60;
pub(super) const TAG_THEME_BASE: isize = 63;
pub(super) const TAG_CHECK_UPDATES: isize = 67;
pub(super) const TAG_RELEASES: isize = 68;
pub(super) const TAG_LARGE_MIN_BASE: isize = 70;
pub(super) const TAG_VIEW_MODE_BASE: isize = 73;
pub(super) const TAG_AUTO_UPDATE_BASE: isize = 75;
pub(super) const TAG_SMART_FILTER_BASE: isize = 77;
pub(super) const TAG_CHANGE_FILTER_BASE: isize = 81;
pub(super) const TAG_CLEAR_SNAPSHOTS: isize = 84;
pub(super) const TAG_DEV_FILTER_BASE: isize = 85;
pub(super) const TAG_LARGE_FILTER_BASE: isize = 88;
pub(super) const ROW_TAG_BASE: isize = 100;
pub(super) const ROW_TAG_STRIDE: isize = 10;
pub(super) const ROW_TOGGLE: isize = 0;
pub(super) const ROW_REVEAL: isize = 1;
pub(super) const ROW_ENTER: isize = 2;
pub(super) const ROW_INFO: isize = 3;
pub(super) const ROW_PROTECT: isize = 4;
pub(super) const ROW_APP_BUNDLE: isize = 5;
pub(super) const ROW_KEEP_COPY: isize = 6;
pub(super) const ROW_INSPECT_SPACE: isize = 7;
pub(super) const ROW_RECHECK_SOURCE: isize = 8;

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

    fn show_row_info(&self, row: &Row, l: Lang) {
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
        show_alert(
            row.kind.label(l),
            &body,
            NSAlertStyle::Informational,
            l.t("好", "OK"),
            self.mtm(),
        );
    }

    pub(super) fn act(&self, tag: isize) {
        let v = self.ivars();
        let l = language();
        if (0..=9).contains(&tag) {
            let mode = MODES[tag as usize];
            let prev_mode = v.panels.borrow().current.mode;
            if prev_mode == Mode::Settings {
                self.save_settings_scroll();
            }
            v.panels.borrow_mut().switch(mode);
            if prev_mode != mode && v.jobs.borrow().running(prev_mode) {
                self.indicate(prev_mode, InlineFeedbackState::Loading);
            }
            self.indicate(mode, InlineFeedbackState::Idle);
            self.limit_reports(REPORT_BUDGET);
            self.update_sidebar_selection(mode);
            self.render_body();
            if let Some(job) = v.jobs.borrow().0.get(&mode) {
                self.show_progress(job);
            }
            if mode == Mode::Settings {
                self.probe_protected_paths(ignored());
            } else if mode == Mode::Changes && !self.current_busy() && !v.jobs.borrow().removing() {
                self.launch(vec![]);
            }
            return;
        }
        if tag == TAG_CHECK_UPDATES {
            if v.panels.borrow().current.mode != Mode::Settings {
                self.act(9);
            }
            updater_ui::start_update_check(true);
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
            {
                job.progress.cancel();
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
                        ROW_INFO => self.show_row_info(&row, l),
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
            && (matches!(tag, TAG_TRASH | TAG_CLEAR_PROTECTED | TAG_CLEAR_SNAPSHOTS)
                || decode_row_tag(tag).is_some_and(|(_, sub)| sub == ROW_PROTECT))
        {
            drop(s);
            show_alert(
                l.t("仍有后台任务", "Background tasks in progress"),
                l.t(
                    "请等待扫描完成或取消扫描，再移动文件、更改保护路径或清空快照。",
                    "Finish or cancel scans before moving files, editing protected paths, or clearing snapshots.",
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
                drop(s);
                self.launch(vec![]);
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
                    && let Some(p) = panel
                        .URL()
                        .and_then(|u| u.path())
                        .and_then(|p| PathBuf::from(p.to_string()).canonicalize().ok())
                {
                    let mut s = self.state();
                    if !scan::folder_supported(&s.scope, s.mode, &p) {
                        drop(s);
                        self.show_toast(
                            l.t(
                                "系统、资源库或软件包目录不可在此模式清理，可在「空间分析」中只读查看",
                                "System, Library, or package folders can’t be cleaned here; inspect read-only in Disk Usage",
                            ),
                            ToastTone::Warning,
                        );
                        return;
                    }
                    s.scope.root = p;
                    s.clear_report();
                    drop(s);
                    self.render_body();
                    self.launch(vec![]);
                }
            }
            TAG_BACK => {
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
                s.review_y = 0.;
                drop(s);
                self.render_body();
            }
            TAG_TRASH => {
                let rows = s.chosen();
                if rows.is_empty() || !s.review {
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
                                "请取消勾选部分大项，分批核对并移至废纸篓。",
                                "Uncheck some large items and move them to Trash in smaller batches.",
                            ),
                        ),
                        NSAlertStyle::Warning,
                        l.t("好", "OK"),
                        self.mtm(),
                    );
                    return;
                }
                let bytes = size(planned_bytes);
                let body = format!(
                    "{} · {bytes}\n\n{}",
                    rows.len(),
                    l.t(
                        "请确认已核对列表并退出相关应用。清倒废纸篓后才会释放空间。",
                        "Review the list and quit affected apps. Space is reclaimed after emptying Trash."
                    )
                );
                drop(s);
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
                ) {
                    self.launch(rows);
                }
            }
            TAG_DESELECT => {
                let was_review = s.review;
                s.selected.clear();
                s.review = false;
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
                let next_min = match tag - TAG_LARGE_MIN_BASE {
                    0 => 100_000_000,
                    1 => 500_000_000,
                    _ => 1_000_000_000,
                };
                if s.scope.minimum != next_min {
                    let had_report = s.report.is_some();
                    s.scope.minimum = next_min;
                    s.clear_report();
                    drop(s);
                    self.render_body();
                    if had_report {
                        self.launch(vec![]);
                    }
                }
            }
            tag if tag == TAG_VIEW_MODE_BASE || tag == TAG_VIEW_MODE_BASE + 1 => {
                let next = tag == TAG_VIEW_MODE_BASE;
                if s.map != next {
                    s.map = next;
                    drop(s);
                    self.render_body();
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
            tag if (TAG_SMART_FILTER_BASE..=TAG_SMART_FILTER_BASE + 3).contains(&tag) => {
                let next = match tag - TAG_SMART_FILTER_BASE {
                    1 => Some(Kind::Cache),
                    2 => Some(Kind::Log),
                    3 => Some(Kind::Installer),
                    _ => None,
                };
                if s.kind_filter != next {
                    s.kind_filter = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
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
            tag if (TAG_CHANGE_FILTER_BASE..=TAG_CHANGE_FILTER_BASE + 2).contains(&tag) => {
                let next = match tag - TAG_CHANGE_FILTER_BASE {
                    1 => ChangeFilter::Grown,
                    2 => ChangeFilter::Shrunk,
                    _ => ChangeFilter::All,
                };
                if s.change_filter != next {
                    s.change_filter = next;
                    s.scroll_y = 0.;
                    drop(s);
                    self.render_results_only();
                }
            }
            TAG_CLEAR_SNAPSHOTS => {
                let scope = s.scope.clone();
                drop(s);
                if !confirm_alert(
                    l.t("清空所有本地快照历史？", "Clear all local snapshots?"),
                    l.t(
                        "仅清除本机保存的体积对比基线（usage.json），不会影响任何实际文件。",
                        "Removes only the local size baseline history (usage.json). Your files stay untouched.",
                    ),
                    l.t("清空快照", "Clear Snapshots"),
                    l.t("取消", "Cancel"),
                    NSAlertStyle::Warning,
                    self.mtm(),
                ) {
                    return;
                }
                let weak = objc2::rc::Weak::new(self);
                mistkit::app::background(
                    self.mtm(),
                    move || history::clear(&scope),
                    move |res, _| {
                        let Some(ctrl) = weak.load() else {
                            return;
                        };
                        let l = language();
                        match res {
                            Ok(()) => {
                                let is_changes = {
                                    let mut panels = ctrl.ivars().panels.borrow_mut();
                                    let active = panels.current.mode == Mode::Changes;
                                    if let Some(panel) = panels.get_mut(Mode::Changes) {
                                        panel.reset();
                                        panel.retained = 0;
                                        panel.report = Some(Report::default());
                                    }
                                    active
                                };
                                if is_changes {
                                    ctrl.render_body();
                                }
                                ctrl.show_toast(
                                    l.t(
                                        "已清空历史快照，下次扫描将建立新基线",
                                        "Snapshots cleared. Next scan sets a new baseline",
                                    ),
                                    ToastTone::Success,
                                );
                            }
                            Err(_) => {
                                ctrl.show_toast(
                                    l.t(
                                        "清空快照失败，请检查文件权限",
                                        "Failed to clear snapshots",
                                    ),
                                    ToastTone::Warning,
                                );
                            }
                        }
                    },
                );
            }
            TAG_TOGGLE_MAP => {
                s.map = !s.map;
                drop(s);
                self.render_body();
            }
            TAG_CLEAR_FILTER => {
                s.query.clear();
                s.kind_filter = None;
                s.large_filter = LargeFilter::All;
                s.change_filter = ChangeFilter::All;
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
                        if s.selected.is_empty() {
                            s.review = false;
                        }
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
                        let target_dir = if row.path.is_dir() {
                            Some(row.path.clone())
                        } else {
                            row.path
                                .parent()
                                .filter(|p| p.is_dir())
                                .map(Path::to_path_buf)
                        };
                        let Some(dir) = target_dir.and_then(|p| p.canonicalize().ok()) else {
                            drop(s);
                            self.show_toast(
                                l.t(
                                    "目录已不存在，无法在空间分析中排查",
                                    "Folder no longer exists",
                                ),
                                ToastTone::Warning,
                            );
                            return;
                        };
                        drop(s);
                        self.inspect_snapshot(Mode::Space, Some(dir), None);
                    }
                    ROW_RECHECK_SOURCE if row.kind == Kind::Change => {
                        let Some(&mode) = MODES.get(row.group) else {
                            return;
                        };
                        let Some(snapshot) = row.snapshot else { return };
                        drop(s);
                        self.inspect_snapshot(
                            mode,
                            mode.folder().then(|| snapshot.root.clone()),
                            Some(&snapshot),
                        );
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
                    ROW_INFO => {
                        drop(s);
                        self.show_row_info(&row, l);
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
                        s.review = true;
                        s.review_y = 0.;
                        drop(s);
                        self.render_body();
                    }
                    _ => (),
                }
            }
            _ => (),
        }
    }
}
