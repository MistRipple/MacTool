use super::*;

impl SettingsWindowController {
    pub(super) fn add_heading(&self, text: &str, y: f64, pal: ThemePalette, mtm: MainThreadMarker) {
        let lbl = make_label(
            text,
            CGRect::new(CGPoint::new(PAD, y), CGSize::new(CARD_W, 24.0)),
            18.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        self.detail_doc.addSubview(&lbl);
    }

    pub(super) fn make_card(
        &self,
        y: f64,
        h: f64,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> Retained<FlippedView> {
        let card = FlippedView::new(
            CGRect::new(CGPoint::new(PAD, y), CGSize::new(CARD_W, h)),
            mtm,
        );
        set_view_bg(
            &card,
            pal.surface_card.0,
            pal.surface_card.1,
            pal.surface_card.2,
            pal.surface_card.3,
            12.0,
        );
        set_view_border(
            &card,
            pal.surface_card_border.0,
            pal.surface_card_border.1,
            pal.surface_card_border.2,
            pal.surface_card_border.3,
            0.5,
        );
        card
    }

    pub(super) fn add_hairline(
        &self,
        card: &NSView,
        y: f64,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) {
        let line = FlippedView::new(
            CGRect::new(CGPoint::new(16.0, y), CGSize::new(CARD_W - 32.0, 0.5)),
            mtm,
        );
        set_view_bg(
            &line,
            pal.hairline.0,
            pal.hairline.1,
            pal.hairline.2,
            pal.hairline.3,
            0.0,
        );
        card.addSubview(&line);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_switch_row(
        &self,
        card: &NSView,
        title: &str,
        sub: &str,
        on: bool,
        y: f64,
        pal: ThemePalette,
        action: ControlAction,
        mtm: MainThreadMarker,
    ) {
        let tl = make_label(
            title,
            CGRect::new(
                CGPoint::new(16.0, y + 10.0),
                CGSize::new(CARD_W - 86.0, 18.0),
            ),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        let sl = make_label(
            sub,
            CGRect::new(
                CGPoint::new(16.0, y + 31.0),
                CGSize::new(CARD_W - 86.0, 15.0),
            ),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        let sw = NSSwitch::initWithFrame(
            mtm.alloc::<NSSwitch>(),
            CGRect::new(
                CGPoint::new(CARD_W - 56.0, y + 17.0),
                CGSize::new(40.0, 24.0),
            ),
        );
        sw.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.wire_control(&sw, action);
        card.addSubview(&tl);
        card.addSubview(&sl);
        card.addSubview(&sw);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_popup_row(
        &self,
        card: &NSView,
        title: &str,
        sub: &str,
        options: &[&str],
        selected_idx: isize,
        y: f64,
        pal: ThemePalette,
        action: ControlAction,
        mtm: MainThreadMarker,
    ) {
        let popup_w = 200.0;
        let text_w = CARD_W - popup_w - 36.0;
        let tl = make_label(
            title,
            CGRect::new(CGPoint::new(16.0, y + 10.0), CGSize::new(text_w, 18.0)),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        let sl = make_label(
            sub,
            CGRect::new(CGPoint::new(16.0, y + 31.0), CGSize::new(text_w, 15.0)),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        let pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc::<NSPopUpButton>(),
            CGRect::new(
                CGPoint::new(CARD_W - popup_w - 16.0, y + 16.0),
                CGSize::new(popup_w, 26.0),
            ),
            false,
        );
        for opt in options {
            pop.addItemWithTitle(&NSString::from_str(opt));
        }
        pop.selectItemAtIndex(selected_idx);
        self.wire_control(&pop, action);
        card.addSubview(&tl);
        card.addSubview(&sl);
        card.addSubview(&pop);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_button_row(
        &self,
        card: &NSView,
        title: &str,
        sub: &str,
        btn_title: String,
        highlight: bool,
        y: f64,
        pal: ThemePalette,
        action: ControlAction,
        mtm: MainThreadMarker,
    ) {
        let btn_w = 132.0;
        let text_w = CARD_W - btn_w - 36.0;
        let tl = make_label(
            title,
            CGRect::new(CGPoint::new(16.0, y + 10.0), CGSize::new(text_w, 18.0)),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        let sl = make_label(
            sub,
            CGRect::new(CGPoint::new(16.0, y + 31.0), CGSize::new(text_w, 15.0)),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        let btn_bg = if highlight {
            pal.accent_bg
        } else {
            pal.surface_pill
        };
        let btn_fg = if highlight {
            NSColor::whiteColor()
        } else {
            ThemePalette::color(pal.text_primary)
        };
        let btn = make_pill_button(
            &btn_title,
            CGRect::new(
                CGPoint::new(CARD_W - btn_w - 16.0, y + 15.0),
                CGSize::new(btn_w, 28.0),
            ),
            btn_bg,
            &btn_fg,
            11.5,
            unsafe { NSFontWeightSemibold },
            7.0,
            mtm,
        );
        set_button_title_color(
            &btn,
            &btn_title,
            11.5,
            unsafe { NSFontWeightSemibold },
            &btn_fg,
        );
        self.wire_control(&btn, action);
        card.addSubview(&tl);
        card.addSubview(&sl);
        card.addSubview(&btn);
    }
}
