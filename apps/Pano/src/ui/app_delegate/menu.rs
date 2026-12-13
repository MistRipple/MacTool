use super::*;

impl PanoAppDelegate {
    pub(super) fn setup_main_menu(&self, mtm: MainThreadMarker) {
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

    pub(super) fn add_item(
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
