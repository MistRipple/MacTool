mod app_actions;
mod authentication;
mod installs;
mod maintenance;
mod self_update;
mod submission;

use super::*;

/// Ensures very fast background tasks (< 100ms) remain in the native spinning Loading state
/// for at least ~420ms so users clearly perceive the action ran without a jarring sub-frame flash.
fn ensure_min_loading_ms(started: std::time::Instant, min_ms: u64) {
    let min_dur = Duration::from_millis(min_ms);
    let elapsed = started.elapsed();
    if elapsed < min_dur {
        std::thread::sleep(min_dur - elapsed);
    }
}

impl HubWindowController {
    pub(super) fn feedback_state(&self, key: &str) -> InlineFeedbackState {
        self.ivars()
            .inline_feedback
            .borrow()
            .get(key)
            .cloned()
            .unwrap_or(InlineFeedbackState::Idle)
    }

    pub(super) fn register_feedback_slot(&self, key: &str, slot: &Retained<InlineFeedbackSlot>) {
        self.ivars()
            .feedback_slots
            .borrow_mut()
            .entry(key.to_string())
            .or_default()
            .push(slot.clone());
    }

    pub(super) fn register_feedback_subtitle(
        &self,
        key: &str,
        label: &Retained<NSTextField>,
        idle_text: String,
        loading_text: String,
    ) {
        self.ivars()
            .feedback_subtitles
            .borrow_mut()
            .entry(key.to_string())
            .or_default()
            .push((label.clone(), idle_text, loading_text));
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn mount_three_state_capsule(
        &self,
        parent: &NSView,
        key: &str,
        idle_title: &str,
        frame: CGRect,
        tone: CapsuleTone,
        font_size: f64,
        tag: isize,
        enabled: bool,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) {
        let state = self.feedback_state(key);
        let slot = InlineFeedbackSlot::new_capsule(
            idle_title, frame, tone, font_size, tag, enabled, &state, target, action, mtm,
        );
        parent.addSubview(&slot);
        self.register_feedback_slot(key, &slot);
    }

    fn apply_feedback_visuals(&self, key: &str, state: &InlineFeedbackState) {
        if let Some(slots) = self.ivars().feedback_slots.borrow().get(key) {
            for slot in slots {
                slot.apply_state(state);
            }
        }
        if let Some(subs) = self.ivars().feedback_subtitles.borrow().get(key) {
            let is_loading = matches!(state, InlineFeedbackState::Loading);
            for (lbl, idle_txt, loading_txt) in subs {
                let txt = if is_loading { loading_txt } else { idle_txt };
                lbl.setStringValue(&NSString::from_str(txt));
            }
        }
    }

    pub(super) fn set_feedback_loading(&self, key: &str) {
        let state = InlineFeedbackState::Loading;
        self.ivars()
            .inline_feedback
            .borrow_mut()
            .insert(key.to_string(), state.clone());
        self.apply_feedback_visuals(key, &state);
    }

    pub(super) fn clear_feedback(&self, key: &str) {
        self.ivars().inline_feedback.borrow_mut().remove(key);
        self.apply_feedback_visuals(key, &InlineFeedbackState::Idle);
    }

    /// Transitions a feedback slot to its green `Confirmed` state purely in-place (`setHidden`,
    /// zero page rebuild) and auto-restores to `Idle` after `restore_ms` using a monotonic
    /// sequence counter to prevent overlapping-click races.
    pub(super) fn set_feedback_confirmed(&self, key: &str, label: Option<String>, restore_ms: u64) {
        let seq = self.ivars().feedback_gen.get().wrapping_add(1);
        self.ivars().feedback_gen.set(seq);
        let state = InlineFeedbackState::Confirmed { seq, label };
        self.ivars()
            .inline_feedback
            .borrow_mut()
            .insert(key.to_string(), state.clone());
        self.apply_feedback_visuals(key, &state);

        let key_owned = key.to_string();
        let when = DispatchTime::NOW.time((restore_ms as i64) * 1_000_000);
        let _ = DispatchQueue::main().after(when, move || {
            ACTIVE_CONTROLLER.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    let should_clear = matches!(
                        ctrl.ivars().inline_feedback.borrow().get(&key_owned),
                        Some(InlineFeedbackState::Confirmed { seq: s, .. }) if *s == seq
                    );
                    if should_clear {
                        ctrl.ivars().inline_feedback.borrow_mut().remove(&key_owned);
                        ctrl.apply_feedback_visuals(&key_owned, &InlineFeedbackState::Idle);
                    }
                }
            });
        });
    }

    pub(super) fn clear_store_cache_async(&self) {
        if matches!(
            self.feedback_state("clear_cache"),
            InlineFeedbackState::Loading
        ) {
            return;
        }
        self.set_feedback_loading("clear_cache");

        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let res = clear_store_cache();
            ensure_min_loading_ms(started, 420);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok(freed) => {
                                clear_app_icon_cache();
                                ctrl.set_feedback_confirmed(
                                    "clear_cache",
                                    Some(lang.pick("✓ 已清理", "✓ Cleared").to_string()),
                                    1350,
                                );
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "已清理商店缓存，共释放 {}",
                                            format_file_size(freed)
                                        ),
                                        Lang::En => format!(
                                            "Cleared store cache ({} freed)",
                                            format_file_size(freed)
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            }
                            Err(e) => {
                                ctrl.clear_feedback("clear_cache");
                                if let Some(mtm) = MainThreadMarker::new() {
                                    show_alert(
                                        lang.pick("清理缓存失败", "Failed to Clear Cache"),
                                        &e,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                }
                            }
                        }
                    }
                });
            });
        });
    }
    pub(super) fn apply_inspected_local_app_bundle(&self, path: &std::path::Path) {
        let lang = self.ivars().lang.get();
        let info = match inspect_app_bundle_for_submission(path) {
            Ok(i) => i,
            Err(err) => {
                self.show_toast(&err, ToastTone::Warning);
                return;
            }
        };

        let existing = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .find(|s| s.bundle_id.eq_ignore_ascii_case(&info.bundle_id))
            .map(|s| s.name.clone());

        let mut draft = self.capture_submit_draft();
        draft.bundle_id = info.bundle_id.clone();
        draft.app_bundle_name = info.bundle_name.clone();
        if draft.name.trim().is_empty() || self.ivars().selected_repo_idx.get().is_none() {
            draft.name = info.display_name.clone();
        }
        *self.ivars().submit_draft.borrow_mut() = draft;
        *self.ivars().last_inspected_app.borrow_mut() =
            Some(format!("{} · {}", info.bundle_name, info.bundle_id));

        let sign_note = if info.is_signed {
            lang.pick("签名有效", "Signed")
        } else {
            lang.pick("未签名或签名异常", "Unsigned")
        };
        let ext_note = match (&info.finder_sync_ext_id, lang) {
            (Some(eid), Lang::Zh) => format!(" · 访达扩展 {eid}"),
            (Some(eid), Lang::En) => format!(" · FinderSync {eid}"),
            (None, _) => String::new(),
        };
        let min_note = match (&info.min_macos, lang) {
            (Some(v), Lang::Zh) => format!(" · macOS {v}+"),
            (Some(v), Lang::En) => format!(" · macOS {v}+"),
            (None, _) => String::new(),
        };

        let summary = if let Some(ref listed_name) = existing {
            match lang {
                Lang::Zh => format!(
                    "已读取 {}（{}），但该 Bundle ID 已上架为「{listed_name}」，提交时将被防重拦截",
                    info.bundle_name, info.bundle_id
                ),
                Lang::En => format!(
                    "Read {} ({}), but this Bundle ID is already listed as {listed_name}",
                    info.bundle_name, info.bundle_id
                ),
            }
        } else {
            match lang {
                Lang::Zh => format!(
                    "✓ 已读取 {} · Bundle ID: {} · v{}（{sign_note}{min_note}{ext_note}）",
                    info.bundle_name, info.bundle_id, info.version
                ),
                Lang::En => format!(
                    "✓ Inspected {} · Bundle ID: {} · v{} ({sign_note}{min_note}{ext_note})",
                    info.bundle_name, info.bundle_id, info.version
                ),
            }
        };

        *self.ivars().last_release_probe.borrow_mut() = Some(summary.clone());
        self.rebuild_ui();
        self.show_toast(
            &summary,
            if existing.is_some() {
                ToastTone::Warning
            } else {
                ToastTone::Success
            },
        );
    }

    pub(super) fn run_health_scan_async(&self, interactive: bool) {
        if self.ivars().is_scanning_health.get() {
            return;
        }
        self.ivars().is_scanning_health.set(true);
        if interactive {
            self.set_feedback_loading("health_scan");
        }
        let specs = self.ivars().catalog.borrow().clone();
        let local_map = self.ivars().local_apps.borrow().clone();

        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let reports = diagnose_all_installed_apps(&specs, &local_map);
            if interactive {
                ensure_min_loading_ms(started, 420);
            }
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().is_scanning_health.set(false);
                        let unhealthy = reports.iter().filter(|r| !r.is_healthy()).count();
                        let total = reports.len();
                        *ctrl.ivars().health_reports.borrow_mut() = reports;
                        if interactive {
                            let lang = ctrl.ivars().lang.get();
                            ctrl.set_feedback_confirmed(
                                "health_scan",
                                Some(lang.pick("✓ 已完成", "✓ Done").to_string()),
                                1350,
                            );
                            if ctrl.ivars().active_tab.get() == NavTab::Settings {
                                ctrl.rebuild_ui();
                            }
                            if unhealthy == 0 {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检测完成：共 {total} 款已安装应用，全部可正常打开"
                                        ),
                                        Lang::En => format!(
                                            "Scan complete: all {total} installed app(s) are healthy"
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检测到 {unhealthy} 款应用存在隔离标记或签名异常，可一键修复"
                                        ),
                                        Lang::En => format!(
                                            "Found {unhealthy} app(s) with quarantine or signature issues"
                                        ),
                                    },
                                    ToastTone::Warning,
                                );
                            }
                        } else if ctrl.ivars().active_tab.get() == NavTab::Settings {
                            ctrl.rebuild_ui();
                        }
                    }
                });
            });
        });
    }

    pub(super) fn sync_search_placeholder(&self) {
        let lang = self.ivars().lang.get();
        let placeholder = lang.pick("搜索", "Search");
        self.ivars()
            .search_field
            .setPlaceholderString(Some(&NSString::from_str(placeholder)));
    }

    pub(super) fn on_search_changed(&self) {
        let query = self.ivars().search_field.stringValue().to_string();
        let changed = {
            let mut q = self.ivars().search_query.borrow_mut();
            if *q == query {
                false
            } else {
                *q = query;
                true
            }
        };
        if !changed {
            return;
        }
        *self.ivars().selected_detail_app_id.borrow_mut() = None;
        if !self.ivars().search_query.borrow().trim().is_empty()
            && matches!(
                self.ivars().active_tab.get(),
                NavTab::Settings | NavTab::Submit
            )
        {
            self.ivars().active_tab.set(NavTab::Featured);
            if let Some(mtm) = MainThreadMarker::new() {
                self.build_sidebar_nav(mtm);
            }
        }
        if let Some(mtm) = MainThreadMarker::new() {
            self.ivars().live_progress_views.borrow_mut().clear();
            self.ivars().feedback_slots.borrow_mut().clear();
            self.ivars().feedback_subtitles.borrow_mut().clear();
            self.build_content(mtm);
        }
    }

    pub(super) fn mark_quick_action_busy(&self, app_id: &str) -> bool {
        self.mark_quick_action_busy_inner(app_id, false)
    }

    fn mark_quick_action_busy_inner(&self, app_id: &str, allow_during_waiting: bool) -> bool {
        if self.app_actions_paused_for_relaunch_inner(allow_during_waiting) {
            return false;
        }
        let inserted = self
            .ivars()
            .busy_quick_actions
            .borrow_mut()
            .insert(app_id.to_string());
        if inserted {
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
            self.rebuild_ui();
        }
        inserted
    }

    fn release_quick_action_busy(&self, app_id: &str) {
        if self.ivars().busy_quick_actions.borrow_mut().remove(app_id) {
            ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn finalize_quick_action(&self) {
        if self.ivars().install_queue.borrow().phase() == SelfUpdatePhase::Waiting {
            self.pump_install_queue();
        }
        self.terminate_if_window_closed_and_idle();
    }

    pub(super) fn show_toast(&self, text: &str, tone: ToastTone) {
        let next_gen = self.ivars().toast_gen.get().wrapping_add(1);
        self.ivars().toast_gen.set(next_gen);
        *self.ivars().toast.borrow_mut() = Some(ToastState {
            text: text.to_string(),
            tone,
            generation: next_gen,
        });
        if let Some(mtm) = MainThreadMarker::new() {
            self.render_toast(mtm);
        }

        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(3800));
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow()
                        && ctrl.ivars().toast_gen.get() == next_gen
                    {
                        *ctrl.ivars().toast.borrow_mut() = None;
                        if let Some(mtm) = MainThreadMarker::new() {
                            ctrl.render_toast(mtm);
                        }
                    }
                });
            });
        });
    }

    pub(super) fn render_toast(&self, mtm: MainThreadMarker) {
        let host = &self.ivars().toast_host;
        clear_subviews(host);
        let state = self.ivars().toast.borrow().clone();
        if let Some(t) = state {
            let _ = t.generation;
            let (pane_w, _, _, _) = self.content_metrics();
            let pill = make_floating_toast(&t.text, t.tone, pane_w, 4.0, mtm);
            host.addSubview(&pill);
            host.setHidden(false);
        } else {
            host.setHidden(true);
        }
    }

    pub fn refresh_all_async(&self, interactive: bool) {
        if self.ivars().is_refreshing.get() {
            return;
        }
        self.ivars().is_refreshing.set(true);
        self.set_feedback_loading("refresh_all");
        self.rescan_local_state();

        let (ver, build, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let snap = fetch_all_updates_concurrent(ver, build);
            // Zero-fork native local scan on background thread (0ms main-thread disk I/O)
            let scanned_local = scan_local_apps(&snap.catalog);
            if interactive {
                ensure_min_loading_ms(started, 420);
            }
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        *ctrl.ivars().catalog.borrow_mut() = snap.catalog;
                        *ctrl.ivars().remote_apps.borrow_mut() = snap.remote_apps;
                        *ctrl.ivars().local_apps.borrow_mut() = scanned_local;
                        ctrl.ivars().synced_registry.set(snap.synced_registry);
                        ctrl.ivars().verified_manifests.set(snap.verified_manifests);
                        let offer = match snap.self_update {
                            SelfUpdateCheckResult::UpdateAvailable(m) => Some(m),
                            _ => None,
                        };
                        ctrl.ivars()
                            .install_queue
                            .borrow_mut()
                            .offer_self_update(offer);
                        ctrl.ivars().is_refreshing.set(false);
                        clear_app_icon_cache();

                        if interactive {
                            let lang = ctrl.ivars().lang.get();
                            let (installed, updatable) = ctrl.count_summary();
                            let has_self = ctrl.ivars().install_queue.borrow().manifest().is_some();
                            let total_updates = updatable + usize::from(has_self);
                            if total_updates > 0 {
                                ctrl.set_feedback_confirmed(
                                    "refresh_all",
                                    Some(lang.pick("✓ 已完成", "✓ Done").to_string()),
                                    1350,
                                );
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => {
                                            format!("检查完成：发现 {total_updates} 项软件可更新")
                                        }
                                        Lang::En => format!(
                                            "Check complete: {total_updates} update(s) available"
                                        ),
                                    },
                                    ToastTone::Info,
                                );
                            } else if snap.synced_registry || snap.verified_manifests > 0 {
                                ctrl.set_feedback_confirmed(
                                    "refresh_all",
                                    Some(lang.pick("✓ 已最新", "✓ Up to Date").to_string()),
                                    1350,
                                );
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检查完成：已安装的 {installed} 款工具均为最新版本"
                                        ),
                                        Lang::En => format!(
                                            "All {installed} installed tool(s) are up to date"
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                ctrl.clear_feedback("refresh_all");
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    lang.pick(
                                        "网络不可达，暂时显示本地缓存状态",
                                        "Network unreachable; showing local status",
                                    ),
                                    ToastTone::Warning,
                                );
                            }
                        } else {
                            ctrl.clear_feedback("refresh_all");
                            ctrl.rebuild_ui();
                        }
                    }
                });
            });
        });
    }

    pub(super) fn rescan_local_state(&self) {
        let specs = self.ivars().catalog.borrow().clone();
        let local = scan_local_apps(&specs);
        *self.ivars().local_apps.borrow_mut() = local;
    }

    pub(super) fn app_by_tag(&self, tag: isize) -> Option<ManagedAppSpec> {
        let idx = usize::try_from(tag).ok()?;
        self.ivars().catalog.borrow().get(idx).cloned()
    }

    pub(super) fn find_spec_by_id(&self, id: &str) -> Option<ManagedAppSpec> {
        self.ivars()
            .catalog
            .borrow()
            .iter()
            .find(|s| s.id == id)
            .cloned()
    }

    pub(super) fn count_summary(&self) -> (usize, usize) {
        let specs = self.ivars().catalog.borrow();
        let local = self.ivars().local_apps.borrow();
        let remote = self.ivars().remote_apps.borrow();
        let mut installed = 0usize;
        let mut updatable = 0usize;
        for spec in specs.iter() {
            match evaluate_app_status(local.get(&spec.id), remote.get(&spec.id)) {
                AppStatus::NotInstalled => {}
                AppStatus::Unknown | AppStatus::UpToDate => installed += 1,
                AppStatus::UpdateAvailable { .. } => {
                    installed += 1;
                    updatable += 1;
                }
            }
        }
        (installed, updatable)
    }

    pub(super) fn terminate_if_window_closed_and_idle(&self) {
        if !has_active_tasks()
            && !self.ivars().window.isVisible()
            && let Some(mtm) = MainThreadMarker::new()
        {
            NSApplication::sharedApplication(mtm).terminate(None);
        }
    }

    // -----------------------------------------------------------------------
    // Authentic Apple Mac App Store Rendering
    // -----------------------------------------------------------------------
}
