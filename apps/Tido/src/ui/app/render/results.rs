use super::*;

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
        let tip = match s.mode {
            Mode::Changes => l.t(
                "按变化量的绝对值或快照时间排序，再次点击反转顺序",
                "Sort by absolute change or snapshot time. Click again to reverse.",
            ),
            Mode::Apps => l.t(
                "按应用大小或修改时间排序，关联数据跟随应用。再次点击反转顺序",
                "Sort by app size or modification time. Related files stay with their app. Click again to reverse.",
            ),
            Mode::Duplicates => l.t(
                "按文件大小或修改时间分组排序，保留项置顶。再次点击反转顺序",
                "Sort groups by file size or modification time. Kept files stay first. Click again to reverse.",
            ),
            _ => l.t(
                "按磁盘占用或最后修改时间排序，再次点击反转顺序",
                "Sort by disk usage or last modified time. Click again to reverse.",
            ),
        };
        tabs.setToolTip(Some(&ns(tip)));
        host.addSubview(&tabs);
    }

    pub(super) fn render_dock(&self, dock_host: &NSView, s: &State, l: Lang, busy: bool) {
        clear_subviews(dock_host);
        let body_w = dock_host.bounds().size.width;
        let dock = panel(
            dock_host,
            rect(0., 0., body_w, 56.),
            SurfaceStyle::BottomDock,
        );
        line(&dock, 0., 0., body_w);

        let Some(r) = s.report.as_ref() else {
            return;
        };
        if !s.selected.is_empty() {
            let total_bytes = s
                .selected
                .iter()
                .fold(0u64, |acc, &i| acc.saturating_add(r.rows[i].bytes));
            let bytes = size(total_bytes);
            let (pill, pill_w) = make_pill(
                &format!("{} {}", s.selected.len(), l.t("项已选", "selected")),
                SurfaceStyle::Pill {
                    r: 0.0,
                    g: 0.478,
                    b: 1.0,
                    alpha: 0.14,
                },
                &NSColor::controlAccentColor(),
                CGPoint::new(28., 18.5),
                self.mtm(),
            );
            dock.addSubview(&pill);
            let summary_txt = if total_bytes > cleanup::MAX_BATCH_DELETE_BYTES {
                format!(
                    "{} {bytes} · {}",
                    l.t("预计释放", "Selected"),
                    l.t("超出 100 GiB 单批上限", "Over 100 GiB batch limit")
                )
            } else {
                format!("{} {bytes}", l.t("预计释放", "Selected"))
            };
            let sum_lbl = digit_text(
                &dock,
                &summary_txt,
                rect(
                    28. + pill_w + 10.,
                    18.5,
                    (body_w - 310. - pill_w).max(120.),
                    19.,
                ),
                13.,
                true,
                false,
            );
            if total_bytes > cleanup::MAX_BATCH_DELETE_BYTES {
                sum_lbl.setTextColor(Some(&NSColor::systemOrangeColor()));
            }

            if s.review {
                let back = self.action_toned(
                    &dock,
                    l.t("返回列表", "Back"),
                    rect(body_w - 252., 13., 88., 30.),
                    TAG_REVIEW,
                    CapsuleTone::SoftNeutral,
                );
                let trash = self.action_toned(
                    &dock,
                    l.t("移至废纸篓…", "Move to Trash…"),
                    rect(body_w - 154., 13., 126., 30.),
                    TAG_TRASH,
                    CapsuleTone::DestructiveRed,
                );
                back.set_enabled(!busy);
                trash.set_enabled(!busy);
            } else {
                let clear = self.action_toned(
                    &dock,
                    l.t("清空选择", "Deselect"),
                    rect(body_w - 252., 13., 92., 30.),
                    TAG_DESELECT,
                    CapsuleTone::SoftNeutral,
                );
                let rev = self.action_toned(
                    &dock,
                    l.t("核对所选 →", "Review →"),
                    rect(body_w - 150., 13., 122., 30.),
                    TAG_REVIEW,
                    CapsuleTone::PrimaryAccent,
                );
                clear.set_enabled(!busy);
                rev.set_enabled(!busy);
            }
        } else {
            symbol(&dock, "info.circle", 28., 19., 13.5, false);
            let msg = match s.mode {
                Mode::Apps => l.t(
                    "勾选应用单独卸载，点击右侧清单图标可一并核对关联数据",
                    "Check an app alone or click its checklist icon to include related data",
                ),
                Mode::Orphans => l.t(
                    "疑似残留数据可能仍被外置或重装应用使用，清理前请先确认备份",
                    "Possible leftovers may still be in use; verify backups before removing",
                ),
                Mode::Duplicates => l.t(
                    "点击图钉可更换每组保留原件 · APFS 克隆副本共享块，删后未必释放全部估算空间",
                    "Pin another file to keep it · APFS clones share blocks, so deleting a copy may free less",
                ),
                Mode::Space | Mode::Social => l.t(
                    "只读分析 · 硬链接去重，APFS 共享块可能重复计量",
                    "Read-only · Hard links counted once; APFS clones may share blocks",
                ),
                Mode::Changes => l.t(
                    "点击右侧按钮可在空间分析中下钻排查、访达定位，或跳转原模块重扫后安全清理",
                    "Inspect in Disk Usage, reveal in Finder, or jump to the source module to rescan",
                ),
                _ => l.t(
                    "勾选任意项目后可进入核对清单 · 移至废纸篓不会自动清空",
                    "Select items to review before Trash · Trash is never emptied automatically",
                ),
            };
            text(
                &dock,
                msg,
                rect(50., 19., body_w - 78., 18.),
                12.,
                false,
                true,
            );
        }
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

        let dock_host = MistFlippedView::new(rect(0., host_h - 56., host_w, 56.), self.mtm());
        host.addSubview(&dock_host);

        if sunburst {
            self.render_sunburst(list, &dock_host, s, l, &indices, busy);
            v.body.borrow_mut().dock_host = Some(dock_host);
            return;
        } else if indices.is_empty() {
            let has_filter = !s.query.is_empty()
                || s.kind_filter.is_some()
                || s.large_filter != LargeFilter::All
                || s.change_filter != ChangeFilter::All;
            let sym_name = if !has_filter {
                "checkmark.circle"
            } else {
                "magnifyingglass"
            };
            symbol(list, sym_name, w / 2. - 14., h / 2. - 46., 24., false);
            let title = if !has_filter {
                l.t("没有找到符合条件的项目", "No matching items in this scope")
            } else {
                l.t("没有匹配筛选条件的结果", "No matching results")
            };
            text(
                list,
                title,
                rect(18., h / 2. - 10., w - 36., 22.),
                14.5,
                true,
                true,
            )
            .setAlignment(NSTextAlignment::Center);
            if has_filter {
                let clear = self.action_toned(
                    list,
                    l.t("清除筛选", "Clear Filter"),
                    rect(w / 2. - 58., h / 2. + 22., 116., 28.),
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
                .filter(|&i| {
                    let row = &r.rows[i];
                    row.selectable() && row.kind != Kind::Related
                })
                .collect();
            let all_selected = s.all_visible_selectable_selected(&indices);
            let total_rows = indices.len();

            // Attach scroll view first so header columns align to the exact live viewport width
            // (accounting for NSScrollView's vertical scroller and TidoInteractiveRow's 4pt inset).
            let content_w = self.attach_list(list, s, indices, l, busy);
            let row_origin_x = 5.; // scroll x=1 + TidoInteractiveRow x=4
            let row_w = (content_w - 8.).max(1.);

            let has_selectable = !s.review && !selectable_indices.is_empty();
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
                chk.setFrame(rect(row_origin_x + 12., 6., 22., 22.));
                chk.setState(if all_selected { 1 } else { 0 });
                chk.setEnabled(!busy);
                chk.setToolTip(Some(&ns(l.t(
                    "全选或取消全选当前列表",
                    "Select or deselect all visible items",
                ))));
                list.addSubview(&chk);

                let total_selected = s.selected.len();
                let has_any_sel = selected_in_view > 0 || total_selected > selected_in_view;
                let hdr_txt = format_select_header(
                    selected_in_view,
                    selectable_indices.len(),
                    total_selected,
                    l,
                );
                let hdr_lbl = digit_text(
                    list,
                    &hdr_txt,
                    rect(row_origin_x + 44., 9., (row_w - 306.).max(140.), 16.),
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
                        l.t("待移至废纸篓清单", "Items to Move to Trash"),
                        l.t("项", "items")
                    )
                } else {
                    l.t("名称与路径", "Name & Path").to_string()
                };
                let left_lbl = digit_text(
                    list,
                    &left_hdr,
                    rect(row_origin_x + 12., 9., (row_w - 276.).max(140.), 16.),
                    11.5,
                    true,
                    true,
                );
                left_lbl.setTextColor(Some(&NSColor::tertiaryLabelColor()));
            }

            // Align Size header to exact right edge of row size value
            let two_action_mode = s.mode == Mode::Social || s.review;
            let size_tx = if two_action_mode {
                row_w - 224.
            } else {
                row_w - 252.
            };
            let size_col = make_colored_label(
                if s.mode == Mode::Changes {
                    l.t("变化量", "Delta")
                } else {
                    l.t("占用空间", "Size")
                },
                12.0,
                true,
                &NSColor::tertiaryLabelColor(),
                self.mtm(),
            );
            size_col.setAlignment(NSTextAlignment::Right);
            size_col.setFrame(rect((row_origin_x + size_tx).round(), 9., 130., 16.));
            list.addSubview(&size_col);

            // Center Actions header directly above the action icons for this mode
            let (act_x, act_w) = if two_action_mode {
                (row_w - 71., 59.)
            } else {
                (row_w - 102., 90.)
            };
            let act_col = make_colored_label(
                l.t("操作", "Actions"),
                12.0,
                true,
                &NSColor::tertiaryLabelColor(),
                self.mtm(),
            );
            act_col.setAlignment(NSTextAlignment::Center);
            act_col.setFrame(rect((row_origin_x + act_x).round(), 9., act_w, 16.));
            list.addSubview(&act_col);
            line(list, 0., 34., w);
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
            let all = total > 0 && count == total;
            hdr.checkbox.setState(if all { 1 } else { 0 });
            let txt = format_select_header(count, total, total_selected, l);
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
    total_selected: usize,
    l: Lang,
) -> String {
    let hidden = total_selected.saturating_sub(selected_in_view);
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
            "{}（{total_in_view} {}） · {} {hidden} {}",
            l.t("全选当前", "Select All"),
            l.t("项", "items"),
            l.t("另", "+"),
            l.t("项在其他筛选中", "in other filters")
        )
    } else {
        format!(
            "{}（{total_in_view} {}）",
            l.t("全选当前", "Select All"),
            l.t("项", "items")
        )
    }
}
