mod backup;
mod capture;
mod dialogs;
mod history;
#[cfg(test)]
mod pause_tests;
mod settings;
mod stack;
use backup::{run_export_backup_flow, run_import_backup_flow};
use capture::{is_recording_paused, poll_pasteboard_now, schedule_poll_timer};
use dialogs::{
    begin_pick_app_bundle_id, confirm_and_clear_history, prompt_and_create_pinboard,
    prompt_multiline_editor, prompt_single_line_input, save_image_dialog,
};
use history::handle_history_action;
use settings::{
    apply_theme_and_lang_live, apply_updated_settings, open_settings_window,
    refresh_settings_if_open,
};
use stack::{consume_stack_item, handle_stack_hotkey, toggle_paste_stack_mode};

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
    NSVariableStatusItemLength, NSWindow, NSWorkspace,
    NSWorkspaceDidActivateApplicationNotification, NSWorkspaceDidDeactivateApplicationNotification,
    NSWorkspaceDidLaunchApplicationNotification, NSWorkspaceDidTerminateApplicationNotification,
    NSWorkspaceDidWakeNotification, NSWorkspaceScreensDidSleepNotification,
    NSWorkspaceScreensDidWakeNotification, NSWorkspaceWillSleepNotification,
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
use mistkit::ui::updater as updater_ui;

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
    resume: RefCell<Option<crate::ui::history_view::Resume>>,
    pressure: std::cell::OnceCell<mistkit::memory::PressureWatch>,
    pub pause_until: Cell<Option<Instant>>,
    pub manually_paused: Cell<bool>,

    // UI controllers
    pub status_item: RefCell<Option<Retained<NSStatusItem>>>,
    pub panel: RefCell<Option<Retained<RekoPanel>>>,
    pub history_view: RefCell<Option<Rc<HistoryPanelView>>>,
    pub settings_ctrl: RefCell<Option<Rc<SettingsWindowController>>>,
    settings_tab: Cell<SettingsTab>,
    pub hud: RefCell<Option<RekoHud>>,
    pub stack_bar: RefCell<Option<PasteStackBar>>,
    pub hotkeys: RefCell<Option<HotKeyManager>>,

    // Interaction state
    pub panel_visible: Cell<bool>,
    pub pin_window: Cell<bool>,
    pub active_filter: Cell<FilterTab>,
    pub search_query: RefCell<String>,
    query_active: Cell<bool>,
    query_pending: Cell<bool>,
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
                resume: RefCell::new(None),
                pressure: std::cell::OnceCell::new(),
                pause_until: Cell::new(None),
                manually_paused: Cell::new(false),
                status_item: RefCell::new(None),
                panel: RefCell::new(None),
                history_view: RefCell::new(None),
                settings_ctrl: RefCell::new(None),
                settings_tab: Cell::new(SettingsTab::General),
                hud: RefCell::new(None),
                stack_bar: RefCell::new(None),
                hotkeys: RefCell::new(None),
                panel_visible: Cell::new(false),
                pin_window: Cell::new(false),
                active_filter: Cell::new(FilterTab::All),
                search_query: RefCell::new(String::new()),
                query_active:Cell::new(false),query_pending:Cell::new(false),
                previous_app: RefCell::new(None),
                outside_click_monitor: RefCell::new(None),
                paste_stack: RefCell::new(initial_stack),
                pending_stack_write: Cell::new(None),
                sync_menu_cb: RefCell::new(None),
            });

            updater_ui::set_english(Lang::resolve(settings.language)==Lang::En);
            let weak=Rc::downgrade(&state);
            state.pressure.get_or_init(||mistkit::memory::PressureWatch::new(mtm, move ||{
                if let Some(st) = weak.upgrade()
                    && let Some(view) = st.history_view.borrow().as_ref() {
                    view.trim_caches();
                }
            }));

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
    let _ = poll_pasteboard_now(st, false, mtm);
    let settings = st.settings.borrow().clone();
    let lang = Lang::resolve(settings.language);
    let frame = compute_panel_frame(settings.layout_mode, settings.popup_position, mtm);
    if st.panel.borrow().is_none() {
        create_history_panel(st, frame, &settings, lang, mtm);
    }
    let panel = st.panel.borrow().clone().expect("history panel");
    let hv = st.history_view.borrow().clone().expect("history content");
    panel.set_theme(settings.theme);
    panel.setFrame_display(frame, false);
    hv.apply_size_and_layout(frame.size, settings.layout_mode, lang, settings.theme, mtm);
    st.panel_visible.set(true);
    reload_panel_data(st, mtm);
    panel.orderFrontRegardless();
    panel.makeKeyWindow();
    hv.focus_search();
    install_outside_click_monitor(st);
}

fn create_history_panel(
    state: &Rc<AppState>,
    initial_frame: CGRect,
    settings: &AppSettings,
    initial_lang: Lang,
    mtm: MainThreadMarker,
) {
    let panel = RekoPanel::new(initial_frame, mtm);

    let st_for_actions = Rc::downgrade(state);
    let history_view = HistoryPanelView::new(
        initial_frame,
        state.blobs.clone(),
        state.db.clone(),
        initial_lang,
        settings.theme,
        Rc::new(move |action| {
            let Some(st) = st_for_actions.upgrade() else {
                return;
            };
            let Some(m) = MainThreadMarker::new() else {
                return;
            };
            handle_history_action(&st, action, m);
        }),
        mtm,
    );
    history_view.restore(&state.search_query.borrow(), state.resume.take());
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
}

fn hide_panel(st: &Rc<AppState>) {
    if !st.panel_visible.replace(false) {
        return;
    }
    remove_outside_click_monitor(st);
    if let Some(panel) = st.panel.borrow().clone() {
        panel.orderOut(None);
    }
    // Finish the current key or button action before detaching its responder chain.
    let weak = Rc::downgrade(st);
    let release = RcBlock::new(move || {
        if let Some(st) = weak.upgrade()
            && !st.panel_visible.get()
        {
            if let Some(view) = st.history_view.take() {
                st.resume.replace(Some(view.snapshot()));
            }
            if let Some(panel) = st.panel.take() {
                panel.setContentView(None);
                mistkit::memory::release_unused_pages();
            }
        }
    });
    unsafe {
        objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&release);
    }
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
    if !st.panel_visible.get() {
        return;
    }
    // Coalesce rapid keystrokes and clipboard events. One query may be in
    // flight, and only the most recent visible panel can consume a result.
    if st.query_active.replace(true) {
        st.query_pending.set(true);
        return;
    }
    let filter = st.active_filter.get();
    let query = st.search_query.borrow().clone();
    let db = st.db.clone();
    let weak = Rc::downgrade(st);
    mistkit::app::background(
        mtm,
        move || {
            db.query_items(filter, &query, 150)
                .and_then(|items| Ok((items, db.list_pinboards()?)))
        },
        move |data, mtm| {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let st = &state;
            st.query_active.set(false);
            if st.query_pending.replace(false) {
                reload_panel_data(st, mtm);
                return;
            }
            if !st.panel_visible.get() {
                return;
            }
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
        },
    );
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
    if st.hud.borrow().is_none() {
        st.hud.replace(Some(RekoHud::new(mtm)));
    }
    if let Some(ref hud) = *st.hud.borrow() {
        hud.show(msg, 1.15, current_theme(st), mtm);
    }
}
