use super::*;

impl ZipoWindowController {
    pub(super) fn build_welcome_ui(&self, rect: CGRect, mtm: MainThreadMarker) {
        let lang = current_lang();
        let w = rect.size.width;
        let h = rect.size.height;
        let (ver, _, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));

        let root = ZipoCardView::new(rect, SurfaceStyle::Canvas, mtm);

        // Top subtle titlebar header (y: 0..42, clears macOS traffic lights cleanly)
        let app_title = make_label(
            "Zipo",
            CGRect::new(
                CGPoint::new((w - 120.0) * 0.5, 11.0),
                CGSize::new(120.0, 20.0),
            ),
            &NSFont::systemFontOfSize_weight(13.5, 0.4),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Center,
            mtm,
        );
        let gear_btn = make_icon_button(
            "gearshape",
            lang.pick("偏好设置 (⌘,)", "Settings (⌘,)"),
            CGRect::new(CGPoint::new(w - 42.0, 8.0), CGSize::new(28.0, 26.0)),
            self,
            objc2::sel!(zipoOpenSettingsBtn:),
            mtm,
        );
        root.addSubview(&app_title);
        root.addSubview(&gear_btn);

        // Main Elevated Drop Card (fills balanced center area with crisp margin)
        let card_x = 24.0;
        let card_y = 44.0;
        let card_w = w - 48.0;
        let card_h = (h - 44.0 - 44.0).max(300.0);
        let drop_card_rect = CGRect::new(CGPoint::new(card_x, card_y), CGSize::new(card_w, card_h));
        let drop_card = ZipoCardView::new(
            drop_card_rect,
            SurfaceStyle::DropHighlight { active: false },
            mtm,
        );

        let cx = card_w * 0.5;
        let content_top = ((card_h - 270.0) * 0.5).max(26.0);

        // 84x84 Liquid Glass Zipo App Icon (or merged 52pt SF Symbol fallback)
        let hero_icon = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(
                CGPoint::new(cx - 42.0, content_top),
                CGSize::new(84.0, 84.0),
            ),
        );
        hero_icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(app_icon) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            hero_icon.setImage(Some(&app_icon));
        } else if let Some(img) = sf_symbol(
            "archivebox.fill",
            52.0,
            0.2,
            Some(&NSColor::controlAccentColor()),
        ) {
            hero_icon.setImage(Some(&img));
        }

        let title = make_label(
            lang.pick(
                "拖入压缩包预览，或拖入文件开始压缩",
                "Drop Archives to Preview, or Files to Compress",
            ),
            CGRect::new(
                CGPoint::new(28.0, content_top + 98.0),
                CGSize::new(card_w - 56.0, 26.0),
            ),
            &NSFont::systemFontOfSize_weight(18.0, 0.5),
            &NSColor::labelColor(),
            NSTextAlignment::Center,
            mtm,
        );
        let subtitle = make_label(
            lang.pick(
                "不解压直接浏览内容 · 智能防套娃解压 · 自动修复 Windows 中文乱码",
                "Preview without extracting · Smart extract · Automatic Windows GBK filename repair",
            ),
            CGRect::new(CGPoint::new(28.0, content_top + 128.0), CGSize::new(card_w - 56.0, 20.0)),
            &NSFont::systemFontOfSize(12.5),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Center,
            mtm,
        );

        // 4 Clean Format Capability Chips
        let chips: [(&str, f64); 4] = [
            ("ZIP · AES-256", 104.0),
            (lang.pick("7z · 隐藏文件名", "7z · Hidden Names"), 118.0),
            ("TAR.GZ / ZST / XZ", 128.0),
            (lang.pick("RAR 只读预览", "RAR Read-Only"), 102.0),
        ];
        let chip_gap = 8.0;
        let total_chips_w: f64 =
            chips.iter().map(|(_, cw)| *cw).sum::<f64>() + chip_gap * ((chips.len() - 1) as f64);
        let mut chip_x = cx - total_chips_w * 0.5;
        let chip_y = content_top + 162.0;
        for (label, cw) in chips {
            let chip = ZipoCardView::new(
                CGRect::new(CGPoint::new(chip_x, chip_y), CGSize::new(cw, 24.0)),
                SurfaceStyle::TagChip,
                mtm,
            );
            let chip_lbl = make_label(
                label,
                CGRect::new(CGPoint::new(4.0, 4.0), CGSize::new(cw - 8.0, 16.0)),
                &NSFont::systemFontOfSize_weight(11.0, 0.2),
                &NSColor::secondaryLabelColor(),
                NSTextAlignment::Center,
                mtm,
            );
            chip.addSubview(&chip_lbl);
            drop_card.addSubview(&chip);
            chip_x += cw + chip_gap;
        }

        // 2 Balanced Core Action Buttons (clear primary + secondary hierarchy)
        let btn_w = 152.0;
        let btn_gap = 14.0;
        let btn_y = content_top + 210.0;
        let open_btn = make_toolbar_button(
            lang.pick("打开压缩包…", "Open Archive…"),
            "folder",
            lang.pick(
                "选择压缩包进行预览或解压 (⌘O)",
                "Open an archive to preview or extract (⌘O)",
            ),
            CGRect::new(
                CGPoint::new(cx - btn_w - btn_gap * 0.5, btn_y),
                CGSize::new(btn_w, 34.0),
            ),
            self,
            objc2::sel!(zipoOpenArchiveBtn:),
            true,
            mtm,
        );
        let compress_btn = make_toolbar_button(
            lang.pick("新建加密压缩…", "New Archive…"),
            "lock.doc",
            lang.pick(
                "选择文件或文件夹创建加密压缩包 (⌘N)",
                "Compress files with AES-256 encryption (⌘N)",
            ),
            CGRect::new(
                CGPoint::new(cx + btn_gap * 0.5, btn_y),
                CGSize::new(btn_w, 34.0),
            ),
            self,
            objc2::sel!(zipoNewCompressBtn:),
            false,
            mtm,
        );

        drop_card.addSubview(&hero_icon);
        drop_card.addSubview(&title);
        drop_card.addSubview(&subtitle);
        drop_card.addSubview(&open_btn);
        drop_card.addSubview(&compress_btn);
        root.addSubview(&drop_card);

        // Bottom Footer Bar (anchored cleanly to bottom edge — zero white gap!)
        let ext_enabled = self.ivars().ext_enabled.get().unwrap_or(true);
        let dot = ZipoCardView::new(
            CGRect::new(CGPoint::new(28.0, h - 24.0), CGSize::new(8.0, 8.0)),
            SurfaceStyle::StatusDot {
                active: ext_enabled,
            },
            mtm,
        );
        let ext_btn = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(42.0, h - 29.0), CGSize::new(w - 140.0, 18.0)),
        );
        ext_btn.setBordered(false);
        ext_btn.setAlignment(NSTextAlignment::Left);
        ext_btn.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        ext_btn.setTitle(&NSString::from_str(if ext_enabled {
            lang.pick(
                "访达右键扩展已启用 · 右键文件即可一键压缩或智能解压",
                "Finder Extension Active · Right-click any file to compress or smart extract",
            )
        } else {
            lang.pick(
                "访达右键扩展未启用 · 点击此处前往一键启用 →",
                "Finder Extension Inactive · Click here to enable →",
            )
        }));
        unsafe {
            ext_btn.setTarget(Some(self));
            ext_btn.setAction(Some(objc2::sel!(zipoOpenFinderTabBtn:)));
        }

        let ver_lbl = make_label(
            &format!("v{ver}"),
            CGRect::new(CGPoint::new(w - 92.0, h - 28.0), CGSize::new(66.0, 16.0)),
            &NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Right,
            mtm,
        );

        root.addSubview(&dot);
        root.addSubview(&ext_btn);
        root.addSubview(&ver_lbl);

        let drop_overlay = ZipoDropView::new(
            rect,
            Some(drop_card),
            |paths| {
                if let Some(mtm2) = MainThreadMarker::new() {
                    handle_dropped_paths(paths, mtm2);
                }
            },
            mtm,
        );
        drop_overlay.addSubview(&root);

        *self.ivars().search_field.borrow_mut() = None;
        *self.ivars().status_slot.borrow_mut() = None;
        *self.ivars().status_label.borrow_mut() = None;
        self.ivars().row_controls.borrow_mut().clear();
        *self.ivars().select_all_chk.borrow_mut() = None;
        *self.ivars().extract_sel_btn.borrow_mut() = None;

        self.ivars().window.setContentView(Some(&drop_overlay));
    }
}
