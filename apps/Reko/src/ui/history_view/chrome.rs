use super::*;

impl HistoryPanelView {
    pub(super) fn relayout_chrome(&self, size: CGSize, mtm: MainThreadMarker) {
        let w = size.width;
        let h = size.height;
        let pad = 14.0;
        let lang = self.lang.get();

        // Top right buttons (right to left)
        let btn_y = 14.0;
        let mut right_x = w - pad;
        let (sw, pw, stw, lw) = match lang {
            Lang::Zh => (64.0, 50.0, 62.0, 56.0),
            Lang::En => (78.0, 50.0, 66.0, 66.0),
        };
        for (btn, bw) in [
            (&self.settings_btn, sw),
            (&self.pin_win_btn, pw),
            (&self.stack_btn, stw),
            (&self.layout_btn, lw),
        ] {
            right_x -= bw;
            btn.setFrame(CGRect::new(
                CGPoint::new(right_x, btn_y),
                CGSize::new(bw, 28.0),
            ));
            right_x -= 6.0;
        }

        let search_w = (right_x - pad - 4.0).max(80.0);
        self.search_capsule.setFrame(CGRect::new(
            CGPoint::new(pad, 12.0),
            CGSize::new(search_w, 32.0),
        ));
        self.search_field.setFrame(CGRect::new(
            CGPoint::new(31.0, 6.0),
            CGSize::new((search_w - 60.0).max(20.0), 20.0),
        ));
        self.search_clear_btn.setFrame(CGRect::new(
            CGPoint::new(search_w - 26.0, 6.0),
            CGSize::new(20.0, 20.0),
        ));

        self.filter_scroll.setFrame(CGRect::new(
            CGPoint::new(pad, 50.0),
            CGSize::new(w - pad * 2.0, 28.0),
        ));
        self.top_hairline.setFrame(CGRect::new(
            CGPoint::new(pad, 83.0),
            CGSize::new(w - pad * 2.0, 0.5),
        ));

        let body_y = 90.0;
        let footer_h = 34.0;
        let body_h = (h - body_y - footer_h - 8.0).max(120.0);

        match self.layout_mode.get() {
            LayoutMode::VerticalSplit => {
                let list_w = 352.0_f64.min((w - pad * 2.0 - 12.0) * 0.45);
                let prev_x = pad + list_w + 12.0;
                let prev_w = (w - prev_x - pad).max(200.0);
                self.list_scroll.setFrame(CGRect::new(
                    CGPoint::new(pad, body_y),
                    CGSize::new(list_w, body_h),
                ));
                self.list_scroll.setHasVerticalScroller(true);
                self.list_scroll.setHasHorizontalScroller(false);
                self.preview_pane.setHidden(false);
                self.preview_pane.setFrame(CGRect::new(
                    CGPoint::new(prev_x, body_y),
                    CGSize::new(prev_w, body_h),
                ));
            }
            LayoutMode::VerticalCompact => {
                self.list_scroll.setFrame(CGRect::new(
                    CGPoint::new(pad, body_y),
                    CGSize::new(w - pad * 2.0, body_h),
                ));
                self.list_scroll.setHasVerticalScroller(true);
                self.list_scroll.setHasHorizontalScroller(false);
                self.preview_pane.setHidden(true);
            }
            LayoutMode::HorizontalBottom => {
                self.list_scroll.setFrame(CGRect::new(
                    CGPoint::new(pad, body_y),
                    CGSize::new(w - pad * 2.0, body_h),
                ));
                self.list_scroll.setHasVerticalScroller(false);
                self.list_scroll.setHasHorizontalScroller(true);
                self.preview_pane.setHidden(true);
            }
        }

        self.bottom_hairline.setFrame(CGRect::new(
            CGPoint::new(pad, h - footer_h - 2.0),
            CGSize::new(w - pad * 2.0, 0.5),
        ));
        self.footer_bar.setFrame(CGRect::new(
            CGPoint::new(pad, h - footer_h + 2.0),
            CGSize::new(w - pad * 2.0, 26.0),
        ));
        let tcc_w = 224.0;
        let hint_w = (w - pad * 2.0 - tcc_w - 8.0).max(120.0);
        self.footer_hint_lbl.setFrame(CGRect::new(
            CGPoint::new(2.0, 4.0),
            CGSize::new(hint_w, 18.0),
        ));
        self.footer_tcc_btn.setFrame(CGRect::new(
            CGPoint::new(w - pad * 2.0 - tcc_w, 2.0),
            CGSize::new(tcc_w, 22.0),
        ));

        self.refresh_chrome_buttons(mtm);
    }

    pub(super) fn refresh_chrome_buttons(&self, mtm: MainThreadMarker) {
        self.dispatch_table.borrow_mut().clear(ButtonRegion::Chrome);
        let lang = self.lang.get();
        let pal = self.palette(mtm);

        // Theme-reactive window chrome surfaces
        set_view_border(
            &self.root,
            pal.window_border.0,
            pal.window_border.1,
            pal.window_border.2,
            pal.window_border.3,
            1.0,
        );
        set_view_bg(
            &self.search_capsule,
            pal.surface_input.0,
            pal.surface_input.1,
            pal.surface_input.2,
            pal.surface_input.3,
            10.0,
        );
        set_view_border(
            &self.search_capsule,
            pal.surface_card_border.0,
            pal.surface_card_border.1,
            pal.surface_card_border.2,
            pal.surface_card_border.3,
            0.75,
        );
        self.search_icon
            .setContentTintColor(Some(&ThemePalette::color(pal.text_secondary)));
        self.search_field
            .setTextColor(Some(&ThemePalette::color(pal.text_primary)));
        self.search_field
            .setPlaceholderString(Some(&NSString::from_str(lang.t(
                "搜索剪贴板、拼音首字母、图片 OCR 文字…",
                "Search history, Pinyin initials, or image OCR text…",
            ))));
        self.bind_btn(
            ButtonRegion::Chrome,
            &self.search_clear_btn,
            TargetPayload::ClearSearch,
        );

        set_view_bg(
            &self.top_hairline,
            pal.hairline.0,
            pal.hairline.1,
            pal.hairline.2,
            pal.hairline.3,
            0.0,
        );
        set_view_bg(
            &self.bottom_hairline,
            pal.hairline.0,
            pal.hairline.1,
            pal.hairline.2,
            pal.hairline.3,
            0.0,
        );
        set_view_bg(
            &self.preview_pane,
            pal.surface_card.0,
            pal.surface_card.1,
            pal.surface_card.2,
            pal.surface_card.3,
            12.0,
        );
        set_view_border(
            &self.preview_pane,
            pal.surface_card_border.0,
            pal.surface_card_border.1,
            pal.surface_card_border.2,
            pal.surface_card_border.3,
            0.5,
        );

        let mode_title = match (lang, self.layout_mode.get()) {
            (Lang::Zh, LayoutMode::VerticalSplit) => "双栏",
            (Lang::Zh, LayoutMode::VerticalCompact) => "单栏",
            (Lang::Zh, LayoutMode::HorizontalBottom) => "横栏",
            (Lang::En, LayoutMode::VerticalSplit) => "Split",
            (Lang::En, LayoutMode::VerticalCompact) => "Compact",
            (Lang::En, LayoutMode::HorizontalBottom) => "Bottom",
        };
        set_view_bg(
            &self.layout_btn,
            pal.surface_pill.0,
            pal.surface_pill.1,
            pal.surface_pill.2,
            pal.surface_pill.3,
            8.0,
        );
        set_button_title_color(
            &self.layout_btn,
            mode_title,
            11.5,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
        );
        self.bind_btn(
            ButtonRegion::Chrome,
            &self.layout_btn,
            TargetPayload::Action(HistoryAction::CycleLayoutMode),
        );

        let stack_active = self.paste_stack_active.get();
        let stack_title = if stack_active {
            format!(
                "{} {}",
                lang.t("队列", "Stack"),
                self.paste_stack_count.get()
            )
        } else {
            lang.t("队列", "Stack").to_string()
        };
        if stack_active {
            set_view_bg(&self.stack_btn, 0.16, 0.72, 0.48, 0.90, 8.0);
            set_button_title_color(
                &self.stack_btn,
                &stack_title,
                11.5,
                unsafe { NSFontWeightSemibold },
                &NSColor::whiteColor(),
            );
        } else {
            set_view_bg(
                &self.stack_btn,
                pal.surface_pill.0,
                pal.surface_pill.1,
                pal.surface_pill.2,
                pal.surface_pill.3,
                8.0,
            );
            set_button_title_color(
                &self.stack_btn,
                &stack_title,
                11.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.text_primary),
            );
        }
        self.bind_btn(
            ButtonRegion::Chrome,
            &self.stack_btn,
            TargetPayload::Action(HistoryAction::TogglePasteStackMode),
        );

        let pinned_win = self.pin_window_active.get();
        let pin_title = if pinned_win {
            lang.t("已钉", "Pinned")
        } else {
            lang.t("钉住", "Pin")
        };
        if pinned_win {
            set_view_bg(
                &self.pin_win_btn,
                pal.accent_bg.0,
                pal.accent_bg.1,
                pal.accent_bg.2,
                pal.accent_bg.3,
                8.0,
            );
            set_button_title_color(
                &self.pin_win_btn,
                pin_title,
                11.5,
                unsafe { NSFontWeightSemibold },
                &NSColor::whiteColor(),
            );
        } else {
            set_view_bg(
                &self.pin_win_btn,
                pal.surface_pill.0,
                pal.surface_pill.1,
                pal.surface_pill.2,
                pal.surface_pill.3,
                8.0,
            );
            set_button_title_color(
                &self.pin_win_btn,
                pin_title,
                11.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.text_primary),
            );
        }
        self.bind_btn(
            ButtonRegion::Chrome,
            &self.pin_win_btn,
            TargetPayload::Action(HistoryAction::TogglePinWindow),
        );

        set_view_bg(
            &self.settings_btn,
            pal.accent_soft_bg.0,
            pal.accent_soft_bg.1,
            pal.accent_soft_bg.2,
            pal.accent_soft_bg.3,
            8.0,
        );
        set_button_title_color(
            &self.settings_btn,
            lang.t("⚙ 设置", "⚙ Settings"),
            11.5,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.accent_text),
        );
        self.bind_btn(
            ButtonRegion::Chrome,
            &self.settings_btn,
            TargetPayload::Action(HistoryAction::OpenSettings),
        );

        // Footer hint reflecting clear single-select / double-click-or-Return paste UX
        let hint = match (lang, self.plain_text_default.get()) {
            (Lang::Zh, true) => "单击预览 · 双击或 ⏎ 纯文本粘贴 · ⇧⏎ 原格式 · ⌘1-9 速选 · ⌘, 设置",
            (Lang::Zh, false) => "单击预览 · 双击或 ⏎ 原格式粘贴 · ⇧⏎ 纯文本 · ⌘1-9 速选 · ⌘, 设置",
            (Lang::En, true) => {
                "Click preview · Double-click / ⏎ Plain Paste · ⇧⏎ Rich · ⌘1-9 · ⌘, Settings"
            }
            (Lang::En, false) => {
                "Click preview · Double-click / ⏎ Paste · ⇧⏎ Plain · ⌘1-9 · ⌘, Settings"
            }
        };
        self.footer_hint_lbl
            .setTextColor(Some(&ThemePalette::color(pal.text_tertiary)));
        self.footer_hint_lbl
            .setStringValue(&NSString::from_str(hint));

        let auto_on = self.auto_paste_enabled.get();
        let trusted = self.tcc_trusted.get();
        if auto_on && !trusted {
            set_button_title_color(
                &self.footer_tcc_btn,
                lang.t("⚠ 自动粘贴需重授权（仅复制）", "⚠ Re-authorize Auto-Paste"),
                10.5,
                unsafe { NSFontWeightSemibold },
                &ThemePalette::color(pal.amber_text),
            );
            set_view_bg(
                &self.footer_tcc_btn,
                pal.amber_bg.0,
                pal.amber_bg.1,
                pal.amber_bg.2,
                pal.amber_bg.3,
                6.0,
            );
            self.bind_btn(
                ButtonRegion::Chrome,
                &self.footer_tcc_btn,
                TargetPayload::Action(HistoryAction::OpenAccessibilityFix),
            );
        } else if auto_on && trusted {
            set_button_title_color(
                &self.footer_tcc_btn,
                lang.t("● 自动粘贴已就绪", "● Auto-Paste Ready"),
                10.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.green_text),
            );
            set_view_bg(
                &self.footer_tcc_btn,
                pal.green_bg.0,
                pal.green_bg.1,
                pal.green_bg.2,
                pal.green_bg.3,
                6.0,
            );
            self.bind_btn(
                ButtonRegion::Chrome,
                &self.footer_tcc_btn,
                TargetPayload::Action(HistoryAction::OpenSettings),
            );
        } else {
            set_button_title_color(
                &self.footer_tcc_btn,
                lang.t("仅复制模式 · 开启自动粘贴", "Copy-Only · Enable Auto-Paste"),
                10.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.accent_text),
            );
            set_view_bg(
                &self.footer_tcc_btn,
                pal.surface_pill.0,
                pal.surface_pill.1,
                pal.surface_pill.2,
                pal.surface_pill.3,
                6.0,
            );
            self.bind_btn(
                ButtonRegion::Chrome,
                &self.footer_tcc_btn,
                TargetPayload::Action(HistoryAction::OpenAccessibilityFix),
            );
        }
    }

    pub(super) fn rebuild_filter_bar(&self, mtm: MainThreadMarker) {
        self.dispatch_table
            .borrow_mut()
            .clear(ButtonRegion::Filters);
        clear_subviews(&self.filter_doc);
        let active = self.active_filter.get();
        let lang = self.lang.get();
        let pal = self.palette(mtm);

        let mut x = 0.0_f64;
        let built_ins: [(&str, FilterTab); 5] = [
            (lang.t("全部", "All"), FilterTab::All),
            (lang.t("文本", "Text"), FilterTab::Text),
            (lang.t("图片", "Images"), FilterTab::Image),
            (lang.t("文件", "Files"), FilterTab::File),
            (lang.t("置顶", "Pinned"), FilterTab::Pinned),
        ];

        for (title, tab) in built_ins {
            let is_sel = active == tab;
            let bw = (title.chars().count() as f64 * 12.0 + 24.0).max(50.0);
            let bg = if is_sel {
                pal.accent_bg
            } else {
                pal.surface_pill
            };
            let fg = if is_sel {
                NSColor::whiteColor()
            } else {
                ThemePalette::color(pal.text_primary)
            };
            let btn = make_pill_button(
                title,
                CGRect::new(CGPoint::new(x, 2.0), CGSize::new(bw, 24.0)),
                bg,
                &fg,
                11.5,
                unsafe {
                    if is_sel {
                        NSFontWeightSemibold
                    } else {
                        NSFontWeightMedium
                    }
                },
                12.0,
                mtm,
            );
            self.bind_btn(
                ButtonRegion::Filters,
                &btn,
                TargetPayload::Action(HistoryAction::FilterChanged(tab)),
            );
            self.filter_doc.addSubview(&btn);
            x += bw + 6.0;
        }

        for pb in self.pinboards.borrow().iter() {
            let tab = FilterTab::Pinboard(pb.id);
            let is_sel = active == tab;
            let label = format!("● {}", pb.name);
            let bw = (label.chars().count() as f64 * 11.5 + 24.0).clamp(60.0, 160.0);
            let bg = if is_sel {
                pal.accent_bg
            } else {
                pal.surface_pill
            };
            let fg = if is_sel {
                NSColor::whiteColor()
            } else {
                ns_color_from_hex(&pb.color_hex)
            };
            let btn = make_pill_button(
                &label,
                CGRect::new(CGPoint::new(x, 2.0), CGSize::new(bw, 24.0)),
                bg,
                &fg,
                11.5,
                unsafe {
                    if is_sel {
                        NSFontWeightSemibold
                    } else {
                        NSFontWeightMedium
                    }
                },
                12.0,
                mtm,
            );
            self.bind_btn(
                ButtonRegion::Filters,
                &btn,
                TargetPayload::Action(HistoryAction::FilterChanged(tab)),
            );
            self.filter_doc.addSubview(&btn);
            x += bw + 6.0;
        }

        let add_title = lang.t("+ 分组", "+ Board");
        let add_w = match lang {
            Lang::Zh => 60.0,
            Lang::En => 68.0,
        };
        let add_btn = make_pill_button(
            add_title,
            CGRect::new(CGPoint::new(x, 2.0), CGSize::new(add_w, 24.0)),
            pal.surface_card,
            &ThemePalette::color(pal.text_secondary),
            11.0,
            unsafe { NSFontWeightMedium },
            12.0,
            mtm,
        );
        self.bind_btn(
            ButtonRegion::Filters,
            &add_btn,
            TargetPayload::Action(HistoryAction::PromptCreatePinboard),
        );
        self.filter_doc.addSubview(&add_btn);
        x += add_w + 6.0;

        self.filter_doc.setFrame(CGRect::new(
            CGPoint::ZERO,
            CGSize::new(x.max(self.filter_scroll.frame().size.width), 28.0),
        ));
    }
}
