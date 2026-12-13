use super::*;

impl HubWindowController {
    pub(in super::super) fn check_misthub_self_update_interactive(&self) {
        if self.ivars().is_checking_self_update.get()
            || self.ivars().install_queue.borrow().phase() != SelfUpdatePhase::Idle
        {
            return;
        }
        self.ivars().is_checking_self_update.set(true);
        self.set_feedback_loading("self_update");

        let (cur_ver, cur_build, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let res = check_misthub_self_update_blocking(&cur_ver, cur_build);
            ensure_min_loading_ms(started, 420);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().is_checking_self_update.set(false);
                        if ctrl.ivars().install_queue.borrow().phase() != SelfUpdatePhase::Idle {
                            ctrl.clear_feedback("self_update");
                            ctrl.rebuild_ui();
                            return;
                        }
                        let lang = ctrl.ivars().lang.get();
                        let Some(mtm) = MainThreadMarker::new() else {
                            return;
                        };
                        match res {
                            SelfUpdateCheckResult::UpdateAvailable(manifest) => {
                                ctrl.clear_feedback("self_update");
                                ctrl.ivars().install_queue.borrow_mut().offer_self_update(Some(manifest.clone()));
                                ctrl.rebuild_ui();
                                let apply = confirm_alert(
                                    &format!(
                                        "MistHub v{} {}",
                                        manifest.version,
                                        lang.pick("已发布", "is Available")
                                    ),
                                    &format!(
                                        "{}\n\n{}",
                                        lang.pick(
                                            "MistHub 将自动下载并校验 Ed25519 签名，完成 APFS 原子替换后自动重启。",
                                            "MistHub will download, verify Ed25519 & SHA-256, atomically replace itself, and relaunch."
                                        ),
                                        manifest.notes
                                    ),
                                    ctrl.self_update_action_title(lang),
                                    lang.pick("稍后", "Later"),
                                    NSAlertStyle::Informational,
                                    mtm,
                                );
                                if apply {
                                    ctrl.request_misthub_self_update(manifest);
                                }
                            }
                            SelfUpdateCheckResult::UpToDate => {
                                let had_banner = ctrl.ivars().install_queue.borrow().manifest().is_some();
                                ctrl.ivars().install_queue.borrow_mut().offer_self_update(None);
                                ctrl.set_feedback_confirmed(
                                    "self_update",
                                    Some(lang.pick("✓ 已最新", "✓ Up to Date").to_string()),
                                    1400,
                                );
                                if had_banner {
                                    ctrl.rebuild_ui();
                                }
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!("MistHub v{cur_ver} 已是最新版本"),
                                        Lang::En => format!("MistHub v{cur_ver} is up to date"),
                                    },
                                    ToastTone::Success,
                                );
                            }
                            SelfUpdateCheckResult::NotConfiguredYet => {
                                ctrl.clear_feedback("self_update");
                                let open_rel = !confirm_alert(
                                    lang.pick("MistHub 本地预览版", "MistHub Local Preview"),
                                    &match lang {
                                        Lang::Zh => format!(
                                            "当前为 MistHub v{cur_ver} (build {cur_build}) 首个本地构建版，尚未绑定线上 Ed25519 发布公钥。\n\n使用 `misthub-sign keygen` 生成签名密钥并发布至 MistRipple/misthub-releases 后，此处即可一键校验并热更新 MistHub 自身。"
                                        ),
                                        Lang::En => format!(
                                            "Running MistHub v{cur_ver} (build {cur_build}) local preview before first signed public release.\n\nOnce a release key is generated with `misthub-sign keygen` and published to MistRipple/misthub-releases, MistHub will self-update atomically here."
                                        ),
                                    },
                                    lang.pick("好", "OK"),
                                    lang.pick("打开 MistRipple 主页", "Open MistRipple"),
                                    NSAlertStyle::Informational,
                                    mtm,
                                );
                                if open_rel {
                                    let _ = open_external_url(GITHUB_ORG_URL);
                                }
                            }
                            SelfUpdateCheckResult::Failed(e) => {
                                ctrl.clear_feedback("self_update");
                                let open_rel = !confirm_alert(
                                    lang.pick(
                                        "检查 MistHub 更新失败",
                                        "MistHub Update Check Failed",
                                    ),
                                    &e,
                                    lang.pick("好", "OK"),
                                    lang.pick("前往 Releases", "Open Releases"),
                                    NSAlertStyle::Warning,
                                    mtm,
                                );
                                if open_rel {
                                    let _ = open_external_url(MISTHUB_RELEASES_PAGE_URL);
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    pub(in super::super) fn request_misthub_self_update(&self, manifest: UpdateManifest) {
        if !self
            .ivars()
            .install_queue
            .borrow_mut()
            .request_self_update(manifest)
        {
            return;
        }
        // Keep the process alive from acceptance through staging, including between apps.
        ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
        self.pump_install_queue();
        if self.ivars().install_queue.borrow().phase() == SelfUpdatePhase::Waiting {
            self.rebuild_ui();
            self.show_toast(
                self.ivars().lang.get().pick(
                    "应用任务结束后，MistHub 将自动更新并重启",
                    "MistHub will update and relaunch after app tasks finish.",
                ),
                ToastTone::Info,
            );
        }
    }

    pub(super) fn run_misthub_self_update(&self, manifest: UpdateManifest) {
        let lang = self.ivars().lang.get();
        let (_, _, bundle_path) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        self.rebuild_ui();
        self.show_toast(
            lang.pick(
                "正在下载并校验 MistHub 更新包，完成后将自动重启…",
                "Downloading & verifying MistHub update; will relaunch automatically…",
            ),
            ToastTone::Info,
        );

        std::thread::spawn(move || {
            let res = stage_and_spawn_misthub_self_update(&manifest, &bundle_path);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok(()) => {
                                if let Some(mtm) = MainThreadMarker::new() {
                                    NSApplication::sharedApplication(mtm).terminate(None);
                                }
                            }
                            Err(e) => {
                                ctrl.ivars().install_queue.borrow_mut().self_update_failed();
                                ctrl.rebuild_ui();
                                if ctrl.ivars().window.isVisible()
                                    && let Some(mtm) = MainThreadMarker::new()
                                {
                                    show_alert(
                                        lang.pick(
                                            "MistHub 自更新失败",
                                            "MistHub Self-Update Failed",
                                        ),
                                        &e,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                } else {
                                    eprintln!("MistHub: self-update failed: {e}");
                                }
                                ctrl.terminate_if_window_closed_and_idle();
                            }
                        }
                    }
                });
            });
        });
    }
}
