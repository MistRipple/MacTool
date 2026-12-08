use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use block2::RcBlock;
use dispatch2::MainThreadBound;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    define_class, msg_send, AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message,
};
use objc2_app_kit::{
    NSApplication, NSCursor, NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSEvent,
    NSEventModifierFlags, NSEventPhase, NSMenu, NSMenuItem, NSPasteboardTypeFileURL, NSScreen,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowStyleMask,
};
use objc2_av_foundation::{
    AVLayerVideoGravityResizeAspect, AVMediaTypeVideo, AVPlayer, AVPlayerActionAtItemEnd,
    AVPlayerItem, AVPlayerItemStatus, AVPlayerLayer,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_core_media::CMTime;
use objc2_foundation::{NSArray, NSObjectProtocol, NSString, NSTimer, NSURL};
use objc2_quartz_core::{
    kCAFilterLinear, kCAFilterNearest, kCAFilterTrilinear, kCAGravityResize, CALayer,
    CATransaction, CATransform3D,
};

use crate::core::formats::{format_duration, format_file_size, media_kind, MediaKind};
use crate::core::gallery::Gallery;
use crate::core::viewport::{compute_initial_window_size, Viewport};
use crate::decode::cache::ImageLoader;
use crate::decode::image_io::DecodedImage;
use crate::ui::hud::HudOverlay;
use crate::ui::{
    copy_image_to_pasteboard, copy_path_to_pasteboard, nsurl_to_path, open_image_panel,
    open_with_default_app, path_to_nsurl, reveal_in_finder, trash_file,
};

const PREFETCH_RADIUS: usize = 2;

enum PresentedMedia {
    Empty,
    Image(Arc<DecodedImage>),
    Video(PathBuf),
    DecodeError(PathBuf),
}

impl PresentedMedia {
    fn image(&self) -> Option<&Arc<DecodedImage>> {
        match self {
            Self::Image(image) => Some(image),
            _ => None,
        }
    }

    fn is_video(&self) -> bool {
        matches!(self, Self::Video(_))
    }

    fn is_decode_error(&self) -> bool {
        matches!(self, Self::DecodeError(_))
    }

    /// An old image may stay on screen while the next selection decodes.
    /// A file command is available only when the canvas identifies the selected file.
    fn file_for_action(&self, selected: &Path) -> Option<&Path> {
        let presented = match self {
            Self::Empty => return None,
            Self::Image(image) => image.path.as_path(),
            Self::Video(path) | Self::DecodeError(path) => path.as_path(),
        };
        (presented == selected).then_some(presented)
    }
}

pub struct CanvasState {
    gallery: Option<Gallery>,
    viewport: Viewport,
    presented: PresentedMedia,
    loader: Arc<ImageLoader>,
    requester_id: u64,
    cascade_index: usize,

    animation_frame: usize,
    animation_timer: Option<Retained<NSTimer>>,

    // Native AVFoundation video state
    video_player: Option<Retained<AVPlayer>>,
    video_layer: Option<Retained<AVPlayerLayer>>,
    video_file_size: u64,
    video_is_muted: bool,
    video_first_frame_primed: bool,
    video_progress_timer: Option<Retained<NSTimer>>,

    hud: Option<HudOverlay>,
    info_pinned: bool,
    mouse_in_view: bool,
    last_mouse_loc: CGPoint,
    hud_hide_timer: Option<Retained<NSTimer>>,
    toast_hide_timer: Option<Retained<NSTimer>>,

    is_panning: bool,
    drag_start_point: CGPoint,
    drag_start_pan: (f64, f64),
    needs_window_fit: bool,
    last_window_title: String,
    last_represented_path: Option<PathBuf>,
}

impl CanvasState {
    fn has_media(&self) -> bool {
        !matches!(self.presented, PresentedMedia::Empty)
    }

    fn selected_path(&self) -> Option<&Path> {
        self.gallery.as_ref()?.current_path().map(PathBuf::as_path)
    }
}

pub struct CanvasIvars {
    image_host_view: Retained<NSView>,
    image_layer: Retained<CALayer>,
    video_host_view: Retained<NSView>,
    video_root_layer: Retained<CALayer>,
    state: RefCell<CanvasState>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CanvasIvars]
    pub struct VeloCanvasView;

    unsafe impl NSObjectProtocol for VeloCanvasView {}

    unsafe impl NSDraggingDestination for VeloCanvasView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if extract_dropped_path(sender).is_some() {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            if let Some(path) = extract_dropped_path(sender) {
                self.open_path(&path);
                true
            } else {
                false
            }
        }
    }

    impl VeloCanvasView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, new_size: CGSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: new_size] };
            let bounds = self.bounds();
            self.ivars().image_host_view.setFrame(bounds);
            self.ivars().video_host_view.setFrame(bounds);
            {
                let mut st = self.ivars().state.borrow_mut();
                let bs = self.backing_scale();
                st.viewport.clamp_pan(bounds.size.width, bounds.size.height, bs);
                if let Some(ref hud) = st.hud {
                    hud.layout(bounds);
                }
            }
            self.sync_layer_geometry();
            self.refresh_hud_info();
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.sync_layer_geometry();
            self.refresh_hud_info();
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let mods = event.modifierFlags();
            let cmd = mods.contains(NSEventModifierFlags::Command);
            let shift = mods.contains(NSEventModifierFlags::Shift);
            let key_code = event.keyCode();
            let is_video = self.ivars().state.borrow().presented.is_video();

            // Key codes (macOS virtual keys, layout-independent)
            match key_code {
                124 => {
                    // Right Arrow: seek +5s while video is actively playing; otherwise next file.
                    // Cmd + Right Arrow always forces switching to the next file.
                    if !cmd && self.is_video_playing() {
                        self.seek_video_by(5.0);
                    } else {
                        self.next_image();
                    }
                    return;
                }
                123 => {
                    // Left Arrow: seek -5s while video is actively playing; otherwise previous file.
                    // Cmd + Left Arrow always forces switching to the previous file.
                    if !cmd && self.is_video_playing() {
                        self.seek_video_by(-5.0);
                    } else {
                        self.prev_image();
                    }
                    return;
                }
                121 => {
                    // Page Down -> always next file
                    self.next_image();
                    return;
                }
                116 => {
                    // Page Up -> always previous file
                    self.prev_image();
                    return;
                }
                115 => {
                    // Home
                    self.first_image();
                    return;
                }
                119 => {
                    // End
                    self.last_image();
                    return;
                }
                126 if !is_video => {
                    // Up Arrow
                    self.zoom_step(1.25, None);
                    return;
                }
                125 if !is_video => {
                    // Down Arrow
                    self.zoom_step(1.0 / 1.25, None);
                    return;
                }
                49 => {
                    // Space -> Play/Pause for video, Fit to window for photo
                    if is_video {
                        self.toggle_play_pause();
                    } else {
                        self.reset_fit();
                    }
                    return;
                }
                51 | 117 => {
                    // Backspace / Forward Delete -> Move to Trash
                    self.trash_current();
                    return;
                }
                53 => {
                    // Escape -> Exit fullscreen or close cleanly
                    self.handle_escape();
                    return;
                }
                36 if cmd => {
                    // Cmd+Return -> Reveal in Finder
                    self.reveal_current_in_finder();
                    return;
                }
                _ => {}
            }

            if let Some(chars) = event.charactersIgnoringModifiers() {
                let s = chars.to_string().to_lowercase();
                match s.as_str() {
                    "o" if cmd => self.open_file_dialog(),
                    "c" if cmd && shift => self.copy_current_path(),
                    "c" if cmd && !is_video => self.copy_current_image(),
                    "c" if cmd && is_video => self.copy_current_path(),
                    "r" if cmd => self.reveal_current_in_finder(),
                    "d" | "j" if !cmd => self.next_image(),
                    "a" | "k" if !cmd => self.prev_image(),
                    "+" | "=" if !is_video => self.zoom_step(1.25, None),
                    "-" | "_" if !is_video => self.zoom_step(1.0 / 1.25, None),
                    "0" if !is_video => self.reset_fit(),
                    "1" if !is_video => self.zoom_actual_size(None),
                    "r" if !cmd && !is_video => {
                        if shift {
                            self.rotate_ccw();
                        } else {
                            self.rotate_cw();
                        }
                    }
                    "l" if !cmd && !is_video => self.rotate_ccw(),
                    "m" if !cmd && is_video => self.toggle_mute(),
                    "f" if !cmd => self.toggle_fullscreen(),
                    "i" if !cmd => self.toggle_info_pin(),
                    _ => {
                        let _: () = unsafe { msg_send![super(self), keyDown: event] };
                    }
                }
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if self.ivars().state.borrow().presented.is_video() {
                return;
            }
            let bounds = self.bounds();
            let bs = self.backing_scale();
            let mods = event.modifierFlags();

            // Require holding Control + scroll to zoom (prevents accidental scroll zooming).
            if mods.contains(NSEventModifierFlags::Control) {
                // Ignore post-release trackpad/Magic Mouse inertia so zoom stops crisply where intended.
                if event.momentumPhase() != NSEventPhase::None {
                    return;
                }

                let raw_dy = event.scrollingDeltaY();
                if raw_dy.abs() < 0.001 {
                    return;
                }

                // Normalize direction: rolling wheel forward / pushing fingers up zooms IN;
                // rolling wheel back / pulling fingers down zooms OUT, regardless of Natural Scrolling.
                let dy = if event.isDirectionInvertedFromDevice() {
                    -raw_dy
                } else {
                    raw_dy
                };

                let scale_factor = if event.hasPreciseScrollingDeltas() {
                    (1.008_f64).powf(dy.clamp(-60.0, 60.0))
                } else {
                    (1.14_f64).powf(dy.clamp(-6.0, 6.0))
                };
                let anchor = self.cursor_offset_from_center(event);
                self.zoom_step(scale_factor, Some(anchor));
                return;
            }

            // Without Control: only allow smooth panning when already zoomed in; do nothing in Fit mode.
            let dx = event.scrollingDeltaX();
            let dy = event.scrollingDeltaY();
            let mut changed = false;
            {
                let mut st = self.ivars().state.borrow_mut();
                if st.viewport.can_pan(bounds.size.width, bounds.size.height, bs) {
                    st.viewport
                        .pan_by(dx, -dy, bounds.size.width, bounds.size.height, bs);
                    changed = true;
                }
            }
            if changed {
                self.sync_layer_geometry();
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            if self.ivars().state.borrow().presented.is_video() {
                return;
            }
            let mag = event.magnification();
            let factor = (1.0 + mag).clamp(0.5, 2.0);
            let anchor = self.cursor_offset_from_center(event);
            self.zoom_step(factor, Some(anchor));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let is_video = self.ivars().state.borrow().presented.is_video();
            if event.clickCount() == 2 {
                if is_video {
                    self.toggle_fullscreen();
                } else {
                    let anchor = self.cursor_offset_from_center(event);
                    self.toggle_fit_or_actual(Some(anchor));
                }
                return;
            }

            if is_video {
                if let Some(win) = self.window() {
                    win.performWindowDragWithEvent(event);
                }
                return;
            }

            let bounds = self.bounds();
            let bs = self.backing_scale();
            let loc = self.convertPoint_fromView(event.locationInWindow(), None);
            let can_pan = {
                let mut st = self.ivars().state.borrow_mut();
                let can = st.viewport.can_pan(bounds.size.width, bounds.size.height, bs);
                if can {
                    st.is_panning = true;
                    st.drag_start_point = loc;
                    st.drag_start_pan = st.viewport.pan();
                } else {
                    st.is_panning = false;
                }
                can
            };

            if can_pan {
                NSCursor::closedHandCursor().push();
            } else if let Some(win) = self.window() {
                // Effortless borderless-style window drag when image fits inside viewport
                win.performWindowDragWithEvent(event);
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let loc = self.convertPoint_fromView(event.locationInWindow(), None);
            let bounds = self.bounds();
            let bs = self.backing_scale();
            let panned = {
                let mut st = self.ivars().state.borrow_mut();
                if !st.is_panning {
                    false
                } else {
                    let dx = loc.x - st.drag_start_point.x;
                    let dy = loc.y - st.drag_start_point.y;
                    let (start_x, start_y) = st.drag_start_pan;
                    let cur = st.viewport.pan();
                    st.viewport.pan_by(
                        (start_x + dx) - cur.0,
                        (start_y + dy) - cur.1,
                        bounds.size.width,
                        bounds.size.height,
                        bs,
                    );
                    true
                }
            };
            if panned {
                self.sync_layer_geometry();
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            let was_panning = {
                let mut st = self.ivars().state.borrow_mut();
                let prev = st.is_panning;
                st.is_panning = false;
                prev
            };
            if was_panning {
                NSCursor::closedHandCursor().pop();
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let loc = self.convertPoint_fromView(event.locationInWindow(), None);
            {
                let mut st = self.ivars().state.borrow_mut();
                st.mouse_in_view = true;
                st.last_mouse_loc = loc;
            }
            self.update_hud_for_mouse(loc, true);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            let loc = self.convertPoint_fromView(event.locationInWindow(), None);
            {
                let mut st = self.ivars().state.borrow_mut();
                st.mouse_in_view = true;
                st.last_mouse_loc = loc;
            }
            self.update_hud_for_mouse(loc, true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            {
                let mut st = self.ivars().state.borrow_mut();
                st.mouse_in_view = false;
                if let Some(t) = st.hud_hide_timer.take() {
                    t.invalidate();
                }
                let pinned = st.info_pinned && st.has_media();
                let is_video = st.presented.is_video();
                if let Some(ref hud) = st.hud {
                    hud.set_chrome_visibility(pinned, false, false, false, is_video);
                }
            }
        }

        #[unsafe(method(menuForEvent:))]
        fn menu_for_event(&self, _event: &NSEvent) -> *mut NSMenu {
            let mtm = MainThreadMarker::from(self);
            let (has_media, is_video, is_error) = {
                let st = self.ivars().state.borrow();
                (
                    st.has_media(),
                    st.presented.is_video(),
                    st.presented.is_decode_error(),
                )
            };
            let menu = NSMenu::new(mtm);

            if has_media {
                if is_error {
                    add_menu_item(&menu, "复制文件路径", self, objc2::sel!(veloCopyPath:), mtm);
                    add_menu_item(&menu, "在访达中显示", self, objc2::sel!(veloRevealInFinder:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, "移到废纸篓 (Delete)", self, objc2::sel!(veloTrashCurrent:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                } else if is_video {
                    add_menu_item(&menu, "播放 / 暂停 (Space)", self, objc2::sel!(veloTogglePlayPause:), mtm);
                    add_menu_item(&menu, "静音 / 取消静音 (M)", self, objc2::sel!(veloToggleMute:), mtm);
                    add_menu_item(&menu, "用系统默认播放器打开", self, objc2::sel!(veloOpenExternal:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, "复制文件路径", self, objc2::sel!(veloCopyPath:), mtm);
                    add_menu_item(&menu, "在访达中显示", self, objc2::sel!(veloRevealInFinder:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, "移到废纸篓 (Delete)", self, objc2::sel!(veloTrashCurrent:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                } else {
                    add_menu_item(&menu, "复制图片", self, objc2::sel!(veloCopyImage:), mtm);
                    add_menu_item(&menu, "复制文件路径", self, objc2::sel!(veloCopyPath:), mtm);
                    add_menu_item(&menu, "在访达中显示", self, objc2::sel!(veloRevealInFinder:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, "适应窗口 (0)", self, objc2::sel!(veloResetFit:), mtm);
                    add_menu_item(&menu, "实际大小 100% (1)", self, objc2::sel!(veloActualSize:), mtm);
                    add_menu_item(&menu, "顺时针旋转 90° (R)", self, objc2::sel!(veloRotateCW:), mtm);
                    add_menu_item(&menu, "逆时针旋转 90° (⇧R)", self, objc2::sel!(veloRotateCCW:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, "移到废纸篓 (Delete)", self, objc2::sel!(veloTrashCurrent:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                }
            }
            add_menu_item(&menu, "打开文件或文件夹… (⌘O)", self, objc2::sel!(veloOpenDialog:), mtm);
            Retained::autorelease_return(menu)
        }

        // Objective-C action selectors for HUD buttons & menu items
        #[unsafe(method(veloPrevImage:))]
        fn act_prev(&self, _sender: Option<&AnyObject>) {
            self.prev_image();
        }

        #[unsafe(method(veloNextImage:))]
        fn act_next(&self, _sender: Option<&AnyObject>) {
            self.next_image();
        }

        #[unsafe(method(veloZoomIn:))]
        fn act_zoom_in(&self, _sender: Option<&AnyObject>) {
            self.zoom_step(1.25, None);
        }

        #[unsafe(method(veloZoomOut:))]
        fn act_zoom_out(&self, _sender: Option<&AnyObject>) {
            self.zoom_step(1.0 / 1.25, None);
        }

        #[unsafe(method(veloResetFit:))]
        fn act_reset_fit(&self, _sender: Option<&AnyObject>) {
            self.reset_fit();
        }

        #[unsafe(method(veloActualSize:))]
        fn act_actual_size(&self, _sender: Option<&AnyObject>) {
            self.zoom_actual_size(None);
        }

        #[unsafe(method(veloToggleFitActual:))]
        fn act_toggle_fit_actual(&self, _sender: Option<&AnyObject>) {
            self.toggle_fit_or_actual(None);
        }

        #[unsafe(method(veloRotateCW:))]
        fn act_rotate_cw(&self, _sender: Option<&AnyObject>) {
            self.rotate_cw();
        }

        #[unsafe(method(veloRotateCCW:))]
        fn act_rotate_ccw(&self, _sender: Option<&AnyObject>) {
            self.rotate_ccw();
        }

        #[unsafe(method(veloTogglePlayPause:))]
        fn act_toggle_play_pause(&self, _sender: Option<&AnyObject>) {
            self.toggle_play_pause();
        }

        #[unsafe(method(veloToggleMute:))]
        fn act_toggle_mute(&self, _sender: Option<&AnyObject>) {
            self.toggle_mute();
        }

        #[unsafe(method(veloSeekVideo:))]
        fn act_seek_video(&self, _sender: Option<&AnyObject>) {
            self.seek_video_from_slider();
        }

        #[unsafe(method(veloRevealInFinder:))]
        fn act_reveal(&self, _sender: Option<&AnyObject>) {
            self.reveal_current_in_finder();
        }

        #[unsafe(method(veloOpenExternal:))]
        fn act_open_external(&self, _sender: Option<&AnyObject>) {
            self.open_current_externally();
        }

        #[unsafe(method(veloTrashCurrent:))]
        fn act_trash(&self, _sender: Option<&AnyObject>) {
            self.trash_current();
        }

        #[unsafe(method(veloCopyImage:))]
        fn act_copy_image(&self, _sender: Option<&AnyObject>) {
            self.copy_current_image();
        }

        #[unsafe(method(veloCopyPath:))]
        fn act_copy_path(&self, _sender: Option<&AnyObject>) {
            self.copy_current_path();
        }

        #[unsafe(method(veloOpenDialog:))]
        fn act_open_dialog(&self, _sender: Option<&AnyObject>) {
            self.open_file_dialog();
        }

        #[unsafe(method(veloToggleFullscreen:))]
        fn act_toggle_fullscreen(&self, _sender: Option<&AnyObject>) {
            self.toggle_fullscreen();
        }

        #[unsafe(method(veloToggleInfoPin:))]
        fn act_toggle_info_pin(&self, _sender: Option<&AnyObject>) {
            self.toggle_info_pin();
        }
    }
);

impl VeloCanvasView {
    pub fn new(
        frame: CGRect,
        loader: Arc<ImageLoader>,
        cascade_index: usize,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let requester_id = loader.allocate_requester_id();
        let dark_bg = CGColor::new_generic_rgb(0.075, 0.075, 0.088, 1.0); // #131316 deep neutral obsidian

        // Dedicated pure layer-hosting NSView for GPU photo compositing
        // (Apple HIG rule: setLayer BEFORE setWantsLayer(true), never mix subviews on a layer-hosting view!)
        let image_root_layer = CALayer::layer();
        image_root_layer.setBackgroundColor(Some(&dark_bg));
        image_root_layer.setMasksToBounds(true);

        let image_layer = CALayer::layer();
        unsafe {
            image_layer.setContentsGravity(kCAGravityResize);
            image_layer.setMinificationFilter(kCAFilterTrilinear);
            image_layer.setMagnificationFilter(kCAFilterLinear);
        }
        image_layer.setAllowsEdgeAntialiasing(true);
        image_root_layer.addSublayer(&image_layer);

        let image_host_view = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, frame.size),
        );
        image_host_view.setLayer(Some(&image_root_layer));
        image_host_view.setWantsLayer(true);

        // Dedicated pure layer-hosting NSView for AVPlayerLayer (fresh AVPlayerLayer attached per video!)
        let video_root_layer = CALayer::layer();
        video_root_layer.setBackgroundColor(Some(&dark_bg));
        video_root_layer.setMasksToBounds(true);

        let video_host_view = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, frame.size),
        );
        video_host_view.setLayer(Some(&video_root_layer));
        video_host_view.setWantsLayer(true);
        video_host_view.setHidden(true);

        let this = mtm.alloc::<Self>().set_ivars(CanvasIvars {
            image_host_view: image_host_view.retain(),
            image_layer,
            video_host_view: video_host_view.retain(),
            video_root_layer,
            state: RefCell::new(CanvasState {
                gallery: None,
                viewport: Viewport::default(),
                presented: PresentedMedia::Empty,
                loader,
                requester_id,
                cascade_index,
                animation_frame: 0,
                animation_timer: None,
                video_player: None,
                video_layer: None,
                video_file_size: 0,
                video_is_muted: false, // Default: audio ON
                video_first_frame_primed: false,
                video_progress_timer: None,
                hud: None,
                info_pinned: false,
                mouse_in_view: false,
                last_mouse_loc: CGPoint::ZERO,
                hud_hide_timer: None,
                toast_hide_timer: None,
                is_panning: false,
                drag_start_point: CGPoint::ZERO,
                drag_start_pan: (0.0, 0.0),
                needs_window_fit: true,
                last_window_title: String::new(),
                last_represented_path: None,
            }),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        // Standard layer-backed root container view holding media host views behind HUD overlays
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setBackgroundColor(Some(&dark_bg));
        }
        view.addSubview(&view.ivars().image_host_view);
        view.addSubview(&view.ivars().video_host_view);

        // Attach frosted-glass HUD overlay on top of media host views
        let target: &AnyObject = &view;
        let hud = HudOverlay::new(&view, target, mtm);
        hud.layout(view.bounds());
        view.ivars().state.borrow_mut().hud = Some(hud);

        // Enable continuous mouse tracking for auto-hiding HUD & edge hover arrows
        let tracking_opts = NSTrackingAreaOptions::InVisibleRect
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited;
        let tracking = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::ZERO,
                tracking_opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&tracking);

        // Accept drag & drop of image/video files or folders directly onto the canvas
        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        view.registerForDraggedTypes(&types);

        view
    }

    pub fn current_file_path(&self) -> Option<PathBuf> {
        self.ivars().state.borrow().selected_path().map(Path::to_path_buf)
    }

    fn file_action_path(&self) -> Option<PathBuf> {
        let st = self.ivars().state.borrow();
        let path = st
            .presented
            .file_for_action(st.selected_path()?)
            .map(Path::to_path_buf);
        drop(st);
        if path.is_none() {
            self.show_toast("正在载入，请稍候");
        }
        path
    }

    pub fn is_empty(&self) -> bool {
        let st = self.ivars().state.borrow();
        st.gallery.is_none() && !st.has_media()
    }

    /// Immediately stops timers, video playback, and releases GPU/cache references when closing a window.
    pub fn cleanup_for_close(&self) {
        self.stop_animation_timer();
        self.stop_video_player();
        let (hud_timer, toast_timer, loader, req_id) = {
            let mut st = self.ivars().state.borrow_mut();
            st.presented = PresentedMedia::Empty;
            st.gallery = None;
            st.viewport = Viewport::default();
            (
                st.hud_hide_timer.take(),
                st.toast_hide_timer.take(),
                Arc::clone(&st.loader),
                st.requester_id,
            )
        };
        if let Some(t) = hud_timer {
            t.invalidate();
        }
        if let Some(t) = toast_timer {
            t.invalidate();
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe {
            self.ivars().image_layer.setContents(None);
        }
        CATransaction::commit();
        loader.unregister_requester(req_id);
    }

    pub fn open_path(&self, path: &Path) {
        self.open_path_with_prefetch(path, true);
    }

    pub fn open_path_with_prefetch(&self, path: &Path, should_prefetch: bool) {
        self.open_gallery_with_prefetch(Gallery::open_path(path), should_prefetch);
    }

    pub(super) fn open_gallery_with_prefetch(
        &self,
        gallery: std::io::Result<Option<Gallery>>,
        should_prefetch: bool,
    ) {
        match gallery {
            Ok(Some(gallery)) => {
                let first_path = gallery.current_path().cloned();
                {
                    let mut st = self.ivars().state.borrow_mut();
                    if !st.has_media() {
                        st.needs_window_fit = true;
                    }
                    st.gallery = Some(gallery);
                    if let Some(ref hud) = st.hud {
                        hud.set_empty_state(false, None);
                    }
                }
                if let Some(p) = first_path {
                    self.load_path_with_prefetch(&p, should_prefetch);
                }
            }
            Ok(None) => {
                self.clear_media(Some("该目录中没有可显示的图片或视频"));
            }
            Err(err) => {
                self.show_toast(&format!("无法打开: {err}"));
            }
        }
    }

    pub fn open_file_dialog(&self) {
        let mtm = MainThreadMarker::from(self);
        if let Some(path) = open_image_panel(mtm) {
            self.open_path(&path);
        }
    }

    pub fn next_image(&self) {
        let next = {
            let mut st = self.ivars().state.borrow_mut();
            st.gallery.as_mut().and_then(|g| g.next().cloned())
        };
        if let Some(path) = next {
            self.load_path(&path);
        }
    }

    pub fn prev_image(&self) {
        let prev = {
            let mut st = self.ivars().state.borrow_mut();
            st.gallery.as_mut().and_then(|g| g.prev().cloned())
        };
        if let Some(path) = prev {
            self.load_path(&path);
        }
    }

    pub fn first_image(&self) {
        let first = {
            let mut st = self.ivars().state.borrow_mut();
            st.gallery.as_mut().and_then(|g| g.first().cloned())
        };
        if let Some(path) = first {
            self.load_path(&path);
        }
    }

    pub fn last_image(&self) {
        let last = {
            let mut st = self.ivars().state.borrow_mut();
            st.gallery.as_mut().and_then(|g| g.last().cloned())
        };
        if let Some(path) = last {
            self.load_path(&path);
        }
    }

    pub fn zoom_step(&self, factor: f64, anchor: Option<(f64, f64)>) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .zoom_by(factor, bounds.size.width, bounds.size.height, bs, anchor);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();
    }

    pub fn reset_fit(&self) {
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport.set_fit();
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();
    }

    pub fn zoom_actual_size(&self, anchor: Option<(f64, f64)>) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .set_actual_size(bounds.size.width, bounds.size.height, bs, anchor);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();
    }

    pub fn toggle_fit_or_actual(&self, anchor: Option<(f64, f64)>) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .toggle_fit_or_actual(bounds.size.width, bounds.size.height, bs, anchor);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();
    }

    pub fn rotate_cw(&self) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .rotate_cw(bounds.size.width, bounds.size.height, bs);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
    }

    pub fn rotate_ccw(&self) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .rotate_ccw(bounds.size.width, bounds.size.height, bs);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
    }

    pub fn toggle_play_pause(&self) {
        let player = self
            .ivars()
            .state
            .borrow()
            .video_player
            .as_ref()
            .map(|p| p.retain());
        let Some(player) = player else {
            return;
        };

        let started_playing = unsafe {
            if player.rate() > 0.001 {
                player.pause();
                false
            } else {
                // If playback stopped at the end, seamlessly restart from 00:00
                let cur = player.currentTime().seconds();
                let dur = player
                    .currentItem()
                    .map(|item| item.duration().seconds())
                    .unwrap_or(0.0);
                if dur.is_finite() && dur > 0.0 && cur.is_finite() && cur >= (dur - 0.15).max(0.0) {
                    player.seekToTime(CMTime::with_seconds(0.0, 600));
                }
                player.play();
                true
            }
        };
        if started_playing {
            self.start_video_progress_timer();
        } else {
            self.stop_video_progress_timer();
        }
        self.tick_video_progress();
    }

    pub fn toggle_mute(&self) {
        let (muted, player) = {
            let mut st = self.ivars().state.borrow_mut();
            if !st.presented.is_video() {
                return;
            }
            st.video_is_muted = !st.video_is_muted;
            (
                st.video_is_muted,
                st.video_player.as_ref().map(|p| p.retain()),
            )
        };
        if let Some(player) = player {
            unsafe { player.setMuted(muted) };
        }
        self.show_toast(if muted { "已静音 (M)" } else { "已取消静音 (M)" });
        self.tick_video_progress();
    }

    pub fn seek_video_from_slider(&self) {
        let (target_secs, player) = {
            let st = self.ivars().state.borrow();
            let secs = st
                .hud
                .as_ref()
                .map(|h| h.video_slider.doubleValue())
                .unwrap_or(0.0);
            (secs, st.video_player.as_ref().map(|p| p.retain()))
        };
        if let Some(player) = player {
            unsafe {
                player.seekToTime(CMTime::with_seconds(target_secs.max(0.0), 600));
            }
            self.tick_video_progress();
        }
    }

    fn is_video_playing(&self) -> bool {
        let st = self.ivars().state.borrow();
        if !st.presented.is_video() {
            return false;
        }
        st.video_player
            .as_ref()
            .map(|p| unsafe { p.rate() > 0.001 })
            .unwrap_or(false)
    }

    pub fn seek_video_by(&self, delta_secs: f64) {
        let player = self
            .ivars()
            .state
            .borrow()
            .video_player
            .as_ref()
            .map(|p| p.retain());
        let Some(player) = player else {
            return;
        };

        let target = unsafe {
            let cur = player.currentTime().seconds();
            let cur_clean = if cur.is_finite() && cur > 0.0 { cur } else { 0.0 };
            let dur = player
                .currentItem()
                .map(|item| item.duration().seconds())
                .unwrap_or(0.0);
            let raw_target = (cur_clean + delta_secs).max(0.0);
            let clamped = if dur.is_finite() && dur > 0.0 {
                raw_target.min(dur)
            } else {
                raw_target
            };
            player.seekToTime(CMTime::with_seconds(clamped, 600));
            clamped
        };

        self.tick_video_progress();
        self.flash_top_pill();
        let label = if delta_secs >= 0.0 {
            format!("+{}s  {}", delta_secs.round() as i32, format_duration(target))
        } else {
            format!("{}s  {}", delta_secs.round() as i32, format_duration(target))
        };
        self.show_toast(&label);
    }

    pub fn trash_current(&self) {
        let Some(path) = self.file_action_path() else {
            return;
        };

        // Release the video's file handle for the move and reopen it if the move fails.
        let was_video = self.ivars().state.borrow().presented.is_video();
        if was_video {
            self.stop_video_player();
        }

        match trash_file(&path) {
            Ok(()) => {
                let next_path = {
                    let mut st = self.ivars().state.borrow_mut();
                    st.loader.invalidate(&path);
                    st.gallery
                        .as_mut()
                        .and_then(|g| g.remove_current().cloned())
                };
                self.show_toast("已移到废纸篓");
                if let Some(next) = next_path {
                    self.load_path(&next);
                } else {
                    self.clear_media(Some("文件夹已无剩余图片或视频"));
                }
            }
            Err(err) => {
                if was_video {
                    self.load_video(&path);
                }
                self.show_toast(&format!("移到废纸篓失败: {err}"));
            }
        }
    }

    pub fn reveal_current_in_finder(&self) {
        if let Some(path) = self.file_action_path() {
            reveal_in_finder(&path);
        }
    }

    pub fn open_current_externally(&self) {
        if let Some(path) = self.file_action_path() {
            if self.ivars().state.borrow().presented.is_video()
                && let Some(player) = self.ivars().state.borrow().video_player.as_ref()
            {
                unsafe { player.pause() };
            }
            open_with_default_app(&path);
        }
    }

    pub fn copy_current_image(&self) {
        if let Some(path) = self.file_action_path() {
            if copy_image_to_pasteboard(&path) {
                self.show_toast("已复制图片");
            } else {
                self.show_toast("复制图片失败");
            }
        }
    }

    pub fn copy_current_path(&self) {
        if let Some(path) = self.file_action_path()
            && copy_path_to_pasteboard(&path)
        {
            self.show_toast("已复制文件路径");
        }
    }

    pub fn toggle_fullscreen(&self) {
        if let Some(win) = self.window() {
            win.toggleFullScreen(None);
        }
    }

    pub fn toggle_info_pin(&self) {
        let loc = {
            let mut st = self.ivars().state.borrow_mut();
            st.info_pinned = !st.info_pinned;
            st.last_mouse_loc
        };
        let pinned = self.ivars().state.borrow().info_pinned;
        self.show_toast(if pinned {
            "已固定信息栏 (I)"
        } else {
            "信息栏自动隐藏 (I)"
        });
        self.update_hud_for_mouse(loc, false);
    }

    fn handle_escape(&self) {
        if let Some(win) = self.window() {
            if win.styleMask().contains(NSWindowStyleMask::FullScreen) {
                win.toggleFullScreen(None);
                return;
            }
            self.stop_video_player();
            win.close();
        } else {
            self.stop_video_player();
            let mtm = MainThreadMarker::from(self);
            NSApplication::sharedApplication(mtm).terminate(None);
        }
    }

    fn load_path(&self, path: &Path) {
        self.load_path_with_prefetch(path, true);
    }

    fn load_path_with_prefetch(&self, path: &Path, should_prefetch: bool) {
        if media_kind(path) == Some(MediaKind::Video) {
            self.load_video(path);
            return;
        }

        // Immediately stop any active video so audio never leaks into the next photo,
        // and dismiss any previous DecodeError card so stale error text never lingers while loading.
        if self.ivars().state.borrow().presented.is_video() {
            self.stop_video_player();
        } else {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_decode_error() {
                st.presented = PresentedMedia::Empty;
                if let Some(ref hud) = st.hud {
                    hud.set_empty_state(false, None);
                }
            }
        }

        let mtm = MainThreadMarker::from(self);
        let prefetch = if should_prefetch {
            let st = self.ivars().state.borrow();
            st.gallery
                .as_ref()
                .map(|g| g.prefetch_paths(PREFETCH_RADIUS))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let bound_view = MainThreadBound::new(self.retain(), mtm);
        let cached = {
            let st = self.ivars().state.borrow();
            st.loader.request_current(
                st.requester_id,
                path.to_path_buf(),
                prefetch,
                move |loaded_path, result| {
                    // Already guaranteed to execute on DispatchQueue::main()
                    let mtm = unsafe { MainThreadMarker::new_unchecked() };
                    let view = bound_view.get(mtm);
                    view.finish_image_load(&loaded_path, result);
                },
            )
        };

        if let Some(img) = cached {
            self.finish_image_load(path, Ok(img));
        } else {
            // Update info bar immediately while worker decodes (keep previous image on screen -> zero white flash!)
            self.refresh_hud_info();
        }
    }

    fn finish_image_load(&self, path: &Path, result: Result<Arc<DecodedImage>, String>) {
        if self.ivars().state.borrow().selected_path() != Some(path) {
            return;
        }
        match result {
            Ok(image) => self.apply_decoded_image(image),
            Err(err) => {
                self.stop_animation_timer();
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                unsafe { self.ivars().image_layer.setContents(None) };
                CATransaction::commit();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let mut st = self.ivars().state.borrow_mut();
                st.viewport = Viewport::default();
                st.presented = PresentedMedia::DecodeError(path.to_path_buf());
                if let Some(hud) = &st.hud {
                    hud.set_media_mode(false);
                    hud.set_empty_state(true, Some(&format!("无法显示 {name}")));
                }
                drop(st);
                self.refresh_hud_info();
                self.show_toast(&format!("无法解码 {name}: {err}"));
            }
        }
    }

    fn cancel_image_requests(&self) {
        let st = self.ivars().state.borrow();
        st.loader.unregister_requester(st.requester_id);
    }

    fn load_video(&self, path: &Path) {
        self.cancel_image_requests();
        let mtm = MainThreadMarker::from(self);
        self.stop_animation_timer();
        self.stop_video_player();

        let Ok(url) = path_to_nsurl(path) else {
            self.show_toast("无法打开视频路径");
            return;
        };
        let file_size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);

        let item = unsafe { AVPlayerItem::playerItemWithURL(&url, mtm) };
        let player = unsafe { AVPlayer::playerWithPlayerItem(Some(&item), mtm) };
        let muted = self.ivars().state.borrow().video_is_muted;
        unsafe {
            player.setActionAtItemEnd(AVPlayerActionAtItemEnd::Pause);
            player.setMuted(muted);
            // Do NOT auto-play: stay cleanly paused on frame 0 until user clicks Play or presses Space.
            player.pause();
        }

        // Check whether macOS AVFoundation can decode the video track (catches unsupported .mov codecs).
        let mut unsupported_video_codec = false;
        unsafe {
            if let Some(media_video) = AVMediaTypeVideo {
                let asset = item.asset();
                #[allow(deprecated)]
                let video_tracks = asset.tracksWithMediaType(media_video);
                if !video_tracks.is_empty() {
                    let any_decodable = video_tracks
                        .iter()
                        .any(|t| t.isDecodable() || t.isPlayable());
                    if !any_decodable {
                        unsupported_video_codec = true;
                    }
                }
            }
        }

        // Create a fresh AVPlayerLayer hosted directly as video_host_view's backing layer.
        // Avoids stale IOSurface / HDR black-screen issues when reusing AVPlayerLayer on .mov files.
        let player_layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&player)) };
        let dark_bg = CGColor::new_generic_rgb(0.075, 0.075, 0.088, 1.0);
        let bs = self.backing_scale();
        unsafe {
            if let Some(gravity) = AVLayerVideoGravityResizeAspect {
                player_layer.setVideoGravity(gravity);
            }
        }
        player_layer.setBackgroundColor(Some(&dark_bg));
        player_layer.setContentsScale(bs);
        player_layer.setFrame(self.bounds());

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.ivars().image_host_view.setHidden(true);
        unsafe {
            self.ivars().image_layer.setContents(None);
        }
        self.ivars().video_host_view.setFrame(self.bounds());
        self.ivars().video_root_layer.addSublayer(&player_layer);
        self.ivars().video_host_view.setHidden(false);
        CATransaction::commit();

        {
            let mut st = self.ivars().state.borrow_mut();
            st.presented = PresentedMedia::Video(path.to_path_buf());
            st.viewport = Viewport::default();
            st.video_file_size = file_size;
            st.video_first_frame_primed = false;
            st.video_player = Some(player.retain());
            st.video_layer = Some(player_layer);
            if let Some(ref hud) = st.hud {
                hud.set_empty_state(false, None);
                hud.set_media_mode(true);
                hud.set_center_play_visible(!unsupported_video_codec);
            }
        }

        self.start_video_progress_timer();
        self.tick_video_progress();
        self.flash_top_pill();

        if unsupported_video_codec {
            self.show_toast("此视频画面编码系统暂不支持，可右键用默认播放器打开");
        }
    }

    fn stop_video_player(&self) {
        let (timer, player, layer) = {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() {
                st.presented = PresentedMedia::Empty;
                if let Some(hud) = &st.hud {
                    hud.set_media_mode(false);
                }
            }
            st.video_file_size = 0;
            st.video_first_frame_primed = false;
            (
                st.video_progress_timer.take(),
                st.video_player.take(),
                st.video_layer.take(),
            )
        };
        if let Some(t) = timer {
            t.invalidate();
        }
        if let Some(p) = player {
            unsafe {
                p.pause();
                p.replaceCurrentItemWithPlayerItem(None);
            }
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(l) = layer {
            unsafe { l.setPlayer(None) };
            l.removeFromSuperlayer();
        }
        self.ivars().video_host_view.setHidden(true);
        self.ivars().image_host_view.setHidden(false);
        CATransaction::commit();
    }

    fn stop_video_progress_timer(&self) {
        if let Some(t) = self.ivars().state.borrow_mut().video_progress_timer.take() {
            t.invalidate();
        }
    }

    fn start_video_progress_timer(&self) {
        if self.ivars().state.borrow().video_progress_timer.is_some() {
            return;
        }
        let view_ref = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            view_ref.tick_video_progress();
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.15, true, &block) };
        self.ivars().state.borrow_mut().video_progress_timer = Some(timer);
    }

    fn tick_video_progress(&self) {
        let (player, is_muted, file_size, needs_fit, needs_prime) = {
            let st = self.ivars().state.borrow();
            if !st.presented.is_video() {
                return;
            }
            (
                st.video_player.as_ref().map(|p| p.retain()),
                st.video_is_muted,
                st.video_file_size,
                st.needs_window_fit,
                !st.video_first_frame_primed,
            )
        };
        let Some(player) = player else {
            return;
        };

        let (is_playing, cur_secs, dur_secs, video_size, is_ready) = unsafe {
            let playing = player.rate() > 0.001;
            let cur = player.currentTime().seconds();
            let (dur, psize, ready) = match player.currentItem() {
                Some(item) => {
                    let d = item.duration().seconds();
                    let s = item.presentationSize();
                    let r = item.status() == AVPlayerItemStatus::ReadyToPlay;
                    (d, s, r)
                }
                None => (0.0, CGSize::ZERO, false),
            };
            (playing, cur, dur, psize, ready)
        };

        // Prime frame 0 cleanly once ReadyToPlay so paused videos immediately paint a sharp poster frame
        if needs_prime && is_ready {
            self.ivars().state.borrow_mut().video_first_frame_primed = true;
            if !is_playing {
                unsafe {
                    player.seekToTime(CMTime::with_seconds(0.0, 600));
                }
            }
        }

        // If Velo was freshly launched onto a video, fit window to the video's aspect ratio once metadata arrives
        if needs_fit && video_size.width > 1.0 && video_size.height > 1.0 {
            self.ivars().state.borrow_mut().needs_window_fit = false;
            self.fit_window_to_image(video_size.width, video_size.height);
        }

        // Once frame 0 & metadata are ready and playback is paused/ended, stop polling timer
        // completely so idle video viewing consumes 0 wakeups / 0% CPU.
        let primed_now = self.ivars().state.borrow().video_first_frame_primed;
        if primed_now && !is_playing {
            self.stop_video_progress_timer();
        }

        let cur_clean = if cur_secs.is_finite() && cur_secs > 0.0 {
            cur_secs
        } else {
            0.0
        };
        let dur_clean = if dur_secs.is_finite() && dur_secs > 0.0 {
            dur_secs
        } else {
            0.0
        };
        let time_text = format!(
            "{} / {}",
            format_duration(cur_clean),
            format_duration(dur_clean)
        );

        let bounds = self.bounds();
        let st = self.ivars().state.borrow();
        if let Some(ref hud) = st.hud {
            hud.update_video_controls(is_playing, is_muted, cur_clean, dur_clean, &time_text);
            hud.set_center_play_visible(!is_playing);
        }

        if let Some(ref gallery) = st.gallery
            && let Some(path) = gallery.current_path()
        {
            let filename = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Velo".to_string());
            let idx = gallery.current_index() + 1;
            let total = gallery.len();
            let size_str = format_file_size(file_size);
            let info = if video_size.width > 1.0 && video_size.height > 1.0 {
                format!(
                    "{filename}   |   {idx} / {total}   |   {}×{}   |   {size_str}   |   {time_text}",
                    video_size.width.round() as u32,
                    video_size.height.round() as u32
                )
            } else {
                format!("{filename}   |   {idx} / {total}   |   {size_str}   |   {time_text}")
            };
            if let Some(ref hud) = st.hud {
                hud.set_info_text(&info, "", bounds);
            }
            let desired_title = format!("{filename} ({idx}/{total})");
            let file_path = path.clone();
            drop(st);
            self.set_window_title_if_changed(&desired_title, Some(&file_path));
        }
    }

    fn apply_decoded_image(&self, img: Arc<DecodedImage>) {
        self.stop_animation_timer();

        let (should_fit_window, display_px) = {
            let mut st = self.ivars().state.borrow_mut();
            st.viewport = Viewport::new(img.raw_width as f64, img.raw_height as f64, img.exif);
            st.animation_frame = 0;
            st.presented = PresentedMedia::Image(Arc::clone(&img));
            if let Some(ref hud) = st.hud {
                hud.set_empty_state(false, None);
                hud.set_media_mode(false);
            }
            let fit_win = std::mem::take(&mut st.needs_window_fit);
            (fit_win, st.viewport.display_pixel_size())
        };

        if should_fit_window {
            self.fit_window_to_image(display_px.0, display_px.1);
        }

        // Swap CALayer contents instantaneously without CoreAnimation implicit fade/resize lag
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.ivars().image_host_view.setHidden(false);
        unsafe {
            self.ivars()
                .image_layer
                .setContents(Some(DecodedImage::cg_image_as_any_object(img.first_image())));
        }
        CATransaction::commit();

        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();

        if img.is_animated() {
            self.schedule_next_animation_frame();
        }
    }

    fn clear_media(&self, subtitle: Option<&str>) {
        self.cancel_image_requests();
        self.stop_animation_timer();
        self.stop_video_player();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe {
            self.ivars().image_layer.setContents(None);
        }
        CATransaction::commit();

        let mut st = self.ivars().state.borrow_mut();
        st.gallery = None;
        st.presented = PresentedMedia::Empty;
        st.viewport = Viewport::default();
        st.needs_window_fit = true;
        if let Some(ref hud) = st.hud {
            hud.set_empty_state(true, subtitle);
        }
        drop(st);
        self.set_window_title_if_changed("Velo", None);
    }

    fn sync_layer_geometry(&self) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        let st = self.ivars().state.borrow();

        if st.presented.is_video() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some(ref vlayer) = st.video_layer {
                vlayer.setContentsScale(bs);
                vlayer.setFrame(bounds);
            }
            CATransaction::commit();
            return;
        }

        if !st.viewport.has_image() {
            return;
        }

        let (raw_w, raw_h) = st.viewport.raw_size();
        let scale = st
            .viewport
            .current_scale(bounds.size.width, bounds.size.height, bs);
        let (pan_x, pan_y) = st.viewport.pan();
        let (exif_sx, exif_sy, exif_rot) = st.viewport.exif_orientation().transform_components();
        let user_rot = -(st.viewport.rotation_quarters() as f64) * std::f64::consts::FRAC_PI_2;
        let total_rot = exif_rot + user_rot;

        let t_exif_flip = CATransform3D::new_scale(exif_sx, exif_sy, 1.0);
        let t_rot = CATransform3D::new_rotation(total_rot, 0.0, 0.0, 1.0);
        let t_scale = CATransform3D::new_scale(scale, scale, 1.0);
        let transform = t_exif_flip.concat(t_rot).concat(t_scale);

        let layer = &self.ivars().image_layer;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.setContentsScale(bs);
        layer.setBounds(CGRect::new(
            CGPoint::ZERO,
            CGSize::new(raw_w / bs, raw_h / bs),
        ));
        layer.setPosition(CGPoint::new(
            bounds.size.width * 0.5 + pan_x,
            bounds.size.height * 0.5 + pan_y,
        ));
        layer.setTransform(transform);
        // Use razor-sharp nearest neighbor when zoomed >= 400% for pixel inspection
        unsafe {
            if scale >= 4.0 {
                layer.setMagnificationFilter(kCAFilterNearest);
            } else {
                layer.setMagnificationFilter(kCAFilterLinear);
            }
        }
        CATransaction::commit();
    }

    fn refresh_hud_info(&self) {
        if self.ivars().state.borrow().presented.is_video() {
            self.tick_video_progress();
            return;
        }

        let bounds = self.bounds();
        let bs = self.backing_scale();
        let st = self.ivars().state.borrow();
        let Some(ref gallery) = st.gallery else {
            return;
        };
        let Some(path) = gallery.current_path() else {
            return;
        };

        let filename = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Velo".to_string());
        let idx = gallery.current_index() + 1;
        let total = gallery.len();

        let presented_path = st.presented.file_for_action(path);
        let (info_text, zoom_label) = if presented_path.is_none() {
            (
                format!("{filename}   |   {idx} / {total}   |   正在载入…"),
                "…".to_string(),
            )
        } else if let Some(img) = st.presented.image() {
            let (dw, dh) = st.viewport.exif_pixel_size();
            let scale = st
                .viewport
                .current_scale(bounds.size.width, bounds.size.height, bs);
            let pct = (scale * 100.0).round() as u32;
            let size_str = format_file_size(img.file_size);
            let info = format!(
                "{filename}   |   {idx} / {total}   |   {dw}×{dh}   |   {size_str}   |   {pct}%"
            );
            (info, format!("{pct}%"))
        } else {
            (format!("{filename}   |   {idx} / {total}   |   无法显示"), "—".to_string())
        };

        if let Some(ref hud) = st.hud {
            hud.set_info_text(&info_text, &zoom_label, bounds);
        }
        let desired_title = format!("{filename} ({idx}/{total})");
        let file_path = presented_path.map(Path::to_path_buf);
        drop(st);
        self.set_window_title_if_changed(&desired_title, file_path.as_deref());
    }

    fn set_window_title_if_changed(&self, title: &str, represented_path: Option<&Path>) {
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.last_window_title == title
                && st.last_represented_path.as_deref() == represented_path
            {
                return;
            }
            st.last_window_title = title.to_string();
            st.last_represented_path = represented_path.map(Path::to_path_buf);
        }
        if let Some(win) = self.window() {
            win.setTitle(&NSString::from_str(title));
            if let Some(p) = represented_path {
                win.setRepresentedFilename(&NSString::from_str(&p.to_string_lossy()));
            } else {
                win.setRepresentedFilename(&NSString::from_str(""));
            }
        }
    }

    fn update_hud_for_mouse(&self, loc: CGPoint, reschedule_hide: bool) {
        let bounds = self.bounds();
        let should_schedule_hide = {
            let mut st = self.ivars().state.borrow_mut();
            if !st.has_media() {
                return;
            }
            if let Some(t) = st.hud_hide_timer.take() {
                t.invalidate();
            }

            let is_video = st.presented.is_video();
            let is_error = st.presented.is_decode_error();
            let near_bottom = !is_error
                && (loc.y <= 115.0
                    || st
                        .hud
                        .as_ref()
                        .is_some_and(|h| h.point_in_bottom_bar(loc, is_video)));
            let near_top = loc.y >= bounds.size.height - 80.0;
            let has_multiple = st.gallery.as_ref().is_some_and(|g| g.len() > 1);
            let near_left = has_multiple
                && loc.x <= 88.0
                && loc.y > 90.0
                && loc.y < bounds.size.height - 70.0;
            let near_right = has_multiple
                && loc.x >= bounds.size.width - 88.0
                && loc.y > 90.0
                && loc.y < bounds.size.height - 70.0;

            let top_visible = st.info_pinned || near_top || near_bottom || reschedule_hide;
            if let Some(ref hud) = st.hud {
                hud.set_chrome_visibility(top_visible, near_bottom, near_left, near_right, is_video);
            }

            // Keep HUD visible while hovering over the bottom toolbar or edge arrows
            reschedule_hide && !near_bottom && !near_left && !near_right
        };

        if should_schedule_hide {
            let view_ref = self.retain();
            let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
                let mut st = view_ref.ivars().state.borrow_mut();
                st.hud_hide_timer = None;
                let pinned = st.info_pinned && st.has_media();
                let is_video = st.presented.is_video();
                if let Some(ref hud) = st.hud {
                    hud.set_chrome_visibility(pinned, false, false, false, is_video);
                }
            });
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.6, false, &block)
            };
            self.ivars().state.borrow_mut().hud_hide_timer = Some(timer);
        }
    }

    fn flash_top_pill(&self) {
        let should_schedule = {
            let mut st = self.ivars().state.borrow_mut();
            if !st.has_media() {
                return;
            }
            if let Some(t) = st.hud_hide_timer.take() {
                t.invalidate();
            }
            let is_video = st.presented.is_video();
            let is_error = st.presented.is_decode_error();
            let near_bottom = !is_error
                && st.mouse_in_view
                && (st.last_mouse_loc.y <= 115.0
                    || st
                        .hud
                        .as_ref()
                        .is_some_and(|h| h.point_in_bottom_bar(st.last_mouse_loc, is_video)));
            if let Some(ref hud) = st.hud {
                hud.set_chrome_visibility(true, near_bottom, false, false, is_video);
            }
            !st.info_pinned && !near_bottom
        };

        if should_schedule {
            let view_ref = self.retain();
            let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
                let mut st = view_ref.ivars().state.borrow_mut();
                st.hud_hide_timer = None;
                let pinned = st.info_pinned && st.has_media();
                let is_video = st.presented.is_video();
                if let Some(ref hud) = st.hud {
                    hud.set_chrome_visibility(pinned, false, false, false, is_video);
                }
            });
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.4, false, &block)
            };
            self.ivars().state.borrow_mut().hud_hide_timer = Some(timer);
        }
    }

    fn show_toast(&self, msg: &str) {
        let bounds = self.bounds();
        {
            let mut st = self.ivars().state.borrow_mut();
            if let Some(t) = st.toast_hide_timer.take() {
                t.invalidate();
            }
            if let Some(ref hud) = st.hud {
                hud.show_toast(msg, bounds);
            }
        }
        let view_ref = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            let mut st = view_ref.ivars().state.borrow_mut();
            st.toast_hide_timer = None;
            if let Some(ref hud) = st.hud {
                hud.hide_toast();
            }
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.2, false, &block) };
        self.ivars().state.borrow_mut().toast_hide_timer = Some(timer);
    }

    fn stop_animation_timer(&self) {
        if let Some(t) = self.ivars().state.borrow_mut().animation_timer.take() {
            t.invalidate();
        }
    }

    fn schedule_next_animation_frame(&self) {
        let delay = {
            let st = self.ivars().state.borrow();
            let Some(img) = st.presented.image() else {
                return;
            };
            if !img.is_animated() {
                return;
            }
            img.frames[st.animation_frame].delay_secs
        };

        let view_ref = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            let next_cg = {
                let mut st = view_ref.ivars().state.borrow_mut();
                st.animation_timer = None;
                let Some(img) = st.presented.image().cloned() else {
                    return;
                };
                if !img.is_animated() {
                    return;
                }
                st.animation_frame = (st.animation_frame + 1) % img.frames.len();
                img
            };
            let frame_idx = view_ref.ivars().state.borrow().animation_frame;
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            unsafe {
                view_ref.ivars().image_layer.setContents(Some(
                    DecodedImage::cg_image_as_any_object(&next_cg.frames[frame_idx].image),
                ));
            }
            CATransaction::commit();
            view_ref.schedule_next_animation_frame();
        });

        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(delay, false, &block) };
        self.ivars().state.borrow_mut().animation_timer = Some(timer);
    }

    fn backing_scale(&self) -> f64 {
        self.window()
            .map(|w| w.backingScaleFactor())
            .filter(|&s| s >= 1.0)
            .unwrap_or(2.0)
    }

    fn fit_window_to_image(&self, img_px_w: f64, img_px_h: f64) {
        let Some(win) = self.window() else {
            return;
        };
        if win.styleMask().contains(NSWindowStyleMask::FullScreen) {
            return;
        }
        let mtm = MainThreadMarker::from(self);
        let Some(screen) = win.screen().or_else(|| NSScreen::mainScreen(mtm)) else {
            return;
        };
        let vf = screen.visibleFrame();
        let bs = self.backing_scale();
        let (target_w, target_h) =
            compute_initial_window_size(img_px_w, img_px_h, bs, vf.size.width, vf.size.height);
        let cascade_step = (self.ivars().state.borrow().cascade_index % 6) as f64;
        let offset = cascade_step * 28.0;
        let base_x = vf.origin.x + (vf.size.width - target_w) * 0.5;
        let base_y = vf.origin.y + (vf.size.height - target_h) * 0.5;
        let max_x = (vf.origin.x + vf.size.width - target_w).max(vf.origin.x);
        let new_x = (base_x + offset).clamp(vf.origin.x, max_x).round();
        let new_y = (base_y - offset)
            .clamp(vf.origin.y, (vf.origin.y + vf.size.height - target_h).max(vf.origin.y))
            .round();
        let frame = CGRect::new(
            CGPoint::new(new_x, new_y),
            CGSize::new(target_w, target_h),
        );
        win.setFrame_display(frame, true);
    }

    fn cursor_offset_from_center(&self, event: &NSEvent) -> (f64, f64) {
        let loc = self.convertPoint_fromView(event.locationInWindow(), None);
        let bounds = self.bounds();
        (
            loc.x - bounds.size.width * 0.5,
            loc.y - bounds.size.height * 0.5,
        )
    }
}

fn add_menu_item(
    menu: &NSMenu,
    title: &str,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) {
    let title_ns = NSString::from_str(title);
    let empty_key = NSString::from_str("");
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &title_ns,
            Some(action),
            &empty_key,
        )
    };
    unsafe { item.setTarget(Some(target)) };
    menu.addItem(&item);
}

fn extract_dropped_path(sender: &ProtocolObject<dyn NSDraggingInfo>) -> Option<PathBuf> {
    let pb = sender.draggingPasteboard();
    let url_str = unsafe { pb.stringForType(NSPasteboardTypeFileURL) }?;
    let url = NSURL::URLWithString(&url_str)?;
    nsurl_to_path(&url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::image_io::decode_image_file;

    #[test]
    fn file_actions_follow_the_presented_selection_through_media_changes() {
        let photo = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon_source.jpg");
        let video = photo.with_extension("mov");
        let broken = photo.with_extension("png");
        assert!(PresentedMedia::Empty.file_for_action(&photo).is_none());

        let image = PresentedMedia::Image(Arc::new(decode_image_file(&photo).unwrap()));
        assert_eq!(image.file_for_action(&photo), Some(photo.as_path()));
        assert!(image.file_for_action(&video).is_none());
        assert!(image.file_for_action(&broken).is_none());

        let player = PresentedMedia::Video(video.clone());
        assert_eq!(player.file_for_action(&video), Some(video.as_path()));
        assert!(player.file_for_action(&photo).is_none());

        let error = PresentedMedia::DecodeError(broken.clone());
        assert_eq!(error.file_for_action(&broken), Some(broken.as_path()));
        assert!(error.file_for_action(&photo).is_none());
    }
}
