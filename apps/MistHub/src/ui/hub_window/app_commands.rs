use super::*;

impl HubWindowController {
    pub(super) fn handle_primary_app(&self, sender: &NSButton) {
        let Some(spec) = self.app_by_tag(sender.tag()) else {
            return;
        };
        let lang = self.ivars().lang.get();
        let local = self.ivars().local_apps.borrow().get(&spec.id).cloned();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let status = evaluate_app_status(local.as_ref(), remote.as_ref());

        match status {
            AppStatus::NotInstalled | AppStatus::UpdateAvailable { .. } => {
                if !spec.is_supported_on_host() {
                    if let Some(loc) = local {
                        self.launch_local_app(&spec.name, &loc.path);
                    } else {
                        let msg = spec.unsupported_reason(lang).unwrap_or_else(|| {
                            lang.pick("当前系统或芯片不支持此应用", "Unsupported on this Mac")
                                .to_string()
                        });
                        self.show_toast(&msg, ToastTone::Warning);
                    }
                    return;
                }
                if spec.supports_verified_direct_install() {
                    self.start_install_or_upgrade(spec);
                } else {
                    let url = remote
                        .as_ref()
                        .filter(|r| !r.dmg_url.is_empty())
                        .map(|r| r.dmg_url.as_str())
                        .unwrap_or(&spec.website_url);
                    let _ = open_external_url(url);
                    self.show_toast(
                        &match lang {
                            Lang::Zh => format!("已打开 {} 下载页面", spec.name),
                            Lang::En => format!("Opened download page for {}", spec.name),
                        },
                        ToastTone::Info,
                    );
                }
            }
            AppStatus::Unknown | AppStatus::UpToDate => {
                if let Some(loc) = local {
                    self.launch_local_app(&spec.name, &loc.path);
                }
            }
        }
    }

    pub(super) fn handle_open_app_more_menu(&self, sender: &NSButton) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let tag = sender.tag();
        let Some(spec) = self.app_by_tag(tag) else {
            return;
        };
        let lang = self.ivars().lang.get();
        let local = self.ivars().local_apps.borrow().get(&spec.id).cloned();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let status = evaluate_app_status(local.as_ref(), remote.as_ref());

        let menu = NSMenu::new(mtm);
        let target: &AnyObject = self;

        let add_item = |title: &str, sym: &str, sel: objc2::runtime::Sel| unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel),
                &NSString::from_str(""),
            );
            item.setTag(tag);
            item.setTarget(Some(target));
            if let Some(img) = sf_symbol(sym, 13.0, false) {
                item.setImage(Some(&img));
            }
            menu.addItem(&item);
        };

        if matches!(status, AppStatus::UpdateAvailable { .. }) && spec.is_supported_on_host() {
            add_item(
                lang.pick("打开当前版本", "Open Current Version"),
                "arrow.up.forward.app",
                objc2::sel!(hubMenuOpenApp:),
            );
        }

        add_item(
            lang.pick("查看更新日志…", "Release Notes…"),
            "doc.text",
            objc2::sel!(hubMenuShowNotes:),
        );
        add_item(
            lang.pick("访问官网详情 ↗", "Open Website ↗"),
            "safari",
            objc2::sel!(hubMenuOpenWebsite:),
        );

        if local.is_some() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add_item(
                lang.pick("在访达中显示", "Reveal in Finder"),
                "folder",
                objc2::sel!(hubMenuRevealApp:),
            );
            add_item(
                lang.pick("检查启动状态与隔离…", "Check Launch & Quarantine…"),
                "stethoscope",
                objc2::sel!(hubMenuDiagnoseApp:),
            );
            if spec.is_supported_on_host() {
                add_item(
                    lang.pick("重新安装…", "Reinstall App…"),
                    "arrow.clockwise",
                    objc2::sel!(hubMenuReinstallApp:),
                );
            }

            // Audited, SHA-256-pinned helper scripts (always require explicit risk confirmation + source preview)
            if !spec.audited_scripts.is_empty() {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                for (s_idx, script) in spec.audited_scripts.iter().enumerate() {
                    let encoded_tag = (tag << 16) | (s_idx as isize);
                    let title = match lang {
                        Lang::Zh => format!("运行审核脚本：{}…", script.title(lang)),
                        Lang::En => format!("Run Audited Script: {}…", script.title(lang)),
                    };
                    unsafe {
                        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(&title),
                            Some(objc2::sel!(hubMenuRunAuditedScript:)),
                            &NSString::from_str(""),
                        );
                        item.setTag(encoded_tag);
                        item.setTarget(Some(target));
                        if let Some(img) = sf_symbol("terminal", 13.0, false) {
                            item.setImage(Some(&img));
                        }
                        menu.addItem(&item);
                    }
                }
            }

            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add_item(
                lang.pick("卸载应用…", "Uninstall App…"),
                "trash",
                objc2::sel!(hubMenuUninstallApp:),
            );
        }

        popup_menu_inside_window(&menu, sender, &self.ivars().window);
    }

    pub(super) fn handle_menu_diagnose_app(&self, sender: &NSMenuItem) {
        let lang = self.ivars().lang.get();
        let Some(spec) = self.app_by_tag(sender.tag()) else {
            return;
        };
        let Some(local) = self.ivars().local_apps.borrow().get(&spec.id).cloned() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };

        let quarantined = has_quarantine_flag(&local.path);
        let sig_ok = verify_codesign_integrity(&local.path);
        let cmd = quarantine_fix_command(&local.path);

        if !quarantined && sig_ok {
            self.show_toast(
                &match lang {
                    Lang::Zh => format!("✓ {} 签名完整且无隔离标记，可正常打开", spec.name),
                    Lang::En => {
                        format!("✓ {} signature is valid with no quarantine flag", spec.name)
                    }
                },
                ToastTone::Success,
            );
            return;
        }

        if quarantined {
            let body = match lang {
                Lang::Zh => format!(
                    "检测到 {} 带有 macOS 下载隔离标记（com.apple.quarantine），直接打开可能触发「Apple 无法验证恶意软件」拦截弹窗。\n\n修复命令：\n{cmd}",
                    local.path.display()
                ),
                Lang::En => format!(
                    "{} carries macOS com.apple.quarantine and may be blocked on launch.\n\nFix command:\n{cmd}",
                    local.path.display()
                ),
            };
            match three_way_alert(
                &match lang {
                    Lang::Zh => format!("修复「{}」无法打开", spec.name),
                    Lang::En => format!("Fix Launch Issue for {}", spec.name),
                },
                &body,
                lang.pick("立即解除隔离标记", "Clear Quarantine Flag"),
                lang.pick("复制修复命令", "Copy Fix Command"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                ThreeWayChoice::First => match clear_quarantine_flag(&local.path) {
                    Ok(()) => {
                        self.rescan_local_state();
                        self.run_health_scan_async(false);
                        self.rebuild_ui();
                        self.show_toast(
                            &match lang {
                                Lang::Zh => {
                                    format!("已解除 {} 的隔离标记，现在可正常打开", spec.name)
                                }
                                Lang::En => format!(
                                    "Cleared quarantine flag for {}; ready to open",
                                    spec.name
                                ),
                            },
                            ToastTone::Success,
                        );
                    }
                    Err(err) => {
                        let _ = copy_text_to_pasteboard(&cmd);
                        show_alert(
                            lang.pick("需在终端执行修复", "Run Fix in Terminal"),
                            &format!(
                                "{err}\n\n{}\n{cmd}",
                                lang.pick(
                                    "已自动将修复命令复制到剪贴板：",
                                    "The fix command has been copied to clipboard:"
                                )
                            ),
                            NSAlertStyle::Warning,
                            lang.pick("好", "OK"),
                            mtm,
                        );
                    }
                },
                ThreeWayChoice::Second => {
                    let _ = copy_text_to_pasteboard(&cmd);
                    self.show_toast(
                        lang.pick(
                            "已复制 xattr 隔离修复命令到剪贴板",
                            "Copied xattr fix command to clipboard",
                        ),
                        ToastTone::Success,
                    );
                }
                ThreeWayChoice::Cancel => {}
            }
        } else {
            let reinstall = confirm_alert(
                &match lang {
                    Lang::Zh => format!("{} 代码签名完整性异常", spec.name),
                    Lang::En => format!("{} Code Signature Invalid", spec.name),
                },
                &match lang {
                    Lang::Zh => format!(
                        "{} 未通过 codesign 严格校验，文件可能已损坏或被修改。建议通过 MistHub 重新下载并校验覆盖安装。",
                        local.path.display()
                    ),
                    Lang::En => format!(
                        "{} failed strict codesign verification. Reinstalling via MistHub will restore a verified copy.",
                        local.path.display()
                    ),
                },
                lang.pick("重新安装", "Reinstall"),
                lang.pick("稍后", "Later"),
                NSAlertStyle::Warning,
                mtm,
            );
            if reinstall {
                self.start_install_or_upgrade(spec);
            }
        }
    }
}
