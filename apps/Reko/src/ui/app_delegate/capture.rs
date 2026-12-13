use super::*;
pub(super) fn is_recording_paused(st: &AppState) -> bool {
    st.manually_paused.get()
        || st
            .pause_until
            .get()
            .is_some_and(|until| Instant::now() < until)
}

pub(super) fn expire_pause(deadline: &Cell<Option<Instant>>, now: Instant) -> bool {
    if deadline.get().is_some_and(|until| now >= until) {
        deadline.set(None);
        return true;
    }
    false
}

pub(super) fn schedule_poll_timer(st: &Rc<AppState>, interval: f64) {
    if let Some(old) = st.poll_timer.borrow_mut().take() {
        old.invalidate();
    }
    st.current_poll_interval.set(interval);

    let weak = Rc::downgrade(st);
    let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
        let Some(state) = weak.upgrade() else { return };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };

        let captured = poll_pasteboard_now(&state, false, mtm);

        // Refresh UI if background Vision OCR completed a new image while panel is visible
        let ocr_seq = state.ocr_worker.completed_seq();
        if ocr_seq != state.last_ocr_seq.get() {
            state.last_ocr_seq.set(ocr_seq);
            if state.panel_visible.get() {
                reload_panel_data(&state, mtm);
            }
            refresh_settings_if_open(&state, mtm);
        }

        // Adaptive low-power backoff: 0.35s active -> 0.75s idle -> 1.5s deep idle
        let idle_secs = state.last_activity_at.borrow().elapsed().as_secs();
        let desired = if captured || state.panel_visible.get() || idle_secs < 30 {
            0.35
        } else if idle_secs < 300 {
            0.75
        } else {
            1.50
        };
        if (desired - state.current_poll_interval.get()).abs() > 0.05 {
            schedule_poll_timer(&state, desired);
        }
    });

    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(interval, true, &block) };
    timer.setTolerance(interval * 0.3);
    *st.poll_timer.borrow_mut() = Some(timer);
}

/// Checks `NSPasteboard.changeCount` (zero-allocation fast path) and ingests new copies.
pub(super) fn poll_pasteboard_now(st: &Rc<AppState>, force: bool, mtm: MainThreadMarker) -> bool {
    let cc = current_change_count();
    if expire_pause(&st.pause_until, Instant::now()) {
        // A change since the last tick may still have happened during the pause.
        st.last_change_count.set(cc);
        st.capture_boundary.workspace_changed(cc);
        if let Some(cb) = st.sync_menu_cb.borrow().as_ref() {
            cb(mtm);
        }
        return false;
    }
    if !force && cc == st.last_change_count.get() && !st.capture_boundary.awaiting_recheck(cc) {
        return false;
    }
    st.last_change_count.set(cc);
    if is_recording_paused(st) || is_self_write(cc) {
        return false;
    }

    let settings = st.settings.borrow().clone();
    let capture = || -> Result<_, String> {
        let guard = st.blobs.lock_writes().map_err(|e| e.to_string())?;
        let Some(input) = capture_current_pasteboard(&guard, &settings, cc, &st.capture_boundary)?
        else {
            return Ok(None);
        };
        let (id, _) = st.db.upsert_item(&input)?;
        Ok(Some((id, input.kind)))
    };
    let (item_id, kind) = match capture() {
        Ok(Some(item)) => item,
        Ok(None) => return false,
        Err(error) => {
            show_hud(
                st,
                &format!(
                    "{} · {error}",
                    current_lang(st).t("未保存剪贴板记录", "Clipboard capture failed")
                ),
                mtm,
            );
            return false;
        }
    };

    *st.last_activity_at.borrow_mut() = Instant::now();

    // Enforce retention limits & orphan blob GC
    if let Err(error) = enforce_retention(&st.db, &st.blobs, &settings) {
        eprintln!("Reko history cleanup: {error}");
    }

    // Trigger low-priority background Vision OCR for newly captured images
    if kind == ClipKind::Image && settings.ocr_enabled {
        st.ocr_worker.nudge();
    }

    // If Paste Stack recording is active, auto-enqueue newly copied item!
    {
        let mut stack = st.paste_stack.borrow_mut();
        if stack.active {
            stack.push(item_id);
            let len = stack.len();
            let order = stack.order;
            drop(stack);
            if let Some(ref bar) = *st.stack_bar.borrow() {
                bar.update(true, len, order, current_lang(st), current_theme(st), mtm);
            }
            show_hud(
                st,
                &match current_lang(st) {
                    Lang::Zh => format!("已加入粘贴队列（共 {len} 项）"),
                    Lang::En => format!("Added to Paste Stack ({len})"),
                },
                mtm,
            );
        }
    }

    if st.panel_visible.get() {
        reload_panel_data(st, mtm);
    }
    true
}
