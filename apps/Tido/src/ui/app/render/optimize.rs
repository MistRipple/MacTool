//! Dedicated native AppKit view for `Mode::Optimize` (zero-`sudo` macOS maintenance).
use super::*;
use crate::core::optimize::{OptimizeReport, TaskState};
use crate::ui::glass::FloatingPillView;

impl Controller {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_optimize(
        &self,
        body: &NSView,
        w: f64,
        h: f64,
        s: &State,
        report: &OptimizeReport,
        l: Lang,
        busy: bool,
    ) {
        let m = self.mtm();
        let list_y = self.render_optimize_summary_hero(body, 0., w, report, l, busy);
        let cw = (w - PAGE_PAD_X * 2.).max(200.);
        let list_h = (h - list_y).max(140.);

        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(m),
            rect(PAGE_PAD_X, list_y, cw, list_h),
        );
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        body.addSubview(&scroll);

        let row_h = 60.;
        let total_h = (report.items.len() as f64 * row_h + 80.).max(list_h);
        let doc = MistFlippedView::new(rect(0., 0., scroll.contentSize().width, total_h), m);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));
        let rw = scroll.contentSize().width.max(200.);

        for (idx, item) in report.items.iter().enumerate() {
            let ry = 4. + idx as f64 * row_h;
            let selected = s.opt_selected.contains(&idx);
            let row = TidoInteractiveRow::new(
                rect(0., ry + 1., rw, row_h - 2.),
                selected,
                10.0,
                false,
                m,
            );
            doc.addSubview(&row);
            if idx > 0 {
                line(&row, 12., 0., rw - 24.);
            }

            let center = (row_h - 2.) * 0.5;
            if item.selectable() {
                let chk = unsafe {
                    NSButton::checkboxWithTitle_target_action(
                        &ns(""),
                        Some(self),
                        Some(sel!(tidoClick:)),
                        m,
                    )
                };
                chk.setTag(row_tag(idx, ROW_TOGGLE));
                chk.setFrame(rect(12., center - 11., 22., 22.));
                chk.setState(if selected { 1 } else { 0 });
                chk.setEnabled(!busy);
                row.addSubview(&chk);
            } else {
                let (sym, tint) = match item.state {
                    TaskState::Healthy => ("checkmark.circle.fill", NSColor::systemGreenColor()),
                    TaskState::BlockedByApp => (
                        "exclamationmark.triangle.fill",
                        NSColor::systemOrangeColor(),
                    ),
                    TaskState::ReadOnlyFinding => ("eye.circle", NSColor::controlAccentColor()),
                    TaskState::AdminCommand => ("terminal", NSColor::secondaryLabelColor()),
                    TaskState::Ready => ("circle", NSColor::secondaryLabelColor()),
                };
                make_glass_icon_well(
                    &row,
                    rect(11., center - 13., 26., 26.),
                    sym,
                    13.,
                    false,
                    &tint,
                );
            }

            let (badge_txt, badge_tone, badge_fg) = match item.state {
                TaskState::Ready => (
                    l.t("可优化", "Ready"),
                    ModuleTone::AccentPill,
                    NSColor::controlAccentColor(),
                ),
                TaskState::Healthy => (
                    l.t("健康", "Healthy"),
                    ModuleTone::SuccessPill,
                    NSColor::systemGreenColor(),
                ),
                TaskState::BlockedByApp => (
                    l.t("需退出应用", "App Running"),
                    ModuleTone::Alert,
                    NSColor::systemOrangeColor(),
                ),
                TaskState::ReadOnlyFinding => (
                    l.t("只读审计", "Read-Only"),
                    ModuleTone::AccentPill,
                    NSColor::controlAccentColor(),
                ),
                TaskState::AdminCommand => (
                    l.t("终端命令", "Terminal"),
                    ModuleTone::SoftPill,
                    NSColor::secondaryLabelColor(),
                ),
            };

            let title_x = 46.;
            let title_str = l.t(&item.title_zh, &item.title_en);
            let title_lbl = make_label(title_str, 13., true, false, m);
            title_lbl.sizeToFit();
            let max_title_w = (rw - 290.).max(140.);
            let tw = title_lbl.frame().size.width.ceil().min(max_title_w);
            title_lbl.setFrame(rect(title_x, center - 19., tw + 2., 19.));
            title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&title_lbl);

            let (pill, _) = make_glass_pill(
                badge_txt,
                badge_tone,
                &badge_fg,
                CGPoint::new(title_x + tw + 10., center - 19.5),
                m,
            );
            row.addSubview(&pill);

            let right_area_w = 186.;
            let detail_str = l.t(&item.detail_zh, &item.detail_en);
            let detail = text(
                &row,
                detail_str,
                rect(
                    title_x,
                    center + 3.,
                    (rw - title_x - right_area_w).max(120.),
                    17.,
                ),
                12.,
                false,
                true,
            );
            detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            detail.setToolTip(Some(&ns(detail_str)));

            // Right-side size + contextual button
            let mut rx = rw - 14.;
            if item.terminal_command.is_some() {
                let bw = if l == Lang::Zh { 84. } else { 98. };
                rx -= bw;
                let btn = self.action_toned(
                    &row,
                    l.t("复制命令", "Copy Cmd"),
                    rect(rx, center - 13., bw, 26.),
                    row_tag(idx, ROW_COPY_PATH),
                    CapsuleTone::SoftNeutral,
                );
                btn.set_enabled(!busy);
                rx -= 10.;
            } else if item.reveal_path.is_some() {
                rx -= 28.;
                let btn = self.icon(
                    &row,
                    "folder",
                    l.t("在访达中显示", "Show in Finder"),
                    rect(rx, center - 13., 28., 26.),
                    row_tag(idx, ROW_REVEAL),
                );
                btn.setEnabled(!busy);
                rx -= 8.;
            }

            if item.bytes > 0 {
                let sz = digit_text(
                    &row,
                    &size(item.bytes),
                    rect((rx - 90.).max(title_x), center - 9., 88., 18.),
                    12.5,
                    true,
                    false,
                );
                sz.setAlignment(NSTextAlignment::Right);
            } else if item.count > 0 && item.state != TaskState::Healthy {
                let cnt = digit_text(
                    &row,
                    &format!("{} {}", item.count, l.t("项", "items")),
                    rect((rx - 76.).max(title_x), center - 9., 74., 18.),
                    12.,
                    false,
                    true,
                );
                cnt.setAlignment(NSTextAlignment::Right);
            }
        }

        // Floating bottom action pill (shown only when items are selected)
        let sel_count = s.opt_selected.len();
        if sel_count > 0 && !busy {
            let pill_h = 46.;
            let txt = format!(
                "{} {sel_count} {}",
                l.t("已选", "Selected"),
                l.t("项维护任务", "maintenance tasks")
            );
            let lbl = make_mono_digit_label(&txt, 12.5, true, false, m);
            lbl.sizeToFit();
            let lw = lbl.frame().size.width.ceil();
            let pill_w = (22. + lw + 18. + 72. + 8. + 132. + 10.).min(w - 80.);
            let pill_x = ((w - pill_w) * 0.5).round();
            let container =
                FloatingPillView::new(rect(pill_x, h - 62., pill_w, pill_h), pill_h * 0.5, m);
            body.addSubview(&container);
            let surface = container.surface();
            lbl.setFrame(rect(22., 14.5, lw + 2., 17.));
            surface.addSubview(&lbl);
            let clear = self.action_toned(
                &surface,
                l.t("清空", "Clear"),
                rect(pill_w - 10. - 132. - 8. - 72., 8., 72., 30.),
                TAG_OPT_DESELECT,
                CapsuleTone::SoftNeutral,
            );
            clear.set_enabled(!busy);
            let run_btn = self.action_toned(
                &surface,
                l.t("执行已选优化…", "Run Selected…"),
                rect(pill_w - 10. - 132., 8., 132., 30.),
                TAG_OPT_APPLY,
                CapsuleTone::PrimaryAccent,
            );
            run_btn.set_enabled(!busy);
        }
    }

    // Replace the findings summary during execution. Only read-only checks use
    // the spinner strip. This bar tracks the selected tasks and their verification.
    pub(super) fn render_maintenance_progress(
        &self,
        body: &NSView,
        w: f64,
        s: &State,
        l: Lang,
        kind: JobKind,
    ) {
        let m = self.mtm();
        let (symbol, title) = if kind == JobKind::QuickLook {
            ("eye", l.t("刷新 QuickLook", "Refreshing QuickLook"))
        } else {
            (
                "wrench.and.screwdriver",
                l.t("执行已选优化", "Applying selected optimizations"),
            )
        };
        make_glass_icon_well(
            body,
            rect(PAGE_PAD_X, 12., 38., 38.),
            symbol,
            18.,
            true,
            &NSColor::controlAccentColor(),
        );
        let x = PAGE_PAD_X + 50.;
        let cancel_x = w - PAGE_PAD_X - 102.;
        let width = cancel_x - x - 18.;
        text(body, title, rect(x, 6., width, 24.), 17., true, false);
        let status = make_mono_digit_label(l.t("正在准备…", "Preparing…"), 12.5, false, true, m);
        status.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        status.setFrame(rect(x, 31., width, 18.));
        body.addSubview(&status);
        let cancel_btn = self.action_toned(
            body,
            l.t("取消执行", "Cancel"),
            rect(cancel_x, 16., 102., 28.),
            TAG_CANCEL,
            CapsuleTone::SoftNeutral,
        );
        let bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(m),
            rect(PAGE_PAD_X, 57., w - 2. * PAGE_PAD_X, 6.),
        );
        bar.setStyle(NSProgressIndicatorStyle::Bar);
        bar.setIndeterminate(false);
        bar.setMinValue(0.);
        bar.setMaxValue(100.);
        body.addSubview(&bar);
        self.ivars().body.borrow_mut().controls = Some(Controls {
            status,
            bar,
            cancel_btn,
            status_w_full: width,
            status_w_bar: width,
            last_status: RefCell::new(String::new()),
            last_bar_step: Cell::new(-1),
        });
        // Only the confirmed steps belong here. Keep the old scan intact until
        // the worker returns, including when QuickLook runs before any scan.
        let titles: Vec<_> = if kind == JobKind::QuickLook {
            vec![
                l.t("清空缩略图缓存", "Clear thumbnail cache"),
                l.t("重置预览生成器", "Reset preview generators"),
            ]
        } else {
            s.selected_optimizations()
                .map(|item| l.t(&item.title_zh, &item.title_en))
                .collect()
        };
        let mut steps = Vec::with_capacity(titles.len());
        for (i, title) in titles.into_iter().enumerate() {
            let y = 78. + i as f64 * 46.;
            if i > 0 {
                line(body, PAGE_PAD_X, y, w - 2. * PAGE_PAD_X);
            }
            digit_text(
                body,
                &format!("{:02}", i + 1),
                rect(PAGE_PAD_X, y + 13., 30., 20.),
                13.,
                true,
                true,
            );
            text(
                body,
                title,
                rect(PAGE_PAD_X + 36., y + 13., w - 2. * PAGE_PAD_X - 156., 20.),
                14.,
                true,
                false,
            );
            let state = make_label("", 13., false, true, m);
            state.setAlignment(NSTextAlignment::Right);
            state.setFrame(rect(w - PAGE_PAD_X - 112., y + 13., 112., 20.));
            body.addSubview(&state);
            steps.push(state);
        }
        self.ivars().body.borrow_mut().maintenance_steps = steps;
    }
}
