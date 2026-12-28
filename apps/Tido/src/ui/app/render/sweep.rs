//! Open borderless Direction A summary bands & clickable category legend chips.
use super::*;
use crate::core::optimize::{OptimizeReport, TaskState};
use crate::ui::glass::{GlassModuleView, ModuleTone, SegmentBarView, add_color_dot};

#[allow(clippy::too_many_arguments)]
fn make_legend_chip(
    parent: &NSView,
    x: f64,
    y: f64,
    dot_rgba: Option<(f64, f64, f64, f64)>,
    label: &str,
    value: &str,
    active: bool,
    tag: isize,
    target: &Controller,
    busy: bool,
) -> f64 {
    let m = parent.mtm();
    let txt = if value.is_empty() {
        label.to_string()
    } else {
        format!("{label}  {value}")
    };
    let lbl = make_mono_digit_label(&txt, 11.5, active, !active, m);
    lbl.setTextColor(Some(&*if active {
        NSColor::labelColor()
    } else {
        NSColor::secondaryLabelColor()
    }));
    lbl.sizeToFit();
    let tw = lbl.frame().size.width.ceil();
    let dot_w = if dot_rgba.is_some() { 13. } else { 0. };
    let pad_x = if active { 10. } else { 6. };
    let chip_w = (tw + dot_w + pad_x * 2.).ceil();
    let chip_h = 24.;

    if active {
        let pill = GlassModuleView::new(
            rect(x, y, chip_w, chip_h),
            chip_h * 0.5,
            ModuleTone::SoftPill,
            m,
        );
        parent.addSubview(&pill);
    }
    if let Some((cr, cg, cb, ca)) = dot_rgba {
        let dot_col = NSColor::colorWithSRGBRed_green_blue_alpha(cr, cg, cb, ca);
        add_color_dot(parent, rect(x + pad_x, y + 8.5, 7., 7.), 3.5, &dot_col);
    }
    lbl.setFrame(rect(x + pad_x + dot_w, y + 4.5, tw + 2., 15.));
    parent.addSubview(&lbl);

    let hit = make_transparent_hit_button(rect(x, y, chip_w, chip_h), tag, m);
    hit.setEnabled(!busy);
    unsafe {
        hit.setTarget(Some(target));
        hit.setAction(Some(sel!(tidoClick:)));
    }
    hit.setToolTip(Some(&ns(label)));
    hit.setTitle(&ns(label));
    parent.addSubview(&hit);

    chip_w + 10.
}

impl Controller {
    /// Persistent open Row 1 (56pt) for `Mode::Smart` and `Mode::Apps`:
    /// huge 36pt monospaced total + inline meta on the left; search, `筛选 ▾` (Smart), and Rescan on right.
    /// Keeps `NSSearchField` mounted across live filtering so typing never loses focus.
    pub(super) fn render_summary_header_row(
        &self,
        body: &NSView,
        s: &State,
        l: Lang,
        w: f64,
        top_y: f64,
        busy: bool,
    ) {
        let Some(report) = s.report.as_ref() else {
            return;
        };
        let m = self.mtm();
        let cw = (w - PAGE_PAD_X * 2.).max(240.);

        let (total_str, meta_txt) = if s.mode == Mode::Smart {
            let mut grand_total = 0u64;
            let mut safe_total = 0u64;
            let mut count = 0usize;
            for row in &report.rows {
                if row.hold.is_some() {
                    continue;
                }
                count += 1;
                grand_total = grand_total.saturating_add(row.bytes);
                if row.safety_tier() == SafetyTier::SafeCache {
                    safe_total = safe_total.saturating_add(row.bytes);
                }
            }
            let meta = format!(
                "{count} {} · {} {} · {}",
                l.t("项可清扫", "items found"),
                size(safe_total),
                l.t("为安全缓存", "safe cache"),
                l.t("默认零预选", "none preselected")
            );
            (size(grand_total), meta)
        } else {
            let mut apps_bytes = 0u64;
            let mut orphan_bytes = 0u64;
            let mut apps_cnt = 0usize;
            let mut univ_cnt = 0usize;
            let mut orphan_cnt = 0usize;
            for r in &report.rows {
                match r.kind {
                    Kind::App => {
                        apps_cnt += 1;
                        apps_bytes = apps_bytes.saturating_add(r.bytes);
                        if thin::parse_universal_note(&r.note).is_some_and(|(b, mas)| b > 0 && !mas)
                        {
                            univ_cnt += 1;
                        }
                    }
                    Kind::Orphan => {
                        orphan_cnt += 1;
                        orphan_bytes = orphan_bytes.saturating_add(r.bytes);
                    }
                    _ => {}
                }
            }
            let tot = apps_bytes.saturating_add(orphan_bytes);
            let meta = if orphan_cnt > 0 {
                format!(
                    "{apps_cnt} {} · {univ_cnt} {} · {orphan_cnt} {}",
                    l.t("个应用", "apps"),
                    l.t("可瘦身", "Universal"),
                    l.t("疑似残留", "leftovers")
                )
            } else {
                format!(
                    "{apps_cnt} {} · {univ_cnt} {}",
                    l.t("个应用", "apps"),
                    l.t("个可瘦身", "Universal")
                )
            };
            (size(tot), meta)
        };

        let tot_lbl = make_mono_digit_label(&total_str, 34., true, false, m);
        tot_lbl.sizeToFit();
        let tw = tot_lbl.frame().size.width.ceil();
        tot_lbl.setFrame(rect(PAGE_PAD_X, top_y + 4., tw + 8., 42.));
        body.addSubview(&tot_lbl);

        // Right-aligned controls (or inline progress pill in the exact same slot when busy)
        let mut rx = PAGE_PAD_X + cw;
        let ctrl_y = top_y + 14.;

        if busy {
            let prog_w = (cw * 0.42).clamp(260.0, 360.0);
            rx -= prog_w;
            self.render_compact_progress_pill(body, rect(rx, ctrl_y, prog_w, 28.), l);
            rx -= 10.;
        } else {
            let scan_w = if l == Lang::Zh { 84. } else { 78. };
            rx -= scan_w;
            let rescan = self.action_toned(
                body,
                l.t("重新扫描", "Rescan"),
                rect(rx, ctrl_y, scan_w, 28.),
                TAG_SCAN,
                CapsuleTone::PrimaryAccent,
            );
            rescan.setToolTip(Some(&ns(l.t("重新扫描（⌘R）", "Scan again (⌘R)"))));
            rx -= 8.;

            if s.mode == Mode::Smart {
                let fw = if l == Lang::Zh { 84. } else { 90. };
                rx -= fw;
                let filter_host = MistFlippedView::new(rect(rx, ctrl_y, fw, 28.), m);
                body.addSubview(&filter_host);
                self.render_filter_button(&filter_host, s, l, busy);
                self.ivars().body.borrow_mut().filter_host = Some(filter_host);
                rx -= 8.;
            }

            let search_w = 192.;
            rx -= search_w;
            let search = NSSearchField::initWithFrame(
                NSSearchField::alloc(m),
                rect(rx, ctrl_y + 1., search_w, 26.),
            );
            search.setPlaceholderString(Some(&ns(l.t("搜索名称或路径", "Filter name or path"))));
            search.setToolTip(Some(&ns(l.t(
                "输入关键词实时筛选（⌘F 快速聚焦）",
                "Type to filter live (⌘F to focus)",
            ))));
            search.setStringValue(&ns(&s.query));
            search.setSendsWholeSearchString(false);
            search.setSendsSearchStringImmediately(false);
            unsafe {
                search.setTarget(Some(self));
                search.setAction(Some(sel!(tidoSearch:)));
            }
            body.addSubview(&search);
            self.ivars().body.borrow_mut().search_field = Some(search);
        }

        let meta_x = PAGE_PAD_X + tw + 14.;
        let meta_w = (rx - meta_x - 12.).max(80.);
        let meta_lbl =
            make_colored_label(&meta_txt, 12.5, false, &NSColor::secondaryLabelColor(), m);
        meta_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        meta_lbl.setFrame(rect(meta_x, top_y + 21., meta_w, 17.));
        meta_lbl.setToolTip(Some(&ns(&meta_txt)));
        body.addSubview(&meta_lbl);
    }

    /// Renders the `筛选 ▾` / `Filter ▾` button inside its persistent host so live filter
    /// changes update tone and count without rebuilding the search field.
    pub(super) fn render_filter_button(&self, host: &NSView, s: &State, l: Lang, busy: bool) {
        clear_subviews(host);
        let active_count = usize::from(s.safety_filter != SafetyFilter::All)
            + usize::from(s.min_size_bytes > 0)
            + usize::from(s.min_age_days > 0);
        let (title, tone) = if active_count > 0 {
            (
                format!("{} ({active_count}) ▾", l.t("筛选", "Filter")),
                CapsuleTone::SoftAccent,
            )
        } else {
            (
                l.t("筛选 ▾", "Filter ▾").to_string(),
                CapsuleTone::SoftNeutral,
            )
        };
        let bw = host.bounds().size.width;
        let filter_btn = MistCapsuleButton::new(
            &title,
            rect(0., 0., bw, 28.),
            tone,
            12.,
            TAG_OPEN_FILTER_MENU,
            self,
            sel!(tidoOpenFilterMenu:),
            self.mtm(),
        );
        filter_btn.set_enabled(!busy);
        filter_btn.setToolTip(Some(&ns(l.t(
            "按安全级别、大小、修改时间或排序筛选",
            "Filter by safety tier, size, age, or sort",
        ))));
        host.addSubview(&filter_btn);
        self.ivars().body.borrow_mut().filter_btn = Some(filter_btn);
    }

    /// Open borderless Row 2+3 (48pt) for `Mode::Smart`:
    /// full-width 6pt proportional SegmentBar + clickable inline category legend chips.
    pub(super) fn render_smart_sweep_hero(
        &self,
        host: &NSView,
        s: &State,
        l: Lang,
        w: f64,
        busy: bool,
    ) -> f64 {
        let Some(report) = s.report.as_ref() else {
            return 0.0;
        };
        let m = self.mtm();
        let cw = (w - PAGE_PAD_X * 2.).max(240.);
        let mut totals = [0u64; 6];
        let mut grand_total = 0u64;
        for row in &report.rows {
            if row.hold.is_some() {
                continue;
            }
            let cat = SmartCategory::classify(row);
            let idx = SmartCategory::ALL
                .iter()
                .position(|&c| c == cat)
                .unwrap_or(3);
            totals[idx] = totals[idx].saturating_add(row.bytes);
            grand_total = grand_total.saturating_add(row.bytes);
        }

        let bar = SegmentBarView::new(rect(PAGE_PAD_X, 2., cw, 6.), m);
        if grand_total > 0 {
            let denom = grand_total as f64;
            let segs: Vec<(f64, (f64, f64, f64, f64))> = SmartCategory::ALL
                .iter()
                .enumerate()
                .filter_map(|(i, cat)| {
                    (totals[i] > 0).then_some((totals[i] as f64 / denom, cat.color_rgba()))
                })
                .collect();
            bar.set_segments(segs);
        }
        host.addSubview(&bar);

        let chip_y = 17.;
        let mut lx = PAGE_PAD_X;
        lx += make_legend_chip(
            host,
            lx,
            chip_y,
            None,
            l.t("全部", "All"),
            &size(grand_total),
            s.smart_category.is_none(),
            TAG_SMART_FILTER_BASE,
            self,
            busy,
        );
        for (i, cat) in SmartCategory::ALL.iter().enumerate() {
            if totals[i] == 0 {
                continue;
            }
            if lx + 110. > PAGE_PAD_X + cw {
                break;
            }
            lx += make_legend_chip(
                host,
                lx,
                chip_y,
                Some(cat.color_rgba()),
                cat.label(l),
                &size(totals[i]),
                s.smart_category == Some(*cat),
                TAG_SMART_FILTER_BASE + 1 + i as isize,
                self,
                busy,
            );
        }
        if grand_total == 0 {
            let empty_lbl = make_colored_label(
                l.t(
                    "系统非常清爽，未检测到可清扫垃圾",
                    "All clean — no junk detected",
                ),
                11.5,
                false,
                &NSColor::systemGreenColor(),
                m,
            );
            empty_lbl.setFrame(rect(lx + 8., chip_y + 4.5, 280., 16.));
            host.addSubview(&empty_lbl);
        }
        48.
    }

    /// Open borderless Row 2+3 (48pt) for `Mode::Apps`:
    /// full-width 6pt proportional SegmentBar + clickable inline legend chips.
    pub(super) fn render_apps_summary_band(
        &self,
        host: &NSView,
        s: &State,
        l: Lang,
        w: f64,
        busy: bool,
    ) -> f64 {
        let Some(report) = s.report.as_ref() else {
            return 0.0;
        };
        let m = self.mtm();
        let cw = (w - PAGE_PAD_X * 2.).max(240.);
        let mut apps_bytes = 0u64;
        let mut univ_bytes = 0u64;
        let mut orphan_bytes = 0u64;
        let mut apps_cnt = 0usize;
        let mut univ_cnt = 0usize;
        let mut orphan_cnt = 0usize;
        for r in &report.rows {
            match r.kind {
                Kind::App => {
                    apps_cnt += 1;
                    apps_bytes = apps_bytes.saturating_add(r.bytes);
                    if let Some((b, mas)) = thin::parse_universal_note(&r.note)
                        && b > 0
                        && !mas
                    {
                        univ_cnt += 1;
                        univ_bytes = univ_bytes.saturating_add(b);
                    }
                }
                Kind::Orphan => {
                    orphan_cnt += 1;
                    orphan_bytes = orphan_bytes.saturating_add(r.bytes);
                }
                _ => {}
            }
        }
        let tot = apps_bytes.saturating_add(orphan_bytes);
        let d = tot.max(1) as f64;
        let c_app = (0.18, 0.52, 0.96, 1.0);
        let c_thin = (0.52, 0.42, 0.96, 1.0);
        let c_orphan = (0.90, 0.60, 0.22, 1.0);
        let mut segs = vec![
            ((apps_bytes.saturating_sub(univ_bytes)) as f64 / d, c_app),
            (univ_bytes as f64 / d, c_thin),
        ];
        if orphan_bytes > 0 {
            segs.push((orphan_bytes as f64 / d, c_orphan));
        }

        let bar = SegmentBarView::new(rect(PAGE_PAD_X, 2., cw, 6.), m);
        bar.set_segments(segs);
        host.addSubview(&bar);

        let chip_y = 17.;
        let mut lx = PAGE_PAD_X;
        lx += make_legend_chip(
            host,
            lx,
            chip_y,
            Some(c_app),
            &format!("{} · {}", l.t("全部", "All"), apps_cnt + orphan_cnt),
            &size(tot),
            s.apps_filter == AppsFilter::All,
            TAG_APPS_FILTER_BASE,
            self,
            busy,
        );
        if univ_cnt > 0 || s.apps_filter == AppsFilter::Universal {
            lx += make_legend_chip(
                host,
                lx,
                chip_y,
                Some(c_thin),
                &format!("{} ({univ_cnt})", l.t("可瘦身", "Universal")),
                &format!("~{}", size(univ_bytes)),
                s.apps_filter == AppsFilter::Universal,
                TAG_APPS_FILTER_BASE + 1,
                self,
                busy,
            );
        }
        if orphan_cnt > 0 || s.apps_filter == AppsFilter::Orphans {
            make_legend_chip(
                host,
                lx,
                chip_y,
                Some(c_orphan),
                &format!("{} ({orphan_cnt})", l.t("疑似残留", "Leftovers")),
                &size(orphan_bytes),
                s.apps_filter == AppsFilter::Orphans,
                TAG_APPS_FILTER_BASE + 2,
                self,
                busy,
            );
        }
        48.
    }

    /// Compact open summary band for legacy `Mode::Dev`.
    pub(super) fn render_mode_summary_hero(
        &self,
        host: &NSView,
        s: &State,
        _l: Lang,
        w: f64,
    ) -> f64 {
        let Some(report) = s.report.as_ref() else {
            return 0.0;
        };
        if report.rows.is_empty() || s.mode != Mode::Dev {
            return 0.0;
        }
        let m = self.mtm();
        let cw = (w - PAGE_PAD_X * 2.).max(240.);
        let mut builds = 0u64;
        let mut pkgs = 0u64;
        for r in &report.rows {
            if r.hold.is_some() {
                continue;
            }
            match r.kind {
                Kind::Build => builds = builds.saturating_add(r.bytes),
                Kind::Package => pkgs = pkgs.saturating_add(r.bytes),
                _ => {}
            }
        }
        let tot = builds.saturating_add(pkgs);
        let d = tot.max(1) as f64;
        let c_build = (0.19, 0.66, 0.68, 1.0);
        let c_pkg = (0.18, 0.52, 0.96, 1.0);
        let bar = SegmentBarView::new(rect(PAGE_PAD_X, 4., cw, 6.), m);
        bar.set_segments(vec![(builds as f64 / d, c_build), (pkgs as f64 / d, c_pkg)]);
        host.addSubview(&bar);
        22.
    }

    /// Open borderless 56pt header for `Mode::Optimize`.
    pub(super) fn render_optimize_summary_hero(
        &self,
        body: &NSView,
        top_y: f64,
        w: f64,
        report: &OptimizeReport,
        l: Lang,
        busy: bool,
    ) -> f64 {
        let m = self.mtm();
        let cw = (w - PAGE_PAD_X * 2.).max(240.);
        let mut ready = 0usize;
        let mut healthy = 0usize;
        let mut other = 0usize;
        let mut bytes = 0u64;
        for it in &report.items {
            match it.state {
                TaskState::Ready => {
                    ready += 1;
                    bytes = bytes.saturating_add(it.bytes);
                }
                TaskState::Healthy => healthy += 1,
                _ => other += 1,
            }
        }

        let headline = if ready > 0 {
            format!("{ready} {}", l.t("项可优化", "actionable"))
        } else {
            l.t("暂无可优化项", "No available actions").to_string()
        };
        let val = make_mono_digit_label(&headline, 28., true, false, m);
        val.sizeToFit();
        let vw = val.frame().size.width.ceil();
        val.setFrame(rect(PAGE_PAD_X, top_y + 8., vw + 6., 34.));
        body.addSubview(&val);

        let meta_txt = if bytes > 0 {
            format!(
                "{} ~{}  ·  {} {healthy}  ·  {} {other}",
                l.t("预计处理", "Est. size"),
                size(bytes),
                l.t("健康", "Healthy"),
                l.t("其他", "Other")
            )
        } else {
            format!(
                "{} {healthy}  ·  {} {other}",
                l.t("健康", "Healthy"),
                l.t("其他", "Other")
            )
        };
        let right_edge = if busy {
            let prog_w = (cw * 0.42).clamp(260.0, 360.0);
            let px = PAGE_PAD_X + cw - prog_w;
            self.render_compact_progress_pill(body, rect(px, top_y + 14., prog_w, 28.), l);
            px
        } else {
            let scan_w = if l == Lang::Zh { 86. } else { 88. };
            let quick_w = if l == Lang::Zh { 142. } else { 156. };
            let quick_x = PAGE_PAD_X + cw - scan_w - 10. - quick_w;
            let repair = self.action_toned(
                body,
                l.t("刷新 QuickLook…", "Refresh QuickLook…"),
                rect(quick_x, top_y + 14., quick_w, 28.),
                TAG_QUICK_LOOK,
                CapsuleTone::SoftNeutral,
            );
            repair.setToolTip(Some(&ns(l.t(
                "预览异常时手动刷新缩略图和生成器",
                "Reset thumbnails and generators if previews are incorrect",
            ))));
            self.action_toned(
                body,
                l.t("重新检测", "Recheck"),
                rect(PAGE_PAD_X + cw - scan_w, top_y + 14., scan_w, 28.),
                TAG_SCAN,
                CapsuleTone::PrimaryAccent,
            );
            quick_x
        };
        let ml = make_colored_label(&meta_txt, 12.5, false, &NSColor::secondaryLabelColor(), m);
        ml.setToolTip(Some(&ns(&meta_txt)));
        ml.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        ml.setFrame(rect(
            PAGE_PAD_X + vw + 14.,
            top_y + 19.,
            (right_edge - PAGE_PAD_X - vw - 26.).max(0.),
            17.,
        ));
        body.addSubview(&ml);

        line(body, PAGE_PAD_X, top_y + 55.5, cw);
        56.
    }
}
