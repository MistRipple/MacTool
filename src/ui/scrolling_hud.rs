//! Universal Scrolling Capture HUD:
//! - Click-through green border outline around the scrolling region (`ignoresMouseEvents = true`)
//! - Floating Liquid Glass control bar + live stitched vertical preview thumbnail
//! - Zero-Accessibility manual scroll mode (default) + optional gentle auto-scroll via CGEvent
//! - Seamless handoff of the finished long `CGImage` to Copy / Save / Pin / Annotate

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSBackingStoreType, NSColor, NSFont, NSPanel,
    NSScreen, NSTextField, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGDirectDisplayID, CGImage, CGRectContainsPoint};
use objc2_foundation::{
    NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspect};
use objc2_screen_capture_kit::SCStreamOutputType;

use crate::core::geometry::Rect;
use crate::core::settings::current_lang;
use crate::core::stitch::{ScrollStitcher, StitchOutcome, max_stitched_height};
use crate::platform::capture::{RegionStreamConfig, RegionStreamSession, sample_buffer_to_rgba};
use crate::platform::pasteboard::rgba_to_cgimage;
use crate::ui::glass::{create_floating_capsule_backdrop, is_dark_effective};
use crate::ui::icons::{CapoIcon, CapoIconButton, IconButtonStyle, hide_tooltip};

pub enum ScrollFinishAction {
    Copy(CFRetained<CGImage>),
    Save(CFRetained<CGImage>),
    Pin(CFRetained<CGImage>, f64),
    Cancel,
}

#[derive(Clone, Copy)]
enum ScrollExport {
    Copy,
    Save,
    Pin,
}

type ScrollFinishCallback = RefCell<Option<Box<dyn Fn(ScrollFinishAction) -> bool>>>;

pub struct ScrollHudIvars {
    stitcher: RefCell<Option<Arc<Mutex<ScrollStitcher>>>>,
    retry_image: RefCell<Option<CFRetained<CGImage>>>,
    stream: RefCell<Option<RegionStreamSession>>,
    border_window: Retained<NSWindow>,
    control_panel: Retained<NSPanel>,
    preview_layer: Retained<CALayer>,
    status_label: Retained<NSTextField>,
    poll_timer: RefCell<Option<Retained<NSTimer>>>,
    auto_scroll: Arc<AtomicBool>,
    backing_scale: f64,
    center_cg_point: (f64, f64),
    on_finish: ScrollFinishCallback,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScrollHudIvars]
    pub struct ScrollingCaptureController;

    unsafe impl NSObjectProtocol for ScrollingCaptureController {}

    impl ScrollingCaptureController {
        #[unsafe(method(finishCopy:))]
        fn finish_copy(&self, _sender: Option<&AnyObject>) {
            self.finish_with(ScrollExport::Copy, false);
        }

        #[unsafe(method(finishSave:))]
        fn finish_save(&self, _sender: Option<&AnyObject>) {
            self.finish_with(ScrollExport::Save, false);
        }

        #[unsafe(method(finishPin:))]
        fn finish_pin(&self, _sender: Option<&AnyObject>) {
            self.finish_with(ScrollExport::Pin, false);
        }

        #[unsafe(method(cancelScroll:))]
        fn cancel_scroll(&self, _sender: Option<&AnyObject>) {
            self.teardown();
            if let Some(cb) = self.ivars().on_finish.take() {
                cb(ScrollFinishAction::Cancel);
            }
        }
    }
);

impl ScrollingCaptureController {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        display_id: CGDirectDisplayID,
        local_rect: Rect,
        global_appkit_rect: Rect,
        backing_scale: f64,
        auto_scroll: bool,
        on_finish: impl Fn(ScrollFinishAction) -> bool + 'static,
        mtm: MainThreadMarker,
    ) -> Result<Retained<Self>, String> {
        let screens = NSScreen::screens(mtm);
        let center = CGPoint::new(global_appkit_rect.mid_x(), global_appkit_rect.mid_y());
        let screen = screens
            .iter()
            .find(|screen| CGRectContainsPoint(screen.frame(), center))
            .ok_or_else(|| {
                current_lang()
                    .pick("找不到选区所在的屏幕", "Capture display unavailable")
                    .to_string()
            })?;
        let visible = screen.visibleFrame();
        let panel_rect = place_scroll_panel(
            global_appkit_rect,
            Rect::new(
                visible.origin.x,
                visible.origin.y,
                visible.size.width,
                visible.size.height,
            ),
        );
        let stitcher = Arc::new(Mutex::new(ScrollStitcher::new()));
        let last_height = Arc::new(AtomicU32::new(0));
        let limit_hit = Arc::new(AtomicBool::new(false));
        let alignment_lost = Arc::new(AtomicBool::new(false));
        let auto_scroll = Arc::new(AtomicBool::new(auto_scroll));

        let px_w = (local_rect.width * backing_scale).round().max(16.0) as usize;
        let px_h = (local_rect.height * backing_scale).round().max(16.0) as usize;

        if px_h > max_stitched_height(px_w as u32) as usize {
            return Err(current_lang()
                .pick(
                    "选区太大，请缩小后重试",
                    "Select a smaller area for scrolling capture",
                )
                .into());
        }
        let cfg = RegionStreamConfig {
            display_id,
            source_rect_points: local_rect,
            output_px_width: px_w,
            output_px_height: px_h,
            fps: 12,
            video_yuv: false,
            shows_cursor: false,
            capture_system_audio: false,
            capture_microphone: false,
        };

        let stream = {
            let stitcher = Arc::clone(&stitcher);
            let last_height = Arc::clone(&last_height);
            let limit_hit = Arc::clone(&limit_hit);
            let alignment_lost = Arc::clone(&alignment_lost);
            let auto_scroll = Arc::clone(&auto_scroll);
            RegionStreamSession::start(cfg, move |sample, kind| {
                if kind != SCStreamOutputType::Screen || limit_hit.load(Ordering::Relaxed) {
                    return;
                }
                let Some(rgba) = sample_buffer_to_rgba(sample) else {
                    return;
                };
                if let Ok(mut st) = stitcher.lock() {
                    match st.push_frame(rgba) {
                        StitchOutcome::Initialized => {
                            last_height.store(st.total_height(), Ordering::Relaxed);
                        }
                        StitchOutcome::Appended { total_height, .. } => {
                            last_height.store(total_height, Ordering::Relaxed);
                        }
                        StitchOutcome::HeightLimitReached => {
                            last_height.store(st.total_height(), Ordering::Relaxed);
                            limit_hit.store(true, Ordering::Relaxed);
                        }
                        StitchOutcome::NoMovement => {}
                        StitchOutcome::AlignmentLost => {
                            auto_scroll.store(false, Ordering::Relaxed);
                        }
                    }
                    alignment_lost.store(st.alignment_lost(), Ordering::Relaxed);
                }
            })?
        };

        // 1. Click-through green frame window outlining the exact scrolling region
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
            let green = CGColor::new_srgb(0.20, 0.86, 0.50, 0.95);
            l.setBorderColor(Some(&green));
            l.setCornerRadius(4.0);
        }
        border_window.setContentView(Some(&border_view));
        border_window.orderFrontRegardless();

        // 2. Floating Liquid Glass control & live preview panel placed beside the region
        let panel_w = panel_rect.width;
        let panel_h = panel_rect.height;
        let panel_frame = CGRect::new(
            CGPoint::new(panel_rect.x, panel_rect.y),
            CGSize::new(panel_w, panel_h),
        );
        let control_panel: Retained<NSPanel> = unsafe {
            msg_send![
                mtm.alloc::<NSPanel>(),
                initWithContentRect: panel_frame,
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

        let root = NSView::initWithFrame(
            mtm.alloc::<NSView>(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(panel_w, panel_h)),
        );
        let bg = create_floating_capsule_backdrop(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(panel_w, panel_h)),
            14.0,
            mtm,
        );
        root.addSubview(&bg);

        let lang = current_lang();
        let dark = is_dark_effective(mtm);
        let status_label = NSTextField::labelWithString(
            &NSString::from_str(lang.pick("请向下滚动页面…", "Scroll down to capture…")),
            mtm,
        );
        status_label.setFrame(CGRect::new(
            CGPoint::new(12.0, panel_h - 32.0),
            CGSize::new(panel_w - 24.0, 20.0),
        ));
        status_label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            12.0, 0.23,
        )));
        let status_col = if dark {
            NSColor::whiteColor()
        } else {
            NSColor::labelColor()
        };
        status_label.setTextColor(Some(&status_col));
        root.addSubview(&status_label);

        let preview_host = NSView::initWithFrame(
            mtm.alloc::<NSView>(),
            CGRect::new(
                CGPoint::new(12.0, 56.0),
                CGSize::new(panel_w - 24.0, panel_h - 94.0),
            ),
        );
        let preview_layer = CALayer::layer();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        preview_layer.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(panel_w - 24.0, panel_h - 94.0),
        ));
        preview_layer.setContentsGravity(unsafe { kCAGravityResizeAspect });
        let dark_bg = CGColor::new_srgb(0.05, 0.06, 0.08, 0.65);
        preview_layer.setBackgroundColor(Some(&dark_bg));
        preview_layer.setCornerRadius(8.0);
        preview_layer.setMasksToBounds(true);
        CATransaction::commit();
        preview_host.setLayer(Some(&preview_layer));
        preview_host.setWantsLayer(true);
        root.addSubview(&preview_host);

        let primary_h = screens
            .firstObject()
            .map(|s| s.frame().size.height)
            .unwrap_or(1080.0);
        let center_cg_x = global_appkit_rect.mid_x();
        let center_cg_y = primary_h - global_appkit_rect.mid_y();

        let alloc = mtm.alloc::<Self>().set_ivars(ScrollHudIvars {
            stitcher: RefCell::new(Some(Arc::clone(&stitcher))),
            retry_image: RefCell::new(None),
            stream: RefCell::new(Some(stream)),
            border_window,
            control_panel: control_panel.clone(),
            preview_layer,
            status_label,
            poll_timer: RefCell::new(None),
            auto_scroll,
            backing_scale,
            center_cg_point: (center_cg_x, center_cg_y),
            on_finish: RefCell::new(Some(Box::new(on_finish))),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(alloc), init] };

        // Uniform bespoke 18x18pt icon action bar with instant bilingual hover tooltips
        let target: &AnyObject = &ctrl;
        for (icon, tip, frame, action, style) in [
            (
                CapoIcon::Pin,
                lang.pick("贴图到桌面", "Pin to Desktop"),
                CGRect::new(CGPoint::new(12.0, 14.0), CGSize::new(46.0, 32.0)),
                sel!(finishPin:),
                IconButtonStyle::Normal,
            ),
            (
                CapoIcon::Save,
                lang.pick("保存长图到文件", "Save Long Screenshot"),
                CGRect::new(CGPoint::new(64.0, 14.0), CGSize::new(46.0, 32.0)),
                sel!(finishSave:),
                IconButtonStyle::Normal,
            ),
            (
                CapoIcon::Cancel,
                lang.pick("取消长截图", "Cancel"),
                CGRect::new(CGPoint::new(116.0, 14.0), CGSize::new(42.0, 32.0)),
                sel!(cancelScroll:),
                IconButtonStyle::Normal,
            ),
            (
                CapoIcon::Done,
                lang.pick("复制长图并完成", "Copy & Done"),
                CGRect::new(CGPoint::new(164.0, 14.0), CGSize::new(52.0, 32.0)),
                sel!(finishCopy:),
                IconButtonStyle::PrimaryAccent,
            ),
        ] {
            let b = CapoIconButton::new(icon, tip, frame, 0, style, target, action, mtm);
            root.addSubview(&b);
        }

        control_panel.setContentView(Some(&root));
        control_panel.orderFrontRegardless();

        // 5Hz zero-clone thumbnail preview refresh (+ optional auto-scroll)
        let controller = Weak::from_retained(&ctrl);
        let last_rendered_h = Cell::new(0u32);
        let idle_pulses = Cell::new(0u32);
        let stopped_at_height = Cell::new(None);
        let timer_block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let Some(this) = controller.load() else {
                unsafe { timer.as_ref() }.invalidate();
                return;
            };
            let lang = current_lang();
            let h = last_height.load(Ordering::Relaxed);
            let hit = limit_hit.load(Ordering::Relaxed);
            let lost = alignment_lost.load(Ordering::Relaxed);
            let interrupted = this
                .ivars()
                .stream
                .borrow()
                .as_ref()
                .and_then(|s| s.interruption());
            if interrupted.is_some() {
                this.ivars().auto_scroll.store(false, Ordering::Relaxed);
            }
            if h != last_rendered_h.get() {
                idle_pulses.set(0);
                stopped_at_height.set(None);
            }
            if this.ivars().auto_scroll.load(Ordering::Relaxed) && h > 0 && !lost && !hit {
                if idle_pulses.get() >= 10 {
                    this.ivars().auto_scroll.store(false, Ordering::Relaxed);
                    stopped_at_height.set(Some(h));
                } else {
                    send_gentle_scroll_down(this.ivars().center_cg_point);
                    idle_pulses.set(idle_pulses.get() + 1);
                }
            }
            if interrupted.is_some() {
                let status = if h > 0 {
                    lang.pick(
                        "采集已停止，可导出已有画面",
                        "Capture stopped. Partial image ready.",
                    )
                } else {
                    lang.pick(
                        "采集已停止，请取消后重试",
                        "Capture stopped. Cancel and retry.",
                    )
                };
                this.ivars()
                    .status_label
                    .setStringValue(&NSString::from_str(status));
            } else if lost {
                this.ivars()
                    .status_label
                    .setStringValue(&NSString::from_str(
                        lang.pick("拼接中断，请滚回预览末尾", "Lost overlap. Scroll back."),
                    ));
            } else if hit {
                let s = format!("{}: {h} px", lang.pick("已达上限", "Max height"));
                this.ivars()
                    .status_label
                    .setStringValue(&NSString::from_str(&s));
            } else if stopped_at_height.get() == Some(h) {
                this.ivars()
                    .status_label
                    .setStringValue(&NSString::from_str(lang.pick(
                        "画面未移动，自动滚动已暂停",
                        "No movement · auto-scroll paused",
                    )));
            } else if h > 0 {
                let s = format!(
                    "{}: {h} px · {}",
                    lang.pick("已拼接", "Stitched"),
                    lang.pick("继续滚屏", "Keep scrolling")
                );
                this.ivars()
                    .status_label
                    .setStringValue(&NSString::from_str(&s));
            }

            if h != last_rendered_h.get()
                && let Ok(st) = stitcher.lock()
                && this.update_preview(&st)
            {
                last_rendered_h.set(h);
            }
        });
        let timer = unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(0.2, true, &timer_block);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            timer
        };
        *ctrl.ivars().poll_timer.borrow_mut() = Some(timer);

        Ok(ctrl)
    }

    fn update_preview(&self, stitcher: &ScrollStitcher) -> bool {
        let Some(image) = stitcher
            .build_thumbnail(240, 240)
            .and_then(|buf| rgba_to_cgimage(&buf, None))
        else {
            return false;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let contents = unsafe { &*((&*image) as *const CGImage as *const AnyObject) };
        unsafe { self.ivars().preview_layer.setContents(Some(contents)) };
        CATransaction::commit();
        true
    }

    fn snapshot_for_export(
        &self,
        export: ScrollExport,
        allow_partial: bool,
    ) -> Option<CFRetained<CGImage>> {
        let stitcher = self.ivars().stitcher.borrow().clone()?;
        let interrupted = self
            .ivars()
            .stream
            .borrow()
            .as_ref()
            .and_then(|stream| stream.interruption());
        // Check alignment and take the export snapshot under the same lock.
        let snapshot = match stitcher.lock() {
            Ok(st)
                if st.total_height() > 0
                    && (st.alignment_lost() || interrupted.is_some())
                    && !allow_partial =>
            {
                let height = st.total_height();
                drop(st);
                self.confirm_partial_export(export, height, interrupted.as_deref());
                return None;
            }
            Ok(mut st) => {
                let image = st.with_image(|buf| rgba_to_cgimage(buf, None));
                if image.is_some() {
                    self.update_preview(&st);
                }
                image
            }
            Err(_) => None,
        };
        if snapshot.is_some() {
            self.stop_capture();
        } else {
            self.ivars()
                .status_label
                .setStringValue(&NSString::from_str(current_lang().pick(
                    "还没有可导出的画面，请重试",
                    "No image to export yet. Try again.",
                )));
        }
        snapshot
    }

    fn finish_with(&self, export: ScrollExport, allow_partial: bool) {
        let Some(image) = self
            .ivars()
            .retry_image
            .take()
            .or_else(|| self.snapshot_for_export(export, allow_partial))
        else {
            return;
        };
        let Some(deliver) = self.ivars().on_finish.take() else {
            return;
        };
        let action = match export {
            ScrollExport::Copy => ScrollFinishAction::Copy(image.clone()),
            ScrollExport::Save => ScrollFinishAction::Save(image.clone()),
            ScrollExport::Pin => ScrollFinishAction::Pin(image.clone(), self.ivars().backing_scale),
        };
        // Successful delivery releases the app delegate's strong reference to this controller.
        let controller = self.retain();
        if deliver(action) {
            controller.teardown();
        } else {
            controller.ivars().retry_image.replace(Some(image));
            controller.ivars().on_finish.replace(Some(deliver));
            controller
                .ivars()
                .status_label
                .setStringValue(&NSString::from_str(current_lang().pick(
                    "导出失败，可重试或换一种方式",
                    "Export failed. Retry or switch actions.",
                )));
        }
    }

    fn confirm_partial_export(
        &self,
        export: ScrollExport,
        height: u32,
        interruption: Option<&str>,
    ) {
        let panel = &self.ivars().control_panel;
        if panel.attachedSheet().is_some() {
            return;
        }
        let lang = current_lang();
        let alert = NSAlert::new(self.mtm());
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(
            lang.pick("长截图拼接已中断", "The screenshot has a gap"),
        ));
        let instruction = interruption.unwrap_or_else(|| {
            lang.pick(
            "请滚回预览图末尾继续拼接，或仅导出已拼接部分。",
            "Scroll back to the end of the preview to continue, or export the stitched portion.",
        )
        });
        let text = format!(
            "{}: {height} px\n{instruction}",
            lang.pick("已拼接", "Stitched")
        );
        alert.setInformativeText(&NSString::from_str(&text));
        let back = if interruption.is_some() {
            lang.pick("返回", "Back")
        } else {
            lang.pick("继续拼接", "Keep Capturing")
        };
        alert.addButtonWithTitle(&NSString::from_str(back));
        let title = match export {
            ScrollExport::Copy => lang.pick("仅复制已拼接部分", "Copy Stitched Portion"),
            ScrollExport::Save => lang.pick("仅保存已拼接部分", "Save Stitched Portion"),
            ScrollExport::Pin => lang.pick("仅贴出已拼接部分", "Pin Stitched Portion"),
        };
        alert.addButtonWithTitle(&NSString::from_str(title));
        let controller = self.retain();
        let handler = RcBlock::new(move |response| {
            if response == NSAlertSecondButtonReturn {
                controller.finish_with(export, true);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(panel, Some(&handler));
    }

    fn stop_capture(&self) {
        self.ivars().stitcher.take();
        if let Some(t) = self.ivars().poll_timer.borrow_mut().take() {
            t.invalidate();
        }
        if let Some(s) = self.ivars().stream.borrow_mut().take() {
            std::thread::spawn(move || s.stop());
        }
        self.ivars().border_window.orderOut(None);
    }

    pub fn teardown(&self) {
        hide_tooltip();
        self.stop_capture();
        self.ivars().retry_image.take();
        if let Some(sheet) = self.ivars().control_panel.attachedSheet() {
            self.ivars().control_panel.endSheet(&sheet);
        }
        self.ivars().control_panel.orderOut(None);
    }
}

fn place_scroll_panel(selection: Rect, visible: Rect) -> Rect {
    let w = 228.0;
    let h = 310.0;
    let gap = 12.0;
    let top = selection.max_y() - h;
    let right = selection.max_x() - w;
    for (x, y) in [
        (selection.max_x() + gap, top),
        (selection.x - gap - w, top),
        (right, selection.max_y() + gap),
        (right, selection.y - gap - h),
    ] {
        let panel = Rect::new(x, y, w, h).clamp_within(visible);
        if panel.intersect(selection).is_none() {
            return panel;
        }
    }
    Rect::new(right - gap, top - gap, w, h).clamp_within(visible)
}

#[cfg(test)]
#[test]
fn scroll_panel_stays_on_the_selected_display_and_prefers_outside() {
    let visible = Rect::new(-1280.0, -800.0, 1280.0, 760.0);
    let right_edge = Rect::new(-400.0, -600.0, 400.0, 450.0);
    let panel = place_scroll_panel(right_edge, visible);
    assert!(panel.max_x() < right_edge.x);
    assert_eq!(panel.intersect(visible), Some(panel));

    let wide = Rect::new(-1280.0, -740.0, 1280.0, 160.0);
    let panel = place_scroll_panel(wide, visible);
    assert!(panel.y > wide.max_y());
    assert_eq!(panel.intersect(visible), Some(panel));

    let full_screen = Rect::new(-1280.0, -800.0, 1280.0, 800.0);
    let panel = place_scroll_panel(full_screen, visible);
    assert_eq!(panel.intersect(visible), Some(panel));
    assert_eq!((panel.width, panel.height), (228.0, 310.0));
}

fn send_gentle_scroll_down((cx, cy): (f64, f64)) {
    let pt = CGPoint::new(cx, cy);
    if let Some(move_ev) = objc2_core_graphics::CGEvent::new_mouse_event(
        None,
        objc2_core_graphics::CGEventType::MouseMoved,
        pt,
        objc2_core_graphics::CGMouseButton::Left,
    ) {
        objc2_core_graphics::CGEvent::post(
            objc2_core_graphics::CGEventTapLocation::HIDEventTap,
            Some(&move_ev),
        );
    }
    if let Some(scroll_ev) = objc2_core_graphics::CGEvent::new_scroll_wheel_event2(
        None,
        objc2_core_graphics::CGScrollEventUnit::Pixel,
        1,
        -90,
        0,
        0,
    ) {
        objc2_core_graphics::CGEvent::post(
            objc2_core_graphics::CGEventTapLocation::HIDEventTap,
            Some(&scroll_ev),
        );
    }
}
