use super::*;
pub(super) fn run_export_backup_flow(st: &Rc<AppState>, encrypted: bool, mtm: MainThreadMarker) {
    let password = if encrypted {
        let pwd = prompt_single_line_input(
            current_lang(st).t("设置加密备份密码", "Set Backup Password"),
            current_lang(st).t(
                "请记住此密码，恢复备份时需要输入完全一致的密码：",
                "Enter a password. You will need it to restore this backup.",
            ),
            "",
            true,
            current_lang(st),
            mtm,
        );
        let Some(p) = pwd else { return };
        if p.trim().is_empty() {
            updater_ui::show_info_alert(
                current_lang(st).t("需要备份密码", "Backup password required"),
                current_lang(st).t(
                    "请输入非空密码，然后重新导出。",
                    "Enter a non-empty password to export an encrypted backup.",
                ),
                mtm,
            );
            return;
        }
        Some(p)
    } else {
        None
    };

    activate_reko_app(mtm);
    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&NSString::from_str(
        current_lang(st).t("导出 Reko 剪贴板备份", "Export Reko Backup"),
    )));
    let default_name = if encrypted {
        "reko-backup.rekobak"
    } else {
        "reko-backup.json"
    };
    panel.setNameFieldStringValue(&NSString::from_str(default_name));
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(url) = panel.URL() else { return };
    let Some(path_ns) = url.path() else { return };
    let dest = PathBuf::from(path_ns.to_string());

    start_backup(
        st,
        mtm,
        move |db, store, cancel| export_backup(db, store, &dest, password.as_deref(), cancel),
        false,
    );
}

pub(super) fn run_import_backup_flow(st: &Rc<AppState>, mtm: MainThreadMarker) {
    activate_reko_app(mtm);
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(
        current_lang(st).t("导入 Reko 备份文件", "Import Reko Backup"),
    )));
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(url) = panel.URL() else { return };
    let Some(path_ns) = url.path() else { return };
    let src = PathBuf::from(path_ns.to_string());

    if st.backup.borrow().is_some() {
        return;
    }
    let db = Arc::clone(&st.db);
    let store = st.blobs.clone();
    let state = Rc::clone(st);
    mistkit::app::background(
        mtm,
        move || {
            let result = is_encrypted_history_backup(&db, &store, &src);
            (src, result)
        },
        move |(src, needs_pwd), mtm| {
            let st = &state;
            let needs_pwd = match needs_pwd {
                Ok(v) => v,
                Err(e) => {
                    show_backup_import_error(st, &e, mtm);
                    return;
                }
            };
            let password = if needs_pwd {
                let Some(p) = prompt_single_line_input(
                    current_lang(st).t("输入备份密码", "Enter Backup Password"),
                    current_lang(st).t(
                        "检测到此备份文件已加密，请输入导出时设置的密码：",
                        "Enter the password used to encrypt the backup.",
                    ),
                    "",
                    true,
                    current_lang(st),
                    mtm,
                ) else {
                    return;
                };
                Some(p)
            } else {
                None
            };

            start_backup(
                st,
                mtm,
                move |db, store, cancel| {
                    import_backup(db, store, &src, password.as_deref(), cancel)
                },
                true,
            );
        },
    );
}

fn start_backup(
    st: &Rc<AppState>,
    mtm: MainThreadMarker,
    work: impl FnOnce(
        &HistoryDb,
        &BlobStore,
        &AtomicBool,
    ) -> Result<crate::core::backup::BackupSummary, String>
    + Send
    + 'static,
    importing: bool,
) {
    if st.backup.borrow().is_some() {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    st.backup.replace(Some(Arc::clone(&cancel)));
    if let Some(ctrl) = st.settings_ctrl.borrow().as_ref() {
        ctrl.set_backup_active(true, mtm);
    }
    let db = Arc::clone(&st.db);
    let store = st.blobs.clone();
    let state = Rc::clone(st);
    mistkit::app::background(
        mtm,
        move || work(&db, &store, &cancel),
        move |res, mtm| {
            let st = &state;
            let cancelled = st.backup.take().is_some_and(|c| c.load(Ordering::Relaxed));
            if let Some(ctrl) = st.settings_ctrl.borrow().as_ref() {
                ctrl.set_backup_active(false, mtm);
            }
            let lang = current_lang(st);
            match res {
                Ok(summary) => {
                    if importing {
                        if st.settings.borrow().ocr_enabled {
                            st.ocr_worker.nudge();
                        }
                        if st.panel_visible.get() {
                            reload_panel_data(st, mtm);
                        }
                        refresh_settings_if_open(st, mtm);
                    }
                    let verb = if importing {
                        lang.t("已导入", "Imported")
                    } else {
                        lang.t("已导出", "Exported")
                    };
                    let (n, b, a) = (
                        summary.items_count,
                        summary.pinboards_count,
                        summary.blobs_count,
                    );
                    let text = match lang {
                        Lang::Zh => format!("{verb} {n} 条记录、{b} 个分组、{a} 个附件"),
                        Lang::En => format!("{verb} {n} items, {b} pinboards and {a} attachments"),
                    };
                    show_hud(st, &text, mtm)
                }
                Err(_) if cancelled => show_hud(st, lang.t("操作已取消", "Cancelled"), mtm),
                Err(error) if importing => show_backup_import_error(st, &error, mtm),
                Err(error) => updater_ui::show_info_alert(
                    lang.t("导出备份失败", "Backup export failed"),
                    &error,
                    mtm,
                ),
            }
        },
    );
}

fn show_backup_import_error(st: &AppState, error: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(
        current_lang(st).t("导入备份失败", "Backup import failed"),
    ));
    alert.setInformativeText(&NSString::from_str(error));
    let _ = alert.runModal();
}
