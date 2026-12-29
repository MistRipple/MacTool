use super::*;

impl HubWindowController {
    pub(in super::super) fn launch_local_app(&self, name: &str, path: &std::path::Path) {
        let lang = self.ivars().lang.get();
        if has_quarantine_flag(path)
            && let Some(mtm) = MainThreadMarker::new()
        {
            let cmd = quarantine_fix_command(path);
            let body = match lang {
                Lang::Zh => format!(
                    "检测到 {name} 带有 macOS 首次下载安全隔离标记，直接打开可能会被系统拦截。\n\n点击「一键授权并打开」将自动解除隔离（若目录受保护会弹出触控 ID / 管理员密码确认），无需使用终端。\n\n对应命令：\n{cmd}"
                ),
                Lang::En => format!(
                    "{name} carries macOS's download quarantine flag and may be blocked on first launch.\n\nClick 'Authorize & Open' to clear it automatically (prompts Touch ID / admin password only if required).\n\nCommand:\n{cmd}"
                ),
            };
            match three_way_alert(
                &match lang {
                    Lang::Zh => format!("允许「{name}」正常运行？"),
                    Lang::En => format!("Authorize & Open {name}?"),
                },
                &body,
                lang.pick("一键授权并打开", "Authorize & Open"),
                lang.pick("复制命令", "Copy Command"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                ThreeWayChoice::First => {
                    if let Err(err) = clear_quarantine_flag(path) {
                        let _ = copy_text_to_pasteboard(&cmd);
                        show_alert(
                            lang.pick("无法自动解除隔离", "Could Not Clear Automatically"),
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
                        return;
                    }
                    self.rescan_local_state();
                    self.rebuild_ui();
                }
                ThreeWayChoice::Second => {
                    let _ = copy_text_to_pasteboard(&cmd);
                    self.show_toast(
                        lang.pick("已复制 xattr 隔离修复命令", "Copied xattr fix command"),
                        ToastTone::Success,
                    );
                    return;
                }
                ThreeWayChoice::Cancel => return,
            }
        }

        match launch_app(path) {
            Ok(()) => {
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("正在打开 {name}"),
                        Lang::En => format!("Launching {name}"),
                    },
                    ToastTone::Success,
                );
            }
            Err(e) => {
                if let Some(mtm) = MainThreadMarker::new() {
                    let cmd = quarantine_fix_command(path);
                    match three_way_alert(
                        lang.pick("无法打开应用", "Failed to Launch App"),
                        &format!(
                            "{e}\n\n{}\n{cmd}",
                            lang.pick(
                                "若被 macOS 拦截，可尝试解除隔离标记或前往系统「隐私与安全性」点击「仍要打开」：",
                                "If blocked by macOS, clear quarantine or click 'Open Anyway' in Privacy & Security:"
                            )
                        ),
                        lang.pick("解除隔离并重试", "Clear Quarantine & Retry"),
                        lang.pick("打开隐私与安全性", "Open Privacy & Security"),
                        lang.pick("取消", "Cancel"),
                        NSAlertStyle::Warning,
                        mtm,
                    ) {
                        ThreeWayChoice::First => {
                            let _ = clear_quarantine_flag(path);
                            self.rescan_local_state();
                            if launch_app(path).is_ok() {
                                self.show_toast(
                                    &match lang {
                                        Lang::Zh => format!("已修复并打开 {name}"),
                                        Lang::En => format!("Fixed and launched {name}"),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                let _ = copy_text_to_pasteboard(&cmd);
                                self.show_toast(
                                    lang.pick(
                                        "仍无法打开，已复制终端修复命令",
                                        "Still blocked; copied Terminal fix command",
                                    ),
                                    ToastTone::Warning,
                                );
                            }
                        }
                        ThreeWayChoice::Second => {
                            let _ = open_privacy_security_settings();
                        }
                        ThreeWayChoice::Cancel => {}
                    }
                }
            }
        }
    }

    pub(in super::super) fn show_release_notes_for(&self, spec: &ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let ver = remote
            .as_ref()
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let build_str = remote
            .as_ref()
            .and_then(|r| r.build)
            .map(|b| format!(" (build {b})"))
            .unwrap_or_default();
        let size_str = remote
            .as_ref()
            .and_then(|r| r.size_bytes)
            .map(|s| format!(" · {}", format_file_size(s)))
            .unwrap_or_default();
        let notes = remote
            .as_ref()
            .and_then(|r| r.notes.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(lang.pick(
                "暂无详细更新说明，可前往 GitHub Releases 查看完整变更记录。",
                "No detailed release notes provided. Open GitHub Releases for full changelog.",
            ));

        let open_releases = !confirm_alert(
            &format!("{} v{ver}{build_str}{size_str}", spec.name),
            notes,
            lang.pick("好", "OK"),
            lang.pick("打开 GitHub Releases", "Open GitHub Releases"),
            NSAlertStyle::Informational,
            mtm,
        );
        if open_releases {
            let _ = open_external_url(&spec.releases_url);
            self.show_toast(
                &match lang {
                    Lang::Zh => format!("已打开 {} GitHub Releases", spec.name),
                    Lang::En => format!("Opened {} GitHub Releases", spec.name),
                },
                ToastTone::Info,
            );
        }
    }

    pub(in super::super) fn confirm_and_reinstall(&self, spec: ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        if !spec.is_supported_on_host() {
            let msg = spec.unsupported_reason(lang).unwrap_or_else(|| {
                lang.pick("当前系统或芯片不支持此应用", "Unsupported on this Mac")
                    .to_string()
            });
            self.show_toast(&msg, ToastTone::Warning);
            return;
        }
        if !spec.supports_verified_direct_install() {
            let _ = open_external_url(&spec.releases_url);
            self.show_toast(
                &match lang {
                    Lang::Zh => format!("已打开 {} Releases 页面", spec.name),
                    Lang::En => format!("Opened {} Releases page", spec.name),
                },
                ToastTone::Info,
            );
            return;
        }
        let latest_ver = self
            .ivars()
            .remote_apps
            .borrow()
            .get(&spec.id)
            .map(|r| r.version.clone())
            .unwrap_or_else(|| spec.fallback_version.clone());

        let confirmed = confirm_alert(
            &match lang {
                Lang::Zh => format!("重新安装 {} v{latest_ver}？", spec.name),
                Lang::En => format!("Reinstall & Repair {} v{latest_ver}?", spec.name),
            },
            lang.pick(
                "将重新拉取最新 Ed25519 签名包（支持 .zip / .dmg）、校验 SHA-256 并原子替换 /Applications 中的应用，用户配置不受影响。",
                "Downloads the latest Ed25519-signed package (.zip or .dmg), verifies SHA-256, and atomically replaces the app while keeping preferences.",
            ),
            lang.pick("开始重装", "Reinstall"),
            lang.pick("取消", "Cancel"),
            NSAlertStyle::Informational,
            mtm,
        );
        if confirmed {
            self.start_install_or_upgrade(spec);
        }
    }

    pub(in super::super) fn confirm_and_uninstall(&self, spec: ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(local) = self.ivars().local_apps.borrow().get(&spec.id).cloned() else {
            return;
        };
        if !self.mark_quick_action_busy(&spec.id) {
            return;
        }
        mistkit::app::background(
            mtm,
            move || {
                let original = mistkit::bundle::destination(&local.path, &spec.bundle_id)
                    .ok()
                    .flatten();
                let mut scan = scan_app_residuals(&spec);
                if !scan.items.is_empty()
                    && !std::env::var_os("HOME").is_some_and(|h| {
                        mistkit::bundle::exclusive_owner(
                            &local.path,
                            std::slice::from_ref(&spec.bundle_id),
                            std::path::Path::new(&h),
                        )
                    })
                {
                    scan.items.clear();
                    scan.total_bytes = 0;
                }
                (spec, local, original, scan)
            },
            move |(spec, local, original, scan), mtm| {
                ACTIVE_CONTROLLER.with(|cell| {
                    let ctrl = cell.borrow().clone();
                    if let Some(ctrl) = ctrl {
                        ctrl.release_quick_action_busy(&spec.id);
                        if ctrl.ivars().window.isVisible() {
                            if let Some(original) = original {
                                ctrl.review_uninstall(spec, local, original, scan, mtm);
                            } else {
                                ctrl.show_toast(
                                    ctrl.ivars()
                                        .lang
                                        .get()
                                        .pick("应用已变化", "Application changed"),
                                    ToastTone::Warning,
                                );
                            }
                        }
                        ctrl.finalize_quick_action();
                    }
                });
            },
        );
    }
    pub(super) fn review_uninstall(
        &self,
        spec: ManagedAppSpec,
        local: misthub::core::catalog::LocalAppInfo,
        original: mistkit::filesystem::Identity,
        scan: crate::platform::ResidualScan,
        mtm: MainThreadMarker,
    ) {
        let lang = self.ivars().lang.get();

        let title = match lang {
            Lang::Zh => format!("卸载 {}？", spec.name),
            Lang::En => format!("Uninstall {}?", spec.name),
        };

        let mode = if scan.items.is_empty() {
            let body = match lang {
                Lang::Zh => format!(
                    "将停止 {} 并把 {} 安全移入废纸篓（保留关联数据）。",
                    spec.name,
                    local.path.display()
                ),
                Lang::En => format!(
                    "Stops {} and moves {} safely to Trash (related data will be kept).",
                    spec.name,
                    local.path.display()
                ),
            };
            if !confirm_alert(
                &title,
                &body,
                lang.pick("移入废纸篓", "Move to Trash"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                return;
            }
            UninstallMode::AppOnly
        } else {
            let mut listing = String::new();
            for item in scan.items.iter().take(5) {
                listing.push_str(&format!(
                    "\n• {} ({})",
                    item.display_path,
                    format_file_size(item.size_bytes)
                ));
            }
            let body = match lang {
                Lang::Zh => format!(
                    "所有删除项均安全移入废纸篓，随时可还原。\n\n检测到 {} 项精确关联配置与缓存（共 {}）：{listing}",
                    scan.items.len(),
                    format_file_size(scan.total_bytes)
                ),
                Lang::En => format!(
                    "All removed items go safely to Trash and can be restored anytime.\n\nDetected {} exact config/cache item(s) ({}):{listing}",
                    scan.items.len(),
                    format_file_size(scan.total_bytes)
                ),
            };
            match three_way_alert(
                &title,
                &body,
                lang.pick("仅删除应用（保留配置）", "App Only (Keep Data)"),
                lang.pick("彻底卸载并清理数据", "Uninstall & Clean Data"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                ThreeWayChoice::First => UninstallMode::AppOnly,
                ThreeWayChoice::Second => UninstallMode::AppAndData,
                ThreeWayChoice::Cancel => return,
            }
        };

        let app_id = spec.id.clone();
        let app_name = spec.name.clone();
        if !self.mark_quick_action_busy(&app_id) {
            return;
        }

        std::thread::spawn(move || {
            let res = uninstall_app_to_trash(&spec, &local.path, mode, original, &scan.items);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok(report) => {
                                ctrl.rescan_local_state();
                                ctrl.release_quick_action_busy(&app_id);
                                ctrl.rebuild_ui();
                                let msg = match (lang, mode) {
                                    (Lang::Zh, UninstallMode::AppAndData) => format!(
                                        "已彻底卸载 {app_name} 及 {} 项配置缓存（已移入废纸篓）",
                                        report.trashed_residuals
                                    ),
                                    (Lang::Zh, UninstallMode::AppOnly) => {
                                        format!("已将 {app_name} 安全移入废纸篓（用户配置已保留）")
                                    }
                                    (Lang::En, UninstallMode::AppAndData) => format!(
                                        "Uninstalled {app_name} + {} item(s) safely to Trash",
                                        report.trashed_residuals
                                    ),
                                    (Lang::En, UninstallMode::AppOnly) => {
                                        format!("Moved {app_name} safely to Trash (kept user data)")
                                    }
                                };
                                if report.skipped > 0 {
                                    ctrl.show_toast(
                                        &format!(
                                            "{} {}",
                                            lang.pick(
                                                "应用已移除，保留的数据项",
                                                "App removed. Data items kept"
                                            ),
                                            report.skipped
                                        ),
                                        ToastTone::Info,
                                    );
                                } else {
                                    ctrl.show_toast(&msg, ToastTone::Success);
                                }
                            }
                            Err(e) => {
                                if ctrl.ivars().window.isVisible()
                                    && let Some(mtm) = MainThreadMarker::new()
                                {
                                    show_alert(
                                        lang.pick("卸载失败", "Uninstall Failed"),
                                        &e,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                } else {
                                    eprintln!("MistHub: uninstall failed for {app_id}: {e}");
                                }
                                ctrl.release_quick_action_busy(&app_id);
                                ctrl.rebuild_ui();
                            }
                        }
                        ctrl.finalize_quick_action();
                    }
                });
            });
        });
    }
}
