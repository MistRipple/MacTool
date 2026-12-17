use super::*;

impl SiftoAppController {
    pub(super) fn rebuild_sidebar(&self) {
        let (_, win_h) = self.current_window_size();
        let sidebar_host = {
            let guard = self.ivars().views.borrow();
            let Some(ref vw) = *guard else {
                return;
            };
            vw.sidebar_host.clone()
        };
        let (volumes, total_indexed) = {
            let eng = self.ivars().index.view();
            (eng.volume_summaries(), eng.total_live_nodes())
        };
        let sess = self.ivars().session.borrow();
        let state = SidebarRenderState {
            lang: current_lang(),
            showing_settings: sess.showing_settings,
            active_scope: sess.scope,
            active_volume_uuid: sess.volume_uuid.as_deref(),
            volumes: &volumes,
            total_indexed,
            phys_footprint_bytes: current_phys_footprint_bytes(),
            scanning: self.ivars().index.scanning.load(Ordering::Relaxed),
            scanning_nodes: self.ivars().index.scanned.load(Ordering::Relaxed),
            index_feedback: &sess.index_feedback,
            fsevents_active: self.ivars().index.watching.load(Ordering::Acquire),
            has_fda: self.ivars().index.access.load(Ordering::Acquire),
            win_height: win_h,
            incomplete: self.ivars().index.incomplete.load(Ordering::Acquire),
            volume_offset: self
                .ivars()
                .views
                .borrow()
                .as_ref()
                .and_then(|vw| vw.sidebar_live.as_ref())
                .map_or(0.0, |live| {
                    live.volume_scroll.contentView().bounds().origin.y
                }),
        };
        let target: &AnyObject = self;
        let live = render_sidebar(&sidebar_host, &state, target, self.mtm());
        drop(sess);
        if let Ok(mut guard) = self.ivars().views.try_borrow_mut()
            && let Some(ref mut vw) = *guard
        {
            vw.sidebar_live = Some(live);
        }
        self.sync_scope_hover();
    }

    /// gliding smoothly without tearing down subviews or resetting native `NSProgressIndicator`s.
    pub(super) fn update_scan_progress_live(&self) {
        let lang = current_lang();
        let nodes = self.ivars().index.scanned.load(Ordering::Relaxed);
        let scanning = self.ivars().index.scanning.load(Ordering::Relaxed);
        let footprint_mib = current_phys_footprint_bytes() as f64 / (1024.0 * 1024.0);
        let Ok(guard) = self.ivars().views.try_borrow() else {
            return;
        };
        let Some(ref vw) = *guard else {
            return;
        };
        if let Some(ref sb) = vw.sidebar_live {
            if scanning && nodes > 0 {
                sb.count_label.setStringValue(&ns(&format!(
                    "{} {}",
                    format_thousands(nodes as u64),
                    lang.pick("项…", "…")
                )));
            }
            if footprint_mib > 0.1 {
                sb.mem_label
                    .setStringValue(&ns(&format!("{footprint_mib:.0} MiB")));
            }
        }
        if let Some(ref sl) = vw.settings_live
            && scanning
        {
            let text = if nodes > 0 {
                format!(
                    "{} · {} {}",
                    lang.pick("正在重新扫描存储卷", "Rescanning volumes"),
                    format_thousands(nodes as u64),
                    lang.pick("项…", "items…")
                )
            } else {
                lang.pick("正在重新扫描存储卷…", "Rescanning volumes…")
                    .to_string()
            };
            sl.rebuild_sub_label.setStringValue(&ns(&text));
        }
    }

    /// Update progress in place so the search field keeps its focus.
    pub(super) fn set_index_feedback(&self, state: InlineFeedbackState) {
        self.ivars().session.borrow_mut().index_feedback = state.clone();
        let lang = current_lang();
        let scanning = matches!(state, InlineFeedbackState::Loading);
        let has_fda = self.ivars().index.access.load(Ordering::Acquire);
        let fsevents_active = self.ivars().index.watching.load(Ordering::Acquire);
        let (total_indexed, vol_count, snapshot_bytes) = {
            let eng = self.ivars().index.view();
            (
                eng.total_live_nodes(),
                eng.volumes.len(),
                eng.total_snapshot_bytes(),
            )
        };
        let footprint = current_phys_footprint_bytes();

        let Ok(guard) = self.ivars().views.try_borrow() else {
            return;
        };
        let Some(ref vw) = *guard else {
            return;
        };
        if let Some(ref slot) = vw.toolbar_refresh_slot {
            slot.apply_state(&state);
        }
        if let Some(ref sb) = vw.sidebar_live {
            sb.status_dot_slot.apply_state(&state);
            if scanning {
                sb.scanning_bar.setHidden(false);
                unsafe { sb.scanning_bar.startAnimation(None) };
                sb.status_label
                    .setStringValue(&ns(lang.pick("正在重建磁盘索引…", "Rebuilding index…")));
            } else {
                unsafe { sb.scanning_bar.stopAnimation(None) };
                sb.scanning_bar.setHidden(true);

                sb.count_label.setStringValue(&ns(&format!(
                    "{} {}",
                    format_thousands(total_indexed),
                    lang.pick("项", "items")
                )));
                let mem_mib = footprint as f64 / (1024.0 * 1024.0);
                if mem_mib > 0.1 {
                    sb.mem_label
                        .setStringValue(&ns(&format!("{mem_mib:.0} MiB")));
                }
                let st = if self.ivars().index.incomplete.load(Ordering::Acquire) {
                    lang.pick("索引不完整 · 查看设置", "Incomplete · Settings")
                } else if matches!(state, InlineFeedbackState::Confirmed { .. }) {
                    lang.pick("索引重建已完成", "Index rebuilt")
                } else if !has_fda {
                    lang.pick("部分受限 · 点设置授权", "Limited access")
                } else if fsevents_active {
                    lang.pick("正在同步文件变化", "Live sync")
                } else {
                    lang.pick("本地快照就绪", "Snapshot ready")
                };
                sb.status_label.setStringValue(&ns(st));
            }
        }
        if let Some(ref sl) = vw.settings_live {
            sl.rebuild_slot.apply_state(&state);
            let desc = if scanning {
                lang.pick("正在重新扫描存储卷…", "Rescanning volumes…")
                    .to_string()
            } else {
                crate::ui::settings::index_summary(
                    total_indexed,
                    vol_count,
                    snapshot_bytes,
                    self.ivars().index.incomplete.load(Ordering::Acquire),
                    lang,
                )
            };
            sl.rebuild_sub_label.setStringValue(&ns(&desc));
        }
    }

    pub(super) fn confirm_index_feedback_temporarily(&self, label: String) {
        let seq = self.ivars().feedback_seq.get().wrapping_add(1);
        self.ivars().feedback_seq.set(seq);
        self.set_index_feedback(InlineFeedbackState::Confirmed {
            seq,
            label: Some(label),
        });
        schedule_main(2200, move |ctrl| {
            let matches_seq = matches!(
                ctrl.ivars().session.borrow().index_feedback,
                InlineFeedbackState::Confirmed { seq: cur, .. } if cur == seq
            );
            if matches_seq && !ctrl.ivars().index.scanning.load(Ordering::Relaxed) {
                ctrl.set_index_feedback(InlineFeedbackState::Idle);
            }
        });
    }

    pub(super) fn set_update_feedback(&self, state: InlineFeedbackState, subtitle: String) {
        {
            let mut sess = self.ivars().session.borrow_mut();
            sess.update_feedback = state.clone();
            sess.update_status = subtitle.clone();
        }
        let Ok(guard) = self.ivars().views.try_borrow() else {
            return;
        };
        let Some(ref vw) = *guard else {
            return;
        };
        if let Some(ref sl) = vw.settings_live {
            sl.update_slot.apply_state(&state);
            let sub = if subtitle.is_empty() {
                format!(
                    "Sifto v{} · MistRipple Native macOS (Rust + AppKit)",
                    env!("CARGO_PKG_VERSION")
                )
            } else {
                subtitle
            };
            sl.update_sub_label.setStringValue(&ns(&sub));
        }
    }

    /// File events change counts, not the controls, their actions or their focus.
    fn update_index_labels(&self, index: &IndexEngine) {
        let mut views = self.ivars().views.borrow_mut();
        let Some(vw) = views.as_mut() else {
            return;
        };
        let lang = current_lang();
        let total = index.total_live_nodes();
        let update = |label: &NSTextField, text: String| {
            let value = ns(&text);
            if label.stringValue() != value {
                label.setStringValue(&value);
            }
        };
        if let Some(sb) = &mut vw.sidebar_live {
            update(
                &sb.count_label,
                format!("{} {}", format_thousands(total), lang.pick("项", "items")),
            );
            let mib = current_phys_footprint_bytes() as f64 / 1048576.0;
            if mib > 0.1 {
                update(&sb.mem_label, format!("{mib:.0} MiB"));
            }
            for ((button, count), vol) in sb.volume_buttons.iter_mut().zip(&index.volumes) {
                if *count != vol.meta.node_count {
                    *count = vol.meta.node_count;
                    button.setToolTip(Some(&ns(&crate::ui::sidebar::volume_tip(&vol.meta, lang))));
                }
            }
        }
        if let Some(sl) = &mut vw.settings_live {
            update(
                &sl.rebuild_sub_label,
                crate::ui::settings::index_summary(
                    total,
                    index.volumes.len(),
                    index.total_snapshot_bytes(),
                    self.ivars().index.incomplete.load(Ordering::Acquire),
                    lang,
                ),
            );
            for ((label, count), vol) in sl
                .volume_labels
                .iter_mut()
                .zip(index.volumes.iter().filter(|v| v.meta.online))
            {
                if *count != vol.meta.node_count {
                    *count = vol.meta.node_count;
                    let value = ns(&crate::ui::settings::volume_detail(&vol.meta, lang));
                    label.setStringValue(&value);
                    label.setToolTip(Some(&value));
                }
            }
        }
    }

    fn results_visible(&self) -> bool {
        self.ivars().views.borrow().as_ref().is_some_and(|vw| {
            vw.window.isVisible()
                && !vw.window.isMiniaturized()
                && vw
                    .window
                    .occlusionState()
                    .contains(objc2_app_kit::NSWindowOcclusionState::Visible)
        })
    }

    pub(super) fn resume_visible_results(&self) {
        let visible = self.results_visible();
        let changed = self.ivars().index.set_visible(visible);
        if visible && (self.ivars().deferred_refresh.replace(false) || changed) {
            self.update_index_labels(&self.ivars().index.view());
            self.request_live_refresh_after_scroll_idle();
        }
    }

    fn refresh_data(&self) {
        if self.ivars().views.borrow().is_none() {
            return;
        }
        if !self.results_visible() {
            self.ivars().deferred_refresh.set(true);
            return;
        }
        self.ivars().deferred_refresh.set(false);
        self.update_index_labels(&self.ivars().index.view());
        self.request_live_refresh_after_scroll_idle();
    }

    pub(super) fn request_live_refresh_after_scroll_idle(&self) {
        let (is_settings, is_empty_query) = {
            let sess = self.ivars().session.borrow();
            (sess.showing_settings, sess.query.trim().is_empty())
        };
        if self.ivars().views.borrow().is_none() || is_settings {
            return;
        }
        if !self.results_visible() {
            self.ivars().deferred_refresh.set(true);
            return;
        }
        // An in-flight search already checks the latest published version on completion.
        if self.ivars().search.borrow().running
            || self.ivars().session.borrow().version.generation()
                == self.ivars().index.view().generation()
        {
            return;
        }
        let scroll_wait_ms = self
            .ivars()
            .last_scroll_at
            .get()
            .and_then(|t| Duration::from_millis(1500).checked_sub(t.elapsed()))
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let min_interval_ms = if is_empty_query { 1000 } else { 500 };
        let rate_wait_ms = self
            .ivars()
            .last_live_refresh_at
            .get()
            .and_then(|t| Duration::from_millis(min_interval_ms).checked_sub(t.elapsed()))
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let wait_ms = scroll_wait_ms.max(rate_wait_ms);
        if wait_ms > 0 {
            if !self.ivars().live_refresh_pending.replace(true) {
                let epoch = self.ivars().window_epoch.get();
                schedule_main(wait_ms.max(250), move |ctrl| {
                    if ctrl.ivars().window_epoch.get() != epoch {
                        return;
                    }
                    ctrl.ivars().live_refresh_pending.set(false);
                    ctrl.request_live_refresh_after_scroll_idle();
                });
            }
            return;
        }
        self.ivars().last_live_refresh_at.set(Some(Instant::now()));
        self.dispatch_search(false);
    }

    pub(super) fn bootstrap_index_async(&self) {
        self.ivars()
            .index
            .start(self.ivars().config.borrow().clone(), |notice| {
                DispatchQueue::main().exec_async(move || {
                    with_active_controller(|ctrl| ctrl.index_notice(notice));
                });
            });
    }
    pub(super) fn change_scope(&self, edit: impl FnOnce(&mut AppConfig)) {
        let mut cfg = self.ivars().config.borrow_mut();
        edit(&mut cfg);
        cfg.save();
        drop(cfg);
        self.ivars().session.borrow_mut().volume_uuid = None;
        self.request_index(Request::Settings);
        self.rebuild_content_pane();
    }
    pub(super) fn request_index(&self, request: Request) {
        self.set_index_feedback(InlineFeedbackState::Loading);
        self.ivars()
            .index
            .request(self.ivars().config.borrow().clone(), request);
    }
    pub(super) fn index_notice(&self, notice: Notice) {
        if matches!(notice, Notice::Progress) {
            self.update_scan_progress_live();
            return;
        }
        if matches!(notice, Notice::Changed) {
            self.refresh_data();
            return;
        }
        let lang = current_lang();
        let scanning = self.ivars().index.scanning.load(Ordering::Acquire);
        if let Notice::Finished { scanned, failed } = notice {
            if failed {
                self.set_index_feedback(InlineFeedbackState::Idle);
                self.show_toast(
                    lang.pick(
                        "部分索引未更新，请检查存储卷和访问权限",
                        "Index incomplete. Check volumes and permissions.",
                    ),
                    ToastTone::Warning,
                );
            } else if scanned {
                self.confirm_index_feedback_temporarily(lang.pick("已完成", "Done").into());
            } else {
                self.set_index_feedback(InlineFeedbackState::Idle);
            }
        } else if scanning {
            self.set_index_feedback(InlineFeedbackState::Loading);
        }
        if self.ivars().views.borrow().is_none() {
            return;
        }
        let current = self.ivars().index.view();
        let mut session = self.ivars().session.borrow_mut();
        if session
            .volume_uuid
            .as_ref()
            .is_some_and(|u| !current.volumes.iter().any(|v| &v.meta.uuid == u))
        {
            session.volume_uuid = None;
        }
        let settings = session.showing_settings;
        drop(session);
        self.rebuild_sidebar();
        if settings {
            self.rebuild_content_pane();
        } else if matches!(notice, Notice::Finished { .. }) || scanning {
            self.dispatch_search(false);
        } else {
            self.request_live_refresh_after_scroll_idle();
        }
    }
}
