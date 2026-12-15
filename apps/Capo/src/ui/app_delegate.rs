//! Capo central application delegate:
//! - `LSUIElement` menu-bar resident controller (`NSStatusItem` + zero Dock icon)
//! - Zero-Accessibility Carbon global hotkey dispatcher (`⌥A`, `⌥S`, `⌥L`, `⌥R`)
//! - Anti-deadlock async ScreenCaptureKit capture coordinator (only displays overlays AFTER frames arrive)
//! - Coordinates static Snapshot, PinManager, ScrollingCaptureController, RecordingHudController, Settings, and Auto-Updater

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSApplicationTerminateReply, NSBackingStoreType, NSBitmapImageRep,
    NSCalibratedRGBColorSpace, NSColor, NSEvent, NSFont, NSGraphicsContext, NSImage, NSMenu,
    NSMenuDelegate, NSMenuItem, NSPanel, NSScreen, NSStatusBar, NSStatusItem, NSTextAlignment,
    NSTextField, NSVariableStatusItemLength, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext, CGDirectDisplayID, CGImage};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNumber, NSObject, NSObjectProtocol,
    NSString, NSTimer,
};

use crate::core::geometry::Rect;
use crate::core::settings::{CapoSettings, current_lang, set_current_lang, set_current_theme_pref};
use crate::platform::capture::{
    capture_all_displays_blocking, has_screen_capture_permission, open_screen_capture_settings,
    request_screen_capture_permission,
};
use crate::platform::hotkey::{GlobalHotkeyManager, HotkeyAction};
use crate::platform::pasteboard::{
    ClipboardPinContent, copy_cgimage_to_pasteboard, copy_string_to_pasteboard,
    read_pasteboard_for_pin, render_text_card_cgimage, save_timestamped_cgimage,
};
use crate::platform::window_snap::{SnapProvider, WindowSnapSnapshot};
use crate::ui::glass::{
    apply_app_theme, create_floating_capsule_backdrop, detect_system_lang, is_dark_effective,
};
use crate::ui::overlay_view::{CapoOverlayView, OverlayAction, OverlayInitialMode};
use crate::ui::overlay_window::CapoOverlayWindow;
use crate::ui::pin_window::PinManager;
use crate::ui::recording_hud::{RecordingHudController, previews_allow_quit};
use crate::ui::scrolling_hud::{ScrollFinishAction, ScrollingCaptureController};
use crate::ui::settings_window::SettingsWindowController;
use crate::ui::updater_ui;

mod overlay_session;
mod picker;
mod recording;

/// Deliver a background result on the main queue, including while AppKit is tracking input.
fn in_background<T: Send + 'static>(
    mtm: MainThreadMarker,
    work: impl FnOnce() -> T + Send + 'static,
    did_finish: impl FnOnce(T) + 'static,
) {
    let completion = MainThreadBound::new(did_finish, mtm);
    std::thread::spawn(move || {
        let result = objc2::rc::autoreleasepool(|_| work());
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main queue");
            completion.into_inner(mtm)(result);
        });
    });
}

pub const SINGLE_INSTANCE_NOTIFICATION: &str = "dev.capo.app.activateSettings";

pub struct AppDelegateIvars {
    mtm: MainThreadMarker,
    settings: RefCell<CapoSettings>,
    status_item: RefCell<Option<Retained<NSStatusItem>>>,
    hotkey_manager: RefCell<Option<GlobalHotkeyManager>>,

    /// Active per-display capture overlay windows
    overlay_windows: RefCell<Vec<Retained<CapoOverlayWindow>>>,
    loading_picker: Cell<bool>,
    capture_mode: Cell<OverlayInitialMode>,
    changing_capture: Cell<bool>,
    /// Key overlay to restore when the user returns from Screen Recording settings.
    suspended_overlay: RefCell<Option<Retained<CapoOverlayWindow>>>,

    pin_manager: PinManager,
    active_scroll: RefCell<Option<Retained<ScrollingCaptureController>>>,
    starting_recording: Cell<bool>,
    active_recording: RefCell<Option<Retained<RecordingHudController>>>,
    settings_ctrl: RefCell<Option<Retained<SettingsWindowController>>>,

    toast_panel: RefCell<Option<Retained<NSPanel>>>,
    toast_timer: RefCell<Option<Retained<NSTimer>>>,
    quick_ocr_timer: RefCell<Option<Retained<NSTimer>>>,
    quick_ocr_seq: Cell<u64>,
    _pressure: mistkit::memory::PressureWatch,
    menu_record_item: RefCell<Option<Retained<NSMenuItem>>>,
    menu_record_controls: RefCell<Option<Retained<NSMenuItem>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub struct CapoAppDelegate;

    unsafe impl NSObjectProtocol for CapoAppDelegate {}

    unsafe impl NSMenuDelegate for CapoAppDelegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, _menu: &NSMenu) {
            self.update_recording_menu();
        }
    }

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
            crate::platform::capture::prewarm_still_display_descriptors();
            crate::platform::pasteboard::maintain_recording_files();

            // Opt-in daily background update check (default OFF -> zero background network traffic).
            updater_ui::maybe_schedule_daily_auto_check(auto_upd);
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _app: &NSApplication, _visible: bool) -> bool {
            if !self.resume_suspended_overlay() { self.open_settings_window(); }
            true
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            let lang = current_lang();
            if self.ivars().starting_recording.get() || self.ivars().active_recording.borrow().is_some() {
                self.show_toast(lang.pick("请先结束录制，等到预览出现后再退出", "Finish the recording and wait for its preview before quitting"));
                return NSApplicationTerminateReply::TerminateCancel;
            }
            if self.ivars().active_scroll.borrow().is_some() {
                self.show_toast(lang.pick("请先保存或取消长截图，再退出 Capo", "Save or cancel the scrolling capture before quitting Capo"));
                return NSApplicationTerminateReply::TerminateCancel;
            }
            // A discard confirmation can run a nested AppKit event loop and deliver hotkeys.
            if previews_allow_quit()
                && !self.ivars().starting_recording.get()
                && self.ivars().active_recording.borrow().is_none()
                && self.ivars().active_scroll.borrow().is_none()
            {
                self.cancel_quick_ocr();
                NSApplicationTerminateReply::TerminateNow
            } else {
                NSApplicationTerminateReply::TerminateCancel
            }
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

        #[unsafe(method(menuCaptureOcr:))]
        fn menu_capture_ocr(&self, _sender: Option<&AnyObject>) {
            self.begin_capture_flow(OverlayInitialMode::OcrPick);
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

        #[unsafe(method(menuToggleRecordingControls:))]
        fn menu_toggle_recording_controls(&self, _sender: Option<&AnyObject>) {
            if let Some(hud) = self.ivars().active_recording.borrow().as_ref()
                && let Some(visible) = hud.controls_visible()
            {
                hud.set_controls_visible(!visible);
            }
            self.update_recording_menu();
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
            if !self.resume_suspended_overlay() { self.open_settings_window(); }
        }
    }
);

impl CapoSettings {
    fn hotkey_bindings(&self) -> [(HotkeyAction, crate::core::settings::HotkeySpec); 5] {
        [
            (HotkeyAction::Capture, self.hotkey_capture),
            (HotkeyAction::Ocr, self.hotkey_ocr),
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
            loading_picker: Cell::new(false),
            capture_mode: Cell::new(OverlayInitialMode::Snapshot),
            changing_capture: Cell::new(false),
            suspended_overlay: RefCell::new(None),
            pin_manager: PinManager::new(),
            active_scroll: RefCell::new(None),
            starting_recording: Cell::new(false),
            active_recording: RefCell::new(None),
            settings_ctrl: RefCell::new(None),
            toast_panel: RefCell::new(None),
            toast_timer: RefCell::new(None),
            quick_ocr_timer: RefCell::new(None),
            quick_ocr_seq: Cell::new(0),
            _pressure: mistkit::memory::PressureWatch::new(
                mtm,
                crate::ui::icons::release_idle_images,
            ),
            menu_record_item: RefCell::new(None),
            menu_record_controls: RefCell::new(None),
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
                lang.pick("截图文字识别 (OCR)", "Capture Text (OCR)"),
                s.hotkey_ocr.display_string()
            ),
            sel!(menuCaptureOcr:),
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
        *self.ivars().menu_record_controls.borrow_mut() =
            Some(add_item("", sel!(menuToggleRecordingControls:)));

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(
            lang.pick("显示 / 隐藏所有贴图", "Show / Hide All Pins"),
            sel!(menuTogglePins:),
        );
        add_item(
            lang.pick("解除所有贴图鼠标穿透", "Disable Click-Through on Pins"),
            sel!(menuUnlockClickThrough:),
        );
        add_item(
            lang.pick("关闭所有贴图", "Close All Pins"),
            sel!(menuCloseAllPins:),
        );

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(lang.pick("偏好设置…", "Settings…"), sel!(menuOpenSettings:));
        add_item(
            lang.pick("检查更新…", "Check for Updates…"),
            sel!(menuCheckUpdates:),
        );
        add_item(lang.pick("关于 Capo", "About Capo"), sel!(menuAbout:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(lang.pick("退出 Capo", "Quit Capo"), sel!(menuQuit:));

        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        item.setMenu(Some(&menu));
        *self.ivars().status_item.borrow_mut() = Some(item);
        self.update_recording_menu();
    }

    fn toggle_recording(&self) {
        let recording = self.ivars().active_recording.borrow().clone();
        if let Some(recording) = recording {
            recording.stop_now();
        } else if self.ivars().starting_recording.get() {
            self.show_toast(current_lang().pick("正在启动录制…", "Starting recording…"));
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
                HotkeyAction::Ocr => this.begin_capture_flow(OverlayInitialMode::OcrPick),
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
            self.ivars()
                .pin_manager
                .set_double_click_collapses(new_settings.double_click_pin_collapses);
        }
        if previous.auto_check_updates != new_settings.auto_check_updates {
            updater_ui::maybe_schedule_daily_auto_check(new_settings.auto_check_updates);
        }
        if shortcuts_changed
            || previous.language != new_settings.language
            || previous.show_menu_bar_icon != new_settings.show_menu_bar_icon
        {
            if let Some(item) = self.ivars().status_item.borrow_mut().take() {
                NSStatusBar::systemStatusBar().removeStatusItem(&item);
                self.ivars().menu_record_item.borrow_mut().take();
                self.ivars().menu_record_controls.borrow_mut().take();
            }
            if new_settings.show_menu_bar_icon {
                self.setup_status_bar_menu();
            } else if let Some(hud) = self.ivars().active_recording.borrow().as_ref() {
                // Keep pause and resume reachable when the menu bar command goes away.
                hud.set_controls_visible(true);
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
            let owner = objc2::rc::Weak::new(self);
            let shortcuts = owner.clone();
            let close = owner.clone();
            let ctrl = SettingsWindowController::new(
                initial,
                move |updated| {
                    owner
                        .load()
                        .ok_or("Capo has exited")?
                        .reload_after_settings_change(updated)
                },
                move |recording| {
                    if let Some(owner) = shortcuts.load() {
                        owner.set_hotkeys_suspended(recording);
                    }
                },
                move || {
                    if let Some(owner) = close.load() {
                        owner.ivars().settings_ctrl.take();
                    }
                    mistkit::memory::release_unused_pages();
                },
                self.ivars().mtm,
            );
            *self.ivars().settings_ctrl.borrow_mut() = Some(ctrl);
        }
        let controller = self.ivars().settings_ctrl.borrow().clone();
        if let Some(ctrl) = controller {
            ctrl.show();
        }
    }

    /// Initiates screen capture asynchronously without showing any overlay until frames are ready
    /// (preventing macOS 15+ monthly TCC re-auth alerts from getting buried under a fullscreen overlay!).
    fn begin_capture_flow(&self, mode: OverlayInitialMode) {
        if self.resume_suspended_overlay() {
            return;
        }
        if self.ivars().active_scroll.borrow().is_some() {
            self.show_toast(current_lang().pick(
                "请先完成或取消当前长截图",
                "Finish or cancel the current scrolling capture first",
            ));
            return;
        }
        // With no previous document, keep honoring the latest picker hotkey while frames arrive.
        if self.ivars().loading_picker.get() && self.ivars().overlay_windows.borrow().is_empty() {
            self.ivars().capture_mode.set(mode);
            return;
        }
        self.request_capture_change(mode, true, move |this, previous| {
            this.capture_new_picker(mode, previous)
        });
    }

    fn capture_new_picker(
        &self,
        mode: OverlayInitialMode,
        previous: Option<Retained<CapoOverlayWindow>>,
    ) {
        self.ivars().capture_mode.set(mode);
        self.hide_overlays();
        if !has_screen_capture_permission() && !request_screen_capture_permission() {
            let opened_settings = self.show_permission_guide(previous.is_some());
            self.restore_after_capture_error(previous.as_ref(), opened_settings);
            self.ivars().changing_capture.set(false);
            return;
        }

        self.load_picker(previous);
    }

    fn dismiss_overlays(&self) {
        crate::ui::icons::hide_tooltip();
        self.ivars().suspended_overlay.take();
        for window in self.ivars().overlay_windows.take() {
            window.orderOut(None);
            // Detach after the borrow ends. viewDidMoveToWindow invalidates the OCR
            // timer and drops its task without touching a pinned image or ongoing recording.
            window.setContentView(None);
        }
        crate::ui::icons::release_idle_images();
        mistkit::memory::release_unused_pages();
    }

    fn handle_overlay_action(&self, action: OverlayAction) {
        if self.ivars().changing_capture.get() || self.ivars().suspended_overlay.borrow().is_some()
        {
            return;
        }
        let lang = current_lang();
        match action {
            OverlayAction::HoverDisplay(display) => self.resolve_overlay_focus(display, false),
            OverlayAction::CancelFromEmptyDisplay(display) => {
                self.resolve_overlay_focus(display, true)
            }
            OverlayAction::Copy(img) => {
                if copy_cgimage_to_pasteboard(&img) {
                    self.dismiss_overlays();
                    self.show_toast(
                        lang.pick("截图已复制到剪贴板", "Copied screenshot to clipboard"),
                    );
                } else {
                    self.show_toast(lang.pick("复制失败", "Copy failed"));
                }
            }
            OverlayAction::Save(img) => {
                let review = self
                    .ivars()
                    .overlay_windows
                    .borrow()
                    .iter()
                    .any(|w| w.overlay_view().is_some_and(|v| v.is_review()));
                if self.save_image_with_settings(&img, if review { "Capo_Scroll" } else { "Capo" })
                {
                    self.dismiss_overlays();
                }
            }
            OverlayAction::RecognizeText(img) => {
                self.dismiss_overlays();
                self.run_quick_ocr(img);
            }
            OverlayAction::CopyText(text) => {
                if copy_string_to_pasteboard(&text) {
                    self.dismiss_overlays();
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
                self.dismiss_overlays();
                crate::ui::pin_window::show_ocr_result_panel(&ocr, self.ivars().mtm);
            }
            OverlayAction::Pin {
                image,
                global_appkit_rect,
                backing_scale,
            } => {
                self.dismiss_overlays();
                self.spawn_pin(image, global_appkit_rect, backing_scale);
            }
            OverlayAction::CopyColor(color_str) => {
                if copy_string_to_pasteboard(&color_str) {
                    self.dismiss_overlays();
                    self.show_toast(&format!(
                        "{} {color_str}",
                        lang.pick("已复制色值", "Copied color")
                    ));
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
                self.handoff_to_live_capture(OverlayInitialMode::ScrollPick, move |this| {
                    this.start_scrolling_capture(
                        display_id,
                        local_rect,
                        global_appkit_rect,
                        backing_scale,
                    )
                });
            }
            OverlayAction::StartRecording {
                display_id,
                local_rect,
                global_appkit_rect,
                backing_scale,
            } => {
                self.request_capture_change(
                    OverlayInitialMode::RecordPick,
                    false,
                    move |this, previous| {
                        this.start_recording(
                            display_id,
                            local_rect,
                            global_appkit_rect,
                            backing_scale,
                            previous,
                        );
                    },
                );
            }
            OverlayAction::ExportFailed => self.show_toast(lang.pick(
                "无法生成图片，请调整选区后重试",
                "Could not render the image. Adjust the selection and try again.",
            )),
            OverlayAction::Cancel => self.dismiss_overlays(),
        }
    }

    fn cancel_quick_ocr(&self) {
        self.ivars()
            .quick_ocr_seq
            .set(self.ivars().quick_ocr_seq.get().wrapping_add(1));
        if let Some(timer) = self.ivars().quick_ocr_timer.borrow_mut().take() {
            timer.invalidate();
        }
    }

    fn run_quick_ocr(&self, img: CFRetained<CGImage>) {
        self.cancel_quick_ocr();
        let seq = self.ivars().quick_ocr_seq.get();
        let lang = current_lang();
        self.show_toast(lang.pick("正在识别文字…", "Recognizing text…"));
        let task = crate::platform::ocr::start_ocr(img);
        let owner = objc2::rc::Weak::new(self);
        let block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let Some(this) = owner.load() else {
                unsafe { timer.as_ref().invalidate() };
                return;
            };
            if this.ivars().quick_ocr_seq.get() != seq {
                unsafe { timer.as_ref().invalidate() };
                return;
            }
            let outcome = match task.try_recv() {
                Ok(res) => res,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(current_lang()
                    .pick(
                        "文字识别任务异常中断",
                        "Text recognition stopped unexpectedly",
                    )
                    .to_owned()),
            };
            unsafe { timer.as_ref().invalidate() };
            if this.ivars().quick_ocr_seq.get() != seq {
                return;
            }
            this.ivars().quick_ocr_timer.borrow_mut().take();
            let lang = current_lang();
            match outcome {
                Ok(ocr) if !ocr.full_text.trim().is_empty() => {
                    if copy_string_to_pasteboard(&ocr.full_text) {
                        let count = ocr.full_text.chars().count();
                        this.show_toast(&format!(
                            "{} ({count} {})",
                            lang.pick("已复制识别文字", "Copied recognized text"),
                            lang.pick("字", "chars")
                        ));
                    } else {
                        this.show_toast(lang.pick("复制文字失败", "Failed to copy text"));
                    }
                }
                Ok(_) => {
                    this.show_toast(
                        lang.pick("选区内未识别到文字", "No text recognized in selection"),
                    );
                }
                Err(err) => this.show_toast(&err),
            }
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.04, true, &block) };
        *self.ivars().quick_ocr_timer.borrow_mut() = Some(timer);
    }

    fn handoff_to_live_capture(
        &self,
        mode: OverlayInitialMode,
        start: impl Fn(&Self) -> Result<(), String> + 'static,
    ) {
        self.request_capture_change(mode, false, move |this, previous| {
            this.hide_overlays();
            match start(this) {
                Ok(()) => this.dismiss_overlays(),
                Err(error) => {
                    this.restore_overlays(previous.as_deref());
                    this.show_toast(&error);
                }
            }
            this.ivars().changing_capture.set(false);
        });
    }

    fn save_image_with_settings(&self, img: &CGImage, prefix: &str) -> bool {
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
                true
            }
            Err(error) => {
                self.show_toast(&error);
                false
            }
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
                    let panel = objc2_app_kit::NSSavePanel::savePanel(self.ivars().mtm);
                    panel.setMessage(Some(&NSString::from_str(lang.pick(
                        "无法将全文放入一张贴图。可以将完整原文保存为 UTF-8 文本。",
                        "The full text could not fit in one pin. You can save the complete text as UTF-8.",
                    ))));
                    panel.setNameFieldStringValue(&NSString::from_str("Capo_Clipboard.txt"));
                    let dir = self.ivars().settings.borrow().save_directory.clone();
                    panel.setDirectoryURL(
                        objc2_foundation::NSURL::from_directory_path(dir).as_deref(),
                    );
                    #[allow(deprecated)]
                    NSApplication::sharedApplication(self.ivars().mtm)
                        .activateIgnoringOtherApps(true);
                    if panel.runModal() == objc2_app_kit::NSModalResponseOK {
                        let saved = panel.URL().is_some_and(|url| {
                            objc2_foundation::NSData::from_vec(txt.into_bytes())
                                .writeToURL_atomically(&url, true)
                        });
                        self.show_toast(if saved {
                            lang.pick("已保存完整原文", "Full text saved")
                        } else {
                            lang.pick(
                                "无法将原文写入所选位置",
                                "Could not write the text to the selected location",
                            )
                        });
                    }
                    return;
                }
            },
        };
        let mtm = self.ivars().mtm;
        let screen = screen_under_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm));
        let bs = screen
            .as_ref()
            .map(|s| s.backingScaleFactor())
            .unwrap_or(2.0);
        let vf = screen
            .map(|s| s.visibleFrame())
            .unwrap_or_else(|| CGRect::new(CGPoint::new(100.0, 100.0), CGSize::new(1200.0, 800.0)));

        let visible = Rect::new(vf.origin.x, vf.origin.y, vf.size.width, vf.size.height);
        let size = fitted_pin_size(&img, bs, visible.width * 0.8, visible.height * 0.8);
        let rect = Rect::new(
            visible.mid_x() - size.0 * 0.5,
            visible.mid_y() - size.1 * 0.5,
            size.0,
            size.1,
        );
        self.spawn_pin(img, rect, bs);
    }

    fn scroll_screen(&self, display_id: CGDirectDisplayID) -> Option<Retained<NSScreen>> {
        let mtm = self.ivars().mtm;
        NSScreen::screens(mtm)
            .iter()
            .find(|s| screen_display_id(s) == Some(display_id))
            .or_else(|| NSScreen::mainScreen(mtm))
    }

    fn start_scrolling_capture(
        &self,
        display_id: CGDirectDisplayID,
        local_rect: Rect,
        global_appkit_rect: Rect,
        backing_scale: f64,
    ) -> Result<(), String> {
        let auto_scroll = self.ivars().settings.borrow().auto_scroll_capture;
        let owner = objc2::rc::Weak::new(self);
        let ctrl = ScrollingCaptureController::start(
            display_id,
            local_rect,
            global_appkit_rect,
            backing_scale,
            auto_scroll,
            move |action| {
                let Some(this) = owner.load() else {
                    return true;
                };
                let finished = match action {
                    ScrollFinishAction::Review(snapshot) => {
                        let Some(screen) = this.scroll_screen(display_id) else {
                            return false;
                        };
                        let pin_rect = scroll_pin_rect(
                            &snapshot.image,
                            backing_scale,
                            global_appkit_rect,
                            screen.visibleFrame(),
                        );
                        let capture = crate::platform::capture::DisplayCapture {
                            display_id,
                            cg_bounds: local_rect,
                            backing_scale,
                            pixel_width: CGImage::width(Some(&snapshot.image)),
                            pixel_height: CGImage::height(Some(&snapshot.image)),
                            image: snapshot.image,
                        };
                        let dc_copies =
                            this.ivars().settings.borrow().double_click_selection_copies;
                        let Some(win) = CapoOverlayWindow::scroll_editor(
                            screen.visibleFrame(),
                            &capture,
                            pin_rect,
                            snapshot.partial,
                            dc_copies,
                            this.overlay_callback(),
                            this.ivars().mtm,
                        ) else {
                            return false;
                        };
                        this.show_editors(vec![win], 0);
                        true
                    }
                    ScrollFinishAction::Save(cg) => {
                        this.save_image_with_settings(&cg, "Capo_Scroll")
                    }
                    ScrollFinishAction::Pin(cg, bs) => {
                        let Some(screen) = this.scroll_screen(display_id) else {
                            return false;
                        };
                        let rect =
                            scroll_pin_rect(&cg, bs, global_appkit_rect, screen.visibleFrame());
                        this.spawn_pin(cg, rect, bs);
                        true
                    }
                    ScrollFinishAction::Cancel => true,
                };
                if finished {
                    this.ivars().active_scroll.borrow_mut().take();
                }
                finished
            },
            self.ivars().mtm,
        )?;
        *self.ivars().active_scroll.borrow_mut() = Some(ctrl);
        Ok(())
    }

    fn update_recording_menu(&self) {
        let recording = self.ivars().active_recording.borrow();
        let lang = current_lang();
        if let Some(status_item) = self.ivars().status_item.borrow().as_ref()
            && let Some(btn) = status_item.button(self.ivars().mtm)
        {
            if recording.is_some() {
                if let Some(icon) = recording_menubar_icon() {
                    btn.setImage(Some(&icon));
                    btn.setContentTintColor(None);
                }
            } else if let Some(sym) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("viewfinder"),
                Some(&NSString::from_str("Capo")),
            ) {
                sym.setTemplate(true);
                btn.setImage(Some(&sym));
                btn.setContentTintColor(None);
            }
        }
        if let Some(item) = self.ivars().menu_record_controls.borrow().as_ref() {
            let visible = recording.as_ref().and_then(|hud| hud.controls_visible());
            item.setHidden(visible.is_none());
            if let Some(visible) = visible {
                let title = if visible {
                    lang.pick("隐藏录制工具条", "Hide Recording Controls")
                } else {
                    lang.pick("显示录制工具条", "Show Recording Controls")
                };
                item.setTitle(&NSString::from_str(title));
            }
        }
        if let Some(ref item) = *self.ivars().menu_record_item.borrow() {
            let hk = self
                .ivars()
                .settings
                .borrow()
                .hotkey_record
                .display_string();
            let title = if recording.is_some() {
                format!(
                    "{} ({hk})",
                    lang.pick("结束录制并预览", "End Recording and Preview")
                )
            } else if self.ivars().starting_recording.get() {
                lang.pick("正在启动录制…", "Starting recording…").into()
            } else {
                format!(
                    "{} ({hk})",
                    lang.pick("录制屏幕 / GIF", "Record Screen / GIF")
                )
            };
            item.setTitle(&NSString::from_str(&title));
        }
    }

    fn show_permission_guide(&self, has_editor: bool) -> bool {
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
        let guide = lang.pick(
            "请在「系统设置 → 隐私与安全性 → 屏幕与系统音频录制」中开启 Capo。\n\n提示：若 Capo 刚刚更新或重新编译（ad-hoc 签名），请先取消勾选 Capo 再重新勾选，即可恢复权限。",
            "Enable Capo in System Settings → Privacy & Security → Screen & System Audio Recording.\n\nTip: After an ad-hoc upgrade/rebuild, uncheck and re-check Capo to refresh TCC authorization.",
        );
        let resume_hint = if has_editor {
            lang.pick(
            "\n\n原截图已保留。按截图快捷键、选择菜单中的截图，或重新打开 Capo 即可继续编辑。",
            "\n\nYour screenshot is still available. Use the capture shortcut or menu item, or reopen Capo to continue editing.",
        )
        } else {
            ""
        };
        alert.setInformativeText(&NSString::from_str(&format!("{guide}{resume_hint}")));
        alert.addButtonWithTitle(&NSString::from_str(
            lang.pick("打开系统设置", "Open System Settings"),
        ));
        alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
        alert.runModal() == NSAlertFirstButtonReturn && open_screen_capture_settings()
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
        label.setFrame(CGRect::new(
            CGPoint::new(12.0, 9.0),
            CGSize::new(w - 24.0, 20.0),
        ));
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
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.8, false, &block) };
        *self.ivars().toast_timer.borrow_mut() = Some(timer);
    }
}

fn recording_menubar_icon() -> Option<Retained<NSImage>> {
    const PT: f64 = 18.0;
    const SCALE: f64 = 2.0;
    let px = (PT * SCALE) as isize;
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px,
            px,
            8,
            4,
            true,
            false,
            NSCalibratedRGBColorSpace,
            0,
            0,
        )
    }?;
    rep.setSize(CGSize::new(PT, PT));
    let gctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&gctx));
    let cg = gctx.CGContext();
    // Subtle white ring keeps the vivid red dot crisp on blue, dark, or light menu bars.
    let ring = CGColor::new_srgb(1.0, 1.0, 1.0, 0.92);
    CGContext::set_stroke_color_with_color(Some(&cg), Some(&ring));
    CGContext::set_line_width(Some(&cg), 1.6);
    CGContext::stroke_ellipse_in_rect(
        Some(&cg),
        CGRect::new(CGPoint::new(2.5, 2.5), CGSize::new(13.0, 13.0)),
    );
    let red = CGColor::new_srgb(0.98, 0.24, 0.22, 1.0);
    CGContext::set_fill_color_with_color(Some(&cg), Some(&red));
    CGContext::fill_ellipse_in_rect(
        Some(&cg),
        CGRect::new(CGPoint::new(4.6, 4.6), CGSize::new(8.8, 8.8)),
    );
    NSGraphicsContext::restoreGraphicsState_class();
    let img = NSImage::initWithSize(NSImage::alloc(), CGSize::new(PT, PT));
    img.addRepresentation(&rep);
    img.setTemplate(false);
    Some(img)
}

fn scroll_pin_rect(image: &CGImage, scale: f64, anchor: Rect, vf: CGRect) -> Rect {
    let visible = Rect::new(vf.origin.x, vf.origin.y, vf.size.width, vf.size.height);
    let (w, h) = fitted_pin_size(
        image,
        scale,
        visible.width.min(620.),
        visible.height.min(760.),
    );
    Rect::new(anchor.x, anchor.max_y() - h, w, h).clamp_within(visible)
}

fn fitted_pin_size(
    image: &CGImage,
    backing_scale: f64,
    max_width: f64,
    max_height: f64,
) -> (f64, f64) {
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
