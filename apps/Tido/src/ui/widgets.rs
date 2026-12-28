pub use mistkit::ui::controls::*;
pub use mistkit::ui::*;
use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_app_kit::{
    NSBitmapImageRep, NSButton, NSColor, NSCompositingOperation, NSDeviceRGBColorSpace, NSEvent,
    NSFont, NSGraphicsContext, NSImage, NSImageScaling, NSImageView, NSLineBreakMode,
    NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObjectProtocol, NSString};
// ---------------------------------------------------------------------------
// Interactive Hover Row Surface (`TidoInteractiveRow`)
// ---------------------------------------------------------------------------

pub struct InteractiveRowIvars {
    selected: Cell<bool>,
    hovered: Cell<bool>,
    corner_radius: f64,
    is_nav: bool,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
    hover_accessory: RefCell<Option<Retained<NSView>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = InteractiveRowIvars]
    pub struct TidoInteractiveRow;

    unsafe impl NSObjectProtocol for TidoInteractiveRow {}

    impl TidoInteractiveRow {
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
            self.apply_row_style();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_row_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_row_style();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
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
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            if let Some(acc) = self.ivars().hover_accessory.borrow().as_ref() {
                acc.setHidden(false);
            }
            self.apply_row_style();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            if let Some(acc) = self.ivars().hover_accessory.borrow().as_ref() {
                acc.setHidden(true);
            }
            self.apply_row_style();
        }
    }
);

impl TidoInteractiveRow {
    pub fn new(
        frame: CGRect,
        selected: bool,
        corner_radius: f64,
        is_nav: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(InteractiveRowIvars {
            selected: Cell::new(selected),
            hovered: Cell::new(false),
            corner_radius,
            is_nav,
            tracking_area: RefCell::new(None),
            hover_accessory: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_row_style();
        view
    }

    pub fn set_hover_accessory(&self, view: &NSView) {
        view.setHidden(!self.ivars().hovered.get());
        self.ivars().hover_accessory.replace(Some(view.retain()));
    }

    pub fn clear_hover_accessory(&self) {
        if let Some(acc) = self.ivars().hover_accessory.borrow_mut().take() {
            acc.setHidden(true);
        }
    }

    pub fn set_selected(&self, selected: bool) {
        self.ivars().selected.set(selected);
        self.apply_row_style();
    }

    fn apply_row_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let selected = self.ivars().selected.get();
        let hovered = self.ivars().hovered.get();
        layer.setCornerRadius(self.ivars().corner_radius);
        layer.setBorderWidth(0.0);

        let (bg, border, bw) = if self.ivars().is_nav {
            if selected {
                if dark {
                    (
                        NSColor::whiteColor().colorWithAlphaComponent(0.125),
                        NSColor::whiteColor().colorWithAlphaComponent(0.17),
                        0.75,
                    )
                } else {
                    (
                        NSColor::whiteColor().colorWithAlphaComponent(0.78),
                        NSColor::whiteColor().colorWithAlphaComponent(0.92),
                        0.75,
                    )
                }
            } else if hovered {
                if dark {
                    (
                        NSColor::whiteColor().colorWithAlphaComponent(0.05),
                        NSColor::clearColor(),
                        0.0,
                    )
                } else {
                    (
                        NSColor::blackColor().colorWithAlphaComponent(0.035),
                        NSColor::clearColor(),
                        0.0,
                    )
                }
            } else {
                (NSColor::clearColor(), NSColor::clearColor(), 0.0)
            }
        } else if selected {
            (
                NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                    if hovered { 0.115 } else { 0.085 }
                } else if hovered {
                    0.068
                } else {
                    0.045
                }),
                NSColor::clearColor(),
                0.0,
            )
        } else if hovered {
            if dark {
                (
                    NSColor::whiteColor().colorWithAlphaComponent(0.048),
                    NSColor::clearColor(),
                    0.0,
                )
            } else {
                (
                    NSColor::blackColor().colorWithAlphaComponent(0.055),
                    NSColor::clearColor(),
                    0.0,
                )
            }
        } else {
            (NSColor::clearColor(), NSColor::clearColor(), 0.0)
        };
        layer.setBackgroundColor(Some(&bg.CGColor()));
        layer.setBorderColor(Some(&border.CGColor()));
        layer.setBorderWidth(bw);
    }
}

// ---------------------------------------------------------------------------
// Native AppKit Typography & Widget Helpers
// ---------------------------------------------------------------------------

pub fn make_mono_digit_label(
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
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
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

/// Compact auto-sized macOS Sequoia Scope Bar segmented switcher (fits each segment to its
/// label width with monospaced digits; empty/zero segments render in quieter tertiary color).
#[allow(clippy::too_many_arguments)]
pub fn make_apple_scope_tabs(
    items: &[(&str, bool)],
    selected_idx: usize,
    origin: CGPoint,
    max_width: f64,
    height: f64,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> (Retained<MistCardView>, f64) {
    let pad = 2.0;
    let seg_h = (height - pad * 2.0).max(1.0);
    let mut widths: Vec<f64> = Vec::with_capacity(items.len());
    for (idx, (text, _)) in items.iter().enumerate() {
        let active = idx == selected_idx;
        let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        let weight = unsafe {
            if active {
                objc2_app_kit::NSFontWeightSemibold
            } else {
                objc2_app_kit::NSFontWeightMedium
            }
        };
        lbl.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            11.5, weight,
        )));
        lbl.sizeToFit();
        let w = (lbl.frame().size.width + 22.0).ceil().max(48.0);
        widths.push(w);
    }

    let raw_total: f64 = widths.iter().sum::<f64>() + pad * 2.0;
    let total_w = raw_total.min(max_width.max(120.0));
    if raw_total > total_w {
        let scale = (total_w - pad * 2.0) / (raw_total - pad * 2.0).max(1.0);
        for w in &mut widths {
            *w = (*w * scale).floor().max(36.0);
        }
    }

    let track = MistCardView::new(
        CGRect::new(origin, CGSize::new(total_w, height)),
        SurfaceStyle::SegmentedTrack,
        false,
        mtm,
    );

    let mut sx = pad;
    for (idx, ((text, muted_empty), seg_w)) in items.iter().zip(widths.iter().copied()).enumerate()
    {
        let active = idx == selected_idx;
        if active {
            let thumb = MistCardView::new(
                CGRect::new(CGPoint::new(sx, pad), CGSize::new(seg_w, seg_h)),
                SurfaceStyle::SegmentedThumb,
                false,
                mtm,
            );
            track.addSubview(&thumb);
        }

        let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        let weight = unsafe {
            if active {
                objc2_app_kit::NSFontWeightSemibold
            } else {
                objc2_app_kit::NSFontWeightMedium
            }
        };
        lbl.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            11.5, weight,
        )));
        lbl.setAlignment(NSTextAlignment::Center);
        lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let fg = if active {
            NSColor::labelColor()
        } else if *muted_empty {
            NSColor::tertiaryLabelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        lbl.setTextColor(Some(&fg));
        lbl.setFrame(CGRect::new(
            CGPoint::new(sx + 4.0, pad + ((seg_h - 15.0) * 0.5).floor()),
            CGSize::new((seg_w - 8.0).max(12.0), 15.0),
        ));
        track.addSubview(&lbl);

        let hit = make_transparent_hit_button(
            CGRect::new(CGPoint::new(sx, pad), CGSize::new(seg_w, seg_h)),
            idx as isize,
            mtm,
        );
        if *muted_empty && !active {
            hit.setEnabled(false);
        }
        unsafe {
            hit.setTitle(&NSString::from_str(text));
            hit.setTarget(Some(target));
            hit.setAction(Some(action));
        }
        track.addSubview(&hit);
        sx += seg_w;
    }

    (track, total_w)
}

pub fn make_pill(
    text: &str,
    style: SurfaceStyle,
    text_color: &NSColor,
    origin: CGPoint,
    mtm: MainThreadMarker,
) -> (Retained<MistCardView>, f64) {
    let lbl = make_colored_label(text, 11.0, true, text_color, mtm);
    lbl.sizeToFit();
    let tw = lbl.frame().size.width.ceil();
    let pw = (tw + 14.0).ceil();
    let ph = 20.0;
    let pill = MistCardView::new(
        CGRect::new(
            CGPoint::new(origin.x.round(), origin.y.round()),
            CGSize::new(pw, ph),
        ),
        style,
        false,
        mtm,
    );
    lbl.setFrame(CGRect::new(
        CGPoint::new(7.0, 3.0),
        CGSize::new(tw + 2.0, 14.0),
    ));
    pill.addSubview(&lbl);
    (pill, pw)
}

pub fn make_floating_toast(
    text: &str,
    tone: ToastTone,
    pane_width: f64,
    bottom_y: f64,
    mtm: MainThreadMarker,
) -> Retained<MistCardView> {
    let lbl = make_label(text, 12.0, true, false, mtm);
    lbl.sizeToFit();
    let max_text_w = pane_width - 96.0;
    let tw = lbl.frame().size.width.min(max_text_w);
    let toast_w = (tw + 48.0).clamp(180.0, pane_width - 40.0);
    let toast_h = 36.0;
    let x = ((pane_width - toast_w) * 0.5).max(20.0);

    let toast = MistCardView::new(
        CGRect::new(CGPoint::new(x, bottom_y), CGSize::new(toast_w, toast_h)),
        SurfaceStyle::Toast(tone),
        false,
        mtm,
    );

    let (sym, tint) = match tone {
        ToastTone::Success => ("checkmark.circle.fill", NSColor::systemGreenColor()),
        ToastTone::Info => ("info.circle.fill", NSColor::controlAccentColor()),
        ToastTone::Warning => (
            "exclamationmark.triangle.fill",
            NSColor::systemOrangeColor(),
        ),
    };
    let iv = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        CGRect::new(CGPoint::new(10.0, 7.0), CGSize::new(22.0, 22.0)),
    );
    iv.setImageScaling(NSImageScaling::ScaleNone);
    if let Some(img) = sf_symbol(sym, 14.0, true) {
        iv.setImage(Some(&img));
        iv.setContentTintColor(Some(&tint));
    }
    toast.addSubview(&iv);

    lbl.setFrame(CGRect::new(
        CGPoint::new(35.0, 9.5),
        CGSize::new(toast_w - 48.0, 17.0),
    ));
    toast.addSubview(&lbl);
    toast
}

// ---------------------------------------------------------------------------
// Split destructive capsule button (`TidoSplitCleanButton`)
// ---------------------------------------------------------------------------

pub struct SplitCleanButtonIvars {
    enabled: Cell<bool>,
    hover_part: Cell<u8>, // 0 = none, 1 = left primary, 2 = right dropdown
    split_x: f64,
    left_bg: Retained<NSView>,
    right_bg: Retained<NSView>,
    divider: Retained<NSView>,
    label: Retained<NSTextField>,
    chevron: Retained<NSImageView>,
    left_hit: Retained<NSButton>,
    right_hit: Retained<NSButton>,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SplitCleanButtonIvars]
    pub struct TidoSplitCleanButton;

    unsafe impl NSObjectProtocol for TidoSplitCleanButton {}

    impl TidoSplitCleanButton {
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
            self.apply_style();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_style();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            if let Some(old) = self.ivars().tracking_area.borrow_mut().take() {
                self.removeTrackingArea(&old);
            }
            let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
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
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.update_hover_from_event(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.update_hover_from_event(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hover_part.set(0);
            self.apply_style();
        }
    }
);

impl TidoSplitCleanButton {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        title: &str,
        main_tip: &str,
        menu_tip: &str,
        frame: CGRect,
        font_size: f64,
        main_tag: isize,
        target: &AnyObject,
        main_action: objc2::runtime::Sel,
        menu_action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let drop_w = 28.0;
        let h = frame.size.height;
        let left_w = (frame.size.width - drop_w).max(60.0);

        let left_bg = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(left_w, h)),
        );
        left_bg.setWantsLayer(true);

        let right_bg = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::new(left_w, 0.0), CGSize::new(drop_w, h)),
        );
        right_bg.setWantsLayer(true);

        let divider = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(
                CGPoint::new(left_w, 7.0),
                CGSize::new(1.0, (h - 14.0).max(8.0)),
            ),
        );
        divider.setWantsLayer(true);

        let label = make_label(title, font_size, true, false, mtm);
        label.setAlignment(NSTextAlignment::Center);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let text_h = (font_size + 4.0).ceil();
        let text_y = ((h - text_h) * 0.5).round().max(0.0);
        label.setFrame(CGRect::new(
            CGPoint::new(8.0, text_y),
            CGSize::new((left_w - 14.0).max(20.0), text_h),
        ));

        let chevron = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(
                CGPoint::new(left_w + 1.0, 0.0),
                CGSize::new(drop_w - 2.0, h),
            ),
        );
        chevron.setImageScaling(NSImageScaling::ScaleNone);
        if let Some(img) = sf_symbol("chevron.down", 9.5, true) {
            chevron.setImage(Some(&img));
        }

        let left_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(left_w, h)),
            main_tag,
            mtm,
        );
        unsafe {
            left_hit.setTitle(&NSString::from_str(title));
            left_hit.setToolTip(Some(&NSString::from_str(main_tip)));
            left_hit.setTarget(Some(target));
            left_hit.setAction(Some(main_action));
        }

        let right_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::new(left_w, 0.0), CGSize::new(drop_w, h)),
            0,
            mtm,
        );
        unsafe {
            right_hit.setTitle(&NSString::from_str(menu_tip));
            right_hit.setToolTip(Some(&NSString::from_str(menu_tip)));
            right_hit.setTarget(Some(target));
            right_hit.setAction(Some(menu_action));
        }

        let this = mtm.alloc::<Self>().set_ivars(SplitCleanButtonIvars {
            enabled: Cell::new(true),
            hover_part: Cell::new(0),
            split_x: left_w,
            left_bg: left_bg.clone(),
            right_bg: right_bg.clone(),
            divider: divider.clone(),
            label: label.clone(),
            chevron: chevron.clone(),
            left_hit: left_hit.clone(),
            right_hit: right_hit.clone(),
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(h * 0.5);
            layer.setMasksToBounds(true);
        }
        view.addSubview(&left_bg);
        view.addSubview(&right_bg);
        view.addSubview(&divider);
        view.addSubview(&label);
        view.addSubview(&chevron);
        view.addSubview(&left_hit);
        view.addSubview(&right_hit);
        view.apply_style();
        view
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.ivars().enabled.set(enabled);
        self.ivars().left_hit.setEnabled(enabled);
        self.ivars().right_hit.setEnabled(enabled);
        if !enabled {
            self.ivars().hover_part.set(0);
        }
        self.apply_style();
    }

    fn update_hover_from_event(&self, event: &NSEvent) {
        if !self.ivars().enabled.get() {
            return;
        }
        let pt = self.convertPoint_fromView(event.locationInWindow(), None);
        let part = if pt.x >= self.ivars().split_x { 2 } else { 1 };
        if self.ivars().hover_part.get() != part {
            self.ivars().hover_part.set(part);
            self.apply_style();
        }
    }

    fn apply_style(&self) {
        let enabled = self.ivars().enabled.get();
        let part = self.ivars().hover_part.get();
        let red = NSColor::systemRedColor();
        let base_col = if enabled {
            red.clone()
        } else {
            red.colorWithAlphaComponent(0.45)
        };
        let left_col = if enabled && part == 1 {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.84, 0.16, 0.14, 1.0)
        } else {
            base_col.clone()
        };
        let right_col = if enabled && part == 2 {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.78, 0.14, 0.12, 1.0)
        } else {
            base_col
        };
        let fg = NSColor::whiteColor().colorWithAlphaComponent(if enabled { 1.0 } else { 0.85 });
        let div_col =
            NSColor::whiteColor().colorWithAlphaComponent(if enabled { 0.32 } else { 0.20 });

        if let Some(l) = self.ivars().left_bg.layer() {
            l.setBackgroundColor(Some(&left_col.CGColor()));
        }
        if let Some(l) = self.ivars().right_bg.layer() {
            l.setBackgroundColor(Some(&right_col.CGColor()));
        }
        if let Some(l) = self.ivars().divider.layer() {
            l.setBackgroundColor(Some(&div_col.CGColor()));
        }
        self.ivars().label.setTextColor(Some(&fg));
        self.ivars().chevron.setContentTintColor(Some(&fg));
    }
}

/// Rasterize a multi-resolution `NSImage` (e.g. from `NSWorkspace.iconForFile:`) into a flat
/// 2x bitmap backed by `NSDeviceRGBColorSpace` so caches do not retain heavy `ISIcon` slabs
/// or trigger extra `ColorSyncTransform` 3D LUT allocations.
pub(crate) fn rasterize_icon_bitmap(
    raw: &NSImage,
    pt_size: f64,
    scale: f64,
) -> Option<Retained<NSImage>> {
    let size = CGSize::new(pt_size, pt_size);
    let px = (pt_size * scale).ceil().max(1.0) as isize;
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px,
            px,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;
    rep.setSize(size);
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    let prev = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    raw.drawInRect_fromRect_operation_fraction(
        CGRect::new(CGPoint::ZERO, size),
        CGRect::ZERO,
        NSCompositingOperation::SourceOver,
        1.0,
    );
    ctx.flushGraphics();
    NSGraphicsContext::setCurrentContext(prev.as_deref());
    let flat = NSImage::initWithSize(NSImage::alloc(), size);
    flat.addRepresentation(&rep);
    Some(flat)
}
