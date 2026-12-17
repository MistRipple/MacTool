use super::*;
use crate::core::query::INITIAL_RESULTS;

/// At most one active query and one pending request. Replaced input cancels
/// the active search without blocking the AppKit thread on a cache lock.
#[derive(Default)]
pub(super) struct Queue {
    pub(super) running: bool,
    active_reset: bool,
    next: Option<bool>,
    pub(super) cache: NarrowingCache,
}
impl Queue {
    pub(super) fn invalidate(&mut self) {
        self.next = None;
        self.active_reset = false;
        self.cache.clear();
    }
}
impl SiftoAppController {
    pub(super) fn extend_if_needed(&self) {
        if self.ivars().search.borrow().running {
            return;
        }
        let Ok(mut session) = self.ivars().session.try_borrow_mut() else {
            return;
        };
        if session.hits.len() != session.limit
            || session.hits.len() >= session.total_matched
            || session.saved_scroll_y / ROW_HEIGHT + 120.0 < session.limit as f64
        {
            return;
        }
        session.limit = session.limit.saturating_mul(2).min(session.total_matched);
        drop(session);
        self.dispatch_search(false);
    }
    pub(super) fn dispatch_search(&self, reset: bool) {
        if self.ivars().views.borrow().is_none() {
            return;
        }

        self.refresh_scope_counts();
        let generation = self.ivars().search_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let epoch = self.ivars().window_epoch.get();
        let mut queue = self.ivars().search.borrow_mut();
        if queue.running {
            queue.next = Some(reset || queue.active_reset || queue.next.unwrap_or(false));
            return;
        }
        let mut cache = std::mem::take(&mut queue.cache);
        queue.running = true;
        queue.active_reset = reset;
        drop(queue);
        let opts = {
            let mut session = self.ivars().session.borrow_mut();
            if reset {
                session.limit = INITIAL_RESULTS;
            }
            let cfg = self.ivars().config.borrow();
            SearchOptions {
                query: session.query.clone(),
                scope: session.scope,
                volume_uuid: session.volume_uuid.clone(),
                show_hidden: cfg.show_hidden,
                pinyin_enabled: cfg.pinyin_enabled,
                sort_col: session.sort_col,
                sort_order: session.sort_order,
                limit: session.limit,
            }
        };
        let cancel = self.ivars().search_gen.clone();
        let version = self.ivars().index.view();
        mistkit::app::background(
            self.mtm(),
            move || {
                let now = unix_now();
                let result =
                    execute_search(&version, &opts, now, &cancel, generation, Some(&mut cache));
                (version, result, cache, opts, now)
            },
            move |(version, result, cache, opts, now), _| {
                with_active_controller(|ctrl| {
                    let mut queue = ctrl.ivars().search.borrow_mut();
                    queue.running = false;
                    let pending = queue.next.take();
                    let live = epoch == ctrl.ivars().window_epoch.get()
                        && ctrl.ivars().views.borrow().is_some();
                    if live && !result.cancelled {
                        queue.cache = cache;
                    }
                    drop(queue);
                    if let Some(reset) = pending {
                        ctrl.dispatch_search(reset);
                    } else if live
                        && !result.cancelled
                        && ctrl.ivars().search_gen.load(Ordering::Acquire) == generation
                    {
                        // Do not starve user input if another batch landed during
                        // the search. Present this consistent view, then coalesce.
                        let moved = ctrl.ivars().index.view().generation() != version.generation();
                        ctrl.apply_search_result(version, result, reset, opts, now);
                        ctrl.extend_if_needed();
                        if moved {
                            ctrl.request_live_refresh_after_scroll_idle();
                        }
                    }
                });
            },
        );
    }
}
