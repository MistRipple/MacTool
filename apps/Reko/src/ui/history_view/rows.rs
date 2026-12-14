use super::*;

define_class!(
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<std::rc::Weak<HistoryPanelView>>]
    pub(super) struct HistoryScroll;
    unsafe impl NSObjectProtocol for HistoryScroll {}
    impl HistoryScroll {
        #[unsafe(method(reflectScrolledClipView:))]
        fn reflect(&self,clip:&objc2_app_kit::NSClipView) {
            let _:()=unsafe{msg_send![super(self),reflectScrolledClipView:clip]};
            if let Some(owner)=self.ivars().borrow().upgrade(){
                owner.render_visible_rows(MainThreadMarker::from(self));
            }
        }
    }
);

impl HistoryScroll {
    pub(super) fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(RefCell::default());
        unsafe { msg_send![super(this),initWithFrame:frame] }
    }
}

#[derive(Clone, Copy)]
struct Geometry {
    horizontal: bool,
    viewport: CGSize,
    card: CGSize,
}

impl Geometry {
    fn new(mode: LayoutMode, viewport: CGSize) -> Self {
        let horizontal = mode == LayoutMode::HorizontalBottom;
        let card = if horizontal {
            CGSize::new(240., (viewport.height - 8.).max(168.))
        } else {
            CGSize::new((viewport.width - 4.).max(200.), 62.)
        };
        Self {
            horizontal,
            viewport,
            card,
        }
    }
    fn stride(self) -> f64 {
        if self.horizontal {
            self.card.width + 10.
        } else {
            self.card.height + 6.
        }
    }
    fn document(self, count: usize) -> CGSize {
        let end = self.stride() * count as f64;
        if self.horizontal {
            CGSize::new(end.max(self.viewport.width), self.card.height + 4.)
        } else {
            CGSize::new(self.card.width, (end + 2.).max(self.viewport.height))
        }
    }
    fn frame(self, index: usize) -> CGRect {
        let start = self.stride() * index as f64;
        CGRect::new(
            if self.horizontal {
                CGPoint::new(start, 2.)
            } else {
                CGPoint::new(0., start + 2.)
            },
            self.card,
        )
    }
    fn visible(self, rect: CGRect, count: usize) -> std::ops::Range<usize> {
        let (start, len) = if self.horizontal {
            (rect.origin.x, rect.size.width)
        } else {
            (rect.origin.y - 2., rect.size.height)
        };
        let first = (start / self.stride()).floor() as usize;
        let end = ((start + len) / self.stride()).ceil() as usize;
        first.saturating_sub(2).min(count)..end.saturating_add(2).min(count)
    }
}

impl HistoryPanelView {
    pub(super) fn rebuild_list(self: &Rc<Self>, mtm: MainThreadMarker) {
        self.rendering.set(true);
        clear_subviews(&self.list_doc);
        self.card_views.borrow_mut().clear();

        let items = self.items.borrow();
        let mode = self.layout_mode.get();
        let lang = self.lang.get();
        let pal = self.palette(mtm);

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
            self.rendering.set(false);
            return;
        }

        let sel_idx = self.selected_idx.get().min(items.len() - 1);
        self.selected_idx.set(sel_idx);

        let geometry = Geometry::new(mode, self.list_scroll.frame().size);
        self.list_doc
            .setFrame(CGRect::new(CGPoint::ZERO, geometry.document(items.len())));
        if let Some(origin) = self.resume_scroll.take() {
            self.list_doc.scrollPoint(origin);
        }
        self.rendering.set(false);
        self.render_visible_rows(mtm);
    }

    pub(super) fn reveal_selection(self: &Rc<Self>, idx: usize, mtm: MainThreadMarker) {
        let geometry = Geometry::new(self.layout_mode.get(), self.list_scroll.frame().size);
        self.list_doc.scrollRectToVisible(geometry.frame(idx));
        self.render_visible_rows(mtm);
    }

    fn render_visible_rows(self: &Rc<Self>, mtm: MainThreadMarker) {
        if self.rendering.replace(true) {
            return;
        }
        self.sync_rows(mtm);
        self.rendering.set(false);
    }

    fn sync_rows(self: &Rc<Self>, mtm: MainThreadMarker) {
        let items = self.items.borrow();
        if items.is_empty() {
            return;
        }
        let geometry = Geometry::new(self.layout_mode.get(), self.list_scroll.frame().size);
        let range = geometry.visible(self.list_scroll.contentView().bounds(), items.len());
        let mut cards = self.card_views.borrow_mut();
        if cards.len() == range.len() && cards.keys().copied().eq(range.clone()) {
            return;
        }
        cards.retain(|idx, card| {
            if range.contains(idx) {
                true
            } else {
                card.removeFromSuperview();
                false
            }
        });
        let lang = self.lang.get();
        let now = now_unix_secs();
        let pal = self.palette(mtm);
        let sel_idx = self.selected_idx.get();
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

        for idx in range {
            let std::collections::btree_map::Entry::Vacant(entry) = cards.entry(idx) else {
                continue;
            };
            let row = &items[idx];
            let item = &row.summary;
            let drag_text = if item.kind == ClipKind::Image {
                &item.ocr_text
            } else {
                &item.plain_text
            };
            let card = ClipCardView::new(
                geometry.frame(idx),
                item.id,
                idx,
                (!row.clipped && !drag_text.is_empty()).then(|| drag_text.clone()),
                row.clipped
                    .then(|| (self.db.clone(), item.content_hash.clone())),
                self.drag_paths(item),
                idx == sel_idx,
                pal,
                on_select.clone(),
                on_activate.clone(),
                on_menu.clone(),
                mtm,
            );
            if geometry.horizontal {
                self.populate_horizontal_card(
                    &card,
                    item,
                    idx,
                    geometry.card.width,
                    geometry.card.height,
                    now,
                    lang,
                    pal,
                    mtm,
                );
            } else {
                self.populate_vertical_row(
                    &card,
                    item,
                    idx,
                    geometry.card.width,
                    now,
                    lang,
                    pal,
                    mtm,
                );
            }
            self.list_doc.addSubview(&card);
            entry.insert(card);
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
                self.show_image(item, &iv, true, mtm);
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
                self.show_image(item, &iv, true, mtm);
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
        } else if self.items.borrow().get(idx).is_some_and(|r| r.clipped) {
            format_byte_size(item.byte_size)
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn viewport_covers_partial_rows_and_bounds_live_cards_in_all_layouts() {
        for mode in [
            LayoutMode::VerticalCompact,
            LayoutMode::VerticalSplit,
            LayoutMode::HorizontalBottom,
        ] {
            let size = CGSize::new(980., 460.);
            let grid = Geometry::new(mode, size);
            let doc = grid.document(150);
            for i in 0..150 {
                let frame = grid.frame(i);
                assert!(frame.origin.x + frame.size.width <= doc.width);
                assert!(frame.origin.y + frame.size.height <= doc.height);
                let visible = grid.visible(CGRect::new(frame.origin, size), 150);
                assert!(visible.contains(&i));
                assert!(visible.len() <= 12);
            }
            assert!(grid.visible(CGRect::new(CGPoint::ZERO, size), 0).is_empty());
            assert_eq!(
                grid.visible(CGRect::new(CGPoint::new(-20., -20.), size), 150)
                    .start,
                0
            );
        }
    }
}
