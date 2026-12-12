use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSAppearance,
    NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSButton, NSButtonType,
    NSCellImagePosition, NSColor, NSControlSize, NSEvent, NSFont, NSImage, NSImageScaling,
    NSImageSymbolConfiguration, NSImageView, NSLineBreakMode, NSMenu, NSProgressIndicator,
    NSProgressIndicatorStyle, NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions,
    NSView, NSWindow,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString};
use objc2_quartz_core::{CAGradientLayer, CALayer, kCAGradientLayerRadial};

/// Detects whether a view is currently rendering in macOS Dark Mode.
pub fn is_dark_appearance(view: &NSView) -> bool {
    let appearance: Retained<NSAppearance> = view.effectiveAppearance();
    let name = appearance.name();
    let is_dark_aqua = unsafe { name.isEqualToString(NSAppearanceNameDarkAqua) };
    is_dark_aqua || name.to_string().to_ascii_lowercase().contains("dark")
}

// ---------------------------------------------------------------------------
// Flipped NSView for clean top-down coordinates
// ---------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct TidoFlippedView;

    unsafe impl NSObjectProtocol for TidoFlippedView {}

    impl TidoFlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl TidoFlippedView {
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
    /// Soft inset strip inside an elevated card (e.g. quick-action bar or code well).
    CardFooterInset,
    /// Monospace code container with refined subtle contrast.
    CodeWell,
    /// Subtle Apple-blue update banner.
    UpdateBanner,
    /// Floating bottom toast pill with crisp shadow.
    Toast(ToastTone),
    /// Translucent App Store sidebar row highlight.
    NavRow { selected: bool },
    /// Subtle small tag pill.
    Pill { r: f64, g: f64, b: f64, alpha: f64 },
    /// Colored status dot.
    StatusDot(DotTone),
    /// Crisp 0.5pt Retina hairline divider.
    Hairline,
    /// Frosted editorial eyebrow badge pill inside the Hero banner.
    HeroEyebrowPill,
    /// Floating icon pedestal on Hero banner.
    HeroIconPedestal,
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
    /// Appearance-aware treemap tile with crisp hue-matched border.
    TreemapTile { r: f64, g: f64, b: f64 },
    /// Subtle bottom action dock bar with top hairline separation.
    BottomDock,
    /// Compact sidebar storage card inset.
    StorageWell,
}

pub struct SurfaceIvars {
    style: Cell<SurfaceStyle>,
    clips: bool,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SurfaceIvars]
    pub struct TidoCardView;

    unsafe impl NSObjectProtocol for TidoCardView {}

    impl TidoCardView {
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
            self.setNeedsDisplay(true);
            self.apply_style();
        }
    }
);

impl TidoCardView {
    pub fn new(
        frame: CGRect,
        style: SurfaceStyle,
        clips: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SurfaceIvars {
            style: Cell::new(style),
            clips,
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
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.095, 0.098, 0.110, 1.0)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.961, 0.965, 0.973, 1.0)
                };
                layer.setBackgroundColor(Some(&col.CGColor()));
            }
            SurfaceStyle::ElevatedCard => {
                layer.setCornerRadius(10.0);
                layer.setBorderWidth(0.5);
                if dark {
                    let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.138, 0.141, 0.154, 1.0);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.095);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                } else {
                    let fill = NSColor::whiteColor();
                    let border = NSColor::blackColor().colorWithAlphaComponent(0.085);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                }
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
            SurfaceStyle::NavRow { selected } => {
                layer.setCornerRadius(8.0);
                layer.setBorderWidth(0.0);
                let bg = if selected {
                    if dark {
                        NSColor::whiteColor().colorWithAlphaComponent(0.11)
                    } else {
                        NSColor::blackColor().colorWithAlphaComponent(0.075)
                    }
                } else {
                    NSColor::clearColor()
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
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
            SurfaceStyle::HeroEyebrowPill => {
                layer.setCornerRadius(self.frame().size.height * 0.5);
                layer.setBorderWidth(0.5);
                if dark {
                    let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.35, 0.65, 1.0, 0.16);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.18);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                } else {
                    let fill = NSColor::whiteColor().colorWithAlphaComponent(0.68);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.85);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                }
            }
            SurfaceStyle::HeroIconPedestal => {
                layer.setCornerRadius(16.0);
                layer.setBorderWidth(0.75);
                if dark {
                    let fill = NSColor::whiteColor().colorWithAlphaComponent(0.10);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.20);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                    let shadow_col = NSColor::blackColor();
                    layer.setShadowColor(Some(&shadow_col.CGColor()));
                    layer.setShadowOpacity(0.30);
                    layer.setShadowRadius(8.0);
                    layer.setShadowOffset(CGSize::new(0.0, -3.5));
                } else {
                    let fill = NSColor::whiteColor().colorWithAlphaComponent(0.38);
                    let border = NSColor::whiteColor().colorWithAlphaComponent(0.72);
                    layer.setBackgroundColor(Some(&fill.CGColor()));
                    layer.setBorderColor(Some(&border.CGColor()));
                    let shadow_col =
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.24, 0.62, 1.0);
                    layer.setShadowColor(Some(&shadow_col.CGColor()));
                    layer.setShadowOpacity(0.14);
                    layer.setShadowRadius(8.0);
                    layer.setShadowOffset(CGSize::new(0.0, -3.5));
                }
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
            SurfaceStyle::TreemapTile { r, g, b } => {
                layer.setCornerRadius(8.0);
                layer.setBorderWidth(0.75);
                let fill = NSColor::colorWithSRGBRed_green_blue_alpha(
                    r,
                    g,
                    b,
                    if dark { 0.26 } else { 0.18 },
                );
                let border = NSColor::colorWithSRGBRed_green_blue_alpha(
                    r,
                    g,
                    b,
                    if dark { 0.48 } else { 0.34 },
                );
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
// Native macOS Sequoia Liquid-Prism Editorial Hero Card (`TidoHeroView`)
// ---------------------------------------------------------------------------

pub struct HeroIvars {
    backdrop: Retained<CALayer>,
    base_grad: Retained<CAGradientLayer>,
    bloom_sky: Retained<CAGradientLayer>,
    bloom_prism: Retained<CAGradientLayer>,
    sheen_grad: Retained<CAGradientLayer>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HeroIvars]
    pub struct TidoHeroView;

    unsafe impl NSObjectProtocol for TidoHeroView {}

    impl TidoHeroView {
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
            self.apply_hero_style();
        }

        #[unsafe(method(layout))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            self.layout_gradient_layers();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_hero_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_hero_style();
        }
    }
);

fn set_grad_colors_3(grad: &CAGradientLayer, c1: &NSColor, c2: &NSColor, c3: &NSColor) {
    let g1 = c1.CGColor();
    let g2 = c2.CGColor();
    let g3 = c3.CGColor();
    let colors: Retained<NSArray<AnyObject>> = unsafe {
        let ptrs: [&AnyObject; 3] = [
            &*(g1.as_ref() as *const _),
            &*(g2.as_ref() as *const _),
            &*(g3.as_ref() as *const _),
        ];
        NSArray::from_slice(&ptrs)
    };
    unsafe {
        grad.setColors(Some(&colors));
    }
}

fn set_grad_colors_2(grad: &CAGradientLayer, c1: &NSColor, c2: &NSColor) {
    let g1 = c1.CGColor();
    let g2 = c2.CGColor();
    let colors: Retained<NSArray<AnyObject>> = unsafe {
        let ptrs: [&AnyObject; 2] = [&*(g1.as_ref() as *const _), &*(g2.as_ref() as *const _)];
        NSArray::from_slice(&ptrs)
    };
    unsafe {
        grad.setColors(Some(&colors));
    }
}

impl TidoHeroView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let backdrop = CALayer::layer();
        backdrop.setCornerRadius(16.0);
        backdrop.setMasksToBounds(true);

        let base_grad = CAGradientLayer::layer();
        base_grad.setStartPoint(CGPoint::new(0.0, 0.0));
        base_grad.setEndPoint(CGPoint::new(1.0, 1.0));

        // Pure GPU radial aurora bloom #1 (upper-right sky glow behind floating icons)
        let bloom_sky = CAGradientLayer::layer();
        bloom_sky.setType(unsafe { kCAGradientLayerRadial });
        bloom_sky.setStartPoint(CGPoint::new(0.5, 0.5));
        bloom_sky.setEndPoint(CGPoint::new(1.0, 1.0));

        // Pure GPU radial aurora bloom #2 (lower-right iridescent coral/violet prism)
        let bloom_prism = CAGradientLayer::layer();
        bloom_prism.setType(unsafe { kCAGradientLayerRadial });
        bloom_prism.setStartPoint(CGPoint::new(0.5, 0.5));
        bloom_prism.setEndPoint(CGPoint::new(1.0, 1.0));

        // Crisp top-edge Liquid Glass specular reflection
        let sheen_grad = CAGradientLayer::layer();
        sheen_grad.setStartPoint(CGPoint::new(0.5, 0.0));
        sheen_grad.setEndPoint(CGPoint::new(0.5, 0.42));

        backdrop.addSublayer(&base_grad);
        backdrop.addSublayer(&bloom_sky);
        backdrop.addSublayer(&bloom_prism);
        backdrop.addSublayer(&sheen_grad);

        let this = mtm.alloc::<Self>().set_ivars(HeroIvars {
            backdrop: backdrop.clone(),
            base_grad,
            bloom_sky,
            bloom_prism,
            sheen_grad,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);

        if let Some(layer) = view.layer() {
            layer.setCornerRadius(16.0);
            layer.setMasksToBounds(false);
            layer.addSublayer(&backdrop);
        }
        view.layout_gradient_layers();
        view.apply_hero_style();
        view
    }

    fn layout_gradient_layers(&self) {
        let b = self.bounds();
        let w = b.size.width;
        let h = b.size.height;
        let iv = self.ivars();
        iv.backdrop.setFrame(b);
        iv.base_grad.setFrame(b);
        iv.sheen_grad.setFrame(b);
        // Oversized smooth radial fields so edges fade completely to 0 before hitting card bounds
        iv.bloom_sky.setFrame(CGRect::new(
            CGPoint::new(w - 390.0, -135.0),
            CGSize::new(500.0, 380.0),
        ));
        iv.bloom_prism.setFrame(CGRect::new(
            CGPoint::new(w - 490.0, h - 185.0),
            CGSize::new(470.0, 320.0),
        ));
    }

    fn apply_hero_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        self.layout_gradient_layers();
        let dark = is_dark_appearance(self);
        let iv = self.ivars();

        if dark {
            // Apple Sequoia Midnight Sapphire & Aurora Prism
            let c1 = NSColor::colorWithSRGBRed_green_blue_alpha(0.068, 0.095, 0.175, 1.0);
            let c2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.088, 0.148, 0.295, 1.0);
            let c3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.125, 0.112, 0.268, 1.0);
            set_grad_colors_3(&iv.base_grad, &c1, &c2, &c3);

            let s1 = NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.56, 1.00, 0.52);
            let s2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.72, 1.00, 0.20);
            let s3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.72, 1.00, 0.00);
            set_grad_colors_3(&iv.bloom_sky, &s1, &s2, &s3);

            let p1 = NSColor::colorWithSRGBRed_green_blue_alpha(1.00, 0.43, 0.32, 0.30);
            let p2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.58, 0.36, 0.98, 0.16);
            let p3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.58, 0.36, 0.98, 0.00);
            set_grad_colors_3(&iv.bloom_prism, &p1, &p2, &p3);

            let sh1 = NSColor::whiteColor().colorWithAlphaComponent(0.11);
            let sh2 = NSColor::whiteColor().colorWithAlphaComponent(0.00);
            set_grad_colors_2(&iv.sheen_grad, &sh1, &sh2);

            let border = NSColor::whiteColor().colorWithAlphaComponent(0.14);
            iv.backdrop.setBorderWidth(0.5);
            iv.backdrop.setBorderColor(Some(&border.CGColor()));
            layer.setBorderWidth(0.0);
            layer.setBackgroundColor(Some(&c1.CGColor()));
            let shadow_col = NSColor::blackColor();
            layer.setShadowColor(Some(&shadow_col.CGColor()));
            layer.setShadowOpacity(0.28);
            layer.setShadowRadius(8.0);
            layer.setShadowOffset(CGSize::new(0.0, -3.5));
        } else {
            // Apple Sequoia Daylight Sky & Liquid Glass Iridescent Prism
            let c1 = NSColor::colorWithSRGBRed_green_blue_alpha(0.875, 0.930, 1.000, 1.0);
            let c2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.795, 0.890, 1.000, 1.0);
            let c3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.855, 0.835, 1.000, 1.0);
            set_grad_colors_3(&iv.base_grad, &c1, &c2, &c3);

            let s1 = NSColor::colorWithSRGBRed_green_blue_alpha(0.04, 0.52, 1.00, 0.34);
            let s2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.22, 0.72, 1.00, 0.14);
            let s3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.22, 0.72, 1.00, 0.00);
            set_grad_colors_3(&iv.bloom_sky, &s1, &s2, &s3);

            let p1 = NSColor::colorWithSRGBRed_green_blue_alpha(1.00, 0.45, 0.56, 0.24);
            let p2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.56, 0.38, 0.98, 0.13);
            let p3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.56, 0.38, 0.98, 0.00);
            set_grad_colors_3(&iv.bloom_prism, &p1, &p2, &p3);

            let sh1 = NSColor::whiteColor().colorWithAlphaComponent(0.45);
            let sh2 = NSColor::whiteColor().colorWithAlphaComponent(0.00);
            set_grad_colors_2(&iv.sheen_grad, &sh1, &sh2);

            let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.18, 0.42, 0.86, 0.14);
            iv.backdrop.setBorderWidth(0.5);
            iv.backdrop.setBorderColor(Some(&border.CGColor()));
            layer.setBorderWidth(0.0);
            layer.setBackgroundColor(Some(&c1.CGColor()));
            let shadow_col = NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.28, 0.72, 1.0);
            layer.setShadowColor(Some(&shadow_col.CGColor()));
            layer.setShadowOpacity(0.10);
            layer.setShadowRadius(8.0);
            layer.setShadowOffset(CGSize::new(0.0, -3.5));
        }
    }
}

// ---------------------------------------------------------------------------
// Authentic Apple App Store Capsule Button (`TidoCapsuleButton`)
// ---------------------------------------------------------------------------

/// Native macOS inline 3-state feedback for short or instant actions
/// (refresh, scan, sync, copy, clear cache, check updates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineFeedbackState {
    Idle,
    Loading,
    Confirmed { seq: u64, label: Option<String> },
}

pub struct InlineFeedbackSlotIvars {
    idle_view: Retained<NSView>,
    spinner: Retained<NSProgressIndicator>,
    confirmed_icon: Retained<NSImageView>,
    confirmed_pill: Option<Retained<TidoCapsuleButton>>,
    spinner_running: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = InlineFeedbackSlotIvars]
    pub struct InlineFeedbackSlot;

    unsafe impl NSObjectProtocol for InlineFeedbackSlot {}

    impl InlineFeedbackSlot {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl InlineFeedbackSlot {
    /// Creates a self-contained zero-rebuild capsule slot (`Idle` button, centered `Small 16×16`
    /// native spinning `NSProgressIndicator`, green `checkmark.circle.fill` / `✓` pill).
    #[allow(clippy::too_many_arguments)]
    pub fn new_capsule(
        idle_title: &str,
        frame: CGRect,
        tone: CapsuleTone,
        font_size: f64,
        tag: isize,
        enabled: bool,
        initial_state: &InlineFeedbackState,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let local_bounds = CGRect::new(CGPoint::ZERO, frame.size);
        let idle_btn = TidoCapsuleButton::new(
            idle_title,
            local_bounds,
            tone,
            font_size,
            tag,
            target,
            action,
            mtm,
        );
        idle_btn.set_enabled(enabled);

        let confirmed_pill = TidoCapsuleButton::new(
            "✓",
            local_bounds,
            CapsuleTone::ConfirmedGreen,
            font_size,
            tag,
            target,
            action,
            mtm,
        );
        confirmed_pill.set_enabled(false);
        confirmed_pill.setHidden(true);

        let spinner = make_native_spinner(local_bounds, NSControlSize::Small, false, mtm);
        let confirmed_icon = make_confirmed_check_icon(local_bounds, 19.0, mtm);
        confirmed_icon.setHidden(true);

        let idle_as_view: Retained<NSView> = idle_btn.into_super();
        let this = mtm.alloc::<Self>().set_ivars(InlineFeedbackSlotIvars {
            idle_view: idle_as_view.clone(),
            spinner: spinner.clone(),
            confirmed_icon: confirmed_icon.clone(),
            confirmed_pill: Some(confirmed_pill.clone()),
            spinner_running: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.addSubview(&idle_as_view);
        view.addSubview(&confirmed_pill);
        view.addSubview(&confirmed_icon);
        view.addSubview(&spinner);
        view.apply_state(initial_state);
        view
    }

    /// Creates a self-contained zero-rebuild compact status-dot slot (`8×8` dot, centered
    /// `Mini 12×12` native spinning `NSProgressIndicator`, centered green `checkmark.circle.fill`).
    pub fn new_status_dot(
        frame: CGRect,
        dot_tone: DotTone,
        initial_state: &InlineFeedbackState,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let local_bounds = CGRect::new(CGPoint::ZERO, frame.size);
        let dot = TidoCardView::new(
            CGRect::new(
                CGPoint::new(
                    (frame.size.width - 8.0) * 0.5,
                    (frame.size.height - 8.0) * 0.5,
                ),
                CGSize::new(8.0, 8.0),
            ),
            SurfaceStyle::StatusDot(dot_tone),
            false,
            mtm,
        );
        let spinner = make_native_spinner(local_bounds, NSControlSize::Mini, false, mtm);
        let confirmed_icon = make_confirmed_check_icon(local_bounds, 14.0, mtm);
        confirmed_icon.setHidden(true);

        let idle_as_view: Retained<NSView> = dot.into_super();
        let this = mtm.alloc::<Self>().set_ivars(InlineFeedbackSlotIvars {
            idle_view: idle_as_view.clone(),
            spinner: spinner.clone(),
            confirmed_icon: confirmed_icon.clone(),
            confirmed_pill: None,
            spinner_running: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.addSubview(&idle_as_view);
        view.addSubview(&confirmed_icon);
        view.addSubview(&spinner);
        view.apply_state(initial_state);
        view
    }

    /// Pure in-place `< 0.05ms` state switch via `setHidden` & native `NSProgressIndicator`
    /// animation control — never rebuilds the parent view, never drops focus, never resets
    /// sibling spinners.
    pub fn apply_state(&self, state: &InlineFeedbackState) {
        let iv = self.ivars();
        match state {
            InlineFeedbackState::Idle => {
                iv.idle_view.setHidden(false);
                if iv.spinner_running.get() {
                    unsafe { iv.spinner.stopAnimation(None) };
                    iv.spinner_running.set(false);
                }
                iv.confirmed_icon.setHidden(true);
                if let Some(ref pill) = iv.confirmed_pill {
                    pill.setHidden(true);
                }
            }
            InlineFeedbackState::Loading => {
                iv.idle_view.setHidden(true);
                iv.confirmed_icon.setHidden(true);
                if let Some(ref pill) = iv.confirmed_pill {
                    pill.setHidden(true);
                }
                if !iv.spinner_running.get() {
                    unsafe { iv.spinner.startAnimation(None) };
                    iv.spinner_running.set(true);
                }
            }
            InlineFeedbackState::Confirmed { label, .. } => {
                iv.idle_view.setHidden(true);
                if iv.spinner_running.get() {
                    unsafe { iv.spinner.stopAnimation(None) };
                    iv.spinner_running.set(false);
                }
                if let (Some(txt), Some(pill)) = (label.as_deref(), iv.confirmed_pill.as_ref()) {
                    pill.set_title(txt);
                    pill.setHidden(false);
                    iv.confirmed_icon.setHidden(true);
                } else {
                    if let Some(ref pill) = iv.confirmed_pill {
                        pill.setHidden(true);
                    }
                    iv.confirmed_icon.setHidden(false);
                }
            }
        }
    }
}

/// Native macOS `NSProgressIndicator` (Spinning) centered inside `slot_frame`.
/// - `NSControlSize::Small`: 16×16 for toolbar & button slots.
/// - `NSControlSize::Mini`: 12×12 for compact status-dot slots.
pub fn make_native_spinner(
    slot_frame: CGRect,
    control_size: NSControlSize,
    start_now: bool,
    mtm: MainThreadMarker,
) -> Retained<NSProgressIndicator> {
    let dim = if control_size == NSControlSize::Mini {
        12.0
    } else {
        16.0
    };
    let x = slot_frame.origin.x + (slot_frame.size.width - dim) * 0.5;
    let y = slot_frame.origin.y + (slot_frame.size.height - dim) * 0.5;
    let spin = NSProgressIndicator::initWithFrame(
        NSProgressIndicator::alloc(mtm),
        CGRect::new(CGPoint::new(x, y), CGSize::new(dim, dim)),
    );
    spin.setStyle(NSProgressIndicatorStyle::Spinning);
    spin.setControlSize(control_size);
    spin.setIndeterminate(true);
    spin.setDisplayedWhenStopped(false);
    if start_now {
        unsafe { spin.startAnimation(None) };
    }
    spin
}

/// Native green `checkmark.circle.fill` (`systemGreenColor`) centered inside `slot_frame`.
pub fn make_confirmed_check_icon(
    slot_frame: CGRect,
    dim: f64,
    mtm: MainThreadMarker,
) -> Retained<NSImageView> {
    let iv = NSImageView::initWithFrame(NSImageView::alloc(mtm), slot_frame);
    iv.setImageScaling(NSImageScaling::ScaleNone);
    if let Some(img) = sf_symbol("checkmark.circle.fill", (dim - 1.0).max(12.0), false) {
        iv.setImage(Some(&img));
        iv.setContentTintColor(Some(&NSColor::systemGreenColor()));
    }
    iv
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsuleTone {
    /// Vivid Apple Blue fill + crisp white semibold text (Get / Update / Primary CTA).
    PrimaryAccent,
    /// Soft translucent Apple Blue tint + blue semibold text (Open / Secondary action).
    SoftAccent,
    /// Soft neutral tinted pill + label text (Compact actions like Refresh / Restart / Copy).
    SoftNeutral,
    /// Appearance-adaptive Liquid Glass secondary pill for Hero cards.
    HeroGlass,
    /// Native macOS system-green confirmed pill (`✓ 已完成` / `✓ 已复制`) for inline 3-state feedback.
    ConfirmedGreen,
    /// Apple system red fill + white text for final Trash confirmation CTA.
    DestructiveRed,
}

pub struct CapsuleIvars {
    tone: Cell<CapsuleTone>,
    hovered: Cell<bool>,
    enabled: Cell<bool>,
    hit_button: Retained<NSButton>,
    label: Retained<NSTextField>,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CapsuleIvars]
    pub struct TidoCapsuleButton;

    unsafe impl NSObjectProtocol for TidoCapsuleButton {}

    impl TidoCapsuleButton {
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
            self.apply_capsule_style();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_capsule_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_capsule_style();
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
            if self.ivars().enabled.get() {
                self.ivars().hovered.set(true);
                self.apply_capsule_style();
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.apply_capsule_style();
        }
    }
);

impl TidoCapsuleButton {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        title: &str,
        frame: CGRect,
        tone: CapsuleTone,
        font_size: f64,
        tag: isize,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let label = make_label(title, font_size, true, false, mtm);
        label.setAlignment(NSTextAlignment::Center);
        let text_h = (font_size + 4.0).ceil();
        let text_y = ((frame.size.height - text_h) * 0.5).round().max(0.0);
        label.setFrame(CGRect::new(
            CGPoint::new(8.0, text_y),
            CGSize::new((frame.size.width - 16.0).round().max(12.0), text_h),
        ));

        let hit_button =
            make_transparent_hit_button(CGRect::new(CGPoint::ZERO, frame.size), tag, mtm);
        unsafe {
            hit_button.setTitle(&NSString::from_str(title));
            hit_button.setTarget(Some(target));
            hit_button.setAction(Some(action));
        }

        let this = mtm.alloc::<Self>().set_ivars(CapsuleIvars {
            tone: Cell::new(tone),
            hovered: Cell::new(false),
            enabled: Cell::new(true),
            hit_button: hit_button.clone(),
            label: label.clone(),
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.addSubview(&label);
        view.addSubview(&hit_button);
        view.apply_capsule_style();
        view
    }

    pub fn set_title(&self, title: &str) {
        self.ivars()
            .label
            .setStringValue(&NSString::from_str(title));
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.ivars().enabled.set(enabled);
        self.ivars().hit_button.setEnabled(enabled);
        if !enabled {
            self.ivars().hovered.set(false);
        }
        self.apply_capsule_style();
    }

    fn apply_capsule_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let hovered = self.ivars().hovered.get();
        let enabled = self.ivars().enabled.get();
        let h = self.frame().size.height;
        layer.setCornerRadius(h * 0.5);
        layer.setBorderWidth(0.0);

        let apple_blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.478, 1.0, 1.0);
        let apple_blue_hover = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.420, 0.920, 1.0);

        let (bg, fg, border_opt) = match self.ivars().tone.get() {
            CapsuleTone::PrimaryAccent => (
                if !enabled {
                    apple_blue.colorWithAlphaComponent(0.45)
                } else if hovered {
                    apple_blue_hover
                } else {
                    apple_blue
                },
                NSColor::whiteColor().colorWithAlphaComponent(if enabled { 1.0 } else { 0.85 }),
                None,
            ),
            CapsuleTone::SoftAccent => (
                apple_blue.colorWithAlphaComponent(if !enabled {
                    if dark { 0.14 } else { 0.10 }
                } else if hovered {
                    if dark { 0.28 } else { 0.19 }
                } else if dark {
                    0.20
                } else {
                    0.12
                }),
                if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.67, 1.0, 1.0)
                } else {
                    apple_blue
                }
                .colorWithAlphaComponent(if enabled { 1.0 } else { 0.56 }),
                None,
            ),
            CapsuleTone::SoftNeutral => {
                let ink = if dark {
                    NSColor::whiteColor()
                } else {
                    NSColor::blackColor()
                };
                let bg_alpha = if !enabled {
                    if dark { 0.065 } else { 0.055 }
                } else if hovered {
                    if dark { 0.16 } else { 0.115 }
                } else if dark {
                    0.10
                } else {
                    0.075
                };
                let fg_alpha = if enabled {
                    if dark { 0.90 } else { 0.85 }
                } else if dark {
                    0.48
                } else {
                    0.46
                };
                let border_alpha = if dark {
                    if hovered { 0.14 } else { 0.09 }
                } else if hovered {
                    0.12
                } else {
                    0.08
                };
                (
                    ink.colorWithAlphaComponent(bg_alpha),
                    ink.colorWithAlphaComponent(fg_alpha),
                    Some(ink.colorWithAlphaComponent(border_alpha)),
                )
            }
            CapsuleTone::HeroGlass => {
                if dark {
                    (
                        NSColor::whiteColor().colorWithAlphaComponent(if hovered {
                            0.22
                        } else {
                            0.13
                        }),
                        NSColor::whiteColor().colorWithAlphaComponent(0.95),
                        Some(NSColor::whiteColor().colorWithAlphaComponent(0.24)),
                    )
                } else {
                    (
                        NSColor::whiteColor().colorWithAlphaComponent(if hovered {
                            0.92
                        } else {
                            0.74
                        }),
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.11, 0.22, 0.92),
                        Some(NSColor::whiteColor().colorWithAlphaComponent(0.92)),
                    )
                }
            }
            CapsuleTone::ConfirmedGreen => {
                if dark {
                    let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.14, 0.54, 0.30, 0.92);
                    let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.84, 0.48, 0.55);
                    (bg, NSColor::whiteColor(), Some(border))
                } else {
                    let bg = NSColor::whiteColor().colorWithAlphaComponent(0.92);
                    let fg = NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.54, 0.24, 1.0);
                    let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.68, 0.34, 0.45);
                    (bg, fg, Some(border))
                }
            }
            CapsuleTone::DestructiveRed => {
                let red = NSColor::systemRedColor();
                let bg = if !enabled {
                    red.colorWithAlphaComponent(0.45)
                } else if hovered {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.86, 0.18, 0.15, 1.0)
                } else {
                    red
                };
                (
                    bg,
                    NSColor::whiteColor().colorWithAlphaComponent(if enabled { 1.0 } else { 0.85 }),
                    None,
                )
            }
        };

        layer.setBackgroundColor(Some(&bg.CGColor()));
        if let Some(border) = border_opt {
            layer.setBorderWidth(0.75);
            layer.setBorderColor(Some(&border.CGColor()));
        }
        self.ivars().label.setTextColor(Some(&fg));
    }
}

// ---------------------------------------------------------------------------
// Native AppKit Typography & Widget Helpers
// ---------------------------------------------------------------------------

pub fn sf_symbol(name: &str, point_size: f64, semibold: bool) -> Option<Retained<NSImage>> {
    let sym = NSString::from_str(name);
    let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(&sym, None)?;
    let weight = unsafe {
        if semibold {
            objc2_app_kit::NSFontWeightSemibold
        } else {
            objc2_app_kit::NSFontWeightMedium
        }
    };
    let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(point_size, weight);
    img.imageWithSymbolConfiguration(&cfg).or(Some(img))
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

pub fn make_bold_title(text: &str, size: f64, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let font = NSFont::systemFontOfSize_weight(size, unsafe { objc2_app_kit::NSFontWeightBold });
    lbl.setFont(Some(&font));
    lbl.setAlignment(NSTextAlignment::Left);
    lbl.setTextColor(Some(&NSColor::labelColor()));
    lbl
}

pub fn make_colored_label(
    text: &str,
    size: f64,
    semibold: bool,
    color: &NSColor,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = make_label(text, size, semibold, false, mtm);
    lbl.setTextColor(Some(color));
    lbl
}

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

pub fn make_wrapped_label(
    text: &str,
    size: f64,
    secondary: bool,
    frame: CGRect,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    let font = NSFont::systemFontOfSize_weight(size, unsafe { objc2_app_kit::NSFontWeightRegular });
    lbl.setFont(Some(&font));
    lbl.setFrame(frame);
    let color = if secondary {
        NSColor::secondaryLabelColor()
    } else {
        NSColor::labelColor()
    };
    lbl.setTextColor(Some(&color));
    lbl
}

pub fn make_mono_wrapped_label(
    text: &str,
    size: f64,
    frame: CGRect,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    let font = NSFont::monospacedSystemFontOfSize_weight(size, unsafe {
        objc2_app_kit::NSFontWeightRegular
    });
    lbl.setFont(Some(&font));
    lbl.setFrame(frame);
    lbl.setSelectable(true);
    lbl.setTextColor(Some(&NSColor::labelColor()));
    lbl
}

/// Authentic macOS System Settings borderless right-aligned inline row text field.
pub fn make_inline_form_field(
    value: &str,
    placeholder: &str,
    frame: CGRect,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), frame);
    field.setEditable(true);
    field.setSelectable(true);
    field.setBezeled(false);
    field.setBordered(false);
    field.setDrawsBackground(false);
    field.setUsesSingleLineMode(true);
    field.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
    field.setAlignment(NSTextAlignment::Right);
    let font = NSFont::systemFontOfSize_weight(13.0, unsafe { objc2_app_kit::NSFontWeightRegular });
    field.setFont(Some(&font));
    field.setTextColor(Some(&NSColor::labelColor()));
    field.setStringValue(&NSString::from_str(value));
    field.setPlaceholderString(Some(&NSString::from_str(placeholder)));
    field
}

/// Authentic macOS Sequoia soft-gray-track + crisp-white-thumb segmented switcher.
pub fn make_apple_segmented_tabs(
    labels: &[&str],
    selected_idx: usize,
    frame: CGRect,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<TidoCardView> {
    let track = TidoCardView::new(frame, SurfaceStyle::SegmentedTrack, false, mtm);
    let count = labels.len().max(1);
    let pad = 2.0;
    let inner_w = (frame.size.width - pad * 2.0).max(1.0);
    let seg_w = inner_w / count as f64;
    let seg_h = (frame.size.height - pad * 2.0).max(1.0);

    for (idx, text) in labels.iter().enumerate() {
        let sx = pad + idx as f64 * seg_w;
        let active = idx == selected_idx;
        if active {
            let thumb = TidoCardView::new(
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
) -> (Retained<TidoCardView>, f64) {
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

    let track = TidoCardView::new(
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
            let thumb = TidoCardView::new(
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

pub fn make_pill(
    text: &str,
    style: SurfaceStyle,
    text_color: &NSColor,
    origin: CGPoint,
    mtm: MainThreadMarker,
) -> (Retained<TidoCardView>, f64) {
    let lbl = make_colored_label(text, 11.0, true, text_color, mtm);
    lbl.sizeToFit();
    let tw = lbl.frame().size.width.ceil();
    let pw = (tw + 14.0).ceil();
    let ph = 20.0;
    let pill = TidoCardView::new(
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
) -> Retained<TidoCardView> {
    let lbl = make_label(text, 12.0, true, false, mtm);
    lbl.sizeToFit();
    let max_text_w = pane_width - 96.0;
    let tw = lbl.frame().size.width.min(max_text_w);
    let toast_w = (tw + 48.0).clamp(180.0, pane_width - 40.0);
    let toast_h = 36.0;
    let x = ((pane_width - toast_w) * 0.5).max(20.0);

    let toast = TidoCardView::new(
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

pub fn show_alert(
    title: &str,
    body: &str,
    style: NSAlertStyle,
    ok_label: &str,
    mtm: MainThreadMarker,
) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(style);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(ok_label));
    let _ = alert.runModal();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreeWayChoice {
    First,
    Second,
    Cancel,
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
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(style);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(first_label));
    alert.addButtonWithTitle(&NSString::from_str(second_label));
    alert.addButtonWithTitle(&NSString::from_str(cancel_label));
    let resp = alert.runModal();
    if resp == NSAlertFirstButtonReturn {
        ThreeWayChoice::First
    } else if resp == NSAlertSecondButtonReturn {
        ThreeWayChoice::Second
    } else {
        ThreeWayChoice::Cancel
    }
}

pub fn confirm_alert(
    title: &str,
    body: &str,
    confirm_label: &str,
    cancel_label: &str,
    style: NSAlertStyle,
    mtm: MainThreadMarker,
) -> bool {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(style);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(confirm_label));
    alert.addButtonWithTitle(&NSString::from_str(cancel_label));
    alert.runModal() == NSAlertFirstButtonReturn
}

/// Native macOS System Settings style borderless inline picker button (right-aligned text
/// with trailing up/down chevron). Opens a window-clamped `NSMenu` on click instead of
/// `NSPopUpButton`'s default left-anchored menu that can overflow past the right window edge.
pub fn make_inline_picker_button(
    title: &str,
    is_placeholder: bool,
    frame: CGRect,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(NSButton::alloc(mtm), frame);
    btn.setBordered(false);
    btn.setButtonType(NSButtonType::MomentaryChange);
    btn.setTitle(&NSString::from_str(&format!("{title} ")));
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
        objc2_app_kit::NSFontWeightRegular
    })));
    btn.setAlignment(NSTextAlignment::Right);
    btn.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    btn.setImagePosition(NSCellImagePosition::ImageTrailing);
    if let Some(img) = sf_symbol("chevron.up.chevron.down", 10.5, false) {
        btn.setImage(Some(&img));
    }
    let tint = if is_placeholder {
        NSColor::secondaryLabelColor()
    } else {
        NSColor::labelColor()
    };
    btn.setContentTintColor(Some(&tint));
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}

/// Native macOS System Settings style borderless right-aligned row action button
/// (e.g., "Choose .app…" with a subtle trailing SF Symbol).
pub fn make_inline_row_button(
    title: &str,
    symbol: &str,
    accent: bool,
    frame: CGRect,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(NSButton::alloc(mtm), frame);
    btn.setBordered(false);
    btn.setButtonType(NSButtonType::MomentaryChange);
    btn.setTitle(&NSString::from_str(&format!("{title} ")));
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
        objc2_app_kit::NSFontWeightRegular
    })));
    btn.setAlignment(NSTextAlignment::Right);
    btn.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    btn.setImagePosition(NSCellImagePosition::ImageTrailing);
    if let Some(img) = sf_symbol(symbol, 12.0, false) {
        btn.setImage(Some(&img));
    }
    let tint = if accent {
        NSColor::controlAccentColor()
    } else {
        NSColor::labelColor()
    };
    btn.setContentTintColor(Some(&tint));
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}

/// Pops up a native `NSMenu` guaranteed to stay strictly within `window`'s content bounds
/// horizontally (right-aligned inward from `anchor`'s right edge) and vertically
/// (opening below `anchor`, flipping above if near the bottom edge, and never crossing
/// the titlebar or bottom margin).
pub fn popup_menu_inside_window(menu: &NSMenu, anchor: &NSView, window: &NSWindow) {
    menu.update();
    let sz = menu.size();
    let menu_w = if sz.width > 10.0 { sz.width } else { 260.0 };
    let menu_h = if sz.height > 10.0 { sz.height } else { 200.0 };

    let win_size = window
        .contentView()
        .map(|v| v.bounds().size)
        .unwrap_or_else(|| window.frame().size);
    let win_w = win_size.width;
    let win_h = win_size.height;

    // Anchor rect in window coordinates (bottom-left origin, y increases upward).
    let anchor_in_win = anchor.convertRect_toView(anchor.bounds(), None);
    let anchor_right = anchor_in_win.origin.x + anchor_in_win.size.width;
    let anchor_bottom = anchor_in_win.origin.y;
    let anchor_top = anchor_in_win.origin.y + anchor_in_win.size.height;

    let margin = 12.0;
    let top_inset = 40.0;

    // Right-align menu flush with anchor's right edge, strictly clamped inside window.
    let max_left = (win_w - margin - menu_w).max(margin);
    let target_left = (anchor_right - menu_w).clamp(margin, max_left);

    // `popUpMenuPositioningItem(None, origin, inView)` places the menu's TOP-LEFT at `origin`.
    // Prefer opening below anchor; flip upward if below would overflow the window bottom.
    let below_top = anchor_bottom - 4.0;
    let target_top = if below_top - menu_h >= margin {
        below_top
    } else {
        let above_top = anchor_top + 4.0 + menu_h;
        let max_top = (win_h - top_inset).max(margin + menu_h);
        let min_top = (margin + menu_h).min(max_top);
        above_top.clamp(min_top, max_top)
    };

    // Convert back into anchor's local coordinate system (handles flipped & non-flipped views).
    let origin = anchor.convertPoint_fromView(CGPoint::new(target_left, target_top), None);
    let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, origin, Some(anchor));
}
