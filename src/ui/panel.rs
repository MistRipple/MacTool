use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSEventModifierFlags, NSPanel,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSObjectProtocol;

use crate::core::model::{LayoutMode, PopupPosition, ThemeMode};
use crate::ui::paste_stack_hud::active_screen_visible_frame;
use crate::ui::theme::apply_window_appearance;

/// Keyboard command intercepted at the `RekoPanel` level before regular text handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKeyCommand {
    Escape,
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    Confirm { shift: bool },
    QuickDigit(usize),
    TogglePinItem,
    EditItem,
    ExtractOcr,
    SaveImage,
    DeleteItem,
    ToggleSpacePreview,
    FocusSearch,
    OpenSettings,
}

type PanelKeyHandler = Box<dyn Fn(PanelKeyCommand) -> bool>;

pub struct RekoPanelIvars {
    on_key: RefCell<Option<PanelKeyHandler>>,
}

define_class!(
    /// Borderless `NonactivatingPanel` that accepts full keyboard & Chinese IME input
    /// without stealing active-application status from the frontmost app or switching Spaces.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RekoPanelIvars]
    pub struct RekoPanel;

    unsafe impl NSObjectProtocol for RekoPanel {}

    impl RekoPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            self.dispatch_key(PanelKeyCommand::Escape);
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let flags = event.modifierFlags();
            let has_cmd = flags.contains(NSEventModifierFlags::Command);
            let key_code = event.keyCode();

            let mut handled = false;
            if has_cmd {
                let cmd = match key_code {
                    // ⌘1 .. ⌘9
                    18 => Some(PanelKeyCommand::QuickDigit(0)),
                    19 => Some(PanelKeyCommand::QuickDigit(1)),
                    20 => Some(PanelKeyCommand::QuickDigit(2)),
                    21 => Some(PanelKeyCommand::QuickDigit(3)),
                    23 => Some(PanelKeyCommand::QuickDigit(4)),
                    22 => Some(PanelKeyCommand::QuickDigit(5)),
                    26 => Some(PanelKeyCommand::QuickDigit(6)),
                    28 => Some(PanelKeyCommand::QuickDigit(7)),
                    25 => Some(PanelKeyCommand::QuickDigit(8)),
                    35 => Some(PanelKeyCommand::TogglePinItem), // ⌘P
                    14 => Some(PanelKeyCommand::EditItem),      // ⌘E
                    31 => Some(PanelKeyCommand::ExtractOcr),    // ⌘O
                    1 => Some(PanelKeyCommand::SaveImage),      // ⌘S
                    3 => Some(PanelKeyCommand::FocusSearch),    // ⌘F
                    43 => Some(PanelKeyCommand::OpenSettings),  // ⌘,
                    51 => Some(PanelKeyCommand::DeleteItem),    // ⌘⌫
                    _ => None,
                };
                if let Some(c) = cmd {
                    handled = self.dispatch_key(c);
                }
            }
            if handled {
                true
            } else {
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            }
        }

        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            // The search field editor consumes printable characters before NSWindow.keyDown:.
            if event.r#type() == objc2_app_kit::NSEventType::KeyDown
                && event.keyCode() == 49
                && !event.modifierFlags().intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control | NSEventModifierFlags::Option | NSEventModifierFlags::Shift)
                && event.characters().is_some_and(|s| s.to_string() == " ")
                && let Some(editor) = self.firstResponder().and_then(|v| v.downcast::<objc2_app_kit::NSTextView>().ok())
                && editor.isFieldEditor() && editor.string().is_empty()
            {
                let composing: bool = unsafe { msg_send![&*editor, hasMarkedText] };
                if !composing && self.dispatch_key(PanelKeyCommand::ToggleSpacePreview) { return; }
            }
            let _: () = unsafe { msg_send![super(self), sendEvent: event] };
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let flags = event.modifierFlags();
            let shift = flags.contains(NSEventModifierFlags::Shift);
            let handled = match event.keyCode() {
                53 => self.dispatch_key(PanelKeyCommand::Escape),
                126 => self.dispatch_key(PanelKeyCommand::MoveUp),
                125 => self.dispatch_key(PanelKeyCommand::MoveDown),
                123 => self.dispatch_key(PanelKeyCommand::MoveLeft),
                124 => self.dispatch_key(PanelKeyCommand::MoveRight),
                36 | 76 => self.dispatch_key(PanelKeyCommand::Confirm { shift }),
                49 => self.dispatch_key(PanelKeyCommand::ToggleSpacePreview),
                51 | 117 => self.dispatch_key(PanelKeyCommand::DeleteItem),
                _ => false,
            };
            if !handled {
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }
    }
);

impl RekoPanel {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(RekoPanelIvars {
            on_key: RefCell::new(None),
        });
        let panel: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };

        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setBecomesKeyOnlyIfNeeded(false);
        panel.setMovableByWindowBackground(false);
        panel.setAcceptsMouseMovedEvents(true);
        panel.setLevel(25);
        unsafe {
            panel.setReleasedWhenClosed(false);
        }
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        apply_window_appearance(&panel, ThemeMode::System);
        panel
    }

    pub fn set_theme(&self, mode: ThemeMode) {
        apply_window_appearance(self, mode);
    }

    pub fn set_key_handler<F: Fn(PanelKeyCommand) -> bool + 'static>(&self, handler: F) {
        *self.ivars().on_key.borrow_mut() = Some(Box::new(handler));
    }

    pub fn dispatch_key(&self, cmd: PanelKeyCommand) -> bool {
        if let Some(ref cb) = *self.ivars().on_key.borrow() {
            cb(cmd)
        } else {
            false
        }
    }
}

/// Computes the target `CGRect` for the floating panel based on layout mode & placement preference.
pub fn compute_panel_frame(
    layout: LayoutMode,
    position: PopupPosition,
    mtm: MainThreadMarker,
) -> CGRect {
    let screen = active_screen_visible_frame(mtm);
    let pad = 16.0;

    match layout {
        LayoutMode::HorizontalBottom => {
            let w = (screen.size.width - 36.0).clamp(720.0, 1380.0);
            let h = 320.0;
            let x = screen.origin.x + (screen.size.width - w) * 0.5;
            let y = screen.origin.y + 14.0;
            CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
        }
        LayoutMode::VerticalSplit | LayoutMode::VerticalCompact => {
            let (w, h) = match layout {
                LayoutMode::VerticalSplit => (820.0_f64.min(screen.size.width - 32.0), 548.0),
                _ => (436.0_f64.min(screen.size.width - 32.0), 548.0),
            };
            match position {
                PopupPosition::ScreenCenter => {
                    let x = screen.origin.x + (screen.size.width - w) * 0.5;
                    let y = screen.origin.y + (screen.size.height - h) * 0.58;
                    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
                }
                PopupPosition::FollowCursor => {
                    let cursor = NSEvent::mouseLocation();
                    let min_x = screen.origin.x + pad;
                    let max_x = (screen.origin.x + screen.size.width - w - pad).max(min_x);
                    let min_y = screen.origin.y + pad;
                    let max_y = (screen.origin.y + screen.size.height - h - pad).max(min_y);
                    let x = (cursor.x - w * 0.25).clamp(min_x, max_x);
                    let y = (cursor.y - h + 28.0).clamp(min_y, max_y);
                    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
                }
            }
        }
    }
}
