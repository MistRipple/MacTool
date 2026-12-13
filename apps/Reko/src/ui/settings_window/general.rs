use super::*;

impl SettingsWindowController {
    pub(super) fn build_general_tab(
        &self,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> f64 {
        let s = self.snapshot.borrow().settings.clone();
        let mut y = 24.0;
        self.add_heading(lang.t("常规与外观", "General & Appearance"), y, pal, mtm);
        y += 38.0;

        // Card 1: Language & Theme
        let card0 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        let lang_idx = match s.language {
            AppLanguage::System => 0,
            AppLanguage::ZhHans => 1,
            AppLanguage::En => 2,
        };
        self.add_popup_row(
            &card0,
            lang.t("界面语言", "Interface Language"),
            lang.t(
                "即时生效，无需重启应用",
                "Applies immediately without restarting",
            ),
            &[lang.t("跟随系统", "Follow System"), "简体中文", "English"],
            lang_idx,
            0.0,
            pal,
            ControlAction::ChangeLanguage,
            mtm,
        );
        self.add_hairline(&card0, ROW_H, pal, mtm);
        let theme_idx = match s.theme {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        };
        self.add_popup_row(
            &card0,
            lang.t("外观主题", "Appearance"),
            lang.t(
                "控制浮窗、设置面板与提示条的深浅色外观",
                "Controls Light/Dark look across all windows",
            ),
            &[
                lang.t("跟随系统", "Follow System"),
                lang.t("浅色模式", "Light"),
                lang.t("深色模式", "Dark"),
            ],
            theme_idx,
            ROW_H,
            pal,
            ControlAction::ChangeTheme,
            mtm,
        );
        self.detail_doc.addSubview(&card0);
        y += ROW_H * 2.0 + 16.0;

        // Card 2: Startup & Menu Bar
        let card1 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t("登录 macOS 时静默后台自启", "Launch silently at login"),
            lang.t(
                "通过 LaunchAgents 启动，无 Dock 图标打扰",
                "Uses ~/Library/LaunchAgents/dev.reko.app.plist",
            ),
            s.launch_at_login,
            0.0,
            pal,
            ControlAction::ToggleLaunchAtLogin,
            mtm,
        );
        self.add_hairline(&card1, ROW_H, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t("在顶部菜单栏显示 Reko 图标", "Show Reko icon in menu bar"),
            lang.t(
                "便于快速唤起浮窗、暂停监听或打开设置",
                "Quick access to history, pause mode, and settings",
            ),
            s.show_menu_bar_icon,
            ROW_H,
            pal,
            ControlAction::ToggleMenuBarIcon,
            mtm,
        );
        self.detail_doc.addSubview(&card1);
        y += ROW_H * 2.0 + 16.0;

        // Card 3: Panel Layout & Position
        let card2 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        let layout_idx = match s.layout_mode {
            LayoutMode::VerticalSplit => 0,
            LayoutMode::VerticalCompact => 1,
            LayoutMode::HorizontalBottom => 2,
        };
        self.add_popup_row(
            &card2,
            lang.t("浮窗默认布局形态", "Default panel layout"),
            lang.t(
                "也可在浮窗右上角一键切换",
                "Can also be toggled directly from the panel",
            ),
            &[
                lang.t("垂直双栏（列表 + 预览）", "Vertical Split (List + Preview)"),
                lang.t("垂直紧凑单栏", "Vertical Compact"),
                lang.t("底部横向大卡片（Paste 风格）", "Bottom Horizontal Cards"),
            ],
            layout_idx,
            0.0,
            pal,
            ControlAction::ChangeLayoutMode,
            mtm,
        );
        self.add_hairline(&card2, ROW_H, pal, mtm);
        let pos_idx = match s.popup_position {
            PopupPosition::ScreenCenter => 0,
            PopupPosition::FollowCursor => 1,
        };
        self.add_popup_row(
            &card2,
            lang.t("垂直浮窗弹出位置", "Vertical panel placement"),
            lang.t(
                "底部横向栏固定在活跃屏幕底部",
                "Horizontal bar always anchors at screen bottom",
            ),
            &[
                lang.t(
                    "活跃屏幕居中偏上（推荐）",
                    "Active Screen Center (Recommended)",
                ),
                lang.t("跟随鼠标光标附近弹出", "Follow Mouse Cursor"),
            ],
            pos_idx,
            ROW_H,
            pal,
            ControlAction::ChangePopupPosition,
            mtm,
        );
        self.detail_doc.addSubview(&card2);
        y += ROW_H * 2.0 + 28.0;
        y
    }

    pub(super) fn build_shortcuts_tab(
        &self,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> f64 {
        let s = self.snapshot.borrow().settings.clone();
        let trusted = is_accessibility_trusted();
        let mut y = 24.0;
        self.add_heading(
            lang.t("快捷键与自动粘贴", "Shortcuts & Auto-Paste"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        if s.auto_paste && !trusted {
            let banner = self.make_card(y, 102.0, pal, mtm);
            set_view_bg(
                &banner,
                pal.amber_bg.0,
                pal.amber_bg.1,
                pal.amber_bg.2,
                pal.amber_bg.3,
                12.0,
            );
            set_view_border(
                &banner,
                pal.amber_border.0,
                pal.amber_border.1,
                pal.amber_border.2,
                pal.amber_border.3,
                1.0,
            );
            let title = make_label(
                lang.t(
                    "⚠ 辅助功能授权未生效（当前已自动降级为「仅复制」）",
                    "⚠ Accessibility permission missing (degraded to Copy-Only)",
                ),
                CGRect::new(CGPoint::new(16.0, 12.0), CGSize::new(CARD_W - 32.0, 18.0)),
                12.5,
                unsafe { NSFontWeightSemibold },
                &ThemePalette::color(pal.amber_text),
                mtm,
            );
            banner.addSubview(&title);
            let desc = make_multiline_label(
                lang.t(
                    "若刚刚更新了 ad-hoc 版本，请在系统设置「辅助功能」中先取消再重新勾选 Reko，完成后点击右侧重新检测。",
                    "After updating an ad-hoc build, toggle Reko off and back on in System Settings → Accessibility, then recheck.",
                ),
                CGRect::new(CGPoint::new(16.0, 32.0), CGSize::new(CARD_W - 32.0, 32.0)),
                11.0,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_secondary),
                2,
                mtm,
            );
            banner.addSubview(&desc);

            let open_btn = make_pill_button(
                lang.t("打开辅助功能设置", "Open Accessibility"),
                CGRect::new(CGPoint::new(16.0, 68.0), CGSize::new(138.0, 24.0)),
                pal.accent_bg,
                &NSColor::whiteColor(),
                11.0,
                unsafe { NSFontWeightSemibold },
                6.0,
                mtm,
            );
            self.wire_control(&open_btn, ControlAction::OpenAccessibilityPrefs);
            banner.addSubview(&open_btn);

            let recheck_btn = make_pill_button(
                lang.t("重新检测权限", "Recheck Status"),
                CGRect::new(CGPoint::new(162.0, 68.0), CGSize::new(112.0, 24.0)),
                pal.surface_pill,
                &ThemePalette::color(pal.text_primary),
                11.0,
                unsafe { NSFontWeightMedium },
                6.0,
                mtm,
            );
            self.wire_control(&recheck_btn, ControlAction::RecheckAccessibility);
            banner.addSubview(&recheck_btn);

            self.detail_doc.addSubview(&banner);
            y += 116.0;
        }

        // Hotkeys card
        let hk_card = self.make_card(y, ROW_H * 2.0 + 48.0, pal, mtm);
        let rec = self.recording_slot.get();
        self.add_button_row(
            &hk_card,
            lang.t("唤起剪贴板历史浮窗", "Summon Clipboard Panel"),
            if rec == Some(1) {
                lang.t(
                    "请直接按下包含 ⌘ / ⌥ / ⌃ / ⇧ 的新组合键（按 Esc 取消）",
                    "Press a combo with ⌘ / ⌥ / ⌃ / ⇧ (Esc to cancel)",
                )
            } else {
                lang.t(
                    "零权限全局热键 · 点击右侧按钮可随时自定义",
                    "Zero-permission global hotkey · Click to rebind",
                )
            },
            if rec == Some(1) {
                lang.t("正在录制…", "Press Keys…").to_string()
            } else {
                s.summon_hotkey.display_string()
            },
            rec == Some(1),
            0.0,
            pal,
            ControlAction::RecordSummonHotkey,
            mtm,
        );
        self.add_hairline(&hk_card, ROW_H, pal, mtm);
        self.add_button_row(
            &hk_card,
            lang.t("连续粘贴队列（Paste Stack）", "Paste Stack Hotkey"),
            if rec == Some(2) {
                lang.t(
                    "请直接按下包含 ⌘ / ⌥ / ⌃ / ⇧ 的新组合键（按 Esc 取消）",
                    "Press a combo with ⌘ / ⌥ / ⌃ / ⇧ (Esc to cancel)",
                )
            } else {
                lang.t(
                    "未开启时启动队列采集；已开启时依次粘贴下一项",
                    "Starts queue recording, or pops & pastes next item",
                )
            },
            if rec == Some(2) {
                lang.t("正在录制…", "Press Keys…").to_string()
            } else {
                s.stack_hotkey.display_string()
            },
            rec == Some(2),
            ROW_H,
            pal,
            ControlAction::RecordStackHotkey,
            mtm,
        );
        self.add_hairline(&hk_card, ROW_H * 2.0, pal, mtm);
        let reset_btn = make_pill_button(
            lang.t("恢复默认快捷键 (⌥V / ⌃⌥V)", "Reset Defaults (⌥V / ⌃⌥V)"),
            CGRect::new(
                CGPoint::new(16.0, ROW_H * 2.0 + 11.0),
                CGSize::new(200.0, 26.0),
            ),
            pal.surface_pill,
            &ThemePalette::color(pal.text_primary),
            11.5,
            unsafe { NSFontWeightMedium },
            7.0,
            mtm,
        );
        self.wire_control(&reset_btn, ControlAction::ResetDefaultHotkeys);
        hk_card.addSubview(&reset_btn);
        self.detail_doc.addSubview(&hk_card);
        y += ROW_H * 2.0 + 64.0;

        // Auto-paste & plain-text card
        let p_card = self.make_card(y, ROW_H * 3.0, pal, mtm);
        self.add_switch_row(
            &p_card,
            lang.t(
                "选中后自动向原窗口发送 ⌘V 粘贴",
                "Auto-paste (⌘V) into previous app",
            ),
            if trusted {
                lang.t(
                    "已获辅助功能授权 · 双击或回车后自动粘贴到原窗口",
                    "Accessibility granted · Double-click or Enter pastes automatically",
                )
            } else {
                lang.t(
                    "可选增强（需辅助功能权限）；未授权时自动降级为「仅复制」",
                    "Optional (requires Accessibility); degrades cleanly to Copy-Only",
                )
            },
            s.auto_paste,
            0.0,
            pal,
            ControlAction::ToggleAutoPaste,
            mtm,
        );
        self.add_hairline(&p_card, ROW_H, pal, mtm);
        self.add_switch_row(
            &p_card,
            lang.t(
                "回车默认粘贴纯文本（⇧⏎ 保留富文本）",
                "Plain text by default (⇧⏎ for rich text)",
            ),
            lang.t(
                "关闭后互换行为：回车保留原始格式，⇧⏎ 强制纯文本",
                "Turn off to swap: Enter keeps rich formatting, ⇧⏎ pastes plain text",
            ),
            s.plain_text_default,
            ROW_H,
            pal,
            ControlAction::TogglePlainTextDefault,
            mtm,
        );
        self.add_hairline(&p_card, ROW_H * 2.0, pal, mtm);
        self.add_button_row(
            &p_card,
            lang.t("辅助功能权限状态", "Accessibility Permission"),
            if trusted {
                lang.t(
                    "当前状态：已授权（AXIsProcessTrusted = true）",
                    "Status: Granted (AXIsProcessTrusted = true)",
                )
            } else {
                lang.t(
                    "当前状态：未授权（核心剪贴板与 OCR 搜字零权限可用）",
                    "Status: Not granted (core history & OCR work with zero permissions)",
                )
            },
            if trusted {
                lang.t("打开系统设置", "Open Settings").to_string()
            } else {
                lang.t("申请授权", "Grant Access").to_string()
            },
            false,
            ROW_H * 2.0,
            pal,
            if trusted {
                ControlAction::OpenAccessibilityPrefs
            } else {
                ControlAction::PromptAccessibility
            },
            mtm,
        );
        self.detail_doc.addSubview(&p_card);
        y += ROW_H * 3.0 + 28.0;
        y
    }
}
