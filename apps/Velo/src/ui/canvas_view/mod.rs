mod actions;
mod media;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_app_kit::{
    NSColor, NSCursor, NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSEvent,
    NSEventModifierFlags, NSEventPhase, NSMenu, NSMenuItem, NSPasteboardTypeFileURL,
    NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_av_foundation::{AVPlayer, AVPlayerLayer};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSArray, NSObjectProtocol, NSString, NSTimer, NSURL};
use objc2_quartz_core::{
    CALayer, CATransaction, kCAFilterLinear, kCAFilterTrilinear, kCAGravityResize,
};

use crate::core::gallery::Gallery;
use crate::core::i18n::{Lang, current_lang};
use crate::core::viewport::Viewport;
use crate::decode::cache::ImageLoader;
use crate::decode::image_io::DecodedImage;
use crate::ui::hud::HudOverlay;
use crate::ui::nsurl_to_path;
use crate::ui::prefs_store::is_dark_appearance;

pub(super) const PREFETCH_RADIUS: usize = 2;

pub(super) enum PresentedMedia {
    Empty,
    Image(Arc<DecodedImage>),
    Video(PathBuf),
    DecodeError(PathBuf),
}

impl PresentedMedia {
    pub(super) fn image(&self) -> Option<&Arc<DecodedImage>> {
        match self {
            Self::Image(image) => Some(image),
            _ => None,
        }
    }

    pub(super) fn is_video(&self) -> bool {
        matches!(self, Self::Video(_))
    }

    pub(super) fn is_decode_error(&self) -> bool {
        matches!(self, Self::DecodeError(_))
    }

    /// An old image may stay on screen while the next selection decodes.
    /// A file command is available only when the canvas identifies the selected file.
    pub(super) fn file_for_action(&self, selected: &Path) -> Option<&Path> {
        let presented = match self {
            Self::Empty => return None,
            Self::Image(image) => image.path.as_path(),
            Self::Video(path) | Self::DecodeError(path) => path.as_path(),
        };
        (presented == selected).then_some(presented)
    }
}

pub struct CanvasState {
    open_seq: u64,
    entry: Option<crate::core::gallery::PresentedEntry>,
    pub(super) gallery: Option<Gallery>,
    pub(super) viewport: Viewport,
    pub(super) presented: PresentedMedia,
    pub(super) loader: Arc<ImageLoader>,
    pub(super) requester_id: u64,
    pub(super) cascade_index: usize,

    pub(super) animation_frame: usize,
    pub(super) animation_timer: Option<Retained<NSTimer>>,

    // Native AVFoundation video state
    pub(super) video_player: Option<Retained<AVPlayer>>,
    pub(super) video_layer: Option<Retained<AVPlayerLayer>>,
    pub(super) video_file_size: u64,
    pub(super) video_is_muted: bool,
    pub(super) video_first_frame_primed: bool,
    pub(super) video_progress_timer: Option<Retained<NSTimer>>,

    pub(super) hud: Option<HudOverlay>,
    pub(super) info_pinned: bool,
    pub(super) mouse_in_view: bool,
    pub(super) last_mouse_loc: CGPoint,
    pub(super) hud_hide_timer: Option<Retained<NSTimer>>,
    pub(super) toast_hide_timer: Option<Retained<NSTimer>>,

    pub(super) is_panning: bool,
    pub(super) drag_start_point: CGPoint,
    pub(super) drag_start_pan: (f64, f64),
    pub(super) needs_window_fit: bool,
    pub(super) last_window_title: String,
    pub(super) last_represented_path: Option<PathBuf>,
}

impl CanvasState {
    pub(super) fn has_media(&self) -> bool {
        !matches!(self.presented, PresentedMedia::Empty)
    }

    pub(super) fn selected_path(&self) -> Option<&Path> {
        self.gallery.as_ref()?.current_path().map(PathBuf::as_path)
    }
}

pub struct CanvasIvars {
    pub(super) image_host_view: Retained<NSView>,
    pub(super) image_root_layer: Retained<CALayer>,
    pub(super) image_layer: Retained<CALayer>,
    pub(super) video_host_view: Retained<NSView>,
    pub(super) video_root_layer: Retained<CALayer>,
    pub(super) last_is_dark: Cell<Option<bool>>,
    pub(super) state: RefCell<CanvasState>,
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

        #[unsafe(method(viewDidMoveToWindow))]
        fn view_did_move_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            self.apply_appearance();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            self.apply_appearance();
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
                    if !cmd && self.is_video_playing() {
                        self.seek_video_by(5.0);
                    } else {
                        self.next_image();
                    }
                    return;
                }
                123 => {
                    if !cmd && self.is_video_playing() {
                        self.seek_video_by(-5.0);
                    } else {
                        self.prev_image();
                    }
                    return;
                }
                121 => {
                    self.next_image();
                    return;
                }
                116 => {
                    self.prev_image();
                    return;
                }
                115 => {
                    self.first_image();
                    return;
                }
                119 => {
                    self.last_image();
                    return;
                }
                126 if !is_video => {
                    self.zoom_step(1.25, None);
                    return;
                }
                125 if !is_video => {
                    self.zoom_step(1.0 / 1.25, None);
                    return;
                }
                49 => {
                    if is_video {
                        self.toggle_play_pause();
                    } else {
                        self.reset_fit();
                    }
                    return;
                }
                51 | 117 => {
                    self.trash_current();
                    return;
                }
                53 => {
                    self.handle_escape();
                    return;
                }
                36 if cmd => {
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

            if mods.contains(NSEventModifierFlags::Control) {
                if event.momentumPhase() != NSEventPhase::None {
                    return;
                }
                let raw_dy = event.scrollingDeltaY();
                if raw_dy.abs() < 0.001 {
                    return;
                }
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

        #[unsafe(method(menuForEvent:))]
        fn menu_for_event(&self, _event: &NSEvent) -> *mut NSMenu {
            let mtm = MainThreadMarker::from(self);
            let lang = current_lang();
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
                    add_menu_item(&menu, lang.pick("复制文件路径", "Copy File Path"), self, objc2::sel!(veloCopyPath:), mtm);
                    add_menu_item(&menu, lang.pick("在访达中显示", "Reveal in Finder"), self, objc2::sel!(veloRevealInFinder:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, lang.pick("移到废纸篓 (Delete)", "Move to Trash (Delete)"), self, objc2::sel!(veloTrashCurrent:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                } else if is_video {
                    add_menu_item(&menu, lang.pick("播放 / 暂停 (Space)", "Play / Pause (Space)"), self, objc2::sel!(veloTogglePlayPause:), mtm);
                    add_menu_item(&menu, lang.pick("静音 / 取消静音 (M)", "Mute / Unmute (M)"), self, objc2::sel!(veloToggleMute:), mtm);
                    add_menu_item(&menu, lang.pick("用系统默认播放器打开", "Open with Default App"), self, objc2::sel!(veloOpenExternal:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, lang.pick("复制文件路径", "Copy File Path"), self, objc2::sel!(veloCopyPath:), mtm);
                    add_menu_item(&menu, lang.pick("在访达中显示", "Reveal in Finder"), self, objc2::sel!(veloRevealInFinder:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, lang.pick("移到废纸篓 (Delete)", "Move to Trash (Delete)"), self, objc2::sel!(veloTrashCurrent:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                } else {
                    add_menu_item(&menu, lang.pick("复制图片", "Copy Image"), self, objc2::sel!(veloCopyImage:), mtm);
                    add_menu_item(&menu, lang.pick("复制文件路径", "Copy File Path"), self, objc2::sel!(veloCopyPath:), mtm);
                    add_menu_item(&menu, lang.pick("在访达中显示", "Reveal in Finder"), self, objc2::sel!(veloRevealInFinder:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, lang.pick("适应窗口 (0)", "Fit to Window (0)"), self, objc2::sel!(veloResetFit:), mtm);
                    add_menu_item(&menu, lang.pick("实际大小 100% (1)", "Actual Size 100% (1)"), self, objc2::sel!(veloActualSize:), mtm);
                    add_menu_item(&menu, lang.pick("顺时针旋转 90° (R)", "Rotate Right 90° (R)"), self, objc2::sel!(veloRotateCW:), mtm);
                    add_menu_item(&menu, lang.pick("逆时针旋转 90° (⇧R)", "Rotate Left 90° (⇧R)"), self, objc2::sel!(veloRotateCCW:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    add_menu_item(&menu, lang.pick("移到废纸篓 (Delete)", "Move to Trash (Delete)"), self, objc2::sel!(veloTrashCurrent:), mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                }
            }
            add_menu_item(
                &menu,
                lang.pick("打开文件或文件夹… (⌘O)", "Open File or Folder… (⌘O)"),
                self,
                objc2::sel!(veloOpenDialog:),
                mtm,
            );
            Retained::autorelease_return(menu)
        }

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

pub(super) fn canvas_cg_bg(is_dark: bool) -> objc2_core_foundation::CFRetained<CGColor> {
    if is_dark {
        CGColor::new_generic_rgb(0.075, 0.075, 0.088, 1.0) // #131316 obsidian
    } else {
        CGColor::new_generic_rgb(0.949, 0.949, 0.961, 1.0) // #F2F2F5 warm Apple gallery light
    }
}

pub fn canvas_ns_bg(is_dark: bool) -> Retained<NSColor> {
    if is_dark {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.075, 0.075, 0.088, 1.0)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.949, 0.949, 0.961, 1.0)
    }
}

impl VeloCanvasView {
    pub fn new(
        frame: CGRect,
        loader: Arc<ImageLoader>,
        cascade_index: usize,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let requester_id = loader.allocate_requester_id();
        let initial_dark = true;
        let bg = canvas_cg_bg(initial_dark);

        // Dedicated pure layer-hosting NSView for GPU photo compositing
        // (Apple HIG rule: setLayer BEFORE setWantsLayer(true), never mix subviews on a layer-hosting view!)
        let image_root_layer = CALayer::layer();
        image_root_layer.setBackgroundColor(Some(&bg));
        image_root_layer.setMasksToBounds(true);

        let image_layer = CALayer::layer();
        unsafe {
            image_layer.setContentsGravity(kCAGravityResize);
            image_layer.setMinificationFilter(kCAFilterTrilinear);
            image_layer.setMagnificationFilter(kCAFilterLinear);
        }
        image_layer.setAllowsEdgeAntialiasing(true);
        image_root_layer.addSublayer(&image_layer);

        let image_host_view =
            NSView::initWithFrame(NSView::alloc(mtm), CGRect::new(CGPoint::ZERO, frame.size));
        image_host_view.setLayer(Some(&image_root_layer));
        image_host_view.setWantsLayer(true);

        // Dedicated pure layer-hosting NSView for AVPlayerLayer (fresh AVPlayerLayer attached per video!)
        let video_root_layer = CALayer::layer();
        video_root_layer.setBackgroundColor(Some(&bg));
        video_root_layer.setMasksToBounds(true);

        let video_host_view =
            NSView::initWithFrame(NSView::alloc(mtm), CGRect::new(CGPoint::ZERO, frame.size));
        video_host_view.setLayer(Some(&video_root_layer));
        video_host_view.setWantsLayer(true);
        video_host_view.setHidden(true);

        let this = mtm.alloc::<Self>().set_ivars(CanvasIvars {
            image_host_view: image_host_view.retain(),
            image_root_layer,
            image_layer,
            video_host_view: video_host_view.retain(),
            video_root_layer,
            last_is_dark: Cell::new(None),
            state: RefCell::new(CanvasState {
                open_seq: 0,
                entry: None,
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
                video_is_muted: false,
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

        let is_dark = is_dark_appearance(&view);
        view.setWantsLayer(true);
        view.addSubview(&view.ivars().image_host_view);
        view.addSubview(&view.ivars().video_host_view);

        let target: &AnyObject = &view;
        let hud = HudOverlay::new(&view, target, is_dark, mtm);
        hud.layout(view.bounds());
        view.ivars().state.borrow_mut().hud = Some(hud);

        view.apply_appearance();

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

        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        view.registerForDraggedTypes(&types);

        view
    }

    /// Synchronizes canvas layers, window background, and frosted HUD chrome to current macOS appearance.
    pub fn apply_appearance(&self) {
        let is_dark = is_dark_appearance(self);
        if self.ivars().last_is_dark.get() == Some(is_dark) {
            return;
        }
        self.ivars().last_is_dark.set(Some(is_dark));

        let cg_bg = canvas_cg_bg(is_dark);
        let ns_bg = canvas_ns_bg(is_dark);

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(layer) = self.layer() {
            layer.setBackgroundColor(Some(&cg_bg));
        }
        self.ivars()
            .image_root_layer
            .setBackgroundColor(Some(&cg_bg));
        self.ivars()
            .video_root_layer
            .setBackgroundColor(Some(&cg_bg));
        {
            let st = self.ivars().state.borrow();
            if let Some(ref vlayer) = st.video_layer {
                vlayer.setBackgroundColor(Some(&cg_bg));
            }
            if let Some(ref hud) = st.hud {
                hud.apply_appearance(is_dark);
            }
        }
        CATransaction::commit();

        if let Some(win) = self.window() {
            win.setBackgroundColor(Some(&ns_bg));
        }
    }

    /// Refreshes all localized HUD tooltips, welcome card copy, and status text in-place.
    pub fn apply_language(&self, lang: Lang) {
        {
            let st = self.ivars().state.borrow();
            if let Some(ref hud) = st.hud {
                hud.apply_language(lang);
            }
        }
        self.refresh_hud_info();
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
