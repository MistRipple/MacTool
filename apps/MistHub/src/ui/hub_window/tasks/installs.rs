use super::*;

impl HubWindowController {
    pub(in super::super) fn enqueue_all_updatable(&self) {
        let ids: Vec<String> = {
            let specs = self.ivars().catalog.borrow();
            let local = self.ivars().local_apps.borrow();
            let remote = self.ivars().remote_apps.borrow();
            specs
                .iter()
                .filter(|spec| {
                    spec.is_supported_on_host()
                        && spec.supports_verified_direct_install()
                        && matches!(
                            evaluate_app_status(local.get(&spec.id), remote.get(&spec.id)),
                            AppStatus::UpdateAvailable { .. }
                        )
                })
                .map(|s| s.id.clone())
                .collect()
        };
        self.enqueue_batch(ids);
    }

    pub(in super::super) fn enqueue_batch(&self, ids: Vec<String>) {
        if ids.is_empty() || self.app_actions_paused_for_relaunch() {
            return;
        }
        {
            let mut queue = self.ivars().install_queue.borrow_mut();
            let active = self.ivars().active_tasks.borrow();
            for id in ids {
                if !active.contains_key(&id) {
                    queue.enqueue(id);
                }
            }
        }
        self.pump_install_queue();
    }

    pub(super) fn pump_install_queue(&self) {
        let apps_running = !self.ivars().active_tasks.borrow().is_empty();
        let actions_running = !self.ivars().busy_quick_actions.borrow().is_empty();
        loop {
            let job = self
                .ivars()
                .install_queue
                .borrow_mut()
                .next_job(apps_running, actions_running);
            match job {
                Some(InstallJob::App(id)) => {
                    // A registry refresh can delist an app while it is queued.
                    if let Some(spec) = self.find_spec_by_id(&id) {
                        self.launch_install_or_upgrade(spec);
                        return;
                    }
                }
                Some(InstallJob::SelfUpdate(manifest)) => {
                    self.run_misthub_self_update(manifest);
                    return;
                }
                None => return,
            }
        }
    }

    pub(super) fn app_actions_paused_for_relaunch(&self) -> bool {
        self.app_actions_paused_for_relaunch_inner(false)
    }

    pub(super) fn app_actions_paused_for_relaunch_inner(&self, allow_during_waiting: bool) -> bool {
        let phase = self.ivars().install_queue.borrow().phase();
        let paused = match phase {
            SelfUpdatePhase::Idle => false,
            SelfUpdatePhase::Waiting => !allow_during_waiting,
            SelfUpdatePhase::Applying => true,
        };
        if !paused {
            return false;
        }
        let lang = self.ivars().lang.get();
        let msg = match phase {
            SelfUpdatePhase::Waiting => lang.pick(
                "MistHub 已排队等待更新重启，请在当前任务完成并重启后重试",
                "MistHub is queued to update and relaunch. Try again after it restarts.",
            ),
            _ => lang.pick(
                "MistHub 正在更新，请在重启后重试",
                "MistHub is updating. Try again after it relaunches.",
            ),
        };
        self.show_toast(msg, ToastTone::Info);
        true
    }

    pub(in super::super) fn start_install_or_upgrade(&self, spec: ManagedAppSpec) {
        if self.app_actions_paused_for_relaunch() {
            return;
        }
        self.launch_install_or_upgrade(spec);
    }

    pub(super) fn launch_install_or_upgrade(&self, spec: ManagedAppSpec) {
        if self.ivars().install_queue.borrow().phase() == SelfUpdatePhase::Applying
            || self.ivars().active_tasks.borrow().contains_key(&spec.id)
        {
            return;
        }
        self.ivars().install_queue.borrow_mut().remove_app(&spec.id);
        let cancelled = Arc::new(AtomicBool::new(false));
        let is_fresh_install = !self.ivars().local_apps.borrow().contains_key(&spec.id);
        let preverified = self
            .ivars()
            .remote_apps
            .borrow()
            .get(&spec.id)
            .and_then(|r| r.verified_manifest.clone());

        self.ivars().active_tasks.borrow_mut().insert(
            spec.id.clone(),
            ActiveTaskState {
                stage: InstallStage::FetchingManifest,
                cancelled: Arc::clone(&cancelled),
                is_fresh_install,
            },
        );
        ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
        self.rebuild_ui();

        let app_id = spec.id.clone();
        std::thread::spawn(move || {
            install_or_upgrade_app(spec, preverified, cancelled, move |stage| {
                let id_for_ui = app_id.clone();
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_CONTROLLER.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow() {
                            ctrl.handle_install_stage(&id_for_ui, stage);
                        }
                    });
                });
            });
        });
    }

    pub(in super::super) fn handle_install_stage(&self, app_id: &str, stage: InstallStage) {
        let lang = self.ivars().lang.get();
        match stage {
            InstallStage::Downloading {
                received,
                total,
                speed,
            } => {
                if let Some(task) = self.ivars().active_tasks.borrow_mut().get_mut(app_id) {
                    task.stage = InstallStage::Downloading {
                        received,
                        total,
                        speed,
                    };
                }
                if let Some(refs) = self.ivars().live_progress_views.borrow().get(app_id) {
                    refs.bar.setIndeterminate(total == 0);
                    if total > 0 {
                        let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
                        refs.bar.animator().setDoubleValue(pct);
                    }
                    let txt = match lang {
                        Lang::Zh => format!(
                            "正在下载 {} / {} · {}",
                            format_file_size(received),
                            format_file_size(total.max(received)),
                            format_speed(speed)
                        ),
                        Lang::En => format!(
                            "Downloading {} / {} · {}",
                            format_file_size(received),
                            format_file_size(total.max(received)),
                            format_speed(speed)
                        ),
                    };
                    refs.label.setStringValue(&NSString::from_str(&txt));
                }
            }
            InstallStage::FetchingManifest
            | InstallStage::Verifying
            | InstallStage::Extracting
            | InstallStage::Installing
            | InstallStage::PostSetup => {
                if let Some(task) = self.ivars().active_tasks.borrow_mut().get_mut(app_id) {
                    task.stage = stage.clone();
                }
                if let Some(refs) = self.ivars().live_progress_views.borrow().get(app_id) {
                    refs.bar.setIndeterminate(true);
                    unsafe { refs.bar.startAnimation(None) };
                    let txt = stage_label(&stage, lang);
                    refs.label.setStringValue(&NSString::from_str(&txt));
                }
            }
            InstallStage::Completed { version } => {
                let is_fresh_install = self
                    .ivars()
                    .active_tasks
                    .borrow()
                    .get(app_id)
                    .is_some_and(|t| t.is_fresh_install);
                let spec_opt = self.find_spec_by_id(app_id);
                let name = spec_opt
                    .as_ref()
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| app_id.to_string());
                let msg = match lang {
                    Lang::Zh => format!("{name} v{version} 已校验并安装就绪"),
                    Lang::En => format!("{name} v{version} verified and installed"),
                };
                self.rescan_local_state();
                if is_fresh_install
                    && self.ivars().window.isVisible()
                    && let Some(spec) = spec_opt
                    && let Some(script) = spec
                        .audited_scripts
                        .iter()
                        .find(|s| s.post_install_prompt)
                        .cloned()
                {
                    self.prompt_post_install_script(&spec, &script);
                }
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                self.set_feedback_confirmed(&format!("install_done:{app_id}"), None, 1300);
                self.rebuild_ui();
                self.show_toast(&msg, ToastTone::Success);
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
            InstallStage::Cancelled => {
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                self.rebuild_ui();
                self.show_toast(
                    lang.pick("已取消安装任务", "Installation cancelled"),
                    ToastTone::Info,
                );
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
            InstallStage::Failed(err) => {
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                self.rebuild_ui();
                let waiting_to_restart =
                    self.ivars().install_queue.borrow().phase() == SelfUpdatePhase::Waiting;
                if (!waiting_to_restart || self.ivars().window.isVisible())
                    && let Some(mtm) = MainThreadMarker::new()
                {
                    let name = self
                        .find_spec_by_id(app_id)
                        .map(|s| s.name)
                        .unwrap_or_else(|| app_id.to_string());
                    show_alert(
                        &match lang {
                            Lang::Zh => format!("安装 {name} 失败"),
                            Lang::En => format!("Failed to Install {name}"),
                        },
                        &err,
                        NSAlertStyle::Warning,
                        lang.pick("好", "OK"),
                        mtm,
                    );
                } else {
                    eprintln!("MistHub: install failed for {app_id}: {err}");
                }
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
        }
    }
}
