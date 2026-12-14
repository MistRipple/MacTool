use super::*;

impl Controller {
    pub(super) fn act(&self, tag: isize) {
        let v = self.ivars();
        let l = language();
        if (0..=9).contains(&tag) {
            let mode = MODES[tag as usize];
            v.panels.borrow_mut().switch(mode);
            self.limit_reports(REPORT_BUDGET);
            self.render();
            if mode == Mode::Changes && !self.current_busy() {
                self.launch(vec![])
            }
            return;
        }
        if self.current_busy() {
            if tag == 21
                && let Some(job) = v.jobs.borrow().0.get(&v.panels.borrow().current.mode)
            {
                job.progress.cancel()
            }
            return;
        }
        let mut s = self.state();
        // Read-only workers may overlap. Keep destructive operations and changes to
        // the protection list exclusive so no result can outlive a changed policy.
        if self.busy() && (matches!(tag, 27 | 30) || (tag >= 100 && tag % 10 == 4)) {
            drop(s);
            show_alert(
                l.t("仍有后台任务", "Background tasks in progress"),
                l.t(
                    "请等待扫描完成或取消扫描，再移动文件或更改保护路径。",
                    "Finish or cancel scans before moving files or changing protected paths.",
                ),
                NSAlertStyle::Informational,
                l.t("好", "OK"),
                self.mtm(),
            );
            return;
        }
        match tag {
            20 => {
                drop(s);
                self.launch(vec![]);
                return;
            }
            22 => {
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
                    s.scope.root = p;
                    s.reset();
                    s.report = None;
                    drop(s);
                    self.render();
                    self.launch(vec![]);
                }
                return;
            }
            23 => s.navigate(None),
            26 => {
                s.review = !s.review;
                s.review_y = 0.
            }
            27 => {
                let rows = s.chosen();
                if rows.is_empty() || !s.review {
                    return;
                }
                let bytes = size(rows.iter().map(|r| r.bytes).sum());
                let body=format!("{} · {bytes}\n\n{}",rows.len(),l.t("请确认已核对列表并退出相关应用。清倒废纸篓后才会释放空间。","Review the list and quit affected apps. Space is reclaimed after emptying Trash."));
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
                    self.launch(rows)
                }
                return;
            }
            28 => {
                s.selected.clear();
                s.review = false;
            }
            29 => {
                s.scope.minimum = match s.scope.minimum {
                    100_000_000 => 500_000_000,
                    500_000_000 => 1_000_000_000,
                    _ => 100_000_000,
                };
                s.reset();
                s.report = None
            }
            30 => {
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
                v.panels.borrow_mut().invalidate(&[]);
                self.render();
                self.show_toast(
                    l.t("已清空受保护路径列表", "Protected paths cleared"),
                    ToastTone::Success,
                );
                return;
            }
            36 | 37 => {
                s.sort.select(if tag == 36 {
                    sort::Field::Size
                } else {
                    sort::Field::Time
                });
                s.scroll_y = 0.;
                s.review_y = 0.;
            }
            38 => {
                let indices = s.visible(l);
                let all_sel = s.all_visible_selectable_selected(&indices);
                let state = &mut *s;
                if all_sel {
                    if let Some(report) = &state.report {
                        for &i in &indices {
                            let row = &report.rows[i];
                            if row.selectable() {
                                state.selected.remove(&i);
                            }
                        }
                    }
                    if state.selected.is_empty() {
                        state.review = false;
                    }
                } else if let Some(report) = &state.report {
                    for &i in &indices {
                        let row = &report.rows[i];
                        if row.selectable() && row.kind != Kind::Related {
                            state.selected.insert(i);
                        }
                    }
                }
            }
            70..=72 => {
                let next_min = match tag {
                    70 => 100_000_000,
                    71 => 500_000_000,
                    _ => 1_000_000_000,
                };
                if s.scope.minimum != next_min {
                    s.scope.minimum = next_min;
                    s.reset();
                    s.report = None;
                }
            }
            73 | 74 => {
                s.map = tag == 73;
            }
            75 | 76 => {
                let enabled = tag == 76;
                updater_ui::save_auto_check_pref(enabled);
                drop(s);
                self.render();
                self.show_toast(
                    if enabled {
                        l.t("已开启每日自动检查更新", "Daily update checks enabled")
                    } else {
                        l.t("已关闭自动检查更新", "Automatic update checks disabled")
                    },
                    ToastTone::Info,
                );
                return;
            }
            77..=80 => {
                let next = match tag {
                    78 => Some(Kind::Cache),
                    79 => Some(Kind::Log),
                    80 => Some(Kind::Installer),
                    _ => None,
                };
                if s.kind_filter != next {
                    s.kind_filter = next;
                    s.scroll_y = 0.;
                }
            }
            81..=83 => {
                let next = match tag {
                    82 => ChangeFilter::Grown,
                    83 => ChangeFilter::Shrunk,
                    _ => ChangeFilter::All,
                };
                if s.change_filter != next {
                    s.change_filter = next;
                    s.scroll_y = 0.;
                }
            }
            84 => {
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
                match history::clear(&scope) {
                    Ok(()) => {
                        {
                            let mut s = self.state();
                            s.reset();
                            s.report = Some(Report::default());
                        }
                        self.render();
                        self.show_toast(
                            l.t(
                                "已清空历史快照，下次扫描将建立新基线",
                                "Snapshots cleared. Next scan sets a new baseline",
                            ),
                            ToastTone::Success,
                        );
                    }
                    Err(_) => {
                        self.show_toast(
                            l.t("清空快照失败，请检查文件权限", "Failed to clear snapshots"),
                            ToastTone::Warning,
                        );
                    }
                }
                return;
            }
            33..=35 => {
                let target_kind = [Kind::Cache, Kind::Log, Kind::Installer][tag as usize - 33];
                s.kind_filter = if s.kind_filter == Some(target_kind) {
                    None
                } else {
                    Some(target_kind)
                };
                s.scroll_y = 0.;
            }
            32 => {
                s.map = !s.map;
            }
            31 => {
                s.query.clear();
                s.kind_filter = None;
                s.change_filter = ChangeFilter::All;
                s.scroll_y = 0.
            }
            60..=62 => {
                set_pref("tidoLanguage", tag - 60);
                self.menu();
                s.message.clear();
                let next_l = language();
                drop(s);
                self.render();
                self.show_toast(
                    next_l.t("界面语言已切换为简体中文", "Language switched to English"),
                    ToastTone::Success,
                );
                return;
            }
            63..=65 => {
                set_pref("tidoTheme", tag - 63);
                self.appearance();
                drop(s);
                self.render();
                self.show_toast(
                    match tag - 63 {
                        1 => l.t("已切换为浅色外观", "Switched to Light appearance"),
                        2 => l.t("已切换为深色外观", "Switched to Dark appearance"),
                        _ => l.t("外观已设为跟随系统", "Appearance set to Auto"),
                    },
                    ToastTone::Info,
                );
                return;
            }
            66 => updater_ui::save_auto_check_pref(!mistkit::preferences::load_auto_check_pref()),
            67 => {
                let show = s.mode != Mode::Settings;
                drop(s);
                if show {
                    self.act(9)
                }
                updater_ui::start_update_check(true);
                return;
            }
            68 => {
                platform::open_external_url(crate::core::updater::RELEASES_PAGE_URL);
                return;
            }
            69 => {
                let paths = ignored();
                drop(s);
                let body = if paths.is_empty() {
                    l.t(
                        "当前尚未添加受保护路径。你可以在扫描结果中点击盾牌图标保护重要文件或目录。",
                        "No protected paths yet. Click the shield icon on any scan result to protect it.",
                    )
                    .to_string()
                } else {
                    paths
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                show_alert(
                    l.t("已保护的路径", "Protected Paths"),
                    &body,
                    NSAlertStyle::Informational,
                    l.t("好", "OK"),
                    self.mtm(),
                );
                return;
            }
            100.. => {
                let index = (tag as usize - 100) / 10;
                let Some(row) = s.report.as_ref().and_then(|r| r.rows.get(index)).cloned() else {
                    return;
                };
                match tag % 10 {
                    0 if row.selectable() => {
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
                                    self.render();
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
                            s.review = false
                        }
                        s.message.clear();
                    }
                    1 => {
                        if !row.path.exists() {
                            drop(s);
                            self.show_toast(
                                l.t(
                                    "该路径当前已不存在（可能已被清理或移动）",
                                    "Path no longer exists on disk",
                                ),
                                ToastTone::Warning,
                            );
                            return;
                        }
                        let url = NSURL::fileURLWithPath(&ns(&row.path.to_string_lossy()));
                        NSWorkspace::sharedWorkspace()
                            .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
                        return;
                    }
                    7 if row.kind == Kind::Change => {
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
                        return;
                    }
                    8 if row.kind == Kind::Change => {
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
                        return;
                    }
                    2 if row.kind == Kind::Folder => s.navigate(Some(index)),
                    3 => {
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
                        drop(s);
                        show_alert(
                            row.kind.label(l),
                            &body,
                            NSAlertStyle::Informational,
                            l.t("好", "OK"),
                            self.mtm(),
                        );
                        return;
                    }
                    4 if row.selectable() => {
                        let protected_name = row.name();
                        let mut paths = s.scope.ignored.clone();
                        if !paths.contains(&row.path) {
                            paths.push(row.path);
                        }
                        save_ignore(&paths);
                        drop(s);
                        v.panels.borrow_mut().invalidate(&paths);
                        self.render();
                        self.show_toast(
                            format!("{} · {protected_name}", l.t("已保护路径", "Protected")),
                            ToastTone::Success,
                        );
                        self.launch(vec![]);
                        return;
                    }
                    6 if row.kind == Kind::Copy && !s.review => {
                        let kept_name = row.name();
                        if let Some(report) = s.report.as_mut() {
                            report.keep_copy(index);
                        }
                        s.selected.remove(&index);
                        drop(s);
                        self.render();
                        self.show_toast(
                            format!("{} · {kept_name}", l.t("已锁定保留", "Keeping")),
                            ToastTone::Success,
                        );
                        return;
                    }
                    5 if row.kind == Kind::App => {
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
                    }
                    _ => return,
                }
            }
            _ => return,
        }
        drop(s);
        self.render()
    }
}
