use super::*;

impl PanoAppDelegate {
    pub(super) fn open_settings(&self, mtm: MainThreadMarker) {
        // Keep Pano Launchpad visible behind the floating Settings popup for live real-time preview!
        if self.ivars().settings_ctrl.borrow().is_none() {
            let initial = self.ivars().settings.borrow().clone();
            let delegate_ref: Retained<PanoAppDelegate> = self.retain();
            let ctrl = SettingsWindowController::new(
                initial,
                move |ev| {
                    let mtm = MainThreadMarker::from(&*delegate_ref);
                    delegate_ref.handle_settings_event(ev, mtm);
                },
                mtm,
            );
            *self.ivars().settings_ctrl.borrow_mut() = Some(ctrl);
        }

        let current = self.ivars().settings.borrow().clone();
        let hidden_count = self
            .ivars()
            .launchpad_view
            .borrow()
            .as_ref()
            .map(|v| v.snapshot_layout().hidden_apps.len())
            .unwrap_or(0);

        let can_undo = self.ivars().pre_optimize_layout.borrow().is_some();
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.show(&current, hidden_count, can_undo, mtm);
            ctrl.set_loading_background(self.ivars().loading_background.get());
        }
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_settings_open(true);
        }
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    pub(super) fn close_settings(&self) {
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_settings_open(false);
        }
        if let Some(ref win) = *self.ivars().window.borrow() {
            win.makeKeyAndOrderFront(None);
        }
    }

    pub(super) fn handle_settings_event(&self, ev: SettingsEvent, mtm: MainThreadMarker) {
        match ev {
            SettingsEvent::SettingsChanged(next) => self.apply_settings(next, mtm),
            SettingsEvent::IconScaleChanged(percent) => {
                let state = self.ivars();
                state.settings.borrow_mut().icon_scale = percent;
                if let Some(view) = state.launchpad_view.borrow().as_ref() {
                    view.update_settings_only(state.settings.borrow().clone());
                }
                self.schedule_settings_save();
            }
            SettingsEvent::BlurChanged(strength) => self.preview_blur(strength),
            SettingsEvent::ChooseBackgroundImage => self.choose_background_image(mtm),
            SettingsEvent::UseBackground(mode) => self.use_background(mode, mtm),
            SettingsEvent::RestoreHiddenApps => {
                if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
                    let mut layout = view.snapshot_layout();
                    let hidden: Vec<String> = layout.hidden_apps.drain(..).collect();
                    let per_page = self.ivars().settings.borrow().per_page();
                    for path in hidden {
                        layout.unhide_app(&path, per_page);
                    }
                    self.save_layout(&layout);
                    let apps = Rc::clone(&self.ivars().apps.borrow());
                    let settings = self.ivars().settings.borrow().clone();
                    view.set_data(&*apps, layout, settings);
                    if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
                        ctrl.update_hidden_count(0);
                    }
                }
            }
            SettingsEvent::OptimizeLayout => self.optimize_layout_interactive(mtm),
            SettingsEvent::UndoOptimizeLayout => self.undo_optimize_layout(mtm),
            SettingsEvent::ImportLegacyLayout => self.import_legacy_layout_interactive(mtm),
            SettingsEvent::ExportLayout => self.export_layout_dialog(mtm),
            SettingsEvent::ImportLayout => self.import_layout_dialog(mtm),
            SettingsEvent::ResetLayout => self.confirm_and_reset_layout(mtm),
            SettingsEvent::CheckForUpdates => updater_ui::start_update_check(true),
            SettingsEvent::AutoCheckUpdatesChanged(enabled) => {
                self.set_auto_check_updates(enabled);
            }
            SettingsEvent::RequestClose => {
                if !self.ivars().modal_open.get() {
                    self.close_settings();
                }
            }
        }
    }

    pub(super) fn schedule_settings_save(&self) {
        if let Some(timer) = self.ivars().settings_save_timer.take() {
            timer.invalidate();
        }
        let owner = objc2::rc::Weak::new(self);
        let save = RcBlock::new(move |_: NonNull<NSTimer>| {
            if let Some(owner) = owner.load() {
                owner.persist_settings(MainThreadMarker::from(&*owner));
            }
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.2, false, &save) };
        self.ivars().settings_save_timer.replace(Some(timer));
    }

    pub(super) fn persist_settings(&self, mtm: MainThreadMarker) {
        if let Some(timer) = self.ivars().settings_save_timer.take() {
            timer.invalidate();
            if let Some(view) = self.ivars().launchpad_view.borrow().as_ref() {
                view.finish_icon_scale_preview();
            }
        }
        if self.ivars().saving_settings.replace(true) {
            return;
        }
        let owner = self.retain();
        let snapshot = self.ivars().settings.borrow().clone();
        mistkit::app::background(
            mtm,
            move || {
                let result = storage::save_settings(&snapshot);
                (snapshot, result)
            },
            move |(snapshot, result), mtm| {
                let state = owner.ivars();
                state.saving_settings.set(false);
                if state.settings_save_timer.borrow().is_some() {
                    owner.finish_pending_quit(mtm);
                    return;
                }
                if snapshot != *state.settings.borrow() {
                    owner.persist_settings(mtm);
                } else if let Err(error) = result {
                    owner.settings_warning(
                        i18n::t("无法保存偏好设置", "Could Not Save Settings"),
                        &error.to_string(),
                        mtm,
                    );
                }
                owner.finish_pending_quit(mtm);
            },
        );
    }

    pub(super) fn finish_pending_quit(&self, mtm: MainThreadMarker) {
        let state = self.ivars();
        if !state.saving_settings.get()
            && !state.loading_background.get()
            && state.quit_pending.replace(false)
        {
            NSApplication::sharedApplication(mtm).replyToApplicationShouldTerminate(true);
        }
    }

    pub(super) fn settings_warning(&self, title: &str, detail: &str, mtm: MainThreadMarker) {
        let state = self.ivars();
        if state.is_launchpad_open.get() && !state.modal_open.get() && !state.quit_pending.get() {
            self.show_info_sheet(NSAlertStyle::Warning, title, detail, mtm);
        } else {
            eprintln!("Pano: {title}: {detail}");
        }
    }

    pub(super) fn set_auto_check_updates(&self, enabled: bool) {
        self.ivars().auto_check_updates.set(enabled);
        updater_ui::save_auto_check_pref(enabled);
        if let Some(ref item) = *self.ivars().auto_update_pref_item.borrow() {
            item.setState(if enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_auto_check_updates(enabled);
        }
    }

    pub(super) fn allows_terminate_without_windows(&self) -> bool {
        false
    }

    /// Ensures a visible Pano host window exists for an updater Sheet (if Pano is hidden in
    /// `--background` when a daily update arrives, opens Launchpad first so the Sheet is visible).
    pub(super) fn prepare_update_sheet_host(
        &self,
        mtm: MainThreadMarker,
    ) -> Option<Retained<NSWindow>> {
        if !self.ivars().is_launchpad_open.get() {
            self.show_launchpad(mtm);
        }
        self.sheet_host_window()
    }

    /// Returns the topmost visible Pano window to host native sheets (`Settings` at level 28
    /// if open, otherwise `PanoWindow` at level 19). Sheets ALWAYS render strictly above their
    /// host window — unlike `runModal()` which AppKit resets down to level 8 behind Pano!
    pub(super) fn sheet_host_window(&self) -> Option<Retained<NSWindow>> {
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow()
            && ctrl.is_visible()
            && let Some(w) = ctrl.window()
        {
            return Some(w);
        }
        self.ivars()
            .window
            .borrow()
            .as_ref()
            .map(|w| Retained::into_super(w.clone()))
    }

    pub(super) fn show_info_sheet(
        &self,
        style: NSAlertStyle,
        title: &str,
        body: &str,
        mtm: MainThreadMarker,
    ) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        self.ivars().modal_open.set(true);
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(style);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(body));
        alert.addButtonWithTitle(&NSString::from_str(i18n::t("好", "OK")));

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let alert_win = alert.window();
        alert_win.setAppearance(crate::ui::system_ns_appearance().as_deref());
        let block = RcBlock::new(move |_resp: NSModalResponse| {
            alert_win.orderOut(None);
            delegate_ref.ivars().modal_open.set(false);
        });
        alert.beginSheetModalForWindow_completionHandler(&host, Some(&block));
    }
}
