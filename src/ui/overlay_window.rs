//! Per-display borderless fullscreen capture overlay window sitting above MenuBar, Dock,
//! floating panels, and fullscreen Spaces (`level = 1000`, `CanJoinAllSpaces | FullScreenAuxiliary`).

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::CGRect;
use objc2_foundation::NSObjectProtocol;

define_class!(
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    pub struct CapoOverlayWindow;

    unsafe impl NSObjectProtocol for CapoOverlayWindow {}

    impl CapoOverlayWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            true
        }
    }
);

impl CapoOverlayWindow {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        let window: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };

        window.setOpaque(true);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        // Level 1000 (NSScreenSaverWindowLevel) covers MenuBar (24/25), Dock (20), and floating Pin panels.
        window.setLevel(1000);
        window.setAcceptsMouseMovedEvents(true);
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window
    }
}
