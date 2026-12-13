use super::*;

impl PanoLaunchpadView {
    pub(super) fn context_folder_id(&self) -> Option<String> {
        match &self.ivars().state.borrow().context_subject {
            Some(ContextSubject::Folder { folder_id }) => Some(folder_id.clone()),
            _ => None,
        }
    }

    pub(super) fn build_context_menu(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
        if self.ivars().state.borrow().settings_open {
            self.emit(LaunchpadAction::CloseSettings);
            return None;
        }
        if self.ivars().state.borrow().editing_folder_title {
            self.commit_folder_title_edit();
            return None;
        }
        let mtm = MainThreadMarker::from(self);
        let pt = self.convertPoint_fromView(event.locationInWindow(), None);
        let hit = self.hit_test(pt);

        let (subject, settings) = {
            let st = self.ivars().state.borrow();
            let subj = match hit {
                HitTarget::GridCell { page, index } => st
                    .layout
                    .pages
                    .get(page)
                    .and_then(|p| p.get(index))
                    .map(|item| match item {
                        GridItem::App { path } => ContextSubject::App {
                            path: path.clone(),
                            in_folder: None,
                        },
                        GridItem::Folder(f) => ContextSubject::Folder {
                            folder_id: f.id.clone(),
                        },
                    })
                    .unwrap_or(ContextSubject::Background),
                HitTarget::SearchResult(idx) => st
                    .search_results
                    .get(idx)
                    .map(|path| ContextSubject::App {
                        path: path.clone(),
                        in_folder: None,
                    })
                    .unwrap_or(ContextSubject::Background),
                HitTarget::FolderApp(idx) => st
                    .open_folder_id
                    .as_ref()
                    .and_then(|fid| {
                        st.layout
                            .find_folder(fid)
                            .and_then(|f| f.apps.get(idx))
                            .map(|path| ContextSubject::App {
                                path: path.clone(),
                                in_folder: Some(fid.clone()),
                            })
                    })
                    .unwrap_or(ContextSubject::Background),
                _ => ContextSubject::Background,
            };
            (subj, st.settings.clone())
        };

        self.ivars().state.borrow_mut().context_subject = Some(subject.clone());

        let lang = settings.language.resolve();
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Pano"));
        match subject {
            ContextSubject::App { in_folder, .. } => {
                self.add_menu_item(
                    &menu,
                    lang.pick("打开", "Open"),
                    sel!(ctxOpenApp:),
                    0,
                    false,
                    mtm,
                );
                self.add_menu_item(
                    &menu,
                    lang.pick("在访达中显示", "Show in Finder"),
                    sel!(ctxRevealApp:),
                    0,
                    false,
                    mtm,
                );
                if in_folder.is_some() {
                    self.add_menu_item(
                        &menu,
                        lang.pick("移出文件夹", "Remove from Folder"),
                        sel!(ctxRemoveFromFolder:),
                        0,
                        false,
                        mtm,
                    );
                }
                self.add_menu_item(
                    &menu,
                    lang.pick("隐藏此应用", "Hide App"),
                    sel!(ctxHideApp:),
                    0,
                    false,
                    mtm,
                );
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(
                    &menu,
                    lang.pick("移到废纸篓…", "Move to Trash…"),
                    sel!(ctxTrashApp:),
                    0,
                    false,
                    mtm,
                );
            }
            ContextSubject::Folder { .. } => {
                self.add_menu_item(
                    &menu,
                    lang.pick("打开文件夹", "Open Folder"),
                    sel!(ctxOpenFolder:),
                    0,
                    false,
                    mtm,
                );
                self.add_menu_item(
                    &menu,
                    lang.pick("重命名文件夹", "Rename Folder"),
                    sel!(ctxRenameFolder:),
                    0,
                    false,
                    mtm,
                );
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(
                    &menu,
                    lang.pick("解散文件夹", "Dissolve Folder"),
                    sel!(ctxDissolveFolder:),
                    0,
                    false,
                    mtm,
                );
            }
            ContextSubject::Background => {
                let can_undo = self.ivars().state.borrow().can_undo_optimize;
                self.add_menu_item(
                    &menu,
                    lang.pick("刷新应用列表", "Refresh Apps"),
                    sel!(ctxRefreshApps:),
                    0,
                    false,
                    mtm,
                );
                self.add_menu_item(
                    &menu,
                    lang.pick("一键优化排版…", "Smart Organize…"),
                    sel!(ctxOptimizeLayout:),
                    0,
                    false,
                    mtm,
                );
                if can_undo {
                    self.add_menu_item(
                        &menu,
                        lang.pick("撤销上次整理", "Undo Last Organize"),
                        sel!(ctxUndoOptimize:),
                        0,
                        false,
                        mtm,
                    );
                }
                menu.addItem(&NSMenuItem::separatorItem(mtm));

                let grid_title = lang.pick("网格布局", "Grid Layout");
                let grid_item =
                    self.add_menu_item(&menu, grid_title, sel!(ctxNoop:), 0, false, mtm);
                let grid_sub =
                    NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(grid_title));
                self.add_menu_item(
                    &grid_sub,
                    lang.pick("6 × 4（大图标）", "6 × 4 (Large Icons)"),
                    sel!(ctxGridPreset:),
                    0,
                    settings.cols == 6 && settings.rows == 4,
                    mtm,
                );
                self.add_menu_item(
                    &grid_sub,
                    lang.pick("7 × 5（经典默认）", "7 × 5 (Classic Default)"),
                    sel!(ctxGridPreset:),
                    1,
                    settings.cols == 7 && settings.rows == 5,
                    mtm,
                );
                self.add_menu_item(
                    &grid_sub,
                    lang.pick("8 × 5（宽屏推荐）", "8 × 5 (Widescreen)"),
                    sel!(ctxGridPreset:),
                    2,
                    settings.cols == 8 && settings.rows == 5,
                    mtm,
                );
                self.add_menu_item(
                    &grid_sub,
                    lang.pick("8 × 6（高密度）", "8 × 6 (Compact)"),
                    sel!(ctxGridPreset:),
                    3,
                    settings.cols == 8 && settings.rows == 6,
                    mtm,
                );
                grid_item.setSubmenu(Some(&grid_sub));

                let corner_title = lang.pick("屏幕触发角", "Hot Corner");
                let corner_item =
                    self.add_menu_item(&menu, corner_title, sel!(ctxNoop:), 0, false, mtm);
                let corner_sub =
                    NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(corner_title));
                self.add_menu_item(
                    &corner_sub,
                    lang.pick("关闭", "Off"),
                    sel!(ctxHotCorner:),
                    0,
                    settings.hot_corner == HotCorner::None,
                    mtm,
                );
                self.add_menu_item(
                    &corner_sub,
                    lang.pick("左上角", "Top Left"),
                    sel!(ctxHotCorner:),
                    1,
                    settings.hot_corner == HotCorner::TopLeft,
                    mtm,
                );
                self.add_menu_item(
                    &corner_sub,
                    lang.pick("右上角", "Top Right"),
                    sel!(ctxHotCorner:),
                    2,
                    settings.hot_corner == HotCorner::TopRight,
                    mtm,
                );
                self.add_menu_item(
                    &corner_sub,
                    lang.pick("左下角", "Bottom Left"),
                    sel!(ctxHotCorner:),
                    3,
                    settings.hot_corner == HotCorner::BottomLeft,
                    mtm,
                );
                self.add_menu_item(
                    &corner_sub,
                    lang.pick("右下角", "Bottom Right"),
                    sel!(ctxHotCorner:),
                    4,
                    settings.hot_corner == HotCorner::BottomRight,
                    mtm,
                );
                corner_item.setSubmenu(Some(&corner_sub));

                let lang_title = lang.pick("界面语言", "Language");
                let lang_item =
                    self.add_menu_item(&menu, lang_title, sel!(ctxNoop:), 0, false, mtm);
                let lang_sub =
                    NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(lang_title));
                self.add_menu_item(
                    &lang_sub,
                    lang.pick("跟随系统（自动）", "Auto (Follow System)"),
                    sel!(ctxLanguage:),
                    0,
                    settings.language == AppLanguage::Auto,
                    mtm,
                );
                self.add_menu_item(
                    &lang_sub,
                    "简体中文",
                    sel!(ctxLanguage:),
                    1,
                    settings.language == AppLanguage::Zh,
                    mtm,
                );
                self.add_menu_item(
                    &lang_sub,
                    "English",
                    sel!(ctxLanguage:),
                    2,
                    settings.language == AppLanguage::En,
                    mtm,
                );
                lang_item.setSubmenu(Some(&lang_sub));

                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(
                    &menu,
                    lang.pick("偏好设置…", "Settings…"),
                    sel!(ctxOpenSettings:),
                    0,
                    false,
                    mtm,
                );
                self.add_menu_item(
                    &menu,
                    lang.pick("导入原版启动台布局", "Import Classic Launchpad Layout"),
                    sel!(ctxImportLegacy:),
                    0,
                    false,
                    mtm,
                );
                self.add_menu_item(
                    &menu,
                    lang.pick("恢复默认布局", "Reset to Default Layout"),
                    sel!(ctxResetLayout:),
                    0,
                    false,
                    mtm,
                );
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(
                    &menu,
                    lang.pick("检查更新…", "Check for Updates…"),
                    sel!(ctxCheckForUpdates:),
                    0,
                    false,
                    mtm,
                );
                let auto_check_on = crate::ui::updater_ui::load_auto_check_pref();
                self.add_menu_item(
                    &menu,
                    lang.pick(
                        "自动检查更新（每天）",
                        "Check for Updates Automatically (Daily)",
                    ),
                    sel!(ctxToggleAutoCheckUpdates:),
                    0,
                    auto_check_on,
                    mtm,
                );
                let ver = crate::ui::updater_ui::app_short_version();
                let about_title = match lang {
                    Lang::Zh => format!("关于 Pano (v{ver})…"),
                    Lang::En => format!("About Pano (v{ver})…"),
                };
                self.add_menu_item(&menu, &about_title, sel!(ctxAboutPano:), 0, false, mtm);
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(
                    &menu,
                    lang.pick("退出 Pano", "Quit Pano"),
                    sel!(ctxQuit:),
                    0,
                    false,
                    mtm,
                );
            }
        }

        Some(menu)
    }

    pub(super) fn add_menu_item(
        &self,
        menu: &NSMenu,
        title: &str,
        action: Sel,
        tag: isize,
        checked: bool,
        mtm: MainThreadMarker,
    ) -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            )
        };
        unsafe {
            item.setTarget(Some(self));
        }
        item.setTag(tag);
        if checked {
            item.setState(objc2_app_kit::NSControlStateValueOn);
        }
        menu.addItem(&item);
        item
    }
}
