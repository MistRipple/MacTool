//! Unified macOS toolbar, inline rescan strip, and centered empty / first-scan states.
use super::*;

fn item_unit(n: usize, l: Lang) -> &'static str {
    l.t("项", if n == 1 { "item" } else { "items" })
}

fn empty_headline(s: &State, l: Lang) -> (String, String) {
    match s.mode {
        Mode::Smart => (
            l.t("检查可安全整理的空间", "Find Space to Reclaim").into(),
            l.t(
                "仅扫描个人目录内的第三方缓存、过期日志与下载安装包，默认不选中任何项目",
                "Scans user-scope caches, old logs and installers · Nothing is preselected",
            )
            .into(),
        ),
        Mode::Space | Mode::Large | Mode::Dev | Mode::Duplicates => {
            let title = match s.mode {
                Mode::Space => l.t("分析目录空间分布", "Analyze Disk Usage"),
                Mode::Large => l.t("定位占用空间的大型文件", "Locate Large Personal Files"),
                Mode::Dev => l.t("检查项目构建与开发缓存", "Inspect Builds & Dev Caches"),
                _ => l.t("查找并核对重复文件", "Find Byte-Verified Duplicates"),
            };
            let detail = match s.mode {
                Mode::Space => l
                    .t(
                        "一次扫描建立目录树，通过三层旭日图与排行列表快速下钻定位大目录",
                        "Scan once, then explore folders with the 3-ring Sunburst and ranked list",
                    )
                    .into(),
                Mode::Large => format!(
                    "{} {} · {}",
                    l.t("当前筛选门槛 ≥", "Current threshold ≥"),
                    size(s.scope.minimum),
                    l.t("可在右上角一键切换", "Switch threshold in the toolbar anytime")
                ),
                Mode::Dev => l
                    .t(
                        "识别构建产物与本机包管理器缓存，疑似源码自动锁定仅供查看",
                        "Finds build outputs and package caches; suspected source stays locked",
                    )
                    .into(),
                _ => l
                    .t(
                        "SHA-256 与逐字节复核，每组重复文件至少锁定保留一份原件",
                        "SHA-256 + byte-for-byte verification · One original stays locked per group",
                    )
                    .into(),
            };
            (title.into(), detail)
        }
        Mode::Apps => (
            l.t("管理已安装的应用与关联数据", "Review Installed Apps & Data")
                .into(),
            l.t(
                "分别展示应用本体与用户资源库关联文件，系统应用与活跃宿主自动保护",
                "Inspect app bundles and matched Library files separately; system apps stay protected",
            )
            .into(),
        ),
        Mode::Orphans => (
            l.t("检查疑似应用残留数据", "Inspect Possible App Leftovers")
                .into(),
            l.t(
                "检索资源库中未匹配到已安装应用的标识符，清理前请先人工复核",
                "Finds Library folders with no matching installed app; verify before removing",
            )
            .into(),
        ),
        Mode::Social => (
            l.t("分析本地聊天软件占用", "Inspect Local Chat Storage")
                .into(),
            l.t(
                "仅按目录统计本地文件体积，绝不读取聊天记录或修改任意文件",
                "Strictly read-only folder sizing without reading messages or writing files",
            )
            .into(),
        ),
        Mode::Changes => (
            l.t("对比储存空间历史变化", "Compare Disk Usage Over Time")
                .into(),
            l.t(
                "对同一目录执行两次完整扫描后，即可在这里对比体积增长与减少",
                "Run two complete scans of the same scope to compare size growth and reduction",
            )
            .into(),
        ),
        Mode::Settings => (String::new(), String::new()),
    }
}

/// Compact summary badge shown beside the page title once results exist (plus full tooltip).
fn toolbar_summary(s: &State, l: Lang) -> Option<(String, String)> {
    let report = s.report.as_ref()?;
    if s.mode == Mode::Changes {
        let n = report.rows.iter().filter(|r| r.id == "summary").count();
        if n == 0 {
            return None;
        }
        let pill = format!(
            "{n} {}",
            l.t("组快照", if n == 1 { "snapshot" } else { "snapshots" })
        );
        let tip = l
            .t(
                "对比相同范围最近两次完整本地快照",
                "Comparing the last two complete local snapshots per scope",
            )
            .into();
        return Some((pill, tip));
    }
    if s.review {
        let bytes = s
            .selected
            .iter()
            .fold(0u64, |acc, &i| acc.saturating_add(report.rows[i].bytes));
        let pill = format!(
            "{} · {} {}",
            size(bytes),
            s.selected.len(),
            item_unit(s.selected.len(), l)
        );
        let tip = l
            .t(
                "核对路径与影响后，点击底部按钮确认移至废纸篓",
                "Verify paths and impact before confirming Move to Trash",
            )
            .into();
        return Some((pill, tip));
    }
    if s.mode == Mode::Duplicates {
        let groups = report
            .rows
            .iter()
            .filter(|r| r.kind == Kind::Original)
            .count();
        let copies = report.rows.iter().filter(|r| r.kind == Kind::Copy).count();
        let pill = format!(
            "{} · {groups} {}",
            size(report.total()),
            l.t("组", if groups == 1 { "grp" } else { "grps" })
        );
        let tip = format!(
            "{} {} · {groups} {} · {copies} {} · {} {}",
            size(report.total()),
            l.t("可释放重复副本", "in duplicate copies"),
            l.t("组重复", if groups == 1 { "group" } else { "groups" }),
            l.t("份副本", if copies == 1 { "copy" } else { "copies" }),
            fmt_count(report.visited),
            l.t("已检查", "checked")
        );
        return Some((pill, tip));
    }
    let pill = format!(
        "{} · {} {}",
        size(report.total()),
        fmt_count(report.rows.len() as u64),
        item_unit(report.rows.len(), l)
    );
    let unit = match s.mode {
        Mode::Space | Mode::Social => l.t("已统计占用", "on disk"),
        _ => l.t("发现待核对", "found to review"),
    };
    let tip = format!(
        "{} {unit} · {} {} · {} {}",
        size(report.total()),
        fmt_count(report.rows.len() as u64),
        item_unit(report.rows.len(), l),
        fmt_count(report.visited),
        l.t("已检查", "checked")
    );
    Some((pill, tip))
}

fn target_folder_label(s: &State, l: Lang) -> String {
    if s.scope.root == s.scope.home {
        l.t("个人文件夹 (Home)", "Home Folder").into()
    } else {
        s.scope
            .root
            .file_name()
            .unwrap_or(s.scope.root.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

impl Controller {
    /// Unified 56pt macOS toolbar carrying page title, compact summary badge, and mode actions.
    pub(super) fn render_toolbar(&self, body: &NSView, s: &State, l: Lang, busy: bool) {
        let m = self.mtm();
        let w = body.bounds().size.width;
        let mode = s.mode;
        let scanned = s.report.is_some()
            && !(mode == Mode::Changes && s.report.as_ref().is_some_and(|r| r.rows.is_empty()));

        let title = if s.review {
            l.t("核对所选项目", "Review Selection")
        } else {
            mode.title(l)
        };
        let title_lbl = make_bold_title(title, 19., m);
        title_lbl.sizeToFit();
        let title_w = title_lbl.frame().size.width.ceil().min(220.);
        title_lbl.setFrame(rect(28., 16., title_w + 4., 25.));
        body.addSubview(&title_lbl);

        // Right-aligned unified toolbar controls (right-to-left)
        let mut rx = w - 28.;
        let btn_y = 14.;
        if s.review {
            let back_w = if l == Lang::Zh { 92. } else { 104. };
            rx -= back_w;
            let back = self.action_toned(
                body,
                l.t("返回列表", "Back to List"),
                rect(rx, btn_y, back_w, 28.),
                TAG_REVIEW,
                CapsuleTone::SoftNeutral,
            );
            back.set_enabled(!busy);
        } else if mode == Mode::Settings {
            let sub = make_label(hint(mode, l), 12., false, true, m);
            sub.setAlignment(NSTextAlignment::Right);
            sub.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            let sub_w = (w - 28. - (28. + title_w + 20.)).clamp(140., 380.);
            sub.setFrame(rect(w - 28. - sub_w, 20., sub_w, 18.));
            body.addSubview(&sub);
            rx = w - 28. - sub_w;
        } else {
            // Primary Rescan / Refresh button lives in the toolbar whenever results are present.
            if scanned {
                let (scan_lbl, scan_w) = match mode {
                    Mode::Changes => (
                        l.t("刷新对比", "Refresh"),
                        if l == Lang::Zh { 86. } else { 78. },
                    ),
                    _ => (
                        l.t("重新扫描", "Rescan"),
                        if l == Lang::Zh { 88. } else { 78. },
                    ),
                };
                rx -= scan_w;
                let rescan = self.action_toned(
                    body,
                    scan_lbl,
                    rect(rx, btn_y, scan_w, 28.),
                    TAG_SCAN,
                    CapsuleTone::PrimaryAccent,
                );
                rescan.set_enabled(!busy);
                rescan.setToolTip(Some(&ns(l.t("重新扫描（⌘R）", "Scan again (⌘R)"))));
                rx -= 8.;
            }

            if mode.folder() {
                let folder_lbl = if scanned && l == Lang::En {
                    "Folder…"
                } else {
                    l.t("选择文件夹…", "Choose Folder…")
                };
                let folder_w = if l == Lang::Zh {
                    108.
                } else if scanned {
                    86.
                } else {
                    124.
                };
                rx -= folder_w;
                let choose = self.action_toned(
                    body,
                    folder_lbl,
                    rect(rx, btn_y, folder_w, 28.),
                    TAG_CHOOSE_FOLDER,
                    CapsuleTone::SoftNeutral,
                );
                choose.set_enabled(!busy);

                if mode == Mode::Space && scanned {
                    let seg_w = if l == Lang::Zh { 118. } else { 126. };
                    rx -= seg_w + 8.;
                    let seg = make_apple_segmented_tabs(
                        &[l.t("旭日图", "Sunburst"), l.t("列表", "List")],
                        usize::from(!s.map),
                        rect(rx, btn_y, seg_w, 28.),
                        self,
                        sel!(tidoViewMode:),
                        m,
                    );
                    if busy {
                        seg.setAlphaValue(0.55);
                    }
                    body.addSubview(&seg);
                }

                if mode == Mode::Large {
                    let seg_w = 188.;
                    rx -= seg_w + 8.;
                    let sel_idx = match s.scope.minimum {
                        100_000_000 => 0,
                        500_000_000 => 1,
                        _ => 2,
                    };
                    let seg = make_apple_segmented_tabs(
                        &["100 MB", "500 MB", "1 GB"],
                        sel_idx,
                        rect(rx, btn_y, seg_w, 28.),
                        self,
                        sel!(tidoLargeMin:),
                        m,
                    );
                    if busy {
                        seg.setAlphaValue(0.55);
                    }
                    seg.setToolTip(Some(&ns(
                        l.t("设置最小文件体积门槛", "Set minimum file size threshold")
                    )));
                    body.addSubview(&seg);
                }

                if s.can_go_back() {
                    rx -= 36.;
                    let back = self.icon(
                        body,
                        "arrow.left.circle",
                        l.t("返回上一级", "Back to Parent"),
                        rect(rx, btn_y, 30., 28.),
                        TAG_BACK,
                    );
                    back.setEnabled(!busy);
                }
            } else if mode == Mode::Changes && scanned {
                let clear_w = if l == Lang::Zh { 92. } else { 80. };
                rx -= clear_w;
                let clr = self.action_toned(
                    body,
                    l.t("清空快照", "Clear"),
                    rect(rx, btn_y, clear_w, 28.),
                    TAG_CLEAR_SNAPSHOTS,
                    CapsuleTone::SoftNeutral,
                );
                clr.set_enabled(!busy);
            } else if !scanned {
                let sub = make_label(hint(mode, l), 12., false, true, m);
                sub.setAlignment(NSTextAlignment::Right);
                sub.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                let sub_w = (w - 28. - (28. + title_w + 20.)).clamp(140., 400.);
                sub.setFrame(rect(w - 28. - sub_w, 20., sub_w, 18.));
                sub.setToolTip(Some(&ns(hint(mode, l))));
                body.addSubview(&sub);
                rx = w - 28. - sub_w;
            }
        }

        // Compact summary badge right next to the title when scanned (or Scanning pill during first scan).
        let pill_x = 28. + title_w + 12.;
        let avail_for_pill = rx - pill_x - 12.;
        if avail_for_pill >= 72. {
            if let Some((badge_txt, badge_tip)) = toolbar_summary(s, l) {
                let (style, fg) = if s.review {
                    (
                        SurfaceStyle::Pill {
                            r: 0.90,
                            g: 0.28,
                            b: 0.26,
                            alpha: 0.14,
                        },
                        NSColor::systemRedColor(),
                    )
                } else {
                    (
                        SurfaceStyle::Pill {
                            r: 0.5,
                            g: 0.54,
                            b: 0.60,
                            alpha: 0.13,
                        },
                        NSColor::secondaryLabelColor(),
                    )
                };
                let (pill, pw) = make_pill(&badge_txt, style, &fg, CGPoint::new(pill_x, 18.), m);
                if pw <= avail_for_pill {
                    pill.setToolTip(Some(&ns(&badge_tip)));
                    body.addSubview(&pill);
                }
            } else if busy && !scanned {
                let (pill, pw) = make_pill(
                    l.t("扫描中", "Scanning"),
                    SurfaceStyle::Pill {
                        r: 0.0,
                        g: 0.478,
                        b: 1.0,
                        alpha: 0.13,
                    },
                    &NSColor::controlAccentColor(),
                    CGPoint::new(pill_x, 18.),
                    m,
                );
                if pw <= avail_for_pill {
                    body.addSubview(&pill);
                }
            }
        }

        line(body, 0., HEADER_H, w);
    }

    /// Slim 38pt inline progress strip shown directly beneath the toolbar when rescanning
    /// or moving files to Trash while keeping existing results visible underneath.
    pub(super) fn render_inline_progress(&self, body: &NSView, w: f64, l: Lang) {
        let mtm = self.mtm();
        let strip = panel(
            body,
            rect(0., HEADER_H, w, INLINE_PROGRESS_H),
            SurfaceStyle::BottomDock,
        );
        let spinner =
            make_native_spinner(rect(28., 11., 16., 16.), NSControlSize::Small, true, mtm);
        strip.addSubview(&spinner);

        let cancel_w = if l == Lang::Zh { 66. } else { 74. };
        let cancel_x = w - 28. - cancel_w;
        self.action_toned(
            &strip,
            l.t("取消", "Cancel"),
            rect(cancel_x, 7., cancel_w, 24.),
            TAG_CANCEL,
            CapsuleTone::SoftNeutral,
        );

        let bar_w = 156.;
        let bar_x = cancel_x - 14. - bar_w;
        let bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            rect(bar_x, 16.5, bar_w, 5.),
        );
        bar.setStyle(NSProgressIndicatorStyle::Bar);
        bar.setIndeterminate(false);
        bar.setMinValue(0.);
        bar.setMaxValue(100.);
        bar.setHidden(true);
        strip.addSubview(&bar);

        let status = make_mono_digit_label(l.t("正在扫描…", "Scanning…"), 12.5, false, false, mtm);
        status.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        status.setFrame(rect(52., 10.5, (bar_x - 64.).max(140.), 18.));
        strip.addSubview(&status);
        line(&strip, 0., INLINE_PROGRESS_H - 0.5, w);

        self.ivars().body.borrow_mut().controls = Some(Controls {
            status,
            bar,
            last_status: RefCell::new(String::new()),
            last_bar_step: Cell::new(-1),
        });
    }

    /// Calm, centered Empty State or First-Time Scanning Canvas (replaces the old 112pt Hero).
    pub(super) fn render_empty_or_scanning(
        &self,
        body: &NSView,
        w: f64,
        h: f64,
        s: &State,
        l: Lang,
        busy: bool,
    ) {
        let m = self.mtm();
        let mode = s.mode;
        let footer_h = 40.;
        let stage_h = (h - HEADER_H - footer_h).max(260.);
        let cx = (w * 0.5).round();

        // Quiet bottom safety strip anchored flush to the bottom edge
        let footer = panel(
            body,
            rect(0., h - footer_h, w, footer_h),
            SurfaceStyle::BottomDock,
        );
        line(&footer, 0., 0., w);
        let foot_text = if matches!(mode, Mode::Space | Mode::Changes | Mode::Social) {
            l.t(
                "仅本地分析 · 只读统计，绝不修改或移动任何文件",
                "Local analysis only · Read-only, never modifies or moves files",
            )
        } else {
            l.t(
                "仅本地处理 · 零预选，始终由你逐项核对后再移至废纸篓",
                "Local processing · Zero preselection, manual review before Trash",
            )
        };
        let foot_lbl = make_label(foot_text, 11.5, false, true, m);
        foot_lbl.setAlignment(NSTextAlignment::Center);
        foot_lbl.setFrame(rect(28., 12., w - 56., 16.));
        footer.addSubview(&foot_lbl);

        if busy {
            let block_h = 224.;
            let top = HEADER_H + ((stage_h - block_h) * 0.44).max(24.);

            let pedestal = panel(body, rect(cx - 28., top, 56., 56.), SurfaceStyle::IconBadge);
            symbol_in(
                &pedestal,
                mode.symbol(),
                pedestal.bounds(),
                22.,
                true,
                &NSColor::controlAccentColor(),
            );

            let scan_heading = if mode.folder() {
                format!(
                    "{} {}",
                    l.t("正在扫描", "Scanning"),
                    target_folder_label(s, l)
                )
            } else {
                format!("{} {}", l.t("正在扫描", "Scanning"), mode.title(l))
            };
            let title_lbl = make_bold_title(&scan_heading, 17.5, m);
            title_lbl.setAlignment(NSTextAlignment::Center);
            title_lbl.setFrame(rect(40., top + 70., w - 80., 24.));
            body.addSubview(&title_lbl);

            let spinner = make_native_spinner(
                rect(cx - 8., top + 102., 16., 16.),
                NSControlSize::Small,
                true,
                m,
            );
            body.addSubview(&spinner);

            let status =
                make_mono_digit_label(l.t("准备扫描…", "Preparing scan…"), 13., false, true, m);
            status.setAlignment(NSTextAlignment::Center);
            status.setFrame(rect(40., top + 126., w - 80., 19.));
            body.addSubview(&status);

            let bar_w = 280.;
            let bar = NSProgressIndicator::initWithFrame(
                NSProgressIndicator::alloc(m),
                rect(cx - bar_w * 0.5, top + 153., bar_w, 5.),
            );
            bar.setStyle(NSProgressIndicatorStyle::Bar);
            bar.setIndeterminate(false);
            bar.setMinValue(0.);
            bar.setMaxValue(100.);
            bar.setHidden(true);
            body.addSubview(&bar);

            self.action_toned(
                body,
                l.t("取消扫描", "Cancel Scan"),
                rect(cx - 56., top + 174., 112., 32.),
                TAG_CANCEL,
                CapsuleTone::SoftNeutral,
            );

            let tip = make_label(
                l.t(
                    "你可以随时切换到其他菜单，扫描将在后台继续",
                    "You can switch panels anytime; the scan continues in the background",
                ),
                11.5,
                false,
                true,
                m,
            );
            tip.setAlignment(NSTextAlignment::Center);
            tip.setFrame(rect(40., top + 216., w - 80., 16.));
            body.addSubview(&tip);

            self.ivars().body.borrow_mut().controls = Some(Controls {
                status,
                bar,
                last_status: RefCell::new(String::new()),
                last_bar_step: Cell::new(-1),
            });
            return;
        }

        // Centered Empty State
        let items = intro(mode, l);
        let has_notice = !s.message.is_empty();
        let has_folder_pill = mode.folder();
        let card_h = 114.;
        let notice_h = if has_notice { 34. } else { 0. };
        let folder_h = if has_folder_pill { 30. } else { 0. };
        let block_h = 56. + 16. + 26. + 24. + folder_h + notice_h + 22. + card_h + 28. + 36.;
        let mut y = HEADER_H + ((stage_h - block_h) * 0.44).max(16.);

        if mode == Mode::Smart {
            picture(
                body,
                NSApplication::sharedApplication(m).applicationIconImage(),
                rect(cx - 32., y - 4., 64., 64.),
                None,
            );
        } else {
            let pedestal = panel(body, rect(cx - 28., y, 56., 56.), SurfaceStyle::IconBadge);
            symbol_in(
                &pedestal,
                mode.symbol(),
                pedestal.bounds(),
                23.,
                true,
                &NSColor::controlAccentColor(),
            );
        }
        y += 72.;

        let (lead, sub) = empty_headline(s, l);
        let lead_lbl = make_bold_title(&lead, 19., m);
        lead_lbl.setAlignment(NSTextAlignment::Center);
        lead_lbl.setFrame(rect(40., y, w - 80., 26.));
        body.addSubview(&lead_lbl);
        y += 28.;

        let sub_lbl = make_label(&sub, 13., false, true, m);
        sub_lbl.setAlignment(NSTextAlignment::Center);
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sub_lbl.setFrame(rect(48., y, w - 96., 20.));
        sub_lbl.setToolTip(Some(&ns(&sub)));
        body.addSubview(&sub_lbl);
        y += 26.;

        if has_folder_pill {
            let folder_txt = format!(
                "{}:  {}",
                l.t("目标目录", "Folder"),
                target_folder_label(s, l)
            );
            let (pill, pw) = make_pill(
                &folder_txt,
                SurfaceStyle::Pill {
                    r: 0.5,
                    g: 0.54,
                    b: 0.60,
                    alpha: 0.13,
                },
                &NSColor::secondaryLabelColor(),
                CGPoint::new(cx, y),
                m,
            );
            let px = (cx - pw * 0.5).round();
            pill.setFrame(rect(px, y, pw, 22.));
            pill.setToolTip(Some(&ns(&s.path().display().to_string())));
            body.addSubview(&pill);
            self.hit(
                body,
                rect(px, y, pw, 22.),
                TAG_CHOOSE_FOLDER,
                &s.path().display().to_string(),
            );
            y += 30.;
        }

        if has_notice {
            let evicted = s.released_path.is_some();
            let (style, fg) = if evicted {
                (
                    SurfaceStyle::Pill {
                        r: 0.98,
                        g: 0.58,
                        b: 0.14,
                        alpha: 0.15,
                    },
                    NSColor::systemOrangeColor(),
                )
            } else {
                (
                    SurfaceStyle::Pill {
                        r: 0.0,
                        g: 0.478,
                        b: 1.0,
                        alpha: 0.11,
                    },
                    NSColor::controlAccentColor(),
                )
            };
            let (pill, pw) = make_pill(&s.message, style, &fg, CGPoint::new(cx, y), m);
            let clamped = pw.min(w - 80.);
            pill.setFrame(rect((cx - clamped * 0.5).round(), y, clamped, 22.));
            pill.setToolTip(Some(&ns(&s.message)));
            body.addSubview(&pill);
            y += 32.;
        }

        y += 14.;
        let cols = items.len().max(1);
        let grid_w = (w - 88.).min(660.);
        let gap = 12.;
        let col_w = ((grid_w - gap * (cols - 1) as f64) / cols as f64).floor();
        let start_x = ((w - (col_w * cols as f64 + gap * (cols - 1) as f64)) * 0.5).round();

        for (i, (sym, name, desc, badge)) in items.iter().enumerate() {
            let x = start_x + i as f64 * (col_w + gap);
            let tile = panel(body, rect(x, y, col_w, card_h), SurfaceStyle::ElevatedCard);

            let badge_box = panel(&tile, rect(14., 14., 28., 28.), SurfaceStyle::IconBadge);
            symbol_in(
                &badge_box,
                sym,
                badge_box.bounds(),
                13.5,
                false,
                &NSColor::controlAccentColor(),
            );

            let (tag_pill, tag_w) = make_pill(
                badge,
                SurfaceStyle::Pill {
                    r: 0.5,
                    g: 0.54,
                    b: 0.60,
                    alpha: 0.11,
                },
                &NSColor::secondaryLabelColor(),
                CGPoint::new(0., 0.),
                m,
            );
            tag_pill.setFrame(rect((col_w - 14. - tag_w).round(), 18., tag_w, 20.));
            tile.addSubview(&tag_pill);

            text(
                &tile,
                name,
                rect(14., 50., col_w - 28., 19.),
                13.5,
                true,
                false,
            );

            let desc_lbl = make_label(desc, 11.5, false, true, m);
            desc_lbl.setUsesSingleLineMode(false);
            desc_lbl.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            desc_lbl.setMaximumNumberOfLines(2);
            desc_lbl.setFrame(rect(14., 72., col_w - 28., 34.));
            desc_lbl.setToolTip(Some(&ns(desc)));
            tile.addSubview(&desc_lbl);
        }
        y += card_h + 26.;

        let scan_label = match mode {
            Mode::Changes => l.t("刷新对比", "Refresh"),
            _ if s.released_path.is_some() => l.t("重新扫描", "Scan Again"),
            _ => l.t("开始扫描", "Scan Now"),
        };
        let btn_w = 148.;
        let btn = self.action_toned(
            body,
            scan_label,
            rect((cx - btn_w * 0.5).round(), y, btn_w, 36.),
            TAG_SCAN,
            CapsuleTone::PrimaryAccent,
        );
        btn.setToolTip(Some(&ns(l.t("开始扫描（⌘R）", "Start scan (⌘R)"))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_follow_the_active_language() {
        assert_eq!(item_unit(1, Lang::En), "item");
        assert_eq!(item_unit(0, Lang::En), "items");
        assert_eq!(item_unit(12, Lang::En), "items");
        assert_eq!(item_unit(1, Lang::Zh), "项");
    }

    #[test]
    fn toolbar_summary_handles_unscanned_and_scanned_modes() {
        let mut s = State::new("/example".into(), Mode::Smart, vec![]);
        assert!(toolbar_summary(&s, Lang::Zh).is_none());
        s.report = Some(Report::default());
        let (pill, _) = toolbar_summary(&s, Lang::Zh).unwrap();
        assert!(pill.contains("0 项"));
        let (en_pill, _) = toolbar_summary(&s, Lang::En).unwrap();
        assert!(en_pill.contains("0 items"));
    }

    #[test]
    fn unified_toolbar_fits_within_minimum_window_width() {
        let min_body_w = 960. - SIDE;
        // Worst case: Disk Usage (scanned, drilled in) & Large Files (scanned)
        let worst_right_space_zh = 88. + 8. + 108. + 8. + 118. + 8. + 36.;
        let worst_right_large_en = 78. + 8. + 86. + 8. + 188.;
        for right in [worst_right_space_zh, worst_right_large_en] {
            let remaining_left = min_body_w - 56. - right;
            assert!(
                remaining_left >= 280.,
                "left space {remaining_left} too tight"
            );
        }
    }
}
