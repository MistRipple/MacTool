use super::*;
mod hero;
mod scroll;
pub(super) use scroll::ScrollList;

const SIDE: f64 = 220.;
const HEADER_H: f64 = 64.;
const HERO_TOP: f64 = HEADER_H + 16.;
const HERO_HEIGHT: f64 = 112.;
const CAPTION_Y: f64 = HERO_TOP + HERO_HEIGHT + 18.;
const CONTENT_Y: f64 = CAPTION_Y + 34.;
const OPTION_HEIGHT: f64 = 64.;
const INTRO_FOOTER_H: f64 = 40.;
const RESULTS_FOOTER: f64 = 68.;

fn card_height(available: f64, option_count: Option<usize>) -> f64 {
    match option_count {
        Some(count) => OPTION_HEIGHT * count as f64 + INTRO_FOOTER_H,
        None => (available - RESULTS_FOOTER).max(160.),
    }
}

fn snap_rect(f: CGRect) -> CGRect {
    CGRect::new(
        CGPoint::new(f.origin.x.round(), f.origin.y.round()),
        CGSize::new(f.size.width.round(), f.size.height.round()),
    )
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
) {
    let view = NSImageView::initWithFrame(NSImageView::alloc(v.mtm()), frame);
    view.setImageScaling(NSImageScaling::ScaleNone);
    if let Some(img) = sf_symbol(name, point_size, semibold) {
        view.setImage(Some(&img));
    }
    view.setContentTintColor(Some(tint));
    v.addSubview(&view);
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

fn panel(v: &NSView, f: CGRect, style: SurfaceStyle) -> Retained<TidoCardView> {
    let card = TidoCardView::new(f, style, false, v.mtm());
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
                    "检查用户资源库中可识别的第三方应用缓存",
                    "Check recognized third-party caches in your Library",
                ),
                l.t("可重建", "Rebuildable"),
            ),
            (
                "doc.text",
                l.t("旧日志与崩溃报告", "Old Logs & Crash Reports"),
                l.t(
                    "仅筛选超过 7 天的日志与诊断记录",
                    "Review diagnostic files last changed over 7 days ago",
                ),
                l.t("> 7 天", "> 7 Days"),
            ),
            (
                "shippingbox",
                l.t("安装包", "Installers"),
                l.t(
                    "查找下载目录里的 DMG 和 PKG 文件",
                    "Locate DMG and PKG files in Downloads",
                ),
                "DMG · PKG",
            ),
        ],
        Mode::Dev => vec![
            (
                "hammer",
                l.t("历史项目构建", "Project Builds"),
                "Rust · Node.js · Python · Gradle · Next.js",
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
    ) -> Retained<TidoCapsuleButton> {
        let b =
            TidoCapsuleButton::new(title, f, tone, 12., tag, self, sel!(tidoClick:), self.mtm());
        v.addSubview(&b);
        b
    }

    fn icon(&self, v: &NSView, name: &str, tip: &str, f: CGRect, tag: isize) {
        let b = make_symbol_button(name, tip, f, tag, None, self, sel!(tidoClick:), self.mtm());
        v.addSubview(&b)
    }

    fn icon_chevron(&self, v: &NSView, tip: &str, f: CGRect, tag: isize) {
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
        v.addSubview(&b)
    }

    fn side(&self, root: &NSView, h: f64, l: Lang, active: Mode, home: &Path) {
        let mtm = self.mtm();
        let f = rect(0., 0., SIDE, h);
        let bg = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), f);
        bg.setMaterial(NSVisualEffectMaterial::Sidebar);
        bg.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        bg.setState(NSVisualEffectState::FollowsWindowActiveState);
        root.addSubview(&bg);
        let v = &TidoFlippedView::new(f, mtm);
        bg.addSubview(v);

        // Compact MistRipple brand mark below traffic lights (no visual clash with Hero icon)
        picture(
            v,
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

        let mut indicators = self.ivars().indicators.borrow_mut();
        indicators.clear();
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
            symbol_in(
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

            let running = self.ivars().jobs.borrow().running(mode);
            let status = if running {
                InlineFeedbackState::Loading
            } else {
                InlineFeedbackState::Idle
            };
            let indicator = InlineFeedbackSlot::new_status_dot(
                rect(SIDE - 46., 8., 15., 15.),
                DotTone::Green,
                &status,
                mtm,
            );
            indicator.setHidden(!running);
            row.addSubview(&indicator);
            indicators.insert(mode, indicator);
            self.hit(&row, row.bounds(), idx as isize, title)
        }

        // Semantic macOS disk capacity well above Settings
        if let Some((total, free)) = platform::disk(home) {
            let used_ratio = 1. - free as f64 / total.max(1) as f64;
            let well = panel(
                v,
                rect(12., h - 116., SIDE - 24., 54.),
                SurfaceStyle::StorageWell,
            );
            digit_text(
                &well,
                &format!("{} {}", size(free), l.t("可用", "free")),
                rect(12., 10., 116., 16.),
                12.,
                true,
                false,
            );
            let total_lbl = make_mono_digit_label(&size(total), 10.5, false, true, mtm);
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
        line(v, 14., h - 52., SIDE - 28.);
    }

    pub(super) fn render(&self) {
        let m = self.mtm();
        let l = language();
        let v = self.ivars();
        self.detach_list();
        let window = &v.window;
        let f = window.frame().size;
        let h = f.height.max(620.).round();
        let w = (f.width.max(940.) - SIDE).round();
        let root = TidoFlippedView::new(rect(0., 0., w + SIDE, h), m);
        let s = self.state();
        let mode = s.mode;
        self.side(&root, h, l, mode, &s.scope.home);

        // Place body on exact integer x = SIDE so every subview & glyph stays pixel-aligned,
        // and overlay the 0.5pt hairline divider cleanly on top of the seam.
        let body = panel(&root, rect(SIDE, 0., w, h), SurfaceStyle::ContentCanvas);
        panel(&root, rect(SIDE, 0., 0.5, h), SurfaceStyle::Hairline);

        // -------------------------------------------------------------------
        // Unified 64pt Apple Page Header Bar + 0.5pt Hairline
        // -------------------------------------------------------------------
        let title = if s.review {
            l.t("核对所选项目", "Review Selection")
        } else {
            mode.title(l)
        };
        let title_lbl = make_bold_title(title, 22., m);
        title_lbl.setFrame(rect(28., 19., (w - 390.).max(180.), 28.));
        body.addSubview(&title_lbl);

        // Header trailing contextual controls
        if mode.folder() {
            let mut rx = w - 28.;
            let folder_w = if l == Lang::Zh { 118. } else { 132. };
            rx -= folder_w;
            self.action_toned(
                &body,
                l.t("选择文件夹…", "Choose Folder…"),
                rect(rx, 19., folder_w, 28.),
                22,
                CapsuleTone::SoftNeutral,
            );

            if mode == Mode::Space && s.report.is_some() {
                let seg_w = if l == Lang::Zh { 124. } else { 138. };
                rx -= seg_w + 10.;
                let seg = make_apple_segmented_tabs(
                    &[l.t("树图", "Treemap"), l.t("列表", "List")],
                    usize::from(!s.map),
                    rect(rx, 19., seg_w, 28.),
                    self,
                    sel!(tidoViewMode:),
                    m,
                );
                body.addSubview(&seg);
            }

            if mode == Mode::Large {
                let seg_w = 198.;
                rx -= seg_w + 10.;
                let sel_idx = match s.scope.minimum {
                    100_000_000 => 0,
                    500_000_000 => 1,
                    _ => 2,
                };
                let seg = make_apple_segmented_tabs(
                    &["100 MB", "500 MB", "1 GB"],
                    sel_idx,
                    rect(rx, 19., seg_w, 28.),
                    self,
                    sel!(tidoLargeMin:),
                    m,
                );
                seg.setToolTip(Some(&ns(
                    l.t("设置最小文件体积门槛", "Set minimum file size threshold")
                )));
                body.addSubview(&seg);
            }

            if s.report.as_ref().is_some_and(Report::can_go_back) {
                rx -= 36.;
                self.icon(
                    &body,
                    "arrow.left.circle",
                    l.t("返回上一级", "Back to Parent"),
                    rect(rx, 19., 30., 28.),
                    23,
                );
            }
        } else if mode == Mode::Changes && s.report.as_ref().is_some_and(|r| !r.rows.is_empty()) {
            let clear_w = if l == Lang::Zh { 104. } else { 126. };
            self.action_toned(
                &body,
                l.t("清空快照", "Clear Snapshots"),
                rect(w - 28. - clear_w, 19., clear_w, 28.),
                84,
                CapsuleTone::SoftNeutral,
            );
        } else if s.review {
            let sub = make_label(
                l.t(
                    "取消勾选即可从清单中移除，确认后移至废纸篓",
                    "Uncheck items to keep; Trash requires confirmation",
                ),
                12.,
                false,
                true,
                m,
            );
            sub.setAlignment(NSTextAlignment::Right);
            sub.setFrame(rect(w - 360., 25., 332., 18.));
            body.addSubview(&sub);
        } else {
            let sub = make_label(hint(mode, l), 12., false, true, m);
            sub.setAlignment(NSTextAlignment::Right);
            sub.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            let sub_w = (w - 220.).min(420.);
            sub.setFrame(rect(w - 28. - sub_w, 25., sub_w, 18.));
            sub.setToolTip(Some(&ns(hint(mode, l))));
            body.addSubview(&sub);
        }

        line(&body, 0., HEADER_H, w);

        // -------------------------------------------------------------------
        // Hero Banner & Pane Content
        // -------------------------------------------------------------------
        self.hero(&body, &s, l);
        if mode == Mode::Settings {
            self.settings(&body, w, h, l)
        } else {
            let scanned = s.report.is_some();
            let y = CAPTION_Y;
            let indices = s.visible(l);
            let treemap = s.mode == Mode::Space
                && s.map
                && s.report
                    .as_ref()
                    .is_some_and(|r| indices.iter().any(|&i| r.rows[i].bytes > 0));
            let sortable = !treemap && s.report.as_ref().is_some_and(|r| !r.rows.is_empty());

            let search_x = w - 222.;
            let mut right = if scanned && !s.review {
                search_x
            } else {
                w - 28.
            };
            if sortable {
                let width = if l == Lang::Zh { 134. } else { 158. };
                right -= width + 10.;
                self.sort_controls(&body, &s, l, rect(right, y - 1., width, 25.));
            }

            let caption = if !s.message.is_empty() {
                s.message.clone()
            } else if s.report.as_ref().is_some_and(|r| r.inventory_incomplete) {
                l.t(
                    "部分应用身份未知，已锁定关联数据和残留",
                    "Unknown app identities. Data and leftovers locked.",
                )
                .into()
            } else if let Some(r) = &s.report
                && r.warning
            {
                format!(
                    "{} {} · {}",
                    l.t("跳过", "Skipped"),
                    r.skipped,
                    if r.truncated {
                        l.t(
                            "已达扫描上限，结果不完整",
                            "Scan limit reached. Partial results.",
                        )
                    } else {
                        l.t(
                            "未保存快照，请检查权限或范围",
                            "Snapshot unavailable. Check permissions or scope.",
                        )
                    }
                )
            } else if mode.folder() {
                s.path().display().to_string()
            } else if mode == Mode::Changes {
                l.t("最近扫描记录", "Latest Scans").into()
            } else if s.review {
                l.t("请逐项确认路径与影响", "Review Paths & Impact").into()
            } else if scanned {
                l.t("扫描结果", "Scan Results").into()
            } else {
                l.t("扫描范围", "SCAN COVERAGE").into()
            };
            let cap = text(
                &body,
                &caption,
                rect(30., y + 3., (right - 40.).max(80.), 19.),
                12.5,
                true,
                !scanned && !s.review && s.message.is_empty(),
            );
            if s.report.as_ref().is_some_and(|r| r.warning) {
                cap.setTextColor(Some(&NSColor::systemOrangeColor()))
            }

            if scanned && !s.review {
                let search = NSSearchField::initWithFrame(
                    NSSearchField::alloc(m),
                    rect(search_x, y - 1., 194., 25.),
                );
                search
                    .setPlaceholderString(Some(&ns(l.t("搜索路径或名称", "Filter path or name"))));
                search.setToolTip(Some(&ns(l.t(
                    "输入关键词后按回车筛选",
                    "Type a keyword and press Return to filter",
                ))));
                search.setStringValue(&ns(&s.query));
                search.setSendsWholeSearchString(true);
                unsafe {
                    search.setTarget(Some(self));
                    search.setAction(Some(sel!(tidoSearch:)))
                }
                body.addSubview(&search);
            }

            let mut list_y = CONTENT_Y;
            if mode == Mode::Smart
                && !s.review
                && let Some(r) = &s.report
                && !r.rows.is_empty()
            {
                let mut labels: Vec<(String, bool)> = Vec::with_capacity(4);
                labels.push((l.t("全部", "All").to_string(), false));
                for k in [Kind::Cache, Kind::Log, Kind::Installer] {
                    let amount: u64 = r
                        .rows
                        .iter()
                        .filter(|row| row.kind == k)
                        .map(|row| row.bytes)
                        .sum();
                    let count = r.rows.iter().filter(|row| row.kind == k).count();
                    labels.push((format!("{} · {}", k.label(l), size(amount)), count == 0));
                }
                let refs: Vec<(&str, bool)> =
                    labels.iter().map(|(s, m)| (s.as_str(), *m)).collect();
                let selected_idx = match s.kind_filter {
                    None => 0,
                    Some(Kind::Cache) => 1,
                    Some(Kind::Log) => 2,
                    Some(Kind::Installer) => 3,
                    _ => 0,
                };
                let (scope_tabs, _) = make_apple_scope_tabs(
                    &refs,
                    selected_idx,
                    CGPoint::new(28., list_y),
                    w - 56.,
                    27.,
                    self,
                    sel!(tidoSmartFilter:),
                    m,
                );
                body.addSubview(&scope_tabs);
                list_y += 37.;
            } else if mode == Mode::Changes
                && !s.review
                && let Some(r) = &s.report
                && !r.rows.is_empty()
            {
                let grown_bytes: u64 = r
                    .rows
                    .iter()
                    .filter(|row| row.id != "summary" && row.delta > 0)
                    .map(|row| row.delta as u64)
                    .sum();
                let grown_cnt = r
                    .rows
                    .iter()
                    .filter(|row| row.id != "summary" && row.delta > 0)
                    .count();
                let shrunk_bytes: u64 = r
                    .rows
                    .iter()
                    .filter(|row| row.id != "summary" && row.delta < 0)
                    .map(|row| row.delta.unsigned_abs())
                    .sum();
                let shrunk_cnt = r
                    .rows
                    .iter()
                    .filter(|row| row.id != "summary" && row.delta < 0)
                    .count();
                let labels = [
                    (l.t("全部快照", "All").to_string(), false),
                    (
                        if grown_cnt > 0 {
                            format!("{} · +{}", l.t("仅看增长", "Grown"), size(grown_bytes))
                        } else {
                            format!("{} · 0", l.t("仅看增长", "Grown"))
                        },
                        grown_cnt == 0,
                    ),
                    (
                        if shrunk_cnt > 0 {
                            format!("{} · −{}", l.t("仅看减少", "Shrunk"), size(shrunk_bytes))
                        } else {
                            format!("{} · 0", l.t("仅看减少", "Shrunk"))
                        },
                        shrunk_cnt == 0,
                    ),
                ];
                let refs: Vec<(&str, bool)> =
                    labels.iter().map(|(s, m)| (s.as_str(), *m)).collect();
                let selected_idx = match s.change_filter {
                    ChangeFilter::All => 0,
                    ChangeFilter::Grown => 1,
                    ChangeFilter::Shrunk => 2,
                };
                let (scope_tabs, _) = make_apple_scope_tabs(
                    &refs,
                    selected_idx,
                    CGPoint::new(28., list_y),
                    w - 56.,
                    27.,
                    self,
                    sel!(tidoChangeFilter:),
                    m,
                );
                body.addSubview(&scope_tabs);
                list_y += 37.;
            }

            let options = (!scanned
                || (mode == Mode::Changes && s.report.as_ref().is_some_and(|r| r.rows.is_empty())))
            .then(|| intro(mode, l));
            let list_h = card_height(h - list_y, options.as_ref().map(Vec::len));
            let list = panel(
                &body,
                rect(28., list_y, w - 56., list_h),
                SurfaceStyle::ElevatedCard,
            );
            let width = w - 56.;
            if let Some(items) = options {
                let step = OPTION_HEIGHT;
                for (i, (sym, name, desc, badge)) in items.iter().enumerate() {
                    let row_top = i as f64 * step;
                    let mid = row_top + step * 0.5;
                    let icon_box = panel(
                        &list,
                        rect(18., mid - 18., 36., 36.),
                        SurfaceStyle::IconBadge,
                    );
                    symbol_in(
                        &icon_box,
                        sym,
                        icon_box.bounds(),
                        16.,
                        false,
                        &NSColor::controlAccentColor(),
                    );

                    let (pill, pill_w) = make_pill(
                        badge,
                        SurfaceStyle::Pill {
                            r: 0.5,
                            g: 0.54,
                            b: 0.60,
                            alpha: 0.12,
                        },
                        &NSColor::secondaryLabelColor(),
                        CGPoint::new(0., 0.),
                        m,
                    );
                    pill.setFrame(rect(
                        (width - 18. - pill_w).round(),
                        (mid - 10.).round(),
                        pill_w,
                        20.,
                    ));
                    list.addSubview(&pill);

                    let text_w = (width - 68. - pill_w - 28.).max(120.);
                    text(
                        &list,
                        name,
                        rect(68., mid - 19., text_w, 19.),
                        14.,
                        true,
                        false,
                    );
                    text(
                        &list,
                        desc,
                        rect(68., mid + 2., text_w, 18.),
                        12.,
                        false,
                        true,
                    );

                    if i > 0 {
                        line(&list, 68., row_top, width - 86.)
                    }
                }

                // Integrated MistRipple CardFooterInset safety strip inside the card
                let footer_y = step * items.len() as f64;
                let footer = panel(
                    &list,
                    rect(10., footer_y + 2., width - 20., INTRO_FOOTER_H - 10.),
                    SurfaceStyle::CardFooterInset,
                );
                symbol_in(
                    &footer,
                    "lock.shield",
                    rect(10., 0., 22., footer.bounds().size.height),
                    13.,
                    false,
                    &NSColor::secondaryLabelColor(),
                );
                text(
                    &footer,
                    if matches!(mode, Mode::Space | Mode::Changes | Mode::Social) {
                        l.t(
                            "仅本地分析  ·  只读统计不会修改或移动任何文件",
                            "Local analysis only  ·  Read-only, never modifies or moves files",
                        )
                    } else {
                        l.t(
                            "仅本地处理  ·  零预选，始终由你手动核对后再移至废纸篓",
                            "Local processing  ·  Zero preselection, manual review before Trash",
                        )
                    },
                    rect(34., 7., width - 66., 16.),
                    11.5,
                    false,
                    true,
                );
            } else {
                self.results(&body, &list, &s, l, indices, treemap)
            }
        }

        // Dedicated floating Toast overlay host cleanly above the 56pt BottomDock
        let toast_host = TidoFlippedView::new(rect(SIDE, h - 108., w, 46.), m);
        toast_host.setHidden(true);
        root.addSubview(&toast_host);
        v.toast_host.replace(Some(toast_host));

        drop(s);
        window.setContentView(Some(&root));
        self.refresh_rows();
        self.render_toast();
    }

    fn settings(&self, v: &NSView, w: f64, h: f64, l: Lang) {
        let mtm = self.mtm();
        let scroll_y = CAPTION_Y;
        let scroll_h = (h - scroll_y).max(200.);
        let scroll =
            NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(0., scroll_y, w, scroll_h));
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        v.addSubview(&scroll);

        let paths = ignored();
        let boxw = w - 56.;
        let row_h = 60.;
        let gen_h = 3. * row_h;
        let prot_hdr_h = 54.;
        let prot_row_h = 54.;
        let prot_body_h = if paths.is_empty() {
            58.
        } else {
            prot_row_h * paths.len() as f64
        };
        let prot_h = prot_hdr_h + prot_body_h;
        let total_doc_h = (28. + gen_h + 26. + 24. + prot_h + 52.).max(scroll_h);

        let doc = TidoFlippedView::new(rect(0., 0., w, total_doc_h), mtm);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));

        let mut cur_y = 4.;
        let sec1 = make_colored_label(
            l.t("常规偏好", "GENERAL"),
            11.,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec1.setFrame(rect(31., cur_y, boxw, 16.));
        doc.addSubview(&sec1);
        cur_y += 22.;

        let card = panel(
            &doc,
            rect(28., cur_y, boxw, gen_h),
            SurfaceStyle::ElevatedCard,
        );

        // Row 1: Language
        symbol_in(
            &card,
            "globe",
            rect(16., 18., 24., 24.),
            14.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &card,
            l.t("界面语言", "Language"),
            rect(48., 12., 240., 19.),
            14.,
            true,
            false,
        );
        text(
            &card,
            l.t(
                "即时切换中英文界面，无需重启",
                "Switches immediately without restart",
            ),
            rect(48., 33., 260., 17.),
            12.,
            false,
            true,
        );
        let lang_seg = make_apple_segmented_tabs(
            &[l.t("自动", "Auto"), "中文", "English"],
            pref("tidoLanguage") as usize,
            rect(boxw - 280., 16., 260., 28.),
            self,
            sel!(tidoLang:),
            mtm,
        );
        card.addSubview(&lang_seg);
        line(&card, 48., row_h, boxw - 68.);

        // Row 2: Appearance
        symbol_in(
            &card,
            "circle.lefthalf.filled",
            rect(16., row_h + 18., 24., 24.),
            14.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &card,
            l.t("外观模式", "Appearance"),
            rect(48., row_h + 12., 240., 19.),
            14.,
            true,
            false,
        );
        text(
            &card,
            l.t(
                "默认自动跟随 macOS 深浅色切换",
                "Follows macOS Light / Dark appearance live",
            ),
            rect(48., row_h + 33., 260., 17.),
            12.,
            false,
            true,
        );
        let theme_seg = make_apple_segmented_tabs(
            &[
                l.t("自动", "Auto"),
                l.t("浅色", "Light"),
                l.t("深色", "Dark"),
            ],
            pref("tidoTheme") as usize,
            rect(boxw - 280., row_h + 16., 260., 28.),
            self,
            sel!(tidoTheme:),
            mtm,
        );
        card.addSubview(&theme_seg);
        line(&card, 48., row_h * 2., boxw - 68.);

        // Row 3: Auto-Update
        let y3 = row_h * 2.;
        symbol_in(
            &card,
            "arrow.triangle.2.circlepath",
            rect(16., y3 + 18., 24., 24.),
            14.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &card,
            l.t("自动检查更新", "Automatic Update Checks"),
            rect(48., y3 + 12., 280., 19.),
            14.,
            true,
            false,
        );
        text(
            &card,
            l.t(
                "每天最多静默检查一次 Ed25519 签名清单（默认关闭）",
                "Checks Ed25519-signed manifest at most once daily (off by default)",
            ),
            rect(48., y3 + 33., (boxw - 250.).max(220.), 17.),
            12.,
            false,
            true,
        );
        let upd_seg = make_apple_segmented_tabs(
            &[l.t("关闭", "Off"), l.t("开启", "On")],
            usize::from(updater_ui::load_auto_check_pref()),
            rect(boxw - 168., y3 + 16., 148., 28.),
            self,
            sel!(tidoAutoUpdate:),
            mtm,
        );
        card.addSubview(&upd_seg);
        cur_y += gen_h + 22.;

        // -------------------------------------------------------------------
        // Section 2: Per-Item Protected Paths Manager
        // -------------------------------------------------------------------
        let sec2_txt = format!(
            "{}  ·  {}",
            l.t("受保护路径", "PROTECTED PATHS"),
            paths.len()
        );
        let sec2 = make_colored_label(&sec2_txt, 11., true, &NSColor::secondaryLabelColor(), mtm);
        sec2.setFrame(rect(31., cur_y, boxw, 16.));
        doc.addSubview(&sec2);
        cur_y += 22.;

        let prot_card = panel(
            &doc,
            rect(28., cur_y, boxw, prot_h),
            SurfaceStyle::ElevatedCard,
        );
        symbol_in(
            &prot_card,
            "shield.lefthalf.filled",
            rect(16., 15., 24., 24.),
            14.,
            false,
            &NSColor::controlAccentColor(),
        );
        text(
            &prot_card,
            l.t("扫描自动跳过列表", "Excluded From All Scans"),
            rect(48., 9., 260., 19.),
            13.,
            true,
            false,
        );
        text(
            &prot_card,
            l.t(
                "支持单独移除或添加任意文件与目录",
                "Add or remove individual files and folders anytime",
            ),
            rect(48., 29., (boxw - 290.).max(200.), 16.),
            12.,
            false,
            true,
        );

        let mut btn_rx = boxw - 18.;
        if !paths.is_empty() {
            let clr_w = if l == Lang::Zh { 86. } else { 90. };
            btn_rx -= clr_w;
            self.action_toned(
                &prot_card,
                l.t("全部清空", "Clear All"),
                rect(btn_rx, 13., clr_w, 28.),
                30,
                CapsuleTone::SoftNeutral,
            );
            btn_rx -= 8.;
        }
        let add_w = if l == Lang::Zh { 104. } else { 114. };
        btn_rx -= add_w;
        let add_btn = TidoCapsuleButton::new(
            l.t("添加路径…", "Add Path…"),
            rect(btn_rx, 13., add_w, 28.),
            CapsuleTone::SoftAccent,
            12.,
            0,
            self,
            sel!(tidoAddProtected:),
            mtm,
        );
        prot_card.addSubview(&add_btn);
        line(&prot_card, 0., prot_hdr_h, boxw);

        if paths.is_empty() {
            text(
                &prot_card,
                l.t(
                    "当前尚未添加受保护路径 · 可点击右上角「添加路径…」，或在扫描结果中点击盾牌图标保护重要目录",
                    "No protected paths yet · Click \"Add Path…\" above or click the shield icon on any scan result",
                ),
                rect(20., prot_hdr_h + 20., boxw - 40., 18.),
                12.,
                false,
                true,
            )
            .setAlignment(NSTextAlignment::Center);
        } else {
            for (idx, p) in paths.iter().enumerate() {
                let ry = prot_hdr_h + idx as f64 * prot_row_h;
                let row = TidoInteractiveRow::new(
                    rect(4., ry + 1., boxw - 8., prot_row_h - 2.),
                    false,
                    7.0,
                    false,
                    mtm,
                );
                prot_card.addSubview(&row);
                let rw = row.bounds().size.width;
                if idx > 0 {
                    line(&row, 12., 0., rw - 24.);
                }
                let exists = p.exists();
                let (sym, tint) = if !exists {
                    ("exclamationmark.triangle", NSColor::systemOrangeColor())
                } else if p.is_dir() {
                    ("folder.fill", NSColor::controlAccentColor())
                } else {
                    ("doc", NSColor::secondaryLabelColor())
                };
                symbol_in(&row, sym, rect(12., 14., 24., 24.), 14., false, &tint);

                let name = p
                    .file_name()
                    .unwrap_or(p.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                let title = if exists {
                    name
                } else {
                    format!("{name}  ({})", l.t("路径不存在", "Missing"))
                };
                text(
                    &row,
                    &title,
                    rect(44., 8., (rw - 134.).max(120.), 18.),
                    13.,
                    true,
                    false,
                );
                text(
                    &row,
                    &p.display().to_string(),
                    rect(44., 28., (rw - 134.).max(120.), 17.),
                    12.,
                    false,
                    true,
                );

                let reveal_btn = make_symbol_button(
                    "folder",
                    l.t("在访达中显示", "Show in Finder"),
                    rect(rw - 72., 13., 28., 26.),
                    idx as isize,
                    None,
                    self,
                    sel!(tidoRevealProtected:),
                    mtm,
                );
                row.addSubview(&reveal_btn);

                let remove_tint = NSColor::secondaryLabelColor();
                let remove_btn = make_symbol_button(
                    "xmark.circle",
                    l.t("移除此条保护", "Remove protection"),
                    rect(rw - 40., 13., 28., 26.),
                    idx as isize,
                    Some(&remove_tint),
                    self,
                    sel!(tidoRemoveProtected:),
                    mtm,
                );
                row.addSubview(&remove_btn);
            }
        }
        cur_y += prot_h + 14.;

        // Local snapshot & privacy note
        symbol_in(
            &doc,
            "clock.arrow.circlepath",
            rect(28., cur_y - 2., 22., 22.),
            13.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &doc,
            l.t(
                "快照仅在本机保存最近 24 个范围的路径与体积（~/Library/Application Support/Tido/usage.json），绝不上传任何文件信息。",
                "Snapshots store only local paths and sizes for up to 24 scopes on this Mac. Zero telemetry.",
            ),
            rect(54., cur_y, w - 82., 18.),
            12.,
            false,
            true,
        );
    }
}

impl Controller {
    fn sort_controls(&self, body: &NSView, s: &State, l: Lang, frame: CGRect) {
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

    fn results(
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

impl Controller {
    // Bisect the longer edge at the closest cumulative byte boundary.
    fn tile(&self, list: &NSView, f: CGRect, parts: &[(usize, u64)], report: &Report, l: Lang) {
        let w = f.size.width;
        let h = f.size.height;
        if parts.is_empty() || w < 5. || h < 5. {
            return;
        }
        if parts.len() > 1 {
            let sum = parts.iter().map(|p| p.1 as f64).sum::<f64>();
            let (mut split, mut acc) = (1, parts[0].1 as f64);
            while split < parts.len() - 1 && (acc + parts[split].1 as f64 * 0.5) < sum * 0.5 {
                acc += parts[split].1 as f64;
                split += 1;
            }
            let (mut a, mut b) = (f, f);
            if w >= h {
                a.size.width = w * acc / sum;
                b.origin.x += a.size.width;
                b.size.width -= a.size.width
            } else {
                a.size.height = h * acc / sum;
                b.origin.y += a.size.height;
                b.size.height -= a.size.height
            }
            self.tile(list, a, &parts[..split], report, l);
            self.tile(list, b, &parts[split..], report, l);
            return;
        }
        let (index, bytes) = parts[0];
        let (name, tag) = if let Some(row) = report.rows.get(index) {
            (
                row.name(),
                100 + 10 * index as isize + if row.kind == Kind::Folder { 2 } else { 1 },
            )
        } else {
            (l.t("其他", "Others").to_owned(), 32)
        };
        let (r, g, b) = [
            (0.06, 0.54, 0.96),
            (0.10, 0.72, 0.58),
            (0.48, 0.42, 0.96),
            (0.18, 0.68, 0.88),
            (0.96, 0.58, 0.20),
            (0.90, 0.40, 0.54),
        ][index % 6];
        let cell = panel(
            list,
            rect(f.origin.x + 2.5, f.origin.y + 2.5, w - 5., h - 5.),
            SurfaceStyle::TreemapTile { r, g, b },
        );
        if w > 64. && h > 32. {
            let y = if h > 64. { h / 2. - 22. } else { h / 2. - 11. };
            text(
                &cell,
                &name,
                rect(8., y, w - 21., 20.),
                if w > 160. { 14.5 } else { 12. },
                true,
                false,
            )
            .setAlignment(NSTextAlignment::Center);
            if h > 64. {
                digit_text(
                    &cell,
                    &size(bytes),
                    rect(8., y + 22., w - 21., 17.),
                    11.5,
                    false,
                    true,
                )
                .setAlignment(NSTextAlignment::Center);
            }
        }
        self.hit(
            &cell,
            cell.bounds(),
            tag,
            &format!("{name} · {}", size(bytes)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_results_expand_with_window_height() {
        for mode in MODES {
            if mode == Mode::Settings {
                continue;
            }
            for lang in [Lang::Zh, Lang::En] {
                assert!(
                    intro(mode, lang)
                        .iter()
                        .all(|(_, _, detail, _)| *detail != hint(mode, lang))
                );
            }
            let options = Some(intro(mode, Lang::Zh).len());
            let available = 620. - CONTENT_Y;
            let compact = card_height(available, options);
            assert_eq!(compact, card_height(available + 600., options));
            assert!(compact + 39. <= available);
        }
        assert_eq!(card_height(900., None) - card_height(400., None), 500.);
    }
}
