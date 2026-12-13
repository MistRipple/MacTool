use super::*;

impl MenoSettingsController {
    pub(super) fn enable_or_refresh_extension_async(&self) {
        if EXT_REFRESH_IN_FLIGHT
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        EXT_STATUS_SEQ.fetch_add(1, Ordering::SeqCst);
        let lang = current_lang();

        self.ivars().sidebar_dot.setHidden(true);
        self.ivars().sidebar_check_iv.setHidden(true);
        self.ivars().sidebar_spinner.setHidden(false);
        unsafe { self.ivars().sidebar_spinner.startAnimation(None) };
        self.ivars()
            .sidebar_status_lbl
            .setStringValue(&NSString::from_str(
                lang.pick("正在检查扩展…", "Checking extension…"),
            ));

        self.ivars().enable_ext_btn.setEnabled(false);
        self.ivars().enable_ext_btn.setHidden(true);
        self.ivars().enable_ext_spinner.setHidden(false);
        unsafe { self.ivars().enable_ext_spinner.startAnimation(None) };

        std::thread::spawn(|| {
            let started_at = Instant::now();
            let outcome = enable_finder_extension();
            let status = match &outcome {
                Ok(s) => *s,
                Err(_) => check_extension_status(),
            };
            let icloud_detected = is_icloud_desktop_synced();
            let min_spin = Duration::from_millis(420);
            if let Some(remaining) = min_spin.checked_sub(started_at.elapsed()) {
                std::thread::sleep(remaining);
            }
            DispatchQueue::main().exec_async(move || {
                EXT_REFRESH_IN_FLIGHT.store(false, Ordering::SeqCst);
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.finish_enable_or_refresh_extension(outcome, status, icloud_detected);
                    }
                });
            });
        });
    }

    pub(super) fn finish_enable_or_refresh_extension(
        &self,
        outcome: Result<ExtensionStatus, String>,
        status: ExtensionStatus,
        icloud_detected: bool,
    ) {
        unsafe {
            self.ivars().sidebar_spinner.stopAnimation(None);
            self.ivars().enable_ext_spinner.stopAnimation(None);
        }
        self.ivars().sidebar_spinner.setHidden(true);
        self.ivars().enable_ext_spinner.setHidden(true);
        self.ivars().enable_ext_btn.setHidden(false);
        self.ivars().enable_ext_btn.setEnabled(true);
        self.ivars().sidebar_dot.setHidden(false);

        self.ivars().last_ext_status.set(status);
        self.ivars().last_icloud_detected.set(icloud_detected);
        self.apply_extension_status_snapshot(status, icloud_detected);

        let lang = current_lang();
        match outcome {
            Ok(_) => {
                post_config_changed_notification();
                let seq = EXT_STATUS_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
                self.ivars().sidebar_dot.setHidden(true);
                self.ivars().sidebar_check_iv.setHidden(false);
                self.ivars()
                    .sidebar_status_lbl
                    .setStringValue(&NSString::from_str(
                        lang.pick("访达扩展正常", "Extension Ready"),
                    ));
                dispatch_main_after(1100, move || {
                    if EXT_STATUS_SEQ.load(Ordering::SeqCst) == seq {
                        ACTIVE_SETTINGS_CTRL.with(|cell| {
                            if let Some(ref ctrl) = *cell.borrow() {
                                ctrl.ivars().sidebar_check_iv.setHidden(true);
                                ctrl.ivars().sidebar_dot.setHidden(false);
                                ctrl.apply_extension_status_snapshot(
                                    ctrl.ivars().last_ext_status.get(),
                                    ctrl.ivars().last_icloud_detected.get(),
                                );
                            }
                        });
                    }
                });
            }
            Err(err) => {
                if let Some(mtm) = MainThreadMarker::new() {
                    show_alert(
                        lang.pick(
                            "无法自动启用访达扩展",
                            "Could Not Enable Finder Extension Automatically",
                        ),
                        &err,
                        NSAlertStyle::Informational,
                        mtm,
                    );
                }
            }
        }
    }

    pub(super) fn refresh_extension_status_async(&self, run_dedup: bool) {
        let seq = STATUS_PROBE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        std::thread::spawn(move || {
            if run_dedup {
                deduplicate_extension_registrations();
            }
            let status = check_extension_status();
            let icloud_detected = is_icloud_desktop_synced();
            DispatchQueue::main().exec_async(move || {
                if STATUS_PROBE_SEQ.load(Ordering::SeqCst) != seq
                    || EXT_REFRESH_IN_FLIGHT.load(Ordering::SeqCst)
                {
                    return;
                }
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().last_ext_status.set(status);
                        ctrl.ivars().last_icloud_detected.set(icloud_detected);
                        ctrl.apply_extension_status_snapshot(status, icloud_detected);
                    }
                });
            });
        });
    }

    pub(super) fn apply_extension_status_snapshot(
        &self,
        status: ExtensionStatus,
        icloud_detected: bool,
    ) {
        let lang = current_lang();
        match status {
            ExtensionStatus::Enabled => {
                self.ivars().warning_banner.setHidden(true);
                self.ivars().icloud_banner.setHidden(!icloud_detected);
                let body_y = if icloud_detected {
                    HEADER_H + 54.0
                } else {
                    HEADER_H + 4.0
                };
                self.ivars().general_body.setFrame(CGRect::new(
                    CGPoint::new(0.0, body_y),
                    CGSize::new(DETAIL_W, WIN_H - body_y - 8.0),
                ));
                self.ivars()
                    .footer_dot
                    .set_style(CardStyle::StatusDot(DotTone::Green));
                self.ivars()
                    .sidebar_dot
                    .set_style(CardStyle::StatusDot(DotTone::Green));
                if !EXT_REFRESH_IN_FLIGHT.load(Ordering::SeqCst)
                    && self.ivars().sidebar_check_iv.isHidden()
                {
                    self.ivars()
                        .sidebar_status_lbl
                        .setStringValue(&NSString::from_str(
                            lang.pick("访达扩展已启用", "Extension Active"),
                        ));
                }
                self.ivars()
                    .footer_status_lbl
                    .setStringValue(&NSString::from_str(lang.pick(
                        "访达扩展已启用 · 关闭窗口即自动退出主程序",
                        "Finder extension active · App exits on close",
                    )));
            }
            ExtensionStatus::Disabled => {
                self.ivars().icloud_banner.setHidden(true);
                self.ivars()
                    .warning_title_lbl
                    .setStringValue(&NSString::from_str(lang.pick(
                        "访达扩展尚未启用，右键菜单暂不可用",
                        "Finder extension is disabled; right-click menu unavailable",
                    )));
                self.ivars().warning_banner.setHidden(false);
                self.ivars().general_body.setFrame(CGRect::new(
                    CGPoint::new(0.0, HEADER_H + 54.0),
                    CGSize::new(DETAIL_W, WIN_H - HEADER_H - 62.0),
                ));
                self.ivars()
                    .footer_dot
                    .set_style(CardStyle::StatusDot(DotTone::Amber));
                self.ivars()
                    .sidebar_dot
                    .set_style(CardStyle::StatusDot(DotTone::Amber));
                if !EXT_REFRESH_IN_FLIGHT.load(Ordering::SeqCst) {
                    self.ivars()
                        .sidebar_status_lbl
                        .setStringValue(&NSString::from_str(
                            lang.pick("扩展未启用 · 点击启用", "Disabled · Click to enable"),
                        ));
                }
                self.ivars()
                    .footer_status_lbl
                    .setStringValue(&NSString::from_str(lang.pick(
                        "点击上方「一键启用」或在系统设置中勾选 Meno 扩展",
                        "Click Enable above or turn on Meno in System Settings",
                    )));
            }
            ExtensionStatus::NotRegistered | ExtensionStatus::Unavailable => {
                let (warning, sidebar, footer) = if status == ExtensionStatus::Unavailable {
                    (
                        lang.pick(
                            "暂时无法读取访达扩展状态",
                            "Temporarily unable to read Finder extension status",
                        ),
                        lang.pick("状态未知 · 点击重试", "Unknown · Click to retry"),
                        lang.pick(
                            "请稍后刷新，或在系统设置中查看扩展状态",
                            "Refresh shortly or inspect extension in System Settings",
                        ),
                    )
                } else {
                    (
                        lang.pick(
                            "未检测到访达扩展注册，请先安装并启用",
                            "Finder extension not registered yet",
                        ),
                        lang.pick("扩展未注册 · 点击修复", "Not registered · Repair"),
                        lang.pick(
                            "请将 Meno.app 移至「应用程序」后点击一键启用",
                            "Move Meno.app to Applications, then click Enable",
                        ),
                    )
                };
                self.ivars().icloud_banner.setHidden(true);
                self.ivars()
                    .warning_title_lbl
                    .setStringValue(&NSString::from_str(warning));
                self.ivars().warning_banner.setHidden(false);
                self.ivars().general_body.setFrame(CGRect::new(
                    CGPoint::new(0.0, HEADER_H + 54.0),
                    CGSize::new(DETAIL_W, WIN_H - HEADER_H - 62.0),
                ));
                self.ivars()
                    .footer_dot
                    .set_style(CardStyle::StatusDot(DotTone::Red));
                self.ivars()
                    .sidebar_dot
                    .set_style(CardStyle::StatusDot(DotTone::Red));
                if !EXT_REFRESH_IN_FLIGHT.load(Ordering::SeqCst) {
                    self.ivars()
                        .sidebar_status_lbl
                        .setStringValue(&NSString::from_str(sidebar));
                }
                self.ivars()
                    .footer_status_lbl
                    .setStringValue(&NSString::from_str(footer));
            }
        }
    }
}
