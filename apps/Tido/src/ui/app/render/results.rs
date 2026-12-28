use super::*;
use crate::ui::glass::FloatingPillView;

impl Controller {
    pub(super) fn sort_controls(
        &self,
        host: &NSView,
        s: &State,
        l: Lang,
        frame: CGRect,
        busy: bool,
    ) {
        let selected = usize::from(s.sort.field == sort::Field::Time);
        let mut labels = [
            l.t("大小", "Size").to_string(),
            l.t("时间", "Time").to_string(),
        ];
        labels[selected].push_str(if s.sort.descending { " ↓" } else { " ↑" });
        let tabs = make_apple_segmented_tabs(
            &[&labels[0], &labels[1]],
            selected,
            frame,
            self,
            sel!(tidoSort:),
            self.mtm(),
        );
        if busy {
            tabs.setAlphaValue(0.55);
        }
        host.addSubview(&tabs);
    }

    pub(super) fn render_dock(&self, dock_host: &NSView, s: &State, l: Lang, busy: bool) {
        clear_subviews(dock_host);
        self.ivars().body.borrow_mut().clean_split_btn = None;
        let m = self.mtm();
        let body_w = dock_host.bounds().size.width;
        let Some(r) = s.report.as_ref() else {
            dock_host.setHidden(true);
            return;
        };
        let delete_mode = s.delete_mode;
        let pill_h = 46.;

        if !s.selected.is_empty() {
            dock_host.setHidden(false);
            let total_bytes = s
                .selected
                .iter()
                .fold(0u64, |acc, &i| acc.saturating_add(r.rows[i].bytes));
            let over_limit = total_bytes > cleanup::MAX_BATCH_DELETE_BYTES;
            let bytes = size(total_bytes);
            let sum_txt = if over_limit {
                format!(
                    "{} {} {} · {} {bytes} ({})",
                    l.t("已选", "Selected"),
                    s.selected.len(),
                    l.t("项", "items"),
                    l.t("预计释放", "Est."),
                    l.t("超出 100 GiB 上限", "Over 100 GiB limit")
                )
            } else if s.review {
                format!(
                    "{} {} {} · {} {bytes}",
                    match delete_mode {
                        cleanup::DeleteMode::Trash => l.t("待移废纸篓", "To Trash"),
                        cleanup::DeleteMode::Permanent => l.t("待彻底清理", "To Delete"),
                    },
                    s.selected.len(),
                    l.t("项", "items"),
                    l.t("共", "total"),
                )
            } else {
                format!(
                    "{} {} {} · {} {bytes}  {}",
                    l.t("已选", "Selected"),
                    s.selected.len(),
                    l.t("项", "items"),
                    l.t("预计释放", "Est."),
                    match delete_mode {
                        cleanup::DeleteMode::Trash => l.t("(移至废纸篓)", "(to Trash)"),
                        cleanup::DeleteMode::Permanent =>
                            l.t("(彻底清理 · 不可恢复)", "(Permanent · Irreversible)"),
                    }
                )
            };
            let split_w = if l == Lang::Zh { 134.0 } else { 172.0 };
            let all_safe = s
                .selected
                .iter()
                .all(|&i| r.rows[i].safety_tier() == SafetyTier::SafeCache);
            let btns_w = if s.review {
                84. + 8. + split_w
            } else if all_safe {
                62. + 8. + 66. + 8. + split_w
            } else {
                72. + 8. + 114.
            };
            let lbl = make_mono_digit_label(&sum_txt, 12.5, true, false, m);
            if over_limit {
                lbl.setTextColor(Some(&NSColor::systemOrangeColor()));
            }
            lbl.sizeToFit();
            let max_lw = (body_w - 80. - btns_w - 50.).max(140.);
            let lw = lbl.frame().size.width.ceil().min(max_lw);
            let pill_w = (22. + lw + 18. + btns_w + 10.).clamp(320., body_w - 80.);
            let pill_x = ((body_w - pill_w) * 0.5).round();
            let container =
                FloatingPillView::new(rect(pill_x, 6., pill_w, pill_h), pill_h * 0.5, m);
            dock_host.addSubview(&container);
            let surface = container.surface();

            lbl.setFrame(rect(22., 14.5, lw + 2., 17.));
            lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            surface.addSubview(&lbl);

            let (clean_title, clean_tip) = match delete_mode {
                cleanup::DeleteMode::Trash => (
                    l.t("移至废纸篓", "Move to Trash"),
                    l.t(
                        "核对后移至废纸篓（可从废纸篓恢复）",
                        "Confirm and move to Trash (recoverable)",
                    ),
                ),
                cleanup::DeleteMode::Permanent => (
                    l.t("彻底清理", "Delete Permanently"),
                    l.t(
                        "二次确认后永久删除（不可恢复）",
                        "Confirm and delete permanently (irreversible)",
                    ),
                ),
            };
            let menu_tip = l.t("选择清理方式（废纸篓 / 彻底清理）", "Choose clean mode");

            let mut bx = pill_w - 10.;
            if s.review {
                bx -= split_w;
                if s.trash_only() {
                    let button = self.action_toned(
                        &surface,
                        clean_title,
                        rect(bx, 8., split_w, 30.),
                        TAG_TRASH,
                        CapsuleTone::PrimaryAccent,
                    );
                    button.set_enabled(!busy);
                    button.setToolTip(Some(&ns(&cleanup::SkipReason::TrashOnly.describe(l))));
                    self.ivars().body.borrow_mut().clean_split_btn = None;
                } else {
                    let split = TidoSplitCleanButton::new(
                        clean_title,
                        clean_tip,
                        menu_tip,
                        rect(bx, 8., split_w, 30.),
                        12.,
                        TAG_TRASH,
                        self,
                        sel!(tidoClick:),
                        sel!(tidoOpenCleanModeMenu:),
                        m,
                    );
                    split.set_enabled(!busy);
                    surface.addSubview(&split);
                    self.ivars().body.borrow_mut().clean_split_btn = Some(split);
                }
                bx -= 8. + 84.;
                let back = self.action_toned(
                    &surface,
                    l.t("返回列表", "Back"),
                    rect(bx, 8., 84., 30.),
                    TAG_REVIEW,
                    CapsuleTone::SoftNeutral,
                );
                back.set_enabled(!busy);
            } else if all_safe {
                bx -= split_w;
                let split = TidoSplitCleanButton::new(
                    clean_title,
                    clean_tip,
                    menu_tip,
                    rect(bx, 8., split_w, 30.),
                    12.,
                    TAG_TRASH,
                    self,
                    sel!(tidoClick:),
                    sel!(tidoOpenCleanModeMenu:),
                    m,
                );
                split.set_enabled(!busy);
                surface.addSubview(&split);
                self.ivars().body.borrow_mut().clean_split_btn = Some(split);
                bx -= 8. + 66.;
                let rev = self.action_toned(
                    &surface,
                    l.t("核对", "Review"),
                    rect(bx, 8., 66., 30.),
                    TAG_REVIEW,
                    CapsuleTone::SoftNeutral,
                );
                bx -= 8. + 62.;
                let clear = self.action_toned(
                    &surface,
                    l.t("清空", "Clear"),
                    rect(bx, 8., 62., 30.),
                    TAG_DESELECT,
                    CapsuleTone::SoftNeutral,
                );
                clear.set_enabled(!busy);
                rev.set_enabled(!busy);
            } else {
                bx -= 114.;
                let rev = self.action_toned(
                    &surface,
                    l.t("核对所选 →", "Review →"),
                    rect(bx, 8., 114., 30.),
                    TAG_REVIEW,
                    CapsuleTone::PrimaryAccent,
                );
                bx -= 8. + 72.;
                let clear = self.action_toned(
                    &surface,
                    l.t("清空", "Clear"),
                    rect(bx, 8., 72., 30.),
                    TAG_DESELECT,
                    CapsuleTone::SoftNeutral,
                );
                clear.set_enabled(!busy);
                rev.set_enabled(!busy);
            }
            return;
        }

        if s.mode == Mode::Space && s.space_large {
            let shown = r.rows.len();
            let count = r
                .space_large_count(s.scope.minimum)
                .map_or_else(|| shown.to_string(), |total| format!("{shown} / {total}"));
            let hint = format!(
                "{} · {count} · {}",
                l.t("只读预览", "Read-only preview"),
                l.t(
                    "仅列出最大的 500 项，清理请进入「大型文件」",
                    "Up to 500 largest files. Use Large Files to review for cleanup."
                )
            );
            dock_host.setHidden(false);
            text(
                dock_host,
                &hint,
                rect(20., 16., body_w - 40., 20.),
                12.,
                false,
                true,
            )
            .setAlignment(NSTextAlignment::Center);
            return;
        }

        // Unselected floating pill: show compact "勾选安全项" helper only on Smart when safe items exist.
        if s.mode == Mode::Smart && !s.review {
            let safe_cnt = s
                .visible(l)
                .into_iter()
                .filter(|&i| r.rows[i].safety_tier() == SafetyTier::SafeCache)
                .count();
            if safe_cnt > 0 {
                dock_host.setHidden(false);
                let txt = format!(
                    "{} {safe_cnt} {} · {}",
                    l.t("当前含", "Found"),
                    l.t("项安全缓存", "safe caches"),
                    l.t("默认零预选", "none preselected")
                );
                let lbl = make_mono_digit_label(&txt, 12.0, false, true, m);
                lbl.sizeToFit();
                let lw = lbl.frame().size.width.ceil();
                let btn_w = if l == Lang::Zh { 98. } else { 104. };
                let pill_w = (22. + lw + 18. + btn_w + 10.).min(body_w - 80.);
                let pill_x = ((body_w - pill_w) * 0.5).round();
                let container =
                    FloatingPillView::new(rect(pill_x, 6., pill_w, pill_h), pill_h * 0.5, m);
                dock_host.addSubview(&container);
                let surface = container.surface();
                lbl.setFrame(rect(22., 15., lw + 2., 16.));
                surface.addSubview(&lbl);
                let btn = self.action_toned(
                    &surface,
                    l.t("勾选安全项", "Select Safe"),
                    rect(pill_w - 10. - btn_w, 8., btn_w, 30.),
                    TAG_SELECT_SAFE,
                    CapsuleTone::SoftAccent,
                );
                btn.set_enabled(!busy);
                return;
            }
        }

        dock_host.setHidden(true);
    }

    pub(super) fn results(
        &self,
        host: &NSView,
        list: &NSView,
        s: &State,
        l: Lang,
        mut indices: Vec<usize>,
        sunburst: bool,
    ) {
        let v = self.ivars();
        let busy = v.jobs.borrow().running(s.mode);
        v.body.borrow_mut().header_select = None;
        let w = list.bounds().size.width;
        let h = list.bounds().size.height;
        let host_w = host.bounds().size.width;
        let host_h = host.bounds().size.height;
        let r = s.report.as_ref().unwrap();

        let dock_host = MistFlippedView::new(rect(0., host_h - 68., host_w, 58.), self.mtm());
        host.addSubview(&dock_host);

        if sunburst {
            dock_host.setFrame(rect(0., host_h - 54., host_w, 50.));
            self.render_sunburst(list, &dock_host, s, l, &indices, busy);
            v.body.borrow_mut().dock_host = Some(dock_host);
            return;
        } else if indices.is_empty() {
            let has_filter = !s.query.is_empty()
                || s.kind_filter.is_some()
                || s.smart_category.is_some()
                || s.safety_filter != SafetyFilter::All
                || s.min_size_bytes > 0
                || s.min_age_days > 0
                || s.large_filter != LargeFilter::All
                || s.change_filter != ChangeFilter::All
                || s.apps_filter != AppsFilter::All;
            let sym_name = if !has_filter {
                "checkmark.circle"
            } else {
                "magnifyingglass"
            };
            symbol(list, sym_name, w / 2. - 14., h / 2. - 56., 24., false);
            let title = if !has_filter {
                l.t("没有找到符合条件的项目", "No matching items in this scope")
            } else {
                l.t("没有匹配筛选条件的结果", "No matching results")
            };
            text(
                list,
                title,
                rect(18., h / 2. - 20., w - 36., 22.),
                14.5,
                true,
                true,
            )
            .setAlignment(NSTextAlignment::Center);
            if has_filter {
                let clear = self.action_toned(
                    list,
                    l.t("清除筛选", "Clear Filter"),
                    rect(w / 2. - 58., h / 2. + 12., 116., 28.),
                    TAG_CLEAR_FILTER,
                    CapsuleTone::SoftAccent,
                );
                clear.set_enabled(!busy);
            }
        } else {
            s.sort.apply(s.mode, &r.rows, &mut indices);
            let selectable_indices: Vec<usize> = indices
                .iter()
                .copied()
                .filter(|&i| r.rows[i].selectable())
                .collect();
            let bulk_count = selectable_indices
                .iter()
                .filter(|&&i| r.rows[i].bulk_selectable())
                .count();
            let all_selected = s.all_visible_selectable_selected(&selectable_indices);
            let total_rows = indices.len();

            // Attach borderless scroll list first so header aligns with live viewport width.
            let content_w = self.attach_list(list, s, indices, l, busy);
            let row_w = content_w.max(1.);

            let has_selectable = !s.review
                && (bulk_count != 0
                    || selectable_indices
                        .iter()
                        .any(|&i| r.rows[i].temporary_unlock()));
            if has_selectable {
                let selected_in_view = selectable_indices
                    .iter()
                    .filter(|i| s.selected.contains(i))
                    .count();
                let chk = unsafe {
                    NSButton::checkboxWithTitle_target_action(
                        &ns(""),
                        Some(self),
                        Some(sel!(tidoClick:)),
                        self.mtm(),
                    )
                };
                chk.setTag(TAG_SELECT_ALL);
                chk.setFrame(rect(12., 5., 22., 22.));
                chk.setState(if all_selected { 1 } else { 0 });
                chk.setEnabled(!busy && (bulk_count != 0 || all_selected));
                chk.setToolTip(Some(&ns(l.t(
                    "全选会跳过活跃构建、临时解锁项和应用关联数据，请单独勾选",
                    "Select All skips active builds, temporary unlocks and related app data. Select them individually.",
                ))));
                list.addSubview(&chk);

                let total_selected = s.selected.len();
                let has_any_sel = selected_in_view > 0 || total_selected > selected_in_view;
                let hdr_txt = format_select_header(
                    selected_in_view,
                    selectable_indices.len(),
                    bulk_count,
                    total_selected,
                    l,
                );
                let hdr_lbl = digit_text(
                    list,
                    &hdr_txt,
                    rect(40., 8., (row_w - 220.).max(140.), 16.),
                    11.5,
                    has_any_sel,
                    !has_any_sel,
                );
                if has_any_sel {
                    hdr_lbl.setTextColor(Some(&NSColor::controlAccentColor()));
                }
                v.body.borrow_mut().header_select = Some(HeaderSelect {
                    checkbox: chk,
                    label: hdr_lbl,
                    selectable_indices,
                });
            } else {
                let left_hdr = if s.review {
                    format!(
                        "{}（{total_rows} {}）",
                        match s.delete_mode {
                            cleanup::DeleteMode::Trash => {
                                l.t("待移至废纸篓清单", "Items to Move to Trash")
                            }
                            cleanup::DeleteMode::Permanent => {
                                l.t("待彻底清理清单", "Items to Delete Permanently")
                            }
                        },
                        l.t("项", "items")
                    )
                } else if !selectable_indices.is_empty() {
                    l.t("请逐项核对并勾选", "Review and select individually")
                        .to_string()
                } else {
                    l.t("名称与路径", "Name & Path").to_string()
                };
                let left_lbl = digit_text(
                    list,
                    &left_hdr,
                    rect(12., 8., (row_w - 220.).max(140.), 16.),
                    11.5,
                    true,
                    true,
                );
                left_lbl.setTextColor(Some(&NSColor::tertiaryLabelColor()));
            }

            // Quiet clickable sort label on the right (no noisy Actions column header)
            let sort_txt = match (s.sort.field, s.sort.descending) {
                (sort::Field::Size, true) => l.t("按体积降序 ▾", "Size ↓"),
                (sort::Field::Size, false) => l.t("按体积升序 ▴", "Size ↑"),
                (sort::Field::Time, true) => l.t("按时间降序 ▾", "Time ↓"),
                (sort::Field::Time, false) => l.t("按时间升序 ▴", "Time ↑"),
            };
            let sort_lbl = make_colored_label(
                sort_txt,
                11.5,
                false,
                &NSColor::tertiaryLabelColor(),
                self.mtm(),
            );
            sort_lbl.setAlignment(NSTextAlignment::Right);
            sort_lbl.sizeToFit();
            let sw = sort_lbl.frame().size.width.ceil() + 8.;
            let sx = (row_w - 14. - sw).max(160.);
            sort_lbl.setFrame(rect(sx, 8., sw, 16.));
            list.addSubview(&sort_lbl);
            let sort_tag = if s.sort.field == sort::Field::Time {
                TAG_SORT_BASE + 1
            } else {
                TAG_SORT_BASE
            };
            self.hit(
                list,
                rect(sx - 4., 2., sw + 8., 28.),
                sort_tag,
                l.t("点击切换升降序", "Click to reverse sort order"),
            );

            line(list, 0., 32., w);
        }

        self.render_dock(&dock_host, s, l, busy);
        v.body.borrow_mut().dock_host = Some(dock_host);
    }

    pub(in crate::ui::app) fn refresh_selection_ui(&self) {
        let v = self.ivars();
        let l = language();
        let busy = self.current_busy();
        let s = self.state();
        self.sync_mounted_selection(&s.selected);
        if let Some(hdr) = v.body.borrow().header_select.as_ref() {
            let total = hdr.selectable_indices.len();
            let count = hdr
                .selectable_indices
                .iter()
                .filter(|i| s.selected.contains(i))
                .count();
            let total_selected = s.selected.len();
            let has_any_sel = count > 0 || total_selected > count;
            let all = s.all_visible_selectable_selected(&hdr.selectable_indices);
            let bulk_count = s.report.as_ref().map_or(0, |r| {
                hdr.selectable_indices
                    .iter()
                    .filter(|&&i| r.rows[i].bulk_selectable())
                    .count()
            });
            hdr.checkbox.setState(if all { 1 } else { 0 });
            hdr.checkbox.setEnabled(!busy && (bulk_count != 0 || all));
            let txt = format_select_header(count, total, bulk_count, total_selected, l);
            hdr.label.setStringValue(&ns(&txt));
            hdr.label.setToolTip(Some(&ns(&txt)));
            let weight = unsafe {
                if has_any_sel {
                    NSFontWeightSemibold
                } else {
                    NSFontWeightRegular
                }
            };
            hdr.label
                .setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
                    11.5, weight,
                )));
            let color = if has_any_sel {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            hdr.label.setTextColor(Some(&color));
        }
        let scope_host = v.body.borrow().scope_host.clone();
        if let Some(scope_host) = scope_host {
            self.render_scope_bar(&scope_host, &s, l, busy);
        }
        let dock_host = v.body.borrow().dock_host.clone();
        if let Some(dock_host) = dock_host {
            self.render_dock(&dock_host, &s, l, busy);
        }
    }
}

fn format_select_header(
    selected_in_view: usize,
    total_in_view: usize,
    bulk_count: usize,
    total_selected: usize,
    l: Lang,
) -> String {
    let hidden = total_selected.saturating_sub(selected_in_view);
    if bulk_count == 0 && selected_in_view == 0 {
        let hint = l.t("请逐项勾选", "Select items individually");
        return if hidden == 0 {
            hint.to_owned()
        } else {
            format!(
                "{hint} · {hidden} {}",
                l.t("项在其他筛选中", "selected in other filters")
            )
        };
    }
    if selected_in_view > 0 && hidden > 0 {
        format!(
            "{} {selected_in_view} / {total_in_view} {} · {} {hidden} {}",
            l.t("已选", "Selected"),
            l.t("项", "items"),
            l.t("另", "+"),
            l.t("项在其他筛选中", "in other filters")
        )
    } else if selected_in_view > 0 {
        format!(
            "{} {selected_in_view} / {total_in_view} {}",
            l.t("已选", "Selected"),
            l.t("项", "items")
        )
    } else if hidden > 0 {
        format!(
            "{}（{bulk_count} {}） · {} {hidden} {}",
            l.t("全选当前", "Select All"),
            l.t("项", "items"),
            l.t("另", "+"),
            l.t("项在其他筛选中", "in other filters")
        )
    } else {
        format!(
            "{}（{bulk_count} {}）",
            l.t("全选当前", "Select All"),
            l.t("项", "items")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_unlock_header_stays_manual_in_both_languages() {
        assert_eq!(format_select_header(0, 1, 0, 0, Lang::Zh), "请逐项勾选");
        assert_eq!(
            format_select_header(0, 1, 0, 0, Lang::En),
            "Select items individually"
        );
        assert!(format_select_header(1, 1, 0, 1, Lang::Zh).contains("已选 1 / 1"));
        assert!(format_select_header(1, 1, 0, 1, Lang::En).contains("Selected 1 / 1"));
    }
}
