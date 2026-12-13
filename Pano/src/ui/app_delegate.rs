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

            // When launched at login with `--background`, wait 1.5s so macOS login stays instant,
            // then silently pre-warm the hidden window, Liquid Glass tiles, icons, and blurred
            // wallpaper once so even the VERY FIRST click opens in < 1ms with zero hitch!
            if self.ivars().start_in_background.get() {
                self.schedule_background_prewarm();
            } else {
                self.ensure_window_ready(mtm);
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

    /// One-shot 1.5s delayed offscreen warmup for `--background` boot:
    /// pre-builds window, Liquid Glass tiles, icon cache, and blurred wallpaper silently
    /// (zero focus steal, zero persistent timer) so even the very first Dock click is < 1ms.
    fn schedule_background_prewarm(&self) {
        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            let mtm = MainThreadMarker::from(&*delegate_ref);
            delegate_ref.prewarm_offscreen(mtm);
        });
        let _ =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.5, false, &block) };
    }

    fn prewarm_offscreen(&self, mtm: MainThreadMarker) {
        // If the user already opened Pano within the first 1.5s, everything is already warm!
        if self.ivars().is_launchpad_open.get() || self.ivars().window.borrow().is_some() {
            return;
        }
        self.ensure_window_ready(mtm);
        let Some(screen) = screen_for_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm)) else {
            return;
        };
        let (wallpaper, luminance) = self
            .ivars()
            .wallpaper_cache
            .borrow_mut()
            .blurred_cgimage(&screen);
        let scale = screen.backingScaleFactor();
        let frame = screen.frame();
        let visible_frame = screen.visibleFrame();
        if let Some(ref cover) = *self.ivars().menubar_cover.borrow() {
            cover.update_for_screen(frame, visible_frame, wallpaper.as_ref(), luminance);
            cover.set_visual_opacity(0.0, 0.0);
        }
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_wallpaper(wallpaper, scale, luminance);
            view.prepare_for_show();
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
        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let initial_settings = self.ivars().settings.borrow().clone();
        let launchpad_view = PanoLaunchpadView::new(
            content_bounds,
            initial_settings,
            move |action| {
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
        let cover_delegate: Retained<PanoAppDelegate> = self.retain();
        let strip_frame = CGRect::new(
            CGPoint::new(frame.origin.x, frame.origin.y + frame.size.height - 32.0),
            CGSize::new(frame.size.width, 32.0),
        );
        let menubar_cover = MenuBarCoverWindow::new(
            strip_frame,
            move || {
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

        let settings_delegate: Retained<PanoAppDelegate> = self.retain();
        launchpad_view.set_settings_sync_hook(move |t, opening| {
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

    fn start_app_dir_watcher(&self) {
        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        APP_DIRS_CHANGED_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |mtm| {
                delegate_ref.sync_installed_apps_if_changed(mtm);
            }));
        });

        let dirs = scanner::watched_app_dirs();
        self.spawn_app_dir_watcher(dirs);
    }

    fn spawn_app_dir_watcher(&self, dirs: Vec<PathBuf>) {
        if let Some(old) = self.ivars().app_watcher.borrow_mut().take() {
            old.stop();
        }
        *self.ivars().watched_dirs.borrow_mut() = dirs.clone();
        let watcher = AppDirWatcher::start(dirs, move || {
            let block = RcBlock::new(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    APP_DIRS_CHANGED_HOOK.with(|slot| {
                        if let Some(ref hook) = *slot.borrow() {
                            hook(mtm);
                        }
                    });
                }
            });
            let queue = NSOperationQueue::mainQueue();
            unsafe {
                queue.addOperationWithBlock(&block);
            }
        });
        *self.ivars().app_watcher.borrow_mut() = watcher;
    }

    /// Re-attaches the kernel `kqueue` watcher if the set of watched app roots/subdirectories
    /// changed (e.g., `~/Applications` or a new vendor subfolder under `/Applications` was created
    /// after Pano launched).
    fn refresh_app_dir_watcher_if_needed(&self) {
        if self.ivars().app_watcher.borrow().is_none() {
            return;
        }
        let dirs = scanner::watched_app_dirs();
        if *self.ivars().watched_dirs.borrow() != dirs {
            self.spawn_app_dir_watcher(dirs);
        }
    }

    fn cancel_incomplete_retry_timer(&self) {
        if let Some(t) = self.ivars().incomplete_retry_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    /// Schedules a bounded one-shot retry (up to 6 × 1.5s = 9s) when a `.app` bundle is mid-copy
    /// (lacking `Info.plist`) or an App Store `.appdownload` is in progress. Automatically stops
    /// as soon as all bundles settle, keeping idle CPU at 0.0%.
    fn schedule_incomplete_retry(&self) {
        const MAX_RETRIES: u8 = 6;
        if self.ivars().incomplete_retry_timer.borrow().is_some() {
            return;
        }
        let attempt = self.ivars().incomplete_retry_count.get();
        if attempt >= MAX_RETRIES {
            return;
        }
        self.ivars().incomplete_retry_count.set(attempt + 1);

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            *delegate_ref.ivars().incomplete_retry_timer.borrow_mut() = None;
            let mtm = MainThreadMarker::from(&*delegate_ref);
            delegate_ref.sync_installed_apps_if_changed(mtm);
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.5, false, &block) };
        let run_loop = NSRunLoop::mainRunLoop();
        unsafe {
            run_loop.addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
        *self.ivars().incomplete_retry_timer.borrow_mut() = Some(timer);
    }

    /// Fast (`< 0.5 ms` stat-only when unchanged) live installed-app sync:
    /// detects newly installed, reinstalled, renamed, or deleted apps across `/Applications`,
    /// `~/Applications`, and subfolders — including bundles whose `Info.plist` finishes writing
    /// after the initial `kqueue` debounce — and reconciles them into the layout cleanly.
    fn sync_installed_apps_if_changed(&self, _mtm: MainThreadMarker) {
        if self.ivars().modal_open.get() {
            return;
        }
        if self.ivars().is_launchpad_open.get()
            && self
                .ivars()
                .launchpad_view
                .borrow()
                .as_ref()
                .is_some_and(|v| v.is_busy_interacting())
        {
            return;
        }

        let snap = scanner::app_dirs_snapshot();
        if snap.has_incomplete_bundles {
            self.schedule_incomplete_retry();
        } else {
            self.ivars().incomplete_retry_count.set(0);
            self.cancel_incomplete_retry_timer();
        }

        if snap.fingerprint == self.ivars().last_apps_fingerprint.get() {
            return;
        }
        self.ivars().last_apps_fingerprint.set(snap.fingerprint);
        self.refresh_app_dir_watcher_if_needed();

        let installed: Rc<[AppEntry]> = Rc::from(scanner::scan_installed_apps());
        let apps_unchanged = *installed == **self.ivars().apps.borrow();
        let layout_synced = self
            .current_layout()
            .is_some_and(|l| l.is_synced_with_installed(&installed));
        if apps_unchanged && layout_synced {
            return;
        }

        let settings = self.ivars().settings.borrow().clone();
        let per_page = settings.per_page();
        let mut layout = self
            .current_layout()
            .unwrap_or_else(|| LayoutData::build_default(&installed, per_page));

        layout.reconcile_with_installed(&installed, per_page);
        if layout.pages.is_empty() {
            layout.pages.push(Vec::new());
        }
        self.save_layout(&layout);
        let hidden_count = layout.hidden_apps.len();

        *self.ivars().apps.borrow_mut() = Rc::clone(&installed);
        *self.ivars().layout_cache.borrow_mut() = Some(layout.clone());
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_data(&*installed, layout, settings);
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_hidden_count(hidden_count);
        }
    }

    fn current_layout(&self) -> Option<LayoutData> {
        self.ivars()
            .launchpad_view
            .borrow()
            .as_ref()
            .map(|view| view.snapshot_layout())
            .or_else(|| self.ivars().layout_cache.borrow().clone())
    }

    fn save_layout(&self, layout: &LayoutData) {
        let store = &self.ivars().layout_store;
        if !store.is_protected()
            && let Err(err) = store.save(layout)
        {
            self.note_layout_error(err);
        }
    }

    fn note_layout_error(&self, err: std::io::Error) {
        self.ivars()
            .pending_layout_error
            .replace(Some(err.to_string()));
        self.queue_layout_notice();
    }

    fn replace_layout(
        &self,
        layout: &LayoutData,
        title: &str,
        body: &str,
        mtm: MainThreadMarker,
    ) -> bool {
        let lang = i18n::active_lang();
        match self.ivars().layout_store.replace(layout) {
            Ok(backup) => {
                self.ivars().pending_layout_error.take();
                let mut message = body.to_owned();
                if let Some(path) = backup {
                    if !message.is_empty() {
                        message.push_str("\n\n");
                    }
                    message.push_str(&match lang {
                        Lang::Zh => format!("原布局文件已备份至：\n{}", path.display()),
                        Lang::En => format!("Original layout backed up to:\n{}", path.display()),
                    });
                }
                if !message.is_empty() {
                    self.show_info_sheet(NSAlertStyle::Informational, title, &message, mtm);
                }
                true
            }
            Err(err) => {
                let reason = match lang {
                    Lang::Zh => format!(
                        "{err}\n\n自动保存已暂停。可在偏好设置中导出当前布局，或检查布局文件及目录后重新导入。"
                    ),
                    Lang::En => format!(
                        "{err}\n\nAuto-save is paused. You can export the current layout in Settings, or check the layout file/folder and import again."
                    ),
                };
                self.show_info_sheet(
                    NSAlertStyle::Warning,
                    lang.pick("无法保存布局", "Unable to Save Layout"),
                    &reason,
                    mtm,
                );
                false
            }
        }
    }

    fn load_apps_and_layout(&self, force_reset: bool) {
        let snap = scanner::app_dirs_snapshot();
        self.ivars().last_apps_fingerprint.set(snap.fingerprint);
        if snap.has_incomplete_bundles {
            self.schedule_incomplete_retry();
        } else {
            self.ivars().incomplete_retry_count.set(0);
            self.cancel_incomplete_retry_timer();
        }
        self.refresh_app_dir_watcher_if_needed();
        let installed: Rc<[AppEntry]> = Rc::from(scanner::scan_installed_apps());
        let settings = self.ivars().settings.borrow().clone();
        let per_page = settings.per_page();

        let mut layout = if force_reset {
            LayoutData::build_default(&installed, per_page)
        } else {
            self.ivars().pending_layout_error.take();
            let saved = match self.ivars().layout_store.load() {
                Ok(Some(saved)) => Some(saved),
                Ok(None) => self.current_layout().or_else(|| {
                    legacy_import::import_legacy_launchpad_layout(&installed, per_page)
                        .ok()
                        .map(|(layout, _)| layout)
                }),
                Err(err) => {
                    self.note_layout_error(err);
                    self.current_layout()
                }
            };
            if let Some(mut layout) = saved {
                layout.reconcile_with_installed(&installed, per_page);
                layout
            } else {
                LayoutData::build_default(&installed, per_page)
            }
        };

        if layout.pages.is_empty() {
            layout.pages.push(Vec::new());
        }

        if force_reset {
            let title = i18n::t("已恢复默认布局", "Default Layout Restored");
            if !self.replace_layout(&layout, title, "", MainThreadMarker::from(self)) {
                return;
            }
        } else {
            self.save_layout(&layout);
        }
        let hidden_count = layout.hidden_apps.len();

        *self.ivars().apps.borrow_mut() = Rc::clone(&installed);
        *self.ivars().layout_cache.borrow_mut() = Some(layout.clone());
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_data(&*installed, layout, settings);
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_hidden_count(hidden_count);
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

    fn teardown_hot_corner_monitor(&self) {
        self.cancel_hot_corner_dwell();
        if let Some(m) = self.ivars().corner_global_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        if let Some(m) = self.ivars().corner_local_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        self.ivars().hot_corner_monitor.borrow_mut().reset();
    }

    fn cancel_hot_corner_dwell(&self) {
        if let Some(t) = self.ivars().corner_dwell_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    fn sync_hot_corner_monitor(&self, mtm: MainThreadMarker) {
        let corner = self.ivars().settings.borrow().hot_corner;
        if corner == HotCorner::None {
            self.teardown_hot_corner_monitor();
            return;
        }

        self.cancel_hot_corner_dwell();
        {
            let mut mon = self.ivars().hot_corner_monitor.borrow_mut();
            mon.reset();
            mon.refresh_screens(mtm);
        }

        if self.ivars().corner_global_monitor.borrow().is_none() {
            let delegate_ref: Retained<PanoAppDelegate> = self.retain();
            let block = RcBlock::new(move |_ev: NonNull<NSEvent>| {
                let mtm = MainThreadMarker::from(&*delegate_ref);
                delegate_ref.on_mouse_moved_for_hot_corner(mtm);
            });
            let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
                NSEventMask::MouseMoved,
                &block,
            );
            *self.ivars().corner_global_monitor.borrow_mut() = monitor;
        }

        if self.ivars().corner_local_monitor.borrow().is_none() {
            let delegate_ref: Retained<PanoAppDelegate> = self.retain();
            let block = RcBlock::new(move |ev: NonNull<NSEvent>| -> *mut NSEvent {
                let mtm = MainThreadMarker::from(&*delegate_ref);
                delegate_ref.on_mouse_moved_for_hot_corner(mtm);
                ev.as_ptr()
            });
            let monitor = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::MouseMoved,
                    &block,
                )
            };
            *self.ivars().corner_local_monitor.borrow_mut() = monitor;
        }
    }

    fn on_mouse_moved_for_hot_corner(&self, mtm: MainThreadMarker) {
        let corner = self.ivars().settings.borrow().hot_corner;
        let action = self
            .ivars()
            .hot_corner_monitor
            .borrow_mut()
            .evaluate(corner, mtm);
        match action {
            CornerAction::None => self.cancel_hot_corner_dwell(),
            CornerAction::KeepDwell => {}
            CornerAction::TriggerNow => {
                self.cancel_hot_corner_dwell();
                self.handle_hot_corner_trigger(mtm);
            }
            CornerAction::ArmDwell => {
                self.cancel_hot_corner_dwell();
                let delegate_ref: Retained<PanoAppDelegate> = self.retain();
                let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
                    let mtm = MainThreadMarker::from(&*delegate_ref);
                    *delegate_ref.ivars().corner_dwell_timer.borrow_mut() = None;
                    let corner = delegate_ref.ivars().settings.borrow().hot_corner;
                    let fired = delegate_ref
                        .ivars()
                        .hot_corner_monitor
                        .borrow_mut()
                        .confirm_dwell(corner, mtm);
                    if fired {
                        delegate_ref.handle_hot_corner_trigger(mtm);
                    }
                });
                let timer = unsafe {
                    NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                        SHARED_CORNER_DWELL_SECS,
                        false,
                        &block,
                    )
                };
                let run_loop = NSRunLoop::mainRunLoop();
                unsafe {
                    run_loop.addTimer_forMode(&timer, NSRunLoopCommonModes);
                }
                *self.ivars().corner_dwell_timer.borrow_mut() = Some(timer);
            }
        }
    }

    fn handle_hot_corner_trigger(&self, mtm: MainThreadMarker) {
        if self.ivars().modal_open.get() {
            return;
        }
        let settings_visible = self
            .ivars()
            .settings_ctrl
            .borrow()
            .as_ref()
            .is_some_and(|c| c.is_visible());
        if settings_visible {
            return;
        }

        if self.ivars().is_launchpad_open.get() {
            // Multi-monitor UX: if Pano is open on Display A and the user hits the hot corner on
            // Display B, seamlessly move Pano onto Display B instead of dismissing it!
            let on_different_screen = screen_for_mouse(mtm)
                .zip(self.ivars().window.borrow().as_ref().map(|w| w.frame()))
                .is_some_and(|(target, cur)| {
                    let f = target.frame();
                    (cur.origin.x - f.origin.x).abs() > 1.0
                        || (cur.origin.y - f.origin.y).abs() > 1.0
                        || (cur.size.width - f.size.width).abs() > 1.0
                        || (cur.size.height - f.size.height).abs() > 1.0
                });
            if on_different_screen {
                self.show_launchpad(mtm);
            } else {
                self.hide_launchpad();
            }
        } else {
            self.show_launchpad(mtm);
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

    fn show_launchpad(&self, mtm: MainThreadMarker) {
        self.ensure_window_ready(mtm);
        // `< 0.05 ms` stat check: guarantees newly installed apps appear on frame 1 even if
        // opened immediately before the 500ms kqueue debounce fires (zero work when unchanged).
        self.sync_installed_apps_if_changed(mtm);
        let Some(screen) = screen_for_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm)) else {
            return;
        };

        let (wallpaper, luminance) = self
            .ivars()
            .wallpaper_cache
            .borrow_mut()
            .blurred_cgimage(&screen);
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
    // Background startup and prewarming only retain the error until the user opens Pano.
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

        let win_opt = self.ivars().window.borrow().clone();
        let cover_opt = self.ivars().menubar_cover.borrow().clone();
        // Immediately stop intercepting pointer events on frame 0 of closing so desktop apps
        // or system Gatekeeper alerts are clickable immediately without waiting for fade-out.
        if let Some(ref w) = win_opt {
            w.setIgnoresMouseEvents(true);
        }
        if let Some(ref c) = cover_opt {
            c.setIgnoresMouseEvents(true);
        }
        let delegate_done: Retained<PanoAppDelegate> = self.retain();

        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.begin_close_animation(move || {
                if delegate_done.ivars().anim_gen.get() == epoch {
                    if let Some(ref ctrl) = *delegate_done.ivars().settings_ctrl.borrow() {
                        ctrl.close();
                    }
                    if let Some(ref c) = cover_opt {
                        c.orderOut(None);
                    }
                    if let Some(ref w) = win_opt {
                        w.orderOut(None);
                    }
                }
            });
        } else {
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.close();
            }
            if let Some(ref c) = cover_opt {
                c.orderOut(None);
            }
            if let Some(ref w) = win_opt {
                w.orderOut(None);
            }
        }
    }

    fn open_settings(&self, mtm: MainThreadMarker) {
        // Keep Pano Launchpad visible behind the floating Settings popup for live real-time preview!
        if self.ivars().settings_ctrl.borrow().is_none() {
            let initial = self.ivars().settings.borrow().clone();
            let delegate_ref: Retained<PanoAppDelegate> = self.retain();
            let ctrl = SettingsWindowController::new(
                initial,
                move |ev| {
                    let mtm = MainThreadMarker::from(&*delegate_ref);
                    delegate_ref.handle_settings_event(ev, mtm);
                },
                mtm,
            );
            *self.ivars().settings_ctrl.borrow_mut() = Some(ctrl);
        }

        let current = self.ivars().settings.borrow().clone();
        let hidden_count = self
            .ivars()
            .launchpad_view
            .borrow()
            .as_ref()
            .map(|v| v.snapshot_layout().hidden_apps.len())
            .unwrap_or(0);

        let can_undo = self.ivars().pre_optimize_layout.borrow().is_some();
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.show(&current, hidden_count, can_undo, mtm);
        }
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_settings_open(true);
        }
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    fn close_settings(&self) {
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_settings_open(false);
        }
        if let Some(ref win) = *self.ivars().window.borrow() {
            win.makeKeyAndOrderFront(None);
        }
    }

    fn handle_settings_event(&self, ev: SettingsEvent, mtm: MainThreadMarker) {
        match ev {
            SettingsEvent::SettingsChanged(next) => self.apply_settings(next, mtm),
            SettingsEvent::RestoreHiddenApps => {
                if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
                    let mut layout = view.snapshot_layout();
                    let hidden: Vec<String> = layout.hidden_apps.drain(..).collect();
                    let per_page = self.ivars().settings.borrow().per_page();
                    for path in hidden {
                        layout.unhide_app(&path, per_page);
                    }
                    self.save_layout(&layout);
                    let apps = Rc::clone(&self.ivars().apps.borrow());
                    let settings = self.ivars().settings.borrow().clone();
                    view.set_data(&*apps, layout, settings);
                    if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                        ctrl.update_hidden_count(0);
                    }
                }
            }
            SettingsEvent::OptimizeLayout => self.optimize_layout_interactive(mtm),
            SettingsEvent::UndoOptimizeLayout => self.undo_optimize_layout(mtm),
            SettingsEvent::ImportLegacyLayout => self.import_legacy_layout_interactive(mtm),
            SettingsEvent::ExportLayout => self.export_layout_dialog(mtm),
            SettingsEvent::ImportLayout => self.import_layout_dialog(mtm),
            SettingsEvent::ResetLayout => self.confirm_and_reset_layout(mtm),
            SettingsEvent::CheckForUpdates => updater_ui::start_update_check(true),
            SettingsEvent::AutoCheckUpdatesChanged(enabled) => {
                self.set_auto_check_updates(enabled);
            }
            SettingsEvent::RequestClose => {
                if !self.ivars().modal_open.get() {
                    self.close_settings();
                }
            }
        }
    }

    fn set_auto_check_updates(&self, enabled: bool) {
        self.ivars().auto_check_updates.set(enabled);
        updater_ui::save_auto_check_pref(enabled);
        if let Some(ref item) = *self.ivars().auto_update_pref_item.borrow() {
            item.setState(if enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_auto_check_updates(enabled);
        }
    }

    fn allows_terminate_without_windows(&self) -> bool {
        false
    }

    /// Ensures a visible Pano host window exists for an updater Sheet (if Pano is hidden in
    /// `--background` when a daily update arrives, opens Launchpad first so the Sheet is visible).
    fn prepare_update_sheet_host(&self, mtm: MainThreadMarker) -> Option<Retained<NSWindow>> {
        if !self.ivars().is_launchpad_open.get() {
            self.show_launchpad(mtm);
        }
        self.sheet_host_window()
    }

    /// Returns the topmost visible Pano window to host native sheets (`Settings` at level 28
    /// if open, otherwise `PanoWindow` at level 19). Sheets ALWAYS render strictly above their
    /// host window — unlike `runModal()` which AppKit resets down to level 8 behind Pano!
    fn sheet_host_window(&self) -> Option<Retained<NSWindow>> {
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow()
            && ctrl.is_visible()
            && let Some(w) = ctrl.window()
        {
            return Some(w);
        }
        self.ivars()
            .window
            .borrow()
            .as_ref()
            .map(|w| Retained::into_super(w.clone()))
    }

    fn show_info_sheet(&self, style: NSAlertStyle, title: &str, body: &str, mtm: MainThreadMarker) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        self.ivars().modal_open.set(true);
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(style);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(body));
        alert.addButtonWithTitle(&NSString::from_str(i18n::t("好", "OK")));

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let alert_win = alert.window();
        alert_win.setAppearance(crate::ui::system_ns_appearance().as_deref());
        let block = RcBlock::new(move |_resp: NSModalResponse| {
            alert_win.orderOut(None);
            delegate_ref.ivars().modal_open.set(false);
        });
        alert.beginSheetModalForWindow_completionHandler(&host, Some(&block));
    }

    fn sync_undo_optimize_ui(&self) {
        let can_undo = self.ivars().pre_optimize_layout.borrow().is_some();
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_can_undo_optimize(can_undo);
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_undo_optimize(can_undo);
        }
    }

    fn optimize_layout_interactive(&self, mtm: MainThreadMarker) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        let lang = i18n::active_lang();
        self.ivars().modal_open.set(true);
        let confirm = NSAlert::new(mtm);
        confirm.setAlertStyle(NSAlertStyle::Informational);
        confirm.setMessageText(&NSString::from_str(
            lang.pick("一键优化启动台排版", "Smart Organize Launchpad"),
        ));
        confirm.setInformativeText(&NSString::from_str(lang.pick(
            "请选择整理方式：\n\n• 仅紧凑整理：保留您现有的所有文件夹名称与分组，消除零散分页与空位，并按名称整齐排列。\n• 智能分类分组：按系统应用、系统工具、安全插件、文档办公、硬件 EDA、图像创作、影音娱乐、网络与远程、云盘下载、实用工具、浏览器、社交沟通、开发工具、AI 工具等精细归类并紧凑铺满（空类自动跳过，单项保留为独立图标）。\n\n整理前会自动保存当前布局快照，如不满意可随时一键「撤销整理」恢复原样。",
            "Choose how to organize your apps:\n\n• Compact Existing: Keep all of your current folders, eliminate gaps and spare pages, and sort neatly by name.\n• Smart Categorize: Group apps into curated folders (System Apps, System Utilities, Security & Plugins, Office & Docs, Hardware & EDA, Creative & Design, Media & Fun, Network & Remote, Cloud & Downloads, Utilities, Browsers, Social & Mail, Developer Tools, AI Tools). Empty categories are skipped and single-app categories stay top-level.\n\nA snapshot is saved automatically so you can Undo in one click.",
        )));
        let cancel_btn =
            confirm.addButtonWithTitle(&NSString::from_str(lang.pick("取消", "Cancel")));
        cancel_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        confirm.addButtonWithTitle(&NSString::from_str(
            lang.pick("仅紧凑整理", "Compact Existing"),
        ));
        confirm.addButtonWithTitle(&NSString::from_str(
            lang.pick("智能分类分组", "Smart Categorize"),
        ));

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let confirm_win = confirm.window();
        confirm_win.setAppearance(crate::ui::system_ns_appearance().as_deref());
        let block = RcBlock::new(move |resp: NSModalResponse| {
            confirm_win.orderOut(None);
            delegate_ref.ivars().modal_open.set(false);

            let mode = if resp == NSAlertSecondButtonReturn {
                OptimizeMode::CompactExisting
            } else if resp == NSAlertThirdButtonReturn {
                OptimizeMode::SmartCategorize
            } else {
                return;
            };

            let mtm = MainThreadMarker::from(&*delegate_ref);
            let lang = i18n::active_lang();
            let Some(mut layout) = delegate_ref.current_layout() else {
                return;
            };

            // Auto-save reversible 1-step snapshot before changing anything
            *delegate_ref.ivars().pre_optimize_layout.borrow_mut() = Some(layout.clone());

            let installed = Rc::clone(&delegate_ref.ivars().apps.borrow());
            let app_map: std::collections::HashMap<String, AppEntry> = installed
                .iter()
                .map(|a| (a.path.clone(), a.clone()))
                .collect();
            let settings = delegate_ref.ivars().settings.borrow().clone();
            let per_page = settings.per_page();

            let summary = match mode {
                OptimizeMode::CompactExisting => layout.compact_and_sort(&app_map, per_page),
                OptimizeMode::SmartCategorize => {
                    layout.smart_auto_organize_in_lang(&app_map, per_page, lang)
                }
            };
            delegate_ref.save_layout(&layout);
            *delegate_ref.ivars().layout_cache.borrow_mut() = Some(layout.clone());

            if let Some(ref view) = *delegate_ref.ivars().launchpad_view.borrow() {
                view.set_data(&*installed, layout, settings);
            }
            delegate_ref.sync_undo_optimize_ui();

            let title = match mode {
                OptimizeMode::CompactExisting => lang.pick("已完成紧凑整理", "Layout Compacted"),
                OptimizeMode::SmartCategorize => {
                    lang.pick("已完成智能分类排版", "Smart Organize Complete")
                }
            };
            let body = match lang {
                Lang::Zh => format!(
                    "已整理 {} 个应用、{} 个分组，紧凑排布为 {} 页。\n如想回到整理前的排版，可随时点击「撤销整理」或空白处右键选择「撤销上次整理」。",
                    summary.total_apps, summary.folder_count, summary.total_pages
                ),
                Lang::En => format!(
                    "Organized {} app(s) and {} folder(s) across {} page(s).\nClick \"Undo\" in Settings or right-click to restore your previous layout anytime.",
                    summary.total_apps, summary.folder_count, summary.total_pages
                ),
            };
            delegate_ref.show_info_sheet(NSAlertStyle::Informational, title, &body, mtm);
        });
        confirm.beginSheetModalForWindow_completionHandler(&host, Some(&block));
    }

    fn undo_optimize_layout(&self, mtm: MainThreadMarker) {
        let Some(mut restored) = self.ivars().pre_optimize_layout.borrow_mut().take() else {
            return;
        };
        let installed = Rc::clone(&self.ivars().apps.borrow());
        let settings = self.ivars().settings.borrow().clone();
        restored.reconcile_with_installed(&installed, settings.per_page());
        let hidden_count = restored.hidden_apps.len();
        self.save_layout(&restored);
        *self.ivars().layout_cache.borrow_mut() = Some(restored.clone());

        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_data(&*installed, restored, settings);
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_hidden_count(hidden_count);
        }
        self.sync_undo_optimize_ui();

        let lang = i18n::active_lang();
        self.show_info_sheet(
            NSAlertStyle::Informational,
            lang.pick("已恢复整理前的布局", "Previous Layout Restored"),
            lang.pick(
                "您的原有分组与分页排版已完整还原。",
                "Your original folders and page layout have been restored.",
            ),
            mtm,
        );
    }

    fn confirm_uninstall_app(&self, path: String, mtm: MainThreadMarker) {
        let (name, fallback_bid) = {
            let apps = self.ivars().apps.borrow();
            let custom_names = self
                .ivars()
                .launchpad_view
                .borrow()
                .as_ref()
                .map(|v| v.snapshot_layout().custom_names)
                .unwrap_or_default();
            match apps.iter().find(|a| a.path == path) {
                Some(a) => (
                    a.effective_name(&custom_names).to_string(),
                    Some(a.bundle_id.clone()),
                ),
                None => (path.clone(), None),
            }
        };

        if self.ivars().modal_open.replace(true) {
            return;
        }
        let owner = self.retain();
        let candidate = path.clone();
        mistkit::background(
            mtm,
            move || uninstall::scan_app_uninstall(&candidate, fallback_bid.as_deref()),
            move |plan, mtm| {
                owner.ivars().modal_open.set(false);
                owner.present_uninstall_plan(path, name, plan, mtm);
            },
        );
    }
    fn present_uninstall_plan(
        &self,
        path: String,
        name: String,
        plan: uninstall::UninstallPlan,
        mtm: MainThreadMarker,
    ) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        let has_related = !plan.related.is_empty();
        let lang = i18n::active_lang();

        self.ivars().modal_open.set(true);
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Warning);
        let ws = NSWorkspace::sharedWorkspace();
        let app_icon = ws.iconForFile(&NSString::from_str(&path));
        unsafe {
            alert.setIcon(Some(&app_icon));
        }
        let msg = match lang {
            Lang::Zh => format!("卸载“{name}”？"),
            Lang::En => format!("Uninstall \"{name}\"?"),
        };
        alert.setMessageText(&NSString::from_str(&msg));
        alert.setInformativeText(&NSString::from_str(
            &uninstall::summarize_related_for_alert(&plan),
        ));

        let cancel_btn = alert.addButtonWithTitle(&NSString::from_str(lang.pick("取消", "Cancel")));
        cancel_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        if has_related {
            let _ =
                alert.addButtonWithTitle(&NSString::from_str(lang.pick("仅删除应用", "App Only")));
            let deep_btn = alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("彻底卸载并清理数据", "App & Data"),
            ));
            deep_btn.setHasDestructiveAction(true);
        } else {
            let del_btn = alert
                .addButtonWithTitle(&NSString::from_str(lang.pick("删除应用", "Move to Trash")));
            del_btn.setHasDestructiveAction(true);
        }

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let alert_win = alert.window();
        alert_win.setAppearance(crate::ui::system_ns_appearance().as_deref());
        let app_name = name.clone();
        let block = RcBlock::new(move |resp: NSModalResponse| {
            alert_win.orderOut(None);
            delegate_ref.ivars().modal_open.set(false);

            let clean_related = if has_related {
                if resp == NSAlertThirdButtonReturn {
                    true
                } else if resp == NSAlertSecondButtonReturn {
                    false
                } else {
                    return;
                }
            } else if resp == NSAlertSecondButtonReturn {
                false
            } else {
                return;
            };

            let mtm = MainThreadMarker::from(&*delegate_ref);
            let plan = plan.clone();
            let path = plan.app_path.clone();
            let delegate_ref = delegate_ref.clone();
            delegate_ref.ivars().modal_open.set(true);
            let app_name = app_name.clone();
            mistkit::background(
                mtm,
                move || uninstall::execute_uninstall(&plan, clean_related),
                move |report, mtm| {
                    delegate_ref.ivars().modal_open.set(false);
                    if report.app_trashed {
                        if let Some(ref view) = *delegate_ref.ivars().launchpad_view.borrow() {
                            let app_path_str = path.to_string_lossy();
                            view.spawn_vanish_ghost_for_app(&app_path_str);
                        }
                        delegate_ref
                            .ivars()
                            .wallpaper_cache
                            .borrow_mut()
                            .invalidate();
                        delegate_ref.load_apps_and_layout(false);
                        if report.related_skipped > 0 {
                            let lang = i18n::active_lang();
                            delegate_ref.show_info_sheet(
                                NSAlertStyle::Warning,
                                lang.pick("部分数据已保留", "Some data was kept"),
                                &format!(
                                    "{} {}",
                                    lang.pick(
                                        "已跳过变化或仍在使用的项目",
                                        "Skipped changed or active items"
                                    ),
                                    report.related_skipped
                                ),
                                mtm,
                            );
                        }
                    } else if let Some(err) = report.app_error {
                        let lang = i18n::active_lang();
                        let (title, body) = match lang {
                            Lang::Zh => (
                                format!("无法卸载“{app_name}”"),
                                format!("未能将应用移入废纸篓：{err}\n关联数据均未被修改。"),
                            ),
                            Lang::En => (
                                format!("Unable to Uninstall \"{app_name}\""),
                                format!(
                                    "Couldn't move the app to Trash: {err}\nNo related data was modified."
                                ),
                            ),
                        };
                        delegate_ref.show_info_sheet(NSAlertStyle::Warning, &title, &body, mtm);
                    }
                },
            );
        });
        alert.beginSheetModalForWindow_completionHandler(&host, Some(&block));
    }

    fn import_legacy_layout_interactive(&self, mtm: MainThreadMarker) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        let lang = i18n::active_lang();
        // Non-blocking native sheet attached to the active window (never trapped behind Pano!).
        // Safe default button ("取消") is first so accidental Return never overwrites layout.
        self.ivars().modal_open.set(true);
        let confirm = NSAlert::new(mtm);
        confirm.setAlertStyle(NSAlertStyle::Warning);
        confirm.setMessageText(&NSString::from_str(lang.pick(
            "确定导入 macOS 原版启动台布局？",
            "Import Classic macOS Launchpad Layout?",
        )));
        confirm.setInformativeText(&NSString::from_str(lang.pick(
            "此操作会读取系统原版启动台数据库，并覆盖您当前在 Pano 中的所有分页与文件夹排列。如需保留当前布局，建议先点击“导出备份…”。",
            "This reads macOS's classic Launchpad database and replaces your current Pano pages and folders. Export a backup first if you'd like to keep your current layout.",
        )));
        confirm.addButtonWithTitle(&NSString::from_str(lang.pick("取消", "Cancel")));
        confirm.addButtonWithTitle(&NSString::from_str(lang.pick("确认导入", "Import")));

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let confirm_win = confirm.window();
        confirm_win.setAppearance(crate::ui::system_ns_appearance().as_deref());
        let block = RcBlock::new(move |resp: NSModalResponse| {
            confirm_win.orderOut(None);
            delegate_ref.ivars().modal_open.set(false);
            if resp != NSAlertSecondButtonReturn {
                return;
            }
            let mtm = MainThreadMarker::from(&*delegate_ref);
            let lang = i18n::active_lang();
            let installed: Rc<[AppEntry]> = Rc::from(scanner::scan_installed_apps());
            let settings = delegate_ref.ivars().settings.borrow().clone();
            let per_page = settings.per_page();

            match legacy_import::import_legacy_launchpad_layout(&installed, per_page) {
                Ok((layout, summary)) => {
                    let details = match lang {
                        Lang::Zh => format!(
                            "成功恢复 {} 个原版文件夹、匹配 {} 个应用（共 {} 页），后续新安装的应用已自动追加在末尾。",
                            summary.imported_folders, summary.matched_apps, summary.total_pages
                        ),
                        Lang::En => format!(
                            "Restored {} folder(s) and {} app(s) across {} page(s). Newer apps have been appended at the end.",
                            summary.imported_folders, summary.matched_apps, summary.total_pages
                        ),
                    };
                    if !delegate_ref.replace_layout(
                        &layout,
                        lang.pick("已导入 macOS 原版启动台布局", "Classic Launchpad Imported"),
                        &details,
                        mtm,
                    ) {
                        return;
                    }
                    let hidden_count = layout.hidden_apps.len();
                    *delegate_ref.ivars().apps.borrow_mut() = Rc::clone(&installed);
                    *delegate_ref.ivars().layout_cache.borrow_mut() = Some(layout.clone());
                    if let Some(ref view) = *delegate_ref.ivars().launchpad_view.borrow() {
                        view.set_data(&*installed, layout, settings);
                    }
                    if let Some(ref ctrl) = *delegate_ref.ivars().settings_ctrl.borrow() {
                        ctrl.update_hidden_count(hidden_count);
                    }
                }
                Err(err) => {
                    delegate_ref.show_info_sheet(
                        NSAlertStyle::Warning,
                        lang.pick("未能导入原版启动台布局", "Import Failed"),
                        &err,
                        mtm,
                    );
                }
            }
        });
        confirm.beginSheetModalForWindow_completionHandler(&host, Some(&block));
    }

    fn confirm_and_reset_layout(&self, mtm: MainThreadMarker) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        let lang = i18n::active_lang();
        self.ivars().modal_open.set(true);
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(
            lang.pick("恢复默认启动台布局？", "Reset to Default Layout?"),
        ));
        alert.setInformativeText(&NSString::from_str(lang.pick(
            "将清除当前的自定义分页与文件夹，重新按经典 macOS 默认方式排列所有应用。建议先导出备份。",
            "This clears your custom pages and folders and resets all apps to the classic default arrangement. Export a backup first if needed.",
        )));
        alert.addButtonWithTitle(&NSString::from_str(lang.pick("取消", "Cancel")));
        alert.addButtonWithTitle(&NSString::from_str(lang.pick("恢复默认", "Reset")));

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let alert_win = alert.window();
        alert_win.setAppearance(crate::ui::system_ns_appearance().as_deref());
        let block = RcBlock::new(move |resp: NSModalResponse| {
            alert_win.orderOut(None);
            delegate_ref.ivars().modal_open.set(false);
            if resp == NSAlertSecondButtonReturn {
                delegate_ref.load_apps_and_layout(true);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&host, Some(&block));
    }

    fn export_layout_dialog(&self, mtm: MainThreadMarker) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        self.ivars().modal_open.set(true);
        let panel = NSSavePanel::savePanel(mtm);
        panel.setAppearance(crate::ui::system_ns_appearance().as_deref());
        panel.setNameFieldStringValue(&NSString::from_str("pano-layout.json"));

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let panel_ref = panel.clone();
        let block = RcBlock::new(move |resp: NSModalResponse| {
            panel_ref.orderOut(None);
            delegate_ref.ivars().modal_open.set(false);
            if resp != NSModalResponseOK {
                return;
            }
            let Some(path) = panel_ref.URL().and_then(|url| url.path()) else {
                return;
            };
            let Some(layout) = delegate_ref.current_layout() else {
                return;
            };
            let path = PathBuf::from(path.to_string());
            if let Err(err) = delegate_ref.ivars().layout_store.export_to(&path, &layout) {
                delegate_ref.show_info_sheet(
                    NSAlertStyle::Warning,
                    i18n::t("无法导出备份", "Export Failed"),
                    &err.to_string(),
                    mtm,
                );
            }
        });
        panel.beginSheetModalForWindow_completionHandler(&host, &block);
    }

    fn import_layout_dialog(&self, mtm: MainThreadMarker) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        self.ivars().modal_open.set(true);
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setAppearance(crate::ui::system_ns_appearance().as_deref());
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let panel_ref = panel.clone();
        let block = RcBlock::new(move |resp: NSModalResponse| {
            panel_ref.orderOut(None);
            delegate_ref.ivars().modal_open.set(false);
            if resp != NSModalResponseOK {
                return;
            }
            let Some(path) = panel_ref.URL().and_then(|url| url.path()) else {
                return;
            };
            let path = PathBuf::from(path.to_string());
            let mut imported = match storage::import_layout_from(&path) {
                Ok(layout) => layout,
                Err(err) => {
                    delegate_ref.show_info_sheet(
                        NSAlertStyle::Warning,
                        i18n::t("无法导入备份", "Import Failed"),
                        &err.to_string(),
                        mtm,
                    );
                    return;
                }
            };
            let installed: Rc<[AppEntry]> = Rc::from(scanner::scan_installed_apps());
            let settings = delegate_ref.ivars().settings.borrow().clone();
            imported.reconcile_with_installed(&installed, settings.per_page());
            if !delegate_ref.replace_layout(
                &imported,
                i18n::t("已导入布局备份", "Layout Backup Imported"),
                "",
                mtm,
            ) {
                return;
            }
            let hidden_count = imported.hidden_apps.len();
            *delegate_ref.ivars().apps.borrow_mut() = Rc::clone(&installed);
            *delegate_ref.ivars().layout_cache.borrow_mut() = Some(imported.clone());
            if let Some(ref view) = *delegate_ref.ivars().launchpad_view.borrow() {
                view.set_data(&*installed, imported, settings);
            }
            if let Some(ref ctrl) = *delegate_ref.ivars().settings_ctrl.borrow() {
                ctrl.update_hidden_count(hidden_count);
            }
        });
        panel.beginSheetModalForWindow_completionHandler(&host, &block);
    }

    fn setup_main_menu(&self, mtm: MainThreadMarker) {
        let lang = i18n::active_lang();
        let app = NSApplication::sharedApplication(mtm);
        let menubar = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(""));

        // App menu
        let app_item = NSMenuItem::new(mtm);
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Pano"));
        let ver = updater_ui::app_short_version();
        let about_title = match lang {
            Lang::Zh => format!("关于 Pano (v{ver})…"),
            Lang::En => format!("About Pano (v{ver})…"),
        };
        self.add_item(
            &app_menu,
            &about_title,
            sel!(menuAboutPano:),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        self.add_item(
            &app_menu,
            lang.pick("打开 / 收起启动台", "Toggle Launchpad"),
            sel!(menuToggleLaunchpad:),
            "l",
            NSEventModifierFlags::Command,
            mtm,
        );
        self.add_item(
            &app_menu,
            lang.pick("偏好设置…", "Settings…"),
            sel!(menuOpenSettings:),
            ",",
            NSEventModifierFlags::Command,
            mtm,
        );
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        self.add_item(
            &app_menu,
            lang.pick("检查更新…", "Check for Updates…"),
            sel!(menuCheckForUpdates:),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        let auto_update_item = self.add_item(
            &app_menu,
            lang.pick(
                "自动检查更新（每天）",
                "Check for Updates Automatically (Daily)",
            ),
            sel!(menuToggleAutoCheckUpdates:),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        auto_update_item.setState(if self.ivars().auto_check_updates.get() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        *self.ivars().auto_update_pref_item.borrow_mut() = Some(auto_update_item);
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        self.add_item(
            &app_menu,
            lang.pick("退出 Pano", "Quit Pano"),
            sel!(menuQuit:),
            "q",
            NSEventModifierFlags::Command,
            mtm,
        );
        app_item.setSubmenu(Some(&app_menu));
        menubar.addItem(&app_item);

        // Standard Edit menu so Cmd+C / Cmd+V / Cmd+A work in Search & Folder Rename!
        let edit_item = NSMenuItem::new(mtm);
        let edit_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("编辑", "Edit")),
        );
        for (title, action, key) in [
            (lang.pick("剪切", "Cut"), sel!(cut:), "x"),
            (lang.pick("拷贝", "Copy"), sel!(copy:), "c"),
            (lang.pick("粘贴", "Paste"), sel!(paste:), "v"),
            (lang.pick("全选", "Select All"), sel!(selectAll:), "a"),
        ] {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(key),
                )
            };
            mi.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
            edit_menu.addItem(&mi);
        }
        edit_item.setSubmenu(Some(&edit_menu));
        menubar.addItem(&edit_item);

        app.setMainMenu(Some(&menubar));
    }

    fn add_item(
        &self,
        menu: &NSMenu,
        title: &str,
        action: objc2::runtime::Sel,
        key: &str,
        mods: NSEventModifierFlags,
        mtm: MainThreadMarker,
    ) -> Retained<NSMenuItem> {
        let mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        unsafe {
            mi.setTarget(Some(self));
        }
        if !key.is_empty() {
            mi.setKeyEquivalentModifierMask(mods);
        }
        menu.addItem(&mi);
        mi
    }
}
