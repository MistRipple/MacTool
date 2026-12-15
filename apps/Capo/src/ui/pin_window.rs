//! Multi-pin floating `NSPanel` manager (reusing Velo's layer-hosting separation & viewport math):
//! - Cross-Space always-on-top (`CanJoinAllSpaces | FullScreenAuxiliary`, `NonactivatingPanel`)
//! - Cursor-anchored scroll & trackpad pinch zoom, Option+scroll opacity, click-through lock
//! - Double-click collapse/restore thumbnail, shadow toggle, `C` hover color-pick
//! - Option+Drag native `NSFilePromiseProvider` PNG export to Finder / chat / Figma
//! - Local Apple Neural Engine Vision OCR with selectable native result panel

mod surface;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use surface::PinSurface;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezelStyle, NSButton, NSColor, NSDragOperation,
    NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent, NSEventModifierFlags,
    NSFilePromiseProvider, NSFilePromiseProviderDelegate, NSFont, NSMenu, NSMenuItem, NSPanel,
    NSPasteboard, NSSavePanel, NSScreen, NSScrollView, NSTextField, NSTextView, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext, CGImage};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSLocalizedDescriptionKey, NSNotification, NSObject,
    NSObjectProtocol, NSString, NSTimer, NSURL,
};
use objc2_quartz_core::{CALayer, CATransaction};

use crate::core::geometry::{Point, Rect};
use crate::core::pin_state::PinState;
use crate::core::pixel_ops::ColorFormat;
use crate::core::settings::{CapoSettings, ExportImageFormat, current_lang};
use crate::platform::ocr::{OcrResult, start_ocr};
use crate::platform::pasteboard::{
    cgimage_to_nsimage, copy_cgimage_to_pasteboard, copy_string_to_pasteboard,
    sample_cgimage_pixel, save_cgimage_to_new_path, save_cgimage_to_path, timestamped_output_path,
};

/// File promise delegate that writes a real Display-P3 PNG when Option-dragging a Pin to Finder/apps.
pub struct PinFilePromiseIvars {
    image: CFRetained<CGImage>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = PinFilePromiseIvars]
    struct PinFilePromiseDelegate;

    unsafe impl NSObjectProtocol for PinFilePromiseDelegate {}

    unsafe impl NSFilePromiseProviderDelegate for PinFilePromiseDelegate {
        #[unsafe(method_id(filePromiseProvider:fileNameForType:))]
        fn file_name_for_type(
            &self,
            _provider: &NSFilePromiseProvider,
            _file_type: &NSString,
        ) -> Retained<NSString> {
            let path = timestamped_output_path(std::path::Path::new("/tmp"), "Capo_Pin", "png");
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Capo_Pin.png");
            NSString::from_str(name)
        }

        #[unsafe(method(filePromiseProvider:writePromiseToURL:completionHandler:))]
        fn write_promise_to_url(
            &self,
            _provider: &NSFilePromiseProvider,
            url: &NSURL,
            completion_handler: &block2::Block<dyn Fn(*mut NSError)>,
        ) {
            let res = url
                .to_file_path()
                .ok_or_else(|| "无效的拖拽目标路径".to_string())
                .and_then(|p| {
                    save_cgimage_to_new_path(&self.ivars().image, &p, ExportImageFormat::Png, 1.0)
                });
            match res {
                Ok(()) => completion_handler.call((std::ptr::null_mut(),)),
                Err(message) => {
                    let description = NSString::from_str(&message);
                    let info = NSDictionary::from_slices(
                        &[unsafe { NSLocalizedDescriptionKey }],
                        &[description.as_ref() as &AnyObject],
                    );
                    let error = unsafe {
                        NSError::errorWithDomain_code_userInfo(
                            &NSString::from_str("dev.capo.export"),
                            1,
                            Some(&info),
                        )
                    };
                    completion_handler.call((Retained::as_ptr(&error).cast_mut(),));
                }
            }
        }
    }
);

impl PinFilePromiseDelegate {
    fn new(image: CFRetained<CGImage>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(PinFilePromiseIvars { image });
        unsafe { msg_send![super(this), init] }
    }
}

// Floating non-activating pin panel that can still accept key events on click.
define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    pub struct CapoPinPanel;

    unsafe impl NSObjectProtocol for CapoPinPanel {}

    impl CapoPinPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

// AppKit rounds panel sizes to whole points. Reserve the whole outer frame
// but keep the precise physical extent in the image host (e.g. 440.5 pt at 2x).
fn panel_frame(frame: CGRect) -> CGRect {
    CGRect::new(
        CGPoint::new(frame.origin.x.round(), frame.origin.y.round()),
        CGSize::new(frame.size.width.ceil(), frame.size.height.ceil()),
    )
}

impl CapoPinPanel {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let frame = panel_frame(frame);
        let this = mtm.alloc::<Self>().set_ivars(());
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setLevel(3); // NSFloatingWindowLevel
        panel.setAcceptsMouseMovedEvents(true);
        unsafe {
            panel.setReleasedWhenClosed(false);
        }
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        panel
    }
}

type PinCloseCallback = RefCell<Option<Box<dyn Fn(u64)>>>;
type PinToastCallback = RefCell<Option<Box<dyn Fn(&str)>>>;

pub struct PinViewIvars {
    surface: Retained<PinSurface>,
    state: RefCell<PinState>,
    image: CFRetained<CGImage>,
    image_host_view: Retained<NSView>,
    image_layer: Retained<CALayer>,
    hud_label: Retained<NSTextField>,
    hud_timer: RefCell<Option<Retained<NSTimer>>>,
    ocr_timer: RefCell<Option<Retained<NSTimer>>>,
    // This pin's CGImage is immutable. An empty string is a completed no-text result.
    ocr_text: RefCell<Option<Retained<NSString>>>,
    drag_start_screen: RefCell<Option<(CGPoint, CGPoint)>>,
    double_click_collapses: Cell<bool>,
    on_close: PinCloseCallback,
    on_toast: PinToastCallback,
    mtm: MainThreadMarker,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PinViewIvars]
    pub struct CapoPinView;

    unsafe impl NSObjectProtocol for CapoPinView {}

    unsafe impl NSDraggingSource for CapoPinView {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn dragging_source_operation_mask(
            &self,
            _session: &NSDraggingSession,
            _context: objc2_app_kit::NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }

    unsafe impl NSWindowDelegate for CapoPinView {
        #[unsafe(method(windowDidMove:))]
        fn window_did_move(&self, _: &NSNotification) {
            self.sync_surface();
        }
        #[unsafe(method(windowDidChangeScreen:))]
        fn window_did_change_screen(&self, _: &NSNotification) {
            self.sync_surface();
        }
        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn window_did_change_backing_properties(&self, _: &NSNotification) {
            self.sync_surface();
        }
    }

    impl CapoPinView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn view_did_move_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            if let Some(win) = self.window() {
                win.setDelegate(Some(ProtocolObject::from_ref(self)));
                self.sync_surface();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(win) = self.window() {
                win.makeKeyAndOrderFront(None);
                let _ = win.makeFirstResponder(Some(self));
            }
            if event.clickCount() == 2 {
                if self.ivars().double_click_collapses.get() {
                    self.toggle_collapse();
                } else {
                    self.request_close();
                }
                return;
            }
            // Option + Drag -> start native PNG file-promise drag to Finder / WeChat / Figma!
            if event.modifierFlags().contains(NSEventModifierFlags::Option) {
                self.start_png_file_drag(event);
                return;
            }
            if let Some(win) = self.window() {
                let mouse_screen = NSEvent::mouseLocation();
                *self.ivars().drag_start_screen.borrow_mut() = Some((mouse_screen, win.frame().origin));
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {
            let Some((start_mouse, start_origin)) = *self.ivars().drag_start_screen.borrow() else {
                return;
            };
            let cur = NSEvent::mouseLocation();
            let next_origin = CGPoint::new(
                start_origin.x + (cur.x - start_mouse.x),
                start_origin.y + (cur.y - start_mouse.y),
            );
            if let Some(win) = self.window() {
                win.setFrameOrigin(next_origin);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            *self.ivars().drag_start_screen.borrow_mut() = None;
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let dy = event.scrollingDeltaY();
            if dy.abs() < 0.01 {
                return;
            }
            let step = if event.hasPreciseScrollingDeltas() {
                dy * 0.005
            } else {
                dy.signum() * 0.08
            };
            if event.modifierFlags().contains(NSEventModifierFlags::Option) {
                let alpha = self.ivars().state.borrow_mut().adjust_opacity(step);
                if let Some(win) = self.window() {
                    win.setAlphaValue(alpha);
                }
                let pct = (alpha * 100.0).round() as i32;
                let lang = current_lang();
                self.show_hud(&format!("{} {pct}%", lang.pick("不透明度", "Opacity")));
            } else {
                let factor = (1.0 + step).clamp(0.75, 1.35);
                self.apply_zoom_factor(factor);
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            let mag = event.magnification();
            let factor = (1.0 + mag).clamp(0.5, 2.0);
            self.apply_zoom_factor(factor);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let mtm = self.ivars().mtm;
            let lang = current_lang();
            let menu = NSMenu::new(mtm);

            let items: [(&str, objc2::runtime::Sel); 8] = [
                (lang.pick("复制图像 (⌘C)", "Copy Image (⌘C)"), sel!(menuCopy:)),
                (lang.pick("识别文字 OCR (⌘O)", "Recognize Text OCR (⌘O)"), sel!(menuOcr:)),
                (lang.pick("保存为图片… (⌘S)", "Save Image… (⌘S)"), sel!(menuSave:)),
                (
                    lang.pick("切换鼠标穿透 (⌘T)", "Toggle Click-Through (⌘T)"),
                    sel!(menuToggleClickThrough:),
                ),
                (lang.pick("切换窗口阴影", "Toggle Shadow"), sel!(menuToggleShadow:)),
                (
                    lang.pick("折叠 / 展开贴图", "Collapse / Expand Pin"),
                    sel!(menuToggleCollapse:),
                ),
                (lang.pick("重置为 100% (0)", "Reset to 100% (0)"), sel!(menuResetZoom:)),
                (lang.pick("关闭此贴图 (Esc)", "Close Pin (Esc)"), sel!(menuClose:)),
            ];

            for (title, action) in items {
                let mi = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        mtm.alloc::<NSMenuItem>(),
                        &NSString::from_str(title),
                        Some(action),
                        &NSString::from_str(""),
                    )
                };
                unsafe {
                    mi.setTarget(Some(self));
                }
                menu.addItem(&mi);
            }
            NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let cmd = event.modifierFlags().contains(NSEventModifierFlags::Command);
            match event.keyCode() {
                53 => self.request_close(),               // Esc
                13 if cmd => self.request_close(),        // Cmd+W
                8 if cmd => self.do_copy_image(),         // Cmd+C
                8 => self.do_pick_color_under_cursor(),   // C -> pick pixel color
                1 if cmd => self.do_save_image(),         // Cmd+S
                31 if cmd => self.do_run_ocr(),           // Cmd+O
                17 if cmd => self.toggle_click_through(), // Cmd+T
                29 => self.reset_zoom(),                  // 0
                _ => {}
            }
        }

        #[unsafe(method(menuCopy:))]
        fn menu_copy(&self, _sender: Option<&AnyObject>) {
            self.do_copy_image();
        }

        #[unsafe(method(menuOcr:))]
        fn menu_ocr(&self, _sender: Option<&AnyObject>) {
            self.do_run_ocr();
        }

        #[unsafe(method(menuSave:))]
        fn menu_save(&self, _sender: Option<&AnyObject>) {
            self.do_save_image();
        }

        #[unsafe(method(menuToggleClickThrough:))]
        fn menu_toggle_click_through(&self, _sender: Option<&AnyObject>) {
            self.toggle_click_through();
        }

        #[unsafe(method(menuToggleShadow:))]
        fn menu_toggle_shadow(&self, _sender: Option<&AnyObject>) {
            let next = {
                let mut st = self.ivars().state.borrow_mut();
                st.has_shadow = !st.has_shadow;
                st.has_shadow
            };
            if let Some(win) = self.window() {
                win.setHasShadow(next);
            }
            let lang = current_lang();
            self.show_hud(if next {
                lang.pick("阴影已开启", "Shadow On")
            } else {
                lang.pick("阴影已关闭", "Shadow Off")
            });
        }

        #[unsafe(method(menuToggleCollapse:))]
        fn menu_toggle_collapse(&self, _sender: Option<&AnyObject>) {
            self.toggle_collapse();
        }

        #[unsafe(method(menuResetZoom:))]
        fn menu_reset_zoom(&self, _sender: Option<&AnyObject>) {
            self.reset_zoom();
        }

        #[unsafe(method(menuClose:))]
        fn menu_close(&self, _sender: Option<&AnyObject>) {
            self.request_close();
        }
    }
);

impl CapoPinView {
    pub fn new(
        state: PinState,
        image: CFRetained<CGImage>,
        frame_size: CGSize,
        double_click_collapses: bool,
        on_close: impl Fn(u64) + 'static,
        on_toast: impl Fn(&str) + 'static,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), frame_size);

        // Velo Layer-Hosting Separation: dedicated host view for the pinned CGImage
        let image_host_view = NSView::initWithFrame(mtm.alloc::<NSView>(), bounds);
        let image_layer = CALayer::layer();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        image_layer.setFrame(bounds);
        image_layer.setContentsScale(state.source_backing_scale);
        if crate::platform::pasteboard::is_hdr_image(&image) {
            super::configure_hdr_preview_layer(&image_layer);
        }
        image_layer.setBorderWidth(0.75);
        let border = CGColor::new_srgb(1.0, 1.0, 1.0, 0.28);
        image_layer.setBorderColor(Some(&border));
        image_layer.setCornerRadius(4.0);
        image_layer.setMasksToBounds(true);
        let surface = PinSurface::new(&image_layer, image.clone(), mtm);
        CATransaction::commit();
        image_host_view.setLayer(Some(&image_layer));
        image_host_view.setWantsLayer(true);

        let hud_label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        hud_label.setFrame(CGRect::new(
            CGPoint::new(8.0, (frame_size.height - 28.0).max(4.0)),
            CGSize::new(120.0, 20.0),
        ));
        hud_label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            11.0, 0.23,
        )));
        hud_label.setTextColor(Some(&NSColor::whiteColor()));
        hud_label.setDrawsBackground(true);
        hud_label.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.08, 0.09, 0.12, 0.82,
        )));
        hud_label.setWantsLayer(true);
        if let Some(l) = hud_label.layer() {
            l.setCornerRadius(5.0);
            l.setMasksToBounds(true);
        }
        hud_label.setHidden(true);

        let this = mtm.alloc::<Self>().set_ivars(PinViewIvars {
            state: RefCell::new(state),
            image,
            surface,
            image_host_view,
            image_layer,
            hud_label,
            hud_timer: RefCell::new(None),
            ocr_timer: RefCell::new(None),
            ocr_text: RefCell::new(None),
            drag_start_screen: RefCell::new(None),
            double_click_collapses: Cell::new(double_click_collapses),
            on_close: RefCell::new(Some(Box::new(on_close))),
            on_toast: RefCell::new(Some(Box::new(on_toast))),
            mtm,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: bounds] };
        view.addSubview(&view.ivars().image_host_view);
        view.addSubview(&view.ivars().hud_label);
        view
    }

    fn image_frame(&self, win: &NSWindow) -> Rect {
        let origin = win.frame().origin;
        let size = self.ivars().image_host_view.frame().size;
        Rect::new(origin.x, origin.y, size.width, size.height)
    }

    fn set_image_frame(&self, win: &NSWindow, next: Rect) {
        let size = CGSize::new(next.width, next.height);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.ivars().image_host_view.setFrameSize(size);
        self.ivars()
            .hud_label
            .setFrameOrigin(CGPoint::new(8., (size.height - 28.).max(4.)));
        win.setFrame_display(
            panel_frame(CGRect::new(CGPoint::new(next.x, next.y), size)),
            true,
        );
        self.sync_surface();
        CATransaction::commit();
    }

    fn sync_surface(&self) {
        let Some(win) = self.window() else { return };
        self.ivars().surface.sync(
            &self.ivars().state.borrow(),
            self.image_frame(&win),
            win.backingScaleFactor(),
            self.ivars().mtm,
        );
    }

    pub fn pin_id(&self) -> u64 {
        self.ivars().state.borrow().id
    }

    pub fn set_click_through(&self, enabled: bool) {
        self.ivars().state.borrow_mut().click_through = enabled;
        if let Some(win) = self.window() {
            win.setIgnoresMouseEvents(enabled);
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if enabled {
            let cyan = CGColor::new_srgb(0.18, 0.78, 1.0, 0.75);
            self.ivars().image_layer.setBorderWidth(1.8);
            self.ivars().image_layer.setBorderColor(Some(&cyan));
        } else {
            let border = CGColor::new_srgb(1.0, 1.0, 1.0, 0.28);
            self.ivars().image_layer.setBorderWidth(0.75);
            self.ivars().image_layer.setBorderColor(Some(&border));
        }
        CATransaction::commit();
        let lang = current_lang();
        self.show_hud(if enabled {
            lang.pick("已鼠标穿透", "Click-Through On")
        } else {
            lang.pick("已恢复交互", "Interactive")
        });
    }

    fn toggle_click_through(&self) {
        let next = !self.ivars().state.borrow().click_through;
        self.set_click_through(next);
    }

    fn apply_zoom_factor(&self, factor: f64) {
        let Some(win) = self.window() else {
            return;
        };
        let bs = win.backingScaleFactor();
        let cur_rect = self.image_frame(&win);
        let mouse = NSEvent::mouseLocation();
        let (next_rect, pct) = {
            let mut st = self.ivars().state.borrow_mut();
            let r = st.zoom_frame(cur_rect, factor, Point::new(mouse.x, mouse.y), bs);
            (r, (st.scale * 100.0).round() as i32)
        };
        self.set_image_frame(&win, next_rect);
        self.show_hud(&format!("{pct}%"));
    }

    fn reset_zoom(&self) {
        let Some(win) = self.window() else {
            return;
        };
        let bs = win.backingScaleFactor();
        let cur_rect = self.image_frame(&win);
        let next = self.ivars().state.borrow_mut().reset_zoom(cur_rect, bs);
        self.set_image_frame(&win, next);
        self.show_hud("100%");
    }

    fn toggle_collapse(&self) {
        let Some(win) = self.window() else {
            return;
        };
        let cur_rect = self.image_frame(&win);
        let Some(screen) = win
            .screen()
            .or_else(|| NSScreen::mainScreen(self.ivars().mtm))
        else {
            return;
        };
        let r = screen.visibleFrame();
        let visible = Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height);
        let next = self
            .ivars()
            .state
            .borrow_mut()
            .toggle_collapse(cur_rect, visible);
        self.set_image_frame(&win, next);
    }

    fn start_png_file_drag(&self, event: &NSEvent) {
        let delegate = PinFilePromiseDelegate::new(self.ivars().image.clone());
        let del_proto: &ProtocolObject<dyn NSFilePromiseProviderDelegate> =
            ProtocolObject::from_ref(&*delegate);
        let provider = NSFilePromiseProvider::initWithFileType_delegate(
            NSFilePromiseProvider::alloc(),
            &NSString::from_str("public.png"),
            del_proto,
        );
        let pb_writer: &ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting> =
            ProtocolObject::from_ref(&*provider);
        let drag_item =
            NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), pb_writer);
        let bounds = self.bounds();
        let preview = cgimage_to_nsimage(&self.ivars().image, bounds.size);
        unsafe {
            drag_item.setDraggingFrame_contents(bounds, Some(preview.as_ref()));
        }
        let items = NSArray::from_slice(&[&*drag_item]);
        let src_proto: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(self);
        // AppKit holds the delegate weakly. Keep it with this particular promise until delivery.
        unsafe { provider.setUserInfo(Some(&delegate)) };
        let _ = self.beginDraggingSessionWithItems_event_source(&items, event, src_proto);
    }

    fn do_copy_image(&self) {
        let lang = current_lang();
        self.show_hud(if copy_cgimage_to_pasteboard(&self.ivars().image) {
            lang.pick("已复制图像", "Image Copied")
        } else {
            lang.pick("复制失败", "Copy failed")
        });
    }

    fn do_save_image(&self) {
        let mtm = self.ivars().mtm;
        let panel = NSSavePanel::savePanel(mtm);
        let settings = CapoSettings::load();
        let fmt = settings.export_format;
        let quality = settings.jpeg_quality;
        let default_name =
            timestamped_output_path(&settings.save_directory, "Capo_Pin", fmt.extension());
        if let Some(url) = NSURL::from_directory_path(&settings.save_directory) {
            panel.setDirectoryURL(Some(&url));
        }
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_slice(&[&*NSString::from_str(
            fmt.extension(),
        )])));
        if let Some(name) = default_name.file_name().and_then(|n| n.to_str()) {
            panel.setNameFieldStringValue(&NSString::from_str(name));
        }
        let img = self.ivars().image.clone();
        let panel_cb = panel.clone();
        let view = Weak::new(self);
        let block = RcBlock::new(move |resp: isize| {
            if resp != 1 {
                return;
            }
            let lang = current_lang();
            let result = panel_cb
                .URL()
                .and_then(|u| u.to_file_path())
                .ok_or_else(|| {
                    lang.pick("无效的保存路径", "Invalid file location")
                        .to_string()
                })
                .and_then(|path| save_cgimage_to_path(&img, &path, fmt, quality));
            if let Some(view) = view.load() {
                match result {
                    Ok(()) => view.show_hud(lang.pick("已保存图像", "Image saved")),
                    Err(e) => {
                        view.show_hud(lang.pick("保存失败", "Save failed"));
                        if let Some(cb) = view.ivars().on_toast.borrow().as_ref() {
                            cb(&e);
                        }
                    }
                }
            }
        });
        if let Some(win) = self.window() {
            panel.beginSheetModalForWindow_completionHandler(&win, &block);
        } else {
            panel.beginWithCompletionHandler(&block);
        }
    }

    fn do_pick_color_under_cursor(&self) {
        let Some(win) = self.window() else {
            return;
        };
        let mouse = NSEvent::mouseLocation();
        let rect = self.image_frame(&win);
        let Some((px, py)) = self
            .ivars()
            .state
            .borrow()
            .pixel_at(rect, Point::new(mouse.x, mouse.y))
        else {
            return;
        };
        let img = &self.ivars().image;
        if let Some(rgb) = sample_cgimage_pixel(img, px, py) {
            let hex = rgb.format(ColorFormat::Hex);
            let lang = current_lang();
            if !copy_string_to_pasteboard(&hex) {
                self.show_hud(lang.pick("复制失败", "Copy failed"));
                return;
            }
            let msg = format!("{} {hex}", lang.pick("已复制", "Copied"));
            self.show_hud(&msg);
            if let Some(ref cb) = *self.ivars().on_toast.borrow() {
                cb(&msg);
            }
        }
    }

    fn do_run_ocr(&self) {
        let cached = self.ivars().ocr_text.borrow().clone();
        if let Some(text) = cached {
            self.present_ocr_text(&text);
            return;
        }
        self.show_hud(current_lang().pick("正在识别文字…", "Recognizing text…"));
        if self.ivars().ocr_timer.borrow().is_some() {
            return;
        }
        let rx = start_ocr(self.ivars().image.clone());
        let view = Weak::new(self);
        let block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let Some(view) = view.load() else {
                unsafe { timer.as_ref().invalidate() };
                return;
            };
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err(current_lang()
                    .pick("OCR 通道中断", "OCR worker disconnected")
                    .to_string()),
            };
            unsafe { timer.as_ref().invalidate() };
            view.ivars().ocr_timer.borrow_mut().take();
            let lang = current_lang();
            match result {
                Ok(ocr) => {
                    let text = NSString::from_str(if ocr.full_text.trim().is_empty() {
                        ""
                    } else {
                        &ocr.full_text
                    });
                    view.ivars().ocr_text.replace(Some(text.clone()));
                    view.present_ocr_text(&text);
                }
                Err(e) => {
                    view.show_hud(lang.pick("识别失败", "OCR Failed"));
                    if let Some(ref cb) = *view.ivars().on_toast.borrow() {
                        cb(&e);
                    }
                }
            }
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.05, true, &block) };
        *self.ivars().ocr_timer.borrow_mut() = Some(timer);
    }

    fn present_ocr_text(&self, text: &NSString) {
        let lang = current_lang();
        if text.is_empty() {
            self.show_hud(lang.pick("未识别到文字", "No text found"));
        } else {
            self.show_hud(lang.pick("识别完成", "OCR Done"));
            let preferred = self
                .window()
                .and_then(|w| w.screen())
                .map(|s| s.visibleFrame());
            show_ocr_text_panel(text, preferred, self.ivars().mtm);
        }
    }

    fn show_hud(&self, text: &str) {
        self.ivars()
            .hud_label
            .setStringValue(&NSString::from_str(text));
        self.ivars().hud_label.setHidden(false);
        if let Some(old) = self.ivars().hud_timer.borrow_mut().take() {
            old.invalidate();
        }
        let view = Weak::new(self);
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            let Some(view) = view.load() else {
                return;
            };
            view.ivars().hud_label.setHidden(true);
            *view.ivars().hud_timer.borrow_mut() = None;
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.3, false, &block) };
        *self.ivars().hud_timer.borrow_mut() = Some(timer);
    }

    fn prepare_to_close(&self) {
        if let Some(window) = self.window() {
            window.setDelegate(None);
        }
        self.ivars().surface.detach();
        self.ivars().ocr_text.take();
        if let Some(old) = self.ivars().hud_timer.borrow_mut().take() {
            old.invalidate();
        }
        if let Some(old) = self.ivars().ocr_timer.borrow_mut().take() {
            old.invalidate();
        }
    }

    fn request_close(&self) {
        let cb = self.ivars().on_close.borrow_mut().take();
        if let Some(cb) = cb {
            cb(self.pin_id());
        }
    }
}

// The accessory application has no Edit menu to dispatch these text-view shortcuts.
define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct OcrResultPanel;

    impl OcrResultPanel {
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            self.handle_text_shortcut(event) || unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }
    }
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrPanelShortcut {
    Escape,
    SelectAll,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
}

fn classify_ocr_panel_shortcut(
    key_code: u16,
    lower_key: Option<&str>,
    mods: NSEventModifierFlags,
) -> Option<OcrPanelShortcut> {
    let relevant = NSEventModifierFlags::Command
        | NSEventModifierFlags::Option
        | NSEventModifierFlags::Control
        | NSEventModifierFlags::Shift
        | NSEventModifierFlags::Function;
    let mods = mods & relevant;
    if mods.is_empty() && key_code == 53 {
        return Some(OcrPanelShortcut::Escape);
    }
    let key = lower_key?;
    if mods == (NSEventModifierFlags::Command | NSEventModifierFlags::Shift) && key == "z" {
        return Some(OcrPanelShortcut::Redo);
    }
    if mods != NSEventModifierFlags::Command {
        return None;
    }
    match key {
        "a" => Some(OcrPanelShortcut::SelectAll),
        "c" => Some(OcrPanelShortcut::Copy),
        "x" => Some(OcrPanelShortcut::Cut),
        "v" => Some(OcrPanelShortcut::Paste),
        "z" => Some(OcrPanelShortcut::Undo),
        _ => None,
    }
}

impl OcrResultPanel {
    fn handle_text_shortcut(&self, event: &NSEvent) -> bool {
        let lower = event
            .charactersIgnoringModifiers()
            .map(|k| k.to_string().to_ascii_lowercase());
        let Some(action) =
            classify_ocr_panel_shortcut(event.keyCode(), lower.as_deref(), event.modifierFlags())
        else {
            return false;
        };
        if action == OcrPanelShortcut::Escape {
            let composing = self
                .firstResponder()
                .and_then(|r| r.downcast::<NSTextView>().ok())
                .is_some_and(|tv| unsafe { msg_send![&*tv, hasMarkedText] });
            if !composing {
                self.close();
                return true;
            }
            return false;
        }
        let Some(text) = self
            .firstResponder()
            .and_then(|r| r.downcast::<NSTextView>().ok())
        else {
            return false;
        };
        match action {
            OcrPanelShortcut::Escape => unreachable!(),
            OcrPanelShortcut::SelectAll => unsafe { text.selectAll(None) },
            OcrPanelShortcut::Copy => {
                if text.selectedRange().length > 0 {
                    let board = NSPasteboard::generalPasteboard();
                    let copied = text
                        .writeSelectionToPasteboard_types(&board, &text.writablePasteboardTypes());
                    self.setTitle(&ocr_panel_title(!copied));
                }
            }
            OcrPanelShortcut::Cut => unsafe { text.cut(None) },
            OcrPanelShortcut::Paste => unsafe { text.paste(None) },
            OcrPanelShortcut::Undo => {
                let manager: Option<Retained<AnyObject>> =
                    unsafe { msg_send![&*text, undoManager] };
                if let Some(um) = manager {
                    let _: () = unsafe { msg_send![&*um, undo] };
                }
            }
            OcrPanelShortcut::Redo => {
                let manager: Option<Retained<AnyObject>> =
                    unsafe { msg_send![&*text, undoManager] };
                if let Some(um) = manager {
                    let _: () = unsafe { msg_send![&*um, redo] };
                }
            }
        }
        true
    }
}

/// Interactive native OCR result panel (allows partial selection + one-click Copy All).
struct OcrPanelIvars {
    text_view: Retained<NSTextView>,
    window: Retained<NSPanel>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OcrPanelIvars]
    struct OcrPanelController;

    unsafe impl NSObjectProtocol for OcrPanelController {}

    unsafe impl NSWindowDelegate for OcrPanelController {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _: &NSNotification) {
            self.ivars().window.setDelegate(None);
            ACTIVE_OCR_CONTROLLERS.with(|controllers| {
                let mut controllers = controllers.borrow_mut();
                if let Some(index) = controllers.iter().position(|ctrl| std::ptr::eq(&**ctrl, self)) {
                    controllers.remove(index);
                }
            });
        }
    }

    impl OcrPanelController {
        #[unsafe(method(copyAll:))]
        fn copy_all(&self, _sender: Option<&AnyObject>) {
            let text = self.ivars().text_view.string().to_string();
            if !text.is_empty() && copy_string_to_pasteboard(&text) {
                self.ivars().window.clone().close();
            } else {
                self.ivars().window.setTitle(&ocr_panel_title(true));
            }
        }

        #[unsafe(method(closePanel:))]
        fn close_panel(&self, _sender: Option<&AnyObject>) {
            self.ivars().window.clone().close();
        }
    }
);

thread_local! {
    static ACTIVE_OCR_CONTROLLERS: RefCell<Vec<Retained<OcrPanelController>>> = const { RefCell::new(Vec::new()) };
}

fn ocr_panel_title(copy_failed: bool) -> Retained<NSString> {
    let lang = current_lang();
    NSString::from_str(if copy_failed {
        lang.pick("复制失败，请重试", "Copy failed. Please try again.")
    } else {
        lang.pick(
            "Capo · 文字识别结果 (Vision OCR)",
            "Capo · Text Recognition (Vision OCR)",
        )
    })
}

fn ocr_panel_visible_frame(preferred: Option<CGRect>, mtm: MainThreadMarker) -> CGRect {
    if let Some(vf) = preferred {
        return vf;
    }
    let mouse = NSEvent::mouseLocation();
    NSScreen::screens(mtm)
        .iter()
        .find(|s| {
            let f = s.frame();
            mouse.x >= f.origin.x
                && mouse.x < f.origin.x + f.size.width
                && mouse.y >= f.origin.y
                && mouse.y < f.origin.y + f.size.height
        })
        .or_else(|| NSScreen::mainScreen(mtm))
        .map(|s| s.visibleFrame())
        .unwrap_or_else(|| CGRect::new(CGPoint::new(100.0, 100.0), CGSize::new(1200.0, 800.0)))
}

pub fn show_ocr_result_panel(ocr: &OcrResult, mtm: MainThreadMarker) {
    show_ocr_text_panel(&NSString::from_str(&ocr.full_text), None, mtm);
}

fn centered_panel_origin(screen_frame: CGRect, size: CGSize) -> CGPoint {
    CGPoint::new(
        (screen_frame.origin.x + (screen_frame.size.width - size.width) * 0.5).round(),
        (screen_frame.origin.y + (screen_frame.size.height - size.height) * 0.5).round(),
    )
}

fn build_ocr_text_panel(
    text: &NSString,
    preferred_screen: Option<CGRect>,
    mtm: MainThreadMarker,
) -> (Retained<OcrResultPanel>, Retained<OcrPanelController>) {
    let w = 460.0;
    let h = 320.0;
    let screen_frame = ocr_panel_visible_frame(preferred_screen, mtm);
    let content_origin = centered_panel_origin(screen_frame, CGSize::new(w, h));
    let frame = CGRect::new(content_origin, CGSize::new(w, h));

    let allocated = mtm.alloc::<OcrResultPanel>().set_ivars(());
    let panel: Retained<OcrResultPanel> = unsafe {
        msg_send![
            super(allocated),
            initWithContentRect: frame,
            styleMask: NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::UtilityWindow,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    let outer = panel.frame();
    panel.setFrameOrigin(centered_panel_origin(screen_frame, outer.size));
    let lang = current_lang();
    panel.setTitle(&ocr_panel_title(false));
    panel.setLevel(5);
    panel.setFloatingPanel(true);

    let content = NSView::initWithFrame(
        mtm.alloc::<NSView>(),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)),
    );

    let scroll = NSScrollView::initWithFrame(
        mtm.alloc::<NSScrollView>(),
        CGRect::new(CGPoint::new(14.0, 54.0), CGSize::new(w - 28.0, h - 68.0)),
    );
    scroll.setHasVerticalScroller(true);
    scroll.setAutoresizingMask(
        objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
            | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
    );

    let tv = NSTextView::initWithFrame(
        mtm.alloc::<NSTextView>(),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w - 44.0, h - 72.0)),
    );
    tv.setEditable(true);
    tv.setSelectable(true);
    tv.setRichText(false);
    tv.setAllowsUndo(true);
    tv.setFont(Some(&NSFont::systemFontOfSize(13.5)));
    tv.setString(text);
    scroll.setDocumentView(Some(&tv));
    content.addSubview(&scroll);

    let ctrl_alloc = mtm.alloc::<OcrPanelController>().set_ivars(OcrPanelIvars {
        text_view: tv,
        window: panel.clone().into_super(),
    });
    let ctrl: Retained<OcrPanelController> = unsafe { msg_send![super(ctrl_alloc), init] };

    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setDelegate(Some(ProtocolObject::from_ref(&*ctrl)));

    let copy_btn = NSButton::initWithFrame(
        mtm.alloc::<NSButton>(),
        CGRect::new(CGPoint::new(w - 118.0, 14.0), CGSize::new(104.0, 28.0)),
    );
    copy_btn.setTitle(&NSString::from_str(lang.pick("复制全部", "Copy All")));
    copy_btn.setBezelStyle(NSBezelStyle::Push);
    copy_btn.setKeyEquivalent(&NSString::from_str("\r"));
    unsafe {
        copy_btn.setTarget(Some(&*ctrl));
        copy_btn.setAction(Some(sel!(copyAll:)));
    }
    content.addSubview(&copy_btn);

    let close_btn = NSButton::initWithFrame(
        mtm.alloc::<NSButton>(),
        CGRect::new(CGPoint::new(w - 208.0, 14.0), CGSize::new(80.0, 28.0)),
    );
    close_btn.setTitle(&NSString::from_str(lang.pick("关闭", "Close")));
    close_btn.setBezelStyle(NSBezelStyle::Push);
    close_btn.setKeyEquivalent(&NSString::from_str("\x1b"));
    unsafe {
        close_btn.setTarget(Some(&*ctrl));
        close_btn.setAction(Some(sel!(closePanel:)));
    }
    content.addSubview(&close_btn);

    panel.setContentView(Some(&content));
    panel.makeFirstResponder(Some(&ctrl.ivars().text_view));
    (panel, ctrl)
}

fn show_ocr_text_panel(text: &NSString, preferred_screen: Option<CGRect>, mtm: MainThreadMarker) {
    let (panel, ctrl) = build_ocr_text_panel(text, preferred_screen, mtm);
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    panel.makeKeyAndOrderFront(None);

    ACTIVE_OCR_CONTROLLERS.with(|list| {
        list.borrow_mut().push(ctrl);
    });
}

#[doc(hidden)]
pub fn verify_ocr_panel_behavior(preferred_screen: CGRect, mtm: MainThreadMarker) {
    let (panel, ctrl) = build_ocr_text_panel(
        &NSString::from_str("hello world"),
        Some(preferred_screen),
        mtm,
    );
    panel.setAlphaValue(0.0);
    panel.setIgnoresMouseEvents(true);
    let frame = panel.frame();
    assert!(
        (frame.origin.x + frame.size.width * 0.5
            - (preferred_screen.origin.x + preferred_screen.size.width * 0.5))
            .abs()
            <= 1.0,
        "OCR panel did not center on preferred screen: {frame:?} vs {preferred_screen:?}"
    );
    let tv = &ctrl.ivars().text_view;
    assert!(tv.allowsUndo());
    let key = |ch: &str, code: u16, mods: NSEventModifierFlags| {
        let s = NSString::from_str(ch);
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            objc2_app_kit::NSEventType::KeyDown,
            CGPoint::ZERO,
            mods,
            0.0,
            0,
            None,
            &s,
            &s,
            false,
            code,
        )
        .unwrap()
    };
    assert!(panel.performKeyEquivalent(&key("a", 0, NSEventModifierFlags::Command)));
    assert_eq!(tv.selectedRange().length, "hello world".len());
    // Mutate via native NSTextView editing (without touching the system pasteboard) to verify undo/redo.
    let range = tv.selectedRange();
    if tv.shouldChangeTextInRange_replacementString(range, Some(&NSString::from_str("edited"))) {
        tv.replaceCharactersInRange_withString(range, &NSString::from_str("edited"));
        tv.didChangeText();
    }
    assert_eq!(tv.string().to_string(), "edited");
    assert!(panel.performKeyEquivalent(&key("z", 6, NSEventModifierFlags::Command)));
    assert_eq!(tv.string().to_string(), "hello world");
    assert!(panel.performKeyEquivalent(&key(
        "z",
        6,
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift
    )));
    assert_eq!(tv.string().to_string(), "edited");
    assert!(panel.performKeyEquivalent(&key("\x1b", 53, NSEventModifierFlags::empty())));
    panel.setDelegate(None);
}

struct PinEntry {
    id: u64,
    panel: Retained<CapoPinPanel>,
    view: Retained<CapoPinView>,
}

/// Process-wide manager tracking all floating Pin panels.
pub struct PinManager {
    entries: Rc<RefCell<Vec<PinEntry>>>,
    next_id: Cell<u64>,
    all_hidden: Cell<bool>,
}

impl PinManager {
    pub fn new() -> Self {
        Self {
            entries: Rc::new(RefCell::new(Vec::new())),
            next_id: Cell::new(1),
            all_hidden: Cell::new(false),
        }
    }

    pub fn count(&self) -> usize {
        self.entries.borrow().len()
    }

    pub fn create_pin(
        &self,
        image: CFRetained<CGImage>,
        global_appkit_rect: Rect,
        backing_scale: f64,
        double_click_collapses: bool,
        on_toast: impl Fn(&str) + 'static,
        mtm: MainThreadMarker,
    ) {
        let id = self.next_id.get();
        self.next_id.set(id + 1);

        let mut state = PinState::new(
            id,
            CGImage::width(Some(&image)) as f64,
            CGImage::height(Some(&image)) as f64,
            backing_scale,
        );
        let (w, h) = state.fit_into(global_appkit_rect.width, global_appkit_rect.height);
        let frame = CGRect::new(
            CGPoint::new(
                global_appkit_rect.mid_x() - w / 2.0,
                global_appkit_rect.mid_y() - h / 2.0,
            ),
            CGSize::new(w, h),
        );
        let panel = CapoPinPanel::new(frame, mtm);
        let entries_ref = Rc::downgrade(&self.entries);
        let view = CapoPinView::new(
            state,
            image,
            frame.size,
            double_click_collapses,
            move |close_id| {
                let Some(entries) = entries_ref.upgrade() else {
                    return;
                };
                let mut list = entries.borrow_mut();
                if let Some(pos) = list.iter().position(|e| e.id == close_id) {
                    let entry = list.remove(pos);
                    drop(list);
                    entry.detach();
                }
            },
            on_toast,
            mtm,
        );
        panel.setContentView(Some(&view));
        if self.all_hidden.replace(false) {
            for entry in self.entries.borrow().iter() {
                entry.panel.orderFrontRegardless();
            }
        }
        panel.orderFrontRegardless();

        self.entries.borrow_mut().push(PinEntry { id, panel, view });
    }

    pub fn toggle_all_visible(&self) -> bool {
        let next_hidden = !self.all_hidden.get();
        self.all_hidden.set(next_hidden);
        for entry in self.entries.borrow().iter() {
            if next_hidden {
                entry.panel.orderOut(None);
            } else {
                entry.panel.orderFrontRegardless();
            }
        }
        !next_hidden
    }

    pub fn set_double_click_collapses(&self, enabled: bool) {
        for entry in self.entries.borrow().iter() {
            entry.view.ivars().double_click_collapses.set(enabled);
        }
    }

    pub fn disable_all_click_through(&self) {
        for entry in self.entries.borrow().iter() {
            entry.view.set_click_through(false);
        }
    }

    pub fn close_all(&self) {
        for entry in self.entries.take() {
            entry.detach();
        }
        self.all_hidden.set(false);
    }
}

impl Default for PinManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PinEntry {
    fn detach(self) {
        self.view.prepare_to_close();
        self.panel.orderOut(None);
        self.panel.setContentView(None);
        mistkit::memory::release_unused_pages();
    }
}

#[cfg(test)]
mod ocr_panel_tests {
    use super::*;

    #[test]
    fn ocr_panel_shortcuts_cover_edit_undo_redo_and_escape() {
        let cmd = NSEventModifierFlags::Command;
        let shift = NSEventModifierFlags::Shift;
        let opt = NSEventModifierFlags::Option;
        assert_eq!(
            classify_ocr_panel_shortcut(53, Some("\x1b"), NSEventModifierFlags::empty()),
            Some(OcrPanelShortcut::Escape)
        );
        assert_eq!(classify_ocr_panel_shortcut(53, Some("\x1b"), cmd), None);
        assert_eq!(
            classify_ocr_panel_shortcut(0, Some("a"), cmd),
            Some(OcrPanelShortcut::SelectAll)
        );
        assert_eq!(
            classify_ocr_panel_shortcut(8, Some("c"), cmd),
            Some(OcrPanelShortcut::Copy)
        );
        assert_eq!(
            classify_ocr_panel_shortcut(7, Some("x"), cmd),
            Some(OcrPanelShortcut::Cut)
        );
        assert_eq!(
            classify_ocr_panel_shortcut(9, Some("v"), cmd),
            Some(OcrPanelShortcut::Paste)
        );
        assert_eq!(
            classify_ocr_panel_shortcut(6, Some("z"), cmd),
            Some(OcrPanelShortcut::Undo)
        );
        assert_eq!(
            classify_ocr_panel_shortcut(6, Some("z"), cmd | shift),
            Some(OcrPanelShortcut::Redo)
        );
        assert_eq!(classify_ocr_panel_shortcut(8, Some("c"), cmd | opt), None);
        assert_eq!(classify_ocr_panel_shortcut(8, Some("c"), cmd | shift), None);
    }

    #[test]
    fn ocr_panel_centers_on_secondary_display_coordinates() {
        let secondary = CGRect::new(CGPoint::new(-1280.0, 40.0), CGSize::new(1280.0, 800.0));
        let origin = centered_panel_origin(secondary, CGSize::new(460.0, 344.0));
        assert_eq!(origin.x, -870.0);
        assert_eq!(origin.y, 268.0);
    }
}
