use super::*;

impl HubWindowController {
    pub(in super::super) fn trigger_audited_script(&self, encoded: isize) {
        let app_tag = encoded >> 16;
        let script_idx = (encoded & 0xFFFF) as usize;
        let Some(spec) = self.app_by_tag(app_tag) else {
            return;
        };
        let Some(script) = spec.audited_scripts.get(script_idx).cloned() else {
            return;
        };
        self.run_audited_script_flow(&spec, &script, true, false);
    }

    /// Shows a non-intrusive, explicit user confirmation dialog right after a fresh install when
    /// an app defines a `postInstallPrompt: true` audited setup script (never executes silently).
    pub(super) fn prompt_post_install_script(
        &self,
        spec: &ManagedAppSpec,
        script: &misthub::core::catalog::AuditedScriptSpec,
    ) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let sha_short = &script.sha256[..12.min(script.sha256.len())];
        let title = match lang {
            Lang::Zh => format!("「{}」已安装，是否顺手完成初始化？", spec.name),
            Lang::En => format!("{} Installed — Complete Setup?", spec.name),
        };
        let body = match lang {
            Lang::Zh => format!(
                "推荐操作：{}\n{}\n\n来源：MistHub 人工审核脚本（{}，SHA-256: {sha_short}…）\n仅在你点击确认后执行；也可以先跳过，随时在应用详情页手动运行。",
                script.title(lang),
                script.description(lang),
                script.script_path,
            ),
            Lang::En => format!(
                "Recommended setup: {}\n{}\n\nSource: MistHub audited script ({}, SHA-256: {sha_short}…)\nRuns only with your confirmation; you can also skip and run it anytime from the app details page.",
                script.title(lang),
                script.description(lang),
                script.script_path,
            ),
        };
        match three_way_alert(
            &title,
            &body,
            lang.pick("立即完成初始化", "Complete Setup"),
            lang.pick("查看脚本源码", "Inspect Source"),
            lang.pick("暂不设置", "Skip"),
            NSAlertStyle::Informational,
            mtm,
        ) {
            ThreeWayChoice::First => self.run_audited_script_flow(spec, script, false, true),
            ThreeWayChoice::Second => self.run_audited_script_flow(spec, script, true, true),
            ThreeWayChoice::Cancel => {}
        }
    }

    pub(super) fn run_audited_script_flow(
        &self,
        spec: &ManagedAppSpec,
        script: &misthub::core::catalog::AuditedScriptSpec,
        require_source_preview: bool,
        allow_during_waiting: bool,
    ) {
        let lang = self.ivars().lang.get();
        let Some(local) = self.ivars().local_apps.borrow().get(&spec.id).cloned() else {
            self.show_toast(
                lang.pick(
                    "请先安装该应用，再运行其辅助脚本",
                    "Install the app first before running its helper script",
                ),
                ToastTone::Warning,
            );
            return;
        };
        if !self.mark_quick_action_busy_inner(&spec.id, allow_during_waiting) {
            return;
        }
        self.show_toast(
            lang.pick(
                "正在拉取并校验已审核脚本的 SHA-256…",
                "Fetching & verifying SHA-256 of audited script…",
            ),
            ToastTone::Info,
        );

        let app_id = spec.id.clone();
        let app_name = spec.name.clone();
        let app_path = local.path;
        let script = script.clone();
        std::thread::spawn(move || {
            let verified = fetch_and_verify_audited_script(&script);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        let Some(mtm) = MainThreadMarker::new() else {
                            ctrl.release_quick_action_busy(&app_id);
                            ctrl.finalize_quick_action();
                            return;
                        };
                        match verified {
                            Ok(source) => {
                                if !require_source_preview {
                                    ctrl.spawn_verified_audited_script(
                                        app_id,
                                        app_path,
                                        script.title(lang).to_string(),
                                        source,
                                    );
                                    return;
                                }
                                if !ctrl.ivars().window.isVisible() {
                                    eprintln!(
                                        "MistHub: skipped script preview for {app_id} because window is closed"
                                    );
                                } else {
                                    let preview = if source.chars().count() > 900 {
                                        let cut: String = source.chars().take(900).collect();
                                        format!("{cut}\n…（内容过长，可点击「复制完整脚本」查看全文）")
                                    } else {
                                        source.clone()
                                    };
                                    let sha_short = &script.sha256[..16.min(script.sha256.len())];
                                    let body = match lang {
                                        Lang::Zh => format!(
                                            "⚠️ 安全风险提示：即将执行开发者提交并经 MistHub 特别审核的辅助脚本。\n脚本在你的用户权限下运行，请在确认前仔细核对下方完整源码。\n\n用途：{}\n文件：{}\nSHA-256：{sha_short}…（已通过完整性校验）\n\n----- 脚本源码预览 -----\n{preview}",
                                            script.description(lang),
                                            script.script_path,
                                        ),
                                        Lang::En => format!(
                                            "⚠️ Security Warning: You are about to run an audited helper script submitted by the developer and reviewed by MistHub.\nIt runs with your user permissions — inspect the full source below before continuing.\n\nPurpose: {}\nFile: {}\nSHA-256: {sha_short}… (verified)\n\n----- Script Source -----\n{preview}",
                                            script.description(lang),
                                            script.script_path,
                                        ),
                                    };
                                    match three_way_alert(
                                        &match lang {
                                            Lang::Zh => format!(
                                                "确认执行「{app_name}」辅助脚本：{}？",
                                                script.title(lang)
                                            ),
                                            Lang::En => format!(
                                                "Run Helper Script for {app_name}: {}?",
                                                script.title(lang)
                                            ),
                                        },
                                        &body,
                                        lang.pick("确认执行脚本", "Run Script"),
                                        lang.pick("复制完整脚本", "Copy Full Script"),
                                        lang.pick("取消", "Cancel"),
                                        NSAlertStyle::Critical,
                                        mtm,
                                    ) {
                                        ThreeWayChoice::First => {
                                            ctrl.spawn_verified_audited_script(
                                                app_id,
                                                app_path,
                                                script.title(lang).to_string(),
                                                source,
                                            );
                                            return;
                                        }
                                        ThreeWayChoice::Second => {
                                            let _ = copy_text_to_pasteboard(&source);
                                            ctrl.show_toast(
                                                lang.pick(
                                                    "已复制完整脚本源码到剪贴板，可自行审阅",
                                                    "Copied full script source to clipboard",
                                                ),
                                                ToastTone::Info,
                                            );
                                        }
                                        ThreeWayChoice::Cancel => {}
                                    }
                                }
                            }
                            Err(err) => {
                                if ctrl.ivars().window.isVisible() {
                                    show_alert(
                                        lang.pick("脚本校验失败（已拦截）", "Script Blocked"),
                                        &err,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                } else {
                                    eprintln!("MistHub: audited script blocked for {app_id}: {err}");
                                }
                            }
                        }
                        ctrl.release_quick_action_busy(&app_id);
                        ctrl.rebuild_ui();
                        ctrl.finalize_quick_action();
                    }
                });
            });
        });
    }

    pub(super) fn spawn_verified_audited_script(
        &self,
        app_id: String,
        app_path: PathBuf,
        run_title: String,
        source: String,
    ) {
        // The source-fetch phase keeps the app busy through execution and its completion callback.
        std::thread::spawn(move || {
            let exec_res = execute_audited_script(&source, &app_path, &app_id);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref c) = *cell.borrow() {
                        c.rescan_local_state();
                        let l = c.ivars().lang.get();
                        match exec_res {
                            Ok(msg) => {
                                if msg.contains('\n') || msg.chars().count() > 64 {
                                    if c.ivars().window.isVisible()
                                        && let Some(m) = MainThreadMarker::new()
                                    {
                                        let copied = confirm_alert(
                                            &format!(
                                                "{}：{run_title}",
                                                l.pick("脚本执行完成", "Script Completed")
                                            ),
                                            &msg,
                                            l.pick("复制输出", "Copy Output"),
                                            l.pick("好", "OK"),
                                            NSAlertStyle::Informational,
                                            m,
                                        );
                                        if copied {
                                            let _ = copy_text_to_pasteboard(&msg);
                                            c.show_toast(
                                                l.pick("已复制脚本输出", "Copied script output"),
                                                ToastTone::Info,
                                            );
                                        }
                                    }
                                } else {
                                    c.show_toast(
                                        &format!("✓ {run_title}：{msg}"),
                                        ToastTone::Success,
                                    );
                                }
                            }
                            Err(err) => {
                                if c.ivars().window.isVisible()
                                    && let Some(m) = MainThreadMarker::new()
                                {
                                    show_alert(
                                        l.pick("脚本执行失败", "Script Failed"),
                                        &err,
                                        NSAlertStyle::Warning,
                                        l.pick("好", "OK"),
                                        m,
                                    );
                                } else {
                                    eprintln!("MistHub: audited script failed for {app_id}: {err}");
                                }
                            }
                        }
                        c.release_quick_action_busy(&app_id);
                        c.rebuild_ui();
                        c.finalize_quick_action();
                    }
                });
            });
        });
    }
}
