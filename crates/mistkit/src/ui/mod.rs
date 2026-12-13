//! Shared AppKit primitives. Product views own layout, state and colors.
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSAppearance, NSAppearanceCustomization,
    NSAppearanceNameDarkAqua, NSColor, NSControlSize, NSFont, NSImage, NSImageScaling,
    NSImageSymbolConfiguration, NSImageView, NSProgressIndicator, NSProgressIndicatorStyle,
    NSTextAlignment, NSTextField, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

/// Detects whether a view is currently rendering in macOS Dark Mode.
pub fn is_dark_appearance(view: &NSView) -> bool {
    let appearance: Retained<NSAppearance> = view.effectiveAppearance();
    let name = appearance.name();
    let is_dark_aqua = unsafe { name.isEqualToString(NSAppearanceNameDarkAqua) };
    is_dark_aqua || name.to_string().to_ascii_lowercase().contains("dark")
}

pub fn sf_symbol(name: &str, point_size: f64, semibold: bool) -> Option<Retained<NSImage>> {
    let weight = unsafe {
        if semibold {
            objc2_app_kit::NSFontWeightSemibold
        } else {
            objc2_app_kit::NSFontWeightMedium
        }
    };
    symbol_with_style(name, point_size, weight, None)
}

pub fn symbol_with_style(
    name: &str,
    point_size: f64,
    weight: f64,
    tint: Option<&NSColor>,
) -> Option<Retained<NSImage>> {
    let sym = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    let size_cfg =
        NSImageSymbolConfiguration::configurationWithPointSize_weight(point_size, weight);
    let final_cfg = if let Some(color) = tint {
        let tint_cfg = NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
        size_cfg.configurationByApplyingConfiguration(&tint_cfg)
    } else {
        size_cfg
    };
    Some(sym.imageWithSymbolConfiguration(&final_cfg).unwrap_or(sym))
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

#[cfg(feature = "update-ui")]
pub mod updater;

#[cfg(feature = "controls")]
pub mod controls;
