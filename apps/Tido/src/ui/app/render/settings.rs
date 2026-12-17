use super::*;

impl Controller {
    pub(super) fn settings(&self, v: &NSView, w: f64, h: f64, l: Lang) {
        let mtm = self.mtm();
        let vars = self.ivars();
        let scroll_y = HEADER_H;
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
        let boxw = w - 56.;
        let about_h = 76.;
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
        let mut cur_y = 18.;
        let about = panel(
            &doc,
            rect(28., cur_y, boxw, about_h),
            SurfaceStyle::ElevatedCard,
        );
        picture(
            &about,
            NSApplication::sharedApplication(mtm).applicationIconImage(),
            rect(16., 16., 44., 44.),
            None,
        );
        let app_title = make_bold_title("Tido", 16., mtm);
        app_title.sizeToFit();
        let atw = app_title.frame().size.width.ceil();
        app_title.setFrame(rect(72., 16., atw + 4., 21.));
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
            CGPoint::new(72. + atw + 10., 17.),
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
                "纯 Rust + AppKit 原生磁盘分析与清理工具 · 零后台常驻",
                "Pure-Rust native macOS disk analysis & cleanup · Zero daemon",
            ),
            rect(72., 41., (rel_x - 84.).max(180.), 17.),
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
            usize::from(mistkit::preferences::load_auto_check_pref()),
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
