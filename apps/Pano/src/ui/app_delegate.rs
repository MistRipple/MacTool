mod catalog;
mod hot_corner;
mod layout;
mod menu;
mod removal;
mod settings;
mod transfer;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSAlertThirdButtonReturn, NSAppearance,
    NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventMask, NSEventModifierFlags,
    NSMenu, NSMenuItem, NSModalResponse, NSModalResponseOK, NSOpenPanel, NSSavePanel, NSScreen,
    NSWindow, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSObject, NSObjectProtocol, NSOperationQueue,
    NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};

use crate::core::i18n::{self, Lang};
use crate::core::model::{AppEntry, AppSettings, HotCorner, LayoutData, OptimizeMode};
use crate::core::theme::{self, ResolvedTheme};
use crate::core::{legacy_import, scanner, storage};
use crate::platform::app_watcher::AppDirWatcher;
use crate::platform::autostart;
use crate::platform::hot_corner::{CornerAction, HotCornerMonitor, SHARED_CORNER_DWELL_SECS};
use crate::platform::uninstall;
use crate::platform::wallpaper::WallpaperCache;
use crate::ui::launchpad_view::{LaunchpadAction, PanoLaunchpadView};
use crate::ui::screen_for_mouse;
use crate::ui::settings_window::{SettingsEvent, SettingsWindowController};
use crate::ui::updater_ui;
use crate::ui::window::{MenuBarCoverWindow, PanoWindow};

pub const TOGGLE_NOTIFICATION_NAME: &str = "dev.pano.launcher.toggle";
const SYSTEM_THEME_CHANGED_NOTIFICATION: &str = "AppleInterfaceThemeChangedNotification";

type AppDirsChangedHook = Rc<dyn Fn(MainThreadMarker)>;

thread_local! {
    /// Main-thread hook triggered when kernel `kqueue` reports changes in `/Applications` etc.
    static APP_DIRS_CHANGED_HOOK: RefCell<Option<AppDirsChangedHook>> = const { RefCell::new(None) };
}

pub struct AppDelegateIvars {
    window: RefCell<Option<Retained<PanoWindow>>>,
    menubar_cover: RefCell<Option<Retained<MenuBarCoverWindow>>>,
    launchpad_view: RefCell<Option<Retained<PanoLaunchpadView>>>,
    settings_ctrl: RefCell<Option<Retained<SettingsWindowController>>>,
    wallpaper_cache: RefCell<WallpaperCache>,
    last_page: Cell<usize>,
    release_timer: RefCell<Option<Retained<NSTimer>>>,
    pressure: std::cell::OnceCell<mistkit::memory::PressureWatch>,
    apps: RefCell<Rc<[AppEntry]>>,
    layout_cache: RefCell<Option<LayoutData>>,
    layout_store: storage::LayoutStore,
    pending_layout_error: RefCell<Option<String>>,
    pre_optimize_layout: RefCell<Option<LayoutData>>,
    settings: RefCell<AppSettings>,
    hot_corner_monitor: RefCell<HotCornerMonitor>,
    corner_global_monitor: RefCell<Option<Retained<AnyObject>>>,
    corner_local_monitor: RefCell<Option<Retained<AnyObject>>>,
    corner_dwell_timer: RefCell<Option<Retained<NSTimer>>>,
    app_watcher: RefCell<Option<AppDirWatcher>>,
    watched_dirs: RefCell<Vec<PathBuf>>,
    last_apps_fingerprint: Cell<u64>,
    incomplete_retry_timer: RefCell<Option<Retained<NSTimer>>>,
    incomplete_retry_count: Cell<u8>,
    auto_update_pref_item: RefCell<Option<Retained<NSMenuItem>>>,
    auto_check_updates: Cell<bool>,
    start_in_background: Cell<bool>,
    is_launchpad_open: Cell<bool>,
    modal_open: Cell<bool>,
    anim_gen: Cell<u64>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub struct PanoAppDelegate;

    unsafe impl NSObjectProtocol for PanoAppDelegate {}

    unsafe impl NSApplicationDelegate for PanoAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn application_did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            let app = NSApplication::sharedApplication(mtm);
            // Accessory (LSUIElement) policy makes Pano behave like macOS's native Launchpad:
            // stays warm in memory, ZERO running dot under pinned Dock icon, zero Cmd+Tab clutter!
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

            let lang_pref = self.ivars().settings.borrow().language;
            i18n::set_active_language(lang_pref);
            crate::ui::sync_system_appearance(mtm);

            self.setup_main_menu(mtm);
            self.load_apps_and_layout(false);
            self.register_single_instance_observer();
            self.register_system_theme_observer();

            // Keep LaunchAgent in sync with user's login auto-start preference.
            let autostart_on = self.ivars().settings.borrow().launch_at_login;
            let _ = autostart::set_autostart_enabled(autostart_on);

            // Install zero-permission, zero-idle-CPU hot-corner event monitors if enabled.
            self.sync_hot_corner_monitor(mtm);

            // Start zero-idle-CPU kernel `kqueue` watcher on `/Applications` etc. so newly
            // installed or removed apps appear automatically without manual refresh or restart.
            self.start_app_dir_watcher();

            // Register unified non-blocking Sheet presenter for native in-app updater.
            let host_delegate: Retained<PanoAppDelegate> = self.retain();
            let modal_delegate: Retained<PanoAppDelegate> = self.retain();
            updater_ui::register_presenter(
                move |mtm| host_delegate.prepare_update_sheet_host(mtm),
                move |open| modal_delegate.ivars().modal_open.set(open),
            );

            let owner = objc2::rc::Weak::new(self);
            self.ivars().pressure.get_or_init(|| mistkit::memory::PressureWatch::new(mtm, move || {
                if let Some(owner) = owner.load() {
                    owner.trim_memory();
                }
            }));
            if !self.ivars().start_in_background.get() {
                self.show_launchpad(mtm);
            }

            // Opt-in daily (24h) silent update check (default OFF -> zero background network calls).
            updater_ui::maybe_schedule_daily_auto_check();
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _sender: &NSApplication, _has_visible: bool) -> bool {
            let mtm = MainThreadMarker::from(self);
            self.toggle_launchpad(mtm);
            false
        }

        #[unsafe(method(applicationDidResignActive:))]
        fn application_did_resign_active(&self, _notification: &NSNotification) {
            // Focusing our own `SettingsPanelWindow` stays within the Pano process and never
            // triggers `applicationDidResignActive:`. Resign ONLY fires when switching to another
            // app (e.g. clicking the Dock or Cmd+Tab), so dismiss Pano + Settings together cleanly!
            if self.ivars().is_launchpad_open.get() && !self.ivars().modal_open.get() {
                self.hide_launchpad();
            }
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            // Never terminate while an in-app update is downloading/staging, and stay warm in
            // the background for instant <5ms reopen via pinned Dock icon (Cmd+Q still quits).
            !updater_ui::is_update_applying() && self.allows_terminate_without_windows()
        }

        #[unsafe(method(applicationDidChangeScreenParameters:))]
        fn application_did_change_screen_parameters(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            self.ivars()
                .hot_corner_monitor
                .borrow_mut()
                .refresh_screens(mtm);
            self.ivars().wallpaper_cache.borrow_mut().invalidate();
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn application_will_terminate(&self, _notification: &NSNotification) {
            self.teardown_hot_corner_monitor();
            self.cancel_incomplete_retry_timer();
            if let Some(watcher) = self.ivars().app_watcher.borrow_mut().take() {
                watcher.stop();
            }
            APP_DIRS_CHANGED_HOOK.with(|slot| {
                *slot.borrow_mut() = None;
            });
        }
    }

    impl PanoAppDelegate {
        #[unsafe(method(onDistributedToggle:))]
        fn on_distributed_toggle(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            self.toggle_launchpad(mtm);
        }

        #[unsafe(method(onSystemThemeChanged:))]
        fn on_system_theme_changed(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            let resolved = crate::ui::sync_system_appearance(mtm);
            self.propagate_theme_change(resolved);
        }

        #[unsafe(method(menuToggleLaunchpad:))]
        fn menu_toggle_launchpad(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            self.toggle_launchpad(mtm);
        }

        #[unsafe(method(menuRefreshApps:))]
        fn menu_refresh_apps(&self, _sender: Option<&AnyObject>) {
            if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
                view.clear_icon_cache();
            }
            self.load_apps_and_layout(false);
        }

        #[unsafe(method(menuOpenSettings:))]
        fn menu_open_settings(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            self.open_settings(mtm);
        }

        #[unsafe(method(menuAboutPano:))]
        fn menu_about_pano(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            updater_ui::show_about_sheet(mtm);
        }

        #[unsafe(method(menuCheckForUpdates:))]
        fn menu_check_for_updates(&self, _sender: Option<&AnyObject>) {
            updater_ui::start_update_check(true);
        }

        #[unsafe(method(menuToggleAutoCheckUpdates:))]
        fn menu_toggle_auto_check_updates(&self, _sender: Option<&AnyObject>) {
            let next = !self.ivars().auto_check_updates.get();
            self.set_auto_check_updates(next);
        }

        #[unsafe(method(menuQuit:))]
        fn menu_quit(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            NSApplication::sharedApplication(mtm).terminate(None);
        }
    }
);

impl PanoAppDelegate {
    pub fn new(start_in_background: bool, mtm: MainThreadMarker) -> Retained<Self> {
        let settings = storage::load_settings();
        i18n::set_active_language(settings.language);
        theme::refresh_system_theme();
        let auto_check_updates = updater_ui::load_auto_check_pref();
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            window: RefCell::new(None),
            menubar_cover: RefCell::new(None),
            launchpad_view: RefCell::new(None),
            settings_ctrl: RefCell::new(None),
            wallpaper_cache: RefCell::new(WallpaperCache::new()),
            last_page: Cell::new(0),
            release_timer: RefCell::new(None),
            pressure: std::cell::OnceCell::new(),
            apps: RefCell::new(Rc::from(Vec::new())),
            layout_cache: RefCell::new(None),
            layout_store: storage::LayoutStore::new(storage::layout_path()),
            pending_layout_error: RefCell::new(None),
            pre_optimize_layout: RefCell::new(None),
            settings: RefCell::new(settings),
            hot_corner_monitor: RefCell::new(HotCornerMonitor::new()),
            corner_global_monitor: RefCell::new(None),
            corner_local_monitor: RefCell::new(None),
            corner_dwell_timer: RefCell::new(None),
            app_watcher: RefCell::new(None),
            watched_dirs: RefCell::new(Vec::new()),
            last_apps_fingerprint: Cell::new(0),
            incomplete_retry_timer: RefCell::new(None),
            incomplete_retry_count: Cell::new(0),
            auto_update_pref_item: RefCell::new(None),
            auto_check_updates: Cell::new(auto_check_updates),
            start_in_background: Cell::new(start_in_background),
            is_launchpad_open: Cell::new(false),
            modal_open: Cell::new(false),
            anim_gen: Cell::new(0),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn register_single_instance_observer(&self) {
        let center = NSDistributedNotificationCenter::defaultCenter();
        let name = NSString::from_str(TOGGLE_NOTIFICATION_NAME);
        unsafe {
            center.addObserver_selector_name_object(
                self,
                sel!(onDistributedToggle:),
                Some(&name),
                None,
            );
        }
    }

    fn register_system_theme_observer(&self) {
        let center = NSDistributedNotificationCenter::defaultCenter();
        let name = NSString::from_str(SYSTEM_THEME_CHANGED_NOTIFICATION);
        unsafe {
            center.addObserver_selector_name_object(
                self,
                sel!(onSystemThemeChanged:),
                Some(&name),
                None,
            );
        }
    }

    fn propagate_theme_change(&self, resolved: ResolvedTheme) {
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.apply_theme(resolved);
        }
        updater_ui::apply_active_theme(resolved);
    }

    fn ensure_window_ready(&self, mtm: MainThreadMarker) {
        if self.ivars().window.borrow().is_some() {
            return;
        }
        self.setup_launchpad_window(mtm);
        let apps = Rc::clone(&self.ivars().apps.borrow());
        let settings = self.ivars().settings.borrow().clone();
        if let Some(layout) = self.ivars().layout_cache.borrow().clone()
            && let Some(ref view) = *self.ivars().launchpad_view.borrow()
        {
            view.set_data(&*apps, layout, settings);
        }
    }

    fn setup_launchpad_window(&self, mtm: MainThreadMarker) {
        let frame = screen_for_mouse(mtm)
            .or_else(|| NSScreen::mainScreen(mtm))
            .map(|s| s.frame())
            .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1440.0, 900.0)));

        let window = PanoWindow::new(frame, mtm);
        // Classic macOS Launchpad wallpaper canvas stays in DarkAqua so Liquid Glass tiles,
        // search bar, and blurred wallpaper remain vibrant and un-washed-out even in Light Mode,
        // while Settings, HUD, menus, and Sheets follow macOS Light/Dark Mode automatically.
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            window.setAppearance(Some(&dark));
        }

        let content_bounds = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
        let delegate_ref = objc2::rc::Weak::new(self);
        let initial_settings = self.ivars().settings.borrow().clone();
        let launchpad_view = PanoLaunchpadView::new(
            content_bounds,
            initial_settings,
            self.ivars().last_page.get(),
            move |action| {
                let Some(delegate_ref) = delegate_ref.load() else {
                    return;
                };
                let mtm = MainThreadMarker::from(&*delegate_ref);
                delegate_ref.handle_launchpad_action(action, mtm);
            },
            mtm,
        );
        launchpad_view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        window.setContentView(Some(&launchpad_view));

        // Seamless level-26 top menu-bar cover window: hides macOS status bar cleanly in
        // Accessory mode while keeping the bottom Dock (level 20) 100% visible & interactive.
        let cover_delegate = objc2::rc::Weak::new(self);
        let strip_frame = CGRect::new(
            CGPoint::new(frame.origin.x, frame.origin.y + frame.size.height - 32.0),
            CGSize::new(frame.size.width, 32.0),
        );
        let menubar_cover = MenuBarCoverWindow::new(
            strip_frame,
            move || {
                let Some(cover_delegate) = cover_delegate.load() else {
                    return;
                };
                if let Some(ref view) = *cover_delegate.ivars().launchpad_view.borrow() {
                    view.handle_blank_click();
                } else {
                    let mtm = MainThreadMarker::from(&*cover_delegate);
                    cover_delegate.handle_launchpad_action(LaunchpadAction::Dismiss, mtm);
                }
            },
            mtm,
        );

        let cover_for_sync = menubar_cover.clone();
        launchpad_view.set_backdrop_sync_hook(move |present_ease, folder_anim| {
            cover_for_sync.set_visual_opacity(present_ease, folder_anim);
        });

        let settings_delegate = objc2::rc::Weak::new(self);
        launchpad_view.set_settings_sync_hook(move |t, opening| {
            let Some(settings_delegate) = settings_delegate.load() else {
                return;
            };
            if let Some(ref ctrl) = *settings_delegate.ivars().settings_ctrl.borrow() {
                ctrl.set_present_progress(t, opening);
            }
        });

        *self.ivars().menubar_cover.borrow_mut() = Some(menubar_cover);
        *self.ivars().launchpad_view.borrow_mut() = Some(launchpad_view);
        *self.ivars().window.borrow_mut() = Some(window);
    }

    fn handle_launchpad_action(&self, action: LaunchpadAction, mtm: MainThreadMarker) {
        match action {
            LaunchpadAction::LaunchApp(path) => crate::platform::icons::launch_app(&path),
            LaunchpadAction::Dismiss => {
                // Never close Settings or Launchpad out from under an active confirmation sheet!
                if self.ivars().modal_open.get() {
                    return;
                }
                // If floating Settings modal is open above Pano, close Settings first and keep Pano visible!
                let settings_open = self
                    .ivars()
                    .settings_ctrl
                    .borrow()
                    .as_ref()
                    .is_some_and(|c| c.is_visible());
                if settings_open {
                    self.close_settings();
                } else {
                    self.hide_launchpad();
                }
            }
            LaunchpadAction::RefreshApps => {
                self.ivars().wallpaper_cache.borrow_mut().invalidate();
                if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
                    view.clear_icon_cache();
                }
                self.load_apps_and_layout(false);
            }
            LaunchpadAction::OpenSettings => self.open_settings(mtm),
            LaunchpadAction::CloseSettings => {
                if !self.ivars().modal_open.get() {
                    self.close_settings();
                }
            }
            LaunchpadAction::LayoutChanged => {
                if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
                    let snapshot = view.snapshot_layout();
                    let hidden_count = snapshot.hidden_apps.len();
                    self.save_layout(&snapshot);
                    *self.ivars().layout_cache.borrow_mut() = Some(snapshot);
                    if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                        ctrl.update_hidden_count(hidden_count);
                    }
                }
            }
            LaunchpadAction::SettingsQuickChanged(next) => {
                self.apply_settings(next, mtm);
            }
            LaunchpadAction::UninstallApp(path) => {
                self.confirm_uninstall_app(path, mtm);
            }
            LaunchpadAction::OptimizeLayout => {
                self.optimize_layout_interactive(mtm);
            }
            LaunchpadAction::UndoOptimizeLayout => {
                self.undo_optimize_layout(mtm);
            }
            LaunchpadAction::ImportLegacyLayout => {
                self.import_legacy_layout_interactive(mtm);
            }
            LaunchpadAction::ResetLayout => {
                self.confirm_and_reset_layout(mtm);
            }
            LaunchpadAction::CheckForUpdates => {
                updater_ui::start_update_check(true);
            }
            LaunchpadAction::ToggleAutoCheckUpdates => {
                let next = !self.ivars().auto_check_updates.get();
                self.set_auto_check_updates(next);
            }
            LaunchpadAction::ShowAbout => {
                updater_ui::show_about_sheet(mtm);
            }
            LaunchpadAction::QuitApp => {
                NSApplication::sharedApplication(mtm).terminate(None);
            }
        }
    }

    fn apply_settings(&self, next: AppSettings, mtm: MainThreadMarker) {
        let next = next.sanitized();
        let prev = self.ivars().settings.borrow().clone();
        *self.ivars().settings.borrow_mut() = next.clone();
        let _ = storage::save_settings(&next);

        if prev.launch_at_login != next.launch_at_login {
            let _ = autostart::set_autostart_enabled(next.launch_at_login);
        }
        if prev.hot_corner != next.hot_corner {
            self.sync_hot_corner_monitor(mtm);
        }

        if prev.language != next.language {
            let lang = i18n::set_active_language(next.language);
            self.setup_main_menu(mtm);
            if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
                view.apply_language(lang);
            }
        }

        // Re-flow & rebuild grid ONLY when grid dimensions actually changed; non-grid changes
        // (hot corner, launch at login, language) sync silently with zero NSGlassEffectView churn.
        let grid_changed = prev.cols != next.cols || prev.rows != next.rows;
        let mut hidden_count = 0usize;
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            if grid_changed {
                let mut layout = view.snapshot_layout();
                layout.enforce_page_capacity(next.per_page());
                self.save_layout(&layout);
                hidden_count = layout.hidden_apps.len();
                *self.ivars().layout_cache.borrow_mut() = Some(layout.clone());
                let apps = Rc::clone(&self.ivars().apps.borrow());
                view.set_data(&*apps, layout, next.clone());
            } else {
                hidden_count = self
                    .ivars()
                    .layout_cache
                    .borrow()
                    .as_ref()
                    .map(|l| l.hidden_apps.len())
                    .unwrap_or_else(|| view.snapshot_layout().hidden_apps.len());
                view.update_settings_only(next.clone());
            }
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.sync_from_external(&next, hidden_count);
        }
    }

    fn toggle_launchpad(&self, mtm: MainThreadMarker) {
        if self.ivars().modal_open.get() {
            return;
        }
        if self.ivars().is_launchpad_open.get() {
            self.hide_launchpad();
        } else {
            self.show_launchpad(mtm);
        }
    }

    fn start_wallpaper(&self, mtm: MainThreadMarker) {
        let Some(job) = self.ivars().wallpaper_cache.borrow_mut().begin() else {
            return;
        };
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            mtm,
            move || job.run(),
            move |result, mtm| {
                let Some(owner) = weak.load() else {
                    return;
                };
                let iv = owner.ivars();
                let ready = iv.wallpaper_cache.borrow_mut().finish(result);
                if ready
                    && iv.is_launchpad_open.get()
                    && let Some(screen) = iv.window.borrow().as_ref().and_then(|w| w.screen())
                {
                    let (image, light) = iv.wallpaper_cache.borrow().current();
                    if let Some(cover) = iv.menubar_cover.borrow().as_ref() {
                        cover.update_for_screen(
                            screen.frame(),
                            screen.visibleFrame(),
                            image.as_ref(),
                            light,
                        );
                    }
                    if let Some(view) = iv.launchpad_view.borrow().as_ref() {
                        view.set_wallpaper(image, screen.backingScaleFactor(), light);
                    }
                }
                owner.start_wallpaper(mtm);
            },
        );
    }

    fn show_launchpad(&self, mtm: MainThreadMarker) {
        let Some(screen) = screen_for_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm)) else {
            return;
        };
        if let Some(timer) = self.ivars().release_timer.take() {
            timer.invalidate();
        }
        let (wallpaper, luminance) = self.ivars().wallpaper_cache.borrow_mut().prepare(&screen);
        self.start_wallpaper(mtm);
        self.sync_installed_apps_if_changed(mtm);
        self.ensure_window_ready(mtm);
        let scale = screen.backingScaleFactor();

        let frame = screen.frame();
        let visible_frame = screen.visibleFrame();
        let epoch = self.ivars().anim_gen.get().wrapping_add(1);
        self.ivars().anim_gen.set(epoch);
        self.ivars().is_launchpad_open.set(true);

        let was_visible = self
            .ivars()
            .window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.isVisible());
        let mut frame_changed = false;
        if let Some(ref win) = *self.ivars().window.borrow() {
            let cur = win.frame();
            frame_changed = (cur.origin.x - frame.origin.x).abs() > 0.5
                || (cur.origin.y - frame.origin.y).abs() > 0.5
                || (cur.size.width - frame.size.width).abs() > 0.5
                || (cur.size.height - frame.size.height).abs() > 0.5;
            if frame_changed {
                win.setFrame_display(frame, false);
            }
            win.setAlphaValue(1.0);
        }
        let reverse_in_place = was_visible && !frame_changed;
        if let Some(ref cover) = *self.ivars().menubar_cover.borrow() {
            cover.update_for_screen(frame, visible_frame, wallpaper.as_ref(), luminance);
            if !reverse_in_place {
                cover.set_visual_opacity(0.0, 0.0);
            }
        }
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_wallpaper(wallpaper, scale, luminance);
            view.prepare_for_show();
            // Prepare frame 0 synchronously (or smoothly reverse if interrupted mid-close on same screen!).
            view.begin_open_animation(reverse_in_place);
        }

        if let Some(ref win) = *self.ivars().window.borrow() {
            win.setIgnoresMouseEvents(false);
            if let Some(ref cover) = *self.ivars().menubar_cover.borrow() {
                cover.setIgnoresMouseEvents(false);
                cover.orderFront(None);
            }
            win.makeKeyAndOrderFront(None);

            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
        self.queue_layout_notice();
    }

    // Wait for the current action (including any updater sheet) to finish choosing its host.
    // Background startup only retains the error until the user opens Pano.
    fn queue_layout_notice(&self) {
        if !self.ivars().is_launchpad_open.get()
            || self.ivars().pending_layout_error.borrow().is_none()
        {
            return;
        }
        let delegate = self.retain();
        let block = RcBlock::new(move || delegate.show_layout_notice());
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }

    fn show_layout_notice(&self) {
        if !self.ivars().is_launchpad_open.get() || self.ivars().modal_open.get() {
            return;
        }
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        let Some(error) = self.ivars().pending_layout_error.take() else {
            return;
        };
        let mtm = MainThreadMarker::from(self);
        let lang = i18n::active_lang();
        self.ivars().modal_open.set(true);
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(
            lang.pick("当前正在使用临时布局", "Using Temporary Layout"),
        ));
        let info = match lang {
            Lang::Zh => format!(
                "Pano 未能读写布局文件，本次修改仅在内存中生效。您可以导入备份或保存当前布局，Pano 会先备份已有的原文件。\n\n选择暂时使用后，可在偏好设置中导出当前布局，或在启动台空白处右键选择“刷新应用列表”，重新读取原文件。\n\n{error}"
            ),
            Lang::En => format!(
                "Pano couldn't read or write your layout file, so changes are currently kept in memory only. You can import a backup or save the current layout (Pano will back up the existing file first).\n\nIf you keep the original file for now, you can export this layout from Settings or right-click and choose \"Refresh Apps\" to retry loading.\n\n{error}"
            ),
        };
        alert.setInformativeText(&NSString::from_str(&info));
        alert
            .addButtonWithTitle(&NSString::from_str(
                lang.pick("暂时使用，保留原文件", "Keep Original File"),
            ))
            .setKeyEquivalent(&NSString::from_str("\u{1b}"));
        alert.addButtonWithTitle(&NSString::from_str(
            lang.pick("导入备份…", "Import Backup…"),
        ));
        alert.addButtonWithTitle(&NSString::from_str(
            lang.pick("保存当前布局", "Save Current Layout"),
        ));

        let delegate = self.retain();
        let window = alert.window();
        window.setAppearance(crate::ui::system_ns_appearance().as_deref());
        let block = RcBlock::new(move |response: NSModalResponse| {
            window.orderOut(None);
            delegate.ivars().modal_open.set(false);
            if response == NSAlertSecondButtonReturn {
                delegate.import_layout_dialog(mtm);
            } else if response == NSAlertThirdButtonReturn
                && let Some(layout) = delegate.current_layout()
            {
                let lang = i18n::active_lang();
                delegate.replace_layout(
                    &layout,
                    lang.pick("已保存当前布局", "Current Layout Saved"),
                    lang.pick(
                        "已恢复自动保存，后续布局修改将正常写入。",
                        "Auto-save has been resumed. Future layout edits will be saved normally.",
                    ),
                    mtm,
                );
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&host, Some(&block));
    }

    fn hide_launchpad(&self) {
        if !self.ivars().is_launchpad_open.get() {
            return;
        }
        let epoch = self.ivars().anim_gen.get().wrapping_add(1);
        self.ivars().anim_gen.set(epoch);
        self.ivars().is_launchpad_open.set(false);

        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_settings_open(false);
        }

        // Keep the outgoing surface available for an immediate reversal until the spring ends.
        if let Some(w) = self.ivars().window.borrow().as_ref() {
            w.setIgnoresMouseEvents(true);
        }
        if let Some(c) = self.ivars().menubar_cover.borrow().as_ref() {
            c.setIgnoresMouseEvents(true);
        }
        let view = self.ivars().launchpad_view.borrow().clone();
        if let Some(view) = view {
            let owner = objc2::rc::Weak::new(self);
            view.begin_close_animation(move || {
                if let Some(owner) = owner.load() {
                    owner.finish_close(epoch);
                }
            });
        } else {
            self.finish_close(epoch);
        }
    }

    fn finish_close(&self, epoch: u64) {
        let iv = self.ivars();
        if iv.anim_gen.get() != epoch || iv.is_launchpad_open.get() {
            return;
        }
        let controller = iv.settings_ctrl.borrow_mut().take();
        if let Some(controller) = controller {
            controller.close();
        }
        if iv.anim_gen.get() != epoch {
            return;
        }
        if let Some(cover) = iv.menubar_cover.borrow().as_ref() {
            cover.orderOut(None);
        }
        if let Some(window) = iv.window.borrow().as_ref() {
            window.orderOut(None);
        }
        // A quick re-open can reuse the grid. This one-shot timer owns no views and
        // is cancelled on re-entry; memory pressure bypasses the grace period.
        let owner = objc2::rc::Weak::new(self);
        let release = RcBlock::new(move |_: NonNull<NSTimer>| {
            if let Some(owner) = owner.load()
                && owner.ivars().anim_gen.get() == epoch
            {
                owner.release_hidden_grid();
            }
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(4., false, &release) };
        iv.release_timer.replace(Some(timer));
    }

    fn trim_memory(&self) {
        let iv = self.ivars();
        if iv.release_timer.borrow().is_some() {
            self.release_hidden_grid();
        } else {
            iv.wallpaper_cache.borrow_mut().invalidate();
            if let Some(view) = iv.launchpad_view.borrow().as_ref() {
                view.clear_icon_cache();
                view.discard_offscreen_pages();
            }
        }
    }

    fn release_hidden_grid(&self) {
        let iv = self.ivars();
        if iv.is_launchpad_open.get() {
            return;
        }
        if let Some(timer) = iv.release_timer.take() {
            timer.invalidate();
        }
        if let Some(view) = iv.launchpad_view.take() {
            iv.last_page.set(view.finish_presentation());
            iv.layout_cache.replace(Some(view.snapshot_layout()));
        }
        if let Some(cover) = iv.menubar_cover.take() {
            cover.setContentView(None);
        }
        if let Some(window) = iv.window.take() {
            window.setContentView(None);
        }
        iv.wallpaper_cache.borrow_mut().invalidate();
        mistkit::memory::release_unused_pages();
    }
}
