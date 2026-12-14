use super::*;

impl HistoryPanelView {
    pub(super) fn rebuild_preview(&self, mtm: MainThreadMarker) {
        self.dispatch_table
            .borrow_mut()
            .clear(ButtonRegion::Preview);
        if self.edit_mode.get() {
            if let Some(tv) = self.inline_text_view.borrow().as_ref() {
                *self.draft.borrow_mut() = Some(tv.string().to_string());
            }
        } else {
            self.draft.borrow_mut().take();
        }
        clear_subviews(&self.preview_pane);
        *self.inline_text_view.borrow_mut() = None;

        if self.layout_mode.get() != LayoutMode::VerticalSplit {
            return;
        }
        let lang = self.lang.get();
        let pal = self.palette(mtm);
        let w = self.preview_pane.frame().size.width;
        let h = self.preview_pane.frame().size.height;

        let Some(row) = self.selected_row() else {
            // Balanced preview empty state instead of a blank void box
            let cy = (h * 0.40).max(60.0);
            if let Some(img) = sf_symbol("sparkles.rectangle.stack", 28.0) {
                img.setTemplate(true);
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(
                        CGPoint::new((w - 32.0) * 0.5, cy - 38.0),
                        CGSize::new(32.0, 32.0),
                    ),
                );
                iv.setContentTintColor(Some(&ThemePalette::color(pal.text_tertiary)));
                iv.setImage(Some(&img));
                self.preview_pane.addSubview(&iv);
            }
            let t = make_label(
                lang.t("详情与预览区", "Preview & Actions"),
                CGRect::new(CGPoint::new(20.0, cy + 2.0), CGSize::new(w - 40.0, 20.0)),
                13.5,
                unsafe { NSFontWeightSemibold },
                &ThemePalette::color(pal.text_secondary),
                mtm,
            );
            t.setAlignment(NSTextAlignment::Center);
            self.preview_pane.addSubview(&t);

            let desc = make_multiline_label(
                lang.t(
                    "单击左侧条目可在此查看全文、大图与 Vision 离线 OCR 文字\n双击条目或按 ⏎ 立即粘贴 · 按住条目可直接拖出到其他应用",
                    "Click an item on the left to inspect text, images & Vision OCR\nDouble-click or press ⏎ to paste · Drag cards into any app",
                ),
                CGRect::new(CGPoint::new(24.0, cy + 28.0), CGSize::new(w - 48.0, 42.0)),
                11.5,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_tertiary),
                3,
                mtm,
            );
            desc.setAlignment(NSTextAlignment::Center);
            self.preview_pane.addSubview(&desc);
            return;
        };

        let expanded = self.expanded.borrow();
        let item = expanded.as_ref().unwrap_or(&row.summary);
        let clipped = row.clipped && expanded.is_none() && !self.edit_mode.get();
        let draft = self.draft.borrow();
        let editor_text = draft.as_deref().unwrap_or(&item.plain_text);
        let pad = 14.0;
        let now = now_unix_secs();
        let mut y = 12.0;

        if let Some(icon) = self.load_app_icon(&item.source_bundle_id) {
            let iv = NSImageView::initWithFrame(
                mtm.alloc::<NSImageView>(),
                CGRect::new(CGPoint::new(pad, y), CGSize::new(22.0, 22.0)),
            );
            iv.setImage(Some(&icon));
            self.preview_pane.addSubview(&iv);
        }
        let header_title = format!(
            "{} · {}",
            if item.source_app_name.is_empty() {
                lang.kind_label(item.kind)
            } else {
                &item.source_app_name
            },
            lang.format_relative_time(item.last_used_at, now)
        );
        let hl = make_label(
            &header_title,
            CGRect::new(
                CGPoint::new(pad + 28.0, y + 2.0),
                CGSize::new((w - 258.0).max(80.0), 18.0),
            ),
            12.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        self.preview_pane.addSubview(&hl);

        // Header action buttons (right to left)
        let mut rx = w - pad;
        if self.edit_mode.get() {
            let cancel = make_pill_button(
                lang.t("取消", "Cancel"),
                CGRect::new(CGPoint::new(rx - 48.0, y), CGSize::new(48.0, 24.0)),
                pal.surface_pill,
                &ThemePalette::color(pal.text_primary),
                11.0,
                unsafe { NSFontWeightMedium },
                6.0,
                mtm,
            );
            self.bind_btn(
                ButtonRegion::Preview,
                &cancel,
                TargetPayload::CancelInlineEdit,
            );
            self.preview_pane.addSubview(&cancel);
            rx -= 54.0;

            let save = make_pill_button(
                lang.t("保存", "Save"),
                CGRect::new(CGPoint::new(rx - 48.0, y), CGSize::new(48.0, 24.0)),
                pal.surface_pill,
                &ThemePalette::color(pal.text_primary),
                11.0,
                unsafe { NSFontWeightSemibold },
                6.0,
                mtm,
            );
            self.bind_btn(
                ButtonRegion::Preview,
                &save,
                TargetPayload::SaveInlineEdit { and_paste: false },
            );
            self.preview_pane.addSubview(&save);
            rx -= 54.0;

            let sp_w = match lang {
                Lang::Zh => 76.0,
                Lang::En => 88.0,
            };
            let save_paste = make_pill_button(
                lang.t("保存并粘贴", "Save & Paste"),
                CGRect::new(CGPoint::new(rx - sp_w, y), CGSize::new(sp_w, 24.0)),
                pal.accent_bg,
                &NSColor::whiteColor(),
                11.0,
                unsafe { NSFontWeightSemibold },
                6.0,
                mtm,
            );
            self.bind_btn(
                ButtonRegion::Preview,
                &save_paste,
                TargetPayload::SaveInlineEdit { and_paste: true },
            );
            self.preview_pane.addSubview(&save_paste);
        } else {
            // Primary Paste / Copy CTA button
            let primary_lbl = if self.auto_paste_enabled.get() && self.tcc_trusted.get() {
                lang.t("粘贴", "Paste")
            } else {
                lang.t("复制", "Copy")
            };
            let primary_btn = make_pill_button(
                primary_lbl,
                CGRect::new(CGPoint::new(rx - 52.0, y), CGSize::new(52.0, 24.0)),
                pal.accent_bg,
                &NSColor::whiteColor(),
                11.0,
                unsafe { NSFontWeightSemibold },
                6.0,
                mtm,
            );
            self.bind_btn(
                ButtonRegion::Preview,
                &primary_btn,
                TargetPayload::Action(HistoryAction::ActivateItem {
                    id: item.id,
                    shift_pressed: false,
                    copy_only: false,
                }),
            );
            self.preview_pane.addSubview(&primary_btn);
            rx -= 58.0;

            let note_lbl = if item.note.trim().is_empty() {
                lang.t("备注", "Note")
            } else {
                lang.t("改备注", "Note")
            };
            let note_btn = make_pill_button(
                note_lbl,
                CGRect::new(CGPoint::new(rx - 48.0, y), CGSize::new(48.0, 24.0)),
                pal.surface_pill,
                &ThemePalette::color(pal.text_primary),
                11.0,
                unsafe { NSFontWeightMedium },
                6.0,
                mtm,
            );
            self.bind_btn(
                ButtonRegion::Preview,
                &note_btn,
                TargetPayload::Action(HistoryAction::PromptNote(item.id)),
            );
            self.preview_pane.addSubview(&note_btn);
            rx -= 54.0;

            if item.is_text_editable() {
                let edit_btn = make_pill_button(
                    lang.t("编辑", "Edit"),
                    CGRect::new(CGPoint::new(rx - 46.0, y), CGSize::new(46.0, 24.0)),
                    pal.surface_pill,
                    &ThemePalette::color(pal.text_primary),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.bind_btn(
                    ButtonRegion::Preview,
                    &edit_btn,
                    TargetPayload::EnterInlineEdit,
                );
                self.preview_pane.addSubview(&edit_btn);
                rx -= 52.0;
            } else if item.kind == ClipKind::Image {
                let save_btn = make_pill_button(
                    lang.t("另存为", "Save"),
                    CGRect::new(CGPoint::new(rx - 52.0, y), CGSize::new(52.0, 24.0)),
                    pal.surface_pill,
                    &ThemePalette::color(pal.text_primary),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.bind_btn(
                    ButtonRegion::Preview,
                    &save_btn,
                    TargetPayload::Action(HistoryAction::SaveImageAs(item.id)),
                );
                self.preview_pane.addSubview(&save_btn);
                rx -= 58.0;
            } else if item.kind == ClipKind::File
                && let Some(first) = item.file_paths.first()
            {
                let reveal = make_pill_button(
                    lang.t("Finder", "Reveal"),
                    CGRect::new(CGPoint::new(rx - 56.0, y), CGSize::new(56.0, 24.0)),
                    pal.surface_pill,
                    &ThemePalette::color(pal.text_primary),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.bind_btn(
                    ButtonRegion::Preview,
                    &reveal,
                    TargetPayload::Action(HistoryAction::RevealInFinder(first.clone())),
                );
                self.preview_pane.addSubview(&reveal);
                rx -= 62.0;
            }

            let pin_fg = if item.is_pinned {
                ThemePalette::color(pal.amber_text)
            } else {
                ThemePalette::color(pal.text_primary)
            };
            let pin_btn = make_pill_button(
                if item.is_pinned {
                    lang.t("已置顶", "Pinned")
                } else {
                    lang.t("置顶", "Pin")
                },
                CGRect::new(CGPoint::new(rx - 50.0, y), CGSize::new(50.0, 24.0)),
                if item.is_pinned {
                    pal.amber_bg
                } else {
                    pal.surface_pill
                },
                &pin_fg,
                11.0,
                unsafe { NSFontWeightMedium },
                6.0,
                mtm,
            );
            self.bind_btn(
                ButtonRegion::Preview,
                &pin_btn,
                TargetPayload::Action(HistoryAction::TogglePinItem(item.id)),
            );
            self.preview_pane.addSubview(&pin_btn);
        }

        y += 32.0;

        if !item.note.trim().is_empty() {
            let note_bar = FlippedView::new(
                CGRect::new(CGPoint::new(pad, y), CGSize::new(w - pad * 2.0, 26.0)),
                mtm,
            );
            set_view_bg(
                &note_bar,
                pal.accent_soft_bg.0,
                pal.accent_soft_bg.1,
                pal.accent_soft_bg.2,
                pal.accent_soft_bg.3,
                7.0,
            );
            let nl = make_label(
                &format!("{}{}", lang.t("备注：", "Note: "), item.note.trim()),
                CGRect::new(
                    CGPoint::new(10.0, 4.0),
                    CGSize::new(w - pad * 2.0 - 20.0, 18.0),
                ),
                12.0,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.accent_text),
                mtm,
            );
            note_bar.addSubview(&nl);
            self.preview_pane.addSubview(&note_bar);
            y += 32.0;
        }

        let footer_reserve = 28.0;
        let body_h = (h - y - footer_reserve - 6.0).max(80.0);

        match item.kind {
            ClipKind::Image => {
                let ocr_box_h = 114.0_f64.min(body_h * 0.40);
                let img_h = (body_h - ocr_box_h - 10.0).max(80.0);

                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new(pad, y), CGSize::new(w - pad * 2.0, img_h)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(8.0);
                    l.setMasksToBounds(true);
                }
                self.show_image(item, &iv, false, mtm);
                self.preview_pane.addSubview(&iv);

                let ocr_y = y + img_h + 8.0;
                let ocr_box = FlippedView::new(
                    CGRect::new(
                        CGPoint::new(pad, ocr_y),
                        CGSize::new(w - pad * 2.0, ocr_box_h),
                    ),
                    mtm,
                );
                set_view_bg(
                    &ocr_box,
                    pal.surface_subtle.0,
                    pal.surface_subtle.1,
                    pal.surface_subtle.2,
                    pal.surface_subtle.3,
                    8.0,
                );
                set_view_border(
                    &ocr_box,
                    pal.surface_card_border.0,
                    pal.surface_card_border.1,
                    pal.surface_card_border.2,
                    pal.surface_card_border.3,
                    0.5,
                );

                let ocr_header_txt = match item.ocr_status {
                    OcrStatus::Pending => {
                        lang.t("Vision 离线 OCR：后台识别中…", "Vision OCR: Recognizing…")
                    }
                    OcrStatus::Done if !item.ocr_text.trim().is_empty() => lang.t(
                        "Vision 离线 OCR（可直接框选复制）",
                        "Vision OCR (Selectable Text)",
                    ),
                    OcrStatus::Done => lang.t(
                        "Vision 离线 OCR：未检测到文字",
                        "Vision OCR: No text detected",
                    ),
                    OcrStatus::Failed => lang.t("Vision 离线 OCR：识别失败", "Vision OCR: Failed"),
                    OcrStatus::NotApplicable => {
                        lang.t("Vision 离线 OCR：已关闭", "Vision OCR: Disabled")
                    }
                };
                let ohl = make_label(
                    ocr_header_txt,
                    CGRect::new(
                        CGPoint::new(10.0, 6.0),
                        CGSize::new(w - pad * 2.0 - 118.0, 16.0),
                    ),
                    10.5,
                    unsafe { NSFontWeightSemibold },
                    &ThemePalette::color(pal.accent_text),
                    mtm,
                );
                ocr_box.addSubview(&ohl);

                if !item.ocr_text.trim().is_empty() {
                    let copy_ocr = make_pill_button(
                        lang.t("复制图中文字", "Copy OCR Text"),
                        CGRect::new(
                            CGPoint::new(w - pad * 2.0 - 98.0, 4.0),
                            CGSize::new(90.0, 20.0),
                        ),
                        pal.accent_bg,
                        &NSColor::whiteColor(),
                        10.5,
                        unsafe { NSFontWeightMedium },
                        5.0,
                        mtm,
                    );
                    self.bind_btn(
                        ButtonRegion::Preview,
                        &copy_ocr,
                        TargetPayload::Action(HistoryAction::CopyOcrText(item.id)),
                    );
                    ocr_box.addSubview(&copy_ocr);

                    let ocr_sv = self.text_view(
                        CGRect::new(
                            CGPoint::new(6.0, 26.0),
                            CGSize::new(w - pad * 2.0 - 12.0, (ocr_box_h - 32.0).max(32.0)),
                        ),
                        &item.ocr_text,
                        false,
                        pal,
                        mtm,
                    );
                    ocr_box.addSubview(&ocr_sv.0);
                }
                self.preview_pane.addSubview(&ocr_box);
            }
            ClipKind::Color => {
                if let Some(c) = item.parsed_color() {
                    let swatch = FlippedView::new(
                        CGRect::new(CGPoint::new(pad, y), CGSize::new(w - pad * 2.0, 110.0)),
                        mtm,
                    );
                    swatch.setWantsLayer(true);
                    if let Some(l) = swatch.layer() {
                        l.setBackgroundColor(Some(&ns_color_from_parsed(c).CGColor()));
                        l.setCornerRadius(12.0);
                        l.setMasksToBounds(true);
                    }
                    set_view_border(
                        &swatch,
                        pal.window_border.0,
                        pal.window_border.1,
                        pal.window_border.2,
                        0.28,
                        1.0,
                    );
                    self.preview_pane.addSubview(&swatch);

                    let info = format!(
                        "{}{}\nHEX: {}\nRGB: rgb({}, {}, {})",
                        lang.t("原始值：", "Value: "),
                        item.plain_text.trim(),
                        c.hex_string(),
                        c.r,
                        c.g,
                        c.b
                    );
                    let (sv, tv) = self.text_view(
                        CGRect::new(
                            CGPoint::new(pad, y + 122.0),
                            CGSize::new(w - pad * 2.0, (body_h - 122.0).max(60.0)),
                        ),
                        if self.edit_mode.get() {
                            editor_text
                        } else {
                            &info
                        },
                        self.edit_mode.get(),
                        pal,
                        mtm,
                    );
                    self.preview_pane.addSubview(&sv);
                    if self.edit_mode.get() {
                        if let Some(win) = tv.window() {
                            win.makeFirstResponder(Some(&tv));
                        }
                        *self.inline_text_view.borrow_mut() = Some(tv);
                    }
                }
            }
            _ => {
                let mut text_y = y;
                let mut text_h = body_h;
                if item.kind == ClipKind::Link && !self.edit_mode.get() {
                    let open_btn = make_pill_button(
                        lang.t("在默认浏览器中打开链接 ↗", "Open in Browser ↗"),
                        CGRect::new(CGPoint::new(pad, text_y), CGSize::new(186.0, 24.0)),
                        pal.green_bg,
                        &ThemePalette::color(pal.green_text),
                        11.5,
                        unsafe { NSFontWeightMedium },
                        7.0,
                        mtm,
                    );
                    self.bind_btn(
                        ButtonRegion::Preview,
                        &open_btn,
                        TargetPayload::Action(HistoryAction::OpenUrl(item.id)),
                    );
                    self.preview_pane.addSubview(&open_btn);
                    text_y += 32.0;
                    text_h = (text_h - 32.0).max(60.0);
                }

                let (sv, tv) = self.text_view(
                    CGRect::new(
                        CGPoint::new(pad, text_y),
                        CGSize::new(w - pad * 2.0, text_h),
                    ),
                    editor_text,
                    self.edit_mode.get(),
                    pal,
                    mtm,
                );
                self.preview_pane.addSubview(&sv);
                if self.edit_mode.get() {
                    set_view_border(
                        &sv,
                        pal.surface_selected_border.0,
                        pal.surface_selected_border.1,
                        pal.surface_selected_border.2,
                        pal.surface_selected_border.3,
                        1.5,
                    );
                    if let Some(win) = self.preview_pane.window() {
                        win.makeFirstResponder(Some(&tv));
                    }
                    *self.inline_text_view.borrow_mut() = Some(tv);
                }
            }
        }

        if clipped {
            let button = make_pill_button(
                lang.t("查看全文", "Full text"),
                CGRect::new(CGPoint::new(w - pad - 88., h - 30.), CGSize::new(88., 22.)),
                pal.green_bg,
                &ThemePalette::color(pal.green_text),
                11.,
                unsafe { NSFontWeightMedium },
                6.,
                mtm,
            );
            self.bind_btn(ButtonRegion::Preview, &button, TargetPayload::Expand);
            self.preview_pane.addSubview(&button);
        }
        let meta_str = match (lang, item.kind) {
            _ if clipped => format!(
                "{} · {}",
                lang.t("节选", "Excerpt"),
                format_byte_size(item.byte_size)
            ),
            (Lang::Zh, ClipKind::Image) => format!(
                "{} × {} px · {} · 复制 {} 次",
                item.width,
                item.height,
                format_byte_size(item.byte_size),
                item.copy_count
            ),
            (Lang::En, ClipKind::Image) => format!(
                "{} × {} px · {} · {}× copied",
                item.width,
                item.height,
                format_byte_size(item.byte_size),
                item.copy_count
            ),
            (Lang::Zh, ClipKind::File) => format!(
                "{} 个路径{} · 复制 {} 次",
                item.file_paths.len(),
                if item.missing_files_count() > 0 {
                    "（部分已失效）"
                } else {
                    ""
                },
                item.copy_count
            ),
            (Lang::En, ClipKind::File) => format!(
                "{} path(s){} · {}× copied",
                item.file_paths.len(),
                if item.missing_files_count() > 0 {
                    " (missing)"
                } else {
                    ""
                },
                item.copy_count
            ),
            (Lang::Zh, _) => format!(
                "{} 字符 · {} 行 · {} · 复制 {} 次",
                item.plain_text.chars().count(),
                item.plain_text.lines().count().max(1),
                format_byte_size(item.byte_size),
                item.copy_count
            ),
            (Lang::En, _) => format!(
                "{} chars · {} lines · {} · {}× copied",
                item.plain_text.chars().count(),
                item.plain_text.lines().count().max(1),
                format_byte_size(item.byte_size),
                item.copy_count
            ),
        };
        let ml = make_label(
            &meta_str,
            CGRect::new(
                CGPoint::new(pad, h - 24.0),
                CGSize::new(w - pad * 2.0 - if clipped { 94. } else { 0. }, 16.0),
            ),
            10.5,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_tertiary),
            mtm,
        );
        self.preview_pane.addSubview(&ml);
    }
}
