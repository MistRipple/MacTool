//! Per-display borderless fullscreen capture overlay window sitting above MenuBar, Dock,
//! floating panels, and fullscreen Spaces (`level = 1000`, `CanJoinAllSpaces | FullScreenAuxiliary`).

use super::overlay_view::CapoOverlayView;
use std::cell::{Cell, RefCell};

use objc2::rc::{Retained, Weak};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSEventModifierFlags, NSTextView, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::CGRect;
use objc2_foundation::NSObjectProtocol;

#[derive(Default)]
pub struct OverlayWindowIvars {
    blocked: Cell<bool>,
    editor: RefCell<Option<Weak<CapoOverlayView>>>,
}

define_class!(
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OverlayWindowIvars]
    pub struct CapoOverlayWindow;

    unsafe impl NSObjectProtocol for CapoOverlayWindow {}

    impl CapoOverlayWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            !self.ivars().blocked.get()
        }

        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            if !self.ivars().blocked.get() {
                let _: () = unsafe { msg_send![super(self), sendEvent: event] };
            }
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            !self.ivars().blocked.get()
                && (self.handle_editor_shortcut(event) || unsafe { msg_send![super(self), performKeyEquivalent: event] })
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            true
        }
    }
);

impl CapoOverlayWindow {
    /// A discard confirmation on another display applies to the whole capture session.
    pub fn set_input_blocked(&self, blocked: bool) {
        self.ivars().blocked.set(blocked);
    }

    /// The document may be inside a scroll view. The content hierarchy owns it.
    pub(super) fn install_editor(&self, root: &NSView, editor: &CapoOverlayView) {
        self.ivars().editor.replace(Some(Weak::new(editor)));
        self.setContentView(Some(root));
    }

    pub fn overlay_view(&self) -> Option<Retained<CapoOverlayView>> {
        self.ivars()
            .editor
            .borrow()
            .as_ref()?
            .load()
            .filter(|v| v.window().is_some())
    }

    fn handle_editor_shortcut(&self, event: &NSEvent) -> bool {
        // The menu-bar app has no Edit menu. While typing a text annotation, send
        // standard editing commands to AppKit's editor before the capture shortcuts.
        let modifiers = NSEventModifierFlags::Command
            | NSEventModifierFlags::Option
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Shift
            | NSEventModifierFlags::Function;
        if event.modifierFlags() & modifiers != NSEventModifierFlags::Command {
            return false;
        }
        let Some(editor) = self
            .firstResponder()
            .and_then(|r| r.downcast::<NSTextView>().ok())
        else {
            return false;
        };
        let Some(key) = event.charactersIgnoringModifiers() else {
            return false;
        };
        unsafe {
            match key.to_string().to_ascii_lowercase().as_str() {
                "a" => editor.selectAll(None),
                "c" => editor.copy(None),
                "x" => editor.cut(None),
                "v" => editor.paste(None),
                _ => return false,
            }
        }
        true
    }

    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(OverlayWindowIvars::default());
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
