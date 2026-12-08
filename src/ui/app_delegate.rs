use std::cell::RefCell;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSControlStateValueOff,
    NSControlStateValueOn, NSMenu, NSMenuItem,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString};

use meno::core::config::load_config;

use crate::ui::compat_helper::{is_compat_mode_enabled, set_compat_mode, stop_event_tap};
use crate::ui::open_system_extensions_settings;
use crate::ui::settings_window::{ActiveTab, MenoSettingsController};
use crate::ui::updater_ui::{
    current_bundle_info, is_downloading_update, load_auto_check_pref,
    maybe_schedule_daily_auto_check, save_auto_check_pref, start_update_check,
};

thread_local! {
    static AUTO_UPDATE_MENU_ITEM: RefCell<Option<Retained<NSMenuItem>>> =
        const { RefCell::new(None) };
}

/// Keeps the menu bar checkmark in sync when toggled from the Preferences "更新" tab.
pub fn sync_menu_auto_update_checkmark(enabled: bool) {
    AUTO_UPDATE_MENU_ITEM.with(|cell| {
        if let Some(ref item) = *cell.borrow() {
            item.setState(if enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
    });
}

pub struct AppDelegateIvars {
    settings_ctrl: RefCell<Option<Retained<MenoSettingsController>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub struct MenoAppDelegate;

    unsafe impl NSObjectProtocol for MenoAppDelegate {}

    unsafe impl NSApplicationDelegate for MenoAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::new().expect("applicationDidFinishLaunching on main thread");
            let app = NSApplication::sharedApplication(mtm);
            let background_launch = std::env::args().any(|a| a == "--background");
            let compat_enabled = load_config()
                .map(|c| c.icloud_compat_enabled)
                .unwrap_or(false);

            set_compat_mode(compat_enabled);
            self.setup_main_menu(mtm);

            if background_launch {
                if !compat_enabled {
                    app.terminate(None);
                    return;
                }
                app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
                maybe_schedule_daily_auto_check();
                return;
            }

            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            let ctrl = MenoSettingsController::new(mtm);
            ctrl.show();
            *self.ivars().settings_ctrl.borrow_mut() = Some(ctrl);

            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);

            maybe_schedule_daily_auto_check();
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, sender: &NSApplication, has_visible_windows: bool) -> bool {
            if !has_visible_windows {
                sender.setActivationPolicy(NSApplicationActivationPolicy::Regular);
                if let Some(mtm) = MainThreadMarker::new() {
                    let mut guard = self.ivars().settings_ctrl.borrow_mut();
                    let ctrl = guard.get_or_insert_with(|| MenoSettingsController::new(mtm));
                    ctrl.show();
                }
                #[allow(deprecated)]
                sender.activateIgnoringOtherApps(true);
            }
            true
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            if is_downloading_update() {
                false
            } else if is_compat_mode_enabled() {
                // Hide Dock icon and stay ultra-lean in background serving ⌥+Right-Click on iCloud Desktop.
                DispatchQueue::main().exec_async(|| {
                    if let Some(mtm) = MainThreadMarker::new() {
                        NSApplication::sharedApplication(mtm)
                            .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
                    }
                });
                false
            } else {
                // Default zero-residency lifecycle for local users: exit completely when Settings closes.
                true
            }
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            stop_event_tap();
        }
    }

    impl MenoAppDelegate {
        #[unsafe(method(menoShowAbout:))]
        fn act_show_about(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(ActiveTab::Updates);
            }
        }

        #[unsafe(method(menoCheckUpdates:))]
        fn act_check_updates(&self, _sender: Option<&AnyObject>) {
            start_update_check(true);
        }

        #[unsafe(method(menoToggleAutoUpdates:))]
        fn act_toggle_auto_updates(&self, _sender: Option<&AnyObject>) {
            let next = !load_auto_check_pref();
            save_auto_check_pref(next);
            sync_menu_auto_update_checkmark(next);
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.sync_auto_update_switch();
            }
        }

        #[unsafe(method(menoRescanFromMenu:))]
        fn act_rescan_from_menu(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.rescan_installed_apps_async();
            }
        }

        #[unsafe(method(menoFocusSearchFromMenu:))]
        fn act_focus_search_from_menu(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.focus_search();
            }
        }

        #[unsafe(method(menoAddCustomFromMenu:))]
        fn act_add_custom_from_menu(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.open_add_custom_sheet();
            }
        }

        #[unsafe(method(menoTabGeneralFromMenu:))]
        fn act_tab_general(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.switch_tab(ActiveTab::General);
            }
        }

        #[unsafe(method(menoTabTypesFromMenu:))]
        fn act_tab_types(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.switch_tab(ActiveTab::FileTypes);
            }
        }

        #[unsafe(method(menoTabUpdatesFromMenu:))]
        fn act_tab_updates(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.switch_tab(ActiveTab::Updates);
            }
        }

        #[unsafe(method(menoOpenExtSettingsFromMenu:))]
        fn act_open_ext_settings(&self, _sender: Option<&AnyObject>) {
            open_system_extensions_settings();
        }
    }
);

impl MenoAppDelegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            settings_ctrl: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn setup_main_menu(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        let main_menu = NSMenu::new(mtm);
        let target: &AnyObject = self;
        let (ver, _, _) = current_bundle_info();

        // 1. Meno App Menu
        let app_menu_item = NSMenuItem::new(mtm);
        main_menu.addItem(&app_menu_item);
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Meno"));

        unsafe {
            let about = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&format!("关于 Meno (v{ver})")),
                Some(objc2::sel!(menoShowAbout:)),
                &NSString::from_str(""),
            );
            about.setTarget(Some(target));
            app_menu.addItem(&about);

            app_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let check_update = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("检查更新…"),
                Some(objc2::sel!(menoCheckUpdates:)),
                &NSString::from_str(""),
            );
            check_update.setTarget(Some(target));
            app_menu.addItem(&check_update);

            let auto_update = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("自动检查更新（每天）"),
                Some(objc2::sel!(menoToggleAutoUpdates:)),
                &NSString::from_str(""),
            );
            auto_update.setTarget(Some(target));
            auto_update.setState(if load_auto_check_pref() {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            app_menu.addItem(&auto_update);
            AUTO_UPDATE_MENU_ITEM.with(|cell| {
                *cell.borrow_mut() = Some(auto_update);
            });

            app_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let ext_settings = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("打开系统访达扩展设置…"),
                Some(objc2::sel!(menoOpenExtSettingsFromMenu:)),
                &NSString::from_str(""),
            );
            ext_settings.setTarget(Some(target));
            app_menu.addItem(&ext_settings);

            app_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let close_win = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("关闭窗口"),
                Some(objc2::sel!(performClose:)),
                &NSString::from_str("w"),
            );
            app_menu.addItem(&close_win);

            let quit = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("退出 Meno"),
                Some(objc2::sel!(terminate:)),
                &NSString::from_str("q"),
            );
            app_menu.addItem(&quit);
        }
        app_menu_item.setSubmenu(Some(&app_menu));

        // 2. Standard Edit Menu (enables native ⌘C / ⌘V / ⌘X / ⌘A / ⌘Z in Search & Sheet inputs)
        let edit_menu_item = NSMenuItem::new(mtm);
        main_menu.addItem(&edit_menu_item);
        let edit_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("编辑"));
        unsafe {
            for (title, sel, key) in [
                ("撤销", objc2::sel!(undo:), "z"),
                ("剪切", objc2::sel!(cut:), "x"),
                ("复制", objc2::sel!(copy:), "c"),
                ("粘贴", objc2::sel!(paste:), "v"),
                ("全选", objc2::sel!(selectAll:), "a"),
            ] {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel),
                    &NSString::from_str(key),
                );
                edit_menu.addItem(&item);
            }
        }
        edit_menu_item.setSubmenu(Some(&edit_menu));

        // 3. View / Navigation Menu (⌘1 / ⌘2 / ⌘3 / ⌘F / ⌘N / ⌘R)
        let view_menu_item = NSMenuItem::new(mtm);
        main_menu.addItem(&view_menu_item);
        let view_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("显示"));
        unsafe {
            for (title, sel, key) in [
                ("通用", objc2::sel!(menoTabGeneralFromMenu:), "1"),
                ("文件类型", objc2::sel!(menoTabTypesFromMenu:), "2"),
                ("更新", objc2::sel!(menoTabUpdatesFromMenu:), "3"),
            ] {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel),
                    &NSString::from_str(key),
                );
                item.setTarget(Some(target));
                view_menu.addItem(&item);
            }

            view_menu.addItem(&NSMenuItem::separatorItem(mtm));

            for (title, sel, key) in [
                ("搜索文件类型", objc2::sel!(menoFocusSearchFromMenu:), "f"),
                ("添加自定义类型…", objc2::sel!(menoAddCustomFromMenu:), "n"),
                ("重新扫描本机软件", objc2::sel!(menoRescanFromMenu:), "r"),
            ] {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel),
                    &NSString::from_str(key),
                );
                item.setTarget(Some(target));
                view_menu.addItem(&item);
            }
        }
        view_menu_item.setSubmenu(Some(&view_menu));

        app.setMainMenu(Some(&main_menu));
    }
}
