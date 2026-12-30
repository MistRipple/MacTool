//! Layer-backed native controls shared by applications with a full-size window.
mod capsule;
mod feedback;
mod glass;
mod split_action;
use super::*;
pub use capsule::{CapsuleTone, MistCapsuleButton};
pub use feedback::{InlineFeedbackSlot, InlineFeedbackState};
pub use glass::{
    GlassStyle, SpecularRimView, clear_glass_tint, create_glass_effect_view,
    create_window_glass_backdrop, is_native_glass_view, rounded_mask_image, set_glass_content_view,
};
pub use split_action::MistSplitActionButton;
use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSButton, NSButtonType, NSColor, NSControlSize, NSEvent, NSFont, NSImageView,
    NSProgressIndicator, NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions,
    NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString};
use objc2_quartz_core::{CAGradientLayer, CATransaction};

// ---------------------------------------------------------------------------
// Flipped NSView for clean top-down coordinates
// ---------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct MistFlippedView;

    unsafe impl NSObjectProtocol for MistFlippedView {}

    impl MistFlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl MistFlippedView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// ---------------------------------------------------------------------------
// Appearance-reactive macOS Apple HIG Surfaces (`TidoSurfaceView`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotTone {
    Green,
    Amber,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Success,
    Info,
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SurfaceStyle {
    /// Subtle off-white (#F5F5F7) / deep obsidian (#161618) content canvas behind elevated cards.
    ContentCanvas,
    /// Elevated pure-white (#FFFFFF) / dark-elevated (#232326) App Store card with crisp hairline & soft shadow.
    ElevatedCard,
    /// Editorial spotlight showcase card with diagonal per-app accent ceramic wash & tinted hairline rim.
    AmbientSpotlightCard { r: f64, g: f64, b: f64 },
    /// Subtle recessed bottom strip inside an editorial spotlight card (clipped by parent corners).
    SpotlightFooterStrip,
    /// Compact subtle rounded metadata/capability chip (e.g. `Pure Rust`, `ScreenCaptureKit`).
    MetaChip,
    /// Soft inset strip inside an elevated card (e.g. quick-action bar or code well).
    CardFooterInset,
    /// Monospace code container with refined subtle contrast.
    CodeWell,
    /// Subtle Apple-blue update banner.
    UpdateBanner,
    /// Floating bottom toast pill with crisp shadow.
    Toast(ToastTone),
    /// Subtle appearance-calibrated translucent tint over a slim native Liquid Glass rail.
    SlimGlassRailTint,
    /// Luminous rounded Liquid Glass active tile inside a slim vertical icon rail.
    GlassRailActiveTile,
    /// Clean inline category tab pill inside the top workspace header.
    InlineCategoryPill { selected: bool },
    /// Subtle small tag pill.
    Pill { r: f64, g: f64, b: f64, alpha: f64 },
    /// Colored status dot.
    StatusDot(DotTone),
    /// Crisp 0.5pt Retina hairline divider.
    Hairline,
    /// Apple macOS Sequoia soft-gray segmented control track.
    SegmentedTrack,
    /// Apple macOS Sequoia crisp elevated white active segment thumb.
    SegmentedThumb,
    /// Edge-to-edge 10pt-rounded clipped screenshot frame with subtle 0.5pt border (zero white padding).
    ScreenshotFrame,
    /// Subtle frosted vertical chevron pill on the edge of the App Store screenshot carousel.
    CarouselChevron,
    /// Soft translucent icon badge behind intro / feature SF Symbols.
    IconBadge,
    /// Subtle bottom action dock bar with top hairline separation.
    BottomDock,
    /// Compact sidebar storage card inset.
    StorageWell,
}

pub struct SurfaceIvars {
    style: Cell<SurfaceStyle>,
    clips: bool,
    gradient: RefCell<Option<Retained<CAGradientLayer>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SurfaceIvars]
    pub struct MistCardView;

    unsafe impl NSObjectProtocol for MistCardView {}

    impl MistCardView {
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

        #[unsafe(method(layout))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            if let Some(ref grad) = *self.ivars().gradient.borrow()
                && let Some(layer) = self.layer()
            {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                grad.setFrame(layer.bounds());
                CATransaction::commit();
            }
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.setNeedsDisplay(true);
            self.apply_style();
        }
    }
);

impl MistCardView {
    pub fn new(
        frame: CGRect,
        style: SurfaceStyle,
        clips: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SurfaceIvars {
            style: Cell::new(style),
            clips,
            gradient: RefCell::new(None),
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
        layer.setMasksToBounds(self.ivars().clips);
        layer.setShadowOpacity(0.0);

        match self.ivars().style.get() {
            SurfaceStyle::ContentCanvas => {
                layer.setCornerRadius(0.0);
                layer.setBorderWidth(0.0);
                let col = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.071, 0.078, 0.098, 1.0)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.980, 0.984, 0.992, 1.0)
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            SurfaceStyle::ElevatedCard => {
                layer.setCornerRadius(12.0);
                layer.setBorderWidth(0.5);
                if dark {
                    let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.102, 0.114, 0.141, 1.0);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.085);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                } else {
                    let fill = NSColor::whiteColor();
                    let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.09, 0.16, 0.08);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                }
            }
            SurfaceStyle::AmbientSpotlightCard { r, g, b } => {
                layer.setCornerRadius(14.0);
                layer.setMasksToBounds(true);
                layer.setBorderWidth(0.75);
                let (base_fill, top_a, mid_a, border_a) = if dark {
                    (
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.102, 0.114, 0.141, 1.0),
                        0.24,
                        0.065,
                        0.30,
                    )
                } else {
                    (NSColor::whiteColor(), 0.14, 0.038, 0.24)
                };
                let c_top = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, top_a);
                let c_mid = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, mid_a);
                let c_end = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 0.0);
                let border = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, border_a);

                let mut slot = self.ivars().gradient.borrow_mut();
                let grad = slot.get_or_insert_with(|| {
                    let g = CAGradientLayer::new();
                    g.setStartPoint(CGPoint::new(0.0, 0.0));
                    g.setEndPoint(CGPoint::new(0.72, 0.90));
                    layer.insertSublayer_atIndex(&g, 0);
                    g
                });
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                grad.setFrame(layer.bounds());
                let colors: Retained<NSArray<AnyObject>> = unsafe {
                    let t_cg = c_top.CGColor();
                    let m_cg = c_mid.CGColor();
                    let e_cg = c_end.CGColor();
                    let ptrs: [&AnyObject; 3] = [
                        &*(t_cg.as_ref() as *const _),
                        &*(m_cg.as_ref() as *const _),
                        &*(e_cg.as_ref() as *const _),
                    ];
                    NSArray::from_slice(&ptrs)
                };
                unsafe { grad.setColors(Some(&colors)) };
                CATransaction::commit();

                layer.setBackgroundColor(Some(&base_fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::SpotlightFooterStrip => {
                layer.setCornerRadius(0.0);
                layer.setBorderWidth(0.0);
                let fill = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.035)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.09, 0.16, 0.030)
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
            }
            SurfaceStyle::MetaChip => {
                layer.setCornerRadius(6.0);
                layer.setBorderWidth(0.0);
                let fill = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.085)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.09, 0.16, 0.055)
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
            }
            SurfaceStyle::CardFooterInset => {
                layer.setCornerRadius(10.0);
                layer.setBorderWidth(0.0);
                let fill = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.045)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.965, 0.969, 0.978, 1.0)
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
            }
            SurfaceStyle::CodeWell => {
                layer.setCornerRadius(10.0);
                layer.setBorderWidth(0.5);
                let (fill, border) = if dark {
                    (
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.085, 0.090, 0.105, 1.0),
                        NSColor::whiteColor().colorWithAlphaComponent(0.08),
                    )
                } else {
                    (
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.955, 0.960, 0.972, 1.0),
                        NSColor::blackColor().colorWithAlphaComponent(0.06),
                    )
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::UpdateBanner => {
                layer.setCornerRadius(12.0);
                layer.setBorderWidth(0.5);
                let fill = NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                    0.16
                } else {
                    0.09
                });
                let border = NSColor::controlAccentColor().colorWithAlphaComponent(0.28);
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::Toast(tone) => {
                layer.setCornerRadius(18.0);
                layer.setBorderWidth(0.5);
                let bg = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.18, 0.19, 0.21, 0.97)
                } else {
                    NSColor::whiteColor().colorWithAlphaComponent(0.97)
                };
                let border = match tone {
                    ToastTone::Success => NSColor::systemGreenColor().colorWithAlphaComponent(0.45),
                    ToastTone::Info => NSColor::controlAccentColor().colorWithAlphaComponent(0.40),
                    ToastTone::Warning => {
                        NSColor::systemOrangeColor().colorWithAlphaComponent(0.50)
                    }
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
                layer.setShadowOpacity(if dark { 0.35 } else { 0.14 });
                layer.setShadowRadius(14.0);
                layer.setShadowOffset(CGSize::new(0.0, -4.0));
            }
            SurfaceStyle::SlimGlassRailTint => {
                layer.setCornerRadius(0.0);
                layer.setBorderWidth(0.0);
                let col = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.075, 0.092, 0.135, 0.36)
                } else {
                    NSColor::whiteColor().colorWithAlphaComponent(0.24)
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            SurfaceStyle::GlassRailActiveTile => {
                layer.setCornerRadius(12.0);
                layer.setBorderWidth(0.5);
                if dark {
                    let fill = NSColor::whiteColor().colorWithAlphaComponent(0.16);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.22);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                    layer.setShadowOpacity(0.26);
                } else {
                    let fill = NSColor::whiteColor().colorWithAlphaComponent(0.88);
                    let border =
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.12, 0.22, 0.075);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                    layer.setShadowOpacity(0.09);
                }
                layer.setShadowRadius(6.0);
                layer.setShadowOffset(CGSize::new(0.0, -2.0));
            }
            SurfaceStyle::InlineCategoryPill { selected } => {
                layer.setCornerRadius(8.0);
                layer.setBorderWidth(0.0);
                let col = if selected {
                    if dark {
                        NSColor::whiteColor().colorWithAlphaComponent(0.11)
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.09, 0.16, 0.075)
                    }
                } else {
                    NSColor::clearColor()
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            SurfaceStyle::Pill { r, g, b, alpha } => {
                layer.setCornerRadius((self.frame().size.height * 0.5).min(8.0));
                layer.setBorderWidth(0.0);
                let col = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, alpha);
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            SurfaceStyle::StatusDot(tone) => {
                layer.setCornerRadius(self.frame().size.height * 0.5);
                layer.setBorderWidth(0.0);
                let col = match tone {
                    DotTone::Green => NSColor::systemGreenColor(),
                    DotTone::Amber => NSColor::systemOrangeColor(),
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            SurfaceStyle::Hairline => {
                layer.setCornerRadius(0.0);
                layer.setBorderWidth(0.0);
                let col = if dark {
                    NSColor::whiteColor().colorWithAlphaComponent(0.10)
                } else {
                    NSColor::blackColor().colorWithAlphaComponent(0.085)
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            SurfaceStyle::SegmentedTrack => {
                layer.setCornerRadius(8.0);
                layer.setBorderWidth(0.5);
                if dark {
                    let fill = NSColor::whiteColor().colorWithAlphaComponent(0.08);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.06);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                } else {
                    let fill = NSColor::blackColor().colorWithAlphaComponent(0.055);
                    let border = NSColor::blackColor().colorWithAlphaComponent(0.045);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                }
            }
            SurfaceStyle::SegmentedThumb => {
                layer.setCornerRadius(6.5);
                layer.setBorderWidth(0.5);
                if dark {
                    let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.25, 0.255, 0.275, 1.0);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.12);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                    layer.setShadowOpacity(0.22);
                } else {
                    let fill = NSColor::whiteColor();
                    let border = NSColor::blackColor().colorWithAlphaComponent(0.06);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                    layer.setShadowOpacity(0.08);
                }
                layer.setShadowRadius(2.5);
                layer.setShadowOffset(CGSize::new(0.0, -1.0));
            }
            SurfaceStyle::ScreenshotFrame => {
                layer.setCornerRadius(10.0);
                layer.setBorderWidth(0.5);
                layer.setMasksToBounds(true);
                if dark {
                    let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.085, 0.095, 1.0);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.12);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                } else {
                    let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.94, 0.945, 0.955, 1.0);
                    let border = NSColor::blackColor().colorWithAlphaComponent(0.09);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                }
            }
            SurfaceStyle::CarouselChevron => {
                layer.setCornerRadius(8.0);
                layer.setBorderWidth(0.5);
                let fill =
                    NSColor::blackColor().colorWithAlphaComponent(if dark { 0.56 } else { 0.46 });
                let border = NSColor::whiteColor().colorWithAlphaComponent(0.18);
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::IconBadge => {
                layer.setCornerRadius(10.0);
                layer.setBorderWidth(0.5);
                let accent = NSColor::controlAccentColor();
                let fill = accent.colorWithAlphaComponent(if dark { 0.16 } else { 0.095 });
                let border = accent.colorWithAlphaComponent(if dark { 0.24 } else { 0.14 });
                layer.setBackgroundColor(Some(&fill.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::BottomDock => {
                layer.setCornerRadius(0.0);
                layer.setBorderWidth(0.0);
                let fill = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.115, 0.118, 0.132, 0.96)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.985, 0.987, 0.992, 0.96)
                };
                layer.setBackgroundColor(Some(&fill.CGColor()));
            }
            SurfaceStyle::StorageWell => {
                layer.setCornerRadius(9.0);
                layer.setBorderWidth(0.5);
                if dark {
                    let fill = NSColor::whiteColor().colorWithAlphaComponent(0.055);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.08);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                } else {
                    let fill = NSColor::blackColor().colorWithAlphaComponent(0.04);
                    let border = NSColor::blackColor().colorWithAlphaComponent(0.06);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                }
            }
        }
    }
}

/// Authentic macOS Sequoia soft-gray-track + crisp-white-thumb segmented switcher.
pub fn make_apple_segmented_tabs(
    labels: &[&str],
    selected_idx: usize,
    frame: CGRect,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<MistCardView> {
    let track = MistCardView::new(frame, SurfaceStyle::SegmentedTrack, false, mtm);
    let count = labels.len().max(1);
    let pad = 2.0;
    let inner_w = (frame.size.width - pad * 2.0).max(1.0);
    let seg_w = inner_w / count as f64;
    let seg_h = (frame.size.height - pad * 2.0).max(1.0);

    for (idx, text) in labels.iter().enumerate() {
        let sx = pad + idx as f64 * seg_w;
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
        lbl.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, weight)));
        lbl.setAlignment(NSTextAlignment::Center);
        let fg = if active {
            NSColor::labelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        lbl.setTextColor(Some(&fg));
        lbl.setFrame(CGRect::new(
            CGPoint::new(sx + 2.0, pad + ((seg_h - 16.0) * 0.5).floor()),
            CGSize::new(seg_w - 4.0, 16.0),
        ));
        track.addSubview(&lbl);

        let hit = make_transparent_hit_button(
            CGRect::new(CGPoint::new(sx, pad), CGSize::new(seg_w, seg_h)),
            idx as isize,
            mtm,
        );
        unsafe {
            hit.setTitle(&NSString::from_str(text));
            hit.setTarget(Some(target));
            hit.setAction(Some(action));
        }
        track.addSubview(&hit);
    }

    track
}

#[allow(clippy::too_many_arguments)]
pub fn make_symbol_button_sized(
    symbol: &str,
    point_size: f64,
    semibold: bool,
    tooltip: &str,
    frame: CGRect,
    tag: isize,
    tint: Option<&NSColor>,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(NSButton::alloc(mtm), frame);
    btn.setTitle(&NSString::from_str(""));
    btn.setBordered(false);
    btn.setButtonType(NSButtonType::MomentaryPushIn);
    btn.setToolTip(Some(&NSString::from_str(tooltip)));
    if let Some(img) = sf_symbol(symbol, point_size, semibold) {
        btn.setImage(Some(&img));
        if let Some(c) = tint {
            btn.setContentTintColor(Some(c));
        } else {
            btn.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        }
    }
    btn.setTag(tag);
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}

#[allow(clippy::too_many_arguments)]
pub fn make_symbol_button(
    symbol: &str,
    tooltip: &str,
    frame: CGRect,
    tag: isize,
    tint: Option<&NSColor>,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    make_symbol_button_sized(
        symbol, 15.0, false, tooltip, frame, tag, tint, target, action, mtm,
    )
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
