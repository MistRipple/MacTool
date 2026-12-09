//! Capo central application delegate:
//! - `LSUIElement` menu-bar resident controller (`NSStatusItem` + zero Dock icon)
//! - Zero-Accessibility Carbon global hotkey dispatcher (`⌥A`, `⌥S`, `⌥L`, `⌥R`)
//! - Anti-deadlock async ScreenCaptureKit capture coordinator (only displays overlays AFTER frames arrive)
//! - Coordinates static Snapshot, PinManager, ScrollingCaptureController, RecordingHudController, Settings, and Auto-Updater

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSApplicationTerminateReply, NSBackingStoreType, NSColor, NSEvent, NSFont, NSImage, NSMenu,
    NSMenuItem, NSPanel, NSScreen, NSStatusBar, NSStatusItem, NSTextAlignment, NSTextField,
    NSVariableStatusItemLength, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGDirectDisplayID, CGImage};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNumber, NSObject, NSObjectProtocol,
    NSString, NSTimer,
};

use crate::core::geometry::Rect;
use crate::core::settings::{
    CapoSettings, Lang, RecordingFormat, current_lang, set_current_lang, set_current_theme_pref,
};
use crate::platform::capture::{
    SendDisplayCaptures, capture_all_displays_async, has_screen_capture_permission,
    open_screen_capture_settings, request_screen_capture_permission,
};
use crate::platform::hotkey::{GlobalHotkeyManager, HotkeyAction};
use crate::platform::pasteboard::{
    ClipboardPinContent, copy_cgimage_to_pasteboard, copy_string_to_pasteboard,
    read_pasteboard_for_pin, render_text_card_cgimage, save_timestamped_cgimage,
    timestamped_output_path,
};
use crate::platform::recorder::{GIF_FRAME_LIMIT, RecordingOptions, RecordingStopReason};
use crate::platform::window_snap::{SnapProvider, WindowSnapSnapshot};
use crate::ui::glass::{
    apply_app_theme, create_floating_capsule_backdrop, detect_system_lang, is_dark_effective,
};
use crate::ui::overlay_view::{CapoOverlayView, OverlayAction, OverlayInitialMode};
use crate::ui::overlay_window::CapoOverlayWindow;
use crate::ui::pin_window::PinManager;
use crate::ui::recording_hud::{
    RecordingFinishEvent, RecordingHudController, show_recording_preview,
};
use crate::ui::scrolling_hud::{ScrollFinishAction, ScrollingCaptureController};
use crate::ui::settings_window::SettingsWindowController;
use crate::ui::updater_ui;

pub const SINGLE_INSTANCE_NOTIFICATION: &str = "dev.capo.app.activateSettings";

pub struct AppDelegateIvars {
    mtm: MainThreadMarker,
    settings: RefCell<CapoSettings>,
    status_item: RefCell<Option<Retained<NSStatusItem>>>,
    hotkey_manager: RefCell<Option<GlobalHotkeyManager>>,

    /// Active per-display capture overlay windows
    overlay_windows: RefCell<Vec<Retained<CapoOverlayWindow>>>,
    capture_poll_timer: RefCell<Option<Retained<NSTimer>>>,
    capture_mode: Cell<OverlayInitialMode>,

    pin_manager: PinManager,
    active_scroll: RefCell<Option<Retained<ScrollingCaptureController>>>,
    active_recording: RefCell<Option<Retained<RecordingHudController>>>,
    settings_ctrl: RefCell<Option<Retained<SettingsWindowController>>>,

    toast_panel: RefCell<Option<Retained<NSPanel>>>,
    toast_timer: RefCell<Option<Retained<NSTimer>>>,
    menu_record_item: RefCell<Option<Retained<NSMenuItem>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub struct CapoAppDelegate;

    unsafe impl NSObjectProtocol for CapoAppDelegate {}

    unsafe impl NSApplicationDelegate for CapoAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = self.ivars().mtm;
            let app = NSApplication::sharedApplication(mtm);
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

            // Initialize resolved language & Light/Dark/Auto appearance immediately on launch
            let (lang_pref, theme_pref, auto_upd) = {
                let s = self.ivars().settings.borrow();
                (s.language, s.theme, s.auto_check_updates)
            };
            set_current_lang(lang_pref.resolve(detect_system_lang()));
            set_current_theme_pref(theme_pref);
            apply_app_theme(theme_pref, mtm);

            if self.ivars().settings.borrow().show_menu_bar_icon {
                self.setup_status_bar_menu();
            }
            self.setup_hotkeys();
            self.setup_single_instance_observer();

            // Opt-in daily background update check (default OFF -> zero background network traffic).
            updater_ui::maybe_schedule_daily_auto_check(auto_upd);
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _app: &NSApplication, _visible: bool) -> bool {
            self.open_settings_window();
            true
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            let lang = current_lang();
            if self.ivars().active_recording.borrow().is_some() {
                self.show_toast(lang.pick("请先结束录制并等待保存完成，再退出 Capo", "Finish saving the recording before quitting Capo"));
                return NSApplicationTerminateReply::TerminateCancel;
            }
            if self.ivars().active_scroll.borrow().is_some() {
                self.show_toast(lang.pick("请先保存或取消长截图，再退出 Capo", "Save or cancel the scrolling capture before quitting Capo"));
                return NSApplicationTerminateReply::TerminateCancel;
            }
            NSApplicationTerminateReply::TerminateNow
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            false
        }
    }

    impl CapoAppDelegate {
        #[unsafe(method(menuCapture:))]
        fn menu_capture(&self, _sender: Option<&AnyObject>) {
            self.begin_capture_flow(OverlayInitialMode::Snapshot);
        }

        #[unsafe(method(menuPinClipboard:))]
        fn menu_pin_clipboard(&self, _sender: Option<&AnyObject>) {
            self.pin_from_clipboard();
        }

        #[unsafe(method(menuScrollCapture:))]
        fn menu_scroll_capture(&self, _sender: Option<&AnyObject>) {
            self.begin_capture_flow(OverlayInitialMode::ScrollPick);
        }

        #[unsafe(method(menuRecord:))]
        fn menu_record(&self, _sender: Option<&AnyObject>) {
            self.toggle_recording();
        }

        #[unsafe(method(menuTogglePins:))]
        fn menu_toggle_pins(&self, _sender: Option<&AnyObject>) {
            let lang = current_lang();
            if self.ivars().pin_manager.count() == 0 {
                self.show_toast(lang.pick("当前没有桌面贴图", "No active desktop pins"));
                return;
            }
            let visible = self.ivars().pin_manager.toggle_all_visible();
            self.show_toast(if visible {
                lang.pick("已显示所有贴图", "All pins shown")
            } else {
                lang.pick("已隐藏所有贴图", "All pins hidden")
            });
        }

        #[unsafe(method(menuUnlockClickThrough:))]
        fn menu_unlock_click_through(&self, _sender: Option<&AnyObject>) {
            self.ivars().pin_manager.disable_all_click_through();
            self.show_toast(current_lang().pick(
                "已解除所有贴图鼠标穿透",
                "Disabled click-through on all pins",
            ));
        }

        #[unsafe(method(menuCloseAllPins:))]
        fn menu_close_all_pins(&self, _sender: Option<&AnyObject>) {
            self.ivars().pin_manager.close_all();
            self.show_toast(current_lang().pick("已关闭所有贴图", "Closed all pins"));
        }

        #[unsafe(method(menuOpenSettings:))]
        fn menu_open_settings(&self, _sender: Option<&AnyObject>) {
            self.open_settings_window();
        }

        #[unsafe(method(menuCheckUpdates:))]
        fn menu_check_updates(&self, _sender: Option<&AnyObject>) {
            updater_ui::start_update_check(true);
        }

        #[unsafe(method(menuAbout:))]
        fn menu_about(&self, _sender: Option<&AnyObject>) {
            updater_ui::show_about_dialog(self.ivars().mtm);
        }

        #[unsafe(method(menuQuit:))]
        fn menu_quit(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.ivars().mtm).terminate(None);
        }

        #[unsafe(method(onExternalActivate:))]
        fn on_external_activate(&self, _notification: &NSNotification) {
            self.open_settings_window();
        }
    }
);

impl CapoSettings {
    fn hotkey_bindings(&self) -> [(HotkeyAction, crate::core::settings::HotkeySpec); 4] {
        [
            (HotkeyAction::Capture, self.hotkey_capture),
            (HotkeyAction::PinClipboard, self.hotkey_pin_clipboard),
            (HotkeyAction::ScrollCapture, self.hotkey_scroll_capture),
            (HotkeyAction::Record, self.hotkey_record),
        ]
    }
}

impl CapoAppDelegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let settings = CapoSettings::load();
        let alloc = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            mtm,
            settings: RefCell::new(settings),
            status_item: RefCell::new(None),
            hotkey_manager: RefCell::new(None),
            overlay_windows: RefCell::new(Vec::new()),
            capture_poll_timer: RefCell::new(None),
            capture_mode: Cell::new(OverlayInitialMode::Snapshot),
            pin_manager: PinManager::new(),
            active_scroll: RefCell::new(None),
            active_recording: RefCell::new(None),
            settings_ctrl: RefCell::new(None),
            toast_panel: RefCell::new(None),
            toast_timer: RefCell::new(None),
            menu_record_item: RefCell::new(None),
        });
        unsafe { msg_send![super(alloc), init] }
    }

    fn setup_single_instance_observer(&self) {
        let center = NSDistributedNotificationCenter::defaultCenter();
        let name = NSString::from_str(SINGLE_INSTANCE_NOTIFICATION);
        unsafe {
            center.addObserver_selector_name_object(
                self,
                sel!(onExternalActivate:),
                Some(&name),
                None,
            );
        }
    }

    fn setup_status_bar_menu(&self) {
        let mtm = self.ivars().mtm;
        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(NSVariableStatusItemLength);

        if let Some(btn) = item.button(mtm) {
            // Prefer native macOS SF Symbol `viewfinder` (available macOS 11+), with clean text fallback
            if let Some(sym) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("viewfinder"),
                Some(&NSString::from_str("Capo")),
            ) {
                sym.setTemplate(true);
                btn.setImage(Some(&sym));
            } else {
                btn.setTitle(&NSString::from_str("Capo"));
            }
        }

        let menu = NSMenu::new(mtm);
        let lang = current_lang();
        let s = self.ivars().settings.borrow();

        let add_item = |title: &str, action: objc2::runtime::Sel| -> Retained<NSMenuItem> {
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
            mi
        };

        add_item(
            &format!(
                "{} ({})",
                lang.pick("区域 / 窗口截图", "Capture Area / Window"),
                s.hotkey_capture.display_string()
            ),
            sel!(menuCapture:),
        );
        add_item(
            &format!(
                "{} ({})",
                lang.pick("剪贴板直接贴图", "Pin from Clipboard"),
                s.hotkey_pin_clipboard.display_string()
            ),
            sel!(menuPinClipboard:),
        );
        add_item(
            &format!(
                "{} ({})",
                lang.pick("滚动长截图", "Scrolling Capture"),
                s.hotkey_scroll_capture.display_string()
            ),
            sel!(menuScrollCapture:),
        );
        let rec_item = add_item("", sel!(menuRecord:));
        *self.ivars().menu_record_item.borrow_mut() = Some(rec_item);

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(
            lang.pick("显示 / 隐藏所有贴图", "Show / Hide All Pins"),
            sel!(menuTogglePins:),
        );
        add_item(
            lang.pick("解除所有贴图鼠标穿透", "Disable Click-Through on Pins"),
            sel!(menuUnlockClickThrough:),
        );
        add_item(lang.pick("关闭所有贴图", "Close All Pins"), sel!(menuCloseAllPins:));

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(lang.pick("偏好设置…", "Settings…"), sel!(menuOpenSettings:));
        add_item(lang.pick("检查更新…", "Check for Updates…"), sel!(menuCheckUpdates:));
        add_item(lang.pick("关于 Capo", "About Capo"), sel!(menuAbout:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(lang.pick("退出 Capo", "Quit Capo"), sel!(menuQuit:));

        item.setMenu(Some(&menu));
        *self.ivars().status_item.borrow_mut() = Some(item);
        self.update_record_menu_title(self.ivars().active_recording.borrow().is_some());
    }

    fn toggle_recording(&self) {
        let recording = self.ivars().active_recording.borrow().clone();
        if let Some(recording) = recording {
            recording.stop_now();
        } else {
            self.begin_capture_flow(OverlayInitialMode::RecordPick);
        }
    }

    fn setup_hotkeys(&self) {
        let self_ptr: *const Self = self;
        let mut mgr = GlobalHotkeyManager::new(move |action| {
            let this = unsafe { &*self_ptr };
            match action {
                HotkeyAction::Capture => this.begin_capture_flow(OverlayInitialMode::Snapshot),
                HotkeyAction::PinClipboard => this.pin_from_clipboard(),
                HotkeyAction::ScrollCapture => {
                    this.begin_capture_flow(OverlayInitialMode::ScrollPick)
                }
                HotkeyAction::Record => this.toggle_recording(),
            }
        });

        let bindings = self.ivars().settings.borrow().hotkey_bindings();
        if let Err(error) = mgr.register_all(&bindings) {
            if self.ivars().status_item.borrow().is_none() {
                self.setup_status_bar_menu();
            }
            self.show_toast(&error);
        }
        *self.ivars().hotkey_manager.borrow_mut() = Some(mgr);
    }

    fn reload_after_settings_change(&self, new_settings: &CapoSettings) -> Result<(), String> {
        let previous = self.ivars().settings.borrow().clone();
        let bindings = new_settings.hotkey_bindings();
        let shortcuts_changed = previous.hotkey_bindings() != bindings;
        if shortcuts_changed && let Some(mgr) = self.ivars().hotkey_manager.borrow_mut().as_mut() {
            mgr.register_all(&bindings)?;
        }
        *self.ivars().settings.borrow_mut() = new_settings.clone();
        if previous.language != new_settings.language {
            set_current_lang(new_settings.language.resolve(detect_system_lang()));
        }
        if previous.theme != new_settings.theme {
            set_current_theme_pref(new_settings.theme);
            apply_app_theme(new_settings.theme, self.ivars().mtm);
        }
        if previous.double_click_pin_collapses != new_settings.double_click_pin_collapses {
            self.ivars().pin_manager.set_double_click_collapses(new_settings.double_click_pin_collapses);
        }
        if previous.auto_check_updates != new_settings.auto_check_updates {
            updater_ui::maybe_schedule_daily_auto_check(new_settings.auto_check_updates);
        }
        if shortcuts_changed || previous.language != new_settings.language
            || previous.show_menu_bar_icon != new_settings.show_menu_bar_icon
        {
            if let Some(item) = self.ivars().status_item.borrow_mut().take() {
                NSStatusBar::systemStatusBar().removeStatusItem(&item);
                self.ivars().menu_record_item.borrow_mut().take();
            }
            if new_settings.show_menu_bar_icon {
                self.setup_status_bar_menu();
            }
        }
        Ok(())
    }

    fn set_hotkeys_suspended(&self, suspended: bool) {
        let bindings = self.ivars().settings.borrow().hotkey_bindings();
        if let Some(mgr) = self.ivars().hotkey_manager.borrow_mut().as_mut() {
            if suspended {
                mgr.unregister_all();
            } else if let Err(error) = mgr.register_all(&bindings) {
                self.show_toast(&error);
            }
        }
    }

    fn open_settings_window(&self) {
        let need_create = self.ivars().settings_ctrl.borrow().is_none();
        if need_create {
            let initial = self.ivars().settings.borrow().clone();
            let self_ptr: *const Self = self;
            let ctrl = SettingsWindowController::new(
                initial,
                move |updated| {
                    let this = unsafe { &*self_ptr };
                    this.reload_after_settings_change(updated)
                },
                move |recording| {
                    let this = unsafe { &*self_ptr };
                    this.set_hotkeys_suspended(recording);
                },
                self.ivars().mtm,
            );
            *self.ivars().settings_ctrl.borrow_mut() = Some(ctrl);
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.show();
        }
    }

    /// Initiates screen capture asynchronously without showing any overlay until frames are ready
    /// (preventing macOS 15+ monthly TCC re-auth alerts from getting buried under a fullscreen overlay!).
    fn begin_capture_flow(&self, mode: OverlayInitialMode) {
        if self.ivars().active_scroll.borrow().is_some() {
            self.show_toast(current_lang().pick(
                "请先完成或取消当前长截图",
                "Finish or cancel the current scrolling capture first",
            ));
            return;
        }
        self.ivars().capture_mode.set(mode);
        if self.ivars().capture_poll_timer.borrow().is_some() {
            return;
        }
        self.dismiss_overlays();

        if !has_screen_capture_permission() && !request_screen_capture_permission() {
            self.show_permission_guide();
            return;
        }

        let snap = WindowSnapSnapshot::capture_now();
        let preserve_hdr = self.ivars().settings.borrow().preserve_hdr;
        let rx = capture_all_displays_async(preserve_hdr);
        let snap = RefCell::new(Some(snap));
        let self_ptr: *const Self = self;
        let block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let outcome = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err("捕获通道异常关闭".to_owned()),
            };
            unsafe { timer.as_ref().invalidate() };
            let this = unsafe { &*self_ptr };
            this.ivars().capture_poll_timer.borrow_mut().take();
            match outcome {
                Ok(SendDisplayCaptures(batch)) => {
                    let mut snap = snap.borrow_mut().take().unwrap_or_default();
                    snap.merge_overlay_windows(batch.overlay_windows);
                    this.present_overlays(batch.displays, snap, this.ivars().capture_mode.get());
                }
                Err(err) => {
                    this.show_toast(&err);
                    if err.contains("权限") || err.contains("declined") || err.contains("denied") {
                        this.show_permission_guide();
                    }
                }
            }
        });

        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.016, true, &block)
        };
        *self.ivars().capture_poll_timer.borrow_mut() = Some(timer);
    }

    fn present_overlays(
        &self,
        captures: Vec<crate::platform::capture::DisplayCapture>,
        mut snap: WindowSnapSnapshot,
        mode: OverlayInitialMode,
    ) {
        let mtm = self.ivars().mtm;
        let screens = NSScreen::screens(mtm);
        let mouse_global = NSEvent::mouseLocation();
        let dc_copies = self.ivars().settings.borrow().double_click_selection_copies;

        // macOS 13 fallback (where SCScreenshotManager single-window alpha probing is unavailable):
        // derive the Dock strip from NSScreen.frame vs NSScreen.visibleFrame if no Dock island exists.
        let mut fallback_docks = Vec::new();
        for cap in &captures {
            if snap.has_dock_for_display(cap.cg_bounds) {
                continue;
            }
            if let Some(screen) = screens
                .iter()
                .find(|s| screen_display_id(s) == Some(cap.display_id))
            {
                let f = screen.frame();
                let vf = screen.visibleFrame();
                let bottom_inset = (vf.origin.y - f.origin.y).max(0.0);
                let left_inset = (vf.origin.x - f.origin.x).max(0.0);
                let right_inset = ((f.origin.x + f.size.width) - (vf.origin.x + vf.size.width)).max(0.0);
                let top_inset = ((f.origin.y + f.size.height) - (vf.origin.y + vf.size.height)).max(0.0);
                let dock_rect = if bottom_inset >= 28.0 {
                    Some(Rect::new(
                        cap.cg_bounds.x,
                        cap.cg_bounds.max_y() - bottom_inset,
                        cap.cg_bounds.width,
                        bottom_inset,
                    ))
                } else if left_inset >= 28.0 {
                    Some(Rect::new(
                        cap.cg_bounds.x,
                        cap.cg_bounds.y + top_inset,
                        left_inset,
                        (cap.cg_bounds.height - top_inset).max(28.0),
                    ))
                } else if right_inset >= 28.0 {
                    Some(Rect::new(
                        cap.cg_bounds.max_x() - right_inset,
                        cap.cg_bounds.y + top_inset,
                        right_inset,
                        (cap.cg_bounds.height - top_inset).max(28.0),
                    ))
                } else {
                    None
                };
                if let Some(cg_bounds) = dock_rect {
                    fallback_docks.push(crate::platform::window_snap::SnappableWindow {
                        window_id: 0xD0C0_0000u32.wrapping_add(cap.display_id),
                        owner_pid: 0,
                        owner_name: current_lang().pick("程序坞", "Dock").to_string(),
                        title: String::new(),
                        layer: 20,
                        cg_bounds,
                        is_extracted_chrome: true,
                    });
                }
            }
        }
        if !fallback_docks.is_empty() {
            snap.merge_overlay_windows(fallback_docks);
        }

        let self_ptr: *const Self = self;
        let shared_cb: crate::ui::overlay_view::OverlayActionCallback =
            Rc::new(RefCell::new(Some(Box::new(move |action| {
                let this = unsafe { &*self_ptr };
                this.handle_overlay_action(action);
            }))));

        let mut windows = Vec::new();
        let mut focus_idx: Option<usize> = None;

        for cap in &captures {
            let screen_opt = screens
                .iter()
                .find(|s| screen_display_id(s) == Some(cap.display_id));
            let Some(screen) = screen_opt else {
                continue;
            };
            let sf = screen.frame();
            let ak_rect = Rect::new(sf.origin.x, sf.origin.y, sf.size.width, sf.size.height);
            let candidates = snap.candidates_for_display(cap.cg_bounds);

            let win = CapoOverlayWindow::new(sf, mtm);
            let view = CapoOverlayView::new(
                cap,
                ak_rect,
                candidates,
                mode,
                dc_copies,
                Rc::clone(&shared_cb),
                mtm,
            );
            win.setContentView(Some(&view));

            if mouse_global.x >= sf.origin.x
                && mouse_global.x < sf.origin.x + sf.size.width
                && mouse_global.y >= sf.origin.y
                && mouse_global.y < sf.origin.y + sf.size.height
            {
                focus_idx = Some(windows.len());
            }
            windows.push(win);
        }

        if windows.is_empty() {
            self.show_toast(current_lang().pick("显示器已变更，请重新截图", "Displays changed. Start the capture again."));
            return;
        }

        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);

        for (idx, w) in windows.iter().enumerate() {
            if focus_idx == Some(idx) || (focus_idx.is_none() && idx == 0) {
                w.makeKeyAndOrderFront(None);
                if let Some(cv) = w.contentView() {
                    let _ = w.makeFirstResponder(Some(&cv));
                }
            } else {
                w.orderFrontRegardless();
            }
        }
        *self.ivars().overlay_windows.borrow_mut() = windows;
    }

    fn dismiss_overlays(&self) {
        crate::ui::icons::hide_tooltip();
        let old: Vec<_> = self.ivars().overlay_windows.borrow_mut().drain(..).collect();
        for w in old {
            // Explicitly detach contentView so frozen multi-display 5K CGImages release immediately
            w.orderOut(None);
            w.setContentView(None);
        }
    }

    fn handle_overlay_action(&self, action: OverlayAction) {
        let lang = current_lang();
        if !matches!(action, OverlayAction::ExportFailed) {
            self.dismiss_overlays();
        }
        match action {
            OverlayAction::Copy(img) => {
                if copy_cgimage_to_pasteboard(&img) {
                    self.show_toast(lang.pick("截图已复制到剪贴板", "Copied screenshot to clipboard"));
                } else {
                    self.show_toast(lang.pick("复制失败", "Copy failed"));
                }
            }
            OverlayAction::Save(img) => {
                self.save_image_with_settings(&img, "Capo");
            }
            OverlayAction::CopyText(text) => {
                if copy_string_to_pasteboard(&text) {
                    let count = text.chars().count();
                    self.show_toast(&format!(
                        "{} ({count} {})",
                        lang.pick("已复制识别文字", "Copied recognized text"),
                        lang.pick("字", "chars")
                    ));
                } else {
                    self.show_toast(lang.pick("复制文字失败", "Failed to copy text"));
                }
            }
            OverlayAction::OpenOcrPanel(ocr) => {
                crate::ui::pin_window::show_ocr_result_panel(&ocr, self.ivars().mtm);
            }
            OverlayAction::Pin {
                image,
                global_appkit_rect,
                backing_scale,
            } => {
                self.spawn_pin(image, global_appkit_rect, backing_scale);
            }
            OverlayAction::CopyColor(color_str) => {
                if copy_string_to_pasteboard(&color_str) {
                    self.show_toast(&format!("{} {color_str}", lang.pick("已复制色值", "Copied color")));
                } else {
                    self.show_toast(lang.pick("复制色值失败", "Could not copy the color"));
                }
            }
            OverlayAction::StartScrollCapture {
                display_id,
                local_rect,
                global_appkit_rect,
                backing_scale,
            } => {
                self.start_scrolling_capture(
                    display_id,
                    local_rect,
                    global_appkit_rect,
                    backing_scale,
                );
            }
            OverlayAction::StartRecording {
                display_id,
                local_rect,
                global_appkit_rect,
                backing_scale,
            } => {
                self.start_recording(display_id, local_rect, global_appkit_rect, backing_scale);
            }
            OverlayAction::ExportFailed => self.show_toast(lang.pick(
                "无法生成图片，请调整选区后重试", "Could not render the image. Adjust the selection and try again.",
            )),
            OverlayAction::Cancel => {}
        }
    }

    fn save_image_with_settings(&self, img: &CGImage, prefix: &str) {
        let (dir, fmt, q) = {
            let s = self.ivars().settings.borrow();
            (s.save_directory.clone(), s.export_format, s.jpeg_quality)
        };
        match save_timestamped_cgimage(img, &dir, prefix, fmt, q) {
            Ok(path) => {
                let lang = current_lang();
                let fname = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(lang.pick("已保存", "Saved"));
                self.show_toast(&format!("{} {fname}", lang.pick("已保存", "Saved")));
            }
            Err(e) => self.show_toast(&e),
        }
    }

    fn spawn_pin(&self, image: CFRetained<CGImage>, rect: Rect, backing_scale: f64) {
        let collapse = self.ivars().settings.borrow().double_click_pin_collapses;
        let self_ptr: *const Self = self;
        self.ivars().pin_manager.create_pin(
            image,
            rect,
            backing_scale,
            collapse,
            move |msg| unsafe { (&*self_ptr).show_toast(msg) },
            self.ivars().mtm,
        );
    }

    fn pin_from_clipboard(&self) {
        let lang = current_lang();
        let Some(content) = read_pasteboard_for_pin() else {
            self.show_toast(lang.pick("剪贴板中没有图片或文字", "Clipboard has no image or text"));
            return;
        };
        let img = match content {
            ClipboardPinContent::Image(cg) => cg,
            ClipboardPinContent::Text(txt) => match render_text_card_cgimage(&txt) {
                Some(cg) => cg,
                None => {
                    self.show_toast(lang.pick("无法渲染剪贴板文字卡片", "Failed to render text card"));
                    return;
                }
            },
        };
        let mtm = self.ivars().mtm;
        let screen = screen_under_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm));
        let bs = screen.as_ref().map(|s| s.backingScaleFactor()).unwrap_or(2.0);
        let vf = screen
            .map(|s| s.visibleFrame())
            .unwrap_or_else(|| CGRect::new(CGPoint::new(100.0, 100.0), CGSize::new(1200.0, 800.0)));

        let visible = Rect::new(vf.origin.x, vf.origin.y, vf.size.width, vf.size.height);
        let size = fitted_pin_size(&img, bs, visible.width * 0.8, visible.height * 0.8);
        let rect = Rect::new(visible.mid_x() - size.0 * 0.5, visible.mid_y() - size.1 * 0.5, size.0, size.1);
        self.spawn_pin(img, rect, bs);
    }

    fn start_scrolling_capture(
        &self,
        display_id: CGDirectDisplayID,
        local_rect: Rect,
        global_appkit_rect: Rect,
        backing_scale: f64,
    ) {
        let auto_scroll = self.ivars().settings.borrow().auto_scroll_capture;
        let self_ptr: *const Self = self;
        match ScrollingCaptureController::start(
            display_id,
            local_rect,
            global_appkit_rect,
            backing_scale,
            auto_scroll,
            move |action| {
                let this = unsafe { &*self_ptr };
                *this.ivars().active_scroll.borrow_mut() = None;
                match action {
                    ScrollFinishAction::Copy(cg) => {
                        if copy_cgimage_to_pasteboard(&cg) {
                            this.show_toast(current_lang().pick(
                                "长截图已复制到剪贴板",
                                "Copied long screenshot to clipboard",
                            ));
                        } else {
                            this.show_toast(current_lang().pick("复制长截图失败", "Could not copy the scrolling capture"));
                        }
                    }
                    ScrollFinishAction::Save(cg) => {
                        this.save_image_with_settings(&cg, "Capo_Scroll");
                    }
                    ScrollFinishAction::Pin(cg, bs) => {
                        let mtm = this.ivars().mtm;
                        let screen = NSScreen::screens(mtm).iter()
                            .find(|s| screen_display_id(s) == Some(display_id))
                            .or_else(|| NSScreen::mainScreen(mtm));
                        let Some(screen) = screen else {
                            this.show_toast(current_lang().pick("没有可用于贴图的显示器", "No display available for the pin"));
                            return;
                        };
                        let vf = screen.visibleFrame();
                        let visible = Rect::new(vf.origin.x, vf.origin.y, vf.size.width, vf.size.height);
                        let (w, h) = fitted_pin_size(&cg, bs, visible.width.min(620.0), visible.height.min(760.0));
                        let rect = Rect::new(global_appkit_rect.x, global_appkit_rect.max_y() - h, w, h)
                            .clamp_within(visible);
                        this.spawn_pin(cg, rect, bs);
                    }
                    ScrollFinishAction::Cancel => {}
                }
            },
            self.ivars().mtm,
        ) {
            Ok(ctrl) => {
                *self.ivars().active_scroll.borrow_mut() = Some(ctrl);
            }
            Err(e) => self.show_toast(&e),
        }
    }

    fn start_recording(
        &self,
        display_id: CGDirectDisplayID,
        local_rect: Rect,
        global_appkit_rect: Rect,
        backing_scale: f64,
    ) {
        if self.ivars().active_recording.borrow().is_some() {
            self.show_toast(current_lang().pick(
                "已有录制正在进行或保存",
                "Another recording is in progress or being saved",
            ));
            return;
        }
        let opts = {
            let s = self.ivars().settings.borrow();
            let ext = match s.recording_format {
                RecordingFormat::Mp4 => "mp4",
                RecordingFormat::Gif => "gif",
            };
            let output_path = timestamped_output_path(&s.save_directory, "Capo_Rec", ext);
            RecordingOptions {
                display_id,
                source_rect_points: local_rect,
                backing_scale,
                format: s.recording_format,
                fps: s.recording_fps,
                use_hevc: s.recording_use_hevc,
                capture_system_audio: s.recording_capture_system_audio,
                capture_microphone: s.recording_capture_microphone,
                output_path,
            }
        };

        let self_ptr: *const Self = self;
        match RecordingHudController::start(
            opts,
            global_appkit_rect,
            move |ev| {
                let this = unsafe { &*self_ptr };
                *this.ivars().active_recording.borrow_mut() = None;
                this.update_record_menu_title(false);
                match ev {
                    RecordingFinishEvent::Saved(path, fmt, reason) => {
                        let lang = current_lang();
                        let message = match reason {
                            RecordingStopReason::GifFrameLimit => match lang {
                                Lang::Zh => format!("已达 {GIF_FRAME_LIMIT} 帧上限，GIF 已保存"),
                                Lang::En => format!("GIF saved at the {GIF_FRAME_LIMIT}-frame limit"),
                            },
                            RecordingStopReason::CaptureInterrupted => lang.pick(
                                "屏幕采集已中断，已保存收到的内容", "Capture interrupted. The captured portion was saved.",
                            ).to_owned(),
                            RecordingStopReason::MissingAudioSamples => lang.pick(
                                "视频已保存，部分所选音轨未收到音频", "Video saved. A selected audio track received no samples.",
                            ).to_owned(),
                            RecordingStopReason::GifMemoryLimit => lang.pick(
                                "已达 GIF 内存上限，录制已保存", "GIF saved at its memory limit",
                            ).to_owned(),
                            RecordingStopReason::UserStopped => {
                                let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("Capo");
                                format!("{}: {fname}", lang.pick("录制已保存", "Saved recording"))
                            }
                        };
                        this.show_toast(&message);
                        show_recording_preview(&path, fmt, this.ivars().mtm);
                    }
                    RecordingFinishEvent::Error(e) => this.show_toast(&e),
                    RecordingFinishEvent::Cancelled => {
                        this.show_toast(current_lang().pick("已取消录制", "Recording discarded"))
                    }
                }
            },
            self.ivars().mtm,
        ) {
            Ok(ctrl) => {
                *self.ivars().active_recording.borrow_mut() = Some(ctrl);
                self.update_record_menu_title(true);
            }
            Err(e) => self.show_toast(&e),
        }
    }

    fn update_record_menu_title(&self, recording: bool) {
        if let Some(ref item) = *self.ivars().menu_record_item.borrow() {
            let hk = self.ivars().settings.borrow().hotkey_record.display_string();
            let lang = current_lang();
            let title = if recording {
                format!("⏹ {} ({hk})", lang.pick("停止当前录制", "Stop Recording"))
            } else {
                format!("{} ({hk})", lang.pick("录制屏幕 / GIF", "Record Screen / GIF"))
            };
            item.setTitle(&NSString::from_str(&title));
        }
    }

    fn show_permission_guide(&self) {
        let mtm = self.ivars().mtm;
        let lang = current_lang();
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);

        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Informational);
        alert.setMessageText(&NSString::from_str(lang.pick(
            "需要「屏幕与系统音频录制」权限",
            "Screen & System Audio Recording Permission Required",
        )));
        alert.setInformativeText(&NSString::from_str(lang.pick(
            "请在「系统设置 → 隐私与安全性 → 屏幕与系统音频录制」中开启 Capo。\n\n提示：若 Capo 刚刚更新或重新编译（ad-hoc 签名），请先取消勾选 Capo 再重新勾选，即可恢复权限。",
            "Enable Capo in System Settings → Privacy & Security → Screen & System Audio Recording.\n\nTip: After an ad-hoc upgrade/rebuild, uncheck and re-check Capo to refresh TCC authorization.",
        )));
        alert.addButtonWithTitle(&NSString::from_str(lang.pick("打开系统设置", "Open System Settings")));
        alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
        if alert.runModal() == NSAlertFirstButtonReturn {
            open_screen_capture_settings();
        }
    }

    /// Shows a crisp, non-blocking floating Liquid Glass toast banner near top-center of the active display.
    pub fn show_toast(&self, msg: &str) {
        let mtm = self.ivars().mtm;
        if let Some(old) = self.ivars().toast_timer.borrow_mut().take() {
            old.invalidate();
        }
        if let Some(old_panel) = self.ivars().toast_panel.borrow_mut().take() {
            old_panel.orderOut(None);
        }

        let screen = screen_under_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm));
        let vf = screen
            .map(|s| s.visibleFrame())
            .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1440.0, 900.0)));
        let w = (msg.chars().count() as f64 * 12.5 + 48.0).clamp(180.0, 460.0);
        let h = 38.0;
        let frame = CGRect::new(
            CGPoint::new(
                vf.origin.x + (vf.size.width - w) * 0.5,
                vf.origin.y + vf.size.height - h - 26.0,
            ),
            CGSize::new(w, h),
        );

        let panel: Retained<NSPanel> = unsafe {
            msg_send![
                mtm.alloc::<NSPanel>(),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setIgnoresMouseEvents(true);
        panel.setLevel(1002);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let root = NSView::initWithFrame(
            mtm.alloc::<NSView>(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)),
        );
        let bg = create_floating_capsule_backdrop(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)),
            12.0,
            mtm,
        );
        root.addSubview(&bg);

        let dark = is_dark_effective(mtm);
        let label = NSTextField::labelWithString(&NSString::from_str(msg), mtm);
        label.setFrame(CGRect::new(CGPoint::new(12.0, 9.0), CGSize::new(w - 24.0, 20.0)));
        label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        let text_col = if dark {
            NSColor::whiteColor()
        } else {
            NSColor::labelColor()
        };
        label.setTextColor(Some(&text_col));
        label.setAlignment(NSTextAlignment::Center);
        root.addSubview(&label);

        panel.setContentView(Some(&root));
        panel.orderFrontRegardless();
        *self.ivars().toast_panel.borrow_mut() = Some(panel);

        let self_ptr: *const Self = self;
        let block = RcBlock::new(move |_t: std::ptr::NonNull<NSTimer>| {
            let this = unsafe { &*self_ptr };
            if let Some(p) = this.ivars().toast_panel.borrow_mut().take() {
                p.orderOut(None);
            }
            *this.ivars().toast_timer.borrow_mut() = None;
        });
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.8, false, &block)
        };
        *self.ivars().toast_timer.borrow_mut() = Some(timer);
    }
}

fn fitted_pin_size(image: &CGImage, backing_scale: f64, max_width: f64, max_height: f64) -> (f64, f64) {
    let w = CGImage::width(Some(image)) as f64 / backing_scale;
    let h = CGImage::height(Some(image)) as f64 / backing_scale;
    let factor = (max_width / w).min(max_height / h).min(1.0);
    ((w * factor).max(1.0), (h * factor).max(1.0))
}

fn screen_display_id(screen: &NSScreen) -> Option<CGDirectDisplayID> {
    let desc = screen.deviceDescription();
    let key = NSString::from_str("NSScreenNumber");
    let val = desc.objectForKey(&key)?;
    let num = val.downcast::<NSNumber>().ok()?;
    Some(num.unsignedIntValue())
}

fn screen_under_mouse(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
    let mouse = NSEvent::mouseLocation();
    NSScreen::screens(mtm).iter().find(|s| {
        let f = s.frame();
        mouse.x >= f.origin.x
            && mouse.x < f.origin.x + f.size.width
            && mouse.y >= f.origin.y
            && mouse.y < f.origin.y + f.size.height
    })
}
