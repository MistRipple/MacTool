use super::*;

impl PanoAppDelegate {
    pub(super) fn import_legacy_layout_interactive(&self, mtm: MainThreadMarker) {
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

    pub(super) fn confirm_and_reset_layout(&self, mtm: MainThreadMarker) {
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

    pub(super) fn export_layout_dialog(&self, mtm: MainThreadMarker) {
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

    pub(super) fn import_layout_dialog(&self, mtm: MainThreadMarker) {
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
}
