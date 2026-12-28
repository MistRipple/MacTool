use super::*;

impl Controller {
    pub(super) fn settings(&self, v: &NSView, w: f64, h: f64, l: Lang) {
        let mtm = self.mtm();
        let vars = self.ivars();
        let scroll_y = 0.;
        let scroll_h = (h - scroll_y).max(200.);
        let scroll =
            NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(0., scroll_y, w, scroll_h));
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        v.addSubview(&scroll);

        let paths = ignored();
        let probes = vars.protected_probes.borrow().clone();
        let boxw = (w - PAGE_PAD_X * 2.).clamp(320., 820.);
        let x0 = ((w - boxw) * 0.5).round();
        let about_h = 76.;
        let row_h = 60.;
        let mb_on = menu_bar_enabled();
        let row5_h = if mb_on { 146. } else { 0. };
        let gen_h = 4. * row_h + row5_h;
        let prot_hdr_h = 54.;
        let prot_row_h = 54.;
        let prot_body_h = if paths.is_empty() {
            58.
        } else {
            prot_row_h * paths.len() as f64
        };
        let prot_h = prot_hdr_h + prot_body_h;
        let total_doc_h =
            (18. + about_h + 22. + 22. + gen_h + 22. + 22. + prot_h + 52.).max(scroll_h);

        let doc = MistFlippedView::new(rect(0., 0., w, total_doc_h), mtm);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));
        let clip = scroll.contentView();
        let saved_y = vars
            .settings_scroll_y
            .get()
            .clamp(0., (total_doc_h - scroll_h).max(0.));
        doc.scrollPoint(CGPoint::new(0., saved_y));
        vars.body.borrow_mut().settings_clip = Some(clip);

        // -------------------------------------------------------------------
        // Compact macOS Settings About & Updates Card (same visual language)
        // -------------------------------------------------------------------
        let mut cur_y = 14.;
        let about = panel(
            &doc,
            rect(x0, cur_y, boxw, about_h),
            SurfaceStyle::ElevatedCard,
        );
        let app_title = make_bold_title("Tido", 16., mtm);
        app_title.sizeToFit();
        let atw = app_title.frame().size.width.ceil();
        app_title.setFrame(rect(20., 16., atw + 4., 21.));
        about.addSubview(&app_title);

        let (ver_pill, _) = make_pill(
            concat!("v", env!("CARGO_PKG_VERSION")),
            SurfaceStyle::Pill {
                r: 0.5,
                g: 0.54,
                b: 0.60,
                alpha: 0.13,
            },
            &NSColor::secondaryLabelColor(),
            CGPoint::new(20. + atw + 10., 17.),
            mtm,
        );
        about.addSubview(&ver_pill);

        let upd_w = if l == Lang::Zh { 104. } else { 118. };
        let rel_w = if l == Lang::Zh { 84. } else { 88. };
        let upd_x = boxw - 18. - upd_w;
        let rel_x = upd_x - 8. - rel_w;

        text(
            &about,
            l.t(
                "纯 Rust + AppKit 原生磁盘分析、清理与低资源状态栏看护",
                "Pure-Rust native Mac disk analyzer, cleaner & menu bar monitor",
            ),
            rect(20., 41., (rel_x - 32.).max(220.), 17.),
            12.,
            false,
            true,
        );

        let rel_btn = MistCapsuleButton::new(
            l.t("发布页面", "Releases"),
            rect(rel_x, 23., rel_w, 30.),
            CapsuleTone::SoftNeutral,
            12.,
            TAG_RELEASES,
            self,
            sel!(tidoClick:),
            mtm,
        );
        about.addSubview(&rel_btn);

        let feedback = if updater_ui::busy() {
            InlineFeedbackState::Loading
        } else {
            InlineFeedbackState::Idle
        };
        let slot = InlineFeedbackSlot::new_capsule(
            l.t("检查更新", "Check Updates"),
            rect(upd_x, 23., upd_w, 30.),
            CapsuleTone::PrimaryAccent,
            12.,
            TAG_CHECK_UPDATES,
            true,
            &feedback,
            self,
            sel!(tidoClick:),
            mtm,
        );
        about.addSubview(&slot);
        vars.body.borrow_mut().update_slot = Some(slot);
        cur_y += about_h + 22.;

        let sec1 = make_colored_label(
            l.t("常规偏好", "GENERAL"),
            11.,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec1.setFrame(rect(x0 + 3., cur_y, boxw, 16.));
        doc.addSubview(&sec1);
        cur_y += 22.;

        let card = panel(
            &doc,
            rect(x0, cur_y, boxw, gen_h),
            SurfaceStyle::ElevatedCard,
        );

        // Row 1: Language
        make_glass_icon_well(
            &card,
            rect(14., 16., 28., 28.),
            "globe",
            13.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &card,
            l.t("界面语言", "Language"),
            rect(52., 12., 240., 19.),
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
            rect(52., 33., 260., 17.),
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
        line(&card, 52., row_h, boxw - 72.);

        // Row 2: Appearance
        make_glass_icon_well(
            &card,
            rect(14., row_h + 16., 28., 28.),
            "circle.lefthalf.filled",
            13.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &card,
            l.t("外观模式", "Appearance"),
            rect(52., row_h + 12., 240., 19.),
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
            rect(52., row_h + 33., 260., 17.),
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
        line(&card, 52., row_h * 2., boxw - 72.);

        // Row 3: Auto-Update
        let y3 = row_h * 2.;
        make_glass_icon_well(
            &card,
            rect(14., y3 + 16., 28., 28.),
            "arrow.triangle.2.circlepath",
            13.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &card,
            l.t("自动检查更新", "Automatic Update Checks"),
            rect(52., y3 + 12., 280., 19.),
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
            rect(52., y3 + 33., (boxw - 254.).max(220.), 17.),
            12.,
            false,
            true,
        );
        let upd_seg = make_apple_segmented_tabs(
            &[l.t("关闭", "Off"), l.t("开启", "On")],
            usize::from(mistkit::preferences::load_auto_check_pref()),
            rect(boxw - 168., y3 + 16., 148., 28.),
            self,
            sel!(tidoAutoUpdate:),
            mtm,
        );
        card.addSubview(&upd_seg);
        line(&card, 52., row_h * 3., boxw - 72.);

        // Row 4: Menu Bar Residency
        let y4 = row_h * 3.;
        make_glass_icon_well(
            &card,
            rect(14., y4 + 16., 28., 28.),
            "menubar.rectangle",
            13.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &card,
            l.t("状态栏常驻", "Menu Bar Residency"),
            rect(52., y4 + 12., 280., 19.),
            14.,
            true,
            false,
        );
        text(
            &card,
            l.t(
                "关闭主窗口后保留顶部菜单栏看护，并释放界面内存",
                "Keep menu bar monitor active after closing the main window",
            ),
            rect(52., y4 + 33., (boxw - 254.).max(220.), 17.),
            12.,
            false,
            true,
        );
        let mb_seg = make_apple_segmented_tabs(
            &[l.t("关闭", "Off"), l.t("开启", "On")],
            usize::from(mb_on),
            rect(boxw - 168., y4 + 16., 148., 28.),
            self,
            sel!(tidoMenuBarEnabled:),
            mtm,
        );
        card.addSubview(&mb_seg);

        if mb_on {
            line(&card, 52., row_h * 4., boxw - 72.);

            // Row 5: Independent Menu Bar Metric Toggles + Live Fixed-Width WYSIWYG Preview
            let y5 = row_h * 4.;
            make_glass_icon_well(
                &card,
                rect(14., y5 + 16., 28., 28.),
                "gauge.with.dots.needle.33percent",
                13.,
                false,
                &NSColor::secondaryLabelColor(),
            );
            text(
                &card,
                l.t("状态栏展示属性", "Menu Bar Metrics"),
                rect(52., y5 + 11., 240., 19.),
                14.,
                true,
                false,
            );
            let active_metrics = menu_bar_metrics();
            let has_bat = self.ivars().has_battery.get();
            let show_icon = menu_bar_show_icon();
            let specs_empty = telemetry::menu_bar_slot_specs(active_metrics, has_bat).is_empty();
            let effective_icon = telemetry::menu_bar_shows_icon(active_metrics, has_bat, show_icon);
            let fixed_w = telemetry::menu_bar_strip_width(active_metrics, has_bat, show_icon);
            let effective_all = if has_bat {
                telemetry::MenuBarMetrics::ALL_MASK
            } else {
                telemetry::MenuBarMetrics::ALL_MASK & !telemetry::MenuBarMetrics::BATTERY
            };
            let compact_mask = telemetry::MenuBarMetrics::CPU
                | telemetry::MenuBarMetrics::MEM
                | telemetry::MenuBarMetrics::DISK;
            let effective_raw = if has_bat {
                active_metrics.raw()
            } else {
                active_metrics.raw() & !telemetry::MenuBarMetrics::BATTERY
            };
            let preset_sel = if effective_raw == telemetry::MenuBarMetrics::NONE {
                0
            } else if effective_raw == compact_mask {
                1
            } else if effective_raw == effective_all {
                2
            } else {
                usize::MAX
            };
            let preset_w = if l == Lang::Zh { 184. } else { 196. };
            let preset_seg = make_apple_segmented_tabs(
                &[
                    l.t("仅图标", "Icon"),
                    l.t("精简", "Compact"),
                    l.t("全部", "All"),
                ],
                preset_sel,
                rect(boxw - 20. - preset_w, y5 + 14., preset_w, 26.),
                self,
                sel!(tidoMenuBarPreset:),
                mtm,
            );
            card.addSubview(&preset_seg);

            let cadence_txt = if active_metrics.is_empty() {
                l.t(
                    "仅显示图标 · 后台零唤醒，不占菜单栏空间",
                    "Icon only · zero background wakeups",
                )
            } else if !active_metrics.needs_live_tick() {
                l.t(
                    "低功耗模式 · 每分钟刷新磁盘余量，宽度锁定不跳动",
                    "Low power · refreshes disk every minute, fixed width",
                )
            } else if active_metrics.needs_fast_tick() {
                l.t(
                    "实时流量模式 · 每 2.5 秒刷新，宽度锁定不跳动",
                    "Live network · refreshes every 2.5s, fixed width",
                )
            } else {
                l.t(
                    "轻量实时模式 · 每 4 秒刷新，宽度锁定不跳动",
                    "Light live mode · refreshes every 4s, fixed width",
                )
            };
            text(
                &card,
                cadence_txt,
                rect(52., y5 + 32., (boxw - 20. - preset_w - 64.).max(220.), 16.),
                11.5,
                false,
                true,
            );

            let mut preview_sample = self.ivars().last_mb_sample.borrow().clone();
            if preview_sample.disk_free_bytes.is_none() {
                preview_sample.disk_free_bytes =
                    self.ivars().disk_space.borrow().map(|d| d.available);
            }

            // Simulated macOS menu bar track hosting the exact shared MenuBarStripView widget
            let bar_w = (boxw - 72.).max(260.);
            let bar_bg = GlassModuleView::new(
                rect(52., y5 + 56., bar_w, 38.),
                10.0,
                ModuleTone::Track,
                mtm,
            );
            card.addSubview(&bar_bg);

            let cap_w = (fixed_w + 8.).min(bar_w - 12.);
            let cap_x = 6.;
            let strip_cap =
                GlassModuleView::new(rect(cap_x, 5., cap_w, 28.), 7.0, ModuleTone::Tile, mtm);
            bar_bg.addSubview(&strip_cap);

            let strip = crate::ui::menubar::MenuBarStripView::new(
                active_metrics,
                has_bat,
                show_icon,
                24.0,
                mtm,
            );
            strip.setFrame(rect(((cap_w - fixed_w) * 0.5).max(0.), 2., fixed_w, 24.));
            strip.update_values(&preview_sample);
            strip_cap.addSubview(&strip);
            vars.body.borrow_mut().menubar_preview = Some(strip);

            let right_x = cap_x + cap_w + 14.;
            let right_w = bar_w - 12. - right_x;
            if right_w >= 64. {
                let is_wide = fixed_w > 220.0;
                let cap_txt = if is_wide {
                    l.t("较宽 · 刘海屏可能被遮挡", "Wide · may hide behind notch")
                } else {
                    l.t("菜单栏实时预览", "Live Preview")
                };
                let cap_color = if is_wide {
                    NSColor::systemOrangeColor()
                } else {
                    NSColor::tertiaryLabelColor()
                };
                let preview_cap = make_colored_label(cap_txt, 11., false, &cap_color, mtm);
                preview_cap.setAlignment(NSTextAlignment::Right);
                preview_cap.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                preview_cap.setFrame(rect(right_x, 11., right_w, 16.));
                bar_bg.addSubview(&preview_cap);
            }

            let mut mx = 52.;
            let icon_title = if effective_icon {
                format!("✓ {}", l.t("图标", "Icon"))
            } else {
                l.t("图标", "Icon").to_owned()
            };
            let icon_btn = MistCapsuleButton::new(
                &icon_title,
                rect(mx, y5 + 104., 62., 26.),
                if effective_icon {
                    CapsuleTone::SoftAccent
                } else {
                    CapsuleTone::SoftNeutral
                },
                11.5,
                TAG_MENUBAR_SHOW_ICON,
                self,
                sel!(tidoClick:),
                mtm,
            );
            icon_btn.set_enabled(!specs_empty);
            if specs_empty {
                icon_btn.setToolTip(Some(&ns(l.t(
                    "未开启任何数据时需保留首位图标作为点击入口",
                    "Leading icon stays visible when all metrics are hidden",
                ))));
            }
            card.addSubview(&icon_btn);
            mx += 62. + 7.;

            for (idx, &(bit, zh, en)) in telemetry::MenuBarMetrics::ITEMS.iter().enumerate() {
                if bit == telemetry::MenuBarMetrics::BATTERY && !has_bat {
                    continue;
                }
                let on = active_metrics.has(bit);
                let base_label = l.t(zh, en);
                let title = if on {
                    format!("✓ {base_label}")
                } else {
                    base_label.to_owned()
                };
                let pw = match bit {
                    telemetry::MenuBarMetrics::CPU | telemetry::MenuBarMetrics::GPU => 62.,
                    telemetry::MenuBarMetrics::MEM => 64.,
                    telemetry::MenuBarMetrics::NET | telemetry::MenuBarMetrics::DISK => 64.,
                    telemetry::MenuBarMetrics::BATTERY => 86.,
                    telemetry::MenuBarMetrics::TEMP => 64.,
                    _ => 64.,
                };
                let btn = MistCapsuleButton::new(
                    &title,
                    rect(mx, y5 + 104., pw, 26.),
                    if on {
                        CapsuleTone::SoftAccent
                    } else {
                        CapsuleTone::SoftNeutral
                    },
                    11.5,
                    TAG_MENUBAR_METRIC_BASE + idx as isize,
                    self,
                    sel!(tidoClick:),
                    mtm,
                );
                card.addSubview(&btn);
                mx += pw + 7.;
            }
        }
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
        sec2.setFrame(rect(x0 + 3., cur_y, boxw, 16.));
        doc.addSubview(&sec2);
        cur_y += 22.;

        let prot_card = panel(
            &doc,
            rect(x0, cur_y, boxw, prot_h),
            SurfaceStyle::ElevatedCard,
        );
        make_glass_icon_well(
            &prot_card,
            rect(14., 13., 28., 28.),
            "shield.lefthalf.filled",
            13.,
            false,
            &NSColor::controlAccentColor(),
        );
        text(
            &prot_card,
            l.t("扫描自动跳过列表", "Excluded From All Scans"),
            rect(52., 9., 260., 19.),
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
            rect(52., 29., (boxw - 294.).max(200.), 16.),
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
                TAG_CLEAR_PROTECTED,
                CapsuleTone::SoftNeutral,
            );
            btn_rx -= 8.;
        }
        let add_w = if l == Lang::Zh { 104. } else { 114. };
        btn_rx -= add_w;
        let add_btn = MistCapsuleButton::new(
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
                let probe = probes.get(p).copied();
                let missing = probe == Some(PathProbe::Missing);
                let (sym, tint) = match probe {
                    Some(PathProbe::Missing) => {
                        ("exclamationmark.triangle", NSColor::systemOrangeColor())
                    }
                    Some(PathProbe::Dir) => ("folder.fill", NSColor::controlAccentColor()),
                    Some(PathProbe::File) => ("doc", NSColor::secondaryLabelColor()),
                    None => ("shield", NSColor::secondaryLabelColor()),
                };
                symbol_in(&row, sym, rect(12., 14., 24., 24.), 14., false, &tint);

                let name = p
                    .file_name()
                    .unwrap_or(p.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                let title = if missing {
                    format!("{name}  ({})", l.t("路径不存在", "Missing"))
                } else {
                    name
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

        // Local history files are independent and can be cleared separately.
        symbol_in(
            &doc,
            "clock.arrow.circlepath",
            rect(x0, cur_y - 2., 22., 22.),
            13.,
            false,
            &NSColor::secondaryLabelColor(),
        );
        text(
            &doc,
            l.t(
                "快照（usage.json）和操作记录（operations.json）仅保存在本机，可在「空间变化」中分别清空。",
                "Snapshots (usage.json) and activity (operations.json) stay on this Mac. Clear each separately in Changes.",
            ),
            rect(x0 + 26., cur_y, (boxw - 26.).max(200.), 18.),
            12.,
            false,
            true,
        );
    }
}
