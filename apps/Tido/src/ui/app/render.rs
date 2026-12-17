mod results;
mod settings;

use super::*;
mod chrome;
mod scroll;
mod sunburst;
pub(super) use scroll::ScrollList;
pub(super) use sunburst::SunburstSync;

const SIDE: f64 = 220.;
const HEADER_H: f64 = 56.;
const INLINE_PROGRESS_H: f64 = 38.;
const RESULTS_FOOTER: f64 = 68.;

fn card_height(available: f64) -> f64 {
    (available - RESULTS_FOOTER).max(160.)
}

fn snap_rect(f: CGRect) -> CGRect {
    CGRect::new(
        CGPoint::new(f.origin.x.round(), f.origin.y.round()),
        CGSize::new(f.size.width.round(), f.size.height.round()),
    )
}

pub(super) fn clear_subviews(v: &NSView) {
    let subviews = v.subviews();
    for i in (0..subviews.count()).rev() {
        subviews.objectAtIndex(i).removeFromSuperview();
    }
}

fn text(v: &NSView, s: &str, f: CGRect, sz: f64, bold: bool, muted: bool) -> Retained<NSTextField> {
    let t = make_label(s, sz, bold, muted, v.mtm());
    t.setFrame(snap_rect(f));
    t.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    t.setToolTip(Some(&ns(s)));
    v.addSubview(&t);
    t
}

fn digit_text(
    v: &NSView,
    s: &str,
    f: CGRect,
    sz: f64,
    bold: bool,
    muted: bool,
) -> Retained<NSTextField> {
    let t = make_mono_digit_label(s, sz, bold, muted, v.mtm());
    t.setFrame(snap_rect(f));
    t.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    t.setToolTip(Some(&ns(s)));
    v.addSubview(&t);
    t
}

fn picture(v: &NSView, img: Option<Retained<NSImage>>, f: CGRect, tint: Option<Retained<NSColor>>) {
    let view = NSImageView::initWithFrame(NSImageView::alloc(v.mtm()), f);
    view.setImage(img.as_deref());
    view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
    if let Some(color) = tint {
        view.setContentTintColor(Some(&color))
    }
    v.addSubview(&view)
}

/// Crisp native vector SF Symbol rendered at exact point size with zero bitmap stretching (`ScaleNone`).
fn symbol_in(
    v: &NSView,
    name: &str,
    frame: CGRect,
    point_size: f64,
    semibold: bool,
    tint: &NSColor,
) -> Retained<NSImageView> {
    let view = NSImageView::initWithFrame(NSImageView::alloc(v.mtm()), frame);
    view.setImageScaling(NSImageScaling::ScaleNone);
    if let Some(img) = sf_symbol(name, point_size, semibold) {
        view.setImage(Some(&img));
    }
    view.setContentTintColor(Some(tint));
    v.addSubview(&view);
    view
}

fn symbol(v: &NSView, s: &str, x: f64, y: f64, n: f64, active: bool) {
    let box_sz = (n + 6.).max(20.);
    let pad = (box_sz - (n + 4.)) * 0.5;
    let tint = if active {
        NSColor::controlAccentColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    symbol_in(
        v,
        s,
        rect(x - pad, y - pad, box_sz, box_sz),
        n,
        active,
        &tint,
    );
}

fn panel(v: &NSView, f: CGRect, style: SurfaceStyle) -> Retained<MistCardView> {
    let card = MistCardView::new(f, style, false, v.mtm());
    v.addSubview(&card);
    card
}

fn line(v: &NSView, x: f64, y: f64, w: f64) {
    panel(v, rect(x, y, w, 0.5), SurfaceStyle::Hairline);
}

fn storage_meter(v: &NSView, f: CGRect, used_ratio: f64) {
    panel(
        v,
        f,
        SurfaceStyle::Pill {
            r: 0.5,
            g: 0.54,
            b: 0.60,
            alpha: 0.18,
        },
    );
    let clamped = used_ratio.clamp(0.0, 1.0);
    if clamped > 0. {
        let (r, g, b) = if clamped >= 0.90 {
            (0.95, 0.27, 0.25) // Apple Red (>90% full)
        } else if clamped >= 0.78 {
            (0.98, 0.58, 0.14) // Apple Orange (78–90% full)
        } else {
            (0.0, 0.478, 1.0) // Apple Blue
        };
        panel(
            v,
            rect(
                f.origin.x,
                f.origin.y,
                (f.size.width * clamped).max(3.),
                f.size.height,
            ),
            SurfaceStyle::Pill {
                r,
                g,
                b,
                alpha: 0.92,
            },
        );
    }
}

fn meter(v: &NSView, f: CGRect, fraction: f64) {
    panel(
        v,
        f,
        SurfaceStyle::Pill {
            r: 0.5,
            g: 0.55,
            b: 0.6,
            alpha: 0.14,
        },
    );
    if fraction > 0. {
        panel(
            v,
            rect(
                f.origin.x,
                f.origin.y,
                (f.size.width * fraction.min(1.)).max(3.),
                f.size.height,
            ),
            SurfaceStyle::Pill {
                r: 0.0,
                g: 0.478,
                b: 1.0,
                alpha: 0.85,
            },
        );
    }
}

fn hint(mode: Mode, l: Lang) -> &'static str {
    match mode {
        Mode::Smart => l.t(
            "定位可重建缓存、过期日志和下载目录中的安装包。",
            "Find app caches, old logs and installers in Downloads.",
        ),
        Mode::Space => l.t(
            "点击文件夹查看下一级。磁盘内容变化后，可重新扫描更新。",
            "Explore folders instantly. Scan again to refresh disk usage.",
        ),
        Mode::Large => l.t(
            "按文件大小筛选个人文件，可按磁盘占用或修改时间排序。",
            "Filter personal files by size, then sort by disk usage or modification time.",
        ),
        Mode::Dev => l.t(
            "检查项目构建目录和本机开发缓存，锁定疑似源码。",
            "Inspect project builds and local caches. Suspected source is locked.",
        ),
        Mode::Apps => l.t(
            "选择应用单独卸载，或连同匹配的用户数据一起核对。",
            "Select an app alone or review it with its matched data.",
        ),
        Mode::Orphans => l.t(
            "根据应用标识符匹配。外置或未发现的应用可能仍在使用这些数据。",
            "Unmatched identifiers may belong to apps on another disk.",
        ),
        Mode::Duplicates => l.t(
            "逐字节核对内容。点击图钉可更换每组保留的文件。",
            "Byte-for-byte verification. Pin a file to keep it instead.",
        ),
        Mode::Social => l.t(
            "按应用查看聊天文件和本地数据，只读分析。",
            "Inspect local chat data by app. Files stay untouched.",
        ),
        Mode::Changes => l.t(
            "对比相同范围最近两次完整扫描，展示变化最大的 100 项。",
            "Compare the last two complete scans per scope. Top 100 changes.",
        ),
        Mode::Settings => l.t(
            "语言、外观与本地数据保护",
            "Language, appearance and local data protection",
        ),
    }
}

fn intro(mode: Mode, l: Lang) -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    match mode {
        Mode::Smart => vec![
            (
                "square.stack.3d.up",
                l.t("应用缓存", "App Caches"),
                l.t(
                    "检查用户资源库中的第三方与主流浏览器缓存（自动保护系统目录）",
                    "Check third-party and browser caches in Library while protecting system data",
                ),
                l.t("可重建", "Rebuildable"),
            ),
            (
                "doc.text",
                l.t("旧日志与崩溃报告", "Old Logs & Crash Reports"),
                l.t(
                    "筛选超过 7 天的日志、轮转归档与诊断崩溃记录",
                    "Review logs, rotated archives and diagnostics older than 7 days",
                ),
                l.t("> 7 天", "> 7 Days"),
            ),
            (
                "shippingbox",
                l.t("安装包", "Installers"),
                l.t(
                    "查找下载目录里的 DMG、PKG 与 XIP，自动锁定已挂载映像",
                    "Locate DMG, PKG and XIP files in Downloads; mounted images stay locked",
                ),
                "DMG · PKG · XIP",
            ),
        ],
        Mode::Dev => vec![
            (
                "hammer",
                l.t("历史项目构建", "Project Builds"),
                "Rust · SwiftPM · Node.js · Python · Gradle · Next.js",
                l.t("源码保护", "Source Protection"),
            ),
            (
                "shippingbox",
                l.t("包管理器缓存", "Package Managers"),
                "Cargo · Homebrew · pip · Yarn · npm · Go · CocoaPods",
                l.t("可重下", "Re-fetchable"),
            ),
            (
                "wrench.and.screwdriver",
                l.t("开发环境", "Development Tools"),
                "Xcode DerivedData · Gradle · uv",
                l.t("本机缓存", "Local Cache"),
            ),
        ],
        Mode::Social => vec![
            (
                "message",
                l.t("即时通讯", "Messaging"),
                "WeChat · QQ · Telegram · WhatsApp",
                l.t("只读统计", "Read-Only"),
            ),
            (
                "bubble.left.and.bubble.right",
                l.t("团队协作", "Teams"),
                "Slack · Discord · Feishu · DingTalk",
                l.t("只读统计", "Read-Only"),
            ),
            (
                "lock.shield",
                l.t("隐私边界", "Privacy First"),
                l.t(
                    "按目录统计占用，不读取聊天内容",
                    "Measure folder usage without reading messages",
                ),
                l.t("零修改", "No Writes"),
            ),
        ],
        Mode::Changes => vec![
            (
                "clock",
                l.t("建立基线", "Create a Baseline"),
                l.t(
                    "先运行一次空间分析，完整结果将保存在本机",
                    "Run Disk Usage to save your first complete local snapshot.",
                ),
                l.t("第 1 步", "Step 1"),
            ),
            (
                "arrow.triangle.2.circlepath",
                l.t("再次扫描对比", "Scan Again to Compare"),
                l.t(
                    "使用相同目录和过滤条件后，在这里查看变化",
                    "Use the same folder and filters to see changes here.",
                ),
                l.t("第 2 步", "Step 2"),
            ),
        ],
        _ => vec![
            (
                "magnifyingglass",
                l.t("按需扫描", "Scan on Demand"),
                match mode {
                    Mode::Space => l.t(
                        "选定一个目录后扫描一次，浏览子目录无需重新扫描",
                        "Scan a folder once, then explore its subfolders without rescanning.",
                    ),
                    Mode::Large => l.t(
                        "选择文件夹，使用顶部门槛分段控件一键切换大小阈值",
                        "Choose a folder and switch the minimum size threshold above.",
                    ),
                    Mode::Duplicates => l.t(
                        "选择一个文件夹，同时检查符合条件的子目录",
                        "Choose a folder to check it and its eligible subfolders.",
                    ),
                    Mode::Apps => l.t(
                        "检查应用程序目录，系统应用受保护",
                        "Check your Applications folders. System apps are protected.",
                    ),
                    Mode::Orphans => l.t(
                        "从个人资源库中查找偏好设置、缓存和应用支持文件",
                        "Look for preferences, caches and support files in your Library.",
                    ),
                    _ => l.t(
                        "扫描时可以切换到其他面板",
                        "You can switch panels during a scan.",
                    ),
                },
                l.t("只读", "Read-Only"),
            ),
            (
                "eye",
                l.t("核对详情", "Inspect Results"),
                l.t(
                    "查看路径与影响，或在访达中定位",
                    "Check paths and impacts or reveal files in Finder.",
                ),
                l.t("可追溯", "Transparent"),
            ),
            (
                "shield.checkered",
                l.t("由你决定", "Stay in Control"),
                l.t(
                    "扫描不会移动文件，也不会自动清空废纸篓",
                    "Scanning moves nothing. Trash is never emptied automatically.",
                ),
                l.t("废纸篓", "Trash Safe"),
            ),
        ],
    }
}

impl Controller {
    fn hit(&self, v: &NSView, f: CGRect, tag: isize, tip: &str) {
        let b = make_transparent_hit_button(f, tag, self.mtm());
        unsafe {
            b.setTarget(Some(self));
            b.setAction(Some(sel!(tidoClick:)))
        }
        b.setToolTip(Some(&ns(tip)));
        b.setTitle(&ns(tip));
        v.addSubview(&b)
    }

    fn action_toned(
        &self,
        v: &NSView,
        title: &str,
        f: CGRect,
        tag: isize,
        tone: CapsuleTone,
    ) -> Retained<MistCapsuleButton> {
        let b =
            MistCapsuleButton::new(title, f, tone, 12., tag, self, sel!(tidoClick:), self.mtm());
        v.addSubview(&b);
        b
    }

    fn icon(&self, v: &NSView, name: &str, tip: &str, f: CGRect, tag: isize) -> Retained<NSButton> {
        let b = make_symbol_button(name, tip, f, tag, None, self, sel!(tidoClick:), self.mtm());
        v.addSubview(&b);
        b
    }

    fn icon_chevron(&self, v: &NSView, tip: &str, f: CGRect, tag: isize) -> Retained<NSButton> {
        let tint = NSColor::tertiaryLabelColor();
        let b = make_symbol_button_sized(
            "chevron.right",
            11.0,
            true,
            tip,
            f,
            tag,
            Some(&tint),
            self,
            sel!(tidoClick:),
            self.mtm(),
        );
        v.addSubview(&b);
        b
    }

    fn build_sidebar(
        &self,
        sidebar_host: &NSView,
        h: f64,
        l: Lang,
        active: Mode,
    ) -> (Vec<NavRow>, Retained<MistFlippedView>) {
        clear_subviews(sidebar_host);
        let mtm = self.mtm();
        let f = rect(0., 0., SIDE, h);
        let bg = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), f);
        bg.setMaterial(NSVisualEffectMaterial::Sidebar);
        bg.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        bg.setState(NSVisualEffectState::FollowsWindowActiveState);
        sidebar_host.addSubview(&bg);
        let v = MistFlippedView::new(f, mtm);
        bg.addSubview(&v);

        // Compact MistRipple brand mark below traffic lights (no visual clash with Hero icon)
        picture(
            &v,
            NSApplication::sharedApplication(mtm).applicationIconImage(),
            rect(16., 40., 28., 28.),
            None,
        );
        let brand = make_bold_title("Tido", 15.5, mtm);
        brand.setFrame(rect(50., 44., 62., 20.));
        v.addSubview(&brand);

        let ver = make_colored_label(
            concat!("v", env!("CARGO_PKG_VERSION")),
            10.5,
            false,
            &NSColor::tertiaryLabelColor(),
            mtm,
        );
        ver.setFrame(rect(96., 48., 64., 14.));
        v.addSubview(&ver);

        for (y, name) in [
            (84., l.t("储存空间", "STORAGE")),
            (248., l.t("应用与数据", "APPS & DATA")),
        ] {
            let sec = make_colored_label(name, 10.5, true, &NSColor::tertiaryLabelColor(), mtm);
            sec.setFrame(rect(22., y, SIDE - 36., 14.));
            v.addSubview(&sec);
        }

        let vars = self.ivars();
        let saved_states = vars.indicator_states.borrow();
        let mut nav_rows = Vec::with_capacity(MODES.len());
        for (idx, mode) in MODES.into_iter().enumerate() {
            let y = match idx {
                0..=3 => 102. + idx as f64 * 33.,
                4..=8 => 266. + (idx - 4) as f64 * 33.,
                _ => h - 42.,
            };
            let selected = mode == active;
            let row =
                TidoInteractiveRow::new(rect(12., y, SIDE - 24., 31.), selected, 8.0, true, mtm);
            v.addSubview(&row);
            let nav_tint = if selected {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            let icon = symbol_in(
                &row,
                mode.symbol(),
                rect(8., 0., 24., 31.),
                14.,
                selected,
                &nav_tint,
            );
            let title = mode.title(l);
            // High-contrast labelColor on selected row (only SF Symbol gets Apple Blue — MistHub HIG)
            let label = text(
                &row,
                title,
                rect(36., 7., SIDE - 82., 18.),
                13.,
                selected,
                false,
            );
            label.setTextColor(Some(&NSColor::labelColor()));

            let status = if mode != active && vars.jobs.borrow().running(mode) {
                InlineFeedbackState::Loading
            } else {
                saved_states
                    .get(&mode)
                    .cloned()
                    .unwrap_or(InlineFeedbackState::Idle)
            };
            let indicator = InlineFeedbackSlot::new_status_dot(
                rect(SIDE - 46., 8., 15., 15.),
                DotTone::Green,
                &status,
                mtm,
            );
            indicator.setHidden(matches!(status, InlineFeedbackState::Idle));
            row.addSubview(&indicator);
            self.hit(&row, row.bounds(), idx as isize, title);
            nav_rows.push(NavRow {
                mode,
                surface: row,
                icon,
                label,
                indicator,
            });
        }

        let storage_host = MistFlippedView::new(rect(12., h - 116., SIDE - 24., 54.), mtm);
        v.addSubview(&storage_host);
        line(&v, 14., h - 52., SIDE - 28.);
        (nav_rows, storage_host)
    }

    pub(super) fn update_sidebar_selection(&self, active: Mode) {
        let Some(shell) = self.ivars().shell.borrow().as_ref().map(|s| {
            s.nav_rows
                .iter()
                .map(|r| (r.mode, r.surface.clone(), r.icon.clone(), r.label.clone()))
                .collect::<Vec<_>>()
        }) else {
            return;
        };
        for (mode, surface, icon, label) in shell {
            let selected = mode == active;
            surface.set_selected(selected);
            let tint = if selected {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            if let Some(img) = sf_symbol(mode.symbol(), 14., selected) {
                icon.setImage(Some(&img));
            }
            icon.setContentTintColor(Some(&tint));
            let weight = unsafe {
                if selected {
                    NSFontWeightSemibold
                } else {
                    NSFontWeightRegular
                }
            };
            label.setFont(Some(&NSFont::systemFontOfSize_weight(13., weight)));
        }
    }

    pub(super) fn render_storage_well(&self) {
        let vars = self.ivars();
        let host = vars.shell.borrow().as_ref().map(|s| s.storage_host.clone());
        let Some(host) = host else {
            return;
        };
        clear_subviews(&host);
        let Some(disk) = *vars.disk_space.borrow() else {
            return;
        };
        let l = language();
        let mtm = self.mtm();
        let used_ratio = 1. - disk.available as f64 / disk.total.max(1) as f64;
        let well = panel(&host, host.bounds(), SurfaceStyle::StorageWell);
        let tip = if disk.available > disk.immediate {
            format!(
                "{} {} · {} {} · {} {}",
                l.t("可用（含系统可清除）", "Available (incl. purgeable)"),
                size(disk.available),
                l.t("立即可用", "Immediately free"),
                size(disk.immediate),
                l.t("总容量", "Total"),
                size(disk.total),
            )
        } else {
            format!(
                "{} {} · {} {}",
                l.t("可用空间", "Available"),
                size(disk.available),
                l.t("总容量", "Total"),
                size(disk.total),
            )
        };
        well.setToolTip(Some(&ns(&tip)));
        digit_text(
            &well,
            &format!("{} {}", size(disk.available), l.t("可用", "free")),
            rect(12., 10., 116., 16.),
            12.,
            true,
            false,
        );
        let total_lbl = make_mono_digit_label(&size(disk.total), 10.5, false, true, mtm);
        total_lbl.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        total_lbl.setAlignment(NSTextAlignment::Right);
        total_lbl.setFrame(rect(116., 11., well.bounds().size.width - 128., 15.));
        well.addSubview(&total_lbl);

        storage_meter(
            &well,
            rect(12., 34., well.bounds().size.width - 24., 6.),
            used_ratio,
        );
    }

    pub(super) fn render_full(&self) {
        let m = self.mtm();
        let l = language();
        let v = self.ivars();
        if v.panels.borrow().current.mode == Mode::Settings {
            self.save_settings_scroll();
        }
        let window = &v.window;
        let f = window.frame().size;
        let h = f.height.max(640.).round();
        let w = (f.width.max(960.) - SIDE).round();
        let mode = v.panels.borrow().current.mode;

        let mut shell_slot = v.shell.borrow_mut();
        let shell = shell_slot.get_or_insert_with(|| {
            let root = MistFlippedView::new(rect(0., 0., w + SIDE, h), m);
            let sidebar_host = MistFlippedView::new(rect(0., 0., SIDE, h), m);
            let body_host = MistFlippedView::new(rect(SIDE, 0., w, h), m);
            root.addSubview(&sidebar_host);
            root.addSubview(&body_host);
            let divider = panel(&root, rect(SIDE, 0., 0.5, h), SurfaceStyle::Hairline);
            let toast_host = MistFlippedView::new(rect(SIDE, h - 108., w, 46.), m);
            toast_host.setHidden(true);
            root.addSubview(&toast_host);
            window.setContentView(Some(&root));
            Shell {
                root,
                sidebar_host,
                divider,
                body_host,
                toast_host,
                storage_host: MistFlippedView::new(rect(0., 0., 0., 0.), m),
                nav_rows: Vec::new(),
            }
        });
        shell.root.setFrame(rect(0., 0., w + SIDE, h));
        shell.sidebar_host.setFrame(rect(0., 0., SIDE, h));
        shell.divider.setFrame(rect(SIDE, 0., 0.5, h));
        shell.body_host.setFrame(rect(SIDE, 0., w, h));
        shell.toast_host.setFrame(rect(SIDE, h - 108., w, 46.));
        let sidebar = shell.sidebar_host.clone();
        let (nav_rows, storage_host) = self.build_sidebar(&sidebar, h, l, mode);
        shell.nav_rows = nav_rows;
        shell.storage_host = storage_host;
        drop(shell_slot);
        self.render_storage_well();
        self.render_body();
        self.render_toast();
    }

    pub(super) fn render_body(&self) {
        let m = self.mtm();
        let l = language();
        let v = self.ivars();
        if v.panels.borrow().current.mode == Mode::Settings {
            self.save_settings_scroll();
        }
        self.detach_list();
        v.body.replace(BodyViews::default());

        let Some(body_host) = v.shell.borrow().as_ref().map(|s| s.body_host.clone()) else {
            return;
        };
        clear_subviews(&body_host);
        let bounds = body_host.bounds().size;
        let w = bounds.width;
        let h = bounds.height;
        let busy = self.current_busy();

        let body = panel(&body_host, rect(0., 0., w, h), SurfaceStyle::ContentCanvas);
        let s = self.state();
        let mode = s.mode;

        // -------------------------------------------------------------------
        // Unified 56pt Apple Toolbar + Adaptive Content Canvas
        // -------------------------------------------------------------------
        self.render_toolbar(&body, &s, l, busy);
        if mode == Mode::Settings {
            drop(s);
            self.settings(&body, w, h, l);
            return;
        }

        let scanned = s.report.is_some();
        let show_empty = !scanned
            || (mode == Mode::Changes && s.report.as_ref().is_some_and(|r| r.rows.is_empty()));
        if show_empty {
            self.render_empty_or_scanning(&body, w, h, &s, l, busy);
            if busy && let Some(job) = v.jobs.borrow().0.get(&mode) {
                self.show_progress(job);
            }
            drop(s);
            return;
        }

        // Active Workspace (scanned): optional 38pt inline progress bar when rescanning/removing
        let mut top_y = HEADER_H;
        if busy {
            self.render_inline_progress(&body, w, l);
            if let Some(job) = v.jobs.borrow().0.get(&mode) {
                self.show_progress(job);
            }
            top_y += INLINE_PROGRESS_H;
        }

        let y = top_y + 12.;
        let content_y = y + 34.;
        let search_x = w - 222.;
        let sort_w = if l == Lang::Zh { 134. } else { 158. };
        let sort_x = if !s.review {
            search_x - sort_w - 10.
        } else {
            w - 28. - sort_w
        };
        let has_sort_slot = !(mode == Mode::Space && s.map);
        let caption_right = if has_sort_slot {
            sort_x - 10.
        } else if !s.review {
            search_x - 10.
        } else {
            w - 28.
        };

        let sort_host = MistFlippedView::new(rect(sort_x, y - 1., sort_w, 25.), m);
        body.addSubview(&sort_host);
        v.body.borrow_mut().sort_host = Some(sort_host);

        // Keep Space folder path visible even when skipped entries prevent saving a snapshot.
        let mut notice_pill: Option<(String, String)> = None;
        let (caption, is_warning) = if !s.message.is_empty() {
            (s.message.clone(), false)
        } else if s.report.as_ref().is_some_and(|r| r.inventory_incomplete) {
            (
                l.t(
                    "部分应用身份未知，已锁定关联数据和残留",
                    "Unknown app identities. Data and leftovers locked.",
                )
                .into(),
                true,
            )
        } else if mode == Mode::Space {
            if let Some(r) = &s.report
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
                notice_pill = Some((short, r.notice.message(r.skipped, l)));
            }
            (s.path().display().to_string(), false)
        } else if let Some(r) = &s.report
            && r.notice.active()
        {
            (r.notice.message(r.skipped, l), true)
        } else if mode.folder() {
            (s.path().display().to_string(), false)
        } else if mode == Mode::Changes {
            (l.t("最近扫描记录", "Latest Scans").into(), false)
        } else if s.review {
            (
                l.t(
                    "取消勾选即可保留原件，核对无误后点击底部按钮移至废纸篓",
                    "Uncheck items to keep; confirm Move to Trash below",
                )
                .into(),
                false,
            )
        } else {
            (l.t("扫描结果", "Scan Results").into(), false)
        };

        let mut cap_w = (caption_right - 30.).max(80.);
        if let Some((short, full_tip)) = notice_pill {
            let (pill, pw) = make_pill(
                &short,
                SurfaceStyle::Pill {
                    r: 0.98,
                    g: 0.58,
                    b: 0.14,
                    alpha: 0.16,
                },
                &NSColor::systemOrangeColor(),
                CGPoint::new(caption_right - 10., y + 2.),
                m,
            );
            let px = (caption_right - pw).max(160.);
            pill.setFrame(rect(px.round(), (y + 2.).round(), pw, 20.));
            pill.setToolTip(Some(&ns(&full_tip)));
            body.addSubview(&pill);
            cap_w = (px - 38.).max(80.);
        }

        if mode == Mode::Space && s.message.is_empty() {
            self.render_breadcrumb(&body, &s, l, 28., y, cap_w, busy);
        } else {
            let cap = text(
                &body,
                &caption,
                rect(30., y + 3., cap_w, 19.),
                12.5,
                true,
                s.review,
            );
            if is_warning {
                cap.setTextColor(Some(&NSColor::systemOrangeColor()));
            }
        }

        if !s.review {
            let search = NSSearchField::initWithFrame(
                NSSearchField::alloc(m),
                rect(search_x, y - 1., 194., 25.),
            );
            search.setPlaceholderString(Some(&ns(l.t("搜索路径或名称", "Filter path or name"))));
            search.setToolTip(Some(&ns(l.t(
                "输入关键词实时筛选（⌘F 快速聚焦）",
                "Type to filter live (⌘F to focus)",
            ))));
            search.setStringValue(&ns(&s.query));
            // Native AppKit debounced live search (keeps focus intact while filtering).
            search.setSendsWholeSearchString(false);
            search.setSendsSearchStringImmediately(false);
            search.setEnabled(!busy);
            unsafe {
                search.setTarget(Some(self));
                search.setAction(Some(sel!(tidoSearch:)))
            }
            body.addSubview(&search);
            v.body.borrow_mut().search_field = Some(search);
        }

        let results_host = MistFlippedView::new(rect(0., content_y, w, h - content_y), m);
        body.addSubview(&results_host);
        v.body.borrow_mut().results_host = Some(results_host);
        drop(s);
        self.render_results_only();
    }

    fn attach_scope_bar(
        &self,
        host: &NSView,
        labels: &[(String, bool)],
        selected: usize,
        action: objc2::runtime::Sel,
        busy: bool,
    ) {
        let refs: Vec<(&str, bool)> = labels.iter().map(|(s, m)| (s.as_str(), *m)).collect();
        let (tabs, _) = make_apple_scope_tabs(
            &refs,
            selected,
            CGPoint::new(28., 0.),
            host.bounds().size.width - 56.,
            27.,
            self,
            action,
            self.mtm(),
        );
        if busy {
            tabs.setAlphaValue(0.55);
        }
        host.addSubview(&tabs);
    }

    pub(super) fn render_scope_bar(&self, host: &NSView, s: &State, l: Lang, busy: bool) {
        clear_subviews(host);
        let Some(r) = &s.report else {
            return;
        };
        if s.review || r.rows.is_empty() {
            return;
        }
        let q = s.query.to_lowercase();
        let format_size_tab = |label: &str, bytes: u64, sel: usize| -> String {
            if sel > 0 {
                format!("{label} ({sel}) · {}", size(bytes))
            } else {
                format!("{label} · {}", size(bytes))
            }
        };
        match s.mode {
            Mode::Smart => {
                let mut all_bytes = 0u64;
                let mut all_sel = 0usize;
                let mut per_kind = [(0usize, 0u64, 0usize); 3];
                let kinds = [Kind::Cache, Kind::Log, Kind::Installer];
                for (idx, row) in r.rows.iter().enumerate() {
                    let is_sel = s.selected.contains(&idx);
                    if is_sel {
                        all_sel += 1;
                    }
                    if let Some(pos) = kinds.iter().position(|&k| k == row.kind) {
                        if is_sel {
                            per_kind[pos].2 += 1;
                        }
                        if State::matches_query(row, &q, l) {
                            all_bytes = all_bytes.saturating_add(row.bytes);
                            per_kind[pos].0 += 1;
                            per_kind[pos].1 = per_kind[pos].1.saturating_add(row.bytes);
                        }
                    }
                }
                let mut labels = vec![(
                    format_size_tab(l.t("全部", "All"), all_bytes, all_sel),
                    false,
                )];
                for (pos, k) in kinds.iter().enumerate() {
                    let (count, bytes, sel) = per_kind[pos];
                    labels.push((format_size_tab(k.label(l), bytes, sel), count == 0));
                }
                let selected = match s.kind_filter {
                    Some(Kind::Cache) => 1,
                    Some(Kind::Log) => 2,
                    Some(Kind::Installer) => 3,
                    _ => 0,
                };
                self.attach_scope_bar(host, &labels, selected, sel!(tidoSmartFilter:), busy);
            }
            Mode::Dev => {
                let mut all_bytes = 0u64;
                let mut all_sel = 0usize;
                let mut per_kind = [(0usize, 0u64, 0usize); 2];
                let kinds = [Kind::Build, Kind::Package];
                for (idx, row) in r.rows.iter().enumerate() {
                    let is_sel = s.selected.contains(&idx);
                    if is_sel {
                        all_sel += 1;
                    }
                    if let Some(pos) = kinds.iter().position(|&k| k == row.kind) {
                        if is_sel {
                            per_kind[pos].2 += 1;
                        }
                        if State::matches_query(row, &q, l) {
                            all_bytes = all_bytes.saturating_add(row.bytes);
                            per_kind[pos].0 += 1;
                            per_kind[pos].1 = per_kind[pos].1.saturating_add(row.bytes);
                        }
                    }
                }
                let mut labels = vec![(
                    format_size_tab(l.t("全部", "All"), all_bytes, all_sel),
                    false,
                )];
                for (pos, k) in kinds.iter().enumerate() {
                    let (count, bytes, sel) = per_kind[pos];
                    labels.push((format_size_tab(k.label(l), bytes, sel), count == 0));
                }
                let selected = match s.kind_filter {
                    Some(Kind::Build) => 1,
                    Some(Kind::Package) => 2,
                    _ => 0,
                };
                self.attach_scope_bar(host, &labels, selected, sel!(tidoDevFilter:), busy);
            }
            Mode::Large => {
                let mut all_bytes = 0u64;
                let mut all_sel = 0usize;
                let mut per_cat = [(0usize, 0u64, 0usize); 3];
                let cats = [
                    (LargeFilter::Video, l.t("视频", "Videos")),
                    (
                        LargeFilter::PackageArchive,
                        l.t("镜像与压缩包", "Packages & Archives"),
                    ),
                    (LargeFilter::Other, l.t("其他", "Other")),
                ];
                for (idx, row) in r.rows.iter().enumerate() {
                    let is_sel = s.selected.contains(&idx);
                    if is_sel {
                        all_sel += 1;
                    }
                    let cat = large_category(&row.path);
                    let pos = match cat {
                        LargeFilter::Video => 0,
                        LargeFilter::PackageArchive => 1,
                        _ => 2,
                    };
                    if is_sel {
                        per_cat[pos].2 += 1;
                    }
                    if State::matches_query(row, &q, l) {
                        all_bytes = all_bytes.saturating_add(row.bytes);
                        per_cat[pos].0 += 1;
                        per_cat[pos].1 = per_cat[pos].1.saturating_add(row.bytes);
                    }
                }
                let mut labels = vec![(
                    format_size_tab(l.t("全部", "All"), all_bytes, all_sel),
                    false,
                )];
                for (pos, (_, name)) in cats.iter().enumerate() {
                    let (count, bytes, sel) = per_cat[pos];
                    labels.push((format_size_tab(name, bytes, sel), count == 0));
                }
                let selected = match s.large_filter {
                    LargeFilter::Video => 1,
                    LargeFilter::PackageArchive => 2,
                    LargeFilter::Other => 3,
                    LargeFilter::All => 0,
                };
                self.attach_scope_bar(host, &labels, selected, sel!(tidoLargeFilter:), busy);
            }
            Mode::Changes => {
                let mut all_cnt = 0usize;
                let mut grown = 0usize;
                let mut shrunk = 0usize;
                for row in &r.rows {
                    if !State::matches_query(row, &q, l) {
                        continue;
                    }
                    all_cnt += 1;
                    if row.id != "summary" {
                        if row.delta > 0 {
                            grown += 1;
                        } else if row.delta < 0 {
                            shrunk += 1;
                        }
                    }
                }
                let labels = [
                    (format!("{} · {all_cnt}", l.t("全部快照", "All")), false),
                    (
                        format!("{} · {grown}", l.t("仅看增长", "Grown")),
                        grown == 0,
                    ),
                    (
                        format!("{} · {shrunk}", l.t("仅看减少", "Shrunk")),
                        shrunk == 0,
                    ),
                ];
                let selected = match s.change_filter {
                    ChangeFilter::All => 0,
                    ChangeFilter::Grown => 1,
                    ChangeFilter::Shrunk => 2,
                };
                self.attach_scope_bar(host, &labels, selected, sel!(tidoChangeFilter:), busy);
            }
            _ => {}
        }
    }

    /// Rebuild only the sort pill, optional scope bar, results card/list and bottom dock,
    /// leaving Sidebar, Header, Hero and the live `NSSearchField` untouched.
    pub(super) fn render_results_only(&self) {
        let l = language();
        let v = self.ivars();
        self.detach_list();
        let (host, sort_host) = {
            let mut bv = v.body.borrow_mut();
            bv.header_select = None;
            bv.scope_host = None;
            bv.dock_host = None;
            bv.sunburst = None;
            (bv.results_host.clone(), bv.sort_host.clone())
        };
        let Some(host) = host else {
            self.render_body();
            return;
        };
        clear_subviews(&host);
        let w = host.bounds().size.width;
        let host_h = host.bounds().size.height;
        let busy = self.current_busy();
        let s = self.state();
        let mode = s.mode;
        let indices = s.visible(l);
        let treemap = s.mode == Mode::Space
            && s.map
            && s.report
                .as_ref()
                .is_some_and(|r| indices.iter().any(|&i| r.rows[i].bytes > 0));
        let sortable = !treemap && s.report.as_ref().is_some_and(|r| !r.rows.is_empty());

        if let Some(sort_host) = sort_host.as_ref() {
            clear_subviews(sort_host);
            if sortable {
                self.sort_controls(sort_host, &s, l, sort_host.bounds(), busy);
            }
        }

        let mut local_y = 0.;
        if !s.review
            && s.report.as_ref().is_some_and(|r| !r.rows.is_empty())
            && matches!(mode, Mode::Smart | Mode::Dev | Mode::Large | Mode::Changes)
        {
            let scope_host = MistFlippedView::new(rect(0., 0., w, 37.), self.mtm());
            host.addSubview(&scope_host);
            self.render_scope_bar(&scope_host, &s, l, busy);
            v.body.borrow_mut().scope_host = Some(scope_host);
            local_y = 37.;
        }

        let list_h = card_height(host_h - local_y);
        let list = panel(
            &host,
            rect(28., local_y, w - 56., list_h),
            SurfaceStyle::ElevatedCard,
        );
        self.results(&host, &list, &s, l, indices, treemap);
        drop(s);
        self.refresh_rows();
    }
}

impl Controller {
    /// Interactive clickable breadcrumb trail for `Mode::Space` (`Home › Code › MacTool`).
    #[allow(clippy::too_many_arguments)]
    fn render_breadcrumb(
        &self,
        body: &NSView,
        s: &State,
        l: Lang,
        x0: f64,
        y: f64,
        max_w: f64,
        busy: bool,
    ) {
        let m = self.mtm();
        let root_label = if s.scope.root == s.scope.home {
            l.t("主目录", "Home").to_string()
        } else {
            s.scope
                .root
                .file_name()
                .unwrap_or(s.scope.root.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        let mut segments: Vec<(usize, String, PathBuf)> =
            vec![(0, root_label, s.scope.root.clone())];
        if let Ok(rel) = s.path().strip_prefix(&s.scope.root) {
            let mut acc = s.scope.root.clone();
            for (idx, comp) in rel.components().enumerate() {
                acc.push(comp.as_os_str());
                segments.push((
                    idx + 1,
                    comp.as_os_str().to_string_lossy().into_owned(),
                    acc.clone(),
                ));
            }
        }

        let measure = |label: &str, bold: bool| -> f64 {
            let tmp = make_label(label, 12.5, bold, !bold, m);
            tmp.sizeToFit();
            (tmp.frame().size.width.ceil() + 8.0).min(180.0)
        };
        let sep_w = 14.0;
        let last_idx = segments.len() - 1;
        let widths: Vec<f64> = segments
            .iter()
            .enumerate()
            .map(|(i, (_, name, _))| measure(name, i == last_idx))
            .collect();

        // Keep root and as many trailing segments as fit cleanly within `max_w`.
        let mut visible: Vec<Option<usize>> = Vec::new();
        let total_w: f64 = widths.iter().sum::<f64>() + sep_w * last_idx as f64;
        if total_w <= max_w || segments.len() <= 2 {
            visible.extend((0..segments.len()).map(Some));
        } else {
            let mut used = widths[0] + sep_w + 20.0; // root + "› …"
            let mut tail = Vec::new();
            for i in (1..segments.len()).rev() {
                let need = sep_w + widths[i];
                if !tail.is_empty() && used + need > max_w {
                    break;
                }
                used += need;
                tail.push(i);
            }
            tail.reverse();
            visible.push(Some(0));
            if tail.first().copied().unwrap_or(1) > 1 {
                visible.push(None); // ellipsis placeholder
            }
            visible.extend(tail.into_iter().map(Some));
        }

        let mut x = x0;
        for (pos, slot) in visible.into_iter().enumerate() {
            if pos > 0 {
                let sep = make_colored_label("›", 12.5, false, &NSColor::tertiaryLabelColor(), m);
                sep.setAlignment(NSTextAlignment::Center);
                sep.setFrame(rect(x, y + 3.0, sep_w, 18.0));
                body.addSubview(&sep);
                x += sep_w;
            }
            let Some(seg_idx) = slot else {
                let ell = make_colored_label("…", 12.5, false, &NSColor::tertiaryLabelColor(), m);
                ell.setAlignment(NSTextAlignment::Center);
                ell.setFrame(rect(x, y + 3.0, 18.0, 18.0));
                body.addSubview(&ell);
                x += 18.0;
                continue;
            };
            let (depth, ref label, ref full_path) = segments[seg_idx];
            let is_last = seg_idx == last_idx;
            let remaining = (x0 + max_w - x).max(40.0);
            let w = widths[seg_idx].min(remaining);
            let lbl = make_label(label, 12.5, is_last, !is_last, m);
            lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            lbl.setFrame(rect(x + 3.0, y + 3.0, (w - 6.0).max(20.0), 19.0));
            lbl.setToolTip(Some(&ns(&full_path.display().to_string())));
            body.addSubview(&lbl);
            if !is_last && !busy {
                let hit = make_transparent_hit_button(rect(x, y, w, 24.0), depth as isize, m);
                unsafe {
                    hit.setTarget(Some(self));
                    hit.setAction(Some(sel!(tidoBreadcrumb:)));
                }
                hit.setToolTip(Some(&ns(&format!(
                    "{} · {}",
                    l.t("点击跳转到此目录", "Jump to folder"),
                    full_path.display()
                ))));
                body.addSubview(&hit);
            }
            x += w;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_card_expands_with_window_height_and_intro_copy_is_distinct() {
        for mode in MODES {
            if mode == Mode::Settings {
                continue;
            }
            for lang in [Lang::Zh, Lang::En] {
                let items = intro(mode, lang);
                assert!((2..=3).contains(&items.len()));
                assert!(
                    items
                        .iter()
                        .all(|(_, _, detail, _)| *detail != hint(mode, lang))
                );
            }
        }
        assert_eq!(card_height(900.) - card_height(400.), 500.);
        assert_eq!(card_height(100.), 160.);
    }
}
