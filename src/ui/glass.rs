use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBezierPath, NSBitmapImageRep, NSButton,
    NSButtonType, NSCalibratedRGBColorSpace, NSColor, NSFont, NSFontWeight, NSGraphicsContext,
    NSImage, NSLineBreakMode, NSTextAlignment, NSTextField, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObjectProtocol, NSString};

use crate::core::model::{ParsedColor, parse_color_text};

/// Style values for macOS 26+ `NSGlassEffectView`.
#[repr(isize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum GlassStyle {
    Regular = 0,
    Clear = 1,
}

define_class!(
    /// Flipped (`top-left origin`) zero-backing-store container `NSView`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    pub struct FlippedView;

    unsafe impl NSObjectProtocol for FlippedView {}

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }
    }
);

impl FlippedView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view
    }
}

/// Instantiates Apple's native macOS 26+ `NSGlassEffectView` dynamically via ObjC runtime.
/// Returns `None` gracefully on macOS 13–15 so callers fall back to `NSVisualEffectView`.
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
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        Some(view)
    }
}

/// Creates either macOS 26+ Liquid Glass (`NSGlassEffectView`) or macOS 13–15 frosted
/// `NSVisualEffectView` (`HUDWindow` / `BehindWindow`) with crisp 2× Retina corner masking.
pub fn create_backdrop_view(
    frame: CGRect,
    corner_radius: f64,
    style: GlassStyle,
    mtm: MainThreadMarker,
) -> Retained<NSView> {
    if let Some(glass) = create_glass_effect_view(frame, corner_radius, style, mtm) {
        return glass;
    }

    let vev = NSVisualEffectView::initWithFrame(mtm.alloc::<NSVisualEffectView>(), frame);
    vev.setMaterial(NSVisualEffectMaterial::HUDWindow);
    vev.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    vev.setState(NSVisualEffectState::Active);
    vev.setWantsLayer(true);
    vev.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    if let Some(layer) = vev.layer() {
        layer.setCornerRadius(corner_radius);
        layer.setMasksToBounds(true);
    }
    if let Some(mask) = rounded_mask_image(frame.size.width, frame.size.height, corner_radius) {
        vev.setMaskImage(Some(&mask));
    }
    vev.into_super()
}

pub fn update_backdrop_mask(backdrop: &NSView, size: CGSize, corner_radius: f64) {
    let sel = objc2::sel!(setCornerRadius:);
    let is_glass: bool = unsafe { msg_send![backdrop, respondsToSelector: sel] };
    if is_glass {
        unsafe {
            let _: () = msg_send![backdrop, setCornerRadius: corner_radius];
        }
        return;
    }
    let mask_sel = objc2::sel!(setMaskImage:);
    let has_mask: bool = unsafe { msg_send![backdrop, respondsToSelector: mask_sel] };
    if has_mask
        && let Some(mask) = rounded_mask_image(size.width, size.height, corner_radius) {
            unsafe {
                let _: () = msg_send![backdrop, setMaskImage: &*mask];
            }
        }
}

/// Generates a crisp 2× Retina rounded-rect mask `NSImage` for `NSVisualEffectView::setMaskImage:`.
pub fn rounded_mask_image(width: f64, height: f64, radius: f64) -> Option<Retained<NSImage>> {
    let scale = 2.0;
    let px_w = (width * scale).ceil().max(1.0) as isize;
    let px_h = (height * scale).ceil().max(1.0) as isize;
    let pt_size = CGSize::new(width.max(1.0), height.max(1.0));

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

pub fn set_glass_content_view(backdrop: &NSView, content: &NSView) {
    let sel = objc2::sel!(setContentView:);
    let responds: bool = unsafe { msg_send![backdrop, respondsToSelector: sel] };
    if responds {
        unsafe {
            let _: () = msg_send![backdrop, setContentView: content];
        }
    } else {
        backdrop.addSubview(content);
    }
}

pub fn make_label(
    text: &str,
    frame: CGRect,
    size: f64,
    weight: NSFontWeight,
    color: &NSColor,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = NSTextField::initWithFrame(mtm.alloc::<NSTextField>(), frame);
    lbl.setStringValue(&NSString::from_str(text));
    lbl.setBezeled(false);
    lbl.setDrawsBackground(false);
    lbl.setEditable(false);
    lbl.setSelectable(false);
    lbl.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    lbl.setTextColor(Some(color));
    lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    lbl.setUsesSingleLineMode(true);
    lbl
}

pub fn make_multiline_label(
    text: &str,
    frame: CGRect,
    size: f64,
    weight: NSFontWeight,
    color: &NSColor,
    max_lines: isize,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = make_label(text, frame, size, weight, color, mtm);
    lbl.setUsesSingleLineMode(false);
    lbl.setMaximumNumberOfLines(max_lines);
    lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    lbl
}

/// Reliably brings an `LSUIElement` (`Accessory`) app to the foreground when opening
/// regular windows (Settings, Alerts, Open/Save panels) on macOS 13–27.
pub fn activate_reko_app(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

#[allow(clippy::too_many_arguments)]
pub fn make_pill_button(
    title: &str,
    frame: CGRect,
    bg_rgba: (f64, f64, f64, f64),
    text_color: &NSColor,
    font_size: f64,
    weight: NSFontWeight,
    radius: f64,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(mtm.alloc::<NSButton>(), frame);
    btn.setButtonType(NSButtonType::MomentaryChange);
    btn.setBordered(false);
    btn.setTitle(&NSString::from_str(title));
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(font_size, weight)));
    btn.setAlignment(NSTextAlignment::Center);
    btn.setWantsLayer(true);
    if let Some(layer) = btn.layer() {
        let bg = NSColor::colorWithSRGBRed_green_blue_alpha(
            bg_rgba.0, bg_rgba.1, bg_rgba.2, bg_rgba.3,
        );
        layer.setBackgroundColor(Some(&bg.CGColor()));
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
    }
    // Style button title color via attributedTitle
    set_button_title_color(&btn, title, font_size, weight, text_color);
    btn
}

pub fn set_button_title_color(
    btn: &NSButton,
    title: &str,
    font_size: f64,
    weight: NSFontWeight,
    color: &NSColor,
) {
    use objc2_app_kit::{NSFontAttributeName, NSForegroundColorAttributeName};
    use objc2_foundation::{NSAttributedString, NSDictionary};
    let font = NSFont::systemFontOfSize_weight(font_size, weight);
    let attrs = unsafe {
        let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
        let vals: [&objc2::runtime::AnyObject; 2] = [font.as_ref(), color.as_ref()];
        NSDictionary::from_slices(&keys, &vals)
    };
    let attr_str = unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(title),
            Some(&attrs),
        )
    };
    btn.setAttributedTitle(&attr_str);
}

pub fn sf_symbol(name: &str, point_size: f64) -> Option<Retained<NSImage>> {
    let ns_name = NSString::from_str(name);
    let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns_name, None)?;
    img.setSize(CGSize::new(point_size, point_size));
    Some(img)
}

pub fn ns_color_from_parsed(c: ParsedColor) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        c.r as f64 / 255.0,
        c.g as f64 / 255.0,
        c.b as f64 / 255.0,
        c.a as f64 / 255.0,
    )
}

pub fn ns_color_from_hex(hex: &str) -> Retained<NSColor> {
    if let Some(c) = parse_color_text(hex) {
        ns_color_from_parsed(c)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.23, 0.51, 0.96, 1.0)
    }
}

pub fn set_view_bg(view: &NSView, r: f64, g: f64, b: f64, a: f64, radius: f64) {
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a);
        layer.setBackgroundColor(Some(&color.CGColor()));
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
    }
}

pub fn set_view_border(view: &NSView, r: f64, g: f64, b: f64, a: f64, width: f64) {
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a);
        layer.setBorderColor(Some(&color.CGColor()));
        layer.setBorderWidth(width);
    }
}
