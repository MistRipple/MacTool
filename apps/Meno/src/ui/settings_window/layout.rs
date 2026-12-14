use super::*;

impl MenoSettingsController {
    pub fn new(mtm: MainThreadMarker) -> Option<Retained<Self>> {
        let path = config_file_path();
        let config = loop {
            match load_settings_config(&path) {
                Ok(config) => break config,
                Err(error) => {
                    let lang = current_lang();
                    let alert = NSAlert::new(mtm);
                    alert.setAlertStyle(NSAlertStyle::Warning);
                    alert.setMessageText(&NSString::from_str(
                        lang.pick("无法打开 Meno 设置", "Unable to Open Meno Settings"),
                    ));
                    let body = match lang {
                        Lang::Zh => format!(
                            "{error}\n\n配置位置：{}\n请检查文件内容和访问权限后重试。如需重新初始化，请先将原配置移到其他位置。",
                            path.display()
                        ),
                        Lang::En => format!(
                            "{error}\n\nConfig path: {}\nPlease inspect the file and permissions, then retry. To start fresh, move the file aside first.",
                            path.display()
                        ),
                    };
                    alert.setInformativeText(&NSString::from_str(&body));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("重试", "Retry")));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("退出", "Quit")));
                    if alert.runModal() != NSAlertFirstButtonReturn {
                        return None;
                    }
                }
            }
        };

        let resolved_lang = config.language.resolve(detect_system_lang());
        set_current_lang(resolved_lang);
        apply_app_appearance(config.theme, mtm);

        let rect = if let Some(screen) = NSScreen::mainScreen(mtm) {
            let vf = screen.visibleFrame();
            CGRect::new(
                CGPoint::new(
                    vf.origin.x + (vf.size.width - WIN_W) * 0.5,
                    vf.origin.y + (vf.size.height - WIN_H) * 0.56,
                ),
                CGSize::new(WIN_W, WIN_H),
            )
        } else {
            CGRect::new(CGPoint::new(220.0, 180.0), CGSize::new(WIN_W, WIN_H))
        };

        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str("Meno"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
        unsafe { window.setReleasedWhenClosed(false) };

        let root = MenoFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(WIN_W, WIN_H)), mtm);
        window.setContentView(Some(&root));

        // -------------------------------------------------------------------
        // Left Authentic macOS System Settings Sidebar (176pt frosted glass)
        // -------------------------------------------------------------------
        let sidebar_vfx = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, WIN_H)),
        );
        sidebar_vfx.setMaterial(NSVisualEffectMaterial::Sidebar);
        sidebar_vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        sidebar_vfx.setState(NSVisualEffectState::FollowsWindowActiveState);
        root.addSubview(&sidebar_vfx);

        let sidebar = MenoFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, WIN_H)),
            mtm,
        );
        sidebar_vfx.addSubview(&sidebar);

        let nav_specs = [
            (
                0isize,
                "gearshape.fill",
                BadgeTone::Blue,
                "通用",
                "菜单布局、命名与范围 (⌘1)",
            ),
            (
                1isize,
                "doc.badge.plus",
                BadgeTone::Teal,
                "文件类型",
                "管理支持的新建文件类型 (⌘2)",
            ),
            (
                2isize,
                "arrow.triangle.2.circlepath",
                BadgeTone::Green,
                "关于与更新",
                "版本信息与软件更新 (⌘3)",
            ),
        ];
        let mut nav_bgs_vec = Vec::with_capacity(3);
        let mut nav_labels_vec = Vec::with_capacity(3);
        let mut nav_buttons_vec = Vec::with_capacity(3);

        // Start cleanly at HEADER_H (52pt), aligned with right-pane content rhythm
        for (i, &(tag, sym_name, tone, title, tooltip)) in nav_specs.iter().enumerate() {
            let y = HEADER_H + 2.0 + (i as f64) * 36.0;
            let row_w = SIDEBAR_W - 22.0;
            let row_bg = MenoCardView::new(
                CGRect::new(CGPoint::new(11.0, y), CGSize::new(row_w, 32.0)),
                CardStyle::NavRow { selected: i == 0 },
                false,
                mtm,
            );
            sidebar.addSubview(&row_bg);

            let badge = make_sidebar_icon_badge(
                sym_name,
                tone,
                CGRect::new(CGPoint::new(8.0, 6.0), CGSize::new(20.0, 20.0)),
                mtm,
            );
            row_bg.addSubview(&badge);

            let lbl_w = if i == 1 { row_w - 64.0 } else { row_w - 40.0 };
            let lbl = make_label(title, 13.0, false, false, mtm);
            lbl.setFrame(CGRect::new(
                CGPoint::new(36.0, 7.0),
                CGSize::new(lbl_w, 18.0),
            ));
            row_bg.addSubview(&lbl);

            let hit_btn = make_transparent_hit_button(
                CGRect::new(CGPoint::ZERO, CGSize::new(row_w, 32.0)),
                tag,
                mtm,
            );
            hit_btn.setToolTip(Some(&NSString::from_str(tooltip)));
            row_bg.addSubview(&hit_btn);

            nav_bgs_vec.push(row_bg);
            nav_labels_vec.push(lbl);
            nav_buttons_vec.push(hit_btn);
        }

        let sidebar_badge = make_label("", 11.0, true, true, mtm);
        sidebar_badge.setAlignment(NSTextAlignment::Right);
        sidebar_badge.setFrame(CGRect::new(
            CGPoint::new(SIDEBAR_W - 58.0, 8.5),
            CGSize::new(26.0, 15.0),
        ));
        nav_bgs_vec[1].addSubview(&sidebar_badge);

        // Quiet, unobtrusive status line at bottom-left (safe margin from Tahoe 20pt corner)
        let status_row = MenoFlippedView::new(
            CGRect::new(
                CGPoint::new(14.0, WIN_H - 38.0),
                CGSize::new(SIDEBAR_W - 28.0, 22.0),
            ),
            mtm,
        );
        sidebar.addSubview(&status_row);

        let sidebar_dot = MenoCardView::new(
            CGRect::new(CGPoint::new(4.0, 7.5), CGSize::new(7.0, 7.0)),
            CardStyle::StatusDot(DotTone::Green),
            false,
            mtm,
        );
        status_row.addSubview(&sidebar_dot);

        let sidebar_spinner = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(1.5, 5.0), CGSize::new(12.0, 12.0)),
        );
        sidebar_spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        sidebar_spinner.setControlSize(NSControlSize::Mini);
        sidebar_spinner.setIndeterminate(true);
        sidebar_spinner.setDisplayedWhenStopped(false);
        sidebar_spinner.setHidden(true);
        status_row.addSubview(&sidebar_spinner);

        let sidebar_check_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(1.5, 5.0), CGSize::new(12.0, 12.0)),
        );
        sidebar_check_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = sf_symbol("checkmark.circle.fill", 11.5, false) {
            sidebar_check_iv.setImage(Some(&img));
            sidebar_check_iv.setContentTintColor(Some(&NSColor::systemGreenColor()));
        }
        sidebar_check_iv.setHidden(true);
        status_row.addSubview(&sidebar_check_iv);

        let sidebar_status_lbl = make_label("检测扩展…", 11.0, false, true, mtm);
        sidebar_status_lbl.setFrame(CGRect::new(
            CGPoint::new(16.0, 3.5),
            CGSize::new(SIDEBAR_W - 46.0, 15.0),
        ));
        status_row.addSubview(&sidebar_status_lbl);

        let sidebar_status_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W - 28.0, 22.0)),
            0,
            mtm,
        );
        sidebar_status_hit.setToolTip(Some(&NSString::from_str("点击刷新或一键启用访达扩展")));
        status_row.addSubview(&sidebar_status_hit);

        // Ultra-fine 0.5pt Retina vertical hairline separating sidebar and detail canvas
        let v_sep = MenoCardView::new(
            CGRect::new(CGPoint::new(SIDEBAR_W, 0.0), CGSize::new(0.5, WIN_H)),
            CardStyle::Hairline,
            false,
            mtm,
        );
        root.addSubview(&v_sep);

        // -------------------------------------------------------------------
        // Right Pane 0: 通用 (General)
        // -------------------------------------------------------------------
        let pane_general = MenoFlippedView::new(
            CGRect::new(CGPoint::new(DETAIL_X, 0.0), CGSize::new(DETAIL_W, WIN_H)),
            mtm,
        );
        root.addSubview(&pane_general);

        // Unified 52pt header baseline aligned with traffic lights
        let gen_title_lbl = make_label("通用", 15.0, true, false, mtm);
        gen_title_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD, 16.0),
            CGSize::new(220.0, 20.0),
        ));
        pane_general.addSubview(&gen_title_lbl);

        let warning_banner = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, HEADER_H + 2.0), CGSize::new(CARD_W, 44.0)),
            CardStyle::WarningBanner,
            false,
            mtm,
        );
        warning_banner.setHidden(true);
        pane_general.addSubview(&warning_banner);

        let warn_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(12.0, 13.0), CGSize::new(18.0, 18.0)),
        );
        warn_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = sf_symbol("exclamationmark.triangle.fill", 14.5, true) {
            warn_iv.setImage(Some(&img));
            warn_iv.setContentTintColor(Some(&NSColor::systemOrangeColor()));
        }
        warning_banner.addSubview(&warn_iv);

        let warning_title_lbl =
            make_label("访达扩展尚未启用，右键菜单暂不可用", 12.0, true, false, mtm);
        warning_title_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 14.0),
            CGSize::new(CARD_W - 134.0, 16.0),
        ));
        warning_banner.addSubview(&warning_title_lbl);

        let enable_ext_btn = make_push_button(
            "一键启用",
            CGRect::new(CGPoint::new(CARD_W - 92.0, 8.0), CGSize::new(80.0, 28.0)),
            mtm,
        );
        warning_banner.addSubview(&enable_ext_btn);

        let enable_ext_spinner = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(CARD_W - 60.0, 14.0), CGSize::new(16.0, 16.0)),
        );
        enable_ext_spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        enable_ext_spinner.setControlSize(NSControlSize::Small);
        enable_ext_spinner.setIndeterminate(true);
        enable_ext_spinner.setDisplayedWhenStopped(false);
        enable_ext_spinner.setHidden(true);
        warning_banner.addSubview(&enable_ext_spinner);

        let icloud_banner = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, HEADER_H + 2.0), CGSize::new(CARD_W, 44.0)),
            CardStyle::InfoBanner,
            false,
            mtm,
        );
        icloud_banner.setHidden(true);
        pane_general.addSubview(&icloud_banner);

        let icloud_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(12.0, 13.0), CGSize::new(18.0, 18.0)),
        );
        icloud_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = sf_symbol("icloud.fill", 14.5, true) {
            icloud_iv.setImage(Some(&img));
            icloud_iv.setContentTintColor(Some(&NSColor::systemBlueColor()));
        }
        icloud_banner.addSubview(&icloud_iv);

        let icloud_banner_lbl = make_label(
            "检测到 iCloud 桌面同步，桌面右键受 macOS 系统限制",
            12.0,
            true,
            false,
            mtm,
        );
        icloud_banner_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 14.0),
            CGSize::new(CARD_W - 134.0, 16.0),
        ));
        icloud_banner.addSubview(&icloud_banner_lbl);

        let icloud_help_btn = make_push_button(
            "查看说明",
            CGRect::new(CGPoint::new(CARD_W - 92.0, 8.0), CGSize::new(80.0, 28.0)),
            mtm,
        );
        icloud_banner.addSubview(&icloud_help_btn);

        let general_body = MenoFlippedView::new(
            CGRect::new(
                CGPoint::new(0.0, HEADER_H + 4.0),
                CGSize::new(DETAIL_W, WIN_H - HEADER_H - 16.0),
            ),
            mtm,
        );
        pane_general.addSubview(&general_body);

        let sec1_lbl = make_label("右键菜单展示方式", 12.0, true, true, mtm);
        sec1_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD + 2.0, 0.0),
            CGSize::new(260.0, 16.0),
        ));
        general_body.addSubview(&sec1_lbl);

        let preview_gap = 12.0;
        let preview_w = (CARD_W - preview_gap) * 0.5;
        let preview_h = 154.0;
        let preview_submenu = LayoutPreviewCard::new(
            CGRect::new(CGPoint::new(PAD, 20.0), CGSize::new(preview_w, preview_h)),
            true,
            mtm,
        );
        general_body.addSubview(&preview_submenu.card);

        let preview_flat = LayoutPreviewCard::new(
            CGRect::new(
                CGPoint::new(PAD + preview_w + preview_gap, 20.0),
                CGSize::new(preview_w, preview_h),
            ),
            false,
            mtm,
        );
        general_body.addSubview(&preview_flat.card);

        let sec2_lbl = make_label("偏好设置", 12.0, true, true, mtm);
        sec2_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD + 2.0, 188.0),
            CGSize::new(260.0, 16.0),
        ));
        general_body.addSubview(&sec2_lbl);

        let prefs_card = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, 208.0), CGSize::new(CARD_W, 200.0)),
            CardStyle::GroupedCard,
            false,
            mtm,
        );
        general_body.addSubview(&prefs_card);

        // Row 0 (0..50): Default Naming
        let naming_title_lbl = make_label("默认新建命名", 13.0, true, false, mtm);
        naming_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 8.0),
            CGSize::new(220.0, 17.0),
        ));
        prefs_card.addSubview(&naming_title_lbl);

        let naming_example_lbl = make_label("", 11.0, false, true, mtm);
        naming_example_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 27.0),
            CGSize::new(252.0, 15.0),
        ));
        prefs_card.addSubview(&naming_example_lbl);

        let naming_popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            CGRect::new(CGPoint::new(CARD_W - 188.0, 12.0), CGSize::new(174.0, 26.0)),
            false,
        );
        naming_popup.addItemWithTitle(&NSString::from_str("macOS 风格（未命名）"));
        naming_popup.addItemWithTitle(&NSString::from_str("Windows 风格（新建…）"));
        naming_popup.selectItemAtIndex(if config.naming_style == NamingStyle::Windows {
            1
        } else {
            0
        });
        prefs_card.addSubview(&naming_popup);

        prefs_card.addSubview(&make_inset_separator(50.0, CARD_W, mtm));

        // Row 1 (50..100): Watch Scope
        let scope_title_lbl = make_label("右键生效范围", 13.0, true, false, mtm);
        scope_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 58.0),
            CGSize::new(220.0, 17.0),
        ));
        prefs_card.addSubview(&scope_title_lbl);

        let scope_sub_lbl = make_label("控制访达右键生效目录", 11.0, false, true, mtm);
        scope_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 77.0),
            CGSize::new(244.0, 15.0),
        ));
        prefs_card.addSubview(&scope_sub_lbl);

        let scope_popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            CGRect::new(CGPoint::new(CARD_W - 188.0, 62.0), CGSize::new(174.0, 26.0)),
            false,
        );
        scope_popup.addItemWithTitle(&NSString::from_str("全部本地与外接磁盘"));
        scope_popup.addItemWithTitle(&NSString::from_str("仅用户主目录 (~)"));
        scope_popup.selectItemAtIndex(if config.watch_scope == WatchScope::HomeOnly {
            1
        } else {
            0
        });
        prefs_card.addSubview(&scope_popup);

        prefs_card.addSubview(&make_inset_separator(100.0, CARD_W, mtm));

        // Row 2 (100..150): Appearance Mode (Auto / Light / Dark)
        let theme_title_lbl = make_label("外观模式", 13.0, true, false, mtm);
        theme_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 108.0),
            CGSize::new(220.0, 17.0),
        ));
        prefs_card.addSubview(&theme_title_lbl);

        let theme_sub_lbl = make_label("即时切换浅色、深色或跟随系统", 11.0, false, true, mtm);
        theme_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 127.0),
            CGSize::new(244.0, 15.0),
        ));
        prefs_card.addSubview(&theme_sub_lbl);

        let theme_seg = AppleSegmentedPill::new(
            ["自动", "浅色", "深色"],
            config.theme as usize,
            CGRect::new(
                CGPoint::new(CARD_W - 188.0, 112.0),
                CGSize::new(174.0, 26.0),
            ),
            mtm,
        );
        prefs_card.addSubview(&theme_seg.track);

        prefs_card.addSubview(&make_inset_separator(150.0, CARD_W, mtm));

        // Row 3 (150..200): Language (Auto / 中文 / EN)
        let lang_title_lbl = make_label("界面与菜单语言", 13.0, true, false, mtm);
        lang_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 158.0),
            CGSize::new(220.0, 17.0),
        ));
        prefs_card.addSubview(&lang_title_lbl);

        let lang_sub_lbl = make_label("即时切换设置页与访达右键语言", 11.0, false, true, mtm);
        lang_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 177.0),
            CGSize::new(244.0, 15.0),
        ));
        prefs_card.addSubview(&lang_sub_lbl);

        let lang_seg = AppleSegmentedPill::new(
            ["自动", "中文", "EN"],
            lang_pref_index(config.language),
            CGRect::new(
                CGPoint::new(CARD_W - 188.0, 162.0),
                CGSize::new(174.0, 26.0),
            ),
            mtm,
        );
        prefs_card.addSubview(&lang_seg.track);

        // Minimal calm footer
        let footer_dot = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD + 4.0, 427.0), CGSize::new(7.0, 7.0)),
            CardStyle::StatusDot(DotTone::Green),
            false,
            mtm,
        );
        general_body.addSubview(&footer_dot);

        let footer_status_lbl = make_label("正在检测访达扩展…", 11.0, false, true, mtm);
        footer_status_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD + 16.0, 423.0),
            CGSize::new(330.0, 15.0),
        ));
        general_body.addSubview(&footer_status_lbl);

        let footer_sys_btn = make_push_button(
            "系统设置…",
            CGRect::new(
                CGPoint::new(DETAIL_W - PAD - 88.0, 420.0),
                CGSize::new(88.0, 22.0),
            ),
            mtm,
        );
        footer_sys_btn.setControlSize(NSControlSize::Small);
        general_body.addSubview(&footer_sys_btn);

        // -------------------------------------------------------------------
        // Right Pane 1: 文件类型 (File Types)
        // -------------------------------------------------------------------
        let pane_types = MenoFlippedView::new(
            CGRect::new(CGPoint::new(DETAIL_X, 0.0), CGSize::new(DETAIL_W, WIN_H)),
            mtm,
        );
        pane_types.setHidden(true);
        root.addSubview(&pane_types);

        let types_title_lbl = make_label("文件类型", 15.0, true, false, mtm);
        types_title_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD, 16.0),
            CGSize::new(180.0, 20.0),
        ));
        pane_types.addSubview(&types_title_lbl);

        // Borderless SF Symbol header actions positioned safely inside Tahoe corner margin.
        // Swap cleanly between `arrow.clockwise.circle`, native small spinning NSProgressIndicator,
        // and a brief green `checkmark.circle.fill` confirmation when rescanning finishes.
        let rescan_wrap = MenoFlippedView::new(
            CGRect::new(
                CGPoint::new(DETAIL_W - PAD - 56.0, 14.0),
                CGSize::new(24.0, 24.0),
            ),
            mtm,
        );
        pane_types.addSubview(&rescan_wrap);

        let rescan_icon_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(24.0, 24.0)),
        );
        rescan_icon_iv.setImageScaling(NSImageScaling::ScaleNone);
        if let Some(img) = sf_symbol("arrow.clockwise.circle", 14.5, false) {
            rescan_icon_iv.setImage(Some(&img));
            rescan_icon_iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        }
        rescan_wrap.addSubview(&rescan_icon_iv);

        let rescan_spinner = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(4.0, 4.0), CGSize::new(16.0, 16.0)),
        );
        rescan_spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        rescan_spinner.setControlSize(NSControlSize::Small);
        rescan_spinner.setIndeterminate(true);
        rescan_spinner.setDisplayedWhenStopped(false);
        rescan_spinner.setHidden(true);
        rescan_wrap.addSubview(&rescan_spinner);

        let rescan_btn = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(24.0, 24.0)),
            0,
            mtm,
        );
        rescan_btn.setToolTip(Some(&NSString::from_str("重新扫描本机已安装软件 (⌘R)")));
        rescan_wrap.addSubview(&rescan_btn);

        let add_custom_btn = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(
                CGPoint::new(DETAIL_W - PAD - 24.0, 14.0),
                CGSize::new(24.0, 24.0),
            ),
        );
        add_custom_btn.setTitle(&NSString::from_str(""));
        add_custom_btn.setBordered(false);
        add_custom_btn.setToolTip(Some(&NSString::from_str("添加自定义文件类型或模板 (⌘N)")));
        if let Some(img) = sf_symbol("plus", 14.5, true) {
            add_custom_btn.setImage(Some(&img));
            add_custom_btn.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        }
        pane_types.addSubview(&add_custom_btn);

        let search_field = NSSearchField::initWithFrame(
            NSSearchField::alloc(mtm),
            CGRect::new(CGPoint::new(PAD, HEADER_H + 2.0), CGSize::new(316.0, 28.0)),
        );
        search_field
            .setPlaceholderString(Some(&NSString::from_str("搜索类型、后缀或软件名… (⌘F)")));
        search_field.setSendsSearchStringImmediately(true);
        pane_types.addSubview(&search_field);

        let filter_popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            CGRect::new(
                CGPoint::new(PAD + 324.0, HEADER_H + 3.0),
                CGSize::new(CARD_W - 324.0, 26.0),
            ),
            false,
        );
        filter_popup.addItemWithTitle(&NSString::from_str("全部"));
        filter_popup.addItemWithTitle(&NSString::from_str("已启用"));
        filter_popup.addItemWithTitle(&NSString::from_str("自定义"));
        filter_popup.selectItemAtIndex(0);
        pane_types.addSubview(&filter_popup);

        let list_card_y = HEADER_H + 40.0;
        let list_card_h = WIN_H - list_card_y - 38.0;
        let list_card = MenoCardView::new(
            CGRect::new(
                CGPoint::new(PAD, list_card_y),
                CGSize::new(CARD_W, list_card_h),
            ),
            CardStyle::GroupedCard,
            true,
            mtm,
        );
        pane_types.addSubview(&list_card);

        let list_scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(
                CGPoint::new(0.5, 0.5),
                CGSize::new(CARD_W - 1.0, list_card_h - 1.0),
            ),
        );
        list_scroll.setHasVerticalScroller(true);
        list_scroll.setHasHorizontalScroller(false);
        list_scroll.setAutohidesScrollers(true);
        list_scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        list_scroll.setBorderType(NSBorderType::NoBorder);
        list_scroll.setDrawsBackground(false);

        let initial_doc_w = list_scroll.contentSize().width;
        let list_doc_view = MenoFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(initial_doc_w, list_card_h - 1.0)),
            mtm,
        );
        list_scroll.setDocumentView(Some(&list_doc_view));
        list_card.addSubview(&list_scroll);

        let types_hint_lbl = make_label(types_default_hint(resolved_lang), 11.0, false, true, mtm);
        types_hint_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD + 2.0, WIN_H - 28.0),
            CGSize::new(CARD_W, 15.0),
        ));
        pane_types.addSubview(&types_hint_lbl);

        // -------------------------------------------------------------------
        // Right Pane 2: 关于与更新 (Updates & About)
        // -------------------------------------------------------------------
        let pane_updates = MenoFlippedView::new(
            CGRect::new(CGPoint::new(DETAIL_X, 0.0), CGSize::new(DETAIL_W, WIN_H)),
            mtm,
        );
        pane_updates.setHidden(true);
        root.addSubview(&pane_updates);

        let updates_title_lbl = make_label("关于与更新", 15.0, true, false, mtm);
        updates_title_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD, 16.0),
            CGSize::new(220.0, 20.0),
        ));
        pane_updates.addSubview(&updates_title_lbl);

        let (ver, build_num, bundle_path) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let arch = current_release_arch();
        let origin_label = install_origin_label(&bundle_path, resolved_lang);

        let hero_card = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, HEADER_H + 4.0), CGSize::new(CARD_W, 92.0)),
            CardStyle::GroupedCard,
            false,
            mtm,
        );
        pane_updates.addSubview(&hero_card);

        if let Some(icon_img) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            let iv = NSImageView::imageViewWithImage(&icon_img, mtm);
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            iv.setFrame(CGRect::new(
                CGPoint::new(16.0, 20.0),
                CGSize::new(52.0, 52.0),
            ));
            hero_card.addSubview(&iv);
        }

        let hero_name = make_label(&format!("Meno  v{ver}"), 16.0, true, false, mtm);
        hero_name.setFrame(CGRect::new(
            CGPoint::new(80.0, 18.0),
            CGSize::new(CARD_W - 96.0, 21.0),
        ));
        hero_card.addSubview(&hero_name);

        let hero_desc_lbl = make_label(
            "纯 Rust 原生 macOS 访达右键「新建文件」工具",
            12.0,
            false,
            false,
            mtm,
        );
        hero_desc_lbl.setFrame(CGRect::new(
            CGPoint::new(80.0, 41.0),
            CGSize::new(CARD_W - 96.0, 16.0),
        ));
        hero_card.addSubview(&hero_desc_lbl);

        let hero_meta_lbl = make_label(
            &format!("Build {build_num}  ·  {arch}  ·  {origin_label}"),
            11.0,
            false,
            true,
            mtm,
        );
        hero_meta_lbl.setFrame(CGRect::new(
            CGPoint::new(80.0, 61.0),
            CGSize::new(CARD_W - 96.0, 15.0),
        ));
        hero_card.addSubview(&hero_meta_lbl);

        let updates_card = MenoCardView::new(
            CGRect::new(
                CGPoint::new(PAD, HEADER_H + 112.0),
                CGSize::new(CARD_W, 224.0),
            ),
            CardStyle::GroupedCard,
            false,
            mtm,
        );
        pane_updates.addSubview(&updates_card);

        let upd_title_lbl = make_label("软件更新", 13.0, true, false, mtm);
        upd_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 10.0),
            CGSize::new(220.0, 18.0),
        ));
        updates_card.addSubview(&upd_title_lbl);
        let upd_sub_lbl = make_label(
            "校验 Ed25519 签名清单并自动原子升级",
            11.0,
            false,
            true,
            mtm,
        );
        upd_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 30.0),
            CGSize::new(272.0, 15.0),
        ));
        updates_card.addSubview(&upd_sub_lbl);
        let check_upd_btn = make_push_button(
            "检查更新…",
            CGRect::new(CGPoint::new(CARD_W - 114.0, 14.0), CGSize::new(100.0, 28.0)),
            mtm,
        );
        updates_card.addSubview(&check_upd_btn);

        updates_card.addSubview(&make_inset_separator(56.0, CARD_W, mtm));

        let auto_title_lbl = make_label("每天自动检查更新", 13.0, true, false, mtm);
        auto_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 66.0),
            CGSize::new(240.0, 18.0),
        ));
        updates_card.addSubview(&auto_title_lbl);
        let auto_sub_lbl = make_label(
            "默认关闭，开启后每天最多静默检查一次",
            11.0,
            false,
            true,
            mtm,
        );
        auto_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 86.0),
            CGSize::new(290.0, 15.0),
        ));
        updates_card.addSubview(&auto_sub_lbl);

        let auto_update_switch = NSSwitch::initWithFrame(
            NSSwitch::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(38.0, 22.0)),
        );
        auto_update_switch.setControlSize(NSControlSize::Small);
        auto_update_switch.sizeToFit();
        let auto_sw_sz = auto_update_switch.frame().size;
        auto_update_switch.setFrame(CGRect::new(
            CGPoint::new(
                CARD_W - auto_sw_sz.width - 14.0,
                56.0 + (56.0 - auto_sw_sz.height) * 0.5,
            ),
            auto_sw_sz,
        ));
        auto_update_switch.setState(if load_auto_check_pref() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        updates_card.addSubview(&auto_update_switch);

        updates_card.addSubview(&make_inset_separator(112.0, CARD_W, mtm));

        let sys_title_lbl = make_label("访达扩展系统设置", 13.0, true, false, mtm);
        sys_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 122.0),
            CGSize::new(240.0, 18.0),
        ));
        updates_card.addSubview(&sys_title_lbl);
        let sys_sub_lbl = make_label("在 macOS 系统设置中管理 Meno 扩展", 11.0, false, true, mtm);
        sys_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 142.0),
            CGSize::new(272.0, 15.0),
        ));
        updates_card.addSubview(&sys_sub_lbl);
        let about_sys_btn = make_push_button(
            "打开设置…",
            CGRect::new(
                CGPoint::new(CARD_W - 114.0, 126.0),
                CGSize::new(100.0, 28.0),
            ),
            mtm,
        );
        updates_card.addSubview(&about_sys_btn);

        updates_card.addSubview(&make_inset_separator(168.0, CARD_W, mtm));

        let fb_title_lbl = make_label("诊断与反馈", 13.0, true, false, mtm);
        fb_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 178.0),
            CGSize::new(200.0, 18.0),
        ));
        updates_card.addSubview(&fb_title_lbl);
        let feedback_sub_lbl =
            make_label(feedback_default_sub(resolved_lang), 11.0, false, true, mtm);
        feedback_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 198.0),
            CGSize::new(236.0, 15.0),
        ));
        updates_card.addSubview(&feedback_sub_lbl);
        let copy_ver_btn = make_push_button(
            "复制版本",
            CGRect::new(CGPoint::new(CARD_W - 196.0, 182.0), CGSize::new(86.0, 28.0)),
            mtm,
        );
        updates_card.addSubview(&copy_ver_btn);
        let issue_btn = make_push_button(
            "反馈问题…",
            CGRect::new(CGPoint::new(CARD_W - 104.0, 182.0), CGSize::new(90.0, 28.0)),
            mtm,
        );
        updates_card.addSubview(&issue_btn);

        let nav_bgs: [Retained<MenoCardView>; 3] = nav_bgs_vec.try_into().ok().unwrap();
        let nav_labels: [Retained<NSTextField>; 3] = nav_labels_vec.try_into().ok().unwrap();
        let nav_buttons: [Retained<NSButton>; 3] = nav_buttons_vec.try_into().ok().unwrap();

        let this = mtm.alloc::<Self>().set_ivars(SettingsWindowIvars {
            window,
            saved_config: RefCell::new(config.clone()),
            config: RefCell::new(config),
            active_tab: Cell::new(ActiveTab::General),
            type_filter: Cell::new(TypeFilter::All),
            search_query: RefCell::new(String::new()),
            last_ext_status: Cell::new(ExtensionStatus::Enabled),
            last_icloud_detected: Cell::new(false),
            nav_bgs,
            nav_labels,
            nav_buttons,
            sidebar_badge,
            sidebar_dot,
            sidebar_spinner,
            sidebar_check_iv,
            sidebar_status_lbl,
            sidebar_status_hit,
            pane_general,
            pane_types,
            pane_updates,
            gen_title_lbl,
            warning_banner,
            warning_title_lbl,
            enable_ext_btn,
            enable_ext_spinner,
            icloud_banner,
            icloud_banner_lbl,
            icloud_help_btn,
            general_body,
            sec1_lbl,
            preview_submenu,
            preview_flat,
            sec2_lbl,
            naming_title_lbl,
            naming_popup,
            naming_example_lbl,
            scope_title_lbl,
            scope_sub_lbl,
            scope_popup,
            theme_title_lbl,
            theme_sub_lbl,
            theme_seg,
            lang_title_lbl,
            lang_sub_lbl,
            lang_seg,
            footer_dot,
            footer_status_lbl,
            footer_sys_btn,
            types_title_lbl,
            search_field,
            filter_popup,
            rescan_btn,
            rescan_icon_iv,
            rescan_spinner,
            add_custom_btn,
            types_hint_lbl,
            file_rows: Default::default(),
            list_doc_view,
            list_scroll,
            updates_title_lbl,
            hero_desc_lbl,
            hero_meta_lbl,
            upd_title_lbl,
            upd_sub_lbl,
            check_upd_btn,
            auto_title_lbl,
            auto_sub_lbl,
            auto_update_switch,
            sys_title_lbl,
            sys_sub_lbl,
            about_sys_btn,
            fb_title_lbl,
            copy_ver_btn,
            issue_btn,
            feedback_sub_lbl,
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };

        let clip = ctrl.ivars().list_scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserver_selector_name_object(
                    &ctrl,
                    objc2::sel!(menoFileListScrolled:),
                    Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                    Some(&clip),
                );
        }
        let target: &AnyObject = &ctrl;
        unsafe {
            for btn in &ctrl.ivars().nav_buttons {
                btn.setTarget(Some(target));
                btn.setAction(Some(objc2::sel!(menoSelectTab:)));
            }
            ctrl.ivars().sidebar_status_hit.setTarget(Some(target));
            ctrl.ivars()
                .sidebar_status_hit
                .setAction(Some(objc2::sel!(menoEnableOrRefreshExtension:)));
            ctrl.ivars().enable_ext_btn.setTarget(Some(target));
            ctrl.ivars()
                .enable_ext_btn
                .setAction(Some(objc2::sel!(menoEnableOrRefreshExtension:)));
            ctrl.ivars().icloud_help_btn.setTarget(Some(target));
            ctrl.ivars()
                .icloud_help_btn
                .setAction(Some(objc2::sel!(menoShowICloudHelp:)));
            ctrl.ivars().footer_sys_btn.setTarget(Some(target));
            ctrl.ivars()
                .footer_sys_btn
                .setAction(Some(objc2::sel!(menoOpenSystemSettings:)));

            ctrl.ivars().preview_submenu.hit.setTarget(Some(target));
            ctrl.ivars()
                .preview_submenu
                .hit
                .setAction(Some(objc2::sel!(menoSelectSubmenuLayout:)));
            ctrl.ivars().preview_flat.hit.setTarget(Some(target));
            ctrl.ivars()
                .preview_flat
                .hit
                .setAction(Some(objc2::sel!(menoSelectFlatLayout:)));

            ctrl.ivars().naming_popup.setTarget(Some(target));
            ctrl.ivars()
                .naming_popup
                .setAction(Some(objc2::sel!(menoNamingPopupChanged:)));
            ctrl.ivars().scope_popup.setTarget(Some(target));
            ctrl.ivars()
                .scope_popup
                .setAction(Some(objc2::sel!(menoScopePopupChanged:)));
            ctrl.ivars()
                .theme_seg
                .set_target_action(target, objc2::sel!(menoThemeSegChanged:));
            ctrl.ivars()
                .lang_seg
                .set_target_action(target, objc2::sel!(menoLangSegChanged:));

            ctrl.ivars().search_field.setTarget(Some(target));
            ctrl.ivars()
                .search_field
                .setAction(Some(objc2::sel!(menoSearchChanged:)));
            ctrl.ivars().filter_popup.setTarget(Some(target));
            ctrl.ivars()
                .filter_popup
                .setAction(Some(objc2::sel!(menoFilterPopupChanged:)));
            ctrl.ivars().rescan_btn.setTarget(Some(target));
            ctrl.ivars()
                .rescan_btn
                .setAction(Some(objc2::sel!(menoRescanApps:)));
            ctrl.ivars().add_custom_btn.setTarget(Some(target));
            ctrl.ivars()
                .add_custom_btn
                .setAction(Some(objc2::sel!(menoAddCustomType:)));

            ctrl.ivars().check_upd_btn.setTarget(Some(target));
            ctrl.ivars()
                .check_upd_btn
                .setAction(Some(objc2::sel!(menoAboutCheckUpdates:)));
            ctrl.ivars().auto_update_switch.setTarget(Some(target));
            ctrl.ivars()
                .auto_update_switch
                .setAction(Some(objc2::sel!(menoAboutToggleAutoUpdate:)));
            ctrl.ivars().about_sys_btn.setTarget(Some(target));
            ctrl.ivars()
                .about_sys_btn
                .setAction(Some(objc2::sel!(menoOpenSystemSettings:)));
            ctrl.ivars().copy_ver_btn.setTarget(Some(target));
            ctrl.ivars()
                .copy_ver_btn
                .setAction(Some(objc2::sel!(menoAboutCopyVersion:)));
            ctrl.ivars().issue_btn.setTarget(Some(target));
            ctrl.ivars()
                .issue_btn
                .setAction(Some(objc2::sel!(menoAboutReportIssue:)));
        }

        ACTIVE_SETTINGS_CTRL.with(|cell| {
            *cell.borrow_mut() = Some(ctrl.clone());
        });

        ctrl.update_layout_cards();
        ctrl.apply_language_ui();
        ctrl.switch_tab(ActiveTab::General);
        if ctrl.ivars().config.borrow().file_types.is_empty() {
            ctrl.rescan_installed_apps_async()
        }
        Some(ctrl)
    }
}
