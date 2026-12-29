use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSMenu, NSMenuItem,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString};

use misthub::core::catalog::WEBSITE_HOME_URL;

use crate::platform::{current_bundle_info, open_external_url};
use crate::ui::hub_window::{HubWindowController, NavTab, has_active_tasks};

pub struct AppDelegateIvars {
    hub_ctrl: RefCell<Option<Retained<HubWindowController>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub struct MistHubAppDelegate;

    unsafe impl NSObjectProtocol for MistHubAppDelegate {}

    unsafe impl NSApplicationDelegate for MistHubAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::new().expect("applicationDidFinishLaunching on main thread");
            let app = NSApplication::sharedApplication(mtm);
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

            self.setup_main_menu(mtm);

            let ctrl = HubWindowController::new(mtm);
            ctrl.show();
            *self.ivars().hub_ctrl.borrow_mut() = Some(ctrl);

            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _sender: &NSApplication, has_visible_windows: bool) -> bool {
            if !has_visible_windows
                && let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow()
            {
                ctrl.show();
            }
            true
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            // Zero-residency lifecycle: quit cleanly when closed unless an install is actively running.
            !has_active_tasks()
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            mistkit::process::stop_all();
        }
    }

    impl MistHubAppDelegate {
        #[unsafe(method(menuShowFeatured:))]
        fn act_featured(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Featured);
            }
        }

        #[unsafe(method(menuShowSystem:))]
        fn act_system(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::System);
            }
        }

        #[unsafe(method(menuShowMedia:))]
        fn act_media(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Media);
            }
        }

        #[unsafe(method(menuShowDeveloper:))]
        fn act_developer(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Developer);
            }
        }

        #[unsafe(method(menuShowInstalled:))]
        fn act_installed(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Installed);
            }
        }

        #[unsafe(method(menuShowUpdates:))]
        fn act_updates(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Updates);
            }
        }

        #[unsafe(method(menuShowHomebrew:))]
        fn act_homebrew(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Homebrew);
            }
        }

        #[unsafe(method(menuShowUninstall:))]
        fn act_uninstall(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Uninstall);
            }
        }

        #[unsafe(method(menuShowSubmit:))]
        fn act_submit(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Submit);
            }
        }

        #[unsafe(method(menuShowSettings:))]
        fn act_settings(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.switch_tab(NavTab::Settings);
            }
        }

        #[unsafe(method(menuFocusSearch:))]
        fn act_focus_search(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.show();
                ctrl.focus_search();
            }
        }

        #[unsafe(method(menuRefresh:))]
        fn act_refresh(&self, _sender: Option<&AnyObject>) {
            if let Some(ref ctrl) = *self.ivars().hub_ctrl.borrow() {
                ctrl.refresh_all_async(true);
            }
        }

        #[unsafe(method(menuOpenWebsite:))]
        fn act_website(&self, _sender: Option<&AnyObject>) {
            let _ = open_external_url(WEBSITE_HOME_URL);
        }
    }
);

impl MistHubAppDelegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            hub_ctrl: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn setup_main_menu(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        let main_menu = NSMenu::new(mtm);
        let target: &AnyObject = self;
        let (ver, _, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));

        // 1. MistHub App Menu
        let app_item = NSMenuItem::new(mtm);
        main_menu.addItem(&app_item);
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("MistHub"));
        unsafe {
            let about = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&format!("关于 MistHub (v{ver})")),
                Some(objc2::sel!(menuShowSettings:)),
                &NSString::from_str(""),
            );
            about.setTarget(Some(target));
            app_menu.addItem(&about);

            let web = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("访问商店官网 qulangya.com…"),
                Some(objc2::sel!(menuOpenWebsite:)),
                &NSString::from_str(""),
            );
            web.setTarget(Some(target));
            app_menu.addItem(&web);

            let submit = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("提交我的 Rust 工具…"),
                Some(objc2::sel!(menuShowSubmit:)),
                &NSString::from_str(""),
            );
            submit.setTarget(Some(target));
            app_menu.addItem(&submit);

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
                &NSString::from_str("退出 MistHub"),
                Some(objc2::sel!(terminate:)),
                &NSString::from_str("q"),
            );
            app_menu.addItem(&quit);
        }
        app_item.setSubmenu(Some(&app_menu));

        // 2. Edit Menu (enables ⌘C/⌘V/⌘X/⌘A/⌘Z inside Search Field)
        let edit_item = NSMenuItem::new(mtm);
        main_menu.addItem(&edit_item);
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
        edit_item.setSubmenu(Some(&edit_menu));

        // 3. Store Navigation Menu
        let store_item = NSMenuItem::new(mtm);
        main_menu.addItem(&store_item);
        let store_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("商店"));
        unsafe {
            for (title, sel, key) in [
                ("精选探索", objc2::sel!(menuShowFeatured:), "1"),
                ("系统工具", objc2::sel!(menuShowSystem:), "2"),
                ("媒体影像", objc2::sel!(menuShowMedia:), "3"),
                ("编程开发", objc2::sel!(menuShowDeveloper:), "4"),
                ("已安装", objc2::sel!(menuShowInstalled:), "5"),
                ("软件更新", objc2::sel!(menuShowUpdates:), "6"),
                ("Homebrew", objc2::sel!(menuShowHomebrew:), "7"),
                ("应用卸载", objc2::sel!(menuShowUninstall:), "8"),
            ] {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel),
                    &NSString::from_str(key),
                );
                item.setTarget(Some(target));
                store_menu.addItem(&item);
            }

            store_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let search = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("搜索 Rust 工具"),
                Some(objc2::sel!(menuFocusSearch:)),
                &NSString::from_str("f"),
            );
            search.setTarget(Some(target));
            store_menu.addItem(&search);

            let refresh = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("检查全部更新"),
                Some(objc2::sel!(menuRefresh:)),
                &NSString::from_str("r"),
            );
            refresh.setTarget(Some(target));
            store_menu.addItem(&refresh);
        }
        store_item.setSubmenu(Some(&store_menu));

        app.setMainMenu(Some(&main_menu));
    }
}
