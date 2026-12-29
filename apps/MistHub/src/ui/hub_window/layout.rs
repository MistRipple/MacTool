use super::*;
use objc2_quartz_core::CATransaction;

impl HubWindowController {
    pub(super) fn current_win_size(&self) -> (f64, f64) {
        let sz = self
            .ivars()
            .window
            .contentView()
            .map(|v| v.bounds().size)
            .unwrap_or_else(|| CGSize::new(DEFAULT_WIN_W, DEFAULT_WIN_H));
        (sz.width.max(MIN_WIN_W), sz.height.max(MIN_WIN_H))
    }

    /// Returns `(pane_w, win_h, pad_x, card_w)` for centered editorial pages (Store, Updates, Detail, Settings, DevHub).
    pub(super) fn content_metrics(&self) -> (f64, f64, f64, f64) {
        let (win_w, win_h) = self.current_win_size();
        let pane_w = (win_w - SIDEBAR_W).max(MIN_WIN_W - SIDEBAR_W);
        let min_pad = 24.0;
        let card_w = (pane_w - min_pad * 2.0).min(MAX_CARD_W);
        let pad_x = ((pane_w - card_w) * 0.5).floor().max(min_pad);
        (pane_w, win_h, pad_x, card_w)
    }

    /// Returns full-bleed `(pane_w, win_h, pad_x, card_w)` for master-detail management workbenches
    /// (Homebrew & App Uninstaller) so dragging the window wider expands split views fluidly.
    pub(super) fn split_pane_metrics(&self) -> (f64, f64, f64, f64) {
        let (win_w, win_h) = self.current_win_size();
        let pane_w = (win_w - SIDEBAR_W).max(MIN_WIN_W - SIDEBAR_W);
        let pad_x = 24.0;
        let card_w = (pane_w - pad_x * 2.0).max(560.0);
        (pane_w, win_h, pad_x, card_w)
    }

    pub(super) fn shows_store_search(&self) -> bool {
        self.ivars().selected_detail_app_id.borrow().is_none()
            && matches!(
                self.ivars().active_tab.get(),
                NavTab::Featured
                    | NavTab::System
                    | NavTab::Media
                    | NavTab::Developer
                    | NavTab::Installed
            )
    }

    pub(super) fn sync_search_field_frame(&self) {
        let (pane_w, _, pad_x, _) = self.content_metrics();
        let show = self.shows_store_search();
        let iv = self.ivars();
        iv.search_field.setHidden(!show);
        if show {
            let rx = pane_w - pad_x - SEARCH_FIELD_W;
            iv.search_field.setFrame(CGRect::new(
                CGPoint::new(rx, 21.0),
                CGSize::new(SEARCH_FIELD_W, 28.0),
            ));
        }
    }

    pub(super) fn sync_layout_frames(&self) {
        let (win_w, win_h) = self.current_win_size();
        let pane_w = (win_w - SIDEBAR_W).max(1.0);
        let iv = self.ivars();

        iv.rail_glass
            .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, win_h)));
        iv.rail_tint
            .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, win_h)));
        iv.rail_divider.setFrame(CGRect::new(
            CGPoint::new(SIDEBAR_W, 0.0),
            CGSize::new(0.5, win_h),
        ));
        iv.content_canvas.setFrame(CGRect::new(
            CGPoint::new(SIDEBAR_W + 0.5, 0.0),
            CGSize::new((pane_w - 0.5).max(1.0), win_h),
        ));
        iv.content_host
            .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, win_h)));
        iv.sidebar_nav_host.setFrame(CGRect::new(
            CGPoint::new(0.0, SIDEBAR_NAV_TOP),
            CGSize::new(SIDEBAR_W, (win_h - SIDEBAR_NAV_TOP).max(100.0)),
        ));
        iv.toast_host.setFrame(CGRect::new(
            CGPoint::new(SIDEBAR_W, win_h - 56.0),
            CGSize::new(pane_w, 48.0),
        ));
        self.sync_search_field_frame();
    }

    /// Handles live window resizing synchronously without trailing debounce freeze or sidebar teardown.
    pub(super) fn handle_live_window_resize(&self, is_end: bool) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if self.ivars().active_tab.get() == NavTab::Submit
            && self.ivars().dev_subtab.get() == DevSubTab::SubmitNew
        {
            let _ = self.capture_submit_draft();
        }

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.sync_layout_frames();
        let handled_live = self.relayout_active_pane(mtm);
        CATransaction::commit();

        if handled_live {
            self.ivars()
                .resize_gen
                .set(self.ivars().resize_gen.get().wrapping_add(1));
            self.ivars().pending_width_rebuild.set(false);
            return;
        }

        let (pane_w, _, _, _) = self.content_metrics();
        let width_changed = (pane_w - self.ivars().last_built_pane_w.get()).abs() >= 0.5;
        if !width_changed {
            // Height-only resize on scrollable pages: scroll view already resized natively above!
            self.ivars().pending_width_rebuild.set(false);
            return;
        }

        if is_end {
            self.ivars()
                .resize_gen
                .set(self.ivars().resize_gen.get().wrapping_add(1));
            self.ivars().pending_width_rebuild.set(false);
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.rebuild_content_only(mtm);
            CATransaction::commit();
            return;
        }

        // Leading-edge frame-paced throttle (48ms) for wrapped-text pages (Detail / Updates / Settings / DevHub):
        // updates immediately on drag start and continuously while dragging (never starves like trailing debounce!).
        let now = std::time::Instant::now();
        let elapsed_ms = now
            .saturating_duration_since(self.ivars().last_resize_rebuild.get())
            .as_millis();
        if elapsed_ms >= 48 {
            self.ivars().last_resize_rebuild.set(now);
            self.ivars().pending_width_rebuild.set(false);
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.rebuild_content_only(mtm);
            CATransaction::commit();
        } else if !self.ivars().pending_width_rebuild.replace(true) {
            let next_gen = self.ivars().resize_gen.get().wrapping_add(1);
            self.ivars().resize_gen.set(next_gen);
            let wait_ms = (48 - elapsed_ms).max(12) as u64;
            if let Ok(when) = DispatchTime::try_from(Duration::from_millis(wait_ms)) {
                let _ = DispatchQueue::main().after(when, move || {
                    ACTIVE_CONTROLLER.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow()
                            && ctrl.ivars().pending_width_rebuild.replace(false)
                            && let Some(mtm) = MainThreadMarker::new()
                        {
                            ctrl.ivars()
                                .last_resize_rebuild
                                .set(std::time::Instant::now());
                            CATransaction::begin();
                            CATransaction::setDisableActions(true);
                            ctrl.sync_layout_frames();
                            if !ctrl.relayout_active_pane(mtm) {
                                ctrl.rebuild_content_only(mtm);
                            }
                            CATransaction::commit();
                        }
                    });
                });
            }
        }
    }

    /// Attempts zero-rebuild in-place frame relayout for the active page.
    /// Returns `true` when the page is 100% up-to-date in place.
    fn relayout_active_pane(&self, mtm: MainThreadMarker) -> bool {
        if self.ivars().selected_detail_app_id.borrow().is_none() {
            match self.ivars().active_tab.get() {
                NavTab::Featured
                | NavTab::System
                | NavTab::Media
                | NavTab::Developer
                | NavTab::Installed => {
                    if self.relayout_store_pane(mtm) {
                        return true;
                    }
                }
                NavTab::Homebrew => {
                    if self.relayout_brew_pane(mtm) {
                        return true;
                    }
                }
                NavTab::Uninstall => {
                    if self.relayout_uninstall_pane(mtm) {
                        return true;
                    }
                }
                _ => {}
            }
        }

        // For other pages (Detail / Updates / DevHub / Settings), keep the scroll viewport
        // height and vertical scroller synced immediately on every drag frame.
        if let Some(scroll) = self.ivars().active_scroll_view.borrow().as_ref() {
            let (pane_w, win_h, _, _) = self.content_metrics();
            let f = scroll.frame();
            let new_h = (win_h - f.origin.y).max(120.0);
            scroll.setFrame(CGRect::new(
                CGPoint::new(0.0, f.origin.y),
                CGSize::new(pane_w, new_h),
            ));
            let content_h = self.ivars().active_scroll_content_h.get();
            let needs_scroll = content_h > new_h + 1.0;
            scroll.setHasVerticalScroller(needs_scroll);
            if let Some(doc) = scroll.documentView() {
                let mut df = doc.frame();
                df.size.height = if needs_scroll { content_h } else { new_h };
                doc.setFrame(df);
            }
            if self.ivars().catalog_view.borrow().is_some() {
                self.update_cards(mtm);
            }
        }
        false
    }

    pub(super) fn rebuild_content_only(&self, mtm: MainThreadMarker) {
        let next_key = self.current_page_key();
        let saved_y = if *self.ivars().active_scroll_key.borrow() == next_key {
            self.ivars()
                .active_scroll_view
                .borrow()
                .as_ref()
                .map(|s| s.contentView().bounds().origin.y)
                .filter(|&y| y > 0.5)
        } else {
            None
        };
        *self.ivars().active_scroll_key.borrow_mut() = next_key;
        self.ivars().pending_scroll_y.set(saved_y);

        self.build_content(mtm);
        self.sync_search_field_frame();
    }

    pub(super) fn rebuild_ui(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        self.build_sidebar_nav(mtm);
        self.rebuild_content_only(mtm);
        self.render_toast(mtm);
    }

    pub(super) fn build_content(&self, mtm: MainThreadMarker) {
        self.detach_catalog_view();
        self.detach_brew_list();
        self.detach_uninstall_list();
        *self.ivars().store_layout.borrow_mut() = None;
        *self.ivars().active_scroll_view.borrow_mut() = None;
        self.ivars().active_scroll_content_h.set(0.0);
        self.ivars().live_progress_views.borrow_mut().clear();
        self.ivars().feedback_slots.borrow_mut().clear();
        self.ivars().feedback_subtitles.borrow_mut().clear();
        self.detach_carousel();
        *self.ivars().submit_form_refs.borrow_mut() = None;
        self.ivars().brew.borrow_mut().body_host = None;
        self.ivars().uninstall.borrow_mut().body_host = None;
        let host = &self.ivars().content_host;
        clear_subviews(host);

        let (pane_w, _, _, _) = self.content_metrics();
        self.ivars().last_built_pane_w.set(pane_w);

        let detail_id = self.ivars().selected_detail_app_id.borrow().clone();
        if let Some(detail_id) = detail_id {
            if self
                .ivars()
                .catalog
                .borrow()
                .iter()
                .any(|s| s.id == detail_id)
            {
                self.build_app_detail_pane(host, &detail_id, mtm);
                return;
            }
            *self.ivars().selected_detail_app_id.borrow_mut() = None;
        }

        self.ivars().screenshots.borrow_mut().clear();
        match self.ivars().active_tab.get() {
            NavTab::Featured => self.build_store_pane(host, StoreFilter::All, mtm),
            NavTab::System => {
                self.build_store_pane(host, StoreFilter::Category(AppCategory::System), mtm)
            }
            NavTab::Media => {
                self.build_store_pane(host, StoreFilter::Category(AppCategory::Media), mtm)
            }
            NavTab::Developer => {
                self.build_store_pane(host, StoreFilter::Category(AppCategory::Developer), mtm)
            }
            NavTab::Installed => self.build_store_pane(host, StoreFilter::Installed, mtm),
            NavTab::Updates => self.build_updates_pane(host, mtm),
            NavTab::Homebrew => self.build_brew_pane(host, mtm),
            NavTab::Uninstall => self.build_uninstall_pane(host, mtm),
            NavTab::Submit => self.build_submit_pane(host, mtm),
            NavTab::Settings => self.build_settings_pane(host, mtm),
        }
    }

    pub(super) fn finalize_scroll_pane(
        &self,
        scroll: &Retained<NSScrollView>,
        doc: &MistFlippedView,
        pane_w: f64,
        scroll_h: f64,
        content_h: f64,
    ) {
        self.ivars().active_scroll_content_h.set(content_h);
        let needs_scroll = content_h > scroll_h + 1.0;
        let total_h = if needs_scroll { content_h } else { scroll_h };
        doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, total_h)));
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        scroll.setHasVerticalScroller(needs_scroll);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setDocumentView(Some(doc));
        if let Some(saved_y) = self.ivars().pending_scroll_y.take()
            && needs_scroll
        {
            let max_y = (total_h - scroll_h).max(0.0);
            let target_y = saved_y.clamp(0.0, max_y);
            if target_y > 0.5 {
                scroll
                    .contentView()
                    .scrollToPoint(CGPoint::new(0.0, target_y));
                scroll.reflectScrolledClipView(&scroll.contentView());
            }
        }
        *self.ivars().active_scroll_view.borrow_mut() = Some(scroll.clone());
    }
}
