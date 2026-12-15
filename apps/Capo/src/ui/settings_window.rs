//! Native macOS Settings window for Capo (MistHub-inspired live bilingual i18n + Light/Dark/Auto theme):
//! - Native `NSSegmentedControl` for Language (Auto / 中文 / English) & Appearance (Auto / Light / Dark)
//!   applying immediately without restart
//! - Screen Recording TCC permission status card + one-click System Settings jump & refresh
//! - Interactive global hotkey recorder via `sendEvent:` (captures ⌘/⌥/⌃/⇧ combos & F1–F20 cleanly)
//! - Export format, Display P3 / experimental HDR, save directory, scrolling & recording options, LaunchAgent

use std::cell::{Cell, RefCell};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSApplication, NSBackingStoreType, NSBezelStyle, NSButton, NSButtonType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventModifierFlags, NSEventType,
    NSFont, NSOpenPanel, NSPopUpButton, NSScreen, NSSegmentStyle, NSSegmentedControl, NSTextField,
    NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString};

use crate::core::settings::{
    CapoSettings, ExportImageFormat, HotkeySpec, LanguagePref, RecordingFormat, RecordingQuality,
    ThemePref, current_lang, is_function_keycode,
};
use crate::platform::autostart;
use crate::platform::capture::{
    has_screen_capture_permission, open_accessibility_settings, open_screen_capture_settings,
};

const TAG_REC_CAPTURE: isize = 10;
const TAG_REC_PIN: isize = 11;
const TAG_REC_SCROLL: isize = 12;
const TAG_REC_RECORD: isize = 13;
const TAG_REC_OCR: isize = 14;
const ORIGINAL_FRAME_RATES: [u32; 3] = [60, 30, 15];

type HotkeyRecordedCallback = RefCell<Option<Box<dyn Fn(Option<HotkeySpec>)>>>;
type SettingsChangedCallback = RefCell<Option<Box<dyn Fn(&CapoSettings) -> Result<(), String>>>>;
type RecordingToggleCallback = RefCell<Option<Box<dyn Fn(bool)>>>;

struct HotkeyCaptureWindowIvars {
    on_key: HotkeyRecordedCallback,
    recording_slot: Cell<Option<isize>>,
}

define_class!(
    /// Settings window subclass that intercepts `sendEvent:` for KeyDown ONLY while recording a new shortcut,
    /// ensuring `⌘`/`⌥`/`⌃`/`⇧` combos and `F1–F20` are captured before `performKeyEquivalent:` can swallow them.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HotkeyCaptureWindowIvars]
    struct CapoSettingsWindow;

    unsafe impl NSObjectProtocol for CapoSettingsWindow {}

    impl CapoSettingsWindow {
        #[unsafe(method(resignKeyWindow))]
        fn resign_key_window(&self) {
            if self.ivars().recording_slot.get().is_some() && let Some(cb) = self.ivars().on_key.borrow().as_ref() {
                cb(None);
            }
            let _: () = unsafe { msg_send![super(self), resignKeyWindow] };
        }

        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            if self.ivars().recording_slot.get().is_some()
                && event.r#type() == NSEventType::KeyDown
            {
                let code = event.keyCode() as u32;
                if code == 53 {
                    if let Some(ref cb) = *self.ivars().on_key.borrow() {
                        cb(None);
                    }
                    return;
                }
                let mods = event.modifierFlags();
                let cmd = mods.contains(NSEventModifierFlags::Command);
                let opt = mods.contains(NSEventModifierFlags::Option);
                let ctrl = mods.contains(NSEventModifierFlags::Control);
                let shift = mods.contains(NSEventModifierFlags::Shift);

                if !(cmd || opt || ctrl || is_function_keycode(code)) {
                    objc2_app_kit::NSBeep();
                    return;
                }

                let spec = HotkeySpec::new(code, cmd, opt, ctrl, shift);
                if let Some(ref cb) = *self.ivars().on_key.borrow() {
                    cb(Some(spec));
                }
                return;
            }
            let _: () = unsafe { msg_send![super(self), sendEvent: event] };
        }
    }
);

struct SettingsControls {
    lang_seg: Retained<NSSegmentedControl>,
    theme_seg: Retained<NSSegmentedControl>,
    perm_label: Retained<NSTextField>,
    hk_capture_btn: Retained<NSButton>,
    hk_ocr_btn: Retained<NSButton>,
    hk_pin_btn: Retained<NSButton>,
    hk_scroll_btn: Retained<NSButton>,
    hk_record_btn: Retained<NSButton>,
    export_fmt_popup: Retained<NSPopUpButton>,
    rec_mode_popup: Retained<NSPopUpButton>,
    rec_fps_popup: Retained<NSPopUpButton>,
    rec_codec_popup: Retained<NSPopUpButton>,
    save_dir_label: Retained<NSTextField>,
    chk_hdr: Retained<NSButton>,
    chk_dc_copy: Retained<NSButton>,
    chk_dc_collapse: Retained<NSButton>,
    chk_auto_scroll: Retained<NSButton>,
    chk_sys_audio: Retained<NSButton>,
    chk_mic: Retained<NSButton>,
    chk_menu_icon: Retained<NSButton>,
    chk_auto_update: Retained<NSButton>,
}

pub struct SettingsControllerIvars {
    window: Retained<CapoSettingsWindow>,
    settings: RefCell<CapoSettings>,
    committed: RefCell<CapoSettings>,
    on_change: SettingsChangedCallback,
    on_recording_toggle: RecordingToggleCallback,
    controls: RefCell<Option<SettingsControls>>,
    on_close: RefCell<Option<Box<dyn FnOnce()>>>,
    mtm: MainThreadMarker,
}

define_class!(
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsControllerIvars]
    pub struct SettingsWindowController;

    unsafe impl NSObjectProtocol for SettingsWindowController {}

    unsafe impl NSWindowDelegate for SettingsWindowController {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self,_note:&objc2_foundation::NSNotification){
            if self.ivars().window.ivars().recording_slot.take().is_some(){self.notify_recording_state(false);}
            let callback=self.ivars().on_close.take();
            if let Some(callback)=callback{callback();}
        }
    }

    impl SettingsWindowController {
        #[unsafe(method(langChanged:))]
        fn lang_changed(&self, _sender: Option<&AnyObject>) {
            let idx = self
                .ivars()
                .controls
                .borrow()
                .as_ref()
                .map(|c| c.lang_seg.selectedSegment())
                .unwrap_or(0);
            let pref = match idx {
                1 => LanguagePref::Zh,
                2 => LanguagePref::En,
                _ => LanguagePref::Auto,
            };
            self.ivars().settings.borrow_mut().language = pref;
            if self.persist_and_notify() { self.rebuild_ui(); }
        }

        #[unsafe(method(themeChanged:))]
        fn theme_changed(&self, _sender: Option<&AnyObject>) {
            let idx = self
                .ivars()
                .controls
                .borrow()
                .as_ref()
                .map(|c| c.theme_seg.selectedSegment())
                .unwrap_or(0);
            let pref = match idx {
                1 => ThemePref::Light,
                2 => ThemePref::Dark,
                _ => ThemePref::Auto,
            };
            self.ivars().settings.borrow_mut().theme = pref;
            self.persist_and_notify();
        }

        #[unsafe(method(openScreenPerm:))]
        fn open_screen_perm(&self, _sender: Option<&AnyObject>) {
            open_screen_capture_settings();
        }

        #[unsafe(method(refreshPerm:))]
        fn refresh_perm(&self, _sender: Option<&AnyObject>) {
            self.update_permission_label();
        }

        #[unsafe(method(beginRecordHotkey:))]
        fn begin_record_hotkey(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            let cur = self.ivars().window.ivars().recording_slot.get();
            if cur == Some(tag) {
                self.ivars().window.ivars().recording_slot.set(None);
                self.notify_recording_state(false);
            } else {
                self.ivars().window.ivars().recording_slot.set(Some(tag));
                self.notify_recording_state(true);
            }
            self.refresh_hotkey_buttons();
        }

        #[unsafe(method(resetHotkeys:))]
        fn reset_hotkeys(&self, _sender: Option<&AnyObject>) {
            let def = CapoSettings::default();
            {
                let mut s = self.ivars().settings.borrow_mut();
                s.hotkey_capture = def.hotkey_capture;
                s.hotkey_ocr = def.hotkey_ocr;
                s.hotkey_pin_clipboard = def.hotkey_pin_clipboard;
                s.hotkey_scroll_capture = def.hotkey_scroll_capture;
                s.hotkey_record = def.hotkey_record;
            }
            self.ivars().window.ivars().recording_slot.set(None);
            self.notify_recording_state(false);
            self.refresh_hotkey_buttons();
            self.persist_and_notify();
        }

        #[unsafe(method(chooseSaveDir:))]
        fn choose_save_dir(&self, _sender: Option<&AnyObject>) {
            let mtm = self.ivars().mtm;
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(false);
            let controller = Weak::new(self);
            let panel_cb = panel.clone();
            let block = RcBlock::new(move |resp: isize| {
                if resp == 1
                    && let Some(url) = panel_cb.URL()
                    && let Some(path) = url.to_file_path()
                {
                    let Some(this) = controller.load() else { return; };
                    this.ivars().settings.borrow_mut().save_directory = path.clone();
                    if let Some(ref c) = *this.ivars().controls.borrow() {
                        c.save_dir_label
                            .setStringValue(&NSString::from_str(&path.to_string_lossy()));
                    }
                    this.persist_and_notify();
                }
            });
            panel.beginSheetModalForWindow_completionHandler(&self.ivars().window, &block);
        }

        #[unsafe(method(autostartChanged:))]
        fn autostart_changed(&self, button: &NSButton) {
            if let Err(e) = autostart::set_autostart_enabled(button.state() == NSControlStateValueOn) {
                button.setState(if autostart::is_autostart_enabled() { NSControlStateValueOn } else { NSControlStateValueOff });
                self.show_settings_error(&e.to_string());
            }
        }

        #[unsafe(method(optionChanged:))]
        fn option_changed(&self, sender: &AnyObject) {
            let auto_scroll_newly_enabled;
            let mode_changed;

            {
                let ctrls_guard = self.ivars().controls.borrow();
                let Some(c) = ctrls_guard.as_ref() else {
                    return;
                };
                let mut s = self.ivars().settings.borrow_mut();
                s.export_format = if c.export_fmt_popup.indexOfSelectedItem() == 1 {
                    ExportImageFormat::Jpeg
                } else {
                    ExportImageFormat::Png
                };
                mode_changed = std::ptr::eq(sender, c.rec_mode_popup.as_ref() as &AnyObject);
                if mode_changed {
                    match c.rec_mode_popup.indexOfSelectedItem() {
                        0 => {
                            s.recording_format = RecordingFormat::Mp4;
                            s.recording_quality = RecordingQuality::Share;
                        }
                        1 => {
                            s.recording_format = RecordingFormat::Mp4;
                            s.recording_quality = RecordingQuality::Original;
                        }
                        2 => s.recording_format = RecordingFormat::Gif,
                        _ => return,
                    }
                }
                if std::ptr::eq(sender, c.rec_fps_popup.as_ref() as &AnyObject)
                    && let Some(&fps) = ORIGINAL_FRAME_RATES.get(c.rec_fps_popup.indexOfSelectedItem() as usize)
                {
                    s.recording_fps = fps;
                }
                if c.chk_hdr.isEnabled() {
                    s.preserve_hdr = c.chk_hdr.state() == NSControlStateValueOn;
                }
                s.double_click_selection_copies = c.chk_dc_copy.state() == NSControlStateValueOn;
                s.double_click_pin_collapses = c.chk_dc_collapse.state() == NSControlStateValueOn;

                let next_auto_scroll = c.chk_auto_scroll.state() == NSControlStateValueOn;
                auto_scroll_newly_enabled = next_auto_scroll && !s.auto_scroll_capture;
                s.auto_scroll_capture = next_auto_scroll;

                if c.chk_sys_audio.isEnabled() {
                    s.recording_capture_system_audio = c.chk_sys_audio.state() == NSControlStateValueOn;
                }
                if c.chk_mic.isEnabled() {
                    s.recording_capture_microphone = c.chk_mic.state() == NSControlStateValueOn;
                }
                if std::ptr::eq(sender, c.rec_codec_popup.as_ref() as &AnyObject) {
                    s.recording_use_hevc = c.rec_codec_popup.indexOfSelectedItem() == 1;
                }
                s.auto_check_updates = c.chk_auto_update.state() == NSControlStateValueOn;
                s.show_menu_bar_icon = c.chk_menu_icon.state() == NSControlStateValueOn;
            }

            if self.persist_and_notify() {
                if mode_changed { self.rebuild_ui(); }
                if auto_scroll_newly_enabled { open_accessibility_settings(); }
            }
        }
    }
);

impl SettingsWindowController {
    pub fn new(
        initial: CapoSettings,
        on_change: impl Fn(&CapoSettings) -> Result<(), String> + 'static,
        on_recording_toggle: impl Fn(bool) + 'static,
        on_close: impl FnOnce() + 'static,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let w = 540.0;
        let h = 688.0;
        let screen = NSScreen::mainScreen(mtm)
            .map(|s| s.visibleFrame())
            .unwrap_or_else(|| CGRect::new(CGPoint::new(120.0, 120.0), CGSize::new(1200.0, 800.0)));
        let frame = CGRect::new(
            CGPoint::new(
                screen.origin.x + (screen.size.width - w) * 0.5,
                screen.origin.y + (screen.size.height - h) * 0.5,
            ),
            CGSize::new(w, h),
        );

        let win_alloc = mtm
            .alloc::<CapoSettingsWindow>()
            .set_ivars(HotkeyCaptureWindowIvars {
                on_key: RefCell::new(None),
                recording_slot: Cell::new(None),
            });
        let window: Retained<CapoSettingsWindow> = unsafe {
            msg_send![
                super(win_alloc),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        unsafe {
            window.setReleasedWhenClosed(false);
        }

        let alloc = mtm.alloc::<Self>().set_ivars(SettingsControllerIvars {
            window: window.clone(),
            settings: RefCell::new(initial.clone()),
            committed: RefCell::new(initial),
            on_change: RefCell::new(Some(Box::new(on_change))),
            on_recording_toggle: RefCell::new(Some(Box::new(on_recording_toggle))),
            controls: RefCell::new(None),
            on_close: RefCell::new(Some(Box::new(on_close))),
            mtm,
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(alloc), init] };

        window.setDelegate(Some(ProtocolObject::from_ref(&*ctrl)));
        let controller = Weak::from_retained(&ctrl);
        *window.ivars().on_key.borrow_mut() = Some(Box::new(move |spec_opt| {
            let Some(this) = controller.load() else {
                return;
            };
            let slot = this.ivars().window.ivars().recording_slot.take();
            this.notify_recording_state(false);
            if let (Some(tag), Some(spec)) = (slot, spec_opt) {
                {
                    let mut s = this.ivars().settings.borrow_mut();
                    match tag {
                        TAG_REC_CAPTURE => s.hotkey_capture = spec,
                        TAG_REC_OCR => s.hotkey_ocr = spec,
                        TAG_REC_PIN => s.hotkey_pin_clipboard = spec,
                        TAG_REC_SCROLL => s.hotkey_scroll_capture = spec,
                        TAG_REC_RECORD => s.hotkey_record = spec,
                        _ => {}
                    }
                }
                this.refresh_hotkey_buttons();
                this.persist_and_notify();
            } else {
                this.refresh_hotkey_buttons();
            }
        }));

        ctrl.rebuild_ui();
        ctrl
    }

    pub fn show(&self) {
        self.update_permission_label();
        self.refresh_hotkey_buttons();
        let app = NSApplication::sharedApplication(self.ivars().mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        self.ivars().window.makeKeyAndOrderFront(None);
    }

    /// Rebuilds the native Settings content view cleanly in-place (enables zero-restart live language switching).
    fn rebuild_ui(&self) {
        let mtm = self.ivars().mtm;
        let lang = current_lang();
        let s = self.ivars().settings.borrow().clone();
        let w = 540.0;
        let h = 688.0;

        self.ivars().window.setTitle(&NSString::from_str(
            lang.pick("Capo 偏好设置", "Capo Settings"),
        ));

        let root = NSView::initWithFrame(
            mtm.alloc::<NSView>(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)),
        );

        let make_label = |text: &str, x: f64, y: f64, lw: f64, bold: bool| {
            let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            l.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(lw, 20.0)));
            let font = if bold {
                NSFont::boldSystemFontOfSize(13.0)
            } else {
                NSFont::systemFontOfSize(12.5)
            };
            l.setFont(Some(&font));
            l
        };

        let make_checkbox = |title: &str, x: f64, y: f64, cw: f64, checked: bool| {
            let b = NSButton::initWithFrame(
                mtm.alloc::<NSButton>(),
                CGRect::new(CGPoint::new(x, y), CGSize::new(cw, 22.0)),
            );
            b.setButtonType(NSButtonType::Switch);
            b.setTitle(&NSString::from_str(title));
            b.setFont(Some(&NSFont::systemFontOfSize(12.5)));
            b.setState(if checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            b
        };

        let make_segmented =
            |labels: &[&str], selected: isize, frame: CGRect, action: objc2::runtime::Sel| {
                let ns_labels: Vec<Retained<NSString>> =
                    labels.iter().map(|t| NSString::from_str(t)).collect();
                let arr = NSArray::from_retained_slice(&ns_labels);
                let seg = unsafe {
                    NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                        &arr,
                        objc2_app_kit::NSSegmentSwitchTracking::SelectOne,
                        Some(self),
                        Some(action),
                        mtm,
                    )
                };
                seg.setSegmentStyle(NSSegmentStyle::Rounded);
                seg.setFrame(frame);
                seg.setSelectedSegment(selected);
                seg
            };

        let mut y = h - 36.0;

        // Section 0: Appearance & Language (MistHub-inspired instant live controls)
        root.addSubview(&make_label(
            lang.pick(
                "外观与语言（即时生效，无需重启）",
                "Appearance & Language (Instant)",
            ),
            22.0,
            y,
            480.0,
            true,
        ));
        y -= 30.0;

        root.addSubview(&make_label(
            lang.pick("界面语言：", "Language:"),
            22.0,
            y,
            86.0,
            false,
        ));
        let lang_idx = match s.language {
            LanguagePref::Auto => 0,
            LanguagePref::Zh => 1,
            LanguagePref::En => 2,
        };
        let lang_seg = make_segmented(
            &[lang.pick("跟随系统", "Auto"), "中文", "English"],
            lang_idx,
            CGRect::new(CGPoint::new(112.0, y - 3.0), CGSize::new(240.0, 25.0)),
            sel!(langChanged:),
        );
        root.addSubview(&lang_seg);

        y -= 32.0;
        root.addSubview(&make_label(
            lang.pick("外观主题：", "Appearance:"),
            22.0,
            y,
            86.0,
            false,
        ));
        let theme_idx = match s.theme {
            ThemePref::Auto => 0,
            ThemePref::Light => 1,
            ThemePref::Dark => 2,
        };
        let theme_seg = make_segmented(
            &[
                lang.pick("自动", "Auto"),
                lang.pick("浅色", "Light"),
                lang.pick("深色", "Dark"),
            ],
            theme_idx,
            CGRect::new(CGPoint::new(112.0, y - 3.0), CGSize::new(240.0, 25.0)),
            sel!(themeChanged:),
        );
        root.addSubview(&theme_seg);
        let chk_menu_icon = make_checkbox(
            lang.pick("显示菜单栏图标", "Show menu bar icon"),
            360.0,
            y,
            170.0,
            s.show_menu_bar_icon,
        );
        root.addSubview(&chk_menu_icon);

        // Section 1: Screen Recording Permission Card
        y -= 36.0;
        root.addSubview(&make_label(
            lang.pick("系统权限状态", "System Permissions"),
            22.0,
            y,
            240.0,
            true,
        ));
        y -= 28.0;
        let perm_label = make_label("", 22.0, y, 282.0, false);
        root.addSubview(&perm_label);

        let open_perm_btn = NSButton::initWithFrame(
            mtm.alloc::<NSButton>(),
            CGRect::new(CGPoint::new(310.0, y - 3.0), CGSize::new(122.0, 26.0)),
        );
        open_perm_btn.setTitle(&NSString::from_str(
            lang.pick("打开系统设置", "System Settings"),
        ));
        open_perm_btn.setBezelStyle(NSBezelStyle::Push);
        root.addSubview(&open_perm_btn);

        let refresh_perm_btn = NSButton::initWithFrame(
            mtm.alloc::<NSButton>(),
            CGRect::new(CGPoint::new(438.0, y - 3.0), CGSize::new(80.0, 26.0)),
        );
        refresh_perm_btn.setTitle(&NSString::from_str(lang.pick("刷新状态", "Refresh")));
        refresh_perm_btn.setBezelStyle(NSBezelStyle::Push);
        root.addSubview(&refresh_perm_btn);

        // Section 2: Global Hotkeys
        y -= 36.0;
        root.addSubview(&make_label(
            lang.pick(
                "全局快捷键（点击按钮后按下新组合键或 F1–F12，Esc 取消）",
                "Global Shortcuts (Click to record a combo or F1–F12, Esc to cancel)",
            ),
            22.0,
            y,
            496.0,
            true,
        ));
        y -= 30.0;

        let make_hk_btn = |spec: HotkeySpec, x: f64, by: f64, tag: isize| {
            let b = NSButton::initWithFrame(
                mtm.alloc::<NSButton>(),
                CGRect::new(CGPoint::new(x, by - 3.0), CGSize::new(108.0, 26.0)),
            );
            b.setTitle(&NSString::from_str(&spec.display_string()));
            b.setBezelStyle(NSBezelStyle::Push);
            b.setTag(tag);
            b
        };

        root.addSubview(&make_label(
            lang.pick("区域截图：", "Capture:"),
            22.0,
            y,
            92.0,
            false,
        ));
        let hk_capture_btn = make_hk_btn(s.hotkey_capture, 114.0, y, TAG_REC_CAPTURE);
        root.addSubview(&hk_capture_btn);

        root.addSubview(&make_label(
            lang.pick("剪贴板贴图：", "Pin Clip:"),
            258.0,
            y,
            96.0,
            false,
        ));
        let hk_pin_btn = make_hk_btn(s.hotkey_pin_clipboard, 354.0, y, TAG_REC_PIN);
        root.addSubview(&hk_pin_btn);

        y -= 32.0;
        root.addSubview(&make_label(
            lang.pick("滚动长截图：", "Scroll:"),
            22.0,
            y,
            92.0,
            false,
        ));
        let hk_scroll_btn = make_hk_btn(s.hotkey_scroll_capture, 114.0, y, TAG_REC_SCROLL);
        root.addSubview(&hk_scroll_btn);

        root.addSubview(&make_label(
            lang.pick("录屏 / GIF：", "Record:"),
            258.0,
            y,
            96.0,
            false,
        ));
        let hk_record_btn = make_hk_btn(s.hotkey_record, 354.0, y, TAG_REC_RECORD);
        root.addSubview(&hk_record_btn);

        y -= 32.0;
        root.addSubview(&make_label(
            lang.pick("截图识字：", "Capture Text:"),
            22.0,
            y,
            92.0,
            false,
        ));
        let hk_ocr_btn = make_hk_btn(s.hotkey_ocr, 114.0, y, TAG_REC_OCR);
        root.addSubview(&hk_ocr_btn);

        let reset_hk_btn = NSButton::initWithFrame(
            mtm.alloc::<NSButton>(),
            CGRect::new(CGPoint::new(438.0, y - 3.0), CGSize::new(80.0, 26.0)),
        );
        reset_hk_btn.setTitle(&NSString::from_str(lang.pick("重置默认", "Reset")));
        reset_hk_btn.setBezelStyle(NSBezelStyle::Push);
        root.addSubview(&reset_hk_btn);

        // Section 3: Screenshot, Pin & Scrolling
        y -= 38.0;
        root.addSubview(&make_label(
            lang.pick("截图、贴图与长截图", "Screenshot, Pin & Scrolling"),
            22.0,
            y,
            260.0,
            true,
        ));
        y -= 28.0;

        root.addSubview(&make_label(
            lang.pick("导出格式：", "Format:"),
            22.0,
            y,
            82.0,
            false,
        ));
        let export_fmt_popup = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc::<NSPopUpButton>(),
            CGRect::new(CGPoint::new(106.0, y - 3.0), CGSize::new(158.0, 26.0)),
            false,
        );
        export_fmt_popup.addItemWithTitle(&NSString::from_str(
            lang.pick("PNG（无损 P3）", "PNG (Lossless P3)"),
        ));
        export_fmt_popup.addItemWithTitle(&NSString::from_str(
            lang.pick("JPEG（高压缩）", "JPEG (Compact)"),
        ));
        export_fmt_popup.selectItemAtIndex(if s.export_format == ExportImageFormat::Jpeg {
            1
        } else {
            0
        });
        root.addSubview(&export_fmt_popup);

        let hdr_available = objc2::available!(macos = 15.0);
        let chk_hdr = make_checkbox(
            lang.pick(
                "保留 HDR 高光（macOS 15+）",
                "Preserve HDR highlights (macOS 15+)",
            ),
            276.0,
            y,
            245.0,
            hdr_available && s.preserve_hdr,
        );
        chk_hdr.setEnabled(hdr_available);
        chk_hdr.setToolTip(Some(&NSString::from_str(lang.pick(
            "实验性功能。在支持 HDR 的显示器上保留截图的高光细节。",
            "Experimental. Preserve highlight detail in screenshots from HDR displays.",
        ))));
        root.addSubview(&chk_hdr);

        y -= 30.0;
        root.addSubview(&make_label(
            lang.pick("保存目录：", "Save Dir:"),
            22.0,
            y,
            82.0,
            false,
        ));
        let save_dir_label =
            make_label(&s.save_directory.to_string_lossy(), 106.0, y, 312.0, false);
        save_dir_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        root.addSubview(&save_dir_label);

        let choose_dir_btn = NSButton::initWithFrame(
            mtm.alloc::<NSButton>(),
            CGRect::new(CGPoint::new(424.0, y - 3.0), CGSize::new(94.0, 26.0)),
        );
        choose_dir_btn.setTitle(&NSString::from_str(lang.pick("选择目录…", "Choose…")));
        choose_dir_btn.setBezelStyle(NSBezelStyle::Push);
        root.addSubview(&choose_dir_btn);

        y -= 28.0;
        let chk_dc_copy = make_checkbox(
            lang.pick(
                "双击截图选区直接复制并退出（取消则双击直接贴图）",
                "Double-click selection to copy & exit (uncheck to Pin instead)",
            ),
            22.0,
            y,
            496.0,
            s.double_click_selection_copies,
        );
        root.addSubview(&chk_dc_copy);

        y -= 26.0;
        let chk_dc_collapse = make_checkbox(
            lang.pick(
                "双击贴图折叠为迷你缩略图（取消则双击关闭贴图）",
                "Double-click Pin to collapse into thumbnail (uncheck to close)",
            ),
            22.0,
            y,
            496.0,
            s.double_click_pin_collapses,
        );
        root.addSubview(&chk_dc_collapse);

        y -= 26.0;
        let chk_auto_scroll = make_checkbox(
            lang.pick(
                "滚动长截图启用自动滚屏（可选，开启时需授权辅助功能）",
                "Enable auto-scroll in Scrolling Capture (optional, needs Accessibility)",
            ),
            22.0,
            y,
            496.0,
            s.auto_scroll_capture,
        );
        root.addSubview(&chk_auto_scroll);

        // Section 4: Screen Recording & GIF
        y -= 36.0;
        root.addSubview(&make_label(
            lang.pick("屏幕录制与 GIF", "Screen Recording & GIF"),
            22.0,
            y,
            240.0,
            true,
        ));
        y -= 28.0;

        root.addSubview(&make_label(
            lang.pick("录制模式", "Mode"),
            22.0,
            y,
            82.0,
            false,
        ));
        let rec_mode_popup = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc::<NSPopUpButton>(),
            CGRect::new(CGPoint::new(106.0, y - 3.0), CGSize::new(340.0, 26.0)),
            false,
        );
        for title in [
            lang.pick("MP4 · 分享（最高 1080p）", "MP4 · Share (up to 1080p)"),
            lang.pick(
                "MP4 · 原画质（原始分辨率）",
                "MP4 · Original (native resolution)",
            ),
            lang.pick(
                "GIF 动图（长边最多 1280 像素）",
                "Animated GIF (up to 1280 px on the long edge)",
            ),
        ] {
            rec_mode_popup.addItemWithTitle(&NSString::from_str(title));
        }
        let mode_idx = match (s.recording_format, s.recording_quality) {
            (RecordingFormat::Mp4, RecordingQuality::Share) => 0,
            (RecordingFormat::Mp4, RecordingQuality::Original) => 1,
            (RecordingFormat::Gif, _) => 2,
        };
        rec_mode_popup.selectItemAtIndex(mode_idx);
        let is_mp4 = s.recording_format == RecordingFormat::Mp4;
        let is_original = is_mp4 && s.recording_quality == RecordingQuality::Original;
        if is_original {
            rec_mode_popup.setToolTip(Some(&NSString::from_str(lang.pick(
                "原画质模式保留选区原始分辨率，超出编码器上限时等比缩小。预览中可另存原片，或复制适合分享的版本。",
                "Original keeps the native resolution up to the codec’s size limit. In the preview, save the original or copy a version for sharing.",
            ))));
        }
        root.addSubview(&rec_mode_popup);

        y -= 28.0;
        let effective_fps = s.recording_quality.fps(s.recording_format, s.recording_fps);
        root.addSubview(&make_label(
            lang.pick("帧率", "Frame rate"),
            22.0,
            y,
            82.0,
            false,
        ));
        let rec_fps_popup = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc::<NSPopUpButton>(),
            CGRect::new(CGPoint::new(106.0, y - 3.0), CGSize::new(140.0, 26.0)),
            false,
        );
        root.addSubview(&make_label(
            lang.pick("编码", "Codec"),
            278.0,
            y,
            66.0,
            false,
        ));
        let rec_codec_popup = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc::<NSPopUpButton>(),
            CGRect::new(CGPoint::new(344.0, y - 3.0), CGSize::new(174.0, 26.0)),
            false,
        );
        if is_original {
            for fps in ORIGINAL_FRAME_RATES {
                rec_fps_popup.addItemWithTitle(&NSString::from_str(&format!("{fps} fps")));
            }
            let fps_title = NSString::from_str(&format!("{effective_fps} fps"));
            if !ORIGINAL_FRAME_RATES.contains(&effective_fps) {
                rec_fps_popup.addItemWithTitle(&fps_title);
            }
            rec_fps_popup.selectItemWithTitle(&fps_title);
            root.addSubview(&rec_fps_popup);
            for codec in ["H.264", "HEVC (H.265)"] {
                rec_codec_popup.addItemWithTitle(&NSString::from_str(codec));
            }
            rec_codec_popup.selectItemAtIndex(isize::from(s.recording_use_hevc));
            root.addSubview(&rec_codec_popup);
        } else {
            root.addSubview(&make_label(
                &format!("{effective_fps} fps"),
                106.0,
                y,
                140.0,
                false,
            ));
            root.addSubview(&make_label(
                if is_mp4 { "H.264" } else { "GIF" },
                344.0,
                y,
                174.0,
                false,
            ));
        }

        y -= 26.0;
        let chk_sys_audio = make_checkbox(
            lang.pick(
                "录制系统内录音频（macOS 13+）",
                "Capture System Audio (macOS 13+)",
            ),
            22.0,
            y,
            252.0,
            is_mp4 && s.recording_capture_system_audio,
        );
        chk_sys_audio.setEnabled(is_mp4);
        root.addSubview(&chk_sys_audio);

        let mic_supported = objc2::available!(macos = 15.0);
        let chk_mic = make_checkbox(
            lang.pick(
                "同时录制麦克风（macOS 15+）",
                "Capture Microphone (macOS 15+)",
            ),
            280.0,
            y,
            240.0,
            is_mp4 && mic_supported && s.recording_capture_microphone,
        );
        chk_mic.setEnabled(is_mp4 && mic_supported);
        root.addSubview(&chk_mic);

        // Section 5: General
        y -= 36.0;
        root.addSubview(&make_label(
            lang.pick("通用与更新", "General & Updates"),
            22.0,
            y,
            220.0,
            true,
        ));
        y -= 26.0;

        let chk_autostart = make_checkbox(
            lang.pick(
                "开机自动后台启动（LaunchAgents）",
                "Launch silently at login",
            ),
            22.0,
            y,
            270.0,
            autostart::is_autostart_enabled(),
        );
        root.addSubview(&chk_autostart);

        let chk_auto_update = make_checkbox(
            lang.pick("每天自动检查更新", "Check for updates daily"),
            302.0,
            y,
            210.0,
            s.auto_check_updates,
        );
        root.addSubview(&chk_auto_update);

        unsafe {
            open_perm_btn.setTarget(Some(self));
            open_perm_btn.setAction(Some(sel!(openScreenPerm:)));
            refresh_perm_btn.setTarget(Some(self));
            refresh_perm_btn.setAction(Some(sel!(refreshPerm:)));
            reset_hk_btn.setTarget(Some(self));
            reset_hk_btn.setAction(Some(sel!(resetHotkeys:)));
            chk_autostart.setTarget(Some(self));
            chk_autostart.setAction(Some(sel!(autostartChanged:)));
            choose_dir_btn.setTarget(Some(self));
            choose_dir_btn.setAction(Some(sel!(chooseSaveDir:)));

            for b in [
                &hk_capture_btn,
                &hk_ocr_btn,
                &hk_pin_btn,
                &hk_scroll_btn,
                &hk_record_btn,
            ] {
                b.setTarget(Some(self));
                b.setAction(Some(sel!(beginRecordHotkey:)));
            }
            for b in [
                &chk_hdr,
                &chk_dc_copy,
                &chk_dc_collapse,
                &chk_auto_scroll,
                &chk_sys_audio,
                &chk_mic,
                &chk_menu_icon,
                &chk_auto_update,
            ] {
                b.setTarget(Some(self));
                b.setAction(Some(sel!(optionChanged:)));
            }
            for p in [
                &export_fmt_popup,
                &rec_mode_popup,
                &rec_fps_popup,
                &rec_codec_popup,
            ] {
                p.setTarget(Some(self));
                p.setAction(Some(sel!(optionChanged:)));
            }
        }

        self.ivars().window.setContentView(Some(&root));
        *self.ivars().controls.borrow_mut() = Some(SettingsControls {
            lang_seg,
            theme_seg,
            perm_label,
            hk_capture_btn,
            hk_ocr_btn,
            hk_pin_btn,
            hk_scroll_btn,
            hk_record_btn,
            export_fmt_popup,
            rec_mode_popup,
            rec_fps_popup,
            rec_codec_popup,
            save_dir_label,
            chk_hdr,
            chk_dc_copy,
            chk_dc_collapse,
            chk_auto_scroll,
            chk_sys_audio,
            chk_mic,
            chk_menu_icon,
            chk_auto_update,
        });

        self.update_permission_label();
        self.refresh_hotkey_buttons();
    }

    pub fn update_permission_label(&self) {
        let lang = current_lang();
        let granted = has_screen_capture_permission();
        let msg = if granted {
            lang.pick(
                "屏幕录制权限：✅ 已授权（可正常截屏/录屏）",
                "Screen Recording: ✅ Granted",
            )
        } else {
            lang.pick(
                "屏幕录制权限：⚠️ 未授权（更新后请重勾）",
                "Screen Recording: ⚠️ Not granted (re-toggle after update)",
            )
        };
        if let Some(ref c) = *self.ivars().controls.borrow() {
            c.perm_label.setStringValue(&NSString::from_str(msg));
        }
    }

    fn refresh_hotkey_buttons(&self) {
        let rec = self.ivars().window.ivars().recording_slot.get();
        let s = self.ivars().settings.borrow();
        let lang = current_lang();
        let Some(ref c) = *self.ivars().controls.borrow() else {
            return;
        };
        let set_btn = |btn: &NSButton, tag: isize, spec: HotkeySpec| {
            let label = if rec == Some(tag) {
                lang.pick("请按键…", "Press keys…").to_string()
            } else {
                spec.display_string()
            };
            btn.setTitle(&NSString::from_str(&label));
        };
        set_btn(&c.hk_capture_btn, TAG_REC_CAPTURE, s.hotkey_capture);
        set_btn(&c.hk_ocr_btn, TAG_REC_OCR, s.hotkey_ocr);
        set_btn(&c.hk_pin_btn, TAG_REC_PIN, s.hotkey_pin_clipboard);
        set_btn(&c.hk_scroll_btn, TAG_REC_SCROLL, s.hotkey_scroll_capture);
        set_btn(&c.hk_record_btn, TAG_REC_RECORD, s.hotkey_record);
    }

    fn notify_recording_state(&self, recording: bool) {
        if let Some(ref cb) = *self.ivars().on_recording_toggle.borrow() {
            cb(recording);
        }
    }

    fn show_settings_error(&self, error: &str) {
        let alert = NSAlert::new(self.ivars().mtm);
        alert.setMessageText(&NSString::from_str(
            current_lang().pick("设置未能应用", "Could not apply settings"),
        ));
        alert.setInformativeText(&NSString::from_str(error));
        alert.runModal();
    }

    fn persist_and_notify(&self) -> bool {
        let s = self.ivars().settings.borrow().clone();
        let previous = self.ivars().committed.borrow().clone();
        if previous == s {
            return true;
        }
        let apply = |settings: &CapoSettings| {
            self.ivars()
                .on_change
                .borrow()
                .as_ref()
                .map_or(Ok(()), |cb| cb(settings))
        };
        let result = commit_settings(&s, &previous, apply, CapoSettings::save);
        if let Err(e) = result {
            *self.ivars().settings.borrow_mut() = previous;
            self.rebuild_ui();
            self.show_settings_error(&e);
            return false;
        }
        *self.ivars().committed.borrow_mut() = s;
        true
    }
}

fn commit_settings(
    next: &CapoSettings,
    previous: &CapoSettings,
    apply: impl Fn(&CapoSettings) -> Result<(), String>,
    save: impl Fn(&CapoSettings) -> std::io::Result<()>,
) -> Result<(), String> {
    apply(next)?;
    save(next).map_err(|e| {
        let mut message = e.to_string();
        if let Err(rollback) = apply(previous) {
            message.push_str(&format!("\n{rollback}"));
        }
        message
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejected_hotkeys_are_never_saved_and_failed_writes_restore_runtime() {
        let previous = CapoSettings::default();
        let next = CapoSettings {
            show_menu_bar_icon: false,
            ..previous.clone()
        };
        assert!(
            commit_settings(
                &next,
                &previous,
                |_| Err("conflict".into()),
                |_| panic!("must not save")
            )
            .is_err()
        );
        let runtime = RefCell::new(previous.clone());
        let result = commit_settings(
            &next,
            &previous,
            |s| {
                *runtime.borrow_mut() = s.clone();
                Ok(())
            },
            |_| Err(std::io::ErrorKind::PermissionDenied.into()),
        );
        assert!(result.is_err());
        assert_eq!(runtime.into_inner(), previous);
    }
}
