use super::*;

impl SiftoAppController {
    pub(super) fn setup_status_item(&self) {
        let mtm = self.mtm();
        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(NSVariableStatusItemLength);
        if let Some(btn) = item.button(mtm)
            && let Some(img) = sf_symbol("magnifyingglass", 14.0, false)
        {
            img.setTemplate(true);
            btn.setImage(Some(&img));
            btn.setToolTip(Some(&ns("Sifto")));
        }
        *self.ivars().status_item.borrow_mut() = Some(item);
        self.rebuild_status_item_menu();
    }

    pub(super) fn rebuild_status_item_menu(&self) {
        let Some(ref item) = *self.ivars().status_item.borrow() else {
            return;
        };
        let mtm = self.mtm();
        let lang = current_lang();
        let hk = self.ivars().config.borrow().hotkey.display_string();
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns("Sifto"));

        let add = |title: &str, action: Sel| {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &ns(title),
                    Some(action),
                    &ns(""),
                )
            };
            unsafe { mi.setTarget(Some(self)) };
            menu.addItem(&mi);
        };

        add(
            &format!("{} ({hk})", lang.pick("打开 Sifto", "Open Sifto")),
            sel!(siftoSummon:),
        );
        add(
            lang.pick("重建索引", "Rebuild Index"),
            sel!(siftoRebuildIndex:),
        );
        add(
            lang.pick("复制索引诊断摘要", "Copy Index Diagnostics"),
            sel!(siftoCopyDiagnostics:),
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(
            lang.pick("偏好设置…", "Settings…"),
            sel!(siftoOpenSettings:),
        );
        add(
            lang.pick("检查更新…", "Check for Updates…"),
            sel!(siftoCheckUpdates:),
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(lang.pick("退出 Sifto", "Quit Sifto"), sel!(siftoQuit:));
        item.setMenu(Some(&menu));
    }

    pub(super) fn setup_global_hotkey(&self) {
        let spec = self.ivars().config.borrow().hotkey;
        if let Ok(mgr) = HotKeyManager::new(spec, || {
            DispatchQueue::main().exec_async(|| {
                with_active_controller(|ctrl| ctrl.toggle_from_hotkey());
            });
        }) {
            *self.ivars().hotkey.borrow_mut() = Some(mgr);
        }
    }

    pub(super) fn close_window(&self) {
        let win = self
            .ivars()
            .views
            .borrow()
            .as_ref()
            .map(|vw| vw.window.clone());
        if let Some(win) = win {
            win.close();
        }
    }

    pub(super) fn toggle_from_hotkey(&self) {
        let is_front_and_visible = self
            .ivars()
            .views
            .borrow()
            .as_ref()
            .is_some_and(|vw| vw.window.isVisible() && vw.window.isKeyWindow());
        if is_front_and_visible {
            self.close_window();
        } else {
            self.show_or_create_window();
        }
    }

    pub(super) fn apply_appearance(&self) {
        let pref = self.ivars().config.borrow().theme;
        let app = unsafe {
            match pref {
                ThemePref::Light => NSAppearance::appearanceNamed(NSAppearanceNameAqua),
                ThemePref::Dark => NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua),
                ThemePref::Auto => None,
            }
        };
        NSApplication::sharedApplication(self.mtm()).setAppearance(app.as_deref());
    }

    pub(super) fn apply_language_and_menus(&self) {
        let resolved = self
            .ivars()
            .config
            .borrow()
            .language
            .resolve(detect_system_lang());
        set_current_lang(resolved);
        updater_ui::set_english(resolved == Lang::En);
        self.build_main_menu(resolved);
        self.rebuild_status_item_menu();
    }

    /// Installs native macOS App / File / Edit / View / Window menus preserving `⌘Z/X/C/V/A/W/Q`.
    pub(super) fn build_main_menu(&self, lang: Lang) {
        let mtm = self.mtm();
        let main_menu = NSMenu::new(mtm);

        let make_sub = |title: &str, items: Vec<(&str, Option<Sel>, &str, bool)>| {
            let root_item = NSMenuItem::new(mtm);
            let sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(title));
            for (label, action, key, bind_self) in items {
                if label == "---" {
                    sub.addItem(&NSMenuItem::separatorItem(mtm));
                    continue;
                }
                let mi = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &ns(label),
                        action,
                        &ns(key),
                    )
                };
                if bind_self {
                    unsafe { mi.setTarget(Some(self)) };
                }
                sub.addItem(&mi);
            }
            root_item.setSubmenu(Some(&sub));
            main_menu.addItem(&root_item);
        };

        make_sub(
            "Sifto",
            vec![
                (
                    lang.pick("偏好设置…", "Settings…"),
                    Some(sel!(siftoOpenSettings:)),
                    ",",
                    true,
                ),
                (
                    lang.pick("检查更新…", "Check for Updates…"),
                    Some(sel!(siftoCheckUpdates:)),
                    "",
                    true,
                ),
                (
                    lang.pick("复制索引诊断摘要", "Copy Index Diagnostics"),
                    Some(sel!(siftoCopyDiagnostics:)),
                    "",
                    true,
                ),
                ("---", None, "", false),
                (
                    lang.pick("隐藏 Sifto", "Hide Sifto"),
                    Some(sel!(hide:)),
                    "h",
                    false,
                ),
                (
                    lang.pick("退出 Sifto", "Quit Sifto"),
                    Some(sel!(terminate:)),
                    "q",
                    false,
                ),
            ],
        );

        make_sub(
            lang.pick("文件", "File"),
            vec![
                (
                    lang.pick("新建 / 显示搜索窗口", "Show Search Window"),
                    Some(sel!(siftoSummon:)),
                    "n",
                    true,
                ),
                (
                    lang.pick("重建索引", "Rebuild Index"),
                    Some(sel!(siftoRebuildIndex:)),
                    "r",
                    true,
                ),
                ("---", None, "", false),
                (
                    lang.pick("关闭窗口", "Close Window"),
                    Some(sel!(performClose:)),
                    "w",
                    false,
                ),
            ],
        );

        make_sub(
            lang.pick("编辑", "Edit"),
            vec![
                (lang.pick("撤销", "Undo"), Some(sel!(undo:)), "z", false),
                (lang.pick("剪切", "Cut"), Some(sel!(cut:)), "x", false),
                (lang.pick("拷贝", "Copy"), Some(sel!(copy:)), "c", false),
                (lang.pick("粘贴", "Paste"), Some(sel!(paste:)), "v", false),
                (
                    lang.pick("全选", "Select All"),
                    Some(sel!(selectAll:)),
                    "a",
                    false,
                ),
            ],
        );

        make_sub(
            lang.pick("显示", "View"),
            vec![
                (
                    lang.pick("切换预览检查器", "Toggle Inspector"),
                    Some(sel!(siftoToggleInspector:)),
                    "i",
                    true,
                ),
                (
                    lang.pick("显示或隐藏隐藏文件", "Toggle Hidden Files"),
                    Some(sel!(siftoToggleHidden:)),
                    ".",
                    true,
                ),
            ],
        );

        NSApplication::sharedApplication(mtm).setMainMenu(Some(&main_menu));
    }
}
