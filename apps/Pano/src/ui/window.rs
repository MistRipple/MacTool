use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearanceCustomization, NSBackingStoreType, NSColor, NSEvent, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSObjectProtocol;
use objc2_quartz_core::CATransaction;

use crate::core::theme::{PANEL_DIM_RGBA, ResolvedTheme};
use crate::ui::backdrop::Backdrop;
use crate::ui::glass::PassThroughView;
use crate::ui::launchpad_view::PanoLaunchpadView;

define_class!(
    /// Borderless fullscreen overlay window that still accepts full keyboard focus and IME input.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    pub struct PanoWindow;

    unsafe impl NSObjectProtocol for PanoWindow {}

    impl PanoWindow {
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

impl PanoWindow {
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

        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        window.setAppearance(crate::ui::ns_appearance(ResolvedTheme::Light).as_deref());
        // Level 19 sits cleanly above all normal/floating app windows while staying
        // BELOW the macOS Dock (level 20), so the Dock stays naturally accessible just like classic Launchpad.
        window.setLevel(19);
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

pub struct MenuBarCoverViewIvars {
    backdrop: Backdrop,
    mask_heights: Cell<(f64, f64)>,
    panel_dim: Retained<PassThroughView>,
    on_click: Box<dyn Fn()>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuBarCoverViewIvars]
    pub struct MenuBarCoverView;

    unsafe impl NSObjectProtocol for MenuBarCoverView {}

    impl MenuBarCoverView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            (self.ivars().on_click)();
        }
    }
);

impl MenuBarCoverView {
    fn new<F: Fn() + 'static>(frame: CGRect, on_click: F, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(MenuBarCoverViewIvars {
            backdrop: Backdrop::new(frame, mtm),
            mask_heights: Cell::new((0.0, 0.0)),
            panel_dim: PassThroughView::overlay(frame, PANEL_DIM_RGBA, mtm),
            on_click: Box::new(on_click),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.ivars().panel_dim.setAlphaValue(0.0);
        view.addSubview(&view.ivars().backdrop.host);
        view.addSubview(&view.ivars().panel_dim);
        view
    }

    fn set_visual_opacity(&self, present_ease: f32, dim_level: f32) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.ivars()
            .backdrop
            .host
            .setAlphaValue(present_ease.into());
        self.ivars()
            .panel_dim
            .setAlphaValue((dim_level * present_ease).into());
        CATransaction::commit();
    }
}

pub struct MenuBarCoverWindowIvars {
    cover_view: Retained<MenuBarCoverView>,
}

define_class!(
    /// Lightweight `level = 26` borderless strip over macOS's top menu bar (`level = 24`/`25`)
    /// so Pano hides the top status bar cleanly in `Accessory` mode while keeping the bottom Dock
    /// (`level = 20`) 100% visible and interactive. Never steals key focus from `PanoWindow`.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuBarCoverWindowIvars]
    pub struct MenuBarCoverWindow;

    unsafe impl NSObjectProtocol for MenuBarCoverWindow {}

    impl MenuBarCoverWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            false
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

impl MenuBarCoverWindow {
    pub fn new<F: Fn() + 'static>(
        frame: CGRect,
        on_click: F,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let bounds = CGRect::new(CGPoint::ZERO, frame.size);
        let this = mtm.alloc::<Self>().set_ivars(MenuBarCoverWindowIvars {
            cover_view: MenuBarCoverView::new(bounds, on_click, mtm),
        });
        let window: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };

        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        window.setAppearance(crate::ui::ns_appearance(ResolvedTheme::Light).as_deref());
        // Level 26 sits cleanly above macOS Menu Bar (24) & Status Items (25), while leaving
        // Pano's Settings modal (28) above everything.
        window.setLevel(26);
        window.setIgnoresMouseEvents(false);
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        window.setContentView(Some(&window.ivars().cover_view));
        window
    }

    pub fn update_for_screen(&self, screen_frame: CGRect, visible_frame: CGRect) -> f64 {
        let top = screen_frame.origin.y + screen_frame.size.height;
        let vis_top = visible_frame.origin.y + visible_frame.size.height;
        let menu_height = (top - vis_top).ceil().max(32.0);
        let strip_h = PanoLaunchpadView::search_pill_top(screen_frame.size)
            .floor()
            .max(menu_height)
            .min(screen_frame.size.height);
        let strip_frame = CGRect::new(
            CGPoint::new(screen_frame.origin.x, top - strip_h),
            CGSize::new(screen_frame.size.width, strip_h),
        );
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if self.frame() != strip_frame {
            self.setFrame_display(strip_frame, false);
        }
        let bounds = CGRect::new(CGPoint::ZERO, strip_frame.size);
        let view = self.ivars().cover_view.ivars();
        view.backdrop.layout(bounds, screen_frame.size);
        let heights = (menu_height, strip_h);
        if view.mask_heights.replace(heights) != heights {
            view.backdrop.blend_below_menu(menu_height);
        }
        CATransaction::commit();
        strip_h
    }

    pub fn set_background(&self, levels: &[Retained<CGImage>], strength: u8) {
        self.ivars()
            .cover_view
            .ivars()
            .backdrop
            .set_background(levels, strength);
    }

    pub fn set_visual_opacity(&self, present_ease: f32, dim_level: f32) {
        self.ivars()
            .cover_view
            .set_visual_opacity(present_ease, dim_level);
    }
}
