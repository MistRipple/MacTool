use super::*;

impl HubWindowController {
    pub(super) fn handle_repair_all_quarantine(&self) {
        let lang = self.ivars().lang.get();
        let targets: Vec<AppHealthReport> = self
            .ivars()
            .health_reports
            .borrow()
            .iter()
            .filter(|r| r.has_quarantine)
            .cloned()
            .collect();
        if targets.is_empty() {
            self.show_toast(
                lang.pick(
                    "当前所有已安装应用均无隔离标记",
                    "No quarantined apps found",
                ),
                ToastTone::Success,
            );
            return;
        }
        let mut fixed = 0usize;
        let mut failed_cmds = Vec::new();
        for item in &targets {
            if clear_quarantine_flag(&item.path).is_ok() {
                fixed += 1;
            } else {
                failed_cmds.push(quarantine_fix_command(&item.path));
            }
        }
        self.rescan_local_state();
        self.run_health_scan_async(false);
        if failed_cmds.is_empty() {
            self.show_toast(
                &match lang {
                    Lang::Zh => format!("已成功解除 {fixed} 款应用的下载隔离标记"),
                    Lang::En => format!("Cleared quarantine flag on {fixed} app(s)"),
                },
                ToastTone::Success,
            );
        } else {
            let joined = failed_cmds.join(" && ");
            let _ = copy_text_to_pasteboard(&joined);
            self.show_toast(
                &match lang {
                    Lang::Zh => format!(
                        "已修复 {fixed} 款，剩余 {} 款需在终端运行（命令已复制）",
                        failed_cmds.len()
                    ),
                    Lang::En => format!(
                        "Fixed {fixed}; copied Terminal fix command for {} remaining app(s)",
                        failed_cmds.len()
                    ),
                },
                ToastTone::Warning,
            );
        }
    }

    pub(super) fn handle_repair_single_health(&self, sender: &NSButton) {
        let lang = self.ivars().lang.get();
        let Ok(idx) = usize::try_from(sender.tag()) else {
            return;
        };
        let Some(rep) = self.ivars().health_reports.borrow().get(idx).cloned() else {
            return;
        };
        if rep.has_quarantine {
            match clear_quarantine_flag(&rep.path) {
                Ok(()) => {
                    self.rescan_local_state();
                    self.run_health_scan_async(false);
                    self.show_toast(
                        &match lang {
                            Lang::Zh => format!("已解除 {} 的隔离标记", rep.name),
                            Lang::En => format!("Cleared quarantine flag for {}", rep.name),
                        },
                        ToastTone::Success,
                    );
                }
                Err(_) => {
                    let cmd = quarantine_fix_command(&rep.path);
                    let _ = copy_text_to_pasteboard(&cmd);
                    self.show_toast(
                        lang.pick(
                            "权限不足，已复制终端修复命令到剪贴板",
                            "Copied Terminal fix command to clipboard",
                        ),
                        ToastTone::Warning,
                    );
                }
            }
        } else if let Some(spec) = self.find_spec_by_id(&rep.app_id) {
            self.start_install_or_upgrade(spec);
        }
    }

    pub(super) fn handle_repair_picked_app(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        panel.setTreatsFilePackagesAsDirectories(false);
        panel.setPrompt(Some(&NSString::from_str(
            lang.pick("一键授权", "Authorize"),
        )));
        panel.setMessage(Some(&NSString::from_str(lang.pick(
            "选择本机任意 .app 应用，自动解除 macOS 下载隔离标记",
            "Choose any local .app bundle to clear macOS download quarantine",
        ))));
        let apps_dir = NSURL::fileURLWithPath(&NSString::from_str("/Applications"));
        panel.setDirectoryURL(Some(&apps_dir));

        let panel_for_cb = panel.clone();
        let handler = RcBlock::new(move |resp: NSModalResponse| {
            if resp != NSModalResponseOK {
                return;
            }
            let Some(path) = panel_for_cb
                .URL()
                .and_then(|u| u.path())
                .map(|p| PathBuf::from(p.to_string()))
            else {
                return;
            };
            ACTIVE_CONTROLLER.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    let lang = ctrl.ivars().lang.get();
                    let is_app =
                        path.is_dir() && path.extension().and_then(|e| e.to_str()) == Some("app");
                    if !is_app {
                        ctrl.show_toast(
                            lang.pick(
                                "请选择有效的 macOS .app 应用包",
                                "Please select a valid macOS .app bundle",
                            ),
                            ToastTone::Warning,
                        );
                        return;
                    }
                    let app_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string());
                    if !has_quarantine_flag(&path) {
                        ctrl.show_toast(
                            &match lang {
                                Lang::Zh => format!("✓ {app_name} 未带隔离标记，可直接正常打开"),
                                Lang::En => format!("✓ {app_name} has no quarantine flag"),
                            },
                            ToastTone::Success,
                        );
                        return;
                    }
                    match clear_quarantine_flag(&path) {
                        Ok(()) => {
                            ctrl.show_toast(
                                &match lang {
                                    Lang::Zh => {
                                        format!("已解除 {app_name} 的隔离标记，现在可以直接打开")
                                    }
                                    Lang::En => {
                                        format!("Cleared quarantine for {app_name}; ready to open")
                                    }
                                },
                                ToastTone::Success,
                            );
                            ctrl.rescan_local_state();
                            ctrl.run_health_scan_async(false);
                        }
                        Err(err) => {
                            if err.contains("取消") {
                                ctrl.show_toast(&err, ToastTone::Info);
                            } else {
                                let cmd = quarantine_fix_command(&path);
                                let _ = copy_text_to_pasteboard(&cmd);
                                if let Some(mtm) = MainThreadMarker::new() {
                                    show_alert(
                                        lang.pick("解除隔离失败", "Could Not Clear Quarantine"),
                                        &format!(
                                            "{err}\n\n{}\n{cmd}",
                                            lang.pick(
                                                "已将修复命令复制到剪贴板，可在终端运行：",
                                                "Fix command copied to clipboard:"
                                            )
                                        ),
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                }
                            }
                        }
                    }
                }
            });
        });
        panel.beginSheetModalForWindow_completionHandler(&self.ivars().window, &handler);
    }
}
