use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType, NSColor,
    NSEvent, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSObjectProtocol;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::ui::glass::{PassThroughView, PassThroughVisualEffectView};
use crate::ui::tile_layer;

/// Shared adaptive contrast veil formula so main Launchpad backdrop and top menu bar cover
/// match down to the exact pixel with zero visible seam.
pub fn wallpaper_scrim_alpha(luminance: f64) -> f64 {
    if luminance > 0.56 {
        ((luminance - 0.50) * 0.45).clamp(0.06, 0.24)
    } else {
        0.04
    }
}

/// Shared fallback dark scrim painted above `FullScreenUI` live blur ONLY when a wallpaper
/// file cannot be decoded (e.g. `.mov` aerial video or TCC-protected path).
pub const FALLBACK_SCRIM_RGBA: (f64, f64, f64, f64) = (0.04, 0.05, 0.09, 0.36);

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
    fallback_blur_view: RefCell<Option<Retained<PassThroughVisualEffectView>>>,
    layers_host_view: RefCell<Option<Retained<PassThroughView>>>,
    wallpaper_layer: RefCell<Option<Retained<CALayer>>>,
    scrim_layer: RefCell<Option<Retained<CALayer>>>,
    folder_dim_layer: RefCell<Option<Retained<CALayer>>>,
    using_fallback: Cell<bool>,
    on_click: RefCell<Option<Box<dyn Fn()>>>,
}

define_class!(
    /// Flipped zero-backing-store view (`wantsUpdateLayer -> true`) that clips the top menu-bar
    /// slice of the exact same full-screen blurred wallpaper `CGImage` (or falls back seamlessly
    /// to `FullScreenUI` frosted blur when wallpaper is unreadable) and dismisses Pano when clicked.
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
            if let Some(ref cb) = *self.ivars().on_click.borrow() {
                cb();
            }
        }
    }
);

impl MenuBarCoverView {
    fn new<F: Fn() + 'static>(frame: CGRect, on_click: F, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(MenuBarCoverViewIvars {
            fallback_blur_view: RefCell::new(None),
            layers_host_view: RefCell::new(None),
            wallpaper_layer: RefCell::new(None),
            scrim_layer: RefCell::new(None),
            folder_dim_layer: RefCell::new(None),
            using_fallback: Cell::new(false),
            on_click: RefCell::new(Some(Box::new(on_click))),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);

        // Strict 2-subview Z-stack so `wp`/`scrim`/`dim` ALWAYS composite strictly ABOVE `fallback_blur`.
        let local_rect = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
        let fallback_blur = PassThroughVisualEffectView::new_fullscreen_backdrop(local_rect, mtm);
        view.addSubview(&fallback_blur);
        *view.ivars().fallback_blur_view.borrow_mut() = Some(fallback_blur);

        let layers_host = PassThroughView::new(local_rect, mtm);
        if let Some(host_l) = layers_host.layer() {
            host_l.setMasksToBounds(true);

            let wp = CALayer::layer();
            wp.setMasksToBounds(true);
            wp.setOpacity(0.0);

            let scrim = CALayer::layer();
            scrim.setFrame(local_rect);
            scrim.setOpacity(0.0);

            let dim = CALayer::layer();
            dim.setFrame(local_rect);
            dim.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(0.0, 0.0, 0.0, 0.34)));
            dim.setOpacity(0.0);
            dim.setHidden(true);

            host_l.addSublayer(&wp);
            host_l.addSublayer(&scrim);
            host_l.addSublayer(&dim);

            *view.ivars().wallpaper_layer.borrow_mut() = Some(wp);
            *view.ivars().scrim_layer.borrow_mut() = Some(scrim);
            *view.ivars().folder_dim_layer.borrow_mut() = Some(dim);
        }
        view.addSubview(&layers_host);
        *view.ivars().layers_host_view.borrow_mut() = Some(layers_host);
        view
    }

    fn update_backdrop(
        &self,
        wallpaper: Option<&Retained<CGImage>>,
        screen_size: CGSize,
        strip_height: f64,
        luminance: f64,
    ) {
        let strip_rect = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(screen_size.width, strip_height),
        );
        let use_fallback = wallpaper.is_none();
        self.ivars().using_fallback.set(use_fallback);

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(ref fb) = *self.ivars().fallback_blur_view.borrow() {
            fb.setFrame(strip_rect);
            fb.setHidden(!use_fallback);
            if !use_fallback {
                fb.setAlphaValue(0.0);
            }
        }
        if let Some(ref lh) = *self.ivars().layers_host_view.borrow() {
            lh.setFrame(strip_rect);
        }
        if let Some(ref wp) = *self.ivars().wallpaper_layer.borrow() {
            // Identical full-screen frame & aspect-fill gravity as PanoLaunchpadView.backdrop_layer,
            // clipped cleanly by host `masksToBounds = true` to `y = 0..strip_height` (zero seam!).
            wp.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), screen_size));
            if let Some(cg) = wallpaper {
                tile_layer::set_layer_cgimage(wp, cg, true);
                wp.setHidden(false);
            } else {
                wp.setHidden(true);
            }
        }
        if let Some(ref scrim) = *self.ivars().scrim_layer.borrow() {
            scrim.setFrame(strip_rect);
            if wallpaper.is_some() {
                let alpha = wallpaper_scrim_alpha(luminance);
                scrim.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(0.0, 0.0, 0.0, alpha)));
            } else {
                let (r, g, b, a) = FALLBACK_SCRIM_RGBA;
                scrim.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(r, g, b, a)));
            }
        }
        if let Some(ref dim) = *self.ivars().folder_dim_layer.borrow() {
            dim.setFrame(strip_rect);
        }
        CATransaction::commit();
    }

    fn set_visual_opacity(&self, present_ease: f32, folder_anim: f32) {
        if self.ivars().using_fallback.get()
            && let Some(ref fb) = *self.ivars().fallback_blur_view.borrow()
        {
            fb.setAlphaValue(present_ease as f64);
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(ref wp) = *self.ivars().wallpaper_layer.borrow() {
            wp.setOpacity(present_ease);
        }
        if let Some(ref scrim) = *self.ivars().scrim_layer.borrow() {
            scrim.setOpacity(present_ease);
        }
        if let Some(ref dim) = *self.ivars().folder_dim_layer.borrow() {
            let visible = folder_anim > 0.004;
            dim.setHidden(!visible);
            dim.setOpacity(folder_anim * present_ease);
        }
        CATransaction::commit();
    }
}

pub struct MenuBarCoverWindowIvars {
    cover_view: RefCell<Option<Retained<MenuBarCoverView>>>,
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
        let this = mtm.alloc::<Self>().set_ivars(MenuBarCoverWindowIvars {
            cover_view: RefCell::new(None),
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
        // Match `PanoWindow`'s DarkAqua appearance so fallback `FullScreenUI` matches seamlessly
        // in both macOS Light Mode and Dark Mode.
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            window.setAppearance(Some(&dark));
        }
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

        let content_bounds = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
        let view = MenuBarCoverView::new(content_bounds, on_click, mtm);
        window.setContentView(Some(&view));
        *window.ivars().cover_view.borrow_mut() = Some(view);
        window
    }

    pub fn update_for_screen(
        &self,
        screen_frame: CGRect,
        visible_frame: CGRect,
        wallpaper: Option<&Retained<CGImage>>,
        luminance: f64,
    ) {
        let top = screen_frame.origin.y + screen_frame.size.height;
        let vis_top = visible_frame.origin.y + visible_frame.size.height;
        // Covers both standard 30pt displays and notched MacBooks (~38pt) with zero gap.
        let strip_h = (top - vis_top).max(32.0).ceil();
        let strip_frame = CGRect::new(
            CGPoint::new(screen_frame.origin.x, top - strip_h),
            CGSize::new(screen_frame.size.width, strip_h),
        );
        let cur = self.frame();
        let frame_changed = (cur.origin.x - strip_frame.origin.x).abs() > 0.5
            || (cur.origin.y - strip_frame.origin.y).abs() > 0.5
            || (cur.size.width - strip_frame.size.width).abs() > 0.5
            || (cur.size.height - strip_frame.size.height).abs() > 0.5;
        if frame_changed {
            self.setFrame_display(strip_frame, false);
        }
        if let Some(ref view) = *self.ivars().cover_view.borrow() {
            if frame_changed {
                view.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), strip_frame.size));
            }
            view.update_backdrop(wallpaper, screen_frame.size, strip_h, luminance);
        }
    }

    pub fn set_visual_opacity(&self, present_ease: f32, folder_anim: f32) {
        if let Some(ref view) = *self.ivars().cover_view.borrow() {
            view.set_visual_opacity(present_ease, folder_anim);
        }
    }
}
