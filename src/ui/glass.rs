use std::ffi::CStr;

use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSView;
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::NSObjectProtocol;

/// Style values for macOS 26+ `NSGlassEffectView`.
#[repr(isize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassStyle {
    /// Standard frosted Liquid Glass (ideal for expanded modal panels).
    Regular = 0,
    /// Ultra-sheer refractive Liquid Glass (ideal for folder tiles & search capsule over wallpaper).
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
}

/// Instantiates Apple's native macOS 26/27+ `NSGlassEffectView` dynamically via Objective-C runtime.
/// Returns `None` gracefully on macOS < 26 so callers can fall back to `CALayer` glass.
pub fn create_glass_effect_view(
    frame: CGRect,
    corner_radius: f64,
    style: GlassStyle,
    _mtm: MainThreadMarker,
) -> Option<Retained<NSView>> {
    let cls = AnyClass::get(CStr::from_bytes_with_nul(b"NSGlassEffectView\0").ok()?)?;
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

/// Updates the corner radius of an `NSGlassEffectView` safely.
pub fn set_glass_corner_radius(view: &NSView, corner_radius: f64) {
    unsafe {
        let _: () = msg_send![view, setCornerRadius: corner_radius];
    }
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
