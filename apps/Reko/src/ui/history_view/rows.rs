use super::*;

impl HistoryPanelView {
    pub(super) fn rebuild_list(self: &Rc<Self>, mtm: MainThreadMarker) {
        clear_subviews(&self.list_doc);
        self.card_views.borrow_mut().clear();

        let items = self.items.borrow();
        let mode = self.layout_mode.get();
        let lang = self.lang.get();
        let pal = self.palette(mtm);
        let now = now_unix_secs();

        if items.is_empty() {
            let area = self.list_scroll.frame().size;
            self.list_doc.setFrame(CGRect::new(CGPoint::ZERO, area));
            let cy = (area.height * 0.38).max(40.0);
            if let Some(img) = sf_symbol("doc.on.clipboard", 28.0) {
                img.setTemplate(true);
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(
                        CGPoint::new((area.width - 32.0) * 0.5, cy - 36.0),
                        CGSize::new(32.0, 32.0),
                    ),
                );
                iv.setContentTintColor(Some(&ThemePalette::color(pal.text_tertiary)));
                iv.setImage(Some(&img));
                self.list_doc.addSubview(&iv);
            }
            let title = make_label(
                lang.t("暂无匹配的剪贴板记录", "No Matching Clipboard Items"),
                CGRect::new(
                    CGPoint::new(16.0, cy + 4.0),
                    CGSize::new(area.width - 32.0, 20.0),
                ),
                13.5,
                unsafe { NSFontWeightSemibold },
                &ThemePalette::color(pal.text_secondary),
                mtm,
            );
            title.setAlignment(NSTextAlignment::Center);
            self.list_doc.addSubview(&title);

            let sub = make_multiline_label(
                lang.t(
                    "复制任意文本、截图、文件或色值\n将自动采集并支持全文与 OCR 搜字",
                    "Copy any text, screenshot, file, or color\nto capture and search instantly",
                ),
                CGRect::new(
                    CGPoint::new(20.0, cy + 28.0),
                    CGSize::new(area.width - 40.0, 34.0),
                ),
                11.5,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_tertiary),
                2,
                mtm,
            );
            sub.setAlignment(NSTextAlignment::Center);
            self.list_doc.addSubview(&sub);
            return;
        }

        let sel_idx = self.selected_idx.get().min(items.len() - 1);
        self.selected_idx.set(sel_idx);

        let weak_self = Rc::downgrade(self);
        let on_select: SelectCb = Rc::new(move |idx: usize| {
            if let Some(v) = weak_self.upgrade()
                && let Some(m) = MainThreadMarker::new()
            {
                v.select_index(idx, m);
            }
        });

        let act_cb = self.on_action.clone();
        let on_activate: ActivateCb = Rc::new(move |id: i64, shift: bool| {
            act_cb(HistoryAction::ActivateItem {
                id,
                shift_pressed: shift,
                copy_only: false,
            });
        });

        let weak_menu = Rc::downgrade(self);
        let on_menu: MenuCb = Rc::new(move |id: i64| {
            let v = weak_menu.upgrade()?;
            let m = MainThreadMarker::new()?;
            Some(v.build_context_menu(id, m))
        });

        if mode == LayoutMode::HorizontalBottom {
            let card_w = 240.0;
            let card_h = (self.list_scroll.frame().size.height - 8.0).max(168.0);
            let gap = 10.0;
            let mut x = 0.0_f64;

            for (idx, item) in items.iter().enumerate() {
                let (drag_text, drag_file) = self.drag_payload_for(item);
                let card = ClipCardView::new(
                    CGRect::new(CGPoint::new(x, 2.0), CGSize::new(card_w, card_h)),
                    item.id,
                    idx,
                    drag_text,
                    drag_file,
                    idx == sel_idx,
                    pal,
                    on_select.clone(),
                    on_activate.clone(),
                    on_menu.clone(),
                    mtm,
                );
                self.populate_horizontal_card(
                    &card, item, idx, card_w, card_h, now, lang, pal, mtm,
                );
                self.list_doc.addSubview(&card);
                self.card_views.borrow_mut().push(card);
                x += card_w + gap;
            }
            self.list_doc.setFrame(CGRect::new(
                CGPoint::ZERO,
                CGSize::new(x.max(self.list_scroll.frame().size.width), card_h + 4.0),
            ));
        } else {
            let list_w = (self.list_scroll.frame().size.width - 4.0).max(200.0);
            let row_h = 62.0;
            let gap = 6.0;
            let mut y = 2.0_f64;

            for (idx, item) in items.iter().enumerate() {
                let (drag_text, drag_file) = self.drag_payload_for(item);
                let card = ClipCardView::new(
                    CGRect::new(CGPoint::new(0.0, y), CGSize::new(list_w, row_h)),
                    item.id,
                    idx,
                    drag_text,
                    drag_file,
                    idx == sel_idx,
                    pal,
                    on_select.clone(),
                    on_activate.clone(),
                    on_menu.clone(),
                    mtm,
                );
                self.populate_vertical_row(&card, item, idx, list_w, now, lang, pal, mtm);
                self.list_doc.addSubview(&card);
                self.card_views.borrow_mut().push(card);
                y += row_h + gap;
            }
            self.list_doc.setFrame(CGRect::new(
                CGPoint::ZERO,
                CGSize::new(list_w, y.max(self.list_scroll.frame().size.height)),
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn populate_vertical_row(
        &self,
        card: &NSView,
        item: &ClipItem,
        idx: usize,
        w: f64,
        now: i64,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) {
        let mut text_x = 12.0;

        match item.kind {
            ClipKind::Color => {
                if let Some(c) = item.parsed_color() {
                    let swatch = FlippedView::new(
                        CGRect::new(CGPoint::new(10.0, 13.0), CGSize::new(36.0, 36.0)),
                        mtm,
                    );
                    swatch.setWantsLayer(true);
                    if let Some(l) = swatch.layer() {
                        l.setBackgroundColor(Some(&ns_color_from_parsed(c).CGColor()));
                        l.setCornerRadius(8.0);
                        l.setMasksToBounds(true);
                    }
                    set_view_border(
                        &swatch,
                        pal.window_border.0,
                        pal.window_border.1,
                        pal.window_border.2,
                        0.35,
                        1.0,
                    );
                    card.addSubview(&swatch);
                    text_x = 56.0;
                }
            }
            ClipKind::Image => {
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new(10.0, 9.0), CGSize::new(44.0, 44.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(7.0);
                    l.setMasksToBounds(true);
                }
                if let Some(img) = self.load_thumbnail_image(item) {
                    iv.setImage(Some(&img));
                }
                card.addSubview(&iv);
                text_x = 64.0;
            }
            ClipKind::File => {
                if let Some(first) = item.file_paths.first() {
                    let iv = NSImageView::initWithFrame(
                        mtm.alloc::<NSImageView>(),
                        CGRect::new(CGPoint::new(10.0, 13.0), CGSize::new(34.0, 34.0)),
                    );
                    iv.setImage(Some(&icon_for_file_path(first)));
                    card.addSubview(&iv);
                    text_x = 52.0;
                }
            }
            _ => {
                if let Some(icon) = self.load_app_icon(&item.source_bundle_id) {
                    let iv = NSImageView::initWithFrame(
                        mtm.alloc::<NSImageView>(),
                        CGRect::new(CGPoint::new(10.0, 15.0), CGSize::new(30.0, 30.0)),
                    );
                    iv.setImage(Some(&icon));
                    card.addSubview(&iv);
                    text_x = 48.0;
                }
            }
        }

        let right_reserve = if idx < 9 { 42.0 } else { 14.0 };
        let title_w = (w - text_x - right_reserve).max(80.0);

        let prefix = if item.is_pinned { "★ " } else { "" };
        let title_text = format!("{prefix}{}", item.display_title());
        let title_lbl = make_label(
            &title_text,
            CGRect::new(CGPoint::new(text_x, 10.0), CGSize::new(title_w, 19.0)),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        card.addSubview(&title_lbl);

        let mut meta_parts = Vec::new();
        if !item.note.trim().is_empty() && item.kind != ClipKind::Image {
            meta_parts.push(truncate_chars(item.plain_text.trim(), 22));
        }
        if item.kind == ClipKind::Image && !item.ocr_text.trim().is_empty() {
            meta_parts.push(format!("OCR: {}", truncate_chars(item.ocr_text.trim(), 20)));
        } else if item.kind == ClipKind::Link {
            if let Some(host) = extract_url_host(&item.plain_text) {
                meta_parts.push(host);
            }
        } else if item.kind == ClipKind::File && item.missing_files_count() > 0 {
            meta_parts.push(lang.t("⚠ 原文件已移除", "⚠ File missing").to_string());
        } else if !item.source_app_name.is_empty() {
            meta_parts.push(item.source_app_name.clone());
        }
        meta_parts.push(lang.format_relative_time(item.last_used_at, now));
        if item.kind == ClipKind::Rtf {
            meta_parts.push("RTF".to_string());
        }

        let sub_lbl = make_label(
            &meta_parts.join(" · "),
            CGRect::new(CGPoint::new(text_x, 34.0), CGSize::new(title_w, 16.0)),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        card.addSubview(&sub_lbl);

        if idx < 9 {
            let badge = make_label(
                &format!("⌘{}", idx + 1),
                CGRect::new(CGPoint::new(w - 38.0, 21.0), CGSize::new(30.0, 18.0)),
                10.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.text_tertiary),
                mtm,
            );
            badge.setAlignment(NSTextAlignment::Right);
            card.addSubview(&badge);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn populate_horizontal_card(
        &self,
        card: &NSView,
        item: &ClipItem,
        idx: usize,
        w: f64,
        h: f64,
        now: i64,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) {
        let header = FlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(w, 36.0)), mtm);
        let alpha = if pal.is_dark { 0.34 } else { 0.22 };
        let (hr, hg, hb, ha) = match item.kind {
            ClipKind::Image => (0.20, 0.56, 0.88, alpha),
            ClipKind::Link => (0.18, 0.68, 0.54, alpha),
            ClipKind::File => (0.84, 0.56, 0.16, alpha),
            ClipKind::Color => (0.58, 0.34, 0.84, alpha),
            _ => pal.surface_pill,
        };
        set_view_bg(&header, hr, hg, hb, ha, 0.0);

        if let Some(icon) = self.load_app_icon(&item.source_bundle_id) {
            let iv = NSImageView::initWithFrame(
                mtm.alloc::<NSImageView>(),
                CGRect::new(CGPoint::new(10.0, 8.0), CGSize::new(20.0, 20.0)),
            );
            iv.setImage(Some(&icon));
            header.addSubview(&iv);
        }
        let app_text = if !item.source_app_name.is_empty() {
            item.source_app_name.clone()
        } else {
            lang.kind_label(item.kind).to_string()
        };
        let app_lbl = make_label(
            &format!("{}{app_text}", if item.is_pinned { "★ " } else { "" }),
            CGRect::new(CGPoint::new(36.0, 9.0), CGSize::new(w - 94.0, 18.0)),
            12.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        header.addSubview(&app_lbl);

        let time_lbl = make_label(
            &lang.format_relative_time(item.last_used_at, now),
            CGRect::new(CGPoint::new(w - 64.0, 10.0), CGSize::new(54.0, 16.0)),
            10.5,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        time_lbl.setAlignment(NSTextAlignment::Right);
        header.addSubview(&time_lbl);
        card.addSubview(&header);

        let body_y = 44.0;
        let body_h = (h - body_y - 28.0).max(60.0);
        match item.kind {
            ClipKind::Image => {
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new(10.0, body_y), CGSize::new(w - 20.0, body_h)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(8.0);
                    l.setMasksToBounds(true);
                }
                if let Some(img) = self.load_thumbnail_image(item) {
                    iv.setImage(Some(&img));
                }
                card.addSubview(&iv);
            }
            ClipKind::Color => {
                if let Some(c) = item.parsed_color() {
                    let swatch = FlippedView::new(
                        CGRect::new(
                            CGPoint::new(12.0, body_y),
                            CGSize::new(w - 24.0, (body_h - 26.0).max(40.0)),
                        ),
                        mtm,
                    );
                    swatch.setWantsLayer(true);
                    if let Some(l) = swatch.layer() {
                        l.setBackgroundColor(Some(&ns_color_from_parsed(c).CGColor()));
                        l.setCornerRadius(10.0);
                        l.setMasksToBounds(true);
                    }
                    card.addSubview(&swatch);
                    let hex_lbl = make_label(
                        item.plain_text.trim(),
                        CGRect::new(
                            CGPoint::new(12.0, body_y + body_h - 22.0),
                            CGSize::new(w - 24.0, 18.0),
                        ),
                        12.5,
                        unsafe { NSFontWeightSemibold },
                        &ThemePalette::color(pal.text_primary),
                        mtm,
                    );
                    card.addSubview(&hex_lbl);
                }
            }
            _ => {
                let body_text = if !item.note.trim().is_empty() {
                    format!(
                        "{}\n{}",
                        item.note.trim(),
                        truncate_chars(&item.plain_text, 240)
                    )
                } else {
                    truncate_chars(&item.plain_text, 280)
                };
                let lbl = make_multiline_label(
                    &body_text,
                    CGRect::new(CGPoint::new(12.0, body_y), CGSize::new(w - 24.0, body_h)),
                    12.5,
                    unsafe { NSFontWeightRegular },
                    &ThemePalette::color(pal.text_primary),
                    6,
                    mtm,
                );
                card.addSubview(&lbl);
            }
        }

        let foot_text = if item.kind == ClipKind::Image {
            if !item.ocr_text.trim().is_empty() {
                format!(
                    "{}×{} · {}",
                    item.width,
                    item.height,
                    lang.t("已识别文字", "OCR Indexed")
                )
            } else {
                format!(
                    "{}×{} · {}",
                    item.width,
                    item.height,
                    format_byte_size(item.byte_size)
                )
            }
        } else {
            match lang {
                Lang::Zh => format!("{} 字符", item.plain_text.chars().count()),
                Lang::En => format!("{} chars", item.plain_text.chars().count()),
            }
        };
        let fl = make_label(
            &foot_text,
            CGRect::new(CGPoint::new(12.0, h - 22.0), CGSize::new(w - 52.0, 16.0)),
            10.5,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_tertiary),
            mtm,
        );
        card.addSubview(&fl);

        if idx < 9 {
            let kb = make_label(
                &format!("⌘{}", idx + 1),
                CGRect::new(CGPoint::new(w - 38.0, h - 22.0), CGSize::new(28.0, 16.0)),
                10.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.text_tertiary),
                mtm,
            );
            kb.setAlignment(NSTextAlignment::Right);
            card.addSubview(&kb);
        }
    }
}
