use super::*;

impl PanoAppDelegate {
    pub(super) fn teardown_hot_corner_monitor(&self) {
        self.cancel_hot_corner_dwell();
        if let Some(m) = self.ivars().corner_global_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        if let Some(m) = self.ivars().corner_local_monitor.borrow_mut().take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        self.ivars().hot_corner_monitor.borrow_mut().reset();
    }

    pub(super) fn cancel_hot_corner_dwell(&self) {
        if let Some(t) = self.ivars().corner_dwell_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    pub(super) fn sync_hot_corner_monitor(&self, mtm: MainThreadMarker) {
        let corner = self.ivars().settings.borrow().hot_corner;
        if corner == HotCorner::None {
            self.teardown_hot_corner_monitor();
            return;
        }

        self.cancel_hot_corner_dwell();
        {
            let mut mon = self.ivars().hot_corner_monitor.borrow_mut();
            mon.reset();
            mon.refresh_screens(mtm);
        }

        if self.ivars().corner_global_monitor.borrow().is_none() {
            let delegate_ref: Retained<PanoAppDelegate> = self.retain();
            let block = RcBlock::new(move |_ev: NonNull<NSEvent>| {
                let mtm = MainThreadMarker::from(&*delegate_ref);
                delegate_ref.on_mouse_moved_for_hot_corner(mtm);
            });
            let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
                NSEventMask::MouseMoved,
                &block,
            );
            *self.ivars().corner_global_monitor.borrow_mut() = monitor;
        }

        if self.ivars().corner_local_monitor.borrow().is_none() {
            let delegate_ref: Retained<PanoAppDelegate> = self.retain();
            let block = RcBlock::new(move |ev: NonNull<NSEvent>| -> *mut NSEvent {
                let mtm = MainThreadMarker::from(&*delegate_ref);
                delegate_ref.on_mouse_moved_for_hot_corner(mtm);
                ev.as_ptr()
            });
            let monitor = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::MouseMoved,
                    &block,
                )
            };
            *self.ivars().corner_local_monitor.borrow_mut() = monitor;
        }
    }

    pub(super) fn on_mouse_moved_for_hot_corner(&self, mtm: MainThreadMarker) {
        let corner = self.ivars().settings.borrow().hot_corner;
        let action = self
            .ivars()
            .hot_corner_monitor
            .borrow_mut()
            .evaluate(corner, mtm);
        match action {
            CornerAction::None => self.cancel_hot_corner_dwell(),
            CornerAction::KeepDwell => {}
            CornerAction::TriggerNow => {
                self.cancel_hot_corner_dwell();
                self.handle_hot_corner_trigger(mtm);
            }
            CornerAction::ArmDwell => {
                self.cancel_hot_corner_dwell();
                let delegate_ref: Retained<PanoAppDelegate> = self.retain();
                let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
                    let mtm = MainThreadMarker::from(&*delegate_ref);
                    *delegate_ref.ivars().corner_dwell_timer.borrow_mut() = None;
                    let corner = delegate_ref.ivars().settings.borrow().hot_corner;
                    let fired = delegate_ref
                        .ivars()
                        .hot_corner_monitor
                        .borrow_mut()
                        .confirm_dwell(corner, mtm);
                    if fired {
                        delegate_ref.handle_hot_corner_trigger(mtm);
                    }
                });
                let timer = unsafe {
                    NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                        SHARED_CORNER_DWELL_SECS,
                        false,
                        &block,
                    )
                };
                let run_loop = NSRunLoop::mainRunLoop();
                unsafe {
                    run_loop.addTimer_forMode(&timer, NSRunLoopCommonModes);
                }
                *self.ivars().corner_dwell_timer.borrow_mut() = Some(timer);
            }
        }
    }

    pub(super) fn handle_hot_corner_trigger(&self, mtm: MainThreadMarker) {
        if self.ivars().modal_open.get() {
            return;
        }
        let settings_visible = self
            .ivars()
            .settings_ctrl
            .borrow()
            .as_ref()
            .is_some_and(|c| c.is_visible());
        if settings_visible {
            return;
        }

        if self.ivars().is_launchpad_open.get() {
            // Multi-monitor UX: if Pano is open on Display A and the user hits the hot corner on
            // Display B, seamlessly move Pano onto Display B instead of dismissing it!
            let on_different_screen = screen_for_mouse(mtm)
                .zip(self.ivars().window.borrow().as_ref().map(|w| w.frame()))
                .is_some_and(|(target, cur)| {
                    let f = target.frame();
                    (cur.origin.x - f.origin.x).abs() > 1.0
                        || (cur.origin.y - f.origin.y).abs() > 1.0
                        || (cur.size.width - f.size.width).abs() > 1.0
                        || (cur.size.height - f.size.height).abs() > 1.0
                });
            if on_different_screen {
                self.show_launchpad(mtm);
            } else {
                self.hide_launchpad();
            }
        } else {
            self.show_launchpad(mtm);
        }
    }
}
