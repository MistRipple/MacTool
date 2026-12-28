//! Shared icon-free, pure-typography Liquid Glass modal dialogs for all MistRipple apps.
//! Uses `NSGlassEffectView` on macOS 26+ with a graceful `NSVisualEffectView` fallback on
//! macOS 13–15, never stamps product/warning icons, scrolls gracefully on long content,
//! and keeps destructive Return/Escape defaults safe.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAlertStyle, NSAppearanceCustomization, NSApplication, NSBackingStoreType, NSBezierPath,
    NSBitmapImageRep, NSButton, NSButtonType, NSColor, NSDeviceRGBColorSpace, NSEvent,
    NSGraphicsContext, NSImage, NSLineBreakMode, NSPanel, NSScrollView, NSTextAlignment,
    NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString};
use objc2_quartz_core::CAGradientLayer;

use super::{is_dark_appearance, make_colored_label, make_label};

const PAD_X: f64 = 24.0;
const PAD_TOP: f64 = 22.0;
const PAD_BOTTOM: f64 = 20.0;
const TITLE_BODY_GAP: f64 = 10.0;
const BODY_BTN_GAP: f64 = 22.0;
const BTN_H: f64 = 30.0;
const BTN_GAP: f64 = 8.0;
const MAX_BODY_H: f64 = 280.0;
const CORNER_RADIUS: f64 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreeWayChoice {
    First,
    Second,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogTone {
    Primary,
    Secondary,
    Destructive,
}

struct ButtonSpec<'a> {
    label: &'a str,
    tone: DialogTone,
    tag: isize,
}

struct ModalPanelIvars {
    return_code: Cell<isize>,
    escape_code: Cell<isize>,
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ModalPanelIvars]
    struct MistModalPanel;

    unsafe impl NSObjectProtocol for MistModalPanel {}

    impl MistModalPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let code = event.keyCode();
            if code == 53 {
                NSApplication::sharedApplication(self.mtm())
                    .stopModalWithCode(self.ivars().escape_code.get());
                return;
            }
            if (code == 36 || code == 76) && self.ivars().return_code.get() >= 0 {
                NSApplication::sharedApplication(self.mtm())
                    .stopModalWithCode(self.ivars().return_code.get());
                return;
            }
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm())
                .stopModalWithCode(self.ivars().escape_code.get());
        }

        #[unsafe(method(mistModalBtn:))]
        fn modal_btn(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(tag);
        }
    }
);

struct SurfaceIvars {
    sheen: RefCell<Option<Retained<CAGradientLayer>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SurfaceIvars]
    struct DialogSurfaceView;

    unsafe impl NSObjectProtocol for DialogSurfaceView {}

    impl DialogSurfaceView {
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
    }
);

impl DialogSurfaceView {
    fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SurfaceIvars {
            sheen: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_style();
        view
    }

    fn apply_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        layer.setCornerRadius(CORNER_RADIUS);
        layer.setMasksToBounds(true);

        let (top, bottom, border, bw) = if dark {
            (
                NSColor::colorWithSRGBRed_green_blue_alpha(0.145, 0.150, 0.165, 0.72),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.110, 0.115, 0.130, 0.80),
                NSColor::whiteColor().colorWithAlphaComponent(0.16),
                0.75,
            )
        } else {
            (
                NSColor::whiteColor().colorWithAlphaComponent(0.84),
                NSColor::whiteColor().colorWithAlphaComponent(0.72),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.14, 0.24, 0.12),
                0.75,
            )
        };
        let mut slot = self.ivars().sheen.borrow_mut();
        let grad = slot.get_or_insert_with(|| {
            let g = CAGradientLayer::new();
            g.setStartPoint(CGPoint::new(0.5, 0.0));
            g.setEndPoint(CGPoint::new(0.5, 1.0));
            layer.insertSublayer_atIndex(&g, 0);
            g
        });
        grad.setFrame(layer.bounds());
        let colors: Retained<NSArray<AnyObject>> = unsafe {
            let top_cg = top.CGColor();
            let bot_cg = bottom.CGColor();
            let ptrs: [&AnyObject; 2] = [
                &*(top_cg.as_ref() as *const _),
                &*(bot_cg.as_ref() as *const _),
            ];
            NSArray::from_slice(&ptrs)
        };
        unsafe { grad.setColors(Some(&colors)) };
        layer.setBackgroundColor(Some(&NSColor::clearColor().CGColor()));
        layer.setBorderColor(Some(&border.CGColor()));
        layer.setBorderWidth(bw);
    }
}

struct ButtonIvars {
    tone: Cell<DialogTone>,
    hovered: Cell<bool>,
    label: Retained<NSTextField>,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ButtonIvars]
    struct DialogButton;

    unsafe impl NSObjectProtocol for DialogButton {}

    impl DialogButton {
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
            self.apply_style();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.apply_style();
        }
    }
);

impl DialogButton {
    fn new(
        title: &str,
        frame: CGRect,
        tone: DialogTone,
        tag: isize,
        target: &AnyObject,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let label = make_label(title, 12.8, true, false, mtm);
        label.setAlignment(NSTextAlignment::Center);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let text_h = 17.0;
        let text_y = ((frame.size.height - text_h) * 0.5).round().max(0.0);
        label.setFrame(CGRect::new(
            CGPoint::new(10.0, text_y),
            CGSize::new((frame.size.width - 20.0).max(16.0), text_h),
        ));

        let hit =
            NSButton::initWithFrame(NSButton::alloc(mtm), CGRect::new(CGPoint::ZERO, frame.size));
        hit.setTitle(&NSString::from_str(title));
        hit.setBordered(false);
        hit.setTransparent(true);
        hit.setButtonType(NSButtonType::MomentaryChange);
        hit.setTag(tag);
        unsafe {
            hit.setTarget(Some(target));
            hit.setAction(Some(sel!(mistModalBtn:)));
        }

        let this = mtm.alloc::<Self>().set_ivars(ButtonIvars {
            tone: Cell::new(tone),
            hovered: Cell::new(false),
            label: label.clone(),
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(frame.size.height * 0.5);
            layer.setMasksToBounds(true);
        }
        view.addSubview(&label);
        view.addSubview(&hit);
        view.apply_style();
        view
    }

    fn apply_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let hovered = self.ivars().hovered.get();
        let (bg, fg, border, bw) = match self.ivars().tone.get() {
            DialogTone::Primary => {
                let fill = if hovered {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.42, 0.92, 1.0)
                } else {
                    NSColor::controlAccentColor()
                };
                (fill, NSColor::whiteColor(), NSColor::clearColor(), 0.0)
            }
            DialogTone::Destructive => {
                let fill = if hovered {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.84, 0.16, 0.14, 1.0)
                } else {
                    NSColor::systemRedColor()
                };
                (fill, NSColor::whiteColor(), NSColor::clearColor(), 0.0)
            }
            DialogTone::Secondary => {
                let (fill, border) = if dark {
                    (
                        NSColor::whiteColor().colorWithAlphaComponent(if hovered {
                            0.18
                        } else {
                            0.11
                        }),
                        NSColor::whiteColor().colorWithAlphaComponent(0.14),
                    )
                } else {
                    (
                        NSColor::colorWithSRGBRed_green_blue_alpha(
                            0.08,
                            0.12,
                            0.22,
                            if hovered { 0.12 } else { 0.075 },
                        ),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.12, 0.22, 0.08),
                    )
                };
                (fill, NSColor::labelColor(), border, 0.5)
            }
        };
        layer.setBackgroundColor(Some(&bg.CGColor()));
        layer.setBorderColor(Some(&border.CGColor()));
        layer.setBorderWidth(bw);
        self.ivars().label.setTextColor(Some(&fg));
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct FlippedDocView;

    unsafe impl NSObjectProtocol for FlippedDocView {}

    impl FlippedDocView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FlippedDocView {
    fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

fn rounded_mask_image(width: f64, height: f64, radius: f64) -> Option<Retained<NSImage>> {
    if width < 1.0 || height < 1.0 {
        return None;
    }
    let scale = 2.0;
    let px_w = (width * scale).ceil().max(1.0) as isize;
    let px_h = (height * scale).ceil().max(1.0) as isize;
    let pt_size = CGSize::new(width, height);
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px_w,
            px_h,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;
    rep.setSize(pt_size);
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    let prev = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    ctx.setShouldAntialias(true);
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        CGRect::new(CGPoint::ZERO, pt_size),
        radius,
        radius,
    );
    NSColor::blackColor().setFill();
    path.fill();
    ctx.flushGraphics();
    NSGraphicsContext::setCurrentContext(prev.as_deref());
    let img = NSImage::initWithSize(NSImage::alloc(), pt_size);
    img.addRepresentation(&rep);
    Some(img)
}

fn create_dialog_backdrop(frame: CGRect, dark: bool, mtm: MainThreadMarker) -> Retained<NSView> {
    if let Some(cls) = AnyClass::get(c"NSGlassEffectView") {
        let maybe_glass: Option<Retained<NSView>> = unsafe {
            let alloc: *mut NSView = msg_send![cls, alloc];
            if alloc.is_null() {
                None
            } else {
                let raw: *mut NSView = msg_send![alloc, initWithFrame: frame];
                Retained::from_raw(raw).map(|v| {
                    let _: () = msg_send![&*v, setCornerRadius: CORNER_RADIUS];
                    let _: () = msg_send![&*v, setStyle: 0_isize];
                    let _: () = msg_send![&*v, setClipsToBounds: true];
                    let tint: Option<&NSColor> = None;
                    let _: () = msg_send![&*v, setTintColor: tint];
                    v.setWantsLayer(true);
                    v
                })
            }
        };
        if let Some(glass) = maybe_glass {
            return glass;
        }
    }
    let vfx = NSVisualEffectView::initWithFrame(mtm.alloc::<NSVisualEffectView>(), frame);
    vfx.setMaterial(if dark {
        NSVisualEffectMaterial::HUDWindow
    } else {
        NSVisualEffectMaterial::Popover
    });
    vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    vfx.setState(NSVisualEffectState::Active);
    vfx.setWantsLayer(true);
    if let Some(mask) = rounded_mask_image(frame.size.width, frame.size.height, CORNER_RADIUS) {
        vfx.setMaskImage(Some(&mask));
    }
    if let Some(layer) = vfx.layer() {
        layer.setCornerRadius(CORNER_RADIUS);
        layer.setMasksToBounds(true);
    }
    Retained::into_super(vfx)
}

fn attach_content(backdrop: &NSView, content: &NSView) {
    let responds: bool = unsafe { msg_send![backdrop, respondsToSelector: sel!(setContentView:)] };
    if responds {
        unsafe {
            let _: () = msg_send![backdrop, setContentView: content];
        }
    } else {
        backdrop.addSubview(content);
    }
}

fn measure_btn_width(label: &str, mtm: MainThreadMarker) -> f64 {
    let tmp = make_label(label, 12.8, true, false, mtm);
    tmp.sizeToFit();
    (tmp.frame().size.width.ceil() + 34.0).clamp(80.0, 200.0)
}

fn compute_dialog_width(body: &str, btn_widths: &[f64], is_three_way: bool) -> f64 {
    let base: f64 = if body.chars().count() > 160 || body.lines().count() >= 5 {
        448.0
    } else {
        400.0
    };
    let min_for_buttons = if is_three_way && btn_widths.len() == 3 {
        btn_widths[2] + 20.0 + btn_widths[1] + BTN_GAP + btn_widths[0] + PAD_X * 2.0
    } else {
        let sum: f64 = btn_widths.iter().sum();
        let gaps = BTN_GAP * btn_widths.len().saturating_sub(1) as f64;
        sum + gaps + PAD_X * 2.0
    };
    base.max(min_for_buttons).min(540.0)
}

fn measure_wrapped(lbl: &NSTextField, max_w: f64, min_h: f64) -> f64 {
    lbl.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    lbl.setMaximumNumberOfLines(0);
    lbl.setPreferredMaxLayoutWidth(max_w);
    lbl.cell()
        .map_or(min_h, |c| {
            c.cellSizeForBounds(CGRect::new(CGPoint::ZERO, CGSize::new(max_w, 4000.0)))
                .height
                .ceil()
        })
        .max(min_h)
}

fn run_dialog(
    title: &str,
    body: &str,
    buttons: &[ButtonSpec<'_>],
    is_three_way: bool,
    return_code: isize,
    escape_code: isize,
    mtm: MainThreadMarker,
) -> isize {
    let app = NSApplication::sharedApplication(mtm);
    let owner = app.keyWindow().or_else(|| app.mainWindow());
    let owner_appearance = owner.as_ref().and_then(|w| w.appearance());

    let btn_widths: Vec<f64> = buttons
        .iter()
        .map(|b| measure_btn_width(b.label, mtm))
        .collect();
    let dialog_w = compute_dialog_width(body, &btn_widths, is_three_way);
    let inner_w = dialog_w - PAD_X * 2.0;

    let title_lbl = make_label(title, 15.5, true, false, mtm);
    title_lbl.setAlignment(NSTextAlignment::Left);
    let title_h = measure_wrapped(&title_lbl, inner_w, 20.0);

    let body_trimmed = body.trim();
    let has_body = !body_trimmed.is_empty();
    let (body_lbl_opt, body_full_h, body_vis_h) = if has_body {
        let bl = make_colored_label(
            body_trimmed,
            13.0,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        bl.setAlignment(NSTextAlignment::Left);
        bl.setSelectable(true);
        let bh = measure_wrapped(&bl, inner_w, 18.0);
        (Some(bl), bh, bh.min(MAX_BODY_H))
    } else {
        (None, 0.0, 0.0)
    };

    let body_section_h = if has_body {
        TITLE_BODY_GAP + body_vis_h
    } else {
        0.0
    };
    let dialog_h = (PAD_TOP + title_h + body_section_h + BODY_BTN_GAP + BTN_H + PAD_BOTTOM).ceil();

    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let init_frame = CGRect::new(CGPoint::ZERO, CGSize::new(dialog_w, dialog_h));
    let alloc = mtm.alloc::<MistModalPanel>().set_ivars(ModalPanelIvars {
        return_code: Cell::new(return_code),
        escape_code: Cell::new(escape_code),
    });
    let panel: Retained<MistModalPanel> = unsafe {
        msg_send![
            super(alloc),
            initWithContentRect: init_frame,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(true);
    panel.setFloatingPanel(true);
    panel.setAppearance(owner_appearance.as_deref());

    let probe = FlippedDocView::new(init_frame, mtm);
    if let Some(w) = owner.as_ref() {
        probe.setAppearance(Some(&w.effectiveAppearance()));
    }
    let dark = is_dark_appearance(&probe);

    let backdrop = create_dialog_backdrop(init_frame, dark, mtm);
    let surface = DialogSurfaceView::new(init_frame, mtm);
    attach_content(&backdrop, &surface);
    panel.setContentView(Some(&backdrop));

    title_lbl.setFrame(CGRect::new(
        CGPoint::new(PAD_X, PAD_TOP),
        CGSize::new(inner_w, title_h),
    ));
    surface.addSubview(&title_lbl);

    if let Some(body_lbl) = body_lbl_opt {
        let body_y = PAD_TOP + title_h + TITLE_BODY_GAP;
        if body_full_h > MAX_BODY_H {
            let scroll = NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                CGRect::new(
                    CGPoint::new(PAD_X, body_y),
                    CGSize::new(inner_w, body_vis_h),
                ),
            );
            scroll.setDrawsBackground(false);
            scroll.setHasHorizontalScroller(false);
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            let doc_w = scroll.contentSize().width.max(inner_w - 14.0);
            let doc = FlippedDocView::new(
                CGRect::new(CGPoint::ZERO, CGSize::new(doc_w, body_full_h)),
                mtm,
            );
            body_lbl.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(doc_w, body_full_h)));
            doc.addSubview(&body_lbl);
            scroll.setDocumentView(Some(&doc));
            surface.addSubview(&scroll);
        } else {
            body_lbl.setFrame(CGRect::new(
                CGPoint::new(PAD_X, body_y),
                CGSize::new(inner_w, body_full_h),
            ));
            surface.addSubview(&body_lbl);
        }
    }

    let btn_y = dialog_h - PAD_BOTTOM - BTN_H;
    if is_three_way && buttons.len() == 3 {
        // Classic macOS HIG 3-button split: Cancel on far left, Second + First grouped right.
        let cancel_btn = DialogButton::new(
            buttons[2].label,
            CGRect::new(
                CGPoint::new(PAD_X, btn_y),
                CGSize::new(btn_widths[2], BTN_H),
            ),
            buttons[2].tone,
            buttons[2].tag,
            &panel,
            mtm,
        );
        surface.addSubview(&cancel_btn);

        let first_x = dialog_w - PAD_X - btn_widths[0];
        let first_btn = DialogButton::new(
            buttons[0].label,
            CGRect::new(
                CGPoint::new(first_x, btn_y),
                CGSize::new(btn_widths[0], BTN_H),
            ),
            buttons[0].tone,
            buttons[0].tag,
            &panel,
            mtm,
        );
        surface.addSubview(&first_btn);

        let second_x = first_x - BTN_GAP - btn_widths[1];
        let second_btn = DialogButton::new(
            buttons[1].label,
            CGRect::new(
                CGPoint::new(second_x, btn_y),
                CGSize::new(btn_widths[1], BTN_H),
            ),
            buttons[1].tone,
            buttons[1].tag,
            &panel,
            mtm,
        );
        surface.addSubview(&second_btn);
    } else {
        // Right-aligned buttons: `buttons[0]` is rightmost primary action.
        let mut rx = dialog_w - PAD_X;
        for (spec, &bw) in buttons.iter().zip(btn_widths.iter()) {
            rx -= bw;
            let btn = DialogButton::new(
                spec.label,
                CGRect::new(CGPoint::new(rx, btn_y), CGSize::new(bw, BTN_H)),
                spec.tone,
                spec.tag,
                &panel,
                mtm,
            );
            surface.addSubview(&btn);
            rx -= BTN_GAP;
        }
    }

    if let Some(win) = owner.filter(|w| w.isVisible()) {
        let wf = win.frame();
        let mut x = (wf.origin.x + (wf.size.width - dialog_w) * 0.5).round();
        let mut y = (wf.origin.y + (wf.size.height - dialog_h) * 0.5).round();
        if let Some(screen) = win.screen() {
            let vf = screen.visibleFrame();
            x = x.clamp(
                vf.origin.x + 12.0,
                (vf.origin.x + vf.size.width - dialog_w - 12.0).max(vf.origin.x),
            );
            y = y.clamp(
                vf.origin.y + 12.0,
                (vf.origin.y + vf.size.height - dialog_h - 12.0).max(vf.origin.y),
            );
        }
        panel.setFrameOrigin(CGPoint::new(x, y));
    } else {
        panel.center();
    }

    panel.makeKeyAndOrderFront(None);
    let code = app.runModalForWindow(&panel);
    panel.orderOut(None);
    code
}

pub fn show_alert(
    title: &str,
    body: &str,
    _style: NSAlertStyle,
    ok_label: &str,
    mtm: MainThreadMarker,
) {
    let buttons = [ButtonSpec {
        label: ok_label,
        tone: DialogTone::Primary,
        tag: 1,
    }];
    let _ = run_dialog(title, body, &buttons, false, 1, 1, mtm);
}

pub fn confirm_alert(
    title: &str,
    body: &str,
    confirm_label: &str,
    cancel_label: &str,
    style: NSAlertStyle,
    mtm: MainThreadMarker,
) -> bool {
    let primary_tone = if style == NSAlertStyle::Critical {
        DialogTone::Destructive
    } else {
        DialogTone::Primary
    };
    let buttons = [
        ButtonSpec {
            label: confirm_label,
            tone: primary_tone,
            tag: 1,
        },
        ButtonSpec {
            label: cancel_label,
            tone: DialogTone::Secondary,
            tag: 0,
        },
    ];
    run_dialog(title, body, &buttons, false, 1, 0, mtm) == 1
}

/// Critical destructive confirmation dialog (Return and Escape both default to Cancel).
pub fn confirm_destructive_alert(
    title: &str,
    body: &str,
    destructive_label: &str,
    cancel_label: &str,
    mtm: MainThreadMarker,
) -> bool {
    let buttons = [
        ButtonSpec {
            label: destructive_label,
            tone: DialogTone::Destructive,
            tag: 1,
        },
        ButtonSpec {
            label: cancel_label,
            tone: DialogTone::Secondary,
            tag: 0,
        },
    ];
    run_dialog(title, body, &buttons, false, 0, 0, mtm) == 1
}

pub fn three_way_alert(
    title: &str,
    body: &str,
    first_label: &str,
    second_label: &str,
    cancel_label: &str,
    style: NSAlertStyle,
    mtm: MainThreadMarker,
) -> ThreeWayChoice {
    let first_tone = if style == NSAlertStyle::Critical {
        DialogTone::Destructive
    } else {
        DialogTone::Primary
    };
    let buttons = [
        ButtonSpec {
            label: first_label,
            tone: first_tone,
            tag: 0,
        },
        ButtonSpec {
            label: second_label,
            tone: DialogTone::Secondary,
            tag: 1,
        },
        ButtonSpec {
            label: cancel_label,
            tone: DialogTone::Secondary,
            tag: 2,
        },
    ];
    match run_dialog(title, body, &buttons, true, 0, 2, mtm) {
        0 => ThreeWayChoice::First,
        1 => ThreeWayChoice::Second,
        _ => ThreeWayChoice::Cancel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_width_adapts_to_body_and_button_row() {
        assert_eq!(
            compute_dialog_width("简短提示", &[80.0, 80.0], false),
            400.0
        );
        assert_eq!(
            compute_dialog_width(&"a".repeat(161), &[80.0, 80.0], false),
            448.0
        );
        assert_eq!(
            compute_dialog_width("1\n2\n3\n4\n5", &[80.0, 80.0], false),
            448.0
        );
        let wide = compute_dialog_width("short", &[180.0, 160.0, 90.0], true);
        assert!((506.0..=540.0).contains(&wide));
        assert_eq!(
            compute_dialog_width("short", &[220.0, 220.0, 220.0], true),
            540.0
        );
    }
}
