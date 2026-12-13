use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSApplication, NSBezelStyle, NSButton, NSButtonType, NSColor,
    NSControlSize, NSEvent, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSImage,
    NSImageScaling, NSImageSymbolConfiguration, NSImageView, NSTextAlignment, NSTextField,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSDictionary, NSMutableAttributedString, NSObjectProtocol, NSRange, NSString,
};

use meno::core::i18n::{ThemePref, current_lang};

/// Detects whether `view` is currently rendering in macOS Dark Mode (MistHub HIG pattern).
pub fn is_dark_appearance(view: &NSView) -> bool {
    let appearance: Retained<NSAppearance> = view.effectiveAppearance();
    let name = appearance.name();
    let is_dark_aqua = unsafe { name.isEqualToString(NSAppearanceNameDarkAqua) };
    is_dark_aqua || name.to_string().to_ascii_lowercase().contains("dark")
}

/// Applies the user's `ThemePref` (`Auto` / `Light` / `Dark`) to `NSApplication` immediately.
/// Every open window, sheet, alert, and `MenoCardView` updates instantaneously via AppKit.
pub fn apply_app_appearance(theme: ThemePref, mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    match theme {
        ThemePref::Auto => app.setAppearance(None),
        ThemePref::Light => {
            if let Some(aqua) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }) {
                app.setAppearance(Some(&aqua));
            }
        }
        ThemePref::Dark => {
            if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
                app.setAppearance(Some(&dark));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Flipped container NSView for clean top-down coordinates
// ---------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct MenoFlippedView;

    unsafe impl NSObjectProtocol for MenoFlippedView {}

    impl MenoFlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl MenoFlippedView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// ---------------------------------------------------------------------------
// Live Appearance-Reactive Surface View (`MenoCardView`)
// Uses authentic macOS System Settings tonal layering (no harsh wireframe boxes).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotTone {
    Green,
    Amber,
    Red,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Blue,
    Teal,
    Green,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardStyle {
    /// macOS System Settings soft tonal inset grouped box (no stark wireframe border).
    GroupedCard,
    /// Subtle translucent amber warning banner (only shown when extension is inactive).
    WarningBanner,
    /// Subtle translucent blue info banner (shown only when iCloud Desktop sync is detected).
    InfoBanner,
    /// Visual option card with gentle accent tint + crisp 1.5pt ring when selected.
    SelectableCard { selected: bool },
    /// Subtle stage inside layout preview cards.
    PreviewStage,
    /// Miniature floating macOS context menu inside preview cards.
    MiniMenuBox,
    /// Accent highlight row inside miniature menu.
    MiniHighlight,
    /// Subtle placeholder bar inside miniature menu.
    MiniPlaceholderBar,
    /// Sidebar active/inactive row highlight.
    NavRow { selected: bool },
    /// Colorful 20×20 Apple System Settings sidebar icon badge.
    SidebarIconBadge(BadgeTone),
    /// Crisp 0.5pt Retina hairline divider (horizontal or vertical).
    Hairline,
    /// Colored status dot.
    StatusDot(DotTone),
    /// Apple-style soft-gray segmented control track (aligned with MistHub).
    SegmentedTrack,
    /// Elevated thumb pill inside a segmented control track.
    SegmentedThumb,
}

pub struct CardViewIvars {
    style: Cell<CardStyle>,
    clips_to_bounds: bool,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CardViewIvars]
    pub struct MenoCardView;

    unsafe impl NSObjectProtocol for MenoCardView {}

    impl MenoCardView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_layer_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn did_change_effective_appearance(&self) {
            self.setNeedsDisplay(true);
            self.apply_layer_style();
        }
    }
);

impl MenoCardView {
    pub fn new(
        frame: CGRect,
        style: CardStyle,
        clips_to_bounds: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(CardViewIvars {
            style: Cell::new(style),
            clips_to_bounds,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_layer_style();
        view
    }

    pub fn set_style(&self, style: CardStyle) {
        self.ivars().style.set(style);
        self.setNeedsDisplay(true);
        self.apply_layer_style();
    }

    fn apply_layer_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        if self.ivars().clips_to_bounds {
            layer.setMasksToBounds(true);
        }

        let dark = is_dark_appearance(self);
        match self.ivars().style.get() {
            CardStyle::GroupedCard => {
                // Authentic macOS System Settings tonal group with calibrated Light/Dark contrast.
                layer.setCornerRadius(10.0);
                layer.setBorderWidth(0.5);
                let fill = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.055)
                } else {
                    NSColor::labelColor().colorWithAlphaComponent(0.032)
                };
                let border = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.11)
                } else {
                    NSColor::labelColor().colorWithAlphaComponent(0.075)
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            CardStyle::WarningBanner => {
                layer.setCornerRadius(10.0);
                layer.setBorderWidth(0.5);
                let fill = NSColor::systemOrangeColor().colorWithAlphaComponent(if dark {
                    0.16
                } else {
                    0.11
                });
                let border = NSColor::systemOrangeColor().colorWithAlphaComponent(if dark {
                    0.38
                } else {
                    0.32
                });
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            CardStyle::InfoBanner => {
                layer.setCornerRadius(10.0);
                layer.setBorderWidth(0.5);
                let fill = NSColor::systemBlueColor().colorWithAlphaComponent(if dark {
                    0.16
                } else {
                    0.09
                });
                let border = NSColor::systemBlueColor().colorWithAlphaComponent(if dark {
                    0.36
                } else {
                    0.28
                });
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            CardStyle::SelectableCard { selected } => {
                layer.setCornerRadius(10.0);
                if selected {
                    let fill = NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                        0.12
                    } else {
                        0.055
                    });
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderWidth(1.5);
                    layer.setBorderColor(Some(&NSColor::controlAccentColor().CGColor()));
                } else {
                    let fill = if dark {
                        NSColor::whiteColor().colorWithAlphaComponent(0.055)
                    } else {
                        NSColor::labelColor().colorWithAlphaComponent(0.032)
                    };
                    let border = if dark {
                        NSColor::whiteColor().colorWithAlphaComponent(0.11)
                    } else {
                        NSColor::labelColor().colorWithAlphaComponent(0.075)
                    };
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderWidth(0.5);
                    layer.setBorderColor(Some(&border.CGColor()));
                }
            }
            CardStyle::PreviewStage => {
                layer.setCornerRadius(7.0);
                layer.setBorderWidth(0.0);
                let fill = if dark {
                    NSColor::blackColor().colorWithAlphaComponent(0.24)
                } else {
                    NSColor::labelColor().colorWithAlphaComponent(0.035)
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
            }
            CardStyle::MiniMenuBox => {
                layer.setCornerRadius(6.0);
                layer.setBorderWidth(0.5);
                let fill = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.19, 0.19, 0.21, 0.98)
                } else {
                    NSColor::controlBackgroundColor()
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
                let border = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.16)
                } else {
                    NSColor::labelColor().colorWithAlphaComponent(0.12)
                };
                layer.setBorderColor(Some(&border.CGColor()));
                layer.setShadowOpacity(if dark { 0.32 } else { 0.12 });
                layer.setShadowRadius(5.0);
                layer.setShadowOffset(CGSize::new(0.0, -2.0));
            }
            CardStyle::MiniHighlight => {
                layer.setCornerRadius(4.0);
                layer.setBorderWidth(0.0);
                layer.setBackgroundColor(Some(&NSColor::controlAccentColor().CGColor()));
            }
            CardStyle::MiniPlaceholderBar => {
                layer.setCornerRadius(2.5);
                layer.setBorderWidth(0.0);
                let col = NSColor::tertiaryLabelColor().colorWithAlphaComponent(if dark {
                    0.42
                } else {
                    0.32
                });
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            CardStyle::NavRow { selected } => {
                layer.setCornerRadius(7.0);
                layer.setBorderWidth(0.0);
                let bg = if selected {
                    NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                        0.22
                    } else {
                        0.15
                    })
                } else {
                    NSColor::clearColor()
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
            }
            CardStyle::SidebarIconBadge(tone) => {
                layer.setCornerRadius(5.0);
                layer.setBorderWidth(0.0);
                let col = match tone {
                    BadgeTone::Blue => {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.20, 0.52, 0.98, 1.0)
                    }
                    BadgeTone::Teal => {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.68, 0.84, 1.0)
                    }
                    BadgeTone::Green => {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.20, 0.76, 0.40, 1.0)
                    }
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            CardStyle::Hairline => {
                layer.setCornerRadius(0.0);
                layer.setBorderWidth(0.0);
                let col = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.10)
                } else {
                    NSColor::labelColor().colorWithAlphaComponent(0.08)
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            CardStyle::StatusDot(tone) => {
                let radius = self.frame().size.height * 0.5;
                layer.setCornerRadius(radius);
                layer.setBorderWidth(0.0);
                let col = match tone {
                    DotTone::Green => NSColor::systemGreenColor(),
                    DotTone::Amber => NSColor::systemOrangeColor(),
                    DotTone::Red => NSColor::systemRedColor(),
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            CardStyle::SegmentedTrack => {
                layer.setCornerRadius(7.0);
                layer.setBorderWidth(0.5);
                let fill = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.08)
                } else {
                    NSColor::labelColor().colorWithAlphaComponent(0.065)
                };
                let border = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.10)
                } else {
                    NSColor::labelColor().colorWithAlphaComponent(0.06)
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            CardStyle::SegmentedThumb => {
                layer.setCornerRadius(5.5);
                layer.setBorderWidth(0.5);
                let fill = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.32, 0.35, 1.0)
                } else {
                    NSColor::whiteColor()
                };
                let border = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.16)
                } else {
                    NSColor::blackColor().colorWithAlphaComponent(0.08)
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
                layer.setShadowOpacity(if dark { 0.25 } else { 0.10 });
                layer.setShadowRadius(2.0);
                layer.setShadowOffset(CGSize::new(0.0, -0.5));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Progressive-Disclosure Hover Row (`MenoHoverRowView`)
// ---------------------------------------------------------------------------

thread_local! {
    static ACTIVE_HOVER_ROW: RefCell<Option<Retained<MenoHoverRowView>>> =
        const { RefCell::new(None) };
}

/// Clears any currently highlighted hover row (used when rebuilding rows or switching tabs).
pub fn clear_active_hover_row() {
    ACTIVE_HOVER_ROW.with(|cell| {
        if let Some(prev) = cell.borrow_mut().take() {
            prev.set_hovered(false);
        }
    });
}

pub struct HoverRowIvars {
    hovered: Cell<bool>,
    hover_reveal_view: RefCell<Option<Retained<NSView>>>,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HoverRowIvars]
    pub struct MenoHoverRowView;

    unsafe impl NSObjectProtocol for MenoHoverRowView {}

    impl MenoHoverRowView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_hover_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn did_change_effective_appearance(&self) {
            self.apply_hover_style();
        }

        #[unsafe(method(viewWillMoveToWindow:))]
        fn view_will_move_to_window(&self, new_window: Option<&NSWindow>) {
            if new_window.is_none() {
                self.deactivate_if_active();
            }
            unsafe {
                let _: () = msg_send![super(self), viewWillMoveToWindow: new_window];
            }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            if let Some(old) = self.ivars().tracking_area.borrow_mut().take() {
                self.removeTrackingArea(&old);
            }
            let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveInKeyWindow
                | NSTrackingAreaOptions::InVisibleRect;
            let owner: &AnyObject = self;
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    opts,
                    Some(owner),
                    None,
                )
            };
            self.addTrackingArea(&area);
            *self.ivars().tracking_area.borrow_mut() = Some(area);

            // Reconcile hover state whenever scroll/layout updates tracking areas so rows
            // scrolled past the cursor never stay stuck highlighted.
            if self.is_cursor_inside_visible_rect() {
                self.activate_as_sole_hover_row();
            } else if self.ivars().hovered.get() {
                self.deactivate_if_active();
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            if self.is_cursor_inside_visible_rect() {
                self.activate_as_sole_hover_row();
            } else {
                self.deactivate_if_active();
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.deactivate_if_active();
        }
    }
);

impl MenoHoverRowView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HoverRowIvars {
            hovered: Cell::new(false),
            hover_reveal_view: RefCell::new(None),
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_hover_style();
        view
    }

    pub fn set_hover_reveal_view(&self, child: Retained<NSView>) {
        child.setHidden(!self.ivars().hovered.get());
        *self.ivars().hover_reveal_view.borrow_mut() = Some(child);
    }

    fn is_cursor_inside_visible_rect(&self) -> bool {
        let Some(win) = self.window() else {
            return false;
        };
        if !win.isKeyWindow() {
            return false;
        }
        let win_pt = win.mouseLocationOutsideOfEventStream();
        let local_pt = self.convertPoint_fromView(win_pt, None);
        let vis = self.visibleRect();
        vis.size.width > 0.0
            && vis.size.height > 0.0
            && local_pt.x >= vis.origin.x
            && local_pt.x <= vis.origin.x + vis.size.width
            && local_pt.y >= vis.origin.y
            && local_pt.y <= vis.origin.y + vis.size.height
    }

    fn set_hovered(&self, hovered: bool) {
        if self.ivars().hovered.replace(hovered) != hovered {
            self.apply_hover_style();
        }
    }

    fn activate_as_sole_hover_row(&self) {
        ACTIVE_HOVER_ROW.with(|cell| {
            let mut slot = cell.borrow_mut();
            if let Some(prev) = slot.as_ref()
                && !std::ptr::eq(Retained::as_ptr(prev), self)
            {
                prev.set_hovered(false);
            }
            *slot = Some(self.retain());
        });
        self.set_hovered(true);
    }

    fn deactivate_if_active(&self) {
        ACTIVE_HOVER_ROW.with(|cell| {
            let mut slot = cell.borrow_mut();
            if let Some(prev) = slot.as_ref()
                && std::ptr::eq(Retained::as_ptr(prev), self)
            {
                slot.take();
            }
        });
        self.set_hovered(false);
    }

    fn apply_hover_style(&self) {
        let is_hovered = self.ivars().hovered.get();
        if let Some(layer) = self.layer() {
            let bg = if is_hovered {
                NSColor::labelColor().colorWithAlphaComponent(0.038)
            } else {
                NSColor::clearColor()
            };
            layer.setBackgroundColor(Some(&bg.CGColor()));
        }
        if let Some(ref child) = *self.ivars().hover_reveal_view.borrow() {
            child.setHidden(!is_hovered);
        }
    }
}

// ---------------------------------------------------------------------------
// Native AppKit Widget Factories
// ---------------------------------------------------------------------------

pub fn sf_symbol(name: &str, point_size: f64, semibold: bool) -> Option<Retained<NSImage>> {
    let sym = NSString::from_str(name);
    let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(&sym, None)?;
    let weight = unsafe {
        if semibold {
            objc2_app_kit::NSFontWeightSemibold
        } else {
            objc2_app_kit::NSFontWeightRegular
        }
    };
    let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(point_size, weight);
    img.imageWithSymbolConfiguration(&cfg).or(Some(img))
}

/// Crisp 0.5pt Retina horizontal inset hairline divider.
pub fn make_inset_separator(y: f64, width: f64, mtm: MainThreadMarker) -> Retained<MenoCardView> {
    MenoCardView::new(
        CGRect::new(CGPoint::new(14.0, y), CGSize::new(width - 28.0, 0.5)),
        CardStyle::Hairline,
        false,
        mtm,
    )
}

/// Authentic macOS System Settings colorful 20×20 rounded icon badge with crisp white SF Symbol.
pub fn make_sidebar_icon_badge(
    sym_name: &str,
    tone: BadgeTone,
    frame: CGRect,
    mtm: MainThreadMarker,
) -> Retained<MenoCardView> {
    let badge = MenoCardView::new(frame, CardStyle::SidebarIconBadge(tone), false, mtm);
    let iv = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        CGRect::new(
            CGPoint::new(3.0, 3.0),
            CGSize::new(frame.size.width - 6.0, frame.size.height - 6.0),
        ),
    );
    iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    if let Some(img) = sf_symbol(sym_name, 11.0, true) {
        iv.setImage(Some(&img));
        iv.setContentTintColor(Some(&NSColor::whiteColor()));
    }
    badge.addSubview(&iv);
    badge
}

pub fn make_label(
    text: &str,
    size: f64,
    semibold: bool,
    secondary: bool,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let weight = unsafe {
        if semibold {
            objc2_app_kit::NSFontWeightSemibold
        } else {
            objc2_app_kit::NSFontWeightRegular
        }
    };
    let font = NSFont::systemFontOfSize_weight(size, weight);
    lbl.setFont(Some(&font));
    lbl.setAlignment(NSTextAlignment::Left);
    let color = if secondary {
        NSColor::secondaryLabelColor()
    } else {
        NSColor::labelColor()
    };
    lbl.setTextColor(Some(&color));
    lbl
}

pub fn make_file_type_title_label(
    display_name: &str,
    ext: &str,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    lbl.setAlignment(NSTextAlignment::Left);

    let full = format!("{display_name}  .{ext}");
    let attr = NSMutableAttributedString::initWithString(
        NSMutableAttributedString::alloc(),
        &NSString::from_str(&full),
    );
    let name_utf16_len = display_name.encode_utf16().count();
    let total_utf16_len = full.encode_utf16().count();

    let name_font =
        NSFont::systemFontOfSize_weight(13.0, unsafe { objc2_app_kit::NSFontWeightSemibold });
    let name_color = NSColor::labelColor();
    let ext_font = NSFont::monospacedSystemFontOfSize_weight(11.5, unsafe {
        objc2_app_kit::NSFontWeightRegular
    });
    let ext_color = NSColor::secondaryLabelColor();

    unsafe {
        let name_attrs: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[&*name_font as &AnyObject, &*name_color as &AnyObject],
        );
        attr.addAttributes_range(&name_attrs, NSRange::new(0, name_utf16_len));

        if total_utf16_len > name_utf16_len {
            let ext_attrs: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
                &[NSFontAttributeName, NSForegroundColorAttributeName],
                &[&*ext_font as &AnyObject, &*ext_color as &AnyObject],
            );
            attr.addAttributes_range(
                &ext_attrs,
                NSRange::new(name_utf16_len, total_utf16_len - name_utf16_len),
            );
        }
    }

    lbl.setAttributedStringValue(&attr);
    lbl
}

pub fn make_push_button(title: &str, frame: CGRect, mtm: MainThreadMarker) -> Retained<NSButton> {
    unsafe {
        let btn =
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), None, None, mtm);
        btn.setBezelStyle(NSBezelStyle::Push);
        btn.setControlSize(NSControlSize::Regular);
        btn.setFrame(frame);
        btn
    }
}

pub fn make_transparent_hit_button(
    frame: CGRect,
    tag: isize,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(NSButton::alloc(mtm), frame);
    btn.setTitle(&NSString::from_str(""));
    btn.setBordered(false);
    btn.setTransparent(true);
    btn.setButtonType(NSButtonType::MomentaryChange);
    btn.setTag(tag);
    btn
}

pub fn make_symbol_icon_button(
    symbol: &str,
    tooltip: &str,
    frame: CGRect,
    tag: isize,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(NSButton::alloc(mtm), frame);
    btn.setTitle(&NSString::from_str(""));
    btn.setBordered(false);
    btn.setButtonType(NSButtonType::MomentaryPushIn);
    btn.setToolTip(Some(&NSString::from_str(tooltip)));
    if let Some(img) = sf_symbol(symbol, 12.5, true) {
        btn.setImage(Some(&img));
        btn.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    }
    btn.setTag(tag);
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}

/// Reusable 3-segment Apple-style pill switcher (MistHub track + elevated thumb design).
/// Supports live label updates and zero-rebuild selection changes.
pub struct AppleSegmentedPill {
    pub track: Retained<MenoCardView>,
    thumb: Retained<MenoCardView>,
    labels: [Retained<NSTextField>; 3],
    hits: [Retained<NSButton>; 3],
    seg_w: f64,
    seg_h: f64,
}

impl AppleSegmentedPill {
    pub fn new(
        titles: [&str; 3],
        selected_idx: usize,
        frame: CGRect,
        mtm: MainThreadMarker,
    ) -> Self {
        let track = MenoCardView::new(frame, CardStyle::SegmentedTrack, false, mtm);
        let pad = 2.0;
        let inner_w = (frame.size.width - pad * 2.0).max(3.0);
        let seg_w = inner_w / 3.0;
        let seg_h = (frame.size.height - pad * 2.0).max(1.0);
        let clamped = selected_idx.min(2);

        let thumb = MenoCardView::new(
            CGRect::new(
                CGPoint::new(pad + (clamped as f64) * seg_w, pad),
                CGSize::new(seg_w, seg_h),
            ),
            CardStyle::SegmentedThumb,
            false,
            mtm,
        );
        track.addSubview(&thumb);

        let mut lbl_vec = Vec::with_capacity(3);
        let mut hit_vec = Vec::with_capacity(3);
        for (idx, text) in titles.iter().enumerate() {
            let x = pad + (idx as f64) * seg_w;
            let lbl = make_label(text, 11.5, idx == clamped, idx != clamped, mtm);
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(CGRect::new(
                CGPoint::new(x, pad + (seg_h - 15.0) * 0.5),
                CGSize::new(seg_w, 15.0),
            ));
            track.addSubview(&lbl);
            lbl_vec.push(lbl);

            let hit = make_transparent_hit_button(
                CGRect::new(CGPoint::new(x, pad), CGSize::new(seg_w, seg_h)),
                idx as isize,
                mtm,
            );
            track.addSubview(&hit);
            hit_vec.push(hit);
        }

        let labels: [Retained<NSTextField>; 3] = lbl_vec.try_into().ok().unwrap();
        let hits: [Retained<NSButton>; 3] = hit_vec.try_into().ok().unwrap();
        Self {
            track,
            thumb,
            labels,
            hits,
            seg_w,
            seg_h,
        }
    }

    pub fn set_target_action(&self, target: &AnyObject, action: objc2::runtime::Sel) {
        unsafe {
            for hit in &self.hits {
                hit.setTarget(Some(target));
                hit.setAction(Some(action));
            }
        }
    }

    pub fn set_selected(&self, idx: usize) {
        let clamped = idx.min(2);
        let pad = 2.0;
        self.thumb.setFrame(CGRect::new(
            CGPoint::new(pad + (clamped as f64) * self.seg_w, pad),
            CGSize::new(self.seg_w, self.seg_h),
        ));
        let semi =
            NSFont::systemFontOfSize_weight(11.5, unsafe { objc2_app_kit::NSFontWeightSemibold });
        let reg =
            NSFont::systemFontOfSize_weight(11.5, unsafe { objc2_app_kit::NSFontWeightRegular });
        let active_col = NSColor::labelColor();
        let idle_col = NSColor::secondaryLabelColor();
        for (i, lbl) in self.labels.iter().enumerate() {
            let active = i == clamped;
            lbl.setFont(Some(if active { &semi } else { &reg }));
            lbl.setTextColor(Some(if active { &active_col } else { &idle_col }));
        }
    }

    pub fn set_titles(&self, titles: [&str; 3]) {
        for (lbl, title) in self.labels.iter().zip(titles.iter()) {
            lbl.setStringValue(&NSString::from_str(title));
        }
    }
}

pub fn show_alert(title: &str, body: &str, style: NSAlertStyle, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(style);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(current_lang().pick("好", "OK")));
    let _ = alert.runModal();
}
