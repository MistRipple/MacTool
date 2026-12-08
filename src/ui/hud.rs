use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSAppearance, NSAppearanceCustomization,
    NSAppearanceNameVibrantDark, NSAppearanceNameVibrantLight, NSApplication, NSBezelStyle,
    NSButton, NSColor, NSControlSize, NSFont, NSImage, NSImageScaling, NSImageSymbolConfiguration,
    NSImageView, NSSlider, NSTextAlignment, NSTextField, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::NSString;
use objc2_quartz_core::CALayer;

use crate::core::i18n::{Lang, current_lang};

/// Immersive minimalist frosted-glass HUD overlay suite (reactive to Light/Dark & Zh/En):
/// - Top subtle pill (filename, index, dimensions/duration, file size, zoom %)
/// - Auto-hiding bottom floating toolbar capsule for photos (SF Symbols)
/// - Auto-hiding bottom floating video player capsule for videos (play/pause, scrubber, time, mute)
/// - Subtle left/right edge navigation arrows on hover
/// - Transient feedback toast pill
/// - Clean empty-state welcome card when opened without a file
pub struct HudOverlay {
    pub top_pill: Retained<NSVisualEffectView>,
    pub top_label: Retained<NSTextField>,

    pub bottom_bar: Retained<NSVisualEffectView>,
    pub fit_button: Retained<NSButton>,

    pub video_bar: Retained<NSVisualEffectView>,
    pub play_pause_btn: Retained<NSButton>,
    pub video_slider: Retained<NSSlider>,
    pub video_time_label: Retained<NSTextField>,
    pub mute_btn: Retained<NSButton>,
    pub center_play_bg: Retained<NSVisualEffectView>,

    pub left_arrow_bg: Retained<NSVisualEffectView>,
    pub right_arrow_bg: Retained<NSVisualEffectView>,

    pub toast_pill: Retained<NSVisualEffectView>,
    pub toast_label: Retained<NSTextField>,

    pub empty_card: Retained<NSVisualEffectView>,
    pub empty_subtitle: Retained<NSTextField>,
    empty_title: Retained<NSTextField>,
    empty_open_btn: Retained<NSButton>,
    empty_hint: Retained<NSTextField>,

    // References retained for zero-rebuild theme & language updates
    capsules: Vec<Retained<NSVisualEffectView>>,
    symbol_buttons: Vec<Retained<NSButton>>,
    vertical_dividers: Vec<Retained<NSView>>,
    card_divider: Retained<NSView>,
    tooltip_items: Vec<(Retained<NSButton>, &'static str, &'static str)>,

    // Diff caches to avoid redundant AppKit layout, sizeToFit, and SF Symbol allocations
    last_info_text: RefCell<String>,
    last_zoom_label: RefCell<String>,
    last_play_state: Cell<Option<bool>>,
    last_mute_state: Cell<Option<bool>>,
    last_time_text: RefCell<String>,
    last_slider_max: Cell<f64>,
    last_is_dark: Cell<Option<bool>>,
    last_lang: Cell<Option<Lang>>,
    has_custom_empty_subtitle: Cell<bool>,
}

impl HudOverlay {
    pub fn new(
        parent: &NSView,
        target: &AnyObject,
        is_dark: bool,
        mtm: MainThreadMarker,
    ) -> Self {
        let lang = current_lang();
        let vibrant = vibrant_appearance(is_dark);

        let mut capsules: Vec<Retained<NSVisualEffectView>> = Vec::with_capacity(8);
        let mut symbol_buttons: Vec<Retained<NSButton>> = Vec::with_capacity(18);
        let mut vertical_dividers: Vec<Retained<NSView>> = Vec::with_capacity(6);
        let mut tooltip_items: Vec<(Retained<NSButton>, &'static str, &'static str)> =
            Vec::with_capacity(18);

        // 1. Top subtle info pill
        let top_pill = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(360.0, 30.0)),
            15.0,
            vibrant.as_deref(),
            is_dark,
            mtm,
        );
        let top_label = make_label("", 12.0, true, mtm);
        top_label.setFrame(CGRect::new(
            CGPoint::new(14.0, 6.0),
            CGSize::new(332.0, 18.0),
        ));
        top_pill.addSubview(&top_label);
        top_pill.setAlphaValue(0.0);
        top_pill.setHidden(true);
        parent.addSubview(&top_pill);
        capsules.push(top_pill.retain());

        // 2. Bottom floating photo toolbar pill
        let bottom_width = 408.0;
        let bottom_height = 44.0;
        let bottom_bar = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(bottom_width, bottom_height)),
            22.0,
            vibrant.as_deref(),
            is_dark,
            mtm,
        );

        let mut x = 12.0;
        let btn_y = 6.0;
        let btn_s = 32.0;

        let prev_btn = make_symbol_button(
            "chevron.left",
            lang.pick("上一张 (←)", "Previous (←)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloPrevImage:),
            mtm,
        );
        bottom_bar.addSubview(&prev_btn);
        symbol_buttons.push(prev_btn.retain());
        tooltip_items.push((prev_btn, "上一张 (←)", "Previous (←)"));
        x += btn_s + 2.0;

        let next_btn = make_symbol_button(
            "chevron.right",
            lang.pick("下一张 (→)", "Next (→)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloNextImage:),
            mtm,
        );
        bottom_bar.addSubview(&next_btn);
        symbol_buttons.push(next_btn.retain());
        tooltip_items.push((next_btn, "下一张 (→)", "Next (→)"));
        x += btn_s + 8.0;

        let d1 = make_divider(x, 11.0, 22.0, mtm);
        bottom_bar.addSubview(&d1);
        vertical_dividers.push(d1);
        x += 9.0;

        let zoom_out_btn = make_symbol_button(
            "minus.magnifyingglass",
            lang.pick("缩小 (-)", "Zoom Out (-)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloZoomOut:),
            mtm,
        );
        bottom_bar.addSubview(&zoom_out_btn);
        symbol_buttons.push(zoom_out_btn.retain());
        tooltip_items.push((zoom_out_btn, "缩小 (-)", "Zoom Out (-)"));
        x += btn_s + 2.0;

        let fit_button = make_text_button(
            "100%",
            lang.pick("切换适应窗口 / 100% (0 / 1)", "Toggle Fit / 100% (0 / 1)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(54.0, btn_s)),
            target,
            objc2::sel!(veloToggleFitActual:),
            mtm,
        );
        bottom_bar.addSubview(&fit_button);
        symbol_buttons.push(fit_button.retain());
        tooltip_items.push((
            fit_button.retain(),
            "切换适应窗口 / 100% (0 / 1)",
            "Toggle Fit / 100% (0 / 1)",
        ));
        x += 54.0 + 2.0;

        let zoom_in_btn = make_symbol_button(
            "plus.magnifyingglass",
            lang.pick("放大 (+)", "Zoom In (+)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloZoomIn:),
            mtm,
        );
        bottom_bar.addSubview(&zoom_in_btn);
        symbol_buttons.push(zoom_in_btn.retain());
        tooltip_items.push((zoom_in_btn, "放大 (+)", "Zoom In (+)"));
        x += btn_s + 8.0;

        let d2 = make_divider(x, 11.0, 22.0, mtm);
        bottom_bar.addSubview(&d2);
        vertical_dividers.push(d2);
        x += 9.0;

        let rot_l_btn = make_symbol_button(
            "rotate.left",
            lang.pick("逆时针旋转 (Shift+R)", "Rotate Left (Shift+R)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloRotateCCW:),
            mtm,
        );
        bottom_bar.addSubview(&rot_l_btn);
        symbol_buttons.push(rot_l_btn.retain());
        tooltip_items.push((rot_l_btn, "逆时针旋转 (Shift+R)", "Rotate Left (Shift+R)"));
        x += btn_s + 2.0;

        let rot_r_btn = make_symbol_button(
            "rotate.right",
            lang.pick("顺时针旋转 (R)", "Rotate Right (R)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloRotateCW:),
            mtm,
        );
        bottom_bar.addSubview(&rot_r_btn);
        symbol_buttons.push(rot_r_btn.retain());
        tooltip_items.push((rot_r_btn, "顺时针旋转 (R)", "Rotate Right (R)"));
        x += btn_s + 8.0;

        let d3 = make_divider(x, 11.0, 22.0, mtm);
        bottom_bar.addSubview(&d3);
        vertical_dividers.push(d3);
        x += 9.0;

        let finder_btn = make_symbol_button(
            "folder",
            lang.pick("在访达中显示 (⌘R)", "Reveal in Finder (⌘R)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloRevealInFinder:),
            mtm,
        );
        bottom_bar.addSubview(&finder_btn);
        symbol_buttons.push(finder_btn.retain());
        tooltip_items.push((finder_btn, "在访达中显示 (⌘R)", "Reveal in Finder (⌘R)"));
        x += btn_s + 2.0;

        let trash_btn = make_symbol_button(
            "trash",
            lang.pick("移到废纸篓 (Delete)", "Move to Trash (Delete)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloTrashCurrent:),
            mtm,
        );
        bottom_bar.addSubview(&trash_btn);
        symbol_buttons.push(trash_btn.retain());
        tooltip_items.push((trash_btn, "移到废纸篓 (Delete)", "Move to Trash (Delete)"));

        bottom_bar.setAlphaValue(0.0);
        bottom_bar.setHidden(true);
        parent.addSubview(&bottom_bar);
        capsules.push(bottom_bar.retain());

        // 2b. Bottom floating video playback toolbar pill
        let video_bar_width = 528.0;
        let video_bar = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(video_bar_width, bottom_height)),
            22.0,
            vibrant.as_deref(),
            is_dark,
            mtm,
        );

        let mut vx = 12.0;
        let v_prev = make_symbol_button(
            "chevron.left",
            lang.pick("上一个 (←)", "Previous (←)"),
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloPrevImage:),
            mtm,
        );
        video_bar.addSubview(&v_prev);
        symbol_buttons.push(v_prev.retain());
        tooltip_items.push((v_prev, "上一个 (←)", "Previous (←)"));
        vx += btn_s + 2.0;

        let v_next = make_symbol_button(
            "chevron.right",
            lang.pick("下一个 (→)", "Next (→)"),
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloNextImage:),
            mtm,
        );
        video_bar.addSubview(&v_next);
        symbol_buttons.push(v_next.retain());
        tooltip_items.push((v_next, "下一个 (→)", "Next (→)"));
        vx += btn_s + 8.0;

        let vd1 = make_divider(vx, 11.0, 22.0, mtm);
        video_bar.addSubview(&vd1);
        vertical_dividers.push(vd1);
        vx += 9.0;

        let play_pause_btn = make_symbol_button(
            "pause.fill",
            lang.pick("播放 / 暂停 (Space)", "Play / Pause (Space)"),
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloTogglePlayPause:),
            mtm,
        );
        video_bar.addSubview(&play_pause_btn);
        symbol_buttons.push(play_pause_btn.retain());
        tooltip_items.push((
            play_pause_btn.retain(),
            "播放 / 暂停 (Space)",
            "Play / Pause (Space)",
        ));
        vx += btn_s + 6.0;

        let video_slider = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                0.0,
                0.0,
                1.0,
                Some(target),
                Some(objc2::sel!(veloSeekVideo:)),
                mtm,
            )
        };
        video_slider.setControlSize(NSControlSize::Small);
        video_slider.setContinuous(true);
        video_slider.setFrame(CGRect::new(
            CGPoint::new(vx, 13.0),
            CGSize::new(166.0, 18.0),
        ));
        video_bar.addSubview(&video_slider);
        vx += 166.0 + 8.0;

        let video_time_label = make_mono_label("00:00 / 00:00", 11.0, mtm);
        video_time_label.setFrame(CGRect::new(
            CGPoint::new(vx, 14.0),
            CGSize::new(92.0, 16.0),
        ));
        video_bar.addSubview(&video_time_label);
        vx += 92.0 + 4.0;

        let mute_btn = make_symbol_button(
            "speaker.wave.2.fill",
            lang.pick("静音 / 取消静音 (M)", "Mute / Unmute (M)"),
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloToggleMute:),
            mtm,
        );
        video_bar.addSubview(&mute_btn);
        symbol_buttons.push(mute_btn.retain());
        tooltip_items.push((
            mute_btn.retain(),
            "静音 / 取消静音 (M)",
            "Mute / Unmute (M)",
        ));
        vx += btn_s + 8.0;

        let vd2 = make_divider(vx, 11.0, 22.0, mtm);
        video_bar.addSubview(&vd2);
        vertical_dividers.push(vd2);
        vx += 9.0;

        let v_finder = make_symbol_button(
            "folder",
            lang.pick("在访达中显示 (⌘R)", "Reveal in Finder (⌘R)"),
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloRevealInFinder:),
            mtm,
        );
        video_bar.addSubview(&v_finder);
        symbol_buttons.push(v_finder.retain());
        tooltip_items.push((v_finder, "在访达中显示 (⌘R)", "Reveal in Finder (⌘R)"));
        vx += btn_s + 2.0;

        let v_trash = make_symbol_button(
            "trash",
            lang.pick("移到废纸篓 (Delete)", "Move to Trash (Delete)"),
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloTrashCurrent:),
            mtm,
        );
        video_bar.addSubview(&v_trash);
        symbol_buttons.push(v_trash.retain());
        tooltip_items.push((v_trash, "移到废纸篓 (Delete)", "Move to Trash (Delete)"));

        video_bar.setAlphaValue(0.0);
        video_bar.setHidden(true);
        parent.addSubview(&video_bar);
        capsules.push(video_bar.retain());

        // 2c. Centered frosted-glass Play button shown when a video is paused or awaiting manual play
        let center_play_bg = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(72.0, 72.0)),
            36.0,
            vibrant.as_deref(),
            is_dark,
            mtm,
        );
        let center_play_btn = make_large_symbol_button(
            "play.fill",
            lang.pick("播放视频 (Space)", "Play Video (Space)"),
            CGRect::new(CGPoint::new(2.0, 0.0), CGSize::new(70.0, 72.0)),
            28.0,
            target,
            objc2::sel!(veloTogglePlayPause:),
            mtm,
        );
        center_play_bg.addSubview(&center_play_btn);
        symbol_buttons.push(center_play_btn.retain());
        tooltip_items.push((center_play_btn, "播放视频 (Space)", "Play Video (Space)"));
        center_play_bg.setHidden(true);
        parent.addSubview(&center_play_bg);
        capsules.push(center_play_bg.retain());

        // 3. Left & Right subtle edge hover arrows
        let left_arrow_bg = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(42.0, 42.0)),
            21.0,
            vibrant.as_deref(),
            is_dark,
            mtm,
        );
        let left_arrow_btn = make_symbol_button(
            "chevron.left",
            lang.pick("上一个 (←)", "Previous (←)"),
            CGRect::new(CGPoint::ZERO, CGSize::new(42.0, 42.0)),
            target,
            objc2::sel!(veloPrevImage:),
            mtm,
        );
        left_arrow_bg.addSubview(&left_arrow_btn);
        symbol_buttons.push(left_arrow_btn.retain());
        tooltip_items.push((left_arrow_btn, "上一个 (←)", "Previous (←)"));
        left_arrow_bg.setAlphaValue(0.0);
        left_arrow_bg.setHidden(true);
        parent.addSubview(&left_arrow_bg);
        capsules.push(left_arrow_bg.retain());

        let right_arrow_bg = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(42.0, 42.0)),
            21.0,
            vibrant.as_deref(),
            is_dark,
            mtm,
        );
        let right_arrow_btn = make_symbol_button(
            "chevron.right",
            lang.pick("下一个 (→)", "Next (→)"),
            CGRect::new(CGPoint::ZERO, CGSize::new(42.0, 42.0)),
            target,
            objc2::sel!(veloNextImage:),
            mtm,
        );
        right_arrow_bg.addSubview(&right_arrow_btn);
        symbol_buttons.push(right_arrow_btn.retain());
        tooltip_items.push((right_arrow_btn, "下一个 (→)", "Next (→)"));
        right_arrow_bg.setAlphaValue(0.0);
        right_arrow_bg.setHidden(true);
        parent.addSubview(&right_arrow_bg);
        capsules.push(right_arrow_bg.retain());

        // 4. Transient toast pill
        let toast_pill = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 32.0)),
            16.0,
            vibrant.as_deref(),
            is_dark,
            mtm,
        );
        let toast_label = make_label("", 12.5, true, mtm);
        toast_label.setFrame(CGRect::new(
            CGPoint::new(14.0, 7.0),
            CGSize::new(172.0, 18.0),
        ));
        toast_pill.addSubview(&toast_label);
        toast_pill.setAlphaValue(0.0);
        toast_pill.setHidden(true);
        parent.addSubview(&toast_pill);
        capsules.push(toast_pill.retain());

        // 5. Empty welcome card (visible only when no media is loaded)
        let card_w = 388.0;
        let card_h = 292.0;
        let empty_card = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, card_h)),
            24.0,
            vibrant.as_deref(),
            is_dark,
            mtm,
        );

        let app_icon = NSApplication::sharedApplication(mtm)
            .applicationIconImage()
            .or_else(|| {
                let sym = NSString::from_str("photo.on.rectangle.angled");
                NSImage::imageWithSystemSymbolName_accessibilityDescription(&sym, None)
            });
        if let Some(icon_img) = app_icon {
            let icon_view = NSImageView::imageViewWithImage(&icon_img, mtm);
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            icon_view.setFrame(CGRect::new(
                CGPoint::new((card_w - 96.0) * 0.5, 176.0),
                CGSize::new(96.0, 96.0),
            ));
            empty_card.addSubview(&icon_view);
        }

        let empty_title = make_semibold_label("Velo", 24.0, mtm);
        empty_title.setFrame(CGRect::new(
            CGPoint::new(24.0, 140.0),
            CGSize::new(card_w - 48.0, 30.0),
        ));
        empty_card.addSubview(&empty_title);

        let empty_subtitle = make_label(default_welcome_subtitle(lang), 13.0, false, mtm);
        empty_subtitle.setFrame(CGRect::new(
            CGPoint::new(24.0, 114.0),
            CGSize::new(card_w - 48.0, 20.0),
        ));
        empty_card.addSubview(&empty_subtitle);

        let empty_open_btn = unsafe {
            let title = NSString::from_str(lang.pick("打开文件…", "Open File…"));
            let sym_name = NSString::from_str("folder.badge.plus");
            let sym_img =
                NSImage::imageWithSystemSymbolName_accessibilityDescription(&sym_name, None)
                    .and_then(|img| {
                        let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                            13.5,
                            objc2_app_kit::NSFontWeightMedium,
                        );
                        img.imageWithSymbolConfiguration(&cfg)
                    });
            let btn = if let Some(img) = sym_img {
                NSButton::buttonWithTitle_image_target_action(
                    &title,
                    &img,
                    Some(target),
                    Some(objc2::sel!(veloOpenDialog:)),
                    mtm,
                )
            } else {
                NSButton::buttonWithTitle_target_action(
                    &title,
                    Some(target),
                    Some(objc2::sel!(veloOpenDialog:)),
                    mtm,
                )
            };
            btn.setBezelStyle(NSBezelStyle::Push);
            btn.setControlSize(NSControlSize::Large);
            btn.setBezelColor(Some(&NSColor::controlAccentColor()));
            btn.setImageHugsTitle(true);
            btn.setFrame(CGRect::new(
                CGPoint::new((card_w - 156.0) * 0.5, 62.0),
                CGSize::new(156.0, 36.0),
            ));
            btn
        };
        empty_card.addSubview(&empty_open_btn);

        let card_divider = make_horizontal_divider(44.0, 44.0, card_w - 88.0, mtm);
        empty_card.addSubview(&card_divider);

        let empty_hint = make_label(welcome_hint(lang), 11.0, false, mtm);
        empty_hint.setFrame(CGRect::new(
            CGPoint::new(20.0, 18.0),
            CGSize::new(card_w - 40.0, 16.0),
        ));
        empty_card.addSubview(&empty_hint);

        empty_card.setHidden(false);
        parent.addSubview(&empty_card);
        capsules.push(empty_card.retain());

        let hud = Self {
            top_pill,
            top_label,
            bottom_bar,
            fit_button,
            video_bar,
            play_pause_btn,
            video_slider,
            video_time_label,
            mute_btn,
            center_play_bg,
            left_arrow_bg,
            right_arrow_bg,
            toast_pill,
            toast_label,
            empty_card,
            empty_subtitle,
            empty_title,
            empty_open_btn,
            empty_hint,
            capsules,
            symbol_buttons,
            vertical_dividers,
            card_divider,
            tooltip_items,
            last_info_text: RefCell::new(String::new()),
            last_zoom_label: RefCell::new(String::new()),
            last_play_state: Cell::new(None),
            last_mute_state: Cell::new(None),
            last_time_text: RefCell::new(String::new()),
            last_slider_max: Cell::new(-1.0),
            last_is_dark: Cell::new(None),
            last_lang: Cell::new(Some(lang)),
            has_custom_empty_subtitle: Cell::new(false),
        };
        hud.apply_appearance(is_dark);
        hud
    }

    /// Updates all HUD frosted capsules, borders, dividers, labels, and SF Symbol tints
    /// in-place when macOS switches between Light and Dark appearance (diff-cached).
    pub fn apply_appearance(&self, is_dark: bool) {
        if self.last_is_dark.get() == Some(is_dark) {
            return;
        }
        self.last_is_dark.set(Some(is_dark));

        let vibrant = vibrant_appearance(is_dark);
        let border = capsule_border_color(is_dark);
        let v_div_color = if is_dark {
            CGColor::new_generic_rgb(1.0, 1.0, 1.0, 0.16)
        } else {
            CGColor::new_generic_rgb(0.0, 0.0, 0.0, 0.14)
        };
        let h_div_color = if is_dark {
            CGColor::new_generic_rgb(1.0, 1.0, 1.0, 0.09)
        } else {
            CGColor::new_generic_rgb(0.0, 0.0, 0.0, 0.09)
        };

        for cap in &self.capsules {
            cap.setAppearance(vibrant.as_deref());
            if let Some(layer) = cap.layer() {
                layer.setBorderColor(Some(&border));
            }
        }
        for div in &self.vertical_dividers {
            if let Some(layer) = div.layer() {
                layer.setBackgroundColor(Some(&v_div_color));
            }
        }
        if let Some(layer) = self.card_divider.layer() {
            layer.setBackgroundColor(Some(&h_div_color));
        }

        let (primary_text, secondary_text, muted_text, symbol_tint) = if is_dark {
            (
                NSColor::colorWithWhite_alpha(0.96, 0.98),
                NSColor::colorWithWhite_alpha(0.72, 0.96),
                NSColor::colorWithWhite_alpha(0.48, 0.95),
                NSColor::colorWithWhite_alpha(0.96, 0.94),
            )
        } else {
            (
                NSColor::colorWithWhite_alpha(0.10, 0.95),
                NSColor::colorWithWhite_alpha(0.36, 0.94),
                NSColor::colorWithWhite_alpha(0.46, 0.92),
                NSColor::colorWithWhite_alpha(0.12, 0.90),
            )
        };

        self.top_label.setTextColor(Some(&primary_text));
        self.toast_label.setTextColor(Some(&primary_text));
        self.video_time_label.setTextColor(Some(&secondary_text));
        self.empty_title.setTextColor(Some(&primary_text));
        self.empty_subtitle.setTextColor(Some(&secondary_text));
        self.empty_hint.setTextColor(Some(&muted_text));

        for btn in &self.symbol_buttons {
            btn.setContentTintColor(Some(&symbol_tint));
        }
    }

    /// Updates all localized tooltips and welcome card copy in-place (zero rebuild).
    pub fn apply_language(&self, lang: Lang) {
        if self.last_lang.get() == Some(lang) {
            return;
        }
        self.last_lang.set(Some(lang));

        for (btn, zh, en) in &self.tooltip_items {
            let tip = NSString::from_str(lang.pick(zh, en));
            btn.setToolTip(Some(&tip));
        }
        self.empty_open_btn
            .setTitle(&NSString::from_str(lang.pick("打开文件…", "Open File…")));
        self.empty_hint
            .setStringValue(&NSString::from_str(welcome_hint(lang)));
        if !self.has_custom_empty_subtitle.get() {
            self.empty_subtitle
                .setStringValue(&NSString::from_str(default_welcome_subtitle(lang)));
        }
    }

    pub fn layout(&self, bounds: CGRect) {
        let w = bounds.size.width;
        let h = bounds.size.height;

        self.layout_top_pill(bounds);

        let bot_size = self.bottom_bar.frame().size;
        self.bottom_bar.setFrame(CGRect::new(
            CGPoint::new(((w - bot_size.width) * 0.5).round(), 20.0),
            bot_size,
        ));

        let vid_size = self.video_bar.frame().size;
        self.video_bar.setFrame(CGRect::new(
            CGPoint::new(((w - vid_size.width) * 0.5).round(), 20.0),
            vid_size,
        ));

        self.center_play_bg.setFrame(CGRect::new(
            CGPoint::new(((w - 72.0) * 0.5).round(), ((h - 72.0) * 0.5).round()),
            CGSize::new(72.0, 72.0),
        ));

        let arrow_y = ((h - 42.0) * 0.5).round();
        self.left_arrow_bg.setFrame(CGRect::new(
            CGPoint::new(18.0, arrow_y),
            CGSize::new(42.0, 42.0),
        ));
        self.right_arrow_bg.setFrame(CGRect::new(
            CGPoint::new((w - 42.0 - 18.0).max(18.0), arrow_y),
            CGSize::new(42.0, 42.0),
        ));

        let toast_size = self.toast_pill.frame().size;
        self.toast_pill.setFrame(CGRect::new(
            CGPoint::new(((w - toast_size.width) * 0.5).round(), 76.0),
            toast_size,
        ));

        let card_size = self.empty_card.frame().size;
        self.empty_card.setFrame(CGRect::new(
            CGPoint::new(
                ((w - card_size.width) * 0.5).round(),
                ((h - card_size.height) * 0.5).round(),
            ),
            card_size,
        ));
    }

    fn layout_top_pill(&self, bounds: CGRect) {
        let w = bounds.size.width;
        let h = bounds.size.height;
        let top_w = self.top_pill.frame().size.width.min((w - 180.0).max(200.0));
        let top_h = 30.0;
        self.top_pill.setFrame(CGRect::new(
            CGPoint::new(
                ((w - top_w) * 0.5).round(),
                (h - top_h - 12.0).max(8.0).round(),
            ),
            CGSize::new(top_w, top_h),
        ));
        self.top_label.setFrame(CGRect::new(
            CGPoint::new(14.0, 6.0),
            CGSize::new((top_w - 28.0).max(40.0), 18.0),
        ));
    }

    pub fn set_media_mode(&self, is_video: bool) {
        if is_video {
            self.bottom_bar.setAlphaValue(0.0);
            self.bottom_bar.setHidden(true);
        } else {
            self.video_bar.setAlphaValue(0.0);
            self.video_bar.setHidden(true);
            self.center_play_bg.setHidden(true);
        }
    }

    pub fn set_center_play_visible(&self, visible: bool) {
        if self.center_play_bg.isHidden() == visible {
            self.center_play_bg.setHidden(!visible);
        }
    }

    pub fn set_info_text(&self, text: &str, zoom_label: &str, parent_bounds: CGRect) {
        let mut last_info = self.last_info_text.borrow_mut();
        if last_info.as_str() != text {
            *last_info = text.to_string();
            let ns = NSString::from_str(text);
            self.top_label.setStringValue(&ns);
            self.top_label.sizeToFit();
            let needed_w = (self.top_label.frame().size.width + 32.0).clamp(160.0, 760.0);
            self.top_pill.setFrameSize(CGSize::new(needed_w, 30.0));
            self.layout_top_pill(parent_bounds);
        }

        if !zoom_label.is_empty() {
            let mut last_zoom = self.last_zoom_label.borrow_mut();
            if last_zoom.as_str() != zoom_label {
                *last_zoom = zoom_label.to_string();
                let zoom_ns = NSString::from_str(zoom_label);
                self.fit_button.setTitle(&zoom_ns);
            }
        }
    }

    pub fn update_video_controls(
        &self,
        is_playing: bool,
        is_muted: bool,
        current_secs: f64,
        duration_secs: f64,
        time_text: &str,
    ) {
        if self.last_play_state.get() != Some(is_playing) {
            self.last_play_state.set(Some(is_playing));
            set_button_symbol(
                &self.play_pause_btn,
                if is_playing { "pause.fill" } else { "play.fill" },
            );
        }
        if self.last_mute_state.get() != Some(is_muted) {
            self.last_mute_state.set(Some(is_muted));
            set_button_symbol(
                &self.mute_btn,
                if is_muted {
                    "speaker.slash.fill"
                } else {
                    "speaker.wave.2.fill"
                },
            );
        }
        let target_max = if duration_secs.is_finite() && duration_secs > 0.0 {
            duration_secs
        } else {
            1.0
        };
        if (self.last_slider_max.get() - target_max).abs() > 0.01 {
            self.last_slider_max.set(target_max);
            self.video_slider.setMaxValue(target_max);
        }
        let slider_val = if duration_secs.is_finite() && duration_secs > 0.0 {
            current_secs.clamp(0.0, duration_secs)
        } else {
            0.0
        };
        self.video_slider.setDoubleValue(slider_val);

        let mut last_time = self.last_time_text.borrow_mut();
        if last_time.as_str() != time_text {
            *last_time = time_text.to_string();
            let ns = NSString::from_str(time_text);
            self.video_time_label.setStringValue(&ns);
        }
    }

    pub fn set_empty_state(&self, is_empty: bool, subtitle: Option<&str>) {
        self.empty_card.setHidden(!is_empty);
        if let Some(sub) = subtitle {
            self.has_custom_empty_subtitle.set(true);
            let ns = NSString::from_str(sub);
            self.empty_subtitle.setStringValue(&ns);
        } else if is_empty {
            self.has_custom_empty_subtitle.set(false);
            let ns = NSString::from_str(default_welcome_subtitle(current_lang()));
            self.empty_subtitle.setStringValue(&ns);
        } else {
            self.has_custom_empty_subtitle.set(false);
        }
        if is_empty {
            self.center_play_bg.setHidden(true);
            self.set_chrome_visibility(false, false, false, false, false);
        }
    }

    pub fn set_chrome_visibility(
        &self,
        top_visible: bool,
        bottom_visible: bool,
        left_arrow: bool,
        right_arrow: bool,
        is_video: bool,
    ) {
        animate_alpha(&self.top_pill, if top_visible { 1.0 } else { 0.0 }, 0.16);
        let active_bar: &NSView = if is_video {
            &self.video_bar
        } else {
            &self.bottom_bar
        };
        let inactive_bar: &NSView = if is_video {
            &self.bottom_bar
        } else {
            &self.video_bar
        };
        inactive_bar.setAlphaValue(0.0);
        inactive_bar.setHidden(true);
        animate_alpha(active_bar, if bottom_visible { 1.0 } else { 0.0 }, 0.16);
        animate_alpha(
            &self.left_arrow_bg,
            if left_arrow { 0.92 } else { 0.0 },
            0.14,
        );
        animate_alpha(
            &self.right_arrow_bg,
            if right_arrow { 0.92 } else { 0.0 },
            0.14,
        );
    }

    pub fn show_toast(&self, text: &str, parent_bounds: CGRect) {
        let ns = NSString::from_str(text);
        self.toast_label.setStringValue(&ns);
        self.toast_label.sizeToFit();
        let needed_w = (self.toast_label.frame().size.width + 32.0).clamp(110.0, 420.0);
        self.toast_pill.setFrameSize(CGSize::new(needed_w, 32.0));
        self.toast_label.setFrame(CGRect::new(
            CGPoint::new(16.0, 7.0),
            CGSize::new(needed_w - 32.0, 18.0),
        ));
        self.layout(parent_bounds);
        animate_alpha(&self.toast_pill, 1.0, 0.12);
    }

    pub fn hide_toast(&self) {
        animate_alpha(&self.toast_pill, 0.0, 0.25);
    }

    pub fn point_in_bottom_bar(&self, pt: CGPoint, is_video: bool) -> bool {
        let f = if is_video {
            self.video_bar.frame()
        } else {
            self.bottom_bar.frame()
        };
        pt.x >= f.origin.x - 16.0
            && pt.x <= f.origin.x + f.size.width + 16.0
            && pt.y >= f.origin.y - 16.0
            && pt.y <= f.origin.y + f.size.height + 16.0
    }
}

fn default_welcome_subtitle(lang: Lang) -> &'static str {
    lang.pick(
        "拖入图片、视频或文件夹，或按 ⌘O 打开",
        "Drop images, videos, or a folder, or press ⌘O",
    )
}

fn welcome_hint(lang: Lang) -> &'static str {
    lang.pick(
        "HEIC / RAW / PNG / JPG / GIF / MP4 / MOV   |   ← → 翻阅",
        "HEIC / RAW / PNG / JPG / GIF / MP4 / MOV   |   ← → Browse",
    )
}

fn vibrant_appearance(is_dark: bool) -> Option<Retained<NSAppearance>> {
    unsafe {
        if is_dark {
            NSAppearance::appearanceNamed(NSAppearanceNameVibrantDark)
        } else {
            NSAppearance::appearanceNamed(NSAppearanceNameVibrantLight)
        }
    }
}

fn capsule_border_color(is_dark: bool) -> objc2_core_foundation::CFRetained<CGColor> {
    if is_dark {
        CGColor::new_generic_rgb(1.0, 1.0, 1.0, 0.14)
    } else {
        CGColor::new_generic_rgb(0.0, 0.0, 0.0, 0.12)
    }
}

fn animate_alpha(view: &NSView, target_alpha: f64, duration: f64) {
    let hiding = target_alpha <= 0.01;
    if hiding && view.isHidden() && view.alphaValue() <= 0.01 {
        return;
    }
    if !hiding {
        view.setHidden(false);
        if (view.alphaValue() - target_alpha).abs() < 0.01 {
            return;
        }
    }
    let view_ref = view.retain();
    let changes = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
        unsafe { ctx.as_ref() }.setDuration(duration);
        view_ref.animator().setAlphaValue(target_alpha);
    });
    if hiding {
        let view_done = view.retain();
        let completion = RcBlock::new(move || {
            if view_done.alphaValue() <= 0.01 {
                view_done.setHidden(true);
            }
        });
        NSAnimationContext::runAnimationGroup_completionHandler(&changes, Some(&completion));
    } else {
        NSAnimationContext::runAnimationGroup(&changes);
    }
}

fn make_frosted_capsule(
    frame: CGRect,
    corner_radius: f64,
    appearance: Option<&NSAppearance>,
    is_dark: bool,
    mtm: MainThreadMarker,
) -> Retained<NSVisualEffectView> {
    let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
    view.setMaterial(NSVisualEffectMaterial::HUDWindow);
    view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    view.setState(NSVisualEffectState::Active);
    if let Some(app) = appearance {
        view.setAppearance(Some(app));
    }
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(corner_radius);
        layer.setMasksToBounds(true);
        let border = capsule_border_color(is_dark);
        layer.setBorderWidth(0.75);
        layer.setBorderColor(Some(&border));
    }
    view
}

fn make_label(text: &str, size: f64, medium: bool, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let ns = NSString::from_str(text);
    let label = NSTextField::labelWithString(&ns, mtm);
    let font = if medium {
        NSFont::systemFontOfSize_weight(size, unsafe { objc2_app_kit::NSFontWeightMedium })
    } else {
        NSFont::systemFontOfSize(size)
    };
    label.setFont(Some(&font));
    label.setAlignment(NSTextAlignment::Center);
    label.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingMiddle);
    label
}

fn make_semibold_label(text: &str, size: f64, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let ns = NSString::from_str(text);
    let label = NSTextField::labelWithString(&ns, mtm);
    let font =
        NSFont::systemFontOfSize_weight(size, unsafe { objc2_app_kit::NSFontWeightSemibold });
    label.setFont(Some(&font));
    label.setAlignment(NSTextAlignment::Center);
    label
}

fn make_mono_label(text: &str, size: f64, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let ns = NSString::from_str(text);
    let label = NSTextField::labelWithString(&ns, mtm);
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, unsafe {
        objc2_app_kit::NSFontWeightMedium
    });
    label.setFont(Some(&font));
    label.setAlignment(NSTextAlignment::Center);
    label
}

fn set_button_symbol(btn: &NSButton, symbol: &str) {
    let sym_name = NSString::from_str(symbol);
    if let Some(img) =
        NSImage::imageWithSystemSymbolName_accessibilityDescription(&sym_name, None).and_then(
            |img| {
                let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                    14.5,
                    unsafe { objc2_app_kit::NSFontWeightMedium },
                );
                img.imageWithSymbolConfiguration(&cfg)
            },
        )
    {
        btn.setImage(Some(&img));
    }
}

fn make_symbol_button(
    symbol: &str,
    tooltip: &str,
    frame: CGRect,
    target: &AnyObject,
    action: Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    make_large_symbol_button(symbol, tooltip, frame, 14.5, target, action, mtm)
}

fn make_large_symbol_button(
    symbol: &str,
    tooltip: &str,
    frame: CGRect,
    point_size: f64,
    target: &AnyObject,
    action: Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let sym_name = NSString::from_str(symbol);
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&sym_name, None)
        .and_then(|img| {
            let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                point_size,
                unsafe { objc2_app_kit::NSFontWeightMedium },
            );
            img.imageWithSymbolConfiguration(&cfg)
        });

    let btn = if let Some(img) = image {
        unsafe { NSButton::buttonWithImage_target_action(&img, Some(target), Some(action), mtm) }
    } else {
        let fallback = NSString::from_str("▶");
        unsafe {
            NSButton::buttonWithTitle_target_action(&fallback, Some(target), Some(action), mtm)
        }
    };
    btn.setFrame(frame);
    btn.setBordered(false);
    let tip = NSString::from_str(tooltip);
    btn.setToolTip(Some(&tip));
    btn
}

fn make_text_button(
    title: &str,
    tooltip: &str,
    frame: CGRect,
    target: &AnyObject,
    action: Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let title_ns = NSString::from_str(title);
    let btn = unsafe {
        NSButton::buttonWithTitle_target_action(&title_ns, Some(target), Some(action), mtm)
    };
    btn.setFrame(frame);
    btn.setBordered(false);
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(12.0, unsafe {
        objc2_app_kit::NSFontWeightMedium
    });
    btn.setFont(Some(&font));
    let tip = NSString::from_str(tooltip);
    btn.setToolTip(Some(&tip));
    btn
}

fn make_divider(x: f64, y: f64, height: f64, mtm: MainThreadMarker) -> Retained<NSView> {
    let v = NSView::initWithFrame(
        NSView::alloc(mtm),
        CGRect::new(CGPoint::new(x, y), CGSize::new(1.0, height)),
    );
    v.setWantsLayer(true);
    let layer = CALayer::layer();
    v.setLayer(Some(&layer));
    v
}

fn make_horizontal_divider(x: f64, y: f64, width: f64, mtm: MainThreadMarker) -> Retained<NSView> {
    let v = NSView::initWithFrame(
        NSView::alloc(mtm),
        CGRect::new(CGPoint::new(x, y), CGSize::new(width, 1.0)),
    );
    v.setWantsLayer(true);
    let layer = CALayer::layer();
    v.setLayer(Some(&layer));
    v
}
