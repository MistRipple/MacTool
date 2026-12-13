use super::*;

impl MenoSettingsController {
    pub fn open_add_custom_sheet(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        self.switch_tab(ActiveTab::FileTypes);
        self.ivars().window.makeKeyAndOrderFront(None);
        let owner = self.retain();
        present_custom_type_sheet(&self.ivars().window, mtm, move |entry, source| {
            let name = entry.custom_template_filename.clone();
            mistkit::app::background(
                mtm,
                move || {
                    source
                        .zip(name)
                        .map(|(path, name)| {
                            meno::core::templates::PendingTemplate::copy(
                                &path,
                                &custom_templates_dir(),
                                &name,
                            )
                        })
                        .transpose()
                },
                move |result, mtm| {
                    let pending = match result {
                        Ok(p) => p,
                        Err(err) => {
                            let alert = NSAlert::new(mtm);
                            alert.setMessageText(&NSString::from_str(
                                current_lang().pick("无法保存模板", "Cannot save template"),
                            ));
                            alert.setInformativeText(&NSString::from_str(&err.to_string()));
                            alert.runModal();
                            return;
                        }
                    };
                    owner
                        .ivars()
                        .config
                        .borrow_mut()
                        .file_types
                        .insert(0, entry);
                    if owner.persist_and_notify()
                        && let Some(copy) = pending
                    {
                        copy.commit()
                    }
                    owner.rebuild_file_type_rows(true);
                },
            );
        });
    }

    pub fn rescan_installed_apps_async(&self) {
        if RESCAN_IN_FLIGHT
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        RESCAN_HINT_SEQ.fetch_add(1, Ordering::SeqCst);
        let lang = current_lang();
        self.ivars().rescan_btn.setEnabled(false);
        self.start_rescan_spin();
        self.ivars()
            .types_hint_lbl
            .setStringValue(&NSString::from_str(lang.pick(
                "正在重新扫描本机已安装软件…",
                "Scanning installed applications…",
            )));

        std::thread::spawn(|| {
            let started_at = Instant::now();
            let apps = scan_installed_apps();
            let scanned = build_file_types_from_apps(&apps);
            // Keep the native spinner visible briefly (~420ms) so fast scans give clear
            // visual confirmation instead of looking like an accidental blink.
            let min_spin = Duration::from_millis(420);
            if let Some(remaining) = min_spin.checked_sub(started_at.elapsed()) {
                std::thread::sleep(remaining);
            }
            DispatchQueue::main().exec_async(move || {
                RESCAN_IN_FLIGHT.store(false, Ordering::SeqCst);
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.apply_rescan_results(scanned);
                    }
                });
            });
        });
    }

    pub(super) fn start_rescan_spin(&self) {
        self.ivars().rescan_icon_iv.setHidden(true);
        self.ivars().rescan_spinner.setHidden(false);
        unsafe { self.ivars().rescan_spinner.startAnimation(None) };
    }

    pub(super) fn stop_rescan_spin_with_checkmark(&self, seq: u64) {
        unsafe { self.ivars().rescan_spinner.stopAnimation(None) };
        self.ivars().rescan_spinner.setHidden(true);
        let iv = &self.ivars().rescan_icon_iv;
        if let Some(img) = sf_symbol("checkmark.circle.fill", 14.5, false) {
            iv.setImage(Some(&img));
            iv.setContentTintColor(Some(&NSColor::systemGreenColor()));
        }
        iv.setHidden(false);

        dispatch_main_after(1100, move || {
            if RESCAN_HINT_SEQ.load(Ordering::SeqCst) == seq {
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let iv = &ctrl.ivars().rescan_icon_iv;
                        if let Some(img) = sf_symbol("arrow.clockwise.circle", 14.5, false) {
                            iv.setImage(Some(&img));
                            iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
                        }
                    }
                });
            }
        });
    }

    pub(super) fn apply_rescan_results(&self, scanned: Vec<FileTypeEntry>) {
        let lang = current_lang();
        let seq = RESCAN_HINT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        self.stop_rescan_spin_with_checkmark(seq);
        self.ivars().rescan_btn.setEnabled(true);
        let (added_count, total_count) = {
            let mut cfg = self.ivars().config.borrow_mut();
            let existing_ids: HashSet<String> =
                cfg.file_types.iter().map(|e| e.id.clone()).collect();
            cfg.file_types = merge_scanned_types(&cfg.file_types, scanned);
            let added = cfg
                .file_types
                .iter()
                .filter(|e| !existing_ids.contains(&e.id))
                .count();
            (added, cfg.file_types.len())
        };
        if !self.persist_and_notify() {
            self.ivars()
                .types_hint_lbl
                .setStringValue(&NSString::from_str(lang.pick(
                    "扫描结果未保存，可重新扫描",
                    "Scan results were not saved; please rescan",
                )));
            return;
        }
        self.rebuild_file_type_rows(false);

        let feedback = match (lang, added_count > 0) {
            (Lang::Zh, true) => {
                format!("扫描完成 · 新增 {added_count} 种文件类型（共 {total_count} 种）")
            }
            (Lang::Zh, false) => {
                format!("扫描完成 · 已是最新（共 {total_count} 种文件类型）")
            }
            (Lang::En, true) => {
                format!("Scan complete · Added {added_count} file types ({total_count} total)")
            }
            (Lang::En, false) => {
                format!("Scan complete · Up to date ({total_count} file types)")
            }
        };
        self.ivars()
            .types_hint_lbl
            .setStringValue(&NSString::from_str(&feedback));

        dispatch_main_after(2600, move || {
            if RESCAN_HINT_SEQ.load(Ordering::SeqCst) == seq {
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars()
                            .types_hint_lbl
                            .setStringValue(&NSString::from_str(
                                types_default_hint(current_lang()),
                            ));
                    }
                });
            }
        });
    }
}
