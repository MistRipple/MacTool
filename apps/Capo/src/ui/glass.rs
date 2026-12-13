//! macOS 26+ native `NSGlassEffectView` Liquid Glass runtime bridge, Light/Dark/Auto theme engine,
//! and macOS system language detection (aligned with MistHub & Pano conventions).

use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBezierPath, NSBitmapImageRep, NSCalibratedRGBColorSpace, NSColor,
    NSGraphicsContext, NSImage, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString, NSUserDefaults};

use crate::core::settings::{Lang, ThemePref, current_theme_pref};

#[repr(isize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassStyle {
    Regular = 0,
    Clear = 1,
}

/// Detects macOS's primary preferred UI language (`AppleLanguages`) with zero extra framework deps.
pub fn detect_system_lang() -> Lang {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleLanguages");
    if let Some(obj) = defaults.objectForKey(&key)
        && let Ok(arr) = obj.downcast::<NSArray>()
        && let Some(first) = arr.firstObject()
        && let Ok(code) = first.downcast::<NSString>()
    {
        return Lang::from_system_code(&code.to_string());
    }
    Lang::Zh
}

/// Applies Light / Dark / Auto appearance process-wide to `NSApplication` (instant live switch, zero restart).
pub fn apply_app_theme(pref: ThemePref, mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let appearance = appearance_for_pref(pref);
    app.setAppearance(appearance.as_deref());
}

/// Returns the explicit `NSAppearance` for `pref`, or `None` for `ThemePref::Auto` (inherit system).
pub fn appearance_for_pref(pref: ThemePref) -> Option<Retained<NSAppearance>> {
    match pref {
        ThemePref::Auto => None,
        ThemePref::Light => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
        ThemePref::Dark => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
    }
}

/// Returns `true` if Capo is currently rendering in Dark Mode (respecting Auto / Light / Dark).
pub fn is_dark_effective(mtm: MainThreadMarker) -> bool {
    match current_theme_pref() {
        ThemePref::Dark => true,
        ThemePref::Light => false,
        ThemePref::Auto => {
            let app = NSApplication::sharedApplication(mtm);
            let appearance = app.effectiveAppearance();
            is_dark_appearance_obj(&appearance)
        }
    }
}

/// Detects whether a specific `NSView` is currently rendering in Dark Mode (MistHub pattern).
pub fn is_dark_view(view: &NSView) -> bool {
    match current_theme_pref() {
        ThemePref::Dark => true,
        ThemePref::Light => false,
        ThemePref::Auto => {
            let appearance = view.effectiveAppearance();
            is_dark_appearance_obj(&appearance)
        }
    }
}

fn is_dark_appearance_obj(appearance: &NSAppearance) -> bool {
    let name = appearance.name();
    let is_dark_aqua = unsafe { name.isEqualToString(NSAppearanceNameDarkAqua) };
    is_dark_aqua || name.to_string().to_ascii_lowercase().contains("dark")
}

define_class!(
    /// Flipped zero-backing-store container (`wantsUpdateLayer -> true`) that passes all mouse events through.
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

/// Creates a theme-reactive rounded floating HUD capsule surface using `NSGlassEffectView` on macOS 26+
/// and `NSVisualEffectView` (`HUDWindow` / `Popover`) on macOS 13–15.
/// Respects `ThemePref::Auto` / `Light` / `Dark` seamlessly!
pub fn create_floating_capsule_backdrop(
    frame: CGRect,
    corner_radius: f64,
    mtm: MainThreadMarker,
) -> Retained<NSView> {
    let pref = current_theme_pref();
    let explicit_app = appearance_for_pref(pref);

    if let Some(glass) = create_glass_effect_view(frame, corner_radius, GlassStyle::Regular, mtm) {
        glass.setAppearance(explicit_app.as_deref());
        return glass;
    }

    let vfx = NSVisualEffectView::initWithFrame(mtm.alloc::<NSVisualEffectView>(), frame);
    let dark = is_dark_effective(mtm);
    vfx.setMaterial(if dark {
        NSVisualEffectMaterial::HUDWindow
    } else {
        NSVisualEffectMaterial::Popover
    });
    vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    vfx.setState(NSVisualEffectState::Active);
    vfx.setAppearance(explicit_app.as_deref());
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
