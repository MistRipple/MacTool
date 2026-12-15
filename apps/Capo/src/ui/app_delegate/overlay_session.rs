use objc2::rc::Weak;
use objc2_app_kit::NSAlertSecondButtonReturn;

use super::*;
use crate::ui::overlay_view::OverlayFocus;

impl CapoAppDelegate {
    pub(super) fn resolve_overlay_focus(&self, display: CGDirectDisplayID, cancel_empty: bool) {
        let windows = self.ivars().overlay_windows.borrow().clone();
        let preferred = windows
            .iter()
            .filter_map(|window| {
                let view = window.overlay_view()?;
                let priority = view.keyboard_focus(window.isKeyWindow(), display);
                Some((priority, view))
            })
            .max_by_key(|(priority, _)| *priority);
        if let Some((priority, view)) = preferred {
            if cancel_empty && priority == OverlayFocus::Hover {
                self.dismiss_overlays();
            } else if priority != OverlayFocus::Other
                && view.window().is_some_and(|w| !w.isKeyWindow())
            {
                view.focus_for_input();
            }
        }
    }

    fn preferred_overlay(&self) -> Option<Retained<CapoOverlayWindow>> {
        let windows = self.ivars().overlay_windows.borrow();
        windows
            .iter()
            .find(|w| w.isKeyWindow())
            .or_else(|| {
                windows
                    .iter()
                    .find(|w| w.overlay_view().is_some_and(|v| v.has_selection()))
            })
            .or(windows.first())
            .cloned()
    }

    /// All displays share the same session lifetime, including any redactions on other displays.
    pub(super) fn request_capture_change(
        &self,
        mode: OverlayInitialMode,
        replacing_picker: bool,
        proceed: impl Fn(&Self, Option<Retained<CapoOverlayWindow>>) + 'static,
    ) {
        let windows = self.ivars().overlay_windows.borrow().clone();
        let views: Vec<_> = windows.iter().filter_map(|w| w.overlay_view()).collect();
        if self.ivars().changing_capture.get() || views.iter().any(|v| v.is_dragging()) {
            return;
        }
        self.ivars().changing_capture.set(true);
        let needs_confirmation = views
            .iter()
            .any(|v| v.needs_discard_confirmation(replacing_picker));
        let focused = self.preferred_overlay();
        let Some(window) = focused.clone().filter(|_| needs_confirmation) else {
            proceed(self, focused);
            return;
        };

        let lang = current_lang();
        let alert = NSAlert::new(self.ivars().mtm);
        alert.setAlertStyle(NSAlertStyle::Warning);
        let (title, message, confirm) = match mode {
            OverlayInitialMode::Snapshot => (
                lang.pick("开始新的截图？", "Start a new screenshot?"),
                lang.pick("新截图将替换当前选区和标注，并显示原始屏幕内容，包括已打码的区域。", "The new screenshot replaces your selections and annotations and shows the original screen content, including redacted areas."),
                lang.pick("重新截图", "Start New Screenshot"),
            ),
            OverlayInitialMode::OcrPick => (
                lang.pick("开始新的截图识字？", "Start text recognition?"),
                lang.pick("切换到截图识字将关闭当前截图编辑并丢弃未保存标注，并显示原始屏幕内容，包括已打码的区域。", "Switching to text recognition closes the screenshot editor, discards unsaved annotations, and shows the original screen content, including redacted areas."),
                lang.pick("开始截图识字", "Capture Text"),
            ),
            OverlayInitialMode::ScrollPick | OverlayInitialMode::RecordPick => (
                lang.pick("切换到实时采集？", "Switch to live capture?"),
                lang.pick("切换后将结束当前截图编辑。实时采集会显示原始屏幕内容，包括已打码的区域。", "Switching closes the screenshot editor and discards its annotations. Live capture shows the original screen content, including redacted areas."),
                if mode == OverlayInitialMode::ScrollPick { lang.pick("开始滚动截图", "Start Scrolling Capture") } else { lang.pick("开始录制", "Start Recording") },
            ),
        };
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(message));
        alert.addButtonWithTitle(&NSString::from_str(
            lang.pick("继续编辑截图", "Keep Editing"),
        ));
        alert.addButtonWithTitle(&NSString::from_str(confirm));

        // AppKit sheets only block their own parent. Keep other displays from taking
        // focus, altering the group, or delivering clicks to apps behind the overlay.
        for sibling in &windows {
            if !std::ptr::eq(&**sibling, &*window) {
                sibling.set_input_blocked(true);
            }
        }
        let owner = Weak::new(self);
        let reply = RcBlock::new(move |choice| {
            for w in &windows {
                w.set_input_blocked(false);
            }
            if let Some(this) = owner.load() {
                if choice == NSAlertSecondButtonReturn {
                    proceed(&this, focused.clone());
                } else {
                    if let Some(view) = focused.as_deref().and_then(CapoOverlayWindow::overlay_view)
                    {
                        view.focus_for_input();
                    }
                    this.ivars().changing_capture.set(false);
                }
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&reply));
    }

    pub(super) fn hide_overlays(&self) {
        crate::ui::icons::hide_tooltip();
        for window in self.ivars().overlay_windows.borrow().iter() {
            window.orderOut(None);
        }
    }

    pub(super) fn restore_after_capture_error(
        &self,
        previous: Option<&Retained<CapoOverlayWindow>>,
        opened_settings: bool,
    ) {
        if opened_settings {
            *self.ivars().suspended_overlay.borrow_mut() = previous.cloned();
        } else {
            self.restore_overlays(previous.map(|w| &**w));
        }
    }

    pub(super) fn resume_suspended_overlay(&self) -> bool {
        let Some(focused) = self.ivars().suspended_overlay.borrow_mut().take() else {
            return false;
        };
        self.ivars().changing_capture.set(true);
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.ivars().mtm).activateIgnoringOtherApps(true);
        self.restore_overlays(Some(&focused));
        self.ivars().changing_capture.set(false);
        true
    }

    pub(super) fn restore_overlays(&self, focused: Option<&CapoOverlayWindow>) {
        for window in self.ivars().overlay_windows.borrow().iter() {
            window.orderFrontRegardless();
        }
        if let Some(view) = focused.and_then(CapoOverlayWindow::overlay_view) {
            view.focus_for_input();
        }
    }
}
