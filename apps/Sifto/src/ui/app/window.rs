use super::*;

impl SiftoAppController {
    pub(super) fn show_or_create_window(&self) {
        if self.ivars().views.borrow().is_none() {
            self.create_window();
            self.rebuild_sidebar();
            self.rebuild_content_pane();
            self.dispatch_search(true);
        }
        self.focus_window_and_search();
        self.resume_visible_results();
    }

    pub(super) fn focus_window_and_search(&self) {
        let mtm = self.mtm();
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        let handles = self
            .ivars()
            .views
            .borrow()
            .as_ref()
            .map(|vw| (vw.window.clone(), vw.search_field.clone()));
        if let Some((window, field)) = handles {
            window.makeKeyAndOrderFront(None);
            if let Some(field) = field {
                let _ = window.makeFirstResponder(Some(&field));
            }
        }
    }

    pub(super) fn create_window(&self) {
        let mtm = self.mtm();
        let screen_frame = NSScreen::mainScreen(mtm)
            .map(|s| s.visibleFrame())
            .unwrap_or_else(|| CGRect::new(CGPoint::ZERO, CGSize::new(1440.0, 900.0)));
        let w = DEFAULT_WIN_W
            .min(screen_frame.size.width - 40.0)
            .max(MIN_WIN_W);
        let h = DEFAULT_WIN_H
            .min(screen_frame.size.height - 40.0)
            .max(MIN_WIN_H);
        let x = screen_frame.origin.x + ((screen_frame.size.width - w) * 0.5).floor();
        let y = screen_frame.origin.y + ((screen_frame.size.height - h) * 0.5).floor();

        let window = SiftoWindow::new(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)), mtm);
        let delegate = ProtocolObject::from_ref(self);
        window.setDelegate(Some(delegate));

        let root = MistFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(w, h)), mtm);

        // Left vibrancy sidebar (`NSVisualEffectView` Sidebar + BehindWindow)
        let sidebar_effect = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, h)),
        );
        sidebar_effect.setMaterial(NSVisualEffectMaterial::Sidebar);
        sidebar_effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        sidebar_effect.setState(NSVisualEffectState::FollowsWindowActiveState);

        let sidebar_host =
            MistFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, h)), mtm);
        sidebar_effect.addSubview(&sidebar_host);
        root.addSubview(&sidebar_effect);

        let sidebar_divider = MistCardView::new(
            CGRect::new(CGPoint::new(SIDEBAR_W, 0.0), CGSize::new(0.5, h)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        root.addSubview(&sidebar_divider);

        let pane_w = (w - SIDEBAR_W - 0.5).max(1.0);
        let content_canvas = MistCardView::new(
            CGRect::new(CGPoint::new(SIDEBAR_W + 0.5, 0.0), CGSize::new(pane_w, h)),
            SurfaceStyle::ContentCanvas,
            false,
            mtm,
        );
        let content_host =
            MistFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, h)), mtm);
        content_canvas.addSubview(&content_host);
        root.addSubview(&content_canvas);

        let toast_host = MistFlippedView::new(
            CGRect::new(
                CGPoint::new(SIDEBAR_W + 0.5, h - 54.0),
                CGSize::new(pane_w, 46.0),
            ),
            mtm,
        );
        toast_host.setHidden(true);
        root.addSubview(&toast_host);

        window.setContentView(Some(&root));

        *self.ivars().views.borrow_mut() = Some(WindowViews {
            window,
            sidebar_effect,
            sidebar_host,
            sidebar_live: None,
            sidebar_divider,
            content_canvas,
            content_host,
            search_field: None,
            stat_label: None,
            empty: None,
            empty_title: None,
            inspector_content: None,
            toolbar_refresh_slot: None,
            settings_live: None,
            scroll_view: None,
            clip_view: None,
            doc_view: None,
            inspector_host: None,
            toast_host,
            mounted_rows: HashMap::new(),
        });
    }

    pub(super) fn teardown_window(&self) {
        self.ivars()
            .window_epoch
            .set(self.ivars().window_epoch.get().wrapping_add(1));
        self.ivars().search_gen.fetch_add(1, Ordering::AcqRel);
        self.ivars().scope_count_gen.fetch_add(1, Ordering::AcqRel);
        self.ivars().scope_counts.borrow_mut().invalidate();

        self.ivars().live_refresh_pending.set(false);
        self.ivars().index.set_visible(false);
        self.ivars().deferred_refresh.set(false);
        self.ivars().last_scroll_at.set(None);
        self.ivars().last_live_refresh_at.set(None);
        self.ivars().search.borrow_mut().invalidate();
        self.ivars().menu_target.take();
        self.ivars().actions.borrow_mut().pending = None;
        self.detach_content();
        let views = self.ivars().views.take();
        self.ivars().quick_look.close_if_visible();
        if let Some(vw) = views {
            vw.window.setDelegate(None);
            if let Some(ref sb) = vw.sidebar_live {
                unsafe { sb.scanning_bar.stopAnimation(None) };
                sb.status_dot_slot.apply_state(&InlineFeedbackState::Idle);
            }
            vw.window.setContentView(None);
        }
        self.discard_thumbnails();
        clear_symbol_cache();
        {
            let mut sess = self.ivars().session.borrow_mut();
            sess.selected_idx = None;
            sess.total_matched = 0;
            sess.limit = crate::core::query::INITIAL_RESULTS;
            sess.hits = Vec::new();
            sess.highlight_terms = Vec::new();
            sess.count_context = None;
            sess.toast = None;
            sess.version = Arc::default();
        }
        self.ivars().index.release_pages();
    }

    // Removing a focused search field can synchronously post a text change.
    // Disconnect the old controls before either replacing the pane or closing
    // the window. AppKit calls must run after the views borrow has ended.
    pub(super) fn detach_content(&self) {
        let (field, clip, rows, refresh, settings) = {
            let mut views = self.ivars().views.borrow_mut();
            let Some(vw) = views.as_mut() else {
                return;
            };
            (
                vw.search_field.take(),
                vw.clip_view.take(),
                std::mem::take(&mut vw.mounted_rows),
                vw.toolbar_refresh_slot.take(),
                vw.settings_live.take(),
            )
        };
        if let Some(field) = field {
            unsafe { field.setDelegate(None) };
        }
        if let Some(clip) = clip {
            unsafe {
                NSNotificationCenter::defaultCenter().removeObserver_name_object(
                    self,
                    Some(NSViewBoundsDidChangeNotification),
                    Some(&clip),
                );
            }
        }
        if let Some(slot) = refresh {
            slot.stop_animation_if_running();
        }
        if let Some(sl) = settings {
            sl.rebuild_slot.apply_state(&InlineFeedbackState::Idle);
            sl.update_slot.apply_state(&InlineFeedbackState::Idle);
        }
        for row in rows.into_values() {
            row.removeFromSuperview();
        }
    }

    pub(super) fn current_window_size(&self) -> (f64, f64) {
        self.ivars()
            .views
            .borrow()
            .as_ref()
            .and_then(|vw| vw.window.contentView().map(|v| v.bounds().size))
            .map(|sz| (sz.width.max(MIN_WIN_W), sz.height.max(MIN_WIN_H)))
            .unwrap_or((DEFAULT_WIN_W, DEFAULT_WIN_H))
    }

    pub(super) fn relayout_window(&self) {
        let (w, h) = self.current_window_size();
        let pane_w = (w - SIDEBAR_W - 0.5).max(1.0);
        if let Some(ref vw) = *self.ivars().views.borrow() {
            vw.sidebar_effect
                .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, h)));
            vw.sidebar_host
                .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, h)));
            vw.sidebar_divider.setFrame(CGRect::new(
                CGPoint::new(SIDEBAR_W, 0.0),
                CGSize::new(0.5, h),
            ));
            vw.content_canvas.setFrame(CGRect::new(
                CGPoint::new(SIDEBAR_W + 0.5, 0.0),
                CGSize::new(pane_w, h),
            ));
            vw.content_host
                .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, h)));
            vw.toast_host.setFrame(CGRect::new(
                CGPoint::new(SIDEBAR_W + 0.5, h - 54.0),
                CGSize::new(pane_w, 46.0),
            ));
        }
        self.rebuild_sidebar();
        self.rebuild_content_pane();
        self.mount_visible_rows();
        self.render_toast();
    }
}
