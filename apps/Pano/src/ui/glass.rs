use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSBitmapImageRep, NSCalibratedRGBColorSpace, NSColor,
    NSGraphicsContext, NSImage, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSObjectProtocol;

use crate::ui::tile_layer;

/// Style values for macOS 26+ `NSGlassEffectView`.
#[repr(isize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassStyle {
    /// Standard frosted Liquid Glass (ideal for expanded modal panels).
    Regular = 0,
    Clear = 1,
}

define_class!(
    /// Flipped `NSView` container that passes all mouse events straight through to its superview
    /// (`PanoLaunchpadView`), letting native `NSGlassEffectView` subviews render hardware Liquid
    /// Glass without intercepting clicks, drags, scrolls, or right-click menus.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    pub struct PassThroughView;

    unsafe impl NSObjectProtocol for PassThroughView {}

    impl PassThroughView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// Returning `true` tells AppKit NOT to allocate a full-screen CPU/GPU `IOSurface`
        /// backing bitmap for this transparent container view (saves ~59–118 MB per view on 5K!).
        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

impl PassThroughView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }

    pub(super) fn overlay(
        frame: CGRect,
        color: (f64, f64, f64, f64),
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let view = Self::new(frame, mtm);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        if let Some(layer) = view.layer() {
            layer.setBackgroundColor(Some(&tile_layer::rgba_tuple_cgcolor(color)));
        }
        view
    }
}

define_class!(
    #[unsafe(super(NSVisualEffectView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    pub struct PassThroughVisualEffectView;

    unsafe impl NSObjectProtocol for PassThroughVisualEffectView {}

    impl PassThroughVisualEffectView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

impl PassThroughVisualEffectView {
    pub fn new_fullscreen_backdrop(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view.setMaterial(NSVisualEffectMaterial::FullScreenUI);
        view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        view.setState(NSVisualEffectState::Active);
        view
    }
}

/// Instantiates Apple's native macOS 26/27+ `NSGlassEffectView` dynamically via Objective-C runtime.
/// Returns `None` gracefully on macOS < 26 so callers can fall back to `CALayer` glass.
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
        set_glass_style(&view, style);
        let _: () = msg_send![&*view, setClipsToBounds: true];
        view.setWantsLayer(true);
        Some(view)
    }
}

pub(super) fn set_glass_style(view: &NSView, style: GlassStyle) {
    unsafe {
        let _: () = msg_send![view, setStyle: style as isize];
    }
}

/// Updates the corner radius of an `NSGlassEffectView` safely.
pub fn set_glass_corner_radius(view: &NSView, corner_radius: f64) {
    unsafe {
        let _: () = msg_send![view, setCornerRadius: corner_radius];
    }
}

/// Generates a crisp 2× Retina rounded-rect mask `NSImage` for `NSVisualEffectView::setMaskImage:`
/// so `BehindWindow` frosted blur and `Borderless` window drop shadows clip cleanly to the exact
/// rounded corners with zero square corner bleed.
pub fn rounded_mask_image(width: f64, height: f64, radius: f64) -> Option<Retained<NSImage>> {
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
            NSCalibratedRGBColorSpace,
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

/// Assigns a `contentView` inside an `NSGlassEffectView` (falling back to `addSubview`).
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
