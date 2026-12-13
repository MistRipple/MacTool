pub use mistkit::ui::controls::*;
pub use mistkit::ui::*;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSButton,
    NSButtonType, NSCellImagePosition, NSColor, NSFont, NSImageScaling, NSImageView,
    NSLineBreakMode, NSMenu, NSTextAlignment, NSTextField, NSView, NSWindow,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;
// ---------------------------------------------------------------------------
// Native AppKit Typography & Widget Helpers
// ---------------------------------------------------------------------------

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

pub fn make_pill(
    text: &str,
    style: SurfaceStyle,
    text_color: &NSColor,
    origin: CGPoint,
    mtm: MainThreadMarker,
) -> (Retained<MistCardView>, f64) {
    let lbl = make_colored_label(text, 10.5, true, text_color, mtm);
    lbl.sizeToFit();
    let tw = lbl.frame().size.width;
    let pw = (tw + 14.0).ceil();
    let ph = 19.0;
    let pill = MistCardView::new(CGRect::new(origin, CGSize::new(pw, ph)), style, false, mtm);
    lbl.setFrame(CGRect::new(
        CGPoint::new(7.0, 2.5),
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
        CGRect::new(CGPoint::new(13.0, 10.0), CGSize::new(16.0, 16.0)),
    );
    iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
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
