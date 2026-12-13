use super::*;

impl PanoAppDelegate {
    pub(super) fn confirm_uninstall_app(&self, path: String, mtm: MainThreadMarker) {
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
        mistkit::app::background(
            mtm,
            move || uninstall::scan_app_uninstall(&candidate, fallback_bid.as_deref()),
            move |plan, mtm| {
                owner.ivars().modal_open.set(false);
                owner.present_uninstall_plan(path, name, plan, mtm);
            },
        );
    }
    pub(super) fn present_uninstall_plan(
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
            mistkit::app::background(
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
}
