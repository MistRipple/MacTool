use super::*;

impl Controller {
    pub(super) fn sort_controls(&self, body: &NSView, s: &State, l: Lang, frame: CGRect) {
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
        let tip = match s.mode {
            Mode::Changes => l.t("按变化量的绝对值或快照时间排序，再次点击反转顺序", "Sort by absolute change or snapshot time. Click again to reverse."),
            Mode::Apps => l.t("按应用大小或修改时间排序，关联数据跟随应用。再次点击反转顺序", "Sort by app size or modification time. Related files stay with their app. Click again to reverse."),
            Mode::Duplicates => l.t("按文件大小或修改时间分组排序，保留项置顶。再次点击反转顺序", "Sort groups by file size or modification time. Kept files stay first. Click again to reverse."),
            _ => l.t("按磁盘占用或最后修改时间排序，再次点击反转顺序", "Sort by disk usage or last modified time. Click again to reverse."),
        };
        tabs.setToolTip(Some(&ns(tip)));
        body.addSubview(&tabs);
    }

    pub(super) fn results(
        &self,
        body: &NSView,
        list: &NSView,
        s: &State,
        l: Lang,
        mut indices: Vec<usize>,
        treemap: bool,
    ) {
        let w = list.bounds().size.width;
        let h = list.bounds().size.height;
        let body_w = body.bounds().size.width;
        let body_h = body.bounds().size.height;
        let r = s.report.as_ref().unwrap();

        if treemap {
            let mut parts: Vec<_> = indices
                .iter()
                .take(20)
                .copied()
                .map(|i| (i, r.rows[i].bytes))
                .filter(|x| x.1 > 0)
                .collect();
            let rest = indices
                .iter()
                .skip(20)
                .map(|&i| r.rows[i].bytes)
                .sum::<u64>();
            if rest > 0 {
                parts.push((usize::MAX, rest))
            }
            self.tile(list, rect(8., 8., w - 16., h - 16.), &parts, r, l);

            let dock = panel(
                body,
                rect(0., body_h - 56., body_w, 56.),
                SurfaceStyle::BottomDock,
            );
            line(&dock, 0., 0., body_w);
            symbol(&dock, "square.grid.2x2", 28., 19., 14., false);
            text(
                &dock,
                l.t(
                    "点击文件夹下钻查看，点击文件在访达中定位 · 面积按磁盘分配空间估算",
                    "Click a folder to drill in or a file to reveal in Finder · Area reflects allocated space",
                ),
                rect(52., 19., body_w - 80., 18.),
                12.,
                false,
                true,
            );
            return;
        }

        if indices.is_empty() {
            let has_filter = !s.query.is_empty()
                || s.kind_filter.is_some()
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
                self.action_toned(
                    list,
                    l.t("清除筛选", "Clear Filter"),
                    rect(w / 2. - 58., h / 2. + 22., 116., 28.),
                    31,
                    CapsuleTone::SoftAccent,
                );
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
            let content_w = self.attach_list(list, s, indices, l);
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
                chk.setTag(38);
                chk.setFrame(rect(row_origin_x + 12., 6., 22., 22.));
                chk.setState(if all_selected { 1 } else { 0 });
                chk.setToolTip(Some(&ns(l.t(
                    "全选或取消全选当前列表",
                    "Select or deselect all visible items",
                ))));
                list.addSubview(&chk);

                let hdr_txt = if selected_in_view > 0 {
                    format!(
                        "{} {selected_in_view} / {} {}",
                        l.t("已选", "Selected"),
                        selectable_indices.len(),
                        l.t("项", "items")
                    )
                } else {
                    format!(
                        "{}（{} {}）",
                        l.t("全选当前", "Select All"),
                        selectable_indices.len(),
                        l.t("项", "items")
                    )
                };
                let hdr_lbl = digit_text(
                    list,
                    &hdr_txt,
                    rect(row_origin_x + 44., 9., (row_w - 306.).max(140.), 16.),
                    11.5,
                    selected_in_view > 0,
                    selected_in_view == 0,
                );
                if selected_in_view > 0 {
                    hdr_lbl.setTextColor(Some(&NSColor::controlAccentColor()));
                }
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
            let two_action_mode = s.mode == Mode::Social;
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

        // Elevated Bottom Dock Bar (MistRipple standard)
        let dock = panel(
            body,
            rect(0., body_h - 56., body_w, 56.),
            SurfaceStyle::BottomDock,
        );
        line(&dock, 0., 0., body_w);

        if !s.selected.is_empty() {
            let bytes = size(s.selected.iter().map(|&i| r.rows[i].bytes).sum());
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
            digit_text(
                &dock,
                &format!("{} {}", l.t("预计释放", "Selected"), bytes),
                rect(28. + pill_w + 10., 18.5, body_w - 310. - pill_w, 19.),
                13.,
                true,
                false,
            );

            if s.review {
                self.action_toned(
                    &dock,
                    l.t("返回列表", "Back"),
                    rect(body_w - 252., 13., 88., 30.),
                    26,
                    CapsuleTone::SoftNeutral,
                );
                self.action_toned(
                    &dock,
                    l.t("移至废纸篓…", "Move to Trash…"),
                    rect(body_w - 154., 13., 126., 30.),
                    27,
                    CapsuleTone::DestructiveRed,
                );
            } else {
                self.action_toned(
                    &dock,
                    l.t("清空选择", "Deselect"),
                    rect(body_w - 252., 13., 92., 30.),
                    28,
                    CapsuleTone::SoftNeutral,
                );
                self.action_toned(
                    &dock,
                    l.t("核对所选 →", "Review →"),
                    rect(body_w - 150., 13., 122., 30.),
                    26,
                    CapsuleTone::PrimaryAccent,
                );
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
}
