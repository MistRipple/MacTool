//! Shared native macOS 26+ `NSGlassEffectView` Liquid Glass primitives
//! with graceful macOS 13–15 rounded `NSVisualEffectView` + `SpecularRimView` fallback.

use super::*;
use objc2::runtime::AnyClass;
use objc2_app_kit::{
    NSBezierPath, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
};

#[repr(isize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Pass-through 1pt luminous specular rim view for rounded Liquid Glass panels.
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
            let path =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, r - 0.5, r - 0.5);
            path.setLineWidth(1.0);
            let stroke = if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.22)
            } else {
                NSColor::whiteColor().colorWithAlphaComponent(0.82)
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

// Appearance-reactive fallback behind-window glass sheet on macOS 13–15.
define_class!(
    #[unsafe(super(NSVisualEffectView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    pub struct FallbackGlassPanelView;

    unsafe impl NSObjectProtocol for FallbackGlassPanelView {}

    impl FallbackGlassPanelView {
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

impl FallbackGlassPanelView {
    fn apply_material(&self) {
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

/// Creates a full-window Liquid Glass backdrop (`NSGlassEffectView` on macOS 26+,
/// or behind-window `NSVisualEffectView` on macOS 13–15) for transparent `NSWindow` shells.
pub fn create_window_glass_backdrop(
    frame: CGRect,
    corner_radius: f64,
    mtm: MainThreadMarker,
) -> Retained<NSView> {
    if let Some(glass) = create_glass_effect_view(frame, corner_radius, GlassStyle::Regular, mtm) {
        clear_glass_tint(&glass);
        return glass;
    }
    let this = mtm.alloc::<FallbackGlassPanelView>().set_ivars(());
    let vfx: Retained<FallbackGlassPanelView> =
        unsafe { msg_send![super(this), initWithFrame: frame] };
    vfx.setWantsLayer(true);
    vfx.apply_material();
    Retained::into_super(Retained::into_super(vfx))
}
