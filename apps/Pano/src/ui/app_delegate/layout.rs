use super::*;

impl PanoAppDelegate {
    pub(super) fn sync_undo_optimize_ui(&self) {
        let can_undo = self.ivars().pre_optimize_layout.borrow().is_some();
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_can_undo_optimize(can_undo);
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_undo_optimize(can_undo);
        }
    }

    pub(super) fn optimize_layout_interactive(&self, mtm: MainThreadMarker) {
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

    pub(super) fn undo_optimize_layout(&self, mtm: MainThreadMarker) {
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
}
