pub mod app_delegate;
pub mod glass;
pub mod launchpad_view;
pub mod settings_window;
pub mod tile_layer;
pub mod updater_ui;
pub mod window;

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSEvent,
    NSPasteboard, NSPasteboardTypeString, NSScreen, NSWorkspace,
};
use objc2_foundation::{NSString, NSURL};

use crate::core::theme::{self, ResolvedTheme};

/// Syncs `NSApplication` to automatic macOS System Appearance (`setAppearance(None)`) and
/// refreshes Pano's lock-free resolved theme cache (`Light` / `Dark`).
pub fn sync_system_appearance(mtm: MainThreadMarker) -> ResolvedTheme {
    let app = NSApplication::sharedApplication(mtm);
    app.setAppearance(None);
    theme::refresh_system_theme()
}

/// Returns the concrete `NSAppearance` matching the current macOS System Appearance (`Aqua` or
/// `DarkAqua`) so Sheets attached to the dark-canvas `PanoWindow` still follow system Light/Dark!
pub fn system_ns_appearance() -> Option<Retained<NSAppearance>> {
    match theme::active_theme() {
        ResolvedTheme::Light => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
        ResolvedTheme::Dark => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
    }
}

/// Opens an `https://` URL in the user's default web browser.
pub fn open_external_url(url_str: &str) {
    let ns = NSString::from_str(url_str);
    if let Some(url) = NSURL::URLWithString(&ns) {
        let ws = NSWorkspace::sharedWorkspace();
        ws.openURL(&url);
    }
}

/// Copies arbitrary plain text to the macOS clipboard.
pub fn copy_text_to_pasteboard(text: &str) -> bool {
    let s = NSString::from_str(text);
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    unsafe { pb.setString_forType(&s, NSPasteboardTypeString) }
}

/// Returns the `NSScreen` currently containing the mouse cursor, falling back to `mainScreen`.
/// Checks half-open `[origin, origin + size)` bounds first so shared multi-monitor borders
/// resolve deterministically to the display the cursor has entered.
pub fn screen_for_mouse(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    for screen in screens.iter() {
        let f = screen.frame();
        if mouse.x >= f.origin.x
            && mouse.x < f.origin.x + f.size.width
            && mouse.y >= f.origin.y
            && mouse.y < f.origin.y + f.size.height
        {
            return Some(screen);
        }
    }
    for screen in screens.iter() {
        let f = screen.frame();
        if mouse.x >= f.origin.x
            && mouse.x <= f.origin.x + f.size.width
            && mouse.y >= f.origin.y
            && mouse.y <= f.origin.y + f.size.height
        {
            return Some(screen);
        }
    }
    NSScreen::mainScreen(mtm)
}
