use super::*;

impl PanoAppDelegate {
    pub(super) fn start_app_dir_watcher(&self) {
        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        APP_DIRS_CHANGED_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |mtm| {
                delegate_ref.sync_installed_apps_if_changed(mtm);
            }));
        });

        let dirs = scanner::watched_app_dirs();
        self.spawn_app_dir_watcher(dirs);
    }

    pub(super) fn spawn_app_dir_watcher(&self, dirs: Vec<PathBuf>) {
        if let Some(old) = self.ivars().app_watcher.borrow_mut().take() {
            old.stop();
        }
        *self.ivars().watched_dirs.borrow_mut() = dirs.clone();
        let watcher = AppDirWatcher::start(dirs, move || {
            let block = RcBlock::new(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    APP_DIRS_CHANGED_HOOK.with(|slot| {
                        if let Some(ref hook) = *slot.borrow() {
                            hook(mtm);
                        }
                    });
                }
            });
            let queue = NSOperationQueue::mainQueue();
            unsafe {
                queue.addOperationWithBlock(&block);
            }
        });
        *self.ivars().app_watcher.borrow_mut() = watcher;
    }

    /// Re-attaches the kernel `kqueue` watcher if the set of watched app roots/subdirectories
    /// changed (e.g., `~/Applications` or a new vendor subfolder under `/Applications` was created
    /// after Pano launched).
    pub(super) fn refresh_app_dir_watcher_if_needed(&self) {
        if self.ivars().app_watcher.borrow().is_none() {
            return;
        }
        let dirs = scanner::watched_app_dirs();
        if *self.ivars().watched_dirs.borrow() != dirs {
            self.spawn_app_dir_watcher(dirs);
        }
    }

    pub(super) fn cancel_incomplete_retry_timer(&self) {
        if let Some(t) = self.ivars().incomplete_retry_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    /// Schedules a bounded one-shot retry (up to 6 × 1.5s = 9s) when a `.app` bundle is mid-copy
    /// (lacking `Info.plist`) or an App Store `.appdownload` is in progress. Automatically stops
    /// as soon as all bundles settle, keeping idle CPU at 0.0%.
    pub(super) fn schedule_incomplete_retry(&self) {
        const MAX_RETRIES: u8 = 6;
        if self.ivars().incomplete_retry_timer.borrow().is_some() {
            return;
        }
        let attempt = self.ivars().incomplete_retry_count.get();
        if attempt >= MAX_RETRIES {
            return;
        }
        self.ivars().incomplete_retry_count.set(attempt + 1);

        let delegate_ref: Retained<PanoAppDelegate> = self.retain();
        let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            *delegate_ref.ivars().incomplete_retry_timer.borrow_mut() = None;
            let mtm = MainThreadMarker::from(&*delegate_ref);
            delegate_ref.sync_installed_apps_if_changed(mtm);
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.5, false, &block) };
        let run_loop = NSRunLoop::mainRunLoop();
        unsafe {
            run_loop.addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
        *self.ivars().incomplete_retry_timer.borrow_mut() = Some(timer);
    }

    /// Fast (`< 0.5 ms` stat-only when unchanged) live installed-app sync:
    /// detects newly installed, reinstalled, renamed, or deleted apps across `/Applications`,
    /// `~/Applications`, and subfolders — including bundles whose `Info.plist` finishes writing
    /// after the initial `kqueue` debounce — and reconciles them into the layout cleanly.
    pub(super) fn sync_installed_apps_if_changed(&self, _mtm: MainThreadMarker) {
        if self.ivars().modal_open.get() {
            return;
        }
        if self.ivars().is_launchpad_open.get()
            && self
                .ivars()
                .launchpad_view
                .borrow()
                .as_ref()
                .is_some_and(|v| v.is_busy_interacting())
        {
            return;
        }

        let snap = scanner::app_dirs_snapshot();
        if snap.has_incomplete_bundles {
            self.schedule_incomplete_retry();
        } else {
            self.ivars().incomplete_retry_count.set(0);
            self.cancel_incomplete_retry_timer();
        }

        if snap.fingerprint == self.ivars().last_apps_fingerprint.get() {
            return;
        }
        self.ivars().last_apps_fingerprint.set(snap.fingerprint);
        self.refresh_app_dir_watcher_if_needed();

        let installed: Rc<[AppEntry]> = Rc::from(scanner::scan_installed_apps());
        let apps_unchanged = *installed == **self.ivars().apps.borrow();
        let layout_synced = self
            .current_layout()
            .is_some_and(|l| l.is_synced_with_installed(&installed));
        if apps_unchanged && layout_synced {
            return;
        }

        let settings = self.ivars().settings.borrow().clone();
        let per_page = settings.per_page();
        let mut layout = self
            .current_layout()
            .unwrap_or_else(|| LayoutData::build_default(&installed, per_page));

        layout.reconcile_with_installed(&installed, per_page);
        if layout.pages.is_empty() {
            layout.pages.push(Vec::new());
        }
        self.save_layout(&layout);
        let hidden_count = layout.hidden_apps.len();

        *self.ivars().apps.borrow_mut() = Rc::clone(&installed);
        *self.ivars().layout_cache.borrow_mut() = Some(layout.clone());
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_data(&*installed, layout, settings);
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_hidden_count(hidden_count);
        }
    }

    pub(super) fn current_layout(&self) -> Option<LayoutData> {
        self.ivars()
            .launchpad_view
            .borrow()
            .as_ref()
            .map(|view| view.snapshot_layout())
            .or_else(|| self.ivars().layout_cache.borrow().clone())
    }

    pub(super) fn save_layout(&self, layout: &LayoutData) {
        let store = &self.ivars().layout_store;
        if !store.is_protected()
            && let Err(err) = store.save(layout)
        {
            self.note_layout_error(err);
        }
    }

    pub(super) fn note_layout_error(&self, err: std::io::Error) {
        self.ivars()
            .pending_layout_error
            .replace(Some(err.to_string()));
        self.queue_layout_notice();
    }

    pub(super) fn replace_layout(
        &self,
        layout: &LayoutData,
        title: &str,
        body: &str,
        mtm: MainThreadMarker,
    ) -> bool {
        let lang = i18n::active_lang();
        match self.ivars().layout_store.replace(layout) {
            Ok(backup) => {
                self.ivars().pending_layout_error.take();
                let mut message = body.to_owned();
                if let Some(path) = backup {
                    if !message.is_empty() {
                        message.push_str("\n\n");
                    }
                    message.push_str(&match lang {
                        Lang::Zh => format!("原布局文件已备份至：\n{}", path.display()),
                        Lang::En => format!("Original layout backed up to:\n{}", path.display()),
                    });
                }
                if !message.is_empty() {
                    self.show_info_sheet(NSAlertStyle::Informational, title, &message, mtm);
                }
                true
            }
            Err(err) => {
                let reason = match lang {
                    Lang::Zh => format!(
                        "{err}\n\n自动保存已暂停。可在偏好设置中导出当前布局，或检查布局文件及目录后重新导入。"
                    ),
                    Lang::En => format!(
                        "{err}\n\nAuto-save is paused. You can export the current layout in Settings, or check the layout file/folder and import again."
                    ),
                };
                self.show_info_sheet(
                    NSAlertStyle::Warning,
                    lang.pick("无法保存布局", "Unable to Save Layout"),
                    &reason,
                    mtm,
                );
                false
            }
        }
    }

    pub(super) fn load_apps_and_layout(&self, force_reset: bool) {
        let snap = scanner::app_dirs_snapshot();
        self.ivars().last_apps_fingerprint.set(snap.fingerprint);
        if snap.has_incomplete_bundles {
            self.schedule_incomplete_retry();
        } else {
            self.ivars().incomplete_retry_count.set(0);
            self.cancel_incomplete_retry_timer();
        }
        self.refresh_app_dir_watcher_if_needed();
        let installed: Rc<[AppEntry]> = Rc::from(scanner::scan_installed_apps());
        let settings = self.ivars().settings.borrow().clone();
        let per_page = settings.per_page();

        let mut layout = if force_reset {
            LayoutData::build_default(&installed, per_page)
        } else {
            self.ivars().pending_layout_error.take();
            let saved = match self.ivars().layout_store.load() {
                Ok(Some(saved)) => Some(saved),
                Ok(None) => self.current_layout().or_else(|| {
                    legacy_import::import_legacy_launchpad_layout(&installed, per_page)
                        .ok()
                        .map(|(layout, _)| layout)
                }),
                Err(err) => {
                    self.note_layout_error(err);
                    self.current_layout()
                }
            };
            if let Some(mut layout) = saved {
                layout.reconcile_with_installed(&installed, per_page);
                layout
            } else {
                LayoutData::build_default(&installed, per_page)
            }
        };

        if layout.pages.is_empty() {
            layout.pages.push(Vec::new());
        }

        if force_reset {
            let title = i18n::t("已恢复默认布局", "Default Layout Restored");
            if !self.replace_layout(&layout, title, "", MainThreadMarker::from(self)) {
                return;
            }
        } else {
            self.save_layout(&layout);
        }
        let hidden_count = layout.hidden_apps.len();

        *self.ivars().apps.borrow_mut() = Rc::clone(&installed);
        *self.ivars().layout_cache.borrow_mut() = Some(layout.clone());
        if let Some(ref view) = *self.ivars().launchpad_view.borrow() {
            view.set_data(&*installed, layout, settings);
        }
        if let Some(ref ctrl) = *self.ivars().settings_ctrl.borrow() {
            ctrl.update_hidden_count(hidden_count);
        }
    }
}
