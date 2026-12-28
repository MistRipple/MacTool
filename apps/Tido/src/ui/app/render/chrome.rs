//! Unified macOS toolbar, inline rescan strip, and centered empty / first-scan states.
use super::*;

fn item_unit(n: usize, l: Lang) -> &'static str {
    l.t("项", if n == 1 { "item" } else { "items" })
}

fn empty_headline(s: &State, l: Lang) -> (String, String) {
    match s.mode {
        Mode::Smart => (
            l.t("准备好了，清理一遍", "Ready for a clean sweep").into(),
            l.t(
                "浏览器、AI 工具、开发构建与缓存一次扫描，默认零预选移至废纸篓",
                "One scan for Browsers, AI tools, Dev builds & caches · Zero preselection",
            )
            .into(),
        ),
        Mode::Space => (
            l.t("看清磁盘空间分布", "See what fills your disk").into(),
            l.t(
                "一次扫描同时查看旭日图、体积变化与可清理大文件（零重复扫盘）",
                "Scan once for Sunburst, size deltas, and instant large-file cleanup",
            )
            .into(),
        ),
        Mode::Large => (
            l.t("定位占用空间的大型文件", "Locate large personal files").into(),
            format!(
                "{} {} · {}",
                l.t("当前筛选门槛 ≥", "Current threshold ≥"),
                size(s.scope.minimum),
                l.t("可在顶部一键切换", "Switch threshold above anytime")
            ),
        ),
        Mode::Dev => (
            l.t("检查项目构建与开发缓存", "Inspect builds & dev caches").into(),
            l.t(
                "识别构建产物与本机包缓存，疑似源码自动锁定仅供查看",
                "Finds build outputs and package caches; suspected source stays locked",
            )
            .into(),
        ),
        Mode::Duplicates => (
            l.t("查找并核对重复文件", "Find byte-verified duplicates").into(),
            l.t(
                "SHA-256 与逐字节复核，每组重复文件至少锁定保留一份原件",
                "SHA-256 + byte-for-byte verification · One original stays locked per group",
            )
            .into(),
        ),
        Mode::Apps => (
            l.t("应用卸载与残留清理", "Apps, thinning & leftovers").into(),
            l.t(
                "一次扫描盘点已安装应用、通用架构瘦身空间与已卸载疑似残留",
                "One scan for installed apps, Universal slices, and uninstalled leftovers",
            )
            .into(),
        ),
        Mode::Orphans => (
            l.t("检查疑似应用残留数据", "Inspect possible app leftovers")
                .into(),
            l.t(
                "检索资源库中未匹配到已安装应用的标识符，清理前请人工复核",
                "Finds Library folders with no matching installed app; verify before removing",
            )
            .into(),
        ),
        Mode::Social => (
            l.t("分析本地聊天软件占用", "Inspect local chat storage")
                .into(),
            l.t(
                "仅按目录统计本地文件体积，绝不读取聊天记录或修改任意文件",
                "Strictly read-only folder sizing without reading messages or writing files",
            )
            .into(),
        ),
        Mode::Changes => (
            l.t("对比储存空间历史变化", "Compare disk usage over time")
                .into(),
            l.t(
                "对同一目录执行两次完整扫描后，即可在这里对比体积增长与减少",
                "Run two complete scans of the same scope to compare size growth and reduction",
            )
            .into(),
        ),
        Mode::Optimize => (
            l.t("系统维护与健康优化", "System maintenance & health")
                .into(),
            l.t(
                "检测过期窗口状态、数据库和启动项。预览异常时可单独刷新 QuickLook。",
                "Check saved states, databases and LaunchAgents. Refresh QuickLook separately for preview issues.",
            )
            .into(),
        ),
        Mode::Monitor => (
            l.t("实时监控与进程管理", "Live Monitor & Processes")
                .into(),
            l.t(
                "查看 CPU/GPU、内存、网络端口、磁盘 I/O 与电源时间轴，按软件聚合进程并安全停止",
                "Inspect CPU/GPU, memory, network ports, disk I/O and power timelines with safe process stopping",
            )
            .into(),
        ),
        Mode::Brew => (
            l.t("Homebrew 包管理", "Homebrew Manager").into(),
            l.t(
                "管理 Formula / Cask、更新索引、搜索安装、卸载、清理旧版与孤儿依赖及服务启停",
                "Manage Formulae & Casks, update, search & install, uninstall, clean up, and control services",
            )
            .into(),
        ),
        Mode::Settings => (String::new(), String::new()),
    }
}

/// Compact summary badge shown beside the page title once results exist (plus full tooltip).
fn toolbar_summary(s: &State, l: Lang) -> Option<(String, String)> {
    if s.mode == Mode::Optimize {
        let rep = s.opt_report.as_ref()?;
        let ready = rep.items.iter().filter(|i| i.selectable()).count();
        let pill = format!("{ready} {}", l.t("项可优化", "actionable"));
        let tip = l
            .t(
                "只读检测已完成，勾选需要的维护任务后执行",
                "Read-only check complete; select tasks to apply",
            )
            .into();
        return Some((pill, tip));
    }
    let report = s.report.as_ref()?;
    if s.mode == Mode::Changes {
        let n = report.rows.iter().filter(|r| r.id == "summary").count();
        if s.change_filter == ChangeFilter::Activity {
            return None;
        }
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
    /// Open borderless review header shown when reviewing selected items before Trash.
    pub(super) fn render_review_header(
        &self,
        body: &NSView,
        s: &State,
        l: Lang,
        w: f64,
        top_y: f64,
        busy: bool,
    ) {
        let m = self.mtm();
        let title_lbl = make_bold_title(l.t("核对所选项目", "Review Selection"), 20., m);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.ceil();
        title_lbl.setFrame(rect(PAGE_PAD_X, top_y + 14., tw + 4., 26.));
        body.addSubview(&title_lbl);

        if let Some((badge_txt, badge_tip)) = toolbar_summary(s, l) {
            let (pill, _pw) = make_glass_pill(
                &badge_txt,
                ModuleTone::Alert,
                &NSColor::systemOrangeColor(),
                CGPoint::new(PAGE_PAD_X + tw + 12., top_y + 17.),
                m,
            );
            pill.setToolTip(Some(&ns(&badge_tip)));
            body.addSubview(&pill);
        }

        if busy {
            let prog_w = ((w - PAGE_PAD_X * 2.0) * 0.42).clamp(260.0, 360.0);
            self.render_compact_progress_pill(
                body,
                rect(w - PAGE_PAD_X - prog_w, top_y + 14., prog_w, 28.),
                l,
            );
        } else {
            let back_w = if l == Lang::Zh { 92. } else { 104. };
            self.action_toned(
                body,
                l.t("返回列表", "Back to List"),
                rect(w - PAGE_PAD_X - back_w, top_y + 14., back_w, 28.),
                TAG_REVIEW,
                CapsuleTone::SoftNeutral,
            );
        }
    }

    /// Open borderless 56pt header for `Mode::Space` (and legacy list modes):
    /// breadcrumb on left; view switcher, folder picker, optional search & Rescan on right,
    /// or inline progress pill in the exact same right slot when busy.
    pub(super) fn render_open_header(
        &self,
        body: &NSView,
        s: &State,
        l: Lang,
        w: f64,
        top_y: f64,
        busy: bool,
    ) {
        let m = self.mtm();
        let mode = s.mode;
        let btn_y = top_y + 14.;
        let mut rx = w - PAGE_PAD_X;

        if busy {
            let prog_w = ((w - PAGE_PAD_X * 2.0) * 0.42).clamp(260.0, 360.0);
            rx -= prog_w;
            self.render_compact_progress_pill(body, rect(rx, btn_y, prog_w, 28.), l);
            rx -= 10.;
        } else {
            let scan_lbl = if mode == Mode::Changes {
                l.t("刷新", "Refresh")
            } else {
                l.t("重新扫描", "Rescan")
            };
            let scan_w = if l == Lang::Zh { 84. } else { 78. };
            rx -= scan_w;
            let rescan = self.action_toned(
                body,
                scan_lbl,
                rect(rx, btn_y, scan_w, 28.),
                TAG_SCAN,
                CapsuleTone::PrimaryAccent,
            );
            rescan.setToolTip(Some(&ns(l.t("重新扫描（⌘R）", "Scan again (⌘R)"))));
            rx -= 8.;

            if mode == Mode::Changes {
                let activity = s.change_filter == ChangeFilter::Activity;
                let can_clear = s.report.as_ref().is_some_and(|r| {
                    if activity {
                        r.activity.as_ref().is_none_or(|items| !items.is_empty())
                    } else {
                        !r.rows.is_empty() || r.notice == SnapshotNotice::StoreError
                    }
                });
                let (title, tag) = if activity {
                    (l.t("清空操作记录…", "Clear Activity…"), TAG_CLEAR_ACTIVITY)
                } else {
                    (l.t("清空快照…", "Clear Snapshots…"), TAG_CLEAR_SNAPSHOTS)
                };
                let clear_w = if l == Lang::Zh { 114. } else { 140. };
                rx -= clear_w;
                let clear = self.action_toned(
                    body,
                    title,
                    rect(rx, btn_y, clear_w, 28.),
                    tag,
                    CapsuleTone::SoftNeutral,
                );
                clear.set_enabled(can_clear);
                rx -= 8.;
            }
            if mode.folder() {
                let folder_lbl = if l == Lang::En {
                    "Folder…"
                } else {
                    l.t("选择文件夹…", "Choose Folder…")
                };
                let folder_w = if l == Lang::Zh { 102. } else { 84. };
                rx -= folder_w;
                self.action_toned(
                    body,
                    folder_lbl,
                    rect(rx, btn_y, folder_w, 28.),
                    TAG_CHOOSE_FOLDER,
                    CapsuleTone::SoftNeutral,
                );
                rx -= 8.;
            }

            if mode == Mode::Space {
                let seg_w = if l == Lang::Zh { 174. } else { 184. };
                let view_idx = if s.space_large {
                    2
                } else if s.map {
                    0
                } else {
                    1
                };
                rx -= seg_w;
                let seg = make_apple_segmented_tabs(
                    &[
                        l.t("旭日图", "Sunburst"),
                        l.t("列表", "List"),
                        l.t("大文件", "Large"),
                    ],
                    view_idx,
                    rect(rx, btn_y, seg_w, 28.),
                    self,
                    sel!(tidoViewMode:),
                    m,
                );
                body.addSubview(&seg);
                rx -= 8.;
            }

            let show_search = !(mode == Mode::Space && s.map && !s.space_large);
            if show_search {
                let sw = 168.;
                rx -= sw;
                let search = NSSearchField::initWithFrame(
                    NSSearchField::alloc(m),
                    rect(rx, btn_y + 1., sw, 26.),
                );
                let placeholder =
                    if mode == Mode::Changes && s.change_filter == ChangeFilter::Activity {
                        l.t("搜索操作记录", "Search activity")
                    } else {
                        l.t("搜索名称或路径", "Filter name or path")
                    };
                search.setPlaceholderString(Some(&ns(placeholder)));
                search.setStringValue(&ns(&s.query));
                search.setSendsWholeSearchString(false);
                search.setSendsSearchStringImmediately(false);
                unsafe {
                    search.setTarget(Some(self));
                    search.setAction(Some(sel!(tidoSearch:)));
                }
                body.addSubview(&search);
                self.ivars().body.borrow_mut().search_field = Some(search);
                rx -= 10.;
            }
        }

        let mut lx = PAGE_PAD_X;
        if mode.folder() && s.can_go_back() && !s.space_large {
            let back = self.icon(
                body,
                "arrow.left.circle",
                l.t("返回上一级", "Back to Parent"),
                rect(lx - 4., btn_y, 28., 28.),
                TAG_BACK,
            );
            back.setEnabled(!busy);
            lx += 28.;
        }

        let mut cap_w = (rx - lx - 8.).max(80.);
        if mode == Mode::Space
            && let Some(r) = &s.report
            && r.notice.active()
        {
            let short = match r.notice {
                SnapshotNotice::LimitReached => l.t("已达上限", "Partial").to_string(),
                SnapshotNotice::SkippedEntries => {
                    format!("{} {}", l.t("跳过", "Skipped"), r.skipped)
                }
                SnapshotNotice::TooManyRows => l.t("未存快照", "No snapshot").to_string(),
                SnapshotNotice::StoreError => l.t("快照异常", "History error").to_string(),
                SnapshotNotice::None => String::new(),
            };
            let (pill, pw) = make_glass_pill(
                &short,
                ModuleTone::Alert,
                &NSColor::systemOrangeColor(),
                CGPoint::new(0., 0.),
                m,
            );
            let px = (rx - pw - 4.).max(lx + 120.);
            pill.setFrame(rect(px.round(), btn_y + 4., pw, 20.));
            pill.setToolTip(Some(&ns(&r.notice.message(r.skipped, l))));
            body.addSubview(&pill);
            cap_w = (px - lx - 10.).max(80.);
        }

        if mode == Mode::Space && s.message.is_empty() {
            self.render_breadcrumb(body, s, l, lx, btn_y + 2., cap_w, busy);
        } else {
            let cap_txt = if !s.message.is_empty() {
                s.message.clone()
            } else if mode.folder() {
                s.path().display().to_string()
            } else {
                toolbar_summary(s, l).map_or_else(|| s.mode.title(l).to_string(), |(p, _)| p)
            };
            text(
                body,
                &cap_txt,
                rect(lx, btn_y + 5., cap_w, 19.),
                13.5,
                true,
                false,
            );
        }
    }

    /// Compact inline progress pill designed to sit seamlessly inside an existing toolbar
    /// or header row without pushing content vertically.
    pub(super) fn render_compact_progress_pill(&self, parent: &NSView, frame: CGRect, l: Lang) {
        let mtm = self.mtm();
        let pill = GlassModuleView::new(frame, frame.size.height * 0.5, ModuleTone::SoftPill, mtm);
        parent.addSubview(&pill);

        let pw = frame.size.width;
        let ph = frame.size.height;
        let spinner = make_native_spinner(
            rect(9., ((ph - 14.) * 0.5).round(), 14., 14.),
            NSControlSize::Small,
            true,
            mtm,
        );
        pill.addSubview(&spinner);

        let (cancel_title, cancel_w, font_sz) = if pw < 185.0 {
            ("×", 26.0, 12.0)
        } else {
            (
                l.t("取消", "Cancel"),
                if l == Lang::Zh { 48.0 } else { 56.0 },
                11.2,
            )
        };
        let cancel_x = pw - cancel_w - 4.0;
        let cancel_btn = MistCapsuleButton::new(
            cancel_title,
            rect(cancel_x, 3.0, cancel_w, (ph - 6.0).max(18.0)),
            CapsuleTone::SoftNeutral,
            font_sz,
            TAG_CANCEL,
            self,
            sel!(tidoClick:),
            mtm,
        );
        cancel_btn.setToolTip(Some(&ns(l.t("取消当前任务", "Cancel active task"))));
        pill.addSubview(&cancel_btn);

        let bar_w = if pw >= 260.0 { 64.0 } else { 42.0 };
        let bar_x = cancel_x - bar_w - 8.0;
        let bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            rect(bar_x, ((ph - 6.0) * 0.5).round(), bar_w, 6.0),
        );
        bar.setStyle(NSProgressIndicatorStyle::Bar);
        bar.setControlSize(NSControlSize::Small);
        bar.setIndeterminate(false);
        bar.setMinValue(0.);
        bar.setMaxValue(100.);
        bar.setHidden(true);
        pill.addSubview(&bar);

        let status_x = 28.0;
        let status_w_full = (cancel_x - status_x - 6.0).max(56.0);
        let status_w_bar = (bar_x - status_x - 6.0).max(46.0);
        let status = make_mono_digit_label(l.t("正在准备…", "Preparing…"), 11.5, false, false, mtm);
        status.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        status.setFrame(rect(
            status_x,
            ((ph - 16.0) * 0.5).round(),
            status_w_full,
            16.0,
        ));
        pill.addSubview(&status);

        self.ivars().body.borrow_mut().controls = Some(Controls {
            status,
            bar,
            cancel_btn,
            status_w_full,
            status_w_bar,
            last_status: RefCell::new(String::new()),
            last_bar_step: Cell::new(-1),
        });
    }

    /// Calm, borderless Direction A empty state with a window-locked headline Y so switching
    /// between tabs never jumps vertically.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_empty_or_scanning(
        &self,
        body: &NSView,
        w: f64,
        h: f64,
        body_offset: f64,
        s: &State,
        l: Lang,
        busy: bool,
    ) {
        let m = self.mtm();
        let mode = s.mode;
        let footer_h = 36.;
        let full_h = h + body_offset;
        let global_headline_y = ((full_h - footer_h) * 0.34).round().clamp(136.0, 214.0);
        let headline_y = (global_headline_y - body_offset).max(48.0);
        let cx = (w * 0.5).round();

        // Quiet bottom safety caption — no background slab or hairline
        let foot_text = if mode == Mode::Optimize {
            l.t(
                "检测只读 · 维护操作需手动确认",
                "Read-only checks · Maintenance requires confirmation",
            )
        } else if matches!(mode, Mode::Space | Mode::Changes | Mode::Social) {
            l.t(
                "仅本地分析 · 只读统计，绝不修改或移动任何文件",
                "Local analysis only · Read-only, never modifies or moves files",
            )
        } else {
            l.t(
                "仅本地处理 · 默认零预选，始终由你逐项核对后再移至废纸篓",
                "Local processing · Zero preselection, manual review before Trash",
            )
        };
        let foot_lbl =
            make_colored_label(foot_text, 11.5, false, &NSColor::tertiaryLabelColor(), m);
        foot_lbl.setAlignment(NSTextAlignment::Center);
        foot_lbl.setFrame(rect(40., h - 30., w - 80., 16.));
        body.addSubview(&foot_lbl);

        if busy {
            let top = (headline_y - 46.0).max(20.0);
            let job_kind = self
                .ivars()
                .jobs
                .borrow()
                .0
                .get(&mode)
                .map(|j| j.kind)
                .unwrap_or(JobKind::Scan);

            let spinner = make_native_spinner(
                rect(cx - 16., top, 32., 32.),
                NSControlSize::Regular,
                true,
                m,
            );
            body.addSubview(&spinner);

            let (scan_heading, cancel_label) = match job_kind {
                JobKind::RecheckBuild => (
                    l.t("正在复查构建目录", "Rechecking Build Folder")
                        .to_string(),
                    l.t("取消复查", "Cancel Check"),
                ),
                JobKind::Protect => (
                    l.t("正在验证保护路径", "Checking Protected Paths")
                        .to_string(),
                    l.t("取消", "Cancel"),
                ),
                JobKind::OptimizeScan => (
                    l.t("正在检测系统优化项", "Checking System Optimizations")
                        .to_string(),
                    l.t("取消检测", "Cancel Check"),
                ),
                JobKind::QuickLook => (
                    l.t("正在刷新 QuickLook", "Refreshing QuickLook")
                        .to_string(),
                    l.t("取消刷新", "Cancel"),
                ),
                JobKind::OptimizeApply => (
                    l.t("正在执行系统优化", "Applying System Optimizations")
                        .to_string(),
                    l.t("取消优化", "Cancel"),
                ),
                JobKind::ClearHistory => (
                    l.t("正在清空本地历史", "Clearing local history").into(),
                    l.t("取消", "Cancel"),
                ),
                JobKind::Clean => (
                    l.t("正在清理所选项目", "Cleaning Selected Items")
                        .to_string(),
                    l.t("取消清理", "Cancel Cleanup"),
                ),
                JobKind::Slim => (
                    l.t("正在瘦身应用", "Slimming App").to_string(),
                    l.t("取消瘦身", "Cancel Slimming"),
                ),
                JobKind::BrewScan => (
                    l.t("正在读取 Homebrew", "Loading Homebrew").to_string(),
                    l.t("取消", "Cancel"),
                ),
                JobKind::BrewMutate => (
                    l.t("正在执行 Homebrew 操作", "Running Homebrew")
                        .to_string(),
                    l.t("取消", "Cancel"),
                ),
                JobKind::Scan => {
                    let heading = if mode.folder() {
                        format!(
                            "{} {}",
                            l.t("正在扫描", "Scanning"),
                            target_folder_label(s, l)
                        )
                    } else {
                        format!("{} {}", l.t("正在扫描", "Scanning"), mode.title(l))
                    };
                    (heading, l.t("取消扫描", "Cancel Scan"))
                }
            };
            let title_lbl = make_bold_title(&scan_heading, 20.0, m);
            title_lbl.setAlignment(NSTextAlignment::Center);
            title_lbl.setFrame(rect(40., top + 46., w - 80., 26.));
            body.addSubview(&title_lbl);

            let status = make_mono_digit_label(l.t("正在准备…", "Preparing…"), 13., false, true, m);
            status.setAlignment(NSTextAlignment::Center);
            status.setFrame(rect(40., top + 78., w - 80., 19.));
            body.addSubview(&status);

            let bar_w = 280.;
            let bar = NSProgressIndicator::initWithFrame(
                NSProgressIndicator::alloc(m),
                rect(cx - bar_w * 0.5, top + 105., bar_w, 6.),
            );
            bar.setStyle(NSProgressIndicatorStyle::Bar);
            bar.setControlSize(NSControlSize::Small);
            bar.setIndeterminate(false);
            bar.setMinValue(0.);
            bar.setMaxValue(100.);
            bar.setHidden(true);
            body.addSubview(&bar);

            let cancel_btn = self.action_toned(
                body,
                cancel_label,
                rect(cx - 58., top + 128., 116., 34.),
                TAG_CANCEL,
                CapsuleTone::SoftNeutral,
            );

            let tip = make_colored_label(
                l.t(
                    "你可以随时切换到其他页面，任务将在后台继续",
                    "You can switch pages anytime; the task continues in the background",
                ),
                11.5,
                false,
                &NSColor::tertiaryLabelColor(),
                m,
            );
            tip.setAlignment(NSTextAlignment::Center);
            tip.setFrame(rect(40., top + 174., w - 80., 16.));
            body.addSubview(&tip);

            self.ivars().body.borrow_mut().controls = Some(Controls {
                status,
                bar,
                cancel_btn,
                status_w_full: w - 80.,
                status_w_bar: w - 80.,
                last_status: RefCell::new(String::new()),
                last_bar_step: Cell::new(-1),
            });
            return;
        }

        // Open Direction A Empty State (disk space now lives persistently in topbar left)
        let has_space_locs = mode == Mode::Space;
        let has_notice = !s.message.is_empty();
        let mut y = headline_y;

        let (lead, sub) = empty_headline(s, l);
        let lead_lbl = make_bold_title(&lead, 24., m);
        lead_lbl.setAlignment(NSTextAlignment::Center);
        lead_lbl.setFrame(rect(40., y, w - 80., 32.));
        body.addSubview(&lead_lbl);
        y += 38.;

        let sub_lbl = make_label(&sub, 13., false, true, m);
        sub_lbl.setAlignment(NSTextAlignment::Center);
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sub_lbl.setFrame(rect(48., y, w - 96., 20.));
        sub_lbl.setToolTip(Some(&ns(&sub)));
        body.addSubview(&sub_lbl);
        y += 28.;

        if has_space_locs {
            y += 6.;
            let sel = if s.scope.root == s.scope.home {
                0
            } else if s.scope.root == s.scope.home.join("Library") {
                1
            } else if s.scope.root == Path::new("/Applications") {
                2
            } else if s.scope.root == Path::new("/Volumes") {
                3
            } else {
                usize::MAX
            };
            let loc_items = [
                (l.t("主目录", "Home"), false, None),
                (l.t("资源库", "Library"), false, None),
                (l.t("应用", "Apps"), false, None),
                (l.t("外置卷", "Volumes"), false, None),
            ];
            let (seg, seg_w) = make_glass_scope_tabs(
                &loc_items,
                sel,
                CGPoint::new(0., y),
                360.,
                30.,
                self,
                sel!(tidoSpaceLoc:),
                m,
            );
            seg.setFrame(rect((cx - seg_w * 0.5).round(), y, seg_w, 30.));
            body.addSubview(&seg);
            y += 38.;

            let folder_txt = format!(
                "{}: {}  ·  {}",
                l.t("当前", "Target"),
                target_folder_label(s, l),
                l.t("选择其他目录…", "Choose Folder…")
            );
            let folder_lbl =
                make_colored_label(&folder_txt, 11.5, false, &NSColor::controlAccentColor(), m);
            folder_lbl.setAlignment(NSTextAlignment::Center);
            folder_lbl.sizeToFit();
            let fw = (folder_lbl.frame().size.width.ceil() + 16.).min(w - 80.);
            folder_lbl.setFrame(rect((cx - fw * 0.5).round(), y, fw, 18.));
            body.addSubview(&folder_lbl);
            self.hit(
                body,
                rect((cx - fw * 0.5).round(), y - 2., fw, 22.),
                TAG_CHOOSE_FOLDER,
                &s.path().display().to_string(),
            );
            y += 26.;
        }

        if has_notice {
            let evicted = s.released_path.is_some();
            let (tone, fg) = if evicted {
                (ModuleTone::Alert, NSColor::systemOrangeColor())
            } else {
                (ModuleTone::AccentPill, NSColor::controlAccentColor())
            };
            let (pill, pw) = make_glass_pill(&s.message, tone, &fg, CGPoint::new(cx, y), m);
            let clamped = pw.min(w - 80.);
            pill.setFrame(rect((cx - clamped * 0.5).round(), y + 2., clamped, 22.));
            pill.setToolTip(Some(&ns(&s.message)));
            body.addSubview(&pill);
            y += 34.;
        }

        y += 24.;
        let scan_label = match mode {
            Mode::Changes => l.t("刷新对比", "Refresh"),
            Mode::Optimize => l.t("开始检测", "Check Now"),
            _ if s.released_path.is_some() => l.t("重新扫描", "Scan Again"),
            _ => l.t("开始扫描", "Scan Now"),
        };
        let btn_w = 156.;
        let scan_x = if mode == Mode::Optimize {
            self.action_toned(
                body,
                l.t("刷新 QuickLook…", "Refresh QuickLook…"),
                rect(cx - btn_w - 6., y, btn_w, 38.),
                TAG_QUICK_LOOK,
                CapsuleTone::SoftNeutral,
            );
            cx + 6.
        } else {
            (cx - btn_w * 0.5).round()
        };
        let btn = self.action_toned(
            body,
            scan_label,
            rect(scan_x, y, btn_w, 38.),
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
        let mut s = State::new(Scope::local("/example".into(), Mode::Smart), Mode::Smart);
        assert!(toolbar_summary(&s, Lang::Zh).is_none());
        s.report = Some(Report::default());
        let (pill, _) = toolbar_summary(&s, Lang::Zh).unwrap();
        assert!(pill.contains("0 项"));
        let (en_pill, _) = toolbar_summary(&s, Lang::En).unwrap();
        assert!(en_pill.contains("0 items"));
    }

    #[test]
    fn unified_toolbar_fits_within_minimum_window_width() {
        let min_body_w = 960.;
        // Worst case: Disk Usage 3-way open header (scanned, drilled in)
        let worst_right_space_zh = 84. + 8. + 102. + 8. + 174. + 8. + 28.;
        let worst_right_space_en = 78. + 8. + 84. + 8. + 184. + 8. + 28.;
        for right in [worst_right_space_zh, worst_right_space_en] {
            let remaining_left = min_body_w - PAGE_PAD_X * 2. - right;
            assert!(
                remaining_left >= 240.,
                "left space {remaining_left} too tight"
            );
        }
    }

    #[test]
    fn topbar_disk_and_brew_corridor_fit_at_min_width() {
        let min_w = 960.0_f64;
        for (lang, nav_seg_w, go_w, brew_seg_w) in [
            (Lang::Zh, 60.0_f64, 60.0_f64, 340.0_f64),
            (Lang::En, 66.0_f64, 68.0_f64, 356.0_f64),
        ] {
            let nav_w = nav_seg_w * 6.0 + 8.0;
            let nav_x = ((min_w - nav_w) * 0.5).round();
            let nav_right = nav_x + nav_w;
            let gear_x = min_w - 58.0;
            let disk_w = (gear_x - nav_right - 28.0).clamp(150.0, 184.0);
            let disk_x = (gear_x - disk_w - 14.0).round();
            assert!(disk_w >= 150.0, "{lang:?}: disk_w too small: {disk_w}");
            assert!(
                nav_right + 14.0 <= disk_x,
                "{lang:?}: disk slot collides with nav capsule"
            );
            assert!(
                disk_x + disk_w + 14.0 <= gear_x,
                "{lang:?}: disk slot collides with settings gear"
            );

            let sw = (min_w - 820.0).clamp(184.0, 240.0);
            let search_x = min_w - PAGE_PAD_X - go_w - 8.0 - sw;
            let pill_x = PAGE_PAD_X + brew_seg_w + 10.0;
            let avail = search_x - pill_x - 10.0;
            assert!(
                avail >= 170.0,
                "{lang:?}: Brew progress corridor too tight: {avail}"
            );
        }
    }
}
