use super::*;
use crate::core::query::{ScopeCountCache, execute_scope_counts};

#[derive(Default)]
pub(super) struct Queue {
    running: bool,
    cache: ScopeCountCache,
}

impl Queue {
    pub(super) fn invalidate(&mut self) {
        self.cache = ScopeCountCache::default();
    }
}

impl SiftoAppController {
    // A replacement sidebar may appear beneath a stationary pointer. AppKit
    // does not guarantee another mouseEntered event before the pointer moves.
    pub(super) fn sync_scope_hover(&self) {
        let (window, rows) = {
            let Ok(views) = self.ivars().views.try_borrow() else {
                return;
            };
            let Some(vw) = views.as_ref() else { return };
            let Some(sb) = &vw.sidebar_live else { return };
            (vw.window.clone(), sb.scope_rows.clone())
        };
        let point = (window.isKeyWindow() && window.isVisible())
            .then(|| window.mouseLocationOutsideOfEventStream());
        for row in rows {
            row.sync_hover(point);
        }
        self.refresh_scope_counts();
    }

    pub(crate) fn refresh_scope_counts(&self) {
        let (selected, hovered, context, total) = {
            let Ok(views) = self.ivars().views.try_borrow() else {
                return;
            };
            let Some(sb) = views.as_ref().and_then(|v| v.sidebar_live.as_ref()) else {
                return;
            };
            let Ok(sess) = self.ivars().session.try_borrow() else {
                return;
            };
            let cfg = self.ivars().config.borrow();
            let selected =
                (!sess.showing_settings).then(|| sb.scope_rows[sess.scope as usize].clone());
            let hovered = sb
                .scope_rows
                .iter()
                .enumerate()
                .find(|(i, row)| {
                    (*i != sess.scope as usize || sess.showing_settings) && row.is_hovered()
                })
                .map(|(i, row)| (i, row.clone()));
            let context = sess.count_context.as_ref().filter(|(opts, _)| {
                opts.query == sess.query
                    && opts.volume_uuid == sess.volume_uuid
                    && opts.show_hidden == cfg.show_hidden
                    && opts.pinyin_enabled == cfg.pinyin_enabled
            });
            let total = context
                .filter(|(opts, _)| opts.scope == sess.scope)
                .map(|_| sess.total_matched);
            let context = context.map(|(opts, now)| (sess.version.clone(), opts.clone(), *now));
            (selected, hovered, context, total)
        };
        if let Some(row) = selected {
            row.set_count(total);
        }
        let Some((version, opts, now)) = context else {
            if self.ivars().scope_counts.borrow().running {
                self.ivars().scope_count_gen.fetch_add(1, Ordering::AcqRel);
            }
            if let Some((_, row)) = hovered {
                row.set_count(None);
            }
            return;
        };
        let Some((index, row)) = hovered else { return };
        let counts = self
            .ivars()
            .scope_counts
            .borrow()
            .cache
            .get(&version, &opts, now);
        row.set_count(counts.map(|c| c[index]));
        let mut queue = self.ivars().scope_counts.borrow_mut();
        if counts.is_some() || queue.running {
            return;
        }
        queue.running = true;
        let mut cache = std::mem::take(&mut queue.cache);
        drop(queue);
        let cancelled = self.ivars().scope_count_gen.clone();
        let seq = cancelled.fetch_add(1, Ordering::AcqRel) + 1;
        let epoch = self.ivars().window_epoch.get();
        mistkit::app::background(
            self.mtm(),
            move || {
                execute_scope_counts(&version, &opts, now, &cancelled, seq, &mut cache);
                cache
            },
            move |cache, _| {
                with_active_controller(|ctrl| {
                    let mut queue = ctrl.ivars().scope_counts.borrow_mut();
                    queue.running = false;
                    if ctrl.ivars().window_epoch.get() == epoch {
                        queue.cache = cache;
                    }
                    drop(queue);
                    // Resolve the current hover, filters and index again. Never
                    // write to the row that happened to start the background job.
                    ctrl.refresh_scope_counts();
                });
            },
        );
    }
}
