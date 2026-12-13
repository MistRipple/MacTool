use std::cell::RefCell;
use std::fs;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSControlStateValueOff,
    NSControlStateValueOn, NSMenu, NSMenuItem,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString};

use meno::core::config::{load_config, real_home_dir};
use meno::core::i18n::{current_lang, detect_system_lang, set_current_lang};

use crate::ui::open_system_extensions_settings;
use crate::ui::settings_window::{ActiveTab, MenoSettingsController};
use crate::ui::updater_ui::{
    current_bundle_info, is_downloading_update, load_auto_check_pref,
    maybe_schedule_daily_auto_check, save_auto_check_pref, start_update_check,
};
use crate::ui::widgets::apply_app_appearance;

thread_local! {
    static ACTIVE_DELEGATE: RefCell<Option<Retained<MenoAppDelegate>>> =
        const { RefCell::new(None) };
    static AUTO_UPDATE_MENU_ITEM: RefCell<Option<Retained<NSMenuItem>>> =
        const { RefCell::new(None) };
}

/// Rebuilds the macOS top menu bar immediately when the user switches language in Settings.
pub fn refresh_main_menu_for_language(mtm: MainThreadMarker) {
    ACTIVE_DELEGATE.with(|cell| {
        if let Some(ref delegate) = *cell.borrow() {
            delegate.setup_main_menu(mtm);
        }
    });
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

/// Removes the retired `v0.2.0` helper LaunchAgent plist if present so upgraded users stay 100% zero-residency.
fn cleanup_legacy_launch_agent() {
    if let Some(home) = real_home_dir() {
        let plist = home
            .join("Library")
            .join("LaunchAgents")
            .join("dev.meno.app.helper.plist");
        if plist.exists() {
            let _ = fs::remove_file(&plist);
        }
    }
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

            // Clean up any leftover LaunchAgent from v0.2.0 and exit immediately if launched via --background.
            cleanup_legacy_launch_agent();
            if std::env::args().any(|a| a == "--background") {
                app.terminate(None);
                return;
            }

            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

            // Apply saved language & appearance BEFORE constructing any UI so startup never flashes.
            let sys_lang = detect_system_lang();
            if let Ok(Some(cfg)) = load_config() {
                set_current_lang(cfg.language.resolve(sys_lang));
                apply_app_appearance(cfg.theme, mtm);
            } else {
                set_current_lang(sys_lang);
            }

            self.setup_main_menu(mtm);

            let Some(ctrl) = MenoSettingsController::new(mtm) else {
                app.terminate(None);
                return;
            };
            ctrl.show();
            *self.ivars().settings_ctrl.borrow_mut() = Some(ctrl);

            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);

            maybe_schedule_daily_auto_check();
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _sender: &NSApplication, has_visible_windows: bool) -> bool {
            if !has_visible_windows && let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                ctrl.show();
            }
            true
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            // Keep app alive only while an approved update archive is actively downloading/staging.
            !is_downloading_update()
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
        let delegate: Retained<Self> = unsafe { msg_send![super(this), init] };
        ACTIVE_DELEGATE.with(|cell| {
            *cell.borrow_mut() = Some(delegate.clone());
        });
        delegate
    }

    fn setup_main_menu(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        let main_menu = NSMenu::new(mtm);
        let target: &AnyObject = self;
        let (ver, _, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let lang = current_lang();

        // 1. Meno App Menu
        let app_menu_item = NSMenuItem::new(mtm);
        main_menu.addItem(&app_menu_item);
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Meno"));

        unsafe {
            let about_title = match lang {
                meno::core::i18n::Lang::Zh => format!("关于 Meno (v{ver})"),
                meno::core::i18n::Lang::En => format!("About Meno (v{ver})"),
            };
            let about = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&about_title),
                Some(objc2::sel!(menoShowAbout:)),
                &NSString::from_str(""),
            );
            about.setTarget(Some(target));
            app_menu.addItem(&about);

            app_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let check_update = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("检查更新…", "Check for Updates…")),
                Some(objc2::sel!(menoCheckUpdates:)),
                &NSString::from_str(""),
            );
            check_update.setTarget(Some(target));
            app_menu.addItem(&check_update);

            let auto_update = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(
                    lang.pick("自动检查更新（每天）", "Check Automatically (Daily)"),
                ),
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
                &NSString::from_str(
                    lang.pick("打开系统访达扩展设置…", "Open Finder Extension Settings…"),
                ),
                Some(objc2::sel!(menoOpenExtSettingsFromMenu:)),
                &NSString::from_str(""),
            );
            ext_settings.setTarget(Some(target));
            app_menu.addItem(&ext_settings);

            app_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let close_win = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("关闭窗口", "Close Window")),
                Some(objc2::sel!(performClose:)),
                &NSString::from_str("w"),
            );
            app_menu.addItem(&close_win);

            let quit = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("退出 Meno", "Quit Meno")),
                Some(objc2::sel!(terminate:)),
                &NSString::from_str("q"),
            );
            app_menu.addItem(&quit);
        }
        app_menu_item.setSubmenu(Some(&app_menu));

        // 2. Standard Edit Menu (enables native ⌘C / ⌘V / ⌘X / ⌘A / ⌘Z in Search & Sheet inputs)
        let edit_menu_item = NSMenuItem::new(mtm);
        main_menu.addItem(&edit_menu_item);
        let edit_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("编辑", "Edit")),
        );
        unsafe {
            for (title, sel, key) in [
                (lang.pick("撤销", "Undo"), objc2::sel!(undo:), "z"),
                (lang.pick("剪切", "Cut"), objc2::sel!(cut:), "x"),
                (lang.pick("复制", "Copy"), objc2::sel!(copy:), "c"),
                (lang.pick("粘贴", "Paste"), objc2::sel!(paste:), "v"),
                (
                    lang.pick("全选", "Select All"),
                    objc2::sel!(selectAll:),
                    "a",
                ),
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
        let view_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("显示", "View")),
        );
        unsafe {
            for (title, sel, key) in [
                (
                    lang.pick("通用", "General"),
                    objc2::sel!(menoTabGeneralFromMenu:),
                    "1",
                ),
                (
                    lang.pick("文件类型", "File Types"),
                    objc2::sel!(menoTabTypesFromMenu:),
                    "2",
                ),
                (
                    lang.pick("关于与更新", "About & Updates"),
                    objc2::sel!(menoTabUpdatesFromMenu:),
                    "3",
                ),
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
                (
                    lang.pick("搜索文件类型", "Search File Types"),
                    objc2::sel!(menoFocusSearchFromMenu:),
                    "f",
                ),
                (
                    lang.pick("添加自定义类型…", "Add Custom Type…"),
                    objc2::sel!(menoAddCustomFromMenu:),
                    "n",
                ),
                (
                    lang.pick("重新扫描本机软件", "Rescan Installed Apps"),
                    objc2::sel!(menoRescanFromMenu:),
                    "r",
                ),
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
