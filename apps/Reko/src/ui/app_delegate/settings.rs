use super::*;
pub(super) fn apply_theme_and_lang_live(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let settings = st.settings.borrow().clone();
    let lang = Lang::resolve(settings.language);
    updater_ui::set_english(lang == Lang::En);
    if let Some(ref panel) = *st.panel.borrow() {
        panel.set_theme(settings.theme);
        if let Some(ref hv) = *st.history_view.borrow() {
            hv.apply_size_and_layout(
                panel.frame().size,
                settings.layout_mode,
                lang,
                settings.theme,
                mtm,
            );
        }
    }
    reload_panel_data(st, mtm);
    refresh_settings_if_open(st, mtm);
    let stack = st.paste_stack.borrow();
    if stack.active
        && let Some(ref bar) = *st.stack_bar.borrow()
    {
        bar.update(true, stack.len(), stack.order, lang, settings.theme, mtm);
    }
    if let Some(ref cb) = *st.sync_menu_cb.borrow() {
        cb(mtm);
    }
}

// ---------------------------------------------------------------------------
// Settings Window & Native Dialog Helpers
// ---------------------------------------------------------------------------

fn build_settings_snapshot(st: &AppState) -> Result<SettingsSnapshot, String> {
    Ok(SettingsSnapshot {
        settings: st.settings.borrow().clone(),
        pinboards: st.db.list_pinboards()?,
        db_stats: st.db.db_stats()?,
        backing_up: st.backup.borrow().is_some(),
        ocr_stats: st.db.ocr_stats()?,
        disk_bytes: st.blobs.total_disk_bytes(),
    })
}

pub(super) fn refresh_settings_if_open(st: &AppState, mtm: MainThreadMarker) {
    let controller = st.settings_ctrl.borrow().clone();
    if let Some(ctrl) = controller
        && ctrl.is_visible()
    {
        match build_settings_snapshot(st) {
            Ok(snap) => ctrl.refresh(snap, mtm),
            Err(error) => show_hud(st, &error, mtm),
        }
    }
}

pub(super) fn open_settings_window(
    st: &Rc<AppState>,
    tab: Option<SettingsTab>,
    mtm: MainThreadMarker,
) {
    let snap = match build_settings_snapshot(st) {
        Ok(snap) => snap,
        Err(error) => {
            show_hud(st, &error, mtm);
            return;
        }
    };
    let existing = st.settings_ctrl.borrow().clone();
    let tab = tab.or_else(|| existing.is_none().then(|| st.settings_tab.get()));
    let ctrl = existing.unwrap_or_else(|| {
        let weak = Rc::downgrade(st);
        let ctrl = SettingsWindowController::new(
            snap.clone(),
            Rc::new(move |ev| {
                let Some(state) = weak.upgrade() else { return };
                let Some(m) = MainThreadMarker::new() else {
                    return;
                };
                handle_settings_event(&state, ev, m);
            }),
            mtm,
        );
        *st.settings_ctrl.borrow_mut() = Some(ctrl.clone());
        ctrl
    });
    ctrl.show(tab, snap, mtm);
}

fn handle_settings_event(st: &Rc<AppState>, ev: SettingsEvent, mtm: MainThreadMarker) {
    match ev {
        SettingsEvent::Closed(tab) => {
            st.settings_tab.set(tab);
            st.settings_ctrl.take();
            mistkit::memory::release_unused_pages();
        }
        SettingsEvent::SettingsUpdated(new_settings) => {
            apply_updated_settings(st, new_settings, mtm);
        }
        SettingsEvent::SetHotkeysSuspended(suspended) => {
            let result = st.hotkeys.borrow_mut().as_mut().map(|hk| {
                if suspended {
                    hk.suspend();
                    Ok(())
                } else {
                    hk.resume()
                }
            });
            if let Some(result) = result {
                report_hotkey_result(st, result, mtm);
            }
            if let Some(cb) = st.sync_menu_cb.borrow().as_ref() {
                cb(mtm);
            }
        }
        SettingsEvent::ClearUnpinnedHistory => {
            confirm_and_clear_history(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::PromptCreatePinboard => {
            prompt_and_create_pinboard(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::DeletePinboard(id) => {
            if let Err(error) = st.db.delete_pinboard(id) {
                show_hud(st, &error, mtm);
                return;
            }
            if st.active_filter.get() == FilterTab::Pinboard(id) {
                st.active_filter.set(FilterTab::All);
            }
            reload_panel_data(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::PickIgnoredApp => {
            let Some(controller) = st.settings_ctrl.borrow().clone() else {
                return;
            };
            let weak = Rc::downgrade(st);
            begin_pick_app_bundle_id(
                controller.window(),
                current_lang(st),
                mtm,
                Rc::new(move |bundle_id| {
                    let Some(state) = weak.upgrade() else {
                        return;
                    };
                    let Some(mtm) = MainThreadMarker::new() else {
                        return;
                    };
                    let Some(bid) = bundle_id else {
                        return;
                    };
                    let mut settings = state.settings.borrow().clone();
                    if !settings
                        .ignored_bundle_ids
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(&bid))
                    {
                        settings.ignored_bundle_ids.push(bid);
                        apply_updated_settings(&state, settings, mtm);
                    }
                    refresh_settings_if_open(&state, mtm);
                }),
            );
        }
        SettingsEvent::RemoveIgnoredApp(bid) => {
            let mut s = st.settings.borrow().clone();
            s.ignored_bundle_ids
                .retain(|b| !b.eq_ignore_ascii_case(&bid));
            apply_updated_settings(st, s, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::TriggerOcrRescan => {
            if let Err(error) = st.db.queue_unindexed_images_for_ocr() {
                show_hud(st, &error, mtm);
                return;
            }
            st.ocr_worker.rescan_once();
            show_hud(
                st,
                current_lang(st).t(
                    "已开始后台补扫未索引图片",
                    "Queued unindexed images for OCR",
                ),
                mtm,
            );
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::ExportBackup { encrypted } => {
            run_export_backup_flow(st, encrypted, mtm);
        }
        SettingsEvent::CancelBackup => {
            if let Some(task) = st.backup.borrow().as_ref() {
                task.store(true, Ordering::Relaxed);
            }
        }
        SettingsEvent::ImportBackup => {
            run_import_backup_flow(st, mtm);
            reload_panel_data(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
        SettingsEvent::RefreshAll => {
            reload_panel_data(st, mtm);
            refresh_settings_if_open(st, mtm);
        }
    }
}

pub(super) fn apply_updated_settings(
    st: &Rc<AppState>,
    new_settings: AppSettings,
    mtm: MainThreadMarker,
) -> bool {
    let old = st.settings.borrow().clone();
    let hotkeys_changed = (old.summon_hotkey, old.stack_hotkey)
        != (new_settings.summon_hotkey, new_settings.stack_hotkey);
    let login_changed = old.launch_at_login != new_settings.launch_at_login;
    let bind = |settings: &AppSettings| {
        st.hotkeys
            .borrow_mut()
            .as_mut()
            .ok_or_else(|| "Carbon hotkeys unavailable".to_owned())?
            .rebind(settings.summon_hotkey, settings.stack_hotkey)
    };
    let commit = || -> Result<(), String> {
        if hotkeys_changed {
            bind(&new_settings)?;
        }
        if login_changed
            && let Err(e) = autostart::set_autostart_enabled(new_settings.launch_at_login)
        {
            let mut detail = e.to_string();
            if hotkeys_changed && let Err(rollback) = bind(&old) {
                detail.push_str(&format!(" · {rollback}"));
            }
            return Err(detail);
        }
        if let Err(e) = new_settings.save_to_path(&st.settings_path) {
            let mut errors = vec![e.to_string()];
            if login_changed && let Err(e) = autostart::set_autostart_enabled(old.launch_at_login) {
                errors.push(e.to_string());
            }
            if hotkeys_changed && let Err(e) = bind(&old) {
                errors.push(e);
            }
            return Err(errors.join(" · "));
        }
        Ok(())
    };
    if let Err(error) = commit() {
        if let Some(cb) = st.sync_menu_cb.borrow().as_ref() {
            cb(mtm);
        }
        refresh_settings_if_open(st, mtm);
        let lang = current_lang(st);
        updater_ui::show_info_alert(
            lang.t("设置修改失败", "Couldn’t apply settings"),
            &error,
            mtm,
        );
        return false;
    }
    if old.ignored_bundle_ids != new_settings.ignored_bundle_ids
        || old.ignore_password_managers != new_settings.ignore_password_managers
    {
        let cc = current_change_count();
        st.capture_boundary.workspace_changed(cc);
        st.last_change_count.set(cc);
    }
    *st.settings.borrow_mut() = new_settings.clone();
    if old.ocr_enabled != new_settings.ocr_enabled {
        st.ocr_worker.set_enabled(new_settings.ocr_enabled);
    }
    if old.stack_order != new_settings.stack_order {
        st.paste_stack.borrow_mut().order = new_settings.stack_order;
    }
    if (old.max_items, old.max_image_disk_mb, old.expire_days)
        != (
            new_settings.max_items,
            new_settings.max_image_disk_mb,
            new_settings.expire_days,
        )
        && let Err(error) = enforce_retention(&st.db, &st.blobs, &new_settings)
    {
        show_hud(st, &error, mtm);
    }
    if (old.layout_mode, old.popup_position)
        != (new_settings.layout_mode, new_settings.popup_position)
        && let Some(panel) = st.panel.borrow().as_ref()
    {
        panel.setFrame_display(
            compute_panel_frame(new_settings.layout_mode, new_settings.popup_position, mtm),
            true,
        );
    }
    apply_theme_and_lang_live(st, mtm);
    true
}
