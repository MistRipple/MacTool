//! Native macOS 26+ `NSGlassEffectView` Liquid Glass bridge (with graceful macOS 13–15
//! `NSVisualEffectView` fallback) and Plan A+ concentric glass drawing primitives.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearanceCustomization, NSBezierPath, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace,
    NSFont, NSFontWeightMedium, NSFontWeightSemibold, NSGraphicsContext, NSImage, NSImageScaling,
    NSImageView, NSLineBreakMode, NSTextAlignment, NSTextField, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString};
use objc2_quartz_core::CAGradientLayer;

use crate::ui::widgets::{is_dark_appearance, make_transparent_hit_button, sf_symbol};

#[repr(isize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum GlassStyle {
    Regular = 0,
    Clear = 1,
}

/// Instantiates Apple's native macOS 26+ `NSGlassEffectView` dynamically via Objective-C runtime.
/// Returns `None` cleanly on macOS 13–15 so callers fall back to `NSVisualEffectView`.
pub fn create_glass_effect_view(
    frame: CGRect,
    corner_radius: f64,
    style: GlassStyle,
    _mtm: MainThreadMarker,
) -> Option<Retained<NSView>> {
    let cls = AnyClass::get(c"NSGlassEffectView")?;
    unsafe {
        let alloc: *mut NSView = msg_send![cls, alloc];
        if alloc.is_null() {
            return None;
        }
        let raw: *mut NSView = msg_send![alloc, initWithFrame: frame];
        let view = Retained::from_raw(raw)?;
        let _: () = msg_send![&*view, setCornerRadius: corner_radius];
        let _: () = msg_send![&*view, setStyle: style as isize];
        let _: () = msg_send![&*view, setClipsToBounds: true];
        view.setWantsLayer(true);
        Some(view)
    }
}

/// Assigns `content` as the `contentView` of an `NSGlassEffectView` (or subview fallback).
pub fn set_glass_content_view(glass_view: &NSView, content: &NSView) {
    let sel = objc2::sel!(setContentView:);
    let responds: bool = unsafe { msg_send![glass_view, respondsToSelector: sel] };
    if responds {
        unsafe {
            let _: () = msg_send![glass_view, setContentView: content];
        }
    } else {
        glass_view.addSubview(content);
    }
}

const WINDOW_CORNER_RADIUS: f64 = 18.0;

/// Returns `true` when `view` is a native macOS 26+ `NSGlassEffectView`.
pub fn is_native_glass_view(view: &NSView) -> bool {
    let sel = objc2::sel!(setTintColor:);
    unsafe { msg_send![view, respondsToSelector: sel] }
}

/// Clears tint on native `NSGlassEffectView` so macOS 26 Liquid Glass keeps pure
/// optical refraction and luminous bezel depth in both Light and Dark appearances.
pub fn clear_glass_tint(view: &NSView) {
    if !is_native_glass_view(view) {
        return;
    }
    let tint: Option<&NSColor> = None;
    unsafe {
        let _: () = msg_send![view, setTintColor: tint];
    }
}

/// Creates a rounded Liquid Glass popover backdrop using `NSGlassEffectView` on macOS 26+
/// and `NSVisualEffectView` (`Popover` / `HUDWindow` with 2x rounded mask) on macOS 13–15.
pub fn create_popover_backdrop(
    frame: CGRect,
    corner_radius: f64,
    dark: bool,
    mtm: MainThreadMarker,
) -> Retained<NSView> {
    if let Some(glass) = create_glass_effect_view(frame, corner_radius, GlassStyle::Regular, mtm) {
        clear_glass_tint(&glass);
        return glass;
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
    if let Some(mask) = rounded_mask_image(frame.size.width, frame.size.height, corner_radius) {
        vfx.setMaskImage(Some(&mask));
    }
    if let Some(layer) = vfx.layer() {
        layer.setCornerRadius(corner_radius);
        layer.setMasksToBounds(true);
    }
    Retained::into_super(vfx)
}

/// Refreshes the material, tint, and rounded mask on a popover glass backdrop.
pub fn update_popover_backdrop_size(
    backdrop: &NSView,
    size: CGSize,
    corner_radius: f64,
    dark: bool,
) {
    let frame = CGRect::new(CGPoint::new(0.0, 0.0), size);
    backdrop.setFrame(frame);
    let sel = objc2::sel!(setMaskImage:);
    let is_vfx: bool = unsafe { msg_send![backdrop, respondsToSelector: sel] };
    if is_vfx {
        let material = if dark {
            NSVisualEffectMaterial::HUDWindow
        } else {
            NSVisualEffectMaterial::Popover
        };
        unsafe {
            let _: () = msg_send![backdrop, setMaterial: material];
            if let Some(mask) = rounded_mask_image(size.width, size.height, corner_radius) {
                let _: () = msg_send![backdrop, setMaskImage: Some(&*mask)];
            }
        }
    } else {
        let _: () = unsafe { msg_send![backdrop, setCornerRadius: corner_radius] };
        clear_glass_tint(backdrop);
    }
}

// ---------------------------------------------------------------------------
// Adaptive Behind-Window Backdrop (`TidoWindowBackdropView`)
// ---------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSVisualEffectView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    pub struct TidoWindowBackdropView;

    unsafe impl NSObjectProtocol for TidoWindowBackdropView {}

    impl TidoWindowBackdropView {
        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_material();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_material();
        }
    }
);

impl TidoWindowBackdropView {
    pub fn apply_material(&self) {
        let dark = is_dark_appearance(self);
        self.setMaterial(if dark {
            NSVisualEffectMaterial::HUDWindow
        } else {
            NSVisualEffectMaterial::Popover
        });
        self.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        self.setState(NSVisualEffectState::Active);
    }
}

pub fn create_window_backdrop(
    frame: CGRect,
    _dark: bool,
    mtm: MainThreadMarker,
) -> Retained<NSView> {
    if let Some(glass) =
        create_glass_effect_view(frame, WINDOW_CORNER_RADIUS, GlassStyle::Regular, mtm)
    {
        clear_glass_tint(&glass);
        return glass;
    }
    let this = mtm.alloc::<TidoWindowBackdropView>().set_ivars(());
    let view: Retained<TidoWindowBackdropView> =
        unsafe { msg_send![super(this), initWithFrame: frame] };
    view.setWantsLayer(true);
    view.apply_material();
    Retained::into_super(Retained::into_super(view))
}

pub fn update_window_backdrop_appearance(backdrop: &NSView, dark: bool) {
    if is_native_glass_view(backdrop) {
        clear_glass_tint(backdrop);
        return;
    }
    let sel = objc2::sel!(setMaterial:);
    let is_vfx: bool = unsafe { msg_send![backdrop, respondsToSelector: sel] };
    if is_vfx {
        let material = if dark {
            NSVisualEffectMaterial::HUDWindow
        } else {
            NSVisualEffectMaterial::Popover
        };
        unsafe {
            let _: () = msg_send![backdrop, setMaterial: material];
        }
    }
}

/// Generates a 2x Retina rounded-rect mask `NSImage` for `NSVisualEffectView::setMaskImage:`.
pub fn rounded_mask_image(width: f64, height: f64, radius: f64) -> Option<Retained<NSImage>> {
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

    let rect = CGRect::new(CGPoint::new(0.0, 0.0), pt_size);
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius);
    NSColor::blackColor().setFill();
    path.fill();

    ctx.flushGraphics();
    NSGraphicsContext::setCurrentContext(prev.as_deref());

    let image = NSImage::initWithSize(NSImage::alloc(), pt_size);
    image.addRepresentation(&rep);
    Some(image)
}

// ---------------------------------------------------------------------------
// Pass-Through Colorless 1pt Diagonal Specular Rim (`SpecularRimView`)
// ---------------------------------------------------------------------------

pub struct SpecularRimIvars {
    corner_radius: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SpecularRimIvars]
    pub struct SpecularRimView;

    unsafe impl NSObjectProtocol for SpecularRimView {}

    impl SpecularRimView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> Option<Retained<NSView>> {
            None
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let bounds = self.bounds();
            let r = self.ivars().corner_radius.get();
            let inset = CGRect::new(
                CGPoint::new(bounds.origin.x + 0.5, bounds.origin.y + 0.5),
                CGSize::new(
                    (bounds.size.width - 1.0).max(1.0),
                    (bounds.size.height - 1.0).max(1.0),
                ),
            );
            let dark = is_dark_appearance(self);
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, r - 0.5, r - 0.5);
            path.setLineWidth(1.0);
            let stroke = if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.24)
            } else {
                NSColor::whiteColor().colorWithAlphaComponent(0.76)
            };
            stroke.setStroke();
            path.stroke();
        }
    }
);

impl SpecularRimView {
    pub fn new(frame: CGRect, corner_radius: f64, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SpecularRimIvars {
            corner_radius: Cell::new(corner_radius),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }
}

// ---------------------------------------------------------------------------
// Concentric Plan A+ Modular Glass Tile (`GlassModuleView`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleTone {
    /// Standard lifted Control Center card/tile inside the unified glass frame.
    Tile,
    /// Subtle layered main-window canvas behind concentric glass cards.
    WindowCanvas,
    /// Elevated concentric glass panel card (list containers, settings sections).
    Card,
    /// Raised translucent floating glass capsule (fallback when `NSGlassEffectView` is absent).
    FloatingPill,
    /// Transparent surface hosted directly inside a native macOS 26+ `NSGlassEffectView`.
    GlassSurface,
    /// Frosted toolbar veil / bottom action dock.
    Dock,
    /// Adaptive 0.5pt horizontal hairline separator.
    Hairline,
    /// Circular icon well container inside cards and rows.
    IconWell,
    /// Subtle recessed track (segmented bar background).
    Track,
    /// Crisp raised segmented pill thumb.
    Thumb,
    /// Restrained warm amber alert banner.
    Alert,
    /// Soft blue tinted status / action pill.
    AccentPill,
    /// Soft green tinted healthy / keep status pill.
    SuccessPill,
    /// Soft translucent pill badge / icon well.
    SoftPill,
}

pub struct GlassModuleIvars {
    corner_radius: Cell<f64>,
    tone: Cell<ModuleTone>,
    sheen: RefCell<Option<Retained<CAGradientLayer>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = GlassModuleIvars]
    pub struct GlassModuleView;

    unsafe impl NSObjectProtocol for GlassModuleView {}

    impl GlassModuleView {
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
            self.layout_sheen();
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

impl GlassModuleView {
    pub fn new(
        frame: CGRect,
        corner_radius: f64,
        tone: ModuleTone,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(GlassModuleIvars {
            corner_radius: Cell::new(corner_radius),
            tone: Cell::new(tone),
            sheen: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_style();
        view
    }

    #[allow(dead_code)]
    pub fn set_corner_radius(&self, radius: f64) {
        self.ivars().corner_radius.set(radius);
        self.apply_style();
    }

    fn layout_sheen(&self) {
        if let Some(grad) = self.ivars().sheen.borrow().as_ref() {
            grad.setFrame(self.bounds());
            grad.setCornerRadius(self.ivars().corner_radius.get());
        }
    }

    fn apply_sheen(&self, top: &NSColor, bottom: &NSColor) {
        let Some(layer) = self.layer() else {
            return;
        };
        let mut slot = self.ivars().sheen.borrow_mut();
        let grad = slot.get_or_insert_with(|| {
            let g = CAGradientLayer::layer();
            g.setStartPoint(CGPoint::new(0.5, 0.0));
            g.setEndPoint(CGPoint::new(0.5, 1.0));
            g.setMasksToBounds(true);
            layer.insertSublayer_atIndex(&g, 0);
            g
        });
        grad.setFrame(self.bounds());
        grad.setCornerRadius(self.ivars().corner_radius.get());
        let c1 = top.CGColor();
        let c2 = bottom.CGColor();
        let colors: Retained<NSArray<AnyObject>> = unsafe {
            let ptrs: [&AnyObject; 2] = [&*(c1.as_ref() as *const _), &*(c2.as_ref() as *const _)];
            NSArray::from_slice(&ptrs)
        };
        unsafe {
            grad.setColors(Some(&colors));
        }
    }

    fn apply_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let r = self.ivars().corner_radius.get();
        let tone = self.ivars().tone.get();
        layer.setCornerRadius(r);
        layer.setMasksToBounds(true);

        if matches!(tone, ModuleTone::Card | ModuleTone::Tile) {
            let (top, bottom, border, bw) = match (tone, dark) {
                (ModuleTone::Card, false) => (
                    NSColor::whiteColor().colorWithAlphaComponent(0.56),
                    NSColor::whiteColor().colorWithAlphaComponent(0.40),
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.14, 0.24, 0.10),
                    0.75,
                ),
                (ModuleTone::Card, true) => (
                    NSColor::whiteColor().colorWithAlphaComponent(0.09),
                    NSColor::whiteColor().colorWithAlphaComponent(0.05),
                    NSColor::whiteColor().colorWithAlphaComponent(0.13),
                    0.75,
                ),
                (ModuleTone::Tile, false) => (
                    NSColor::whiteColor().colorWithAlphaComponent(0.62),
                    NSColor::whiteColor().colorWithAlphaComponent(0.44),
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.14, 0.24, 0.09),
                    0.75,
                ),
                (ModuleTone::Tile, true) => (
                    NSColor::whiteColor().colorWithAlphaComponent(0.10),
                    NSColor::whiteColor().colorWithAlphaComponent(0.055),
                    NSColor::whiteColor().colorWithAlphaComponent(0.11),
                    0.6,
                ),
                _ => unreachable!(),
            };
            self.apply_sheen(&top, &bottom);
            layer.setBackgroundColor(Some(&NSColor::clearColor().CGColor()));
            layer.setBorderColor(Some(&border.CGColor()));
            layer.setBorderWidth(bw);
            return;
        }

        let (bg, border, bw) = match (tone, dark) {
            (ModuleTone::WindowCanvas, false) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.16),
                NSColor::clearColor(),
                0.0,
            ),
            (ModuleTone::WindowCanvas, true) => (
                NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.062, 0.082, 0.44),
                NSColor::clearColor(),
                0.0,
            ),
            (ModuleTone::FloatingPill, false) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.78),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.14, 0.24, 0.10),
                0.5,
            ),
            (ModuleTone::FloatingPill, true) => (
                NSColor::colorWithSRGBRed_green_blue_alpha(0.145, 0.155, 0.180, 0.88),
                NSColor::whiteColor().colorWithAlphaComponent(0.18),
                0.75,
            ),
            (ModuleTone::GlassSurface, _) => (NSColor::clearColor(), NSColor::clearColor(), 0.0),
            (ModuleTone::Dock, false) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.42),
                NSColor::clearColor(),
                0.0,
            ),
            (ModuleTone::Dock, true) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.045),
                NSColor::clearColor(),
                0.0,
            ),
            (ModuleTone::Hairline, false) => (
                NSColor::blackColor().colorWithAlphaComponent(0.10),
                NSColor::clearColor(),
                0.0,
            ),
            (ModuleTone::Hairline, true) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.08),
                NSColor::clearColor(),
                0.0,
            ),
            (ModuleTone::IconWell, false) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.55),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.14, 0.24, 0.09),
                0.5,
            ),
            (ModuleTone::IconWell, true) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.095),
                NSColor::whiteColor().colorWithAlphaComponent(0.13),
                0.5,
            ),
            (ModuleTone::Track, false) => (
                NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.12, 0.22, 0.075),
                NSColor::clearColor(),
                0.0,
            ),
            (ModuleTone::Track, true) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.08),
                NSColor::clearColor(),
                0.0,
            ),
            (ModuleTone::Thumb, false) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.84),
                NSColor::whiteColor().colorWithAlphaComponent(0.95),
                0.5,
            ),
            (ModuleTone::Thumb, true) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.22),
                NSColor::whiteColor().colorWithAlphaComponent(0.28),
                0.5,
            ),
            (ModuleTone::Alert, false) => (
                NSColor::systemOrangeColor().colorWithAlphaComponent(0.16),
                NSColor::systemOrangeColor().colorWithAlphaComponent(0.28),
                0.75,
            ),
            (ModuleTone::Alert, true) => (
                NSColor::systemOrangeColor().colorWithAlphaComponent(0.22),
                NSColor::systemOrangeColor().colorWithAlphaComponent(0.36),
                0.75,
            ),
            (ModuleTone::AccentPill, false) => (
                NSColor::systemBlueColor().colorWithAlphaComponent(0.14),
                NSColor::systemBlueColor().colorWithAlphaComponent(0.24),
                0.75,
            ),
            (ModuleTone::AccentPill, true) => (
                NSColor::systemBlueColor().colorWithAlphaComponent(0.20),
                NSColor::systemBlueColor().colorWithAlphaComponent(0.32),
                0.75,
            ),
            (ModuleTone::SuccessPill, false) => (
                NSColor::systemGreenColor().colorWithAlphaComponent(0.12),
                NSColor::systemGreenColor().colorWithAlphaComponent(0.22),
                0.75,
            ),
            (ModuleTone::SuccessPill, true) => (
                NSColor::systemGreenColor().colorWithAlphaComponent(0.18),
                NSColor::systemGreenColor().colorWithAlphaComponent(0.30),
                0.75,
            ),
            (ModuleTone::SoftPill, false) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.64),
                NSColor::whiteColor().colorWithAlphaComponent(0.85),
                0.5,
            ),
            (ModuleTone::SoftPill, true) => (
                NSColor::whiteColor().colorWithAlphaComponent(0.14),
                NSColor::whiteColor().colorWithAlphaComponent(0.14),
                0.5,
            ),
            (ModuleTone::Card | ModuleTone::Tile, _) => unreachable!(),
        };
        layer.setBackgroundColor(Some(&bg.CGColor()));
        layer.setBorderColor(Some(&border.CGColor()));
        layer.setBorderWidth(bw);
    }
}

// ---------------------------------------------------------------------------
// Crisp Multi-Point Sparkline View (`SparklineView`)
// ---------------------------------------------------------------------------

pub struct SparklineIvars {
    primary: RefCell<Vec<f64>>,
    secondary: RefCell<Option<Vec<f64>>>,
    primary_rgba: Cell<Rgba>,
    secondary_rgba: Cell<Option<Rgba>>,
    fixed_max: Cell<Option<f64>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SparklineIvars]
    pub struct SparklineView;

    unsafe impl NSObjectProtocol for SparklineView {}

    impl SparklineView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let pts = self.ivars().primary.borrow();
            if pts.len() < 2 {
                return;
            }
            let sec = self.ivars().secondary.borrow();
            let b = self.bounds();
            let w = b.size.width;
            let h = b.size.height;

            let mut max_val = self.ivars().fixed_max.get().unwrap_or_else(|| {
                let mut m = pts.iter().copied().fold(0.0f64, f64::max);
                if let Some(s) = sec.as_ref() {
                    m = s.iter().copied().fold(m, f64::max);
                }
                m.max(1.0) * 1.15
            });
            if max_val <= 0.001 {
                max_val = 1.0;
            }

            let draw_series = |data: &[f64], rgba: Rgba, fill_alpha: f64, width: f64| {
                if data.len() < 2 {
                    return;
                }
                let col = NSColor::colorWithSRGBRed_green_blue_alpha(rgba.0, rgba.1, rgba.2, rgba.3);
                let line = NSBezierPath::bezierPath();
                let area = NSBezierPath::bezierPath();
                let step = w / (data.len() - 1) as f64;
                for (i, &val) in data.iter().enumerate() {
                    let x = i as f64 * step;
                    let norm = (val / max_val).clamp(0.0, 1.0);
                    let y = h - 1.5 - norm * (h - 3.0);
                    let pt = CGPoint::new(x, y);
                    if i == 0 {
                        line.moveToPoint(pt);
                        if fill_alpha > 0.0 {
                            area.moveToPoint(CGPoint::new(0.0, h));
                            area.lineToPoint(pt);
                        }
                    } else {
                        line.lineToPoint(pt);
                        if fill_alpha > 0.0 {
                            area.lineToPoint(pt);
                        }
                    }
                }
                if fill_alpha > 0.0 {
                    area.lineToPoint(CGPoint::new(w, h));
                    area.closePath();
                    col.colorWithAlphaComponent(fill_alpha).setFill();
                    area.fill();
                }
                line.setLineWidth(width);
                line.setLineCapStyle(objc2_app_kit::NSLineCapStyle::Round);
                line.setLineJoinStyle(objc2_app_kit::NSLineJoinStyle::Round);
                col.setStroke();
                line.stroke();
            };

            if let (Some(s), Some(s_rgba)) = (sec.as_ref(), self.ivars().secondary_rgba.get()) {
                draw_series(s, s_rgba, 0.08, 1.15);
            }
            draw_series(&pts, self.ivars().primary_rgba.get(), 0.14, 1.45);
        }
    }
);

impl SparklineView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SparklineIvars {
            primary: RefCell::new(Vec::new()),
            secondary: RefCell::new(None),
            primary_rgba: Cell::new((0.18, 0.52, 0.96, 1.0)),
            secondary_rgba: Cell::new(None),
            fixed_max: Cell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view
    }

    pub fn update(&self, points: &[f64], alert: bool) {
        let rgba = if alert {
            (0.96, 0.56, 0.12, 1.0)
        } else {
            (0.18, 0.52, 0.96, 1.0)
        };
        let fixed_max = if alert {
            Some(100.0)
        } else {
            Some(points.iter().copied().fold(40.0f64, f64::max).max(20.0))
        };
        self.update_series(points, None, rgba, None, fixed_max);
    }

    pub fn update_series(
        &self,
        primary: &[f64],
        secondary: Option<&[f64]>,
        primary_rgba: Rgba,
        secondary_rgba: Option<Rgba>,
        fixed_max: Option<f64>,
    ) {
        *self.ivars().primary.borrow_mut() = primary.to_vec();
        *self.ivars().secondary.borrow_mut() = secondary.map(|s| s.to_vec());
        self.ivars().primary_rgba.set(primary_rgba);
        self.ivars().secondary_rgba.set(secondary_rgba);
        self.ivars().fixed_max.set(fixed_max);
        self.setNeedsDisplay(true);
    }
}

// ---------------------------------------------------------------------------
// Full-Width Direction A Timeline Chart (`TimelineChartView`)
// ---------------------------------------------------------------------------

pub struct TimelineChartIvars {
    primary: RefCell<Vec<f64>>,
    secondary: RefCell<Option<Vec<f64>>>,
    primary_rgba: Cell<Rgba>,
    secondary_rgba: Cell<Option<Rgba>>,
    max_value: Cell<f64>,
    min_value: Cell<f64>,
    top_lbl: RefCell<Option<Retained<NSTextField>>>,
    mid_lbl: RefCell<Option<Retained<NSTextField>>>,
    bot_lbl: RefCell<Option<Retained<NSTextField>>>,
    left_time_lbl: RefCell<Option<Retained<NSTextField>>>,
    mid_time_lbl: RefCell<Option<Retained<NSTextField>>>,
    now_lbl: RefCell<Option<Retained<NSTextField>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TimelineChartIvars]
    pub struct TimelineChartView;

    unsafe impl NSObjectProtocol for TimelineChartView {}

    impl TimelineChartView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let dark = is_dark_appearance(self);
            let axis_w = 54.0;
            let pad_top = 8.0;
            let pad_bot = 18.0;
            let plot_x = 0.0;
            let plot_w = (b.size.width - axis_w - 6.0).max(40.0);
            let plot_y = pad_top;
            let plot_h = (b.size.height - pad_top - pad_bot).max(24.0);

            // Guide lines (0%, 50%, 100%)
            let guide_col = if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.085)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.12)
            };
            guide_col.setStroke();
            for frac in [0.0f64, 0.5, 1.0] {
                let gy = (plot_y + plot_h * frac).round() + 0.5;
                let line = NSBezierPath::bezierPath();
                line.moveToPoint(CGPoint::new(plot_x, gy));
                line.lineToPoint(CGPoint::new(plot_x + plot_w, gy));
                line.setLineWidth(0.5);
                line.stroke();
            }

            let min_v = self.ivars().min_value.get();
            let max_v = self.ivars().max_value.get().max(min_v + 0.1);
            let span = (max_v - min_v).max(0.1);

            let build_smooth = |data: &[f64]| -> (Retained<NSBezierPath>, Retained<NSBezierPath>) {
                let line = NSBezierPath::bezierPath();
                let area = NSBezierPath::bezierPath();
                let step = plot_w / (data.len() - 1) as f64;
                let pts: Vec<CGPoint> = data
                    .iter()
                    .enumerate()
                    .map(|(i, &val)| {
                        let x = plot_x + i as f64 * step;
                        let norm = ((val - min_v) / span).clamp(0.0, 1.0);
                        let y = plot_y + plot_h - norm * (plot_h - 2.0) - 1.0;
                        CGPoint::new(x, y)
                    })
                    .collect();
                line.moveToPoint(pts[0]);
                area.moveToPoint(CGPoint::new(pts[0].x, plot_y + plot_h));
                area.lineToPoint(pts[0]);
                for i in 1..pts.len() {
                    let prev = pts[i - 1];
                    let cur = pts[i];
                    let mid = CGPoint::new((prev.x + cur.x) * 0.5, (prev.y + cur.y) * 0.5);
                    if i == 1 {
                        line.lineToPoint(mid);
                        area.lineToPoint(mid);
                    } else {
                        line.curveToPoint_controlPoint1_controlPoint2(mid, prev, prev);
                        area.curveToPoint_controlPoint1_controlPoint2(mid, prev, prev);
                    }
                    if i + 1 == pts.len() {
                        line.lineToPoint(cur);
                        area.lineToPoint(cur);
                    }
                }
                area.lineToPoint(CGPoint::new(pts[pts.len() - 1].x, plot_y + plot_h));
                area.closePath();
                (line, area)
            };

            let render_series = |data: &[f64], rgba: Rgba, fill_alpha: f64, width: f64| {
                if data.len() < 2 {
                    return;
                }
                let (line, area) = build_smooth(data);
                let col = NSColor::colorWithSRGBRed_green_blue_alpha(rgba.0, rgba.1, rgba.2, rgba.3);
                col.colorWithAlphaComponent(fill_alpha).setFill();
                area.fill();
                line.setLineWidth(width);
                line.setLineCapStyle(objc2_app_kit::NSLineCapStyle::Round);
                line.setLineJoinStyle(objc2_app_kit::NSLineJoinStyle::Round);
                col.setStroke();
                line.stroke();
            };

            if let (Some(sec), Some(s_rgba)) = (
                self.ivars().secondary.borrow().as_ref(),
                self.ivars().secondary_rgba.get(),
            ) {
                render_series(sec, s_rgba, if dark { 0.14 } else { 0.12 }, 1.6);
            }
            let prim = self.ivars().primary.borrow();
            render_series(
                &prim,
                self.ivars().primary_rgba.get(),
                if dark { 0.19 } else { 0.17 },
                2.0,
            );
        }
    }
);

impl TimelineChartView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TimelineChartIvars {
            primary: RefCell::new(Vec::new()),
            secondary: RefCell::new(None),
            primary_rgba: Cell::new((0.18, 0.52, 0.96, 1.0)),
            secondary_rgba: Cell::new(None),
            max_value: Cell::new(100.0),
            min_value: Cell::new(0.0),
            top_lbl: RefCell::new(None),
            mid_lbl: RefCell::new(None),
            bot_lbl: RefCell::new(None),
            left_time_lbl: RefCell::new(None),
            mid_time_lbl: RefCell::new(None),
            now_lbl: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        let axis_w = 54.0;
        let pad_top = 8.0;
        let pad_bot = 18.0;
        let plot_w = (frame.size.width - axis_w - 6.0).max(40.0);
        let plot_h = (frame.size.height - pad_top - pad_bot).max(24.0);
        let rx = plot_w + 6.0;
        let ty = pad_top + plot_h + 3.0;
        let font =
            unsafe { NSFont::monospacedDigitSystemFontOfSize_weight(10.0, NSFontWeightMedium) };
        let col = NSColor::secondaryLabelColor();
        let make_axis = |text: &str, r: CGRect, align: NSTextAlignment| -> Retained<NSTextField> {
            let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            l.setFont(Some(&font));
            l.setTextColor(Some(&col));
            l.setAlignment(align);
            l.setFrame(r);
            view.addSubview(&l);
            l
        };

        let top = make_axis(
            "100%",
            CGRect::new(CGPoint::new(rx, pad_top - 6.0), CGSize::new(axis_w, 13.0)),
            NSTextAlignment::Left,
        );
        let mid = make_axis(
            "50%",
            CGRect::new(
                CGPoint::new(rx, pad_top + plot_h * 0.5 - 6.5),
                CGSize::new(axis_w, 13.0),
            ),
            NSTextAlignment::Left,
        );
        let bot = make_axis(
            "0%",
            CGRect::new(
                CGPoint::new(rx, pad_top + plot_h - 8.0),
                CGSize::new(axis_w, 13.0),
            ),
            NSTextAlignment::Left,
        );
        let lt = make_axis(
            "-120s",
            CGRect::new(CGPoint::new(0.0, ty), CGSize::new(42.0, 12.0)),
            NSTextAlignment::Left,
        );
        let mt = make_axis(
            "-60s",
            CGRect::new(
                CGPoint::new(plot_w * 0.5 - 21.0, ty),
                CGSize::new(42.0, 12.0),
            ),
            NSTextAlignment::Center,
        );
        let now = make_axis(
            "Now",
            CGRect::new(CGPoint::new(plot_w - 44.0, ty), CGSize::new(44.0, 12.0)),
            NSTextAlignment::Right,
        );
        view.ivars().top_lbl.replace(Some(top));
        view.ivars().mid_lbl.replace(Some(mid));
        view.ivars().bot_lbl.replace(Some(bot));
        view.ivars().left_time_lbl.replace(Some(lt));
        view.ivars().mid_time_lbl.replace(Some(mt));
        view.ivars().now_lbl.replace(Some(now));
        view
    }

    #[allow(clippy::too_many_arguments)]
    pub fn configure(
        &self,
        primary: &[f64],
        secondary: Option<&[f64]>,
        primary_rgba: Rgba,
        secondary_rgba: Option<Rgba>,
        min_value: f64,
        max_value: f64,
        axis_labels: (&str, &str, &str),
        now_label: &str,
    ) {
        *self.ivars().primary.borrow_mut() = primary.to_vec();
        *self.ivars().secondary.borrow_mut() = secondary.map(|s| s.to_vec());
        self.ivars().primary_rgba.set(primary_rgba);
        self.ivars().secondary_rgba.set(secondary_rgba);
        self.ivars().min_value.set(min_value);
        self.ivars().max_value.set(max_value);
        if let Some(l) = self.ivars().top_lbl.borrow().as_ref() {
            l.setStringValue(&NSString::from_str(axis_labels.0));
        }
        if let Some(l) = self.ivars().mid_lbl.borrow().as_ref() {
            l.setStringValue(&NSString::from_str(axis_labels.1));
        }
        if let Some(l) = self.ivars().bot_lbl.borrow().as_ref() {
            l.setStringValue(&NSString::from_str(axis_labels.2));
        }
        if let Some(l) = self.ivars().now_lbl.borrow().as_ref() {
            l.setStringValue(&NSString::from_str(now_label));
        }
        self.setNeedsDisplay(true);
    }
}

// ---------------------------------------------------------------------------
// Multi-Segment Rounded Pill Progress Bar (`SegmentBarView`)
// ---------------------------------------------------------------------------

type BarSegment = (f64, (f64, f64, f64, f64));

pub struct SegmentBarIvars {
    segments: RefCell<Vec<BarSegment>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SegmentBarIvars]
    pub struct SegmentBarView;

    unsafe impl NSObjectProtocol for SegmentBarView {}

    impl SegmentBarView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let b = self.bounds();
            let h = b.size.height;
            let r = h * 0.5;
            let dark = is_dark_appearance(self);
            let track_col = if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.13)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.085)
            };
            let track = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, r, r);
            track_col.setFill();
            track.fill();
            track.addClip();

            let segs = self.ivars().segments.borrow();
            let gap = 1.5;
            let mut x = 0.0f64;
            for (idx, &(frac, (cr, cg, cb, ca))) in segs.iter().enumerate() {
                if frac <= 0.002 {
                    continue;
                }
                let raw_w = (b.size.width * frac).max(3.0);
                let seg_w = if idx + 1 < segs.len() {
                    (raw_w - gap).max(2.0)
                } else {
                    raw_w
                };
                if x >= b.size.width {
                    break;
                }
                let draw_w = seg_w.min(b.size.width - x);
                let rect = CGRect::new(CGPoint::new(x, 0.0), CGSize::new(draw_w, h));
                let p = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, r, r);
                NSColor::colorWithSRGBRed_green_blue_alpha(cr, cg, cb, ca).setFill();
                p.fill();
                x += raw_w;
            }
        }
    }
);

impl SegmentBarView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SegmentBarIvars {
            segments: RefCell::new(Vec::new()),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view
    }

    pub fn set_segments(&self, segments: Vec<BarSegment>) {
        *self.ivars().segments.borrow_mut() = segments;
        self.setNeedsDisplay(true);
    }
}

/// Solid color dot backed by a plain `NSView` layer so appearance refreshes never overwrite it.
pub fn add_color_dot(parent: &NSView, frame: CGRect, radius: f64, color: &NSColor) {
    let dot = NSView::initWithFrame(NSView::alloc(parent.mtm()), frame);
    dot.setWantsLayer(true);
    if let Some(layer) = dot.layer() {
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
        layer.setBackgroundColor(Some(&color.CGColor()));
    }
    parent.addSubview(&dot);
}

/// Adaptive 0.5pt hairline separator that updates cleanly across Light/Dark switches.
pub fn add_hairline(parent: &NSView, frame: CGRect) {
    let sep = GlassModuleView::new(frame, 0.0, ModuleTone::Hairline, parent.mtm());
    parent.addSubview(&sep);
}

/// Concentric Tahoe glass status pill with monospaced-friendly typography.
pub fn make_glass_pill(
    text: &str,
    tone: ModuleTone,
    text_color: &NSColor,
    origin: CGPoint,
    mtm: MainThreadMarker,
) -> (Retained<GlassModuleView>, f64) {
    let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let font =
        unsafe { NSFont::monospacedDigitSystemFontOfSize_weight(11.0, NSFontWeightSemibold) };
    lbl.setFont(Some(&font));
    lbl.setTextColor(Some(text_color));
    lbl.setAlignment(NSTextAlignment::Center);
    lbl.sizeToFit();
    let tw = lbl.frame().size.width.ceil();
    let pw = (tw + 16.0).ceil();
    let ph = 20.0;
    let pill = GlassModuleView::new(
        CGRect::new(
            CGPoint::new(origin.x.round(), origin.y.round()),
            CGSize::new(pw, ph),
        ),
        ph * 0.5,
        tone,
        mtm,
    );
    lbl.setFrame(CGRect::new(
        CGPoint::new(7.0, 3.0),
        CGSize::new(tw + 2.0, 14.0),
    ));
    pill.addSubview(&lbl);
    (pill, pw)
}

/// Circular Plan A+ glass icon well containing a centered SF Symbol.
pub fn make_glass_icon_well(
    parent: &NSView,
    frame: CGRect,
    symbol: &str,
    pt_size: f64,
    semibold: bool,
    tint: &NSColor,
) -> Retained<GlassModuleView> {
    let radius = frame.size.width.min(frame.size.height) * 0.5;
    let well = GlassModuleView::new(frame, radius, ModuleTone::IconWell, parent.mtm());
    let iv = NSImageView::initWithFrame(NSImageView::alloc(parent.mtm()), well.bounds());
    iv.setImageScaling(NSImageScaling::ScaleNone);
    if let Some(img) = sf_symbol(symbol, pt_size, semibold) {
        iv.setImage(Some(&img));
        iv.setContentTintColor(Some(tint));
    }
    well.addSubview(&iv);
    parent.addSubview(&well);
    well
}

pub type Rgba = (f64, f64, f64, f64);
pub type ScopeTabItem<'a> = (&'a str, bool, Option<Rgba>);

/// Concentric Tahoe capsule segmented bar with optional leading 6pt colored category dots.
#[allow(clippy::too_many_arguments)]
pub fn make_glass_scope_tabs(
    items: &[ScopeTabItem<'_>],
    selected_idx: usize,
    origin: CGPoint,
    max_width: f64,
    height: f64,
    target: &objc2::runtime::AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> (Retained<GlassModuleView>, f64) {
    let pad = 3.0;
    let seg_h = (height - pad * 2.0).max(1.0);
    let mut widths: Vec<f64> = Vec::with_capacity(items.len());
    for (idx, (text, _, dot)) in items.iter().enumerate() {
        let active = idx == selected_idx;
        let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        let weight = unsafe {
            if active {
                NSFontWeightSemibold
            } else {
                NSFontWeightMedium
            }
        };
        lbl.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            11.5, weight,
        )));
        lbl.sizeToFit();
        let dot_extra = if dot.is_some() { 11.0 } else { 0.0 };
        let w = (lbl.frame().size.width + 22.0 + dot_extra).ceil().max(48.0);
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

    let track = GlassModuleView::new(
        CGRect::new(origin, CGSize::new(total_w, height)),
        height * 0.5,
        ModuleTone::Track,
        mtm,
    );

    let mut sx = pad;
    for (idx, ((text, muted_empty, dot_rgba), seg_w)) in
        items.iter().zip(widths.iter().copied()).enumerate()
    {
        let active = idx == selected_idx;
        if active {
            let thumb = GlassModuleView::new(
                CGRect::new(CGPoint::new(sx, pad), CGSize::new(seg_w, seg_h)),
                seg_h * 0.5,
                ModuleTone::Thumb,
                mtm,
            );
            track.addSubview(&thumb);
        }

        let mut text_x = sx + 4.0;
        let mut text_w = (seg_w - 8.0).max(12.0);
        if let Some((dr, dg, db, da)) = *dot_rgba {
            let dot_col = NSColor::colorWithSRGBRed_green_blue_alpha(
                dr,
                dg,
                db,
                if *muted_empty && !active {
                    da * 0.35
                } else {
                    da
                },
            );
            let dot_x = sx + 9.0;
            let dot_y = pad + (seg_h - 6.0) * 0.5;
            add_color_dot(
                &track,
                CGRect::new(CGPoint::new(dot_x, dot_y), CGSize::new(6.0, 6.0)),
                3.0,
                &dot_col,
            );
            text_x = sx + 17.0;
            text_w = (seg_w - 22.0).max(12.0);
        }

        let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        let weight = unsafe {
            if active {
                NSFontWeightSemibold
            } else {
                NSFontWeightMedium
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
            CGPoint::new(text_x, pad + ((seg_h - 15.0) * 0.5).floor()),
            CGSize::new(text_w, 15.0),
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

// ---------------------------------------------------------------------------
// Unclipped Shadow Container + Translucent Floating Pill (`FloatingPillView`)
// ---------------------------------------------------------------------------

pub struct FloatingPillIvars {
    corner_radius: Cell<f64>,
    glass: RefCell<Option<Retained<NSView>>>,
    surface: RefCell<Option<Retained<GlassModuleView>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = FloatingPillIvars]
    pub struct FloatingPillView;

    unsafe impl NSObjectProtocol for FloatingPillView {}

    impl FloatingPillView {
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
            self.apply_shadow();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_shadow();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_shadow();
        }
    }
);

impl FloatingPillView {
    pub fn new(frame: CGRect, corner_radius: f64, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(FloatingPillIvars {
            corner_radius: Cell::new(corner_radius),
            glass: RefCell::new(None),
            surface: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        let local = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
        let surface = if let Some(glass) =
            create_glass_effect_view(local, corner_radius, GlassStyle::Regular, mtm)
        {
            clear_glass_tint(&glass);
            let s = GlassModuleView::new(local, corner_radius, ModuleTone::GlassSurface, mtm);
            set_glass_content_view(&glass, &s);
            view.addSubview(&glass);
            view.ivars().glass.replace(Some(glass));
            s
        } else {
            let s = GlassModuleView::new(local, corner_radius, ModuleTone::FloatingPill, mtm);
            view.addSubview(&s);
            s
        };
        view.ivars().surface.replace(Some(surface));
        view.apply_shadow();
        view
    }

    pub fn surface(&self) -> Retained<GlassModuleView> {
        self.ivars()
            .surface
            .borrow()
            .as_ref()
            .expect("floating pill surface")
            .clone()
    }

    fn apply_shadow(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let r = self.ivars().corner_radius.get();
        let has_glass = if let Some(g) = self.ivars().glass.borrow().as_ref() {
            clear_glass_tint(g);
            true
        } else {
            false
        };
        layer.setMasksToBounds(false);
        layer.setCornerRadius(r);
        let bg = if dark {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.145, 0.155, 0.180, 0.01)
        } else {
            NSColor::whiteColor().colorWithAlphaComponent(0.01)
        };
        layer.setBackgroundColor(Some(&bg.CGColor()));
        layer.setShadowColor(Some(&NSColor::blackColor().CGColor()));
        layer.setShadowOpacity(if has_glass {
            if dark { 0.24 } else { 0.06 }
        } else if dark {
            0.36
        } else {
            0.095
        });
        layer.setShadowRadius(if dark { 14.0 } else { 11.0 });
        layer.setShadowOffset(CGSize::new(0.0, -3.5));
    }
}

/// Keeps helper symbol alive when building without macOS 26 SDK.
#[allow(dead_code)]
pub fn _appearance_check(v: &NSView) -> bool {
    v.effectiveAppearance().name().length() > 0
}
