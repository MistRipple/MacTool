pub use mistkit::ui::controls::*;
pub use mistkit::ui::*;
use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSColor, NSEvent, NSFont, NSImageScaling, NSImageView, NSLineBreakMode, NSTextAlignment,
    NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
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
            self.apply_row_style();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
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
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_row_style();
        view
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

        let bg = if self.ivars().is_nav {
            if selected {
                if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.115)
                } else {
                    NSColor::blackColor().colorWithAlphaComponent(0.075)
                }
            } else if hovered {
                if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.055)
                } else {
                    NSColor::blackColor().colorWithAlphaComponent(0.04)
                }
            } else {
                NSColor::clearColor()
            }
        } else if selected {
            NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                if hovered { 0.17 } else { 0.13 }
            } else if hovered {
                0.105
            } else {
                0.075
            })
        } else if hovered {
            if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.045)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.032)
            }
        } else {
            NSColor::clearColor()
        };
        layer.setBackgroundColor(Some(&bg.CGColor()));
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
