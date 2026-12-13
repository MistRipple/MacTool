use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSApplicationActivationOptions,
    NSApplicationActivationPolicy, NSApplicationDelegate, NSEvent, NSEventMask, NSFont,
    NSFontWeightRegular, NSMenu, NSMenuItem, NSModalResponseOK, NSOpenPanel, NSRunningApplication,
    NSSavePanel, NSScrollView, NSStatusBar, NSStatusItem, NSTextField, NSTextView,
    NSVariableStatusItemLength, NSWorkspace, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceDidDeactivateApplicationNotification, NSWorkspaceDidLaunchApplicationNotification,
    NSWorkspaceDidTerminateApplicationNotification, NSWorkspaceDidWakeNotification,
    NSWorkspaceScreensDidSleepNotification, NSWorkspaceScreensDidWakeNotification,
    NSWorkspaceWillSleepNotification,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSBundle, NSDistributedNotificationCenter, NSNotification, NSObject, NSObjectProtocol,
    NSString, NSTimer, NSURL,
};

use crate::core::actions::apply_text_action;
use crate::core::backup::{export_backup, import_backup, is_encrypted_history_backup};
use crate::core::blob_store::BlobStore;
use crate::core::db::HistoryDb;
use crate::core::history_store::{collect_unreferenced, enforce_retention, open_history_store};
use crate::core::i18n::Lang;
use crate::core::model::{
    AppLanguage, AppSettings, ClipItem, ClipKind, FilterTab, LayoutMode, PasteStack, ThemeMode,
    app_support_dir, classify_text_kind, compute_content_hash,
};
use crate::platform::accessibility::{is_accessibility_trusted, synthesize_cmd_v};
use crate::platform::autostart;
use crate::platform::hotkey::{HOTKEY_ID_PASTE_STACK, HOTKEY_ID_SUMMON, HotKeyManager};
use crate::platform::ocr::OcrWorker;
use crate::platform::pasteboard::{
    CaptureBoundary, capture_current_pasteboard, clear_system_pasteboard, current_change_count,
    frontmost_paste_target, is_self_write, open_external_url, reveal_in_finder,
    write_item_to_pasteboard, write_plain_text_to_pasteboard,
};
use crate::platform::pinyin::build_combined_pinyin;
use crate::ui::glass::{activate_reko_app, sf_symbol};
use crate::ui::history_view::{HistoryAction, HistoryPanelView};
use crate::ui::panel::{RekoPanel, compute_panel_frame};
use crate::ui::paste_stack_hud::{PasteStackBar, RekoHud, StackBarEvent};
use crate::ui::settings_window::{
    SettingsEvent, SettingsSnapshot, SettingsTab, SettingsWindowController,
};
use crate::ui::updater_ui;

pub const TOGGLE_NOTIFICATION_NAME: &str = "dev.reko.app.toggle";
const SYSTEM_THEME_CHANGED_NOTIFICATION: &str = "AppleInterfaceThemeChangedNotification";

const PINBOARD_PALETTE: &[&str] = &[
    "#3B82F6", "#10B981", "#F59E0B", "#EC4899", "#8B5CF6", "#06B6D4", "#EF4444",
];

pub struct AppState {
    pub settings_path: PathBuf,
    pub settings: RefCell<AppSettings>,
    pub db: Arc<HistoryDb>,
    pub blobs: BlobStore,
    backup: RefCell<Option<Arc<AtomicBool>>>,
    pub ocr_worker: OcrWorker,
    pub last_ocr_seq: Cell<u64>,

    // Runtime state
    pub last_change_count: Cell<isize>,
    pub capture_boundary: CaptureBoundary,
    pub last_activity_at: RefCell<Instant>,
    pub current_poll_interval: Cell<f64>,
    pub poll_timer: RefCell<Option<Retained<NSTimer>>>,
    pub idle_trim_timer: RefCell<Option<Retained<NSTimer>>>,
    pub pause_until: Cell<Option<Instant>>,
    pub manually_paused: Cell<bool>,

    // UI controllers
    pub status_item: RefCell<Option<Retained<NSStatusItem>>>,
    pub panel: RefCell<Option<Retained<RekoPanel>>>,
    pub history_view: RefCell<Option<Rc<HistoryPanelView>>>,
    pub settings_ctrl: RefCell<Option<Rc<SettingsWindowController>>>,
    pub hud: RefCell<Option<RekoHud>>,
    pub stack_bar: RefCell<Option<PasteStackBar>>,
    pub hotkeys: RefCell<Option<HotKeyManager>>,

    // Interaction state
    pub panel_visible: Cell<bool>,
    pub pin_window: Cell<bool>,
    pub active_filter: Cell<FilterTab>,
    pub search_query: RefCell<String>,
    pub previous_app: RefCell<Option<Retained<NSRunningApplication>>>,
    pub outside_click_monitor: RefCell<Option<Retained<AnyObject>>>,
    pub paste_stack: RefCell<PasteStack>,
    pending_stack_write: Cell<Option<(isize, usize, i64)>>,
    pub sync_menu_cb: RefCell<Option<SyncMenuCb>>,
}

type SyncMenuCb = Box<dyn Fn(MainThreadMarker)>;

pub struct RekoAppDelegateIvars {
    start_in_background: Cell<bool>,
    state: RefCell<Option<Rc<AppState>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RekoAppDelegateIvars]
    pub struct RekoAppDelegate;

    unsafe impl NSObjectProtocol for RekoAppDelegate {}

    unsafe impl NSApplicationDelegate for RekoAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn application_did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            let app = NSApplication::sharedApplication(mtm);
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

            let (settings_path, settings, db, blobs) = loop {
                let mut lang = Lang::resolve(AppLanguage::System);
                let mut load = || -> Result<_, String> {
                    let app_dir = app_support_dir().map_err(|e| e.to_string())?;
                    let path = app_dir.join("settings.json");
                    let settings = AppSettings::load_from_path(&path)?;
                    lang = Lang::resolve(settings.language);
                    let (db, blobs) = open_history_store(&app_dir).map_err(|e| format!("{}\n{e}", app_dir.display()))?;
                    enforce_retention(&db, &blobs, &settings)?;
                    Ok((path, settings, db, blobs))
                };
                match load() {
                    Ok(state) => break state,
                    Err(error) => {
                        let alert = NSAlert::new(mtm);
                        alert.setAlertStyle(NSAlertStyle::Critical);
                        let title = lang.t("无法打开 Reko 设置或历史", "Couldn’t open Reko settings or history");
                        alert.setMessageText(&NSString::from_str(title));
                        let message = lang.t("请检查以下路径并重试。剪贴板监听与清理已暂停。", "Check the path below and retry. Recording and cleanup are paused.");
                        let details = format!("{message}\n{error}");
                        alert.setInformativeText(&NSString::from_str(&details));
                        alert.addButtonWithTitle(&NSString::from_str(lang.t("重试", "Retry")));
                        alert.addButtonWithTitle(&NSString::from_str(lang.t("退出", "Quit")));
                        if alert.runModal() != NSAlertFirstButtonReturn {
                            app.terminate(None);
                            return;
                        }
                    }
                }
            };
            let db = Arc::new(db);
            let ocr_worker = OcrWorker::spawn(Arc::clone(&db), blobs.clone(), settings.ocr_enabled);
            let initial_cc = current_change_count();
            let initial_stack = PasteStack::new(settings.stack_order);

            let state = Rc::new(AppState {
                settings_path,
                settings: RefCell::new(settings.clone()),
                db,
                blobs: blobs.clone(),
                backup:RefCell::new(None),
                ocr_worker,
                last_ocr_seq: Cell::new(0),
                last_change_count: Cell::new(initial_cc),
                capture_boundary: CaptureBoundary::new(initial_cc),
                last_activity_at: RefCell::new(Instant::now()),
                current_poll_interval: Cell::new(0.35),
                poll_timer: RefCell::new(None),
                idle_trim_timer: RefCell::new(None),
                pause_until: Cell::new(None),
                manually_paused: Cell::new(false),
                status_item: RefCell::new(None),
                panel: RefCell::new(None),
                history_view: RefCell::new(None),
                settings_ctrl: RefCell::new(None),
                hud: RefCell::new(Some(RekoHud::new(mtm))),
                stack_bar: RefCell::new(None),
                hotkeys: RefCell::new(None),
                panel_visible: Cell::new(false),
                pin_window: Cell::new(false),
                active_filter: Cell::new(FilterTab::All),
                search_query: RefCell::new(String::new()),
                previous_app: RefCell::new(None),
                outside_click_monitor: RefCell::new(None),
                paste_stack: RefCell::new(initial_stack),
                pending_stack_write: Cell::new(None),
                sync_menu_cb: RefCell::new(None),
            });

            // Wire PasteStack floating bar
            {
                let st_weak = Rc::downgrade(&state);
                let bar = PasteStackBar::new(
                    move |ev| {
                        let Some(st) = st_weak.upgrade() else { return };
                        let Some(m) = MainThreadMarker::new() else { return };
                        handle_stack_bar_event(&st, ev, m);
                    },
                    mtm,
                );
                *state.stack_bar.borrow_mut() = Some(bar);
            }

            // Build main floating panel & dual-layout view
            let initial_lang = Lang::resolve(settings.language);
            updater_ui::set_update_language(initial_lang);
            let initial_frame =
                compute_panel_frame(settings.layout_mode, settings.popup_position, mtm);
            let panel = RekoPanel::new(initial_frame, mtm);
            panel.set_theme(settings.theme);
            let st_for_actions = Rc::downgrade(&state);
            let history_view = HistoryPanelView::new(
                initial_frame,
                blobs,
                initial_lang,
                settings.theme,
                Rc::new(move |action| {
                    let Some(st) = st_for_actions.upgrade() else { return };
                    let Some(m) = MainThreadMarker::new() else { return };
                    handle_history_action(&st, action, m);
                }),
                mtm,
            );
            panel.setContentView(Some(history_view.root_view()));

            {
                let hv_weak = Rc::downgrade(&history_view);
                panel.set_key_handler(move |cmd| {
                    let Some(hv) = hv_weak.upgrade() else {
                        return false;
                    };
                    let Some(m) = MainThreadMarker::new() else {
                        return false;
                    };
                    hv.handle_key_command(cmd, m)
                });
            }

            *state.panel.borrow_mut() = Some(panel);
            *state.history_view.borrow_mut() = Some(history_view);

            if settings.launch_at_login && let Err(error) = autostart::set_autostart_enabled(true) {
                show_hud(&state, &error.to_string(), mtm);
            }
            // Register zero-permission Carbon global hotkeys
            {
                let st_hk = Rc::downgrade(&state);
                let mgr = HotKeyManager::new(
                    settings.summon_hotkey,
                    settings.stack_hotkey,
                    move |id| {
                        let Some(st) = st_hk.upgrade() else { return };
                        let Some(m) = MainThreadMarker::new() else { return };
                        match id {
                            HOTKEY_ID_SUMMON => toggle_panel(&st, m),
                            HOTKEY_ID_PASTE_STACK => handle_stack_hotkey(&st, m),
                            _ => {}
                        }
                    },
                );
                match mgr {
                    Ok(mut manager) => {
                        let registration = manager.resume();
                        *state.hotkeys.borrow_mut() = Some(manager);
                        report_hotkey_result(&state, registration, mtm);
                    }
                    Err(error) => report_hotkey_result(&state, Err(error), mtm),
                }
            }

            *self.ivars().state.borrow_mut() = Some(state.clone());
            {
                let delegate = objc2::rc::Weak::from_retained(&objc2::Message::retain(self));
                let st_weak = Rc::downgrade(&state);
                *state.sync_menu_cb.borrow_mut() = Some(Box::new(move |m: MainThreadMarker| {
                    if let Some(st) = st_weak.upgrade() && let Some(del) = delegate.load() {
                        del.sync_status_item(&st, m);
                    }
                }));
            }

            self.sync_status_item(&state, mtm);
            self.register_notifications();

            // Capture current clipboard immediately if non-empty on first start
            let _ = poll_pasteboard_now(&state, true, mtm);
            schedule_poll_timer(&state, 0.35);

            // Opt-in daily update check (OFF by default)
            updater_ui::maybe_schedule_daily_auto_check();

            if !self.ivars().start_in_background.get() {
                show_panel(&state, mtm);
            }
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            false
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _sender: &NSApplication, _has_visible: bool) -> bool {
            if let Some(ref st) = *self.ivars().state.borrow()
                && let Some(mtm) = MainThreadMarker::new() {
                    show_panel(st, mtm);
                }
            false
        }
    }

    impl RekoAppDelegate {
        #[unsafe(method(onDistributedToggle:))]
        fn on_distributed_toggle(&self, _note: &NSNotification) {
            if let Some(ref st) = *self.ivars().state.borrow()
                && let Some(mtm) = MainThreadMarker::new()
            {
                toggle_panel(st, mtm);
            }
        }

        #[unsafe(method(onSystemThemeChanged:))]
        fn on_system_theme_changed(&self, _note: &NSNotification) {
            if let Some(ref st) = *self.ivars().state.borrow()
                && st.settings.borrow().theme == ThemeMode::System
                && let Some(mtm) = MainThreadMarker::new()
            {
                apply_theme_and_lang_live(st, mtm);
            }
        }

        #[unsafe(method(onWorkspaceApplicationChanged:))]
        fn on_workspace_application_changed(&self, _note: &NSNotification) {
            if let Some(ref st) = *self.ivars().state.borrow() {
                st.capture_boundary.workspace_changed(current_change_count());
            }
        }

        #[unsafe(method(onWorkspaceWillSleep:))]
        fn on_workspace_will_sleep(&self, _note: &NSNotification) {
            if let Some(ref st) = *self.ivars().state.borrow()
                && let Some(t) = st.poll_timer.borrow_mut().take() {
                    t.invalidate();
                }
        }

        #[unsafe(method(onWorkspaceDidWake:))]
        fn on_workspace_did_wake(&self, _note: &NSNotification) {
            if let Some(ref st) = *self.ivars().state.borrow() {
                st.capture_boundary.workspace_changed(current_change_count());
                let result = st.hotkeys.borrow_mut().as_mut().map(HotKeyManager::reregister_after_wake);
                if let Some(result) = result { report_hotkey_result(st, result, MainThreadMarker::from(self)); }
                self.sync_status_item(st, MainThreadMarker::from(self));
                if let Some(mtm) = MainThreadMarker::new() {
                    let _ = poll_pasteboard_now(st, false, mtm);
                }
                schedule_poll_timer(st, 0.35);
            }
        }

        #[unsafe(method(menuOpenPanel:))]
        fn menu_open_panel(&self, _sender: Option<&AnyObject>) {
            if let Some(ref st) = *self.ivars().state.borrow()
                && let Some(mtm) = MainThreadMarker::new() {
                    toggle_panel(st, mtm);
                }
        }

        #[unsafe(method(menuToggleStack:))]
        fn menu_toggle_stack(&self, _sender: Option<&AnyObject>) {
            if let Some(ref st) = *self.ivars().state.borrow()
                && let Some(mtm) = MainThreadMarker::new() {
                    toggle_paste_stack_mode(st, mtm);
                }
        }

        #[unsafe(method(menuPause5Min:))]
        fn menu_pause_5(&self, _sender: Option<&AnyObject>) {
            self.set_pause(Some(Duration::from_secs(300)), false);
        }

        #[unsafe(method(menuPause15Min:))]
        fn menu_pause_15(&self, _sender: Option<&AnyObject>) {
            self.set_pause(Some(Duration::from_secs(900)), false);
        }

        #[unsafe(method(menuToggleManualPause:))]
        fn menu_toggle_manual_pause(&self, _sender: Option<&AnyObject>) {
            if let Some(ref st) = *self.ivars().state.borrow() {
                let paused = is_recording_paused(st);
                if paused {
                    self.set_pause(None, false);
                } else {
                    self.set_pause(None, true);
                }
            }
        }

        #[unsafe(method(menuClearHistory:))]
        fn menu_clear_history(&self, _sender: Option<&AnyObject>) {
            if let Some(ref st) = *self.ivars().state.borrow()
                && let Some(mtm) = MainThreadMarker::new() {
                    confirm_and_clear_history(st, mtm);
                }
        }

        #[unsafe(method(menuOpenSettings:))]
        fn menu_open_settings(&self, _sender: Option<&AnyObject>) {
            if let Some(ref st) = *self.ivars().state.borrow()
                && let Some(mtm) = MainThreadMarker::new() {
                    open_settings_window(st, None, mtm);
                }
        }

        #[unsafe(method(menuCheckUpdates:))]
        fn menu_check_updates(&self, _sender: Option<&AnyObject>) {
            updater_ui::start_update_check(true);
        }

        #[unsafe(method(menuQuit:))]
        fn menu_quit(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                NSApplication::sharedApplication(mtm).terminate(None);
            }
        }
    }
);

impl RekoAppDelegate {
    pub fn new(start_in_background: bool, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(RekoAppDelegateIvars {
            start_in_background: Cell::new(start_in_background),
            state: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn set_pause(&self, duration: Option<Duration>, manual: bool) {
        let Some(ref st) = *self.ivars().state.borrow() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        st.manually_paused.set(manual);
        st.pause_until.set(duration.map(|d| Instant::now() + d));
        let cc = current_change_count();
        st.last_change_count.set(cc);
        st.capture_boundary.workspace_changed(cc);
        self.sync_status_item(st, mtm);
        let lang = current_lang(st);
        let msg = if manual {
            lang.t("已暂停剪贴板监听", "Clipboard recording paused")
        } else if let Some(d) = duration {
            if d.as_secs() >= 900 {
                lang.t("已暂停监听 15 分钟", "Paused recording for 15 min")
            } else {
                lang.t("已暂停监听 5 分钟", "Paused recording for 5 min")
            }
        } else {
            lang.t("已恢复剪贴板监听", "Clipboard recording resumed")
        };
        show_hud(st, msg, mtm);
    }

    fn register_notifications(&self) {
        let dist = NSDistributedNotificationCenter::defaultCenter();
        unsafe {
            dist.addObserver_selector_name_object(
                self,
                sel!(onDistributedToggle:),
                Some(&NSString::from_str(TOGGLE_NOTIFICATION_NAME)),
                None,
            );
            dist.addObserver_selector_name_object(
                self,
                sel!(onSystemThemeChanged:),
                Some(&NSString::from_str(SYSTEM_THEME_CHANGED_NOTIFICATION)),
                None,
            );
        }

        let ws_nc = NSWorkspace::sharedWorkspace().notificationCenter();
        unsafe {
            for name in [
                NSWorkspaceDidActivateApplicationNotification,
                NSWorkspaceDidDeactivateApplicationNotification,
                NSWorkspaceDidLaunchApplicationNotification,
                NSWorkspaceDidTerminateApplicationNotification,
            ] {
                ws_nc.addObserver_selector_name_object(
                    self,
                    sel!(onWorkspaceApplicationChanged:),
                    Some(name),
                    None,
                );
            }
            ws_nc.addObserver_selector_name_object(
                self,
                sel!(onWorkspaceWillSleep:),
                Some(NSWorkspaceWillSleepNotification),
                None,
            );
            ws_nc.addObserver_selector_name_object(
                self,
                sel!(onWorkspaceWillSleep:),
                Some(NSWorkspaceScreensDidSleepNotification),
                None,
            );
            ws_nc.addObserver_selector_name_object(
                self,
                sel!(onWorkspaceDidWake:),
                Some(NSWorkspaceDidWakeNotification),
                None,
            );
            ws_nc.addObserver_selector_name_object(
                self,
                sel!(onWorkspaceDidWake:),
                Some(NSWorkspaceScreensDidWakeNotification),
                None,
            );
        }
    }

    fn sync_status_item(&self, st: &Rc<AppState>, mtm: MainThreadMarker) {
        let show = st.settings.borrow().show_menu_bar_icon
            || !st
                .hotkeys
                .borrow()
                .as_ref()
                .is_some_and(HotKeyManager::summon_available);
        let bar = NSStatusBar::systemStatusBar();
        if !show {
            if let Some(item) = st.status_item.borrow_mut().take() {
                bar.removeStatusItem(&item);
            }
            return;
        }

        let item = {
            let mut slot = st.status_item.borrow_mut();
            if slot.is_none() {
                let created = bar.statusItemWithLength(NSVariableStatusItemLength);
                *slot = Some(created);
            }
            slot.as_ref().unwrap().clone()
        };

        let paused = is_recording_paused(st);
        if let Some(btn) = item.button(mtm) {
            let sym_name = if paused {
                "pause.circle"
            } else {
                "doc.on.clipboard"
            };
            if let Some(img) = sf_symbol(sym_name, 16.0) {
                img.setTemplate(true);
                btn.setImage(Some(&img));
                btn.setTitle(&NSString::from_str(""));
            } else {
                btn.setTitle(&NSString::from_str(if paused {
                    "Reko ⏸"
                } else {
                    "Reko"
                }));
            }
        }

        let menu = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str("Reko"));
        let lang = current_lang(st);
        let summon_str = st.settings.borrow().summon_hotkey.display_string();
        let stack_str = st.settings.borrow().stack_hotkey.display_string();

        let add = |title: &str, action: objc2::runtime::Sel| {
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
        };

        add(
            &format!(
                "{} ({summon_str})",
                lang.t("打开剪贴板历史", "Open Clipboard History")
            ),
            sel!(menuOpenPanel:),
        );
        add(
            lang.t("偏好设置与快捷键… (⌘,)", "Settings & Shortcuts… (⌘,)"),
            sel!(menuOpenSettings:),
        );
        add(
            &format!(
                "{} ({stack_str})",
                lang.t("切换连续粘贴队列", "Toggle Paste Stack")
            ),
            sel!(menuToggleStack:),
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        if paused {
            add(
                lang.t("恢复剪贴板监听", "Resume Recording"),
                sel!(menuToggleManualPause:),
            );
        } else {
            add(
                lang.t("暂停监听 5 分钟", "Pause for 5 Minutes"),
                sel!(menuPause5Min:),
            );
            add(
                lang.t("暂停监听 15 分钟", "Pause for 15 Minutes"),
                sel!(menuPause15Min:),
            );
            add(
                lang.t("暂停监听（直到手动恢复）", "Pause Until Resumed"),
                sel!(menuToggleManualPause:),
            );
        }
        add(
            lang.t("清空未置顶历史…", "Clear Unpinned History…"),
            sel!(menuClearHistory:),
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(
            lang.t("检查更新…", "Check for Updates…"),
            sel!(menuCheckUpdates:),
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(lang.t("退出 Reko", "Quit Reko"), sel!(menuQuit:));

        item.setMenu(Some(&menu));
    }
}

// ---------------------------------------------------------------------------
// Core Runtime Loops & Action Handlers
// ---------------------------------------------------------------------------

fn is_recording_paused(st: &AppState) -> bool {
    st.manually_paused.get()
        || st
            .pause_until
            .get()
            .is_some_and(|until| Instant::now() < until)
}

fn expire_pause(deadline: &Cell<Option<Instant>>, now: Instant) -> bool {
    if deadline.get().is_some_and(|until| now >= until) {
        deadline.set(None);
        return true;
    }
    false
}

fn schedule_poll_timer(st: &Rc<AppState>, interval: f64) {
    if let Some(old) = st.poll_timer.borrow_mut().take() {
        old.invalidate();
    }
    st.current_poll_interval.set(interval);

    let weak = Rc::downgrade(st);
    let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
        let Some(state) = weak.upgrade() else { return };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };

        let captured = poll_pasteboard_now(&state, false, mtm);

        // Refresh UI if background Vision OCR completed a new image while panel is visible
        let ocr_seq = state.ocr_worker.completed_seq();
        if ocr_seq != state.last_ocr_seq.get() {
            state.last_ocr_seq.set(ocr_seq);
            if state.panel_visible.get() {
                reload_panel_data(&state, mtm);
            }
            refresh_settings_if_open(&state, mtm);
        }

        // Adaptive low-power backoff: 0.35s active -> 0.75s idle -> 1.5s deep idle
        let idle_secs = state.last_activity_at.borrow().elapsed().as_secs();
        let desired = if captured || state.panel_visible.get() || idle_secs < 30 {
            0.35
        } else if idle_secs < 300 {
            0.75
        } else {
            1.50
        };
        if (desired - state.current_poll_interval.get()).abs() > 0.05 {
            schedule_poll_timer(&state, desired);
        }
    });

    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(interval, true, &block) };
    timer.setTolerance(interval * 0.3);
    *st.poll_timer.borrow_mut() = Some(timer);
}

/// Checks `NSPasteboard.changeCount` (zero-allocation fast path) and ingests new copies.
fn poll_pasteboard_now(st: &Rc<AppState>, force: bool, mtm: MainThreadMarker) -> bool {
    let cc = current_change_count();
    if expire_pause(&st.pause_until, Instant::now()) {
        // A change since the last tick may still have happened during the pause.
        st.last_change_count.set(cc);
        st.capture_boundary.workspace_changed(cc);
        if let Some(cb) = st.sync_menu_cb.borrow().as_ref() {
            cb(mtm);
        }
        return false;
    }
    if !force && cc == st.last_change_count.get() && !st.capture_boundary.awaiting_recheck(cc) {
        return false;
    }
    st.last_change_count.set(cc);
    if is_recording_paused(st) || is_self_write(cc) {
        return false;
    }

    let settings = st.settings.borrow().clone();
    let capture = || -> Result<_, String> {
        let guard = st.blobs.lock_writes().map_err(|e| e.to_string())?;
        let Some(input) = capture_current_pasteboard(&guard, &settings, cc, &st.capture_boundary)?
        else {
            return Ok(None);
        };
        let (id, _) = st.db.upsert_item(&input)?;
        Ok(Some((id, input.kind)))
    };
    let (item_id, kind) = match capture() {
        Ok(Some(item)) => item,
        Ok(None) => return false,
        Err(error) => {
            show_hud(
                st,
                &format!(
                    "{} · {error}",
                    current_lang(st).t("未保存剪贴板记录", "Clipboard capture failed")
                ),
                mtm,
            );
            return false;
        }
    };

    *st.last_activity_at.borrow_mut() = Instant::now();

    // Enforce retention limits & orphan blob GC
    if let Err(error) = enforce_retention(&st.db, &st.blobs, &settings) {
        eprintln!("Reko history cleanup: {error}");
    }

    // Trigger low-priority background Vision OCR for newly captured images
    if kind == ClipKind::Image && settings.ocr_enabled {
        st.ocr_worker.nudge();
    }

    // If Paste Stack recording is active, auto-enqueue newly copied item!
    {
        let mut stack = st.paste_stack.borrow_mut();
        if stack.active {
            stack.push(item_id);
            let len = stack.len();
            let order = stack.order;
            drop(stack);
            if let Some(ref bar) = *st.stack_bar.borrow() {
                bar.update(true, len, order, current_lang(st), current_theme(st), mtm);
            }
            show_hud(
                st,
                &match current_lang(st) {
                    Lang::Zh => format!("已加入粘贴队列（共 {len} 项）"),
                    Lang::En => format!("Added to Paste Stack ({len})"),
                },
                mtm,
            );
        }
    }

    if st.panel_visible.get() {
        reload_panel_data(st, mtm);
    }
    true
}

fn toggle_panel(st: &Rc<AppState>, mtm: MainThreadMarker) {
    if st.panel_visible.get() {
        hide_panel(st);
    } else {
        show_panel(st, mtm);
    }
}

fn show_panel(st: &Rc<AppState>, mtm: MainThreadMarker) {
    *st.previous_app.borrow_mut() = frontmost_paste_target();
    present_history_panel(st, mtm);
}

// A Reko-owned editor or prompt may temporarily be foreground. Keep the target
// from the original summon when returning from that action.
fn present_history_panel(st: &Rc<AppState>, mtm: MainThreadMarker) {
    // Pick up recently copied content before presenting the panel.
    let _ = poll_pasteboard_now(st, false, mtm);

    if let Some(t) = st.idle_trim_timer.borrow_mut().take() {
        t.invalidate();
    }

    let settings = st.settings.borrow().clone();
    let lang = Lang::resolve(settings.language);
    let frame = compute_panel_frame(settings.layout_mode, settings.popup_position, mtm);

    if let Some(ref panel) = *st.panel.borrow() {
        panel.set_theme(settings.theme);
        panel.setFrame_display(frame, true);
        if let Some(ref hv) = *st.history_view.borrow() {
            hv.apply_size_and_layout(frame.size, settings.layout_mode, lang, settings.theme, mtm);
        }
        reload_panel_data(st, mtm);
        panel.orderFrontRegardless();
        panel.makeKeyWindow();
        if let Some(ref hv) = *st.history_view.borrow() {
            hv.focus_search();
        }
    }

    st.panel_visible.set(true);
    install_outside_click_monitor(st);
}

fn hide_panel(st: &Rc<AppState>) {
    remove_outside_click_monitor(st);
    if let Some(ref panel) = *st.panel.borrow() {
        panel.orderOut(None);
    }
    st.panel_visible.set(false);

    // Schedule memory cache trim 60s after hiding to keep resident RSS < 25 MB.
    if let Some(old) = st.idle_trim_timer.borrow_mut().take() {
        old.invalidate();
    }
    let weak = Rc::downgrade(st);
    let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
        if let Some(s) = weak.upgrade()
            && !s.panel_visible.get()
            && let Some(ref hv) = *s.history_view.borrow()
        {
            hv.trim_caches();
        }
    });
    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(60.0, false, &block) };
    *st.idle_trim_timer.borrow_mut() = Some(timer);
}

fn install_outside_click_monitor(st: &Rc<AppState>) {
    remove_outside_click_monitor(st);
    let weak = Rc::downgrade(st);
    let block = RcBlock::new(move |_event: NonNull<NSEvent>| {
        let Some(state) = weak.upgrade() else { return };
        if !state.panel_visible.get() || state.pin_window.get() {
            return;
        }
        let loc = NSEvent::mouseLocation();
        let inside = state
            .panel
            .borrow()
            .as_ref()
            .map(|p| {
                let f = p.frame();
                loc.x >= f.origin.x
                    && loc.x <= f.origin.x + f.size.width
                    && loc.y >= f.origin.y
                    && loc.y <= f.origin.y + f.size.height
            })
            .unwrap_or(false);
        if !inside {
            hide_panel(&state);
        }
    });
    let mon = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown,
        &block,
    );
    *st.outside_click_monitor.borrow_mut() = mon;
}

fn remove_outside_click_monitor(st: &AppState) {
    if let Some(mon) = st.outside_click_monitor.borrow_mut().take() {
        unsafe {
            NSEvent::removeMonitor(&mon);
        }
    }
}

fn reload_panel_data(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let filter = st.active_filter.get();
    let query = st.search_query.borrow().clone();
    let data = st
        .db
        .query_items(filter, &query, 150)
        .and_then(|items| Ok((items, st.db.list_pinboards()?)));
    let (items, pinboards) = match data {
        Ok(data) => data,
        Err(error) => {
            show_hud(st, &error, mtm);
            return;
        }
    };
    let settings = st.settings.borrow().clone();
    let lang = Lang::resolve(settings.language);
    let (stack_active, stack_len) = {
        let stack = st.paste_stack.borrow();
        (stack.active, stack.len())
    };
    let trusted = is_accessibility_trusted();

    if let Some(ref hv) = *st.history_view.borrow() {
        hv.update_status_flags(
            lang,
            settings.theme,
            st.pin_window.get(),
            stack_active,
            stack_len,
            settings.plain_text_default,
            settings.auto_paste,
            trusted,
            mtm,
        );
        hv.set_data(items, pinboards, filter, mtm);
    }
}

fn load_item(st: &AppState, id: i64, mtm: MainThreadMarker) -> Option<ClipItem> {
    match st.db.get_item(id) {
        Ok(Some(item)) => return Some(item),
        Ok(None) => show_hud(
            st,
            current_lang(st).t("此条历史已删除", "This history item was deleted"),
            mtm,
        ),
        Err(error) => show_hud(st, &error, mtm),
    }
    None
}

fn handle_history_action(st: &Rc<AppState>, action: HistoryAction, mtm: MainThreadMarker) {
    match action {
        HistoryAction::SearchChanged(q) => {
            if let Some(view) = st.history_view.borrow().as_ref() {
                view.end_editing();
            }
            *st.search_query.borrow_mut() = q;
            reload_panel_data(st, mtm);
        }
        HistoryAction::FilterChanged(tab) => {
            if let Some(view) = st.history_view.borrow().as_ref() {
                view.end_editing();
            }
            st.active_filter.set(tab);
            reload_panel_data(st, mtm);
        }
        HistoryAction::ActivateItem {
            id,
            shift_pressed,
            copy_only,
        } => {
            let target = st.previous_app.borrow().clone();
            activate_clip_item(st, id, shift_pressed, copy_only, target, None, mtm);
        }
        HistoryAction::TogglePinItem(id) => {
            if let Some(item) = load_item(st, id, mtm) {
                if let Err(error) = st.db.set_pinned(id, !item.is_pinned) {
                    show_hud(st, &error, mtm);
                    return;
                }
                reload_panel_data(st, mtm);
                show_hud(
                    st,
                    if !item.is_pinned {
                        current_lang(st).t(
                            "已置顶（免疫自动清理）",
                            "Pinned · Excluded from automatic cleanup",
                        )
                    } else {
                        current_lang(st).t("已取消置顶", "Unpinned")
                    },
                    mtm,
                );
            }
        }
        HistoryAction::DeleteItem(id) => {
            if let Err(error) = st.db.delete_item(id) {
                show_hud(st, &error, mtm);
                return;
            }
            if let Some(view) = st.history_view.borrow().as_ref()
                && view.selected_item().is_some_and(|item| item.id == id)
            {
                view.end_editing();
            }
            if let Err(error) = collect_unreferenced(&st.db, &st.blobs) {
                show_hud(st, &error, mtm);
            }
            reload_panel_data(st, mtm);
        }
        HistoryAction::PromptNote(id) => {
            if let Some(item) = load_item(st, id, mtm) {
                hide_panel(st);
                if let Some(new_note) = prompt_single_line_input(
                    current_lang(st).t("设置条目备注 / 别名", "Edit Note or Alias"),
                    current_lang(st).t("备注将置顶显示并参与全文与拼音检索（留空可清除备注）：", "The note appears on the item and can be searched. Leave it blank to remove it."),
                    &item.note, false, current_lang(st),
                    mtm,
                ) {
                    match st.db.set_item_note(id, new_note.trim()) {
                        Ok(()) => show_hud(st, current_lang(st).t("已更新备注", "Note saved"), mtm),
                        Err(error) => show_hud(st, &error, mtm),
                    }
                }
                present_history_panel(st, mtm);
            }
        }
        HistoryAction::SaveEditedText {
            id,
            new_text,
            and_paste,
        } => {
            save_edited_item_text(st, id, &new_text, and_paste, mtm);
        }
        HistoryAction::PromptEditDialog(id) => {
            if let Some(item) = load_item(st, id, mtm) {
                hide_panel(st);
                let mut draft = item.plain_text;
                loop {
                    let Some((edited, and_paste)) =
                        prompt_multiline_editor(&draft, current_lang(st), mtm)
                    else {
                        present_history_panel(st, mtm);
                        break;
                    };
                    if save_edited_item_text(st, id, &edited, and_paste, mtm) {
                        if !and_paste {
                            present_history_panel(st, mtm);
                        }
                        break;
                    }
                    draft = edited;
                }
            }
        }
        HistoryAction::ApplyQuickAction { id, action } => {
            if let Some(item) = load_item(st, id, mtm) {
                match apply_text_action(&item.plain_text, action) {
                    Ok(result) => {
                        deliver_plain_text(st, &result, false, mtm);
                    }
                    Err(err) => {
                        show_hud(st, &err, mtm);
                    }
                }
            }
        }
        HistoryAction::CopyOcrText(id) => {
            if let Some(item) = load_item(st, id, mtm) {
                if !item.ocr_text.trim().is_empty() {
                    if deliver_plain_text(st, item.ocr_text.trim(), true, mtm) {
                        show_hud(
                            st,
                            current_lang(st).t("已提取并复制图中文字", "Image text copied"),
                            mtm,
                        );
                    }
                } else {
                    show_hud(
                        st,
                        current_lang(st).t(
                            "该图片暂无可提取的文字",
                            "No text has been recognized in this image",
                        ),
                        mtm,
                    );
                }
            }
        }
        HistoryAction::SaveImageAs(id) => {
            let Some(item) = load_item(st, id, mtm) else {
                return;
            };
            let Some(hash) = item.blob_hash.as_deref() else {
                show_hud(
                    st,
                    current_lang(st).t("图片附件丢失", "Image attachment missing"),
                    mtm,
                );
                return;
            };
            let ext = item.blob_ext.as_deref().unwrap_or("png");
            match st.blobs.read_blob(hash, ext) {
                Ok(bytes) => {
                    hide_panel(st);
                    if let Err(error) = save_image_dialog(&bytes, ext, current_lang(st), mtm) {
                        show_hud(st, &error, mtm);
                    }
                }
                Err(error) => show_hud(st, &error.to_string(), mtm),
            }
        }
        HistoryAction::OpenUrl(url) => {
            if !st.pin_window.get() {
                hide_panel(st);
            }
            if !open_external_url(&url) {
                show_hud(
                    st,
                    current_lang(st).t("无法打开链接", "Couldn’t open this link"),
                    mtm,
                );
            }
        }
        HistoryAction::RevealInFinder(path) => {
            if !st.pin_window.get() {
                hide_panel(st);
            }
            reveal_in_finder(&path);
        }
        HistoryAction::AddToPasteStack(id) => {
            let mut stack = st.paste_stack.borrow_mut();
            stack.push(id);
            let len = stack.len();
            let order = stack.order;
            drop(stack);
            if let Some(ref bar) = *st.stack_bar.borrow() {
                bar.update(true, len, order, current_lang(st), current_theme(st), mtm);
            }
            reload_panel_data(st, mtm);
            show_hud(
                st,
                &match current_lang(st) {
                    Lang::Zh => format!("已加入粘贴队列（共 {len} 项）"),
                    Lang::En => format!("Added to Paste Stack ({len})"),
                },
                mtm,
            );
        }
        HistoryAction::IgnoreSourceApp {
            bundle_id,
            app_name,
        } => {
            let mut settings = st.settings.borrow().clone();
            if !settings
                .ignored_bundle_ids
                .iter()
                .any(|b| b.eq_ignore_ascii_case(&bundle_id))
            {
                settings.ignored_bundle_ids.push(bundle_id);
                if !apply_updated_settings(st, settings, mtm) {
                    return;
                }
            }
            show_hud(
                st,
                &match current_lang(st) {
                    Lang::Zh => format!("已将「{app_name}」加入隐私黑名单"),
                    Lang::En => format!("Ignoring copies from {app_name}"),
                },
                mtm,
            );
        }
        HistoryAction::ToggleItemPinboard {
            item_id,
            pinboard_id,
            currently_member,
        } => {
            let result = if currently_member {
                st.db.remove_item_from_pinboard(pinboard_id, item_id)
            } else {
                st.db.add_item_to_pinboard(pinboard_id, item_id)
            };
            if let Err(error) = result {
                show_hud(st, &error, mtm);
            }
            reload_panel_data(st, mtm);
        }
        HistoryAction::PromptCreatePinboard => {
            hide_panel(st);
            prompt_and_create_pinboard(st, mtm);
            present_history_panel(st, mtm);
        }
        HistoryAction::ShowSplitPreview => {
            let mut settings = st.settings.borrow().clone();
            settings.layout_mode = LayoutMode::VerticalSplit;
            apply_updated_settings(st, settings, mtm);
        }
        HistoryAction::CycleLayoutMode => {
            let mut settings = st.settings.borrow().clone();
            settings.layout_mode = match settings.layout_mode {
                LayoutMode::VerticalSplit => LayoutMode::VerticalCompact,
                LayoutMode::VerticalCompact => LayoutMode::HorizontalBottom,
                LayoutMode::HorizontalBottom => LayoutMode::VerticalSplit,
            };
            apply_updated_settings(st, settings, mtm);
        }
        HistoryAction::TogglePasteStackMode => {
            toggle_paste_stack_mode(st, mtm);
        }
        HistoryAction::TogglePinWindow => {
            let next = !st.pin_window.get();
            st.pin_window.set(next);
            reload_panel_data(st, mtm);
            show_hud(
                st,
                if next {
                    current_lang(st).t("已钉住浮窗（点选条目不会自动关闭）", "Panel pinned")
                } else {
                    current_lang(st).t("已取消钉住浮窗", "Panel unpinned")
                },
                mtm,
            );
        }
        HistoryAction::OpenSettings => {
            hide_panel(st);
            open_settings_window(st, None, mtm);
        }
        HistoryAction::OpenAccessibilityFix => {
            hide_panel(st);
            open_settings_window(st, Some(SettingsTab::Shortcuts), mtm);
        }
        HistoryAction::ClosePanel => {
            hide_panel(st);
        }
    }
}

enum ClipWriteOutcome {
    Copied,
    AwaitingPaste,
    Deleted,
    Failed,
}

fn activate_clip_item(
    st: &Rc<AppState>,
    id: i64,
    shift_pressed: bool,
    copy_only: bool,
    target: Option<Retained<NSRunningApplication>>,
    stack_index: Option<usize>,
    mtm: MainThreadMarker,
) -> ClipWriteOutcome {
    let item = match st.db.get_item(id) {
        Ok(Some(item)) => item,
        Ok(None) => {
            show_hud(
                st,
                current_lang(st).t("此条历史已删除", "This history item was deleted"),
                mtm,
            );
            return ClipWriteOutcome::Deleted;
        }
        Err(error) => {
            show_hud(st, &error, mtm);
            return ClipWriteOutcome::Failed;
        }
    };
    let settings = st.settings.borrow().clone();
    let prefer_plain = if shift_pressed {
        !settings.plain_text_default
    } else {
        settings.plain_text_default
    };

    let new_cc = match write_item_to_pasteboard(&item, &st.blobs, prefer_plain) {
        Ok(new_cc) => {
            st.last_change_count.set(new_cc);
            if let Err(error) = st.db.touch_item_used(id) {
                eprintln!("Reko: updating item usage failed: {error}");
            }
            new_cc
        }
        Err(e) => {
            show_hud(st, &e, mtm);
            return ClipWriteOutcome::Failed;
        }
    };

    if !st.pin_window.get() {
        hide_panel(st);
    }

    perform_optional_auto_paste(
        st,
        copy_only,
        target,
        new_cc,
        stack_index.map(|index| (index, id)),
        mtm,
    )
}

fn deliver_plain_text(
    st: &Rc<AppState>,
    text: &str,
    copy_only: bool,
    mtm: MainThreadMarker,
) -> bool {
    let target = st.previous_app.borrow().clone();
    let new_cc = match write_plain_text_to_pasteboard(text) {
        Ok(cc) => cc,
        Err(error) => {
            show_hud(st, &error, mtm);
            return false;
        }
    };
    st.last_change_count.set(new_cc);
    if !st.pin_window.get() && !copy_only {
        hide_panel(st);
    }
    perform_optional_auto_paste(st, copy_only, target, new_cc, None, mtm);
    true
}

fn perform_optional_auto_paste(
    st: &Rc<AppState>,
    copy_only: bool,
    target: Option<Retained<NSRunningApplication>>,
    generation: isize,
    stack_item: Option<(usize, i64)>,
    mtm: MainThreadMarker,
) -> ClipWriteOutcome {
    let lang = current_lang(st);
    let manual = lang.t("已复制 · 按 ⌘V 粘贴", "Copied · Press ⌘V to paste");
    if copy_only || !st.settings.borrow().auto_paste {
        show_hud(st, manual, mtm);
        return ClipWriteOutcome::Copied;
    }
    if !is_accessibility_trusted() {
        show_hud(
            st,
            lang.t(
                "已复制 · 自动粘贴需要辅助功能权限",
                "Copied · Auto-paste needs Accessibility permission",
            ),
            mtm,
        );
        return ClipWriteOutcome::Copied;
    }
    let Some(target) = target else {
        show_hud(st, manual, mtm);
        return ClipWriteOutcome::Copied;
    };
    let current = NSWorkspace::sharedWorkspace().frontmostApplication();
    if current.as_deref() != Some(&target) {
        // Restore focus only from Reko's own dialog. A user-selected external
        // app must keep focus even if a panel or activation callback is stale.
        #[allow(deprecated)]
        let restoring = current
            .as_ref()
            .is_some_and(|app| app.processIdentifier() as u32 == std::process::id())
            && !target.isTerminated()
            && target
                .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        if !restoring {
            show_hud(st, manual, mtm);
            return ClipWriteOutcome::Copied;
        }
    }
    let weak = Rc::downgrade(st);
    let pending = stack_item.map(|(index, id)| (generation, index, id));
    if pending.is_some() {
        st.pending_stack_write.set(pending);
    }
    let block = RcBlock::new(move |_t: NonNull<NSTimer>| {
        let Some(st) = weak.upgrade() else { return };
        if pending.is_some() {
            if pending != st.pending_stack_write.get() {
                return;
            }
            st.pending_stack_write.set(None);
        }
        let unchanged = current_change_count() == generation;
        if !unchanged {
            if st.last_change_count.get() == generation {
                show_hud(
                    &st,
                    lang.t(
                        "剪贴板已更新，已取消粘贴",
                        "Clipboard changed · Paste canceled",
                    ),
                    mtm,
                );
            }
        } else if !synthesize_cmd_v(&target) {
            show_hud(&st, manual, mtm);
        }
        if unchanged && let Some((_, index, id)) = pending {
            consume_stack_item(&st, index, id, mtm);
        }
    });
    let _ = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.045, false, &block) };
    ClipWriteOutcome::AwaitingPaste
}

fn save_edited_item_text(
    st: &Rc<AppState>,
    id: i64,
    new_text: &str,
    and_paste: bool,
    mtm: MainThreadMarker,
) -> bool {
    let item = match st.db.get_item(id) {
        Ok(Some(item)) => item,
        Ok(None) => {
            show_hud(
                st,
                current_lang(st).t("此条历史已删除", "This history item was deleted"),
                mtm,
            );
            return false;
        }
        Err(error) => {
            show_hud(st, &error, mtm);
            return false;
        }
    };
    let new_kind = classify_text_kind(new_text, false);
    let new_hash = compute_content_hash(ClipKind::Text, new_text.as_bytes());
    let (py_full, py_init) = build_combined_pinyin(&item.note, new_text, "");
    let saved = st
        .db
        .update_text_content(id, new_text, &new_hash, new_kind, &py_full, &py_init);
    if let Err(error) = saved {
        let message = current_lang(st).t("保存失败", "Save failed");
        show_hud(st, &format!("{message} · {error}"), mtm);
        return false;
    }
    if let Some(view) = st.history_view.borrow().as_ref() {
        view.end_editing();
    }
    reload_panel_data(st, mtm);
    if and_paste {
        deliver_plain_text(st, new_text, false, mtm);
    } else {
        show_hud(st, current_lang(st).t("已保存修改", "Changes saved"), mtm);
    }
    true
}

fn toggle_paste_stack_mode(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let (active, len, order) = {
        let mut stack = st.paste_stack.borrow_mut();
        let now_active = stack.toggle_recording();
        if !now_active {
            st.pending_stack_write.set(None);
        }
        (now_active, stack.len(), stack.order)
    };
    if let Some(ref bar) = *st.stack_bar.borrow() {
        bar.update(active, len, order, current_lang(st), current_theme(st), mtm);
    }
    reload_panel_data(st, mtm);
    show_hud(
        st,
        if active {
            current_lang(st).t(
                "粘贴队列已开启：连续复制自动入队",
                "Paste Stack started · New copies will be added",
            )
        } else {
            current_lang(st).t("已退出粘贴队列", "Paste Stack stopped")
        },
        mtm,
    );
}

fn handle_stack_hotkey(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let active_has_items = {
        let stack = st.paste_stack.borrow();
        stack.active && !stack.is_empty()
    };
    if active_has_items {
        pop_paste_stack_next(st, mtm);
    } else {
        toggle_paste_stack_mode(st, mtm);
    }
}

fn handle_stack_bar_event(st: &Rc<AppState>, ev: StackBarEvent, mtm: MainThreadMarker) {
    match ev {
        StackBarEvent::PopNext => pop_paste_stack_next(st, mtm),
        StackBarEvent::ToggleOrder => {
            let mut settings = st.settings.borrow().clone();
            settings.stack_order = match settings.stack_order {
                crate::core::model::StackOrder::Fifo => crate::core::model::StackOrder::Lifo,
                crate::core::model::StackOrder::Lifo => crate::core::model::StackOrder::Fifo,
            };
            apply_updated_settings(st, settings, mtm);
        }
        StackBarEvent::ClearAndClose => {
            st.pending_stack_write.set(None);
            st.paste_stack.borrow_mut().clear();
            if let Some(ref bar) = *st.stack_bar.borrow() {
                bar.update(
                    false,
                    0,
                    st.settings.borrow().stack_order,
                    current_lang(st),
                    current_theme(st),
                    mtm,
                );
            }
            reload_panel_data(st, mtm);
        }
    }
}

fn pop_paste_stack_next(st: &Rc<AppState>, mtm: MainThreadMarker) {
    if st.pending_stack_write.get().is_some() {
        return;
    }
    let (index, id) = {
        let stack = st.paste_stack.borrow();
        let Some(id) = stack.peek_next() else {
            show_hud(
                st,
                current_lang(st).t("粘贴队列为空", "Paste Stack is empty"),
                mtm,
            );
            return;
        };
        let index = match stack.order {
            crate::core::model::StackOrder::Fifo => 0,
            crate::core::model::StackOrder::Lifo => stack.len() - 1,
        };
        (index, id)
    };
    match activate_clip_item(
        st,
        id,
        false,
        false,
        frontmost_paste_target(),
        Some(index),
        mtm,
    ) {
        ClipWriteOutcome::Copied | ClipWriteOutcome::Deleted => {
            consume_stack_item(st, index, id, mtm)
        }
        ClipWriteOutcome::AwaitingPaste | ClipWriteOutcome::Failed => (),
    }
}

fn consume_stack_item(st: &Rc<AppState>, index: usize, id: i64, mtm: MainThreadMarker) {
    let (active, remaining, order) = {
        let mut stack = st.paste_stack.borrow_mut();
        stack.consume_at(index, id);
        (stack.active, stack.len(), stack.order)
    };
    if let Some(ref bar) = *st.stack_bar.borrow() {
        bar.update(
            active,
            remaining,
            order,
            current_lang(st),
            current_theme(st),
            mtm,
        );
    }
    reload_panel_data(st, mtm);
}

fn report_hotkey_result(st: &AppState, result: Result<(), String>, mtm: MainThreadMarker) {
    if let Err(error) = result {
        show_hud(
            st,
            &format!(
                "{} · {error}",
                current_lang(st).t("快捷键不可用", "Shortcut unavailable")
            ),
            mtm,
        );
    }
}

fn current_lang(st: &AppState) -> Lang {
    Lang::resolve(st.settings.borrow().language)
}

fn current_theme(st: &AppState) -> ThemeMode {
    st.settings.borrow().theme
}

fn show_hud(st: &AppState, msg: &str, mtm: MainThreadMarker) {
    if let Some(ref hud) = *st.hud.borrow() {
        hud.show(msg, 1.15, current_theme(st), mtm);
    }
}

fn apply_theme_and_lang_live(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let settings = st.settings.borrow().clone();
    let lang = Lang::resolve(settings.language);
    updater_ui::set_update_language(lang);
    if let Some(ref panel) = *st.panel.borrow() {
        panel.set_theme(settings.theme);
        if let Some(ref hv) = *st.history_view.borrow() {
            hv.apply_size_and_layout(
                panel.frame().size,
                settings.layout_mode,
                lang,
                settings.theme,
                mtm,
            );
        }
    }
    reload_panel_data(st, mtm);
    refresh_settings_if_open(st, mtm);
    let stack = st.paste_stack.borrow();
    if stack.active
        && let Some(ref bar) = *st.stack_bar.borrow()
    {
        bar.update(true, stack.len(), stack.order, lang, settings.theme, mtm);
    }
    if let Some(ref cb) = *st.sync_menu_cb.borrow() {
        cb(mtm);
    }
}

// ---------------------------------------------------------------------------
// Settings Window & Native Dialog Helpers
// ---------------------------------------------------------------------------

fn build_settings_snapshot(st: &AppState) -> Result<SettingsSnapshot, String> {
    Ok(SettingsSnapshot {
        settings: st.settings.borrow().clone(),
        pinboards: st.db.list_pinboards()?,
        db_stats: st.db.db_stats()?,
        backing_up: st.backup.borrow().is_some(),
        ocr_stats: st.db.ocr_stats()?,
        disk_bytes: st.blobs.total_disk_bytes(),
    })
}

fn refresh_settings_if_open(st: &AppState, mtm: MainThreadMarker) {
    let controller = st.settings_ctrl.borrow().clone();
    if let Some(ctrl) = controller
        && ctrl.is_visible()
    {
        match build_settings_snapshot(st) {
            Ok(snap) => ctrl.refresh(snap, mtm),
            Err(error) => show_hud(st, &error, mtm),
        }
    }
}

fn open_settings_window(st: &Rc<AppState>, tab: Option<SettingsTab>, mtm: MainThreadMarker) {
    let snap = match build_settings_snapshot(st) {
        Ok(snap) => snap,
        Err(error) => {
            show_hud(st, &error, mtm);
            return;
        }
    };
    let existing = st.settings_ctrl.borrow().clone();
    let ctrl = existing.unwrap_or_else(|| {
        let weak = Rc::downgrade(st);
        let ctrl = SettingsWindowController::new(
            snap.clone(),
            Rc::new(move |ev| {
                let Some(state) = weak.upgrade() else { return };
                let Some(m) = MainThreadMarker::new() else {
                    return;
                };
                handle_settings_event(&state, ev, m);
            }),
            mtm,
        );
        *st.settings_ctrl.borrow_mut() = Some(ctrl.clone());
        ctrl
    });
    ctrl.show(tab, snap, mtm);
}

fn handle_settings_event(st: &Rc<AppState>, ev: SettingsEvent, mtm: MainThreadMarker) {
    match ev {
        SettingsEvent::SettingsUpdated(new_settings) => {
            apply_updated_settings(st, new_settings, mtm);
        }
        SettingsEvent::SetHotkeysSuspended(suspended) => {
            let result = st.hotkeys.borrow_mut().as_mut().map(|hk| {
                if suspended {
                    hk.suspend();
                    Ok(())
                } else {
                    hk.resume()
                }
            });
            if let Some(result) = result {
                report_hotkey_result(st, result, mtm);
            }
            if let Some(cb) = st.sync_menu_cb.borrow().as_ref() {
                cb(mtm);
            }
        }
        SettingsEvent::ClearUnpinnedHistory => {
            confirm_and_clear_history(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::PromptCreatePinboard => {
            prompt_and_create_pinboard(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::DeletePinboard(id) => {
            if let Err(error) = st.db.delete_pinboard(id) {
                show_hud(st, &error, mtm);
                return;
            }
            if st.active_filter.get() == FilterTab::Pinboard(id) {
                st.active_filter.set(FilterTab::All);
            }
            reload_panel_data(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::PickIgnoredApp => {
            if let Some(bid) = pick_app_bundle_id(current_lang(st), mtm) {
                let mut s = st.settings.borrow().clone();
                if !s
                    .ignored_bundle_ids
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(&bid))
                {
                    s.ignored_bundle_ids.push(bid);
                    apply_updated_settings(st, s, mtm);
                }
                refresh_settings_if_open(st, mtm);
            }
        }
        SettingsEvent::RemoveIgnoredApp(bid) => {
            let mut s = st.settings.borrow().clone();
            s.ignored_bundle_ids
                .retain(|b| !b.eq_ignore_ascii_case(&bid));
            apply_updated_settings(st, s, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::TriggerOcrRescan => {
            if let Err(error) = st.db.queue_unindexed_images_for_ocr() {
                show_hud(st, &error, mtm);
                return;
            }
            st.ocr_worker.rescan_once();
            show_hud(
                st,
                current_lang(st).t(
                    "已开始后台补扫未索引图片",
                    "Queued unindexed images for OCR",
                ),
                mtm,
            );
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::ExportBackup { encrypted } => {
            run_export_backup_flow(st, encrypted, mtm);
        }
        SettingsEvent::CancelBackup => {
            if let Some(task) = st.backup.borrow().as_ref() {
                task.store(true, Ordering::Relaxed);
            }
        }
        SettingsEvent::ImportBackup => {
            run_import_backup_flow(st, mtm);
            reload_panel_data(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::RefreshAll => {
            reload_panel_data(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
    }
}

fn apply_updated_settings(
    st: &Rc<AppState>,
    new_settings: AppSettings,
    mtm: MainThreadMarker,
) -> bool {
    let old = st.settings.borrow().clone();
    let hotkeys_changed = (old.summon_hotkey, old.stack_hotkey)
        != (new_settings.summon_hotkey, new_settings.stack_hotkey);
    let login_changed = old.launch_at_login != new_settings.launch_at_login;
    let bind = |settings: &AppSettings| {
        st.hotkeys
            .borrow_mut()
            .as_mut()
            .ok_or_else(|| "Carbon hotkeys unavailable".to_owned())?
            .rebind(settings.summon_hotkey, settings.stack_hotkey)
    };
    let commit = || -> Result<(), String> {
        if hotkeys_changed {
            bind(&new_settings)?;
        }
        if login_changed
            && let Err(e) = autostart::set_autostart_enabled(new_settings.launch_at_login)
        {
            let mut detail = e.to_string();
            if hotkeys_changed && let Err(rollback) = bind(&old) {
                detail.push_str(&format!(" · {rollback}"));
            }
            return Err(detail);
        }
        if let Err(e) = new_settings.save_to_path(&st.settings_path) {
            let mut errors = vec![e.to_string()];
            if login_changed && let Err(e) = autostart::set_autostart_enabled(old.launch_at_login) {
                errors.push(e.to_string());
            }
            if hotkeys_changed && let Err(e) = bind(&old) {
                errors.push(e);
            }
            return Err(errors.join(" · "));
        }
        Ok(())
    };
    if let Err(error) = commit() {
        if let Some(cb) = st.sync_menu_cb.borrow().as_ref() {
            cb(mtm);
        }
        refresh_settings_if_open(st, mtm);
        let lang = current_lang(st);
        updater_ui::show_info_alert(
            lang.t("设置修改失败", "Couldn’t apply settings"),
            &error,
            mtm,
        );
        return false;
    }
    if old.ignored_bundle_ids != new_settings.ignored_bundle_ids
        || old.ignore_password_managers != new_settings.ignore_password_managers
    {
        let cc = current_change_count();
        st.capture_boundary.workspace_changed(cc);
        st.last_change_count.set(cc);
    }
    *st.settings.borrow_mut() = new_settings.clone();
    if old.ocr_enabled != new_settings.ocr_enabled {
        st.ocr_worker.set_enabled(new_settings.ocr_enabled);
    }
    if old.stack_order != new_settings.stack_order {
        st.paste_stack.borrow_mut().order = new_settings.stack_order;
    }
    if (old.max_items, old.max_image_disk_mb, old.expire_days)
        != (
            new_settings.max_items,
            new_settings.max_image_disk_mb,
            new_settings.expire_days,
        )
        && let Err(error) = enforce_retention(&st.db, &st.blobs, &new_settings)
    {
        show_hud(st, &error, mtm);
    }
    if (old.layout_mode, old.popup_position)
        != (new_settings.layout_mode, new_settings.popup_position)
        && let Some(panel) = st.panel.borrow().as_ref()
    {
        panel.setFrame_display(
            compute_panel_frame(new_settings.layout_mode, new_settings.popup_position, mtm),
            true,
        );
    }
    apply_theme_and_lang_live(st, mtm);
    true
}

fn confirm_and_clear_history(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let lang = current_lang(st);
    hide_panel(st);
    activate_reko_app(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(
        lang.t("清空未置顶剪贴板历史？", "Clear Unpinned History?"),
    ));
    let clear_board = st.settings.borrow().clear_system_pasteboard_on_clear;
    let mut details = lang.t("已置顶或收藏到分组的条目将保留。其余条目与未使用附件将被永久删除。", "Pinned items and items in pinboards will be kept. All other items and unused attachments will be deleted permanently.").to_owned();
    if clear_board {
        details.push_str(lang.t(
            " 系统剪贴板也将被清空。",
            " The system clipboard will also be cleared.",
        ));
    }
    alert.setInformativeText(&NSString::from_str(&details));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("确认清空", "Clear History")));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("取消", "Cancel")));
    if alert.runModal() == NSAlertFirstButtonReturn {
        if let Err(error) = st
            .db
            .clear_unpinned()
            .and_then(|_| collect_unreferenced(&st.db, &st.blobs))
        {
            show_hud(st, &error, mtm);
            return;
        }
        if clear_board {
            let cc = clear_system_pasteboard();
            st.last_change_count.set(cc);
        }
        show_hud(
            st,
            current_lang(st).t("已清空未置顶历史", "Unpinned history cleared"),
            mtm,
        );
    }
}

fn prompt_and_create_pinboard(st: &Rc<AppState>, mtm: MainThreadMarker) {
    if let Some(name) = prompt_single_line_input(
        current_lang(st).t("新建分组收藏夹（Pinboard）", "Create Pinboard"),
        current_lang(st).t(
            "输入分组名称（例如：常用命令、发票财务、工作模板）：",
            "Enter a name for this pinboard.",
        ),
        "",
        false,
        current_lang(st),
        mtm,
    ) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            let count = match st.db.list_pinboards() {
                Ok(items) => items.len(),
                Err(error) => {
                    show_hud(st, &error, mtm);
                    return;
                }
            };
            let color = PINBOARD_PALETTE[count % PINBOARD_PALETTE.len()];
            match st.db.create_pinboard(trimmed, color) {
                Ok(_) => show_hud(
                    st,
                    &match current_lang(st) {
                        Lang::Zh => format!("已创建分组「{trimmed}」"),
                        Lang::En => format!("Created pinboard “{trimmed}”"),
                    },
                    mtm,
                ),
                Err(e) => show_hud(st, &e, mtm),
            }
        }
    }
}

fn prompt_single_line_input(
    title: &str,
    info: &str,
    initial: &str,
    secure: bool,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Option<String> {
    activate_reko_app(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(info));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("确定", "OK")));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("取消", "Cancel")));
    let frame = CGRect::new(CGPoint::ZERO, CGSize::new(300.0, 24.0));
    let input = if secure {
        objc2_app_kit::NSSecureTextField::initWithFrame(mtm.alloc(), frame).into_super()
    } else {
        NSTextField::initWithFrame(mtm.alloc(), frame)
    };
    input.setStringValue(&NSString::from_str(initial));
    alert.setAccessoryView(Some(&input));
    let _ = alert.window().makeFirstResponder(Some(&input));

    if alert.runModal() == NSAlertFirstButtonReturn {
        Some(input.stringValue().to_string())
    } else {
        None
    }
}

fn prompt_multiline_editor(
    initial: &str,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Option<(String, bool)> {
    activate_reko_app(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(
        lang.t("在线编辑历史文本", "Edit Clipboard Text"),
    ));
    alert.setInformativeText(&NSString::from_str(lang.t(
        "修改后可保存回历史，或直接保存并粘贴：",
        "Save the edited text to history, or save and paste it.",
    )));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("保存并粘贴", "Save and Paste")));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("仅保存", "Save Only")));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("取消", "Cancel")));

    let sv = NSScrollView::initWithFrame(
        mtm.alloc::<NSScrollView>(),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(380.0, 180.0)),
    );
    sv.setHasVerticalScroller(true);
    let tv = NSTextView::initWithFrame(
        mtm.alloc::<NSTextView>(),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(365.0, 180.0)),
    );
    tv.setEditable(true);
    tv.setSelectable(true);
    tv.setRichText(false);
    tv.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, unsafe {
        NSFontWeightRegular
    })));
    tv.setString(&NSString::from_str(initial));
    sv.setDocumentView(Some(&tv));
    alert.setAccessoryView(Some(&sv));
    let _ = alert.window().makeFirstResponder(Some(&tv));

    let resp = alert.runModal();
    if resp == NSAlertFirstButtonReturn {
        Some((tv.string().to_string(), true))
    } else if resp == objc2_app_kit::NSAlertSecondButtonReturn {
        Some((tv.string().to_string(), false))
    } else {
        None
    }
}

fn save_image_dialog(
    bytes: &[u8],
    ext: &str,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Result<(), String> {
    activate_reko_app(mtm);
    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&NSString::from_str(
        lang.t("图片另存为", "Save Image As"),
    )));
    panel.setNameFieldStringValue(&NSString::from_str(&format!("reko-image.{ext}")));
    if panel.runModal() == NSModalResponseOK {
        let url = panel.URL().ok_or("No destination URL")?;
        let data = objc2_foundation::NSData::with_bytes(bytes);
        data.writeToURL_options_error(&url, objc2_foundation::NSDataWritingOptions::Atomic)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn pick_app_bundle_id(lang: Lang, mtm: MainThreadMarker) -> Option<String> {
    activate_reko_app(mtm);
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(
        lang.t("选择要忽略的应用程序", "Choose an App to Ignore"),
    )));
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    let apps_url = NSURL::fileURLWithPath(&NSString::from_str("/Applications"));
    panel.setDirectoryURL(Some(&apps_url));

    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    let url = panel.URL()?;
    let path = url.path()?;
    let bundle = NSBundle::bundleWithPath(&path)?;
    bundle.bundleIdentifier().map(|s| s.to_string())
}

fn run_export_backup_flow(st: &Rc<AppState>, encrypted: bool, mtm: MainThreadMarker) {
    let password = if encrypted {
        let pwd = prompt_single_line_input(
            current_lang(st).t("设置加密备份密码", "Set Backup Password"),
            current_lang(st).t(
                "请记住此密码，恢复备份时需要输入完全一致的密码：",
                "Enter a password. You will need it to restore this backup.",
            ),
            "",
            true,
            current_lang(st),
            mtm,
        );
        let Some(p) = pwd else { return };
        if p.trim().is_empty() {
            updater_ui::show_info_alert(
                current_lang(st).t("需要备份密码", "Backup password required"),
                current_lang(st).t(
                    "请输入非空密码，然后重新导出。",
                    "Enter a non-empty password to export an encrypted backup.",
                ),
                mtm,
            );
            return;
        }
        Some(p)
    } else {
        None
    };

    activate_reko_app(mtm);
    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&NSString::from_str(
        current_lang(st).t("导出 Reko 剪贴板备份", "Export Reko Backup"),
    )));
    let default_name = if encrypted {
        "reko-backup.rekobak"
    } else {
        "reko-backup.json"
    };
    panel.setNameFieldStringValue(&NSString::from_str(default_name));
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(url) = panel.URL() else { return };
    let Some(path_ns) = url.path() else { return };
    let dest = PathBuf::from(path_ns.to_string());

    start_backup(
        st,
        mtm,
        move |db, store, cancel| export_backup(db, store, &dest, password.as_deref(), cancel),
        false,
    );
}

fn run_import_backup_flow(st: &Rc<AppState>, mtm: MainThreadMarker) {
    activate_reko_app(mtm);
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(
        current_lang(st).t("导入 Reko 备份文件", "Import Reko Backup"),
    )));
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(url) = panel.URL() else { return };
    let Some(path_ns) = url.path() else { return };
    let src = PathBuf::from(path_ns.to_string());

    if st.backup.borrow().is_some() {
        return;
    }
    let db = Arc::clone(&st.db);
    let store = st.blobs.clone();
    let state = Rc::clone(st);
    mistkit::background(
        mtm,
        move || {
            let result = is_encrypted_history_backup(&db, &store, &src);
            (src, result)
        },
        move |(src, needs_pwd), mtm| {
            let st = &state;
            let needs_pwd = match needs_pwd {
                Ok(v) => v,
                Err(e) => {
                    show_backup_import_error(st, &e, mtm);
                    return;
                }
            };
            let password = if needs_pwd {
                let Some(p) = prompt_single_line_input(
                    current_lang(st).t("输入备份密码", "Enter Backup Password"),
                    current_lang(st).t(
                        "检测到此备份文件已加密，请输入导出时设置的密码：",
                        "Enter the password used to encrypt the backup.",
                    ),
                    "",
                    true,
                    current_lang(st),
                    mtm,
                ) else {
                    return;
                };
                Some(p)
            } else {
                None
            };

            start_backup(
                st,
                mtm,
                move |db, store, cancel| {
                    import_backup(db, store, &src, password.as_deref(), cancel)
                },
                true,
            );
        },
    );
}

fn start_backup(
    st: &Rc<AppState>,
    mtm: MainThreadMarker,
    work: impl FnOnce(
        &HistoryDb,
        &BlobStore,
        &AtomicBool,
    ) -> Result<crate::core::backup::BackupSummary, String>
    + Send
    + 'static,
    importing: bool,
) {
    if st.backup.borrow().is_some() {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    st.backup.replace(Some(Arc::clone(&cancel)));
    if let Some(ctrl) = st.settings_ctrl.borrow().as_ref() {
        ctrl.set_backup_active(true, mtm);
    }
    let db = Arc::clone(&st.db);
    let store = st.blobs.clone();
    let state = Rc::clone(st);
    mistkit::background(
        mtm,
        move || work(&db, &store, &cancel),
        move |res, mtm| {
            let st = &state;
            let cancelled = st.backup.take().is_some_and(|c| c.load(Ordering::Relaxed));
            if let Some(ctrl) = st.settings_ctrl.borrow().as_ref() {
                ctrl.set_backup_active(false, mtm);
            }
            let lang = current_lang(st);
            match res {
                Ok(summary) => {
                    if importing {
                        if st.settings.borrow().ocr_enabled {
                            st.ocr_worker.nudge();
                        }
                        if st.panel_visible.get() {
                            reload_panel_data(st, mtm);
                        }
                        refresh_settings_if_open(st, mtm);
                    }
                    let verb = if importing {
                        lang.t("已导入", "Imported")
                    } else {
                        lang.t("已导出", "Exported")
                    };
                    let (n, b, a) = (
                        summary.items_count,
                        summary.pinboards_count,
                        summary.blobs_count,
                    );
                    let text = match lang {
                        Lang::Zh => format!("{verb} {n} 条记录、{b} 个分组、{a} 个附件"),
                        Lang::En => format!("{verb} {n} items, {b} pinboards and {a} attachments"),
                    };
                    show_hud(st, &text, mtm)
                }
                Err(_) if cancelled => show_hud(st, lang.t("操作已取消", "Cancelled"), mtm),
                Err(error) if importing => show_backup_import_error(st, &error, mtm),
                Err(error) => updater_ui::show_info_alert(
                    lang.t("导出备份失败", "Backup export failed"),
                    &error,
                    mtm,
                ),
            }
        },
    );
}

fn show_backup_import_error(st: &AppState, error: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(
        current_lang(st).t("导入备份失败", "Backup import failed"),
    ));
    alert.setInformativeText(&NSString::from_str(error));
    let _ = alert.runModal();
}

#[cfg(test)]
mod pause_tests {
    use super::*;

    #[test]
    fn timed_pause_expires_exactly_once() {
        let now = Instant::now();
        let until = now + Duration::from_secs(1);
        let pause = Cell::new(Some(until));
        assert!(!expire_pause(&pause, now));
        assert!(expire_pause(&pause, until));
        assert_eq!(pause.get(), None);
        assert!(!expire_pause(&pause, until));
    }
}
