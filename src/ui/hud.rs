use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSAppearance, NSAppearanceCustomization,
    NSAppearanceNameVibrantDark, NSApplication, NSBezelStyle, NSButton, NSColor, NSControlSize,
    NSFont, NSImage, NSImageScaling, NSImageSymbolConfiguration, NSImageView, NSSlider,
    NSTextAlignment, NSTextField, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::NSString;
use objc2_quartz_core::CALayer;

/// Immersive minimalist frosted-glass HUD overlay suite:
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

    // Diff caches to avoid redundant AppKit layout, sizeToFit, and SF Symbol allocations
    last_info_text: RefCell<String>,
    last_zoom_label: RefCell<String>,
    last_play_state: Cell<Option<bool>>,
    last_mute_state: Cell<Option<bool>>,
    last_time_text: RefCell<String>,
    last_slider_max: Cell<f64>,
}

impl HudOverlay {
    pub fn new(parent: &NSView, target: &AnyObject, mtm: MainThreadMarker) -> Self {
        let dark_appearance = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameVibrantDark) };

        // 1. Top subtle info pill
        let top_pill = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(360.0, 30.0)),
            15.0,
            dark_appearance.as_deref(),
            mtm,
        );
        let top_label = make_label("", 12.0, true, mtm);
        top_label.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.94, 0.96)));
        top_label.setFrame(CGRect::new(
            CGPoint::new(14.0, 6.0),
            CGSize::new(332.0, 18.0),
        ));
        top_pill.addSubview(&top_label);
        top_pill.setAlphaValue(0.0);
        top_pill.setHidden(true);
        parent.addSubview(&top_pill);

        // 2. Bottom floating photo toolbar pill
        let bottom_width = 408.0;
        let bottom_height = 44.0;
        let bottom_bar = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(bottom_width, bottom_height)),
            22.0,
            dark_appearance.as_deref(),
            mtm,
        );

        let mut x = 12.0;
        let btn_y = 6.0;
        let btn_s = 32.0;

        let prev_btn = make_symbol_button(
            "chevron.left",
            "上一张 (←)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloPrevImage:),
            mtm,
        );
        bottom_bar.addSubview(&prev_btn);
        x += btn_s + 2.0;

        let next_btn = make_symbol_button(
            "chevron.right",
            "下一张 (→)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloNextImage:),
            mtm,
        );
        bottom_bar.addSubview(&next_btn);
        x += btn_s + 8.0;

        bottom_bar.addSubview(&make_divider(x, 11.0, 22.0, mtm));
        x += 9.0;

        let zoom_out_btn = make_symbol_button(
            "minus.magnifyingglass",
            "缩小 (-)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloZoomOut:),
            mtm,
        );
        bottom_bar.addSubview(&zoom_out_btn);
        x += btn_s + 2.0;

        let fit_button = make_text_button(
            "100%",
            "切换适应窗口 / 100% (0 / 1)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(54.0, btn_s)),
            target,
            objc2::sel!(veloToggleFitActual:),
            mtm,
        );
        bottom_bar.addSubview(&fit_button);
        x += 54.0 + 2.0;

        let zoom_in_btn = make_symbol_button(
            "plus.magnifyingglass",
            "放大 (+)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloZoomIn:),
            mtm,
        );
        bottom_bar.addSubview(&zoom_in_btn);
        x += btn_s + 8.0;

        bottom_bar.addSubview(&make_divider(x, 11.0, 22.0, mtm));
        x += 9.0;

        let rot_l_btn = make_symbol_button(
            "rotate.left",
            "逆时针旋转 (Shift+R)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloRotateCCW:),
            mtm,
        );
        bottom_bar.addSubview(&rot_l_btn);
        x += btn_s + 2.0;

        let rot_r_btn = make_symbol_button(
            "rotate.right",
            "顺时针旋转 (R)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloRotateCW:),
            mtm,
        );
        bottom_bar.addSubview(&rot_r_btn);
        x += btn_s + 8.0;

        bottom_bar.addSubview(&make_divider(x, 11.0, 22.0, mtm));
        x += 9.0;

        let finder_btn = make_symbol_button(
            "folder",
            "在访达中显示 (⌘R)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloRevealInFinder:),
            mtm,
        );
        bottom_bar.addSubview(&finder_btn);
        x += btn_s + 2.0;

        let trash_btn = make_symbol_button(
            "trash",
            "移到废纸篓 (Delete)",
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloTrashCurrent:),
            mtm,
        );
        bottom_bar.addSubview(&trash_btn);

        bottom_bar.setAlphaValue(0.0);
        bottom_bar.setHidden(true);
        parent.addSubview(&bottom_bar);

        // 2b. Bottom floating video playback toolbar pill (swaps in seamlessly for videos)
        let video_bar_width = 528.0;
        let video_bar = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(video_bar_width, bottom_height)),
            22.0,
            dark_appearance.as_deref(),
            mtm,
        );

        let mut vx = 12.0;
        let v_prev = make_symbol_button(
            "chevron.left",
            "上一个 (←)",
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloPrevImage:),
            mtm,
        );
        video_bar.addSubview(&v_prev);
        vx += btn_s + 2.0;

        let v_next = make_symbol_button(
            "chevron.right",
            "下一个 (→)",
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloNextImage:),
            mtm,
        );
        video_bar.addSubview(&v_next);
        vx += btn_s + 8.0;

        video_bar.addSubview(&make_divider(vx, 11.0, 22.0, mtm));
        vx += 9.0;

        let play_pause_btn = make_symbol_button(
            "pause.fill",
            "播放 / 暂停 (Space)",
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloTogglePlayPause:),
            mtm,
        );
        video_bar.addSubview(&play_pause_btn);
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
        video_time_label.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.88, 0.94)));
        video_time_label.setFrame(CGRect::new(
            CGPoint::new(vx, 14.0),
            CGSize::new(92.0, 16.0),
        ));
        video_bar.addSubview(&video_time_label);
        vx += 92.0 + 4.0;

        let mute_btn = make_symbol_button(
            "speaker.wave.2.fill",
            "静音 / 取消静音 (M)",
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloToggleMute:),
            mtm,
        );
        video_bar.addSubview(&mute_btn);
        vx += btn_s + 8.0;

        video_bar.addSubview(&make_divider(vx, 11.0, 22.0, mtm));
        vx += 9.0;

        let v_finder = make_symbol_button(
            "folder",
            "在访达中显示 (⌘R)",
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloRevealInFinder:),
            mtm,
        );
        video_bar.addSubview(&v_finder);
        vx += btn_s + 2.0;

        let v_trash = make_symbol_button(
            "trash",
            "移到废纸篓 (Delete)",
            CGRect::new(CGPoint::new(vx, btn_y), CGSize::new(btn_s, btn_s)),
            target,
            objc2::sel!(veloTrashCurrent:),
            mtm,
        );
        video_bar.addSubview(&v_trash);

        video_bar.setAlphaValue(0.0);
        video_bar.setHidden(true);
        parent.addSubview(&video_bar);

        // 2c. Centered frosted-glass Play button shown when a video is paused or awaiting manual play
        let center_play_bg = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(72.0, 72.0)),
            36.0,
            dark_appearance.as_deref(),
            mtm,
        );
        let center_play_btn = make_large_symbol_button(
            "play.fill",
            "播放视频 (Space)",
            CGRect::new(CGPoint::new(2.0, 0.0), CGSize::new(70.0, 72.0)),
            28.0,
            target,
            objc2::sel!(veloTogglePlayPause:),
            mtm,
        );
        center_play_bg.addSubview(&center_play_btn);
        center_play_bg.setHidden(true);
        parent.addSubview(&center_play_bg);

        // 3. Left & Right subtle edge hover arrows
        let left_arrow_bg = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(42.0, 42.0)),
            21.0,
            dark_appearance.as_deref(),
            mtm,
        );
        let left_arrow_btn = make_symbol_button(
            "chevron.left",
            "上一个 (←)",
            CGRect::new(CGPoint::ZERO, CGSize::new(42.0, 42.0)),
            target,
            objc2::sel!(veloPrevImage:),
            mtm,
        );
        left_arrow_bg.addSubview(&left_arrow_btn);
        left_arrow_bg.setAlphaValue(0.0);
        left_arrow_bg.setHidden(true);
        parent.addSubview(&left_arrow_bg);

        let right_arrow_bg = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(42.0, 42.0)),
            21.0,
            dark_appearance.as_deref(),
            mtm,
        );
        let right_arrow_btn = make_symbol_button(
            "chevron.right",
            "下一个 (→)",
            CGRect::new(CGPoint::ZERO, CGSize::new(42.0, 42.0)),
            target,
            objc2::sel!(veloNextImage:),
            mtm,
        );
        right_arrow_bg.addSubview(&right_arrow_btn);
        right_arrow_bg.setAlphaValue(0.0);
        right_arrow_bg.setHidden(true);
        parent.addSubview(&right_arrow_bg);

        // 4. Transient toast pill
        let toast_pill = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(200.0, 32.0)),
            16.0,
            dark_appearance.as_deref(),
            mtm,
        );
        let toast_label = make_label("", 12.5, true, mtm);
        toast_label.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.96, 0.98)));
        toast_label.setFrame(CGRect::new(
            CGPoint::new(14.0, 7.0),
            CGSize::new(172.0, 18.0),
        ));
        toast_pill.addSubview(&toast_label);
        toast_pill.setAlphaValue(0.0);
        toast_pill.setHidden(true);
        parent.addSubview(&toast_pill);

        // 5. Empty welcome card (visible only when no media is loaded)
        let card_w = 388.0;
        let card_h = 292.0;
        let empty_card = make_frosted_capsule(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, card_h)),
            24.0,
            dark_appearance.as_deref(),
            mtm,
        );

        // Hero Velo app icon (loads crisp Retina AppIcon.icns from the .app bundle)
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

        let title_label = make_semibold_label("Velo", 24.0, mtm);
        title_label.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.97, 0.99)));
        title_label.setFrame(CGRect::new(
            CGPoint::new(24.0, 140.0),
            CGSize::new(card_w - 48.0, 30.0),
        ));
        empty_card.addSubview(&title_label);

        let empty_subtitle = make_label("拖入图片、视频或文件夹，或按 ⌘O 打开", 13.0, false, mtm);
        empty_subtitle.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.68, 0.96)));
        empty_subtitle.setFrame(CGRect::new(
            CGPoint::new(24.0, 114.0),
            CGSize::new(card_w - 48.0, 20.0),
        ));
        empty_card.addSubview(&empty_subtitle);

        let open_btn = unsafe {
            let title = NSString::from_str("打开文件…");
            let sym_name = NSString::from_str("folder.badge.plus");
            let sym_img = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &sym_name,
                None,
            )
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
        empty_card.addSubview(&open_btn);

        let card_divider = make_horizontal_divider(44.0, 44.0, card_w - 88.0, mtm);
        empty_card.addSubview(&card_divider);

        let hint_label = make_label(
            "HEIC / RAW / PNG / JPG / GIF / MP4 / MOV   |   ← → 翻阅",
            11.0,
            false,
            mtm,
        );
        hint_label.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.46, 0.95)));
        hint_label.setFrame(CGRect::new(
            CGPoint::new(20.0, 18.0),
            CGSize::new(card_w - 40.0, 16.0),
        ));
        empty_card.addSubview(&hint_label);

        empty_card.setHidden(false);
        parent.addSubview(&empty_card);

        Self {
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
            last_info_text: RefCell::new(String::new()),
            last_zoom_label: RefCell::new(String::new()),
            last_play_state: Cell::new(None),
            last_mute_state: Cell::new(None),
            last_time_text: RefCell::new(String::new()),
            last_slider_max: Cell::new(-1.0),
        }
    }

    pub fn layout(&self, bounds: CGRect) {
        let w = bounds.size.width;
        let h = bounds.size.height;

        self.layout_top_pill(bounds);

        // Bottom floating photo bar centered 20pt above bottom
        let bot_size = self.bottom_bar.frame().size;
        self.bottom_bar.setFrame(CGRect::new(
            CGPoint::new(((w - bot_size.width) * 0.5).round(), 20.0),
            bot_size,
        ));

        // Bottom floating video bar centered 20pt above bottom
        let vid_size = self.video_bar.frame().size;
        self.video_bar.setFrame(CGRect::new(
            CGPoint::new(((w - vid_size.width) * 0.5).round(), 20.0),
            vid_size,
        ));

        // Centered circular video play button
        self.center_play_bg.setFrame(CGRect::new(
            CGPoint::new(((w - 72.0) * 0.5).round(), ((h - 72.0) * 0.5).round()),
            CGSize::new(72.0, 72.0),
        ));

        // Left / right edge arrows vertically centered
        let arrow_y = ((h - 42.0) * 0.5).round();
        self.left_arrow_bg.setFrame(CGRect::new(
            CGPoint::new(18.0, arrow_y),
            CGSize::new(42.0, 42.0),
        ));
        self.right_arrow_bg.setFrame(CGRect::new(
            CGPoint::new((w - 42.0 - 18.0).max(18.0), arrow_y),
            CGSize::new(42.0, 42.0),
        ));

        // Toast pill centered above bottom toolbar
        let toast_size = self.toast_pill.frame().size;
        self.toast_pill.setFrame(CGRect::new(
            CGPoint::new(((w - toast_size.width) * 0.5).round(), 76.0),
            toast_size,
        ));

        // Empty welcome card dead-center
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
            let ns = NSString::from_str(sub);
            self.empty_subtitle.setStringValue(&ns);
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
        let needed_w = (self.toast_label.frame().size.width + 32.0).clamp(110.0, 380.0);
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
            // Hide completely after fade-out so macOS WindowServer stops sampling backdrop blur
            // and invisible buttons never intercept clicks.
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
        let border = CGColor::new_generic_rgb(1.0, 1.0, 1.0, 0.14);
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
    btn.setContentTintColor(Some(&NSColor::colorWithWhite_alpha(0.96, 0.94)));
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
    btn.setContentTintColor(Some(&NSColor::colorWithWhite_alpha(0.95, 0.94)));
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
    let color = CGColor::new_generic_rgb(1.0, 1.0, 1.0, 0.16);
    layer.setBackgroundColor(Some(&color));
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
    let color = CGColor::new_generic_rgb(1.0, 1.0, 1.0, 0.09);
    layer.setBackgroundColor(Some(&color));
    v.setLayer(Some(&layer));
    v
}
