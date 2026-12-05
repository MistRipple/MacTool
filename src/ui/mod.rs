pub mod app_delegate;
pub mod glass;
pub mod launchpad_view;
pub mod settings_window;
pub mod tile_layer;
pub mod window;

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSScreen};

/// Returns the `NSScreen` currently containing the mouse cursor, falling back to `mainScreen`.
pub fn screen_for_mouse(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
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
