//! Window geometry and optional system-chrome bounds belong to one frozen capture.

use std::sync::mpsc::{Receiver, TryRecvError};

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::Weak;

use super::*;
use crate::core::geometry::Point;
use crate::platform::capture::DisplayCapture;
use crate::platform::window_snap::{SnapCandidate, SnappableWindow};

/// Deliver a background result on the main queue, including while AppKit is tracking input.
fn in_background<T: Send + 'static>(
    mtm: MainThreadMarker,
    work: impl FnOnce() -> T + Send + 'static,
    did_finish: impl FnOnce(T) + 'static,
) {
    let completion = MainThreadBound::new(did_finish, mtm);
    std::thread::spawn(move || {
        let result = objc2::rc::autoreleasepool(|_| work());
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main queue");
            completion.into_inner(mtm)(result);
        });
    });
}

struct DisplayTarget {
    bounds: Rect,
    dock: Option<SnappableWindow>,
    view: Weak<CapoOverlayView>,
}

struct PickerWindows {
    snapshot: WindowSnapSnapshot,
    // Never retain a dismissed editor or update the views of a subsequent capture.
    targets: Vec<DisplayTarget>,
}

impl PickerWindows {
    fn set_islands(&mut self, islands: Vec<SnappableWindow>) {
        if !islands.is_empty() {
            self.snapshot.merge_overlay_windows(islands);
            self.refresh();
        }
    }

    fn candidates(&self, bounds: Rect, dock: Option<&SnappableWindow>) -> Vec<SnapCandidate> {
        if let Some(dock) = dock.filter(|_| !self.snapshot.has_dock_for_display(bounds)) {
            let mut snapshot = self.snapshot.clone();
            snapshot.merge_overlay_windows(vec![dock.clone()]);
            return snapshot.candidates_for_display(bounds);
        }
        self.snapshot.candidates_for_display(bounds)
    }

    fn refresh(&self) {
        for target in &self.targets {
            if let Some(view) = target.view.load() {
                view.replace_snap_candidates(self.candidates(target.bounds, target.dock.as_ref()));
            }
        }
    }
}

impl CapoAppDelegate {
    pub(super) fn load_picker(&self, previous: Option<Retained<CapoOverlayWindow>>) {
        let mtm = self.ivars().mtm;
        let preserve_hdr = self.ivars().settings.borrow().preserve_hdr;
        let hdr_displays: Vec<objc2_core_graphics::CGDirectDisplayID> = if preserve_hdr {
            NSScreen::screens(mtm)
                .iter()
                .filter(|s| s.maximumExtendedDynamicRangeColorComponentValue() > 1.01)
                .filter_map(|s| screen_display_id(&s))
                .collect()
        } else {
            Vec::new()
        };
        let owner = Weak::new(self);
        self.ivars().loading_picker.set(true);
        in_background(
            mtm,
            move || capture_all_displays_blocking(&hdr_displays),
            move |result| {
                let Some(this) = owner.load() else { return };
                this.ivars().loading_picker.set(false);
                match result {
                    Ok(batch) => {
                        let mut windows = PickerWindows {
                            snapshot: batch.snapshot,
                            targets: Vec::new(),
                        };
                        let pending = collect_ready_islands(&mut windows, batch.overlay_windows);
                        let presented = this.present_overlays(
                            batch.displays,
                            &mut windows,
                            this.ivars().capture_mode.get(),
                        );
                        if presented {
                            if let Some(receiver) = pending {
                                in_background(
                                    mtm,
                                    move || receiver.recv().ok(),
                                    move |islands| {
                                        if let Some(islands) = islands {
                                            windows.set_islands(islands);
                                        }
                                    },
                                );
                            }
                        } else {
                            this.restore_overlays(previous.as_deref());
                        }
                    }
                    Err(err) => {
                        this.show_toast(&err);
                        let permission_error = err.contains("权限")
                            || err.contains("declined")
                            || err.contains("denied");
                        let opened_settings =
                            permission_error && this.show_permission_guide(previous.is_some());
                        this.restore_after_capture_error(previous.as_ref(), opened_settings);
                    }
                }
                this.ivars().changing_capture.set(false);
            },
        );
    }

    fn present_overlays(
        &self,
        captures: Vec<DisplayCapture>,
        catalog: &mut PickerWindows,
        mode: OverlayInitialMode,
    ) -> bool {
        let mtm = self.ivars().mtm;
        let screens = NSScreen::screens(mtm);
        let dc_copies = self.ivars().settings.borrow().double_click_selection_copies;
        let owner = Weak::new(self);
        let shared_cb: crate::ui::overlay_view::OverlayActionCallback =
            Rc::new(RefCell::new(Some(Box::new(move |action| {
                if let Some(this) = owner.load() {
                    this.handle_overlay_action(action);
                }
            }))));
        let mut windows = Vec::with_capacity(captures.len());
        for cap in &captures {
            let Some(screen) = screens
                .iter()
                .find(|s| screen_display_id(s) == Some(cap.display_id))
            else {
                continue;
            };
            let sf = screen.frame();
            let rect = Rect::new(sf.origin.x, sf.origin.y, sf.size.width, sf.size.height);
            let dock = fallback_dock(cap, sf, screen.visibleFrame());
            let candidates = catalog.candidates(cap.cg_bounds, dock.as_ref());
            let win = CapoOverlayWindow::new(sf, mtm);
            let view = CapoOverlayView::new(
                cap,
                rect,
                candidates,
                mode,
                dc_copies,
                Rc::clone(&shared_cb),
                mtm,
            );
            win.setContentView(Some(&view));
            catalog.targets.push(DisplayTarget {
                bounds: cap.cg_bounds,
                dock,
                view: Weak::from_retained(&view),
            });
            windows.push(win);
        }
        if windows.is_empty() || windows.len() != screens.len() {
            self.show_toast(current_lang().pick(
                "显示器已变更，请重新截图",
                "Displays changed. Start the capture again.",
            ));
            return false;
        }
        self.dismiss_overlays();
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        let mouse = NSEvent::mouseLocation();
        let point = Point::new(mouse.x, mouse.y);
        let mut focus = 0;
        for (idx, window) in windows.iter().enumerate() {
            if window
                .overlay_view()
                .is_some_and(|view| view.sync_pointer(point))
            {
                focus = idx;
            }
        }
        // Install the whole session before any order-front tracking notifications reach the delegate.
        *self.ivars().overlay_windows.borrow_mut() = windows.clone();
        for (idx, window) in windows.iter().enumerate() {
            if idx != focus {
                window.orderFrontRegardless();
            }
        }
        let key = &windows[focus];
        key.makeKeyAndOrderFront(None);
        if let Some(view) = key.contentView() {
            key.makeFirstResponder(Some(&view));
        }
        true
    }
}

fn collect_ready_islands(
    catalog: &mut PickerWindows,
    receiver: Receiver<Vec<SnappableWindow>>,
) -> Option<Receiver<Vec<SnappableWindow>>> {
    match receiver.try_recv() {
        Ok(islands) => {
            catalog.set_islands(islands);
            None
        }
        Err(TryRecvError::Disconnected) => None,
        Err(TryRecvError::Empty) => Some(receiver),
    }
}

fn fallback_dock(cap: &DisplayCapture, frame: CGRect, visible: CGRect) -> Option<SnappableWindow> {
    let bottom = visible.origin.y - frame.origin.y;
    let left = visible.origin.x - frame.origin.x;
    let right = frame.max().x - visible.max().x;
    let top = (frame.max().y - visible.max().y).max(0.0);
    let bounds = cap.cg_bounds;
    let cg_bounds = if bottom >= 28.0 {
        Rect::new(bounds.x, bounds.max_y() - bottom, bounds.width, bottom)
    } else if left >= 28.0 {
        Rect::new(
            bounds.x,
            bounds.y + top,
            left,
            (bounds.height - top).max(28.0),
        )
    } else if right >= 28.0 {
        Rect::new(
            bounds.max_x() - right,
            bounds.y + top,
            right,
            (bounds.height - top).max(28.0),
        )
    } else {
        return None;
    };
    Some(SnappableWindow {
        window_id: 0xD0C0_0000u32.wrapping_add(cap.display_id),
        owner_pid: 0,
        owner_name: current_lang().pick("程序坞", "Dock").into(),
        title: String::new(),
        layer: 20,
        cg_bounds,
        is_extracted_chrome: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn window(id: u32, layer: i32, cg_bounds: Rect) -> SnappableWindow {
        SnappableWindow {
            window_id: id,
            owner_pid: 10,
            owner_name: String::new(),
            title: String::new(),
            layer,
            cg_bounds,
            is_extracted_chrome: layer > 0,
        }
    }

    #[test]
    fn optional_geometry_can_arrive_on_either_side_of_the_first_frame() {
        let screen = Rect::new(0.0, 0.0, 640.0, 480.0);
        let fallback = window(1, 20, Rect::new(0.0, 430.0, 640.0, 50.0));
        let exact_dock = window(2, 20, Rect::new(180.0, 440.0, 280.0, 40.0));
        let mut front_windows = WindowSnapSnapshot::default();
        front_windows.merge_overlay_windows(vec![window(
            3,
            0,
            Rect::new(20.0, 30.0, 400.0, 300.0),
        )]);

        for ready_first in [false, true] {
            let mut catalog = PickerWindows {
                snapshot: front_windows.clone(),
                targets: Vec::new(),
            };
            let (tx, rx) = mpsc::channel();
            if ready_first {
                tx.send(vec![exact_dock.clone()]).unwrap();
            }
            let pending = collect_ready_islands(&mut catalog, rx);
            assert_eq!(pending.is_none(), ready_first);
            let ids = |catalog: &PickerWindows| {
                catalog
                    .candidates(screen, Some(&fallback))
                    .into_iter()
                    .map(|c| c.window_id)
                    .collect::<Vec<_>>()
            };
            if let Some(pending) = pending {
                assert_eq!(ids(&catalog), [1, 3]);
                tx.send(vec![exact_dock.clone()]).unwrap();
                catalog.set_islands(pending.recv().unwrap());
            }
            assert_eq!(ids(&catalog), [2, 3]);
        }
    }
}
