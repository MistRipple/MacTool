//! Screen & GIF Recording HUD:
//! - Click-through red outline around the recording region (automatically excluded from SCStream via Capo PID)
//! - Movable recording controls with a localized state, elapsed time, Pause/Resume, Stop and Cancel.
//! - A private recording draft opens in a native media preview after finalization.

mod controls;
mod media;
mod preview;
pub(crate) use preview::{previews_allow_quit, show_recording_preview};

use std::cell::{Cell, RefCell};

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSApplication, NSBackingStoreType, NSColor, NSPanel,
    NSProgressIndicator, NSProgressIndicatorStyle, NSScreen, NSTextField, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{
    NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};

use crate::core::geometry::Rect;
use crate::core::settings::{RecordingFormat, current_lang};
use crate::platform::output::RecordingFile;
use crate::platform::recorder::{ActiveRecorder, RecordingStopReason};
use crate::ui::icons::hide_tooltip;
use controls::{RecordingControls, place_controls};

pub(crate) enum RecordingFinishEvent {
    Preview(Box<RecordingFile>, RecordingFormat, RecordingStopReason),
    Error(String),
    Cancelled,
}

struct RecordingSession {
    recorder: ActiveRecorder,
    on_finish: Box<dyn FnOnce(RecordingFinishEvent)>,
    on_controls_visibility: Box<dyn Fn(bool)>,
}

enum FinishAction {
    Preview,
    Discard,
}

const DISCARD_CONFIRM_THRESHOLD_SECS: u64 = 3;

pub struct RecordingHudIvars {
    session: RefCell<Option<RecordingSession>>,
    format: RecordingFormat,
    border_window: Retained<NSWindow>,
    control_panel: Retained<NSPanel>,
    controls: RecordingControls,
    tick_timer: RefCell<Option<Retained<NSTimer>>>,
    confirming_cancel: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RecordingHudIvars]
    pub struct RecordingHudController;

    unsafe impl NSObjectProtocol for RecordingHudController {}

    impl RecordingHudController {
        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _sender: Option<&AnyObject>) {
            if let Some(session) = self.ivars().session.borrow().as_ref() {
                let paused = session.recorder.toggle_pause();
                self.ivars().controls.set_paused(paused);
                self.ivars().controls.set_elapsed(session.recorder.elapsed_secs());
            }
        }

        #[unsafe(method(stopRecording:))]
        fn stop_recording(&self, _sender: Option<&AnyObject>) {
            self.stop_now();
        }

        #[unsafe(method(hideControls:))]
        fn hide_controls(&self, _sender: Option<&AnyObject>) {
            self.set_controls_visible(false);
            if let Some(session) = self.ivars().session.borrow().as_ref() {
                (session.on_controls_visibility)(false);
            }
        }

        #[unsafe(method(cancelRecording:))]
        fn cancel_recording(&self, _sender: Option<&AnyObject>) {
            if self.ivars().confirming_cancel.get() {
                return;
            }
            let guard = {
                let borrow = self.ivars().session.borrow();
                borrow.as_ref().map(|session| {
                    let secs = session.recorder.elapsed_secs();
                    let was_paused = session.recorder.is_paused();
                    if secs >= DISCARD_CONFIRM_THRESHOLD_SECS && !was_paused {
                        session.recorder.toggle_pause();
                        self.ivars().controls.set_paused(true);
                    }
                    (secs, was_paused)
                })
            };
            let Some((secs, was_paused)) = guard else {
                return;
            };
            if secs >= DISCARD_CONFIRM_THRESHOLD_SECS {
                self.ivars().confirming_cancel.set(true);
                let discard = confirm_discard_active_recording(secs, self.mtm());
                self.ivars().confirming_cancel.set(false);
                if !discard {
                    if let Some(session) = self.ivars().session.borrow().as_ref()
                        && !was_paused
                        && session.recorder.is_paused()
                    {
                        let paused = session.recorder.toggle_pause();
                        self.ivars().controls.set_paused(paused);
                    }
                    return;
                }
            }
            self.finish_recording(FinishAction::Discard);
        }
    }
);

impl RecordingHudController {
    pub(crate) fn attach(
        recorder: ActiveRecorder,
        format: RecordingFormat,
        global_appkit_rect: Rect,
        on_finish: impl FnOnce(RecordingFinishEvent) + 'static,
        on_controls_visibility: impl Fn(bool) + 'static,
        mtm: MainThreadMarker,
    ) -> Result<Retained<Self>, String> {
        let center = CGPoint::new(global_appkit_rect.mid_x(), global_appkit_rect.mid_y());
        let Some(screen) = NSScreen::screens(mtm)
            .iter()
            .find(|s| objc2_core_graphics::CGRectContainsPoint(s.frame(), center))
            .or_else(|| NSScreen::mainScreen(mtm))
        else {
            std::thread::spawn(move || recorder.discard());
            return Err(current_lang()
                .pick(
                    "找不到用于录制的显示器",
                    "No display is available for recording",
                )
                .into());
        };
        let visible = screen.visibleFrame();

        // 1. Click-through red border around the captured region
        let border_frame = CGRect::new(
            CGPoint::new(global_appkit_rect.x - 3.0, global_appkit_rect.y - 3.0),
            CGSize::new(
                global_appkit_rect.width + 6.0,
                global_appkit_rect.height + 6.0,
            ),
        );
        let border_window: Retained<NSWindow> = unsafe {
            msg_send![
                mtm.alloc::<NSWindow>(),
                initWithContentRect: border_frame,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        border_window.setOpaque(false);
        border_window.setBackgroundColor(Some(&NSColor::clearColor()));
        border_window.setHasShadow(false);
        border_window.setIgnoresMouseEvents(true);
        border_window.setLevel(1000);
        border_window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        let border_view = NSView::initWithFrame(
            mtm.alloc::<NSView>(),
            CGRect::new(CGPoint::new(0.0, 0.0), border_frame.size),
        );
        border_view.setWantsLayer(true);
        if let Some(l) = border_view.layer() {
            l.setBorderWidth(2.5);
            let red = CGColor::new_srgb(0.98, 0.25, 0.24, 0.95);
            l.setBorderColor(Some(&red));
            l.setCornerRadius(4.0);
        }
        border_window.setContentView(Some(&border_view));
        border_window.orderFrontRegardless();

        let controls = RecordingControls::new(format, current_lang(), mtm);
        let control_size = controls.root.bounds().size;
        let capsule = place_controls(
            global_appkit_rect,
            Rect::new(
                visible.origin.x,
                visible.origin.y,
                visible.size.width,
                visible.size.height,
            ),
            control_size,
        );
        let cap_frame = CGRect::new(
            CGPoint::new(capsule.x, capsule.y),
            CGSize::new(capsule.width, capsule.height),
        );

        let control_panel: Retained<NSPanel> = unsafe {
            msg_send![
                mtm.alloc::<NSPanel>(),
                initWithContentRect: cap_frame,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        control_panel.setOpaque(false);
        control_panel.setBackgroundColor(Some(&NSColor::clearColor()));
        control_panel.setHasShadow(true);
        control_panel.setFloatingPanel(true);
        control_panel.setHidesOnDeactivate(false);
        control_panel.setLevel(1001);
        control_panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let alloc = mtm.alloc::<Self>().set_ivars(RecordingHudIvars {
            session: RefCell::new(Some(RecordingSession {
                recorder,
                on_finish: Box::new(on_finish),
                on_controls_visibility: Box::new(on_controls_visibility),
            })),
            format,
            border_window,
            control_panel: control_panel.clone(),
            controls,
            tick_timer: RefCell::new(None),
            confirming_cancel: Cell::new(false),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(alloc), init] };

        let controls = &ctrl.ivars().controls;
        controls.connect(&ctrl, mtm);
        control_panel.setContentView(Some(&controls.root));
        // Keep the controls' measured coordinate system on unusually narrow virtual displays.
        if cap_frame.size != control_size {
            controls.root.setBoundsSize(control_size);
        }
        control_panel.orderFrontRegardless();

        // Keep checking recorder limits even while the controls are hidden.
        let controller = Weak::from_retained(&ctrl);
        let tick_block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let Some(this) = controller.load() else {
                unsafe { timer.as_ref() }.invalidate();
                return;
            };
            let status = this.ivars().session.borrow().as_ref().map(|session| {
                let rec = &session.recorder;
                (rec.should_finalize(), rec.elapsed_secs())
            });
            let Some((limit_reached, secs)) = status else {
                return;
            };
            if limit_reached {
                this.stop_now();
                return;
            }
            this.ivars().controls.set_elapsed(secs);
        });
        let timer = unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(0.25, true, &tick_block);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            timer
        };
        *ctrl.ivars().tick_timer.borrow_mut() = Some(timer);

        Ok(ctrl)
    }

    pub(super) fn controls_visible(&self) -> Option<bool> {
        self.ivars()
            .session
            .borrow()
            .as_ref()
            .map(|_| self.ivars().control_panel.isVisible())
    }

    pub(super) fn set_controls_visible(&self, visible: bool) {
        if self.ivars().session.borrow().is_none() {
            return;
        }
        let panel = &self.ivars().control_panel;
        if visible {
            panel.orderFrontRegardless();
        } else {
            hide_tooltip();
            panel.orderOut(None);
        }
    }

    pub fn stop_now(&self) {
        self.finish_recording(FinishAction::Preview);
    }

    fn finish_recording(&self, action: FinishAction) {
        let Some(RecordingSession {
            recorder,
            on_finish,
            ..
        }) = self.ivars().session.take()
        else {
            return;
        };
        recorder.stop_clock();
        hide_tooltip();
        if let Some(timer) = self.ivars().tick_timer.take() {
            timer.invalidate();
        }
        self.ivars().border_window.orderOut(None);
        let panel = &self.ivars().control_panel;
        match action {
            FinishAction::Preview => self.show_finalizing(),
            FinishAction::Discard => panel.orderOut(None),
        }
        let format = self.ivars().format;
        let completion = MainThreadBound::new((panel.clone(), on_finish), self.mtm());
        std::thread::spawn(move || {
            let event = match action {
                FinishAction::Preview => match recorder.finish_with_reason() {
                    Ok((file, reason)) => {
                        RecordingFinishEvent::Preview(Box::new(file), format, reason)
                    }
                    Err(e) => RecordingFinishEvent::Error(e),
                },
                FinishAction::Discard => {
                    recorder.discard();
                    RecordingFinishEvent::Cancelled
                }
            };
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("main dispatch queue");
                let (panel, on_finish) = completion.into_inner(mtm);
                panel.orderOut(None);
                on_finish(event);
            });
        });
    }

    fn show_finalizing(&self) {
        let panel = &self.ivars().control_panel;
        let Some(root) = panel.contentView() else {
            return;
        };
        for control in root.subviews().iter().skip(1) {
            control.setHidden(true);
        }
        panel.setLevel(5);
        panel.setIgnoresMouseEvents(true);
        let spinner = NSProgressIndicator::initWithFrame(
            self.mtm().alloc(),
            CGRect::new(CGPoint::new(16.0, 13.0), CGSize::new(18.0, 18.0)),
        );
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        root.addSubview(&spinner);
        unsafe {
            spinner.startAnimation(None);
        }
        let label = NSTextField::labelWithString(
            &NSString::from_str(
                current_lang().pick("正在准备录制预览…", "Preparing recording preview…"),
            ),
            self.mtm(),
        );
        label.setFrame(CGRect::new(
            CGPoint::new(44.0, 12.0),
            CGSize::new(root.bounds().size.width - 56.0, 20.0),
        ));
        root.addSubview(&label);
        panel.orderFrontRegardless();
    }
}

fn confirm_discard_active_recording(elapsed_secs: u64, mtm: MainThreadMarker) -> bool {
    let lang = current_lang();
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(
        lang.pick("放弃当前录制？", "Discard current recording?"),
    ));
    let time_str = format!("{:02}:{:02}", elapsed_secs / 60, elapsed_secs % 60);
    let info = match lang {
        crate::core::settings::Lang::Zh => {
            format!("已录制 {time_str} 的内容将被直接删除，无法恢复。")
        }
        crate::core::settings::Lang::En => {
            format!("The {time_str} recording in progress will be permanently deleted.")
        }
    };
    alert.setInformativeText(&NSString::from_str(&info));
    alert.addButtonWithTitle(&NSString::from_str(
        lang.pick("继续录制", "Keep Recording"),
    ));
    let discard = alert.addButtonWithTitle(&NSString::from_str(
        lang.pick("放弃录制", "Discard"),
    ));
    discard.setKeyEquivalent(&NSString::from_str(""));
    alert.runModal() == NSAlertSecondButtonReturn
}
