//! Screen & GIF Recording HUD:
//! - Click-through red outline around the recording region (automatically excluded from SCStream via Capo PID)
//! - Liquid Glass recording control capsule (red indicator dot, MM:SS timer, Pause/Resume, Stop, Cancel)
//! - Post-recording compact preview window with hardware `AVPlayerLayer` playback (reusing Velo's pattern),
//!   Reveal in Finder, and Copy File actions

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSApplication, NSBackingStoreType, NSBezelStyle, NSButton, NSColor, NSFont, NSPanel, NSSavePanel, NSScreen,
    NSTextField, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_av_foundation::{AVPlayer, AVPlayerItem, AVPlayerLayer};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{
    NSArray, NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer, NSURL,
};
use objc2_quartz_core::CATransaction;

use crate::core::geometry::Rect;
use crate::core::settings::{RecordingFormat, current_lang};
use crate::platform::pasteboard::copy_file_url_to_pasteboard;
use crate::platform::output::{RecordingFile, UnsavedGif};
use crate::platform::recorder::{ActiveRecorder, RecordingOptions, RecordingStopReason, RecoveredRecording};
use crate::ui::glass::{create_floating_capsule_backdrop, is_dark_effective};
use crate::ui::icons::{CapoIcon, CapoIconButton, IconButtonStyle, hide_tooltip};

pub enum RecordingFinishEvent {
    Saved(PathBuf, RecordingFormat, RecordingStopReason),
    Recovered(RecoveredRecording, RecordingFormat, RecordingStopReason, String),
    Error(String),
    Cancelled,
}

struct RecordingSession {
    recorder: ActiveRecorder,
    on_finish: Box<dyn FnOnce(RecordingFinishEvent)>,
}

enum FinishAction {
    Save,
    Discard,
}

pub struct RecordingHudIvars {
    session: RefCell<Option<RecordingSession>>,
    format: RecordingFormat,
    border_window: Retained<NSWindow>,
    control_panel: Retained<NSPanel>,
    timer_label: Retained<NSTextField>,
    pause_button: RefCell<Option<Retained<CapoIconButton>>>,
    tick_timer: RefCell<Option<Retained<NSTimer>>>,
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
                let lang = current_lang();
                if let Some(ref btn) = *self.ivars().pause_button.borrow() {
                    if paused {
                        btn.set_icon_and_tooltip(
                            CapoIcon::Play,
                            lang.pick("继续录制", "Resume Recording"),
                        );
                    } else {
                        btn.set_icon_and_tooltip(
                            CapoIcon::Pause,
                            lang.pick("暂停录制", "Pause Recording"),
                        );
                    }
                }
            }
        }

        #[unsafe(method(stopRecording:))]
        fn stop_recording(&self, _sender: Option<&AnyObject>) {
            self.stop_now();
        }

        #[unsafe(method(cancelRecording:))]
        fn cancel_recording(&self, _sender: Option<&AnyObject>) {
            self.finish_recording(FinishAction::Discard);
        }
    }
);

impl RecordingHudController {
    pub fn start(
        opts: RecordingOptions,
        global_appkit_rect: Rect,
        on_finish: impl Fn(RecordingFinishEvent) + 'static,
        mtm: MainThreadMarker,
    ) -> Result<Retained<Self>, String> {
        let format = opts.format;
        let center = CGPoint::new(global_appkit_rect.mid_x(), global_appkit_rect.mid_y());
        let screen = NSScreen::screens(mtm).iter().find(|s| objc2_core_graphics::CGRectContainsPoint(s.frame(), center))
            .ok_or_else(|| current_lang().pick("找不到选区所在的屏幕", "Recording display unavailable").to_string())?;
        let visible = screen.visibleFrame();
        let recorder = ActiveRecorder::start(opts)?;

        // 1. Click-through red border around the captured region
        let border_frame = CGRect::new(
            CGPoint::new(global_appkit_rect.x - 3.0, global_appkit_rect.y - 3.0),
            CGSize::new(global_appkit_rect.width + 6.0, global_appkit_rect.height + 6.0),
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

        // 2. Liquid Glass floating recording control capsule (compact SF Symbols)
        let cap_w = 244.0;
        let cap_h = 44.0;
        let cap_y = if global_appkit_rect.y - visible.origin.y >= cap_h + 10.0 {
            global_appkit_rect.y - cap_h - 10.0
        } else {
            global_appkit_rect.max_y() + 10.0
        };
        let capsule = Rect::new(global_appkit_rect.mid_x() - cap_w * 0.5, cap_y, cap_w, cap_h)
            .clamp_within(Rect::new(visible.origin.x, visible.origin.y, visible.size.width, visible.size.height));
        let cap_frame = CGRect::new(CGPoint::new(capsule.x, capsule.y), CGSize::new(capsule.width, capsule.height));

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

        let root = NSView::initWithFrame(
            mtm.alloc::<NSView>(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(cap_w, cap_h)),
        );
        let bg = create_floating_capsule_backdrop(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(cap_w, cap_h)),
            13.0,
            mtm,
        );
        root.addSubview(&bg);

        // Red recording dot
        let dot = NSView::initWithFrame(
            mtm.alloc::<NSView>(),
            CGRect::new(CGPoint::new(14.0, 17.0), CGSize::new(10.0, 10.0)),
        );
        dot.setWantsLayer(true);
        if let Some(l) = dot.layer() {
            l.setCornerRadius(5.0);
            let red = CGColor::new_srgb(0.98, 0.23, 0.22, 1.0);
            l.setBackgroundColor(Some(&red));
        }
        root.addSubview(&dot);

        let badge = match format {
            RecordingFormat::Mp4 => "MP4 00:00",
            RecordingFormat::Gif => "GIF 00:00",
        };
        let dark = is_dark_effective(mtm);
        let lang = current_lang();
        let timer_label = NSTextField::labelWithString(&NSString::from_str(badge), mtm);
        timer_label.setFrame(CGRect::new(CGPoint::new(30.0, 12.0), CGSize::new(90.0, 20.0)));
        timer_label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(12.5, 0.30)));
        let timer_col = if dark {
            NSColor::whiteColor()
        } else {
            NSColor::labelColor()
        };
        timer_label.setTextColor(Some(&timer_col));
        root.addSubview(&timer_label);

        let alloc = mtm.alloc::<Self>().set_ivars(RecordingHudIvars {
            session: RefCell::new(Some(RecordingSession {
                recorder,
                on_finish: Box::new(on_finish),
            })),
            format,
            border_window,
            control_panel: control_panel.clone(),
            timer_label,
            pause_button: RefCell::new(None),
            tick_timer: RefCell::new(None),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(alloc), init] };

        let target: &AnyObject = &ctrl;
        let pause_button = CapoIconButton::new(
            CapoIcon::Pause,
            lang.pick("暂停录制", "Pause Recording"),
            CGRect::new(CGPoint::new(124.0, 7.0), CGSize::new(34.0, 30.0)),
            0,
            IconButtonStyle::Normal,
            target,
            sel!(togglePause:),
            mtm,
        );
        let stop_button = CapoIconButton::new(
            CapoIcon::Stop,
            lang.pick("停止并保存录制", "Stop & Save"),
            CGRect::new(CGPoint::new(164.0, 7.0), CGSize::new(36.0, 30.0)),
            0,
            IconButtonStyle::DestructiveFilled,
            target,
            sel!(stopRecording:),
            mtm,
        );
        let cancel_button = CapoIconButton::new(
            CapoIcon::Cancel,
            lang.pick("放弃录制", "Discard Recording"),
            CGRect::new(CGPoint::new(206.0, 7.0), CGSize::new(30.0, 30.0)),
            0,
            IconButtonStyle::Normal,
            target,
            sel!(cancelRecording:),
            mtm,
        );

        root.addSubview(&pause_button);
        root.addSubview(&stop_button);
        root.addSubview(&cancel_button);
        *ctrl.ivars().pause_button.borrow_mut() = Some(pause_button);

        control_panel.setContentView(Some(&root));
        control_panel.orderFrontRegardless();

        // Update elapsed MM:SS label every 0.25s
        let controller = Weak::from_retained(&ctrl);
        let tick_block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let Some(this) = controller.load() else {
                unsafe { timer.as_ref() }.invalidate();
                return;
            };
            let status = this.ivars().session.borrow().as_ref().map(|session| {
                let rec = &session.recorder;
                (rec.should_finalize(), rec.elapsed_secs(), rec.is_paused())
            });
            let Some((limit_reached, secs, paused)) = status else {
                return;
            };
            if limit_reached {
                this.stop_now();
                return;
            }
            let prefix = match this.ivars().format {
                RecordingFormat::Mp4 => "MP4",
                RecordingFormat::Gif => "GIF",
            };
            let state_tag = if paused { current_lang().pick(" 暂停", " ⏸") } else { "" };
            let s = format!("{prefix} {:02}:{:02}{state_tag}", secs / 60, secs % 60);
            this.ivars().timer_label.setStringValue(&NSString::from_str(&s));
        });
        let timer = unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(0.25, true, &tick_block);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            timer
        };
        *ctrl.ivars().tick_timer.borrow_mut() = Some(timer);

        Ok(ctrl)
    }

    pub fn stop_now(&self) {
        self.finish_recording(FinishAction::Save);
    }

    fn finish_recording(&self, action: FinishAction) {
        let Some(RecordingSession { recorder, on_finish }) = self.ivars().session.take() else {
            return;
        };
        recorder.stop_clock();
        self.stop_timers_and_windows();
        let format = self.ivars().format;
        let on_finish = MainThreadBound::new(on_finish, self.mtm());
        std::thread::spawn(move || {
            let event = match action {
                FinishAction::Save => match recorder.finish_with_reason() {
                    Ok((RecordingFile::Saved(path), reason)) => RecordingFinishEvent::Saved(path, format, reason),
                    Ok((RecordingFile::Recovered(file, error), reason)) => RecordingFinishEvent::Recovered(file, format, reason, error),
                    Ok((RecordingFile::UnsavedGif(gif, error), reason)) => {
                        DispatchQueue::main().exec_async(move || {
                            let mtm = MainThreadMarker::new().expect("main dispatch queue");
                            recover_unsaved_gif(gif, &error, reason, on_finish, mtm);
                        });
                        return;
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
                on_finish.into_inner(mtm)(event);
            });
        });
    }

    fn stop_timers_and_windows(&self) {
        hide_tooltip();
        if let Some(t) = self.ivars().tick_timer.borrow_mut().take() {
            t.invalidate();
        }
        self.ivars().border_window.orderOut(None);
        self.ivars().control_panel.orderOut(None);
    }
}

fn recording_save_panel(path: &Path, mtm: MainThreadMarker) -> Retained<NSSavePanel> {
    let panel = NSSavePanel::savePanel(mtm);
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        panel.setNameFieldStringValue(&NSString::from_str(name));
    }
    if let Some(ext) = path.extension().and_then(|n| n.to_str()) {
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_slice(&[&*NSString::from_str(ext)])));
    }
    panel
}

/// The delegate keeps its active-recording quit guard until this completion runs.
fn recover_unsaved_gif(
    gif: UnsavedGif,
    error: &str,
    reason: RecordingStopReason,
    on_finish: MainThreadBound<Box<dyn FnOnce(RecordingFinishEvent)>>,
    mtm: MainThreadMarker,
) {
    let lang = current_lang();
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    let path = loop {
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(lang.pick("GIF 尚未保存", "Your GIF is unsaved")));
        let detail = lang.pick(
            "录制仅保留在内存中。请选择可写位置，或确认永久丢弃这段录制。",
            "The recording is held in memory. Choose a writable location or permanently discard the recording.",
        );
        alert.setInformativeText(&NSString::from_str(&format!("{detail}\n\n{error}")));
        alert.addButtonWithTitle(&NSString::from_str(lang.pick("另存为…", "Save As…")));
        let discard = alert.addButtonWithTitle(&NSString::from_str(lang.pick("永久丢弃录制", "Permanently Discard Recording")));
        discard.setKeyEquivalent(&NSString::from_str(""));
        let choice = alert.runModal();
        if choice == objc2_app_kit::NSAlertFirstButtonReturn {
            let panel = recording_save_panel(Path::new(&gif.suggested_name), mtm);
            if panel.runModal() == objc2_app_kit::NSModalResponseOK
                && let Some(path) = panel.URL().and_then(|url| url.to_file_path()) {
                break path;
            }
        } else if choice == objc2_app_kit::NSAlertSecondButtonReturn {
            on_finish.into_inner(mtm)(RecordingFinishEvent::Cancelled);
            return;
        }
    };
    std::thread::spawn(move || {
        let saved = gif.save_as(path);
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main queue");
            match saved {
                Ok(path) => on_finish.into_inner(mtm)(RecordingFinishEvent::Saved(path, RecordingFormat::Gif, reason)),
                Err(error) => recover_unsaved_gif(gif, &error, reason, on_finish, mtm),
            }
        });
    });
}

use objc2_app_kit::NSWindowDelegate;

/// Compact post-recording preview panel with hardware `AVPlayerLayer` playback (reusing Velo's pattern).
struct PreviewPanelIvars {
    file_path: PathBuf,
    recovery: Option<Arc<RecoveredRecording>>,
    format: RecordingFormat,
    player: RefCell<Option<Retained<AVPlayer>>>,
    panel: Retained<NSPanel>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PreviewPanelIvars]
    struct RecordingPreviewController;

    unsafe impl NSObjectProtocol for RecordingPreviewController {}

    unsafe impl NSWindowDelegate for RecordingPreviewController {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &objc2_foundation::NSNotification) {
            if let Some(player) = self.ivars().player.borrow_mut().take() {
                unsafe { player.pause() };
            }
            self.ivars().panel.setDelegate(None);
            ACTIVE_PREVIEWS.with(|list| list.borrow_mut().retain(|ctrl| !std::ptr::eq(&**ctrl, self)));
        }
    }

    impl RecordingPreviewController {
        #[unsafe(method(revealInFinder:))]
        fn reveal_in_finder(&self, _sender: Option<&AnyObject>) {
            if let Some(url) = NSURL::from_file_path(&self.ivars().file_path) {
                let ws = NSWorkspace::sharedWorkspace();
                let urls = NSArray::from_slice(&[&*url]);
                ws.activateFileViewerSelectingURLs(&urls);
            }
        }

        #[unsafe(method(copyFile:))]
        fn copy_file(&self, _sender: Option<&AnyObject>) {
            let lang = current_lang();
            let message = if copy_file_url_to_pasteboard(&self.ivars().file_path) {
                lang.pick("已复制文件", "File copied")
            } else {
                lang.pick("复制文件失败", "Could not copy file")
            };
            self.ivars().panel.setTitle(&NSString::from_str(message));
        }

        #[unsafe(method(saveRecordingAs:))]
        fn save_recording_as(&self, sender: &NSButton) {
            let Some(file) = self.ivars().recovery.clone() else {
                return;
            };
            let panel = recording_save_panel(&file.path, self.mtm());
            let controller = Weak::new(self);
            let button = Weak::new(sender);
            let chooser = panel.clone();
            let selection = RcBlock::new(move |response: isize| {
                if response != 1 {
                    return;
                }
                let (Some(this), Some(button), Some(path)) = (
                    controller.load(), button.load(), chooser.URL().and_then(|url| url.to_file_path()),
                ) else {
                    return;
                };
                button.setEnabled(false);
                let ui = MainThreadBound::new((Weak::from_retained(&this), button), this.mtm());
                let file = Arc::clone(&file);
                std::thread::spawn(move || {
                    let result = file.save_as(path);
                    DispatchQueue::main().exec_async(move || {
                        let mtm = MainThreadMarker::new().expect("main queue");
                        let (controller, button) = ui.into_inner(mtm);
                        let Some(this) = controller.load() else { return; };
                        button.setEnabled(true);
                        match result {
                            Ok(path) => {
                                this.ivars().panel.close();
                                show_recording_preview(&path, this.ivars().format, mtm);
                            }
                            Err(error) => {
                                let alert = NSAlert::new(mtm);
                                alert.setMessageText(&NSString::from_str(current_lang().pick("另存为失败，录制已保留", "Save As failed. Your recording is retained.")));
                                alert.setInformativeText(&NSString::from_str(&error));
                                alert.runModal();
                            }
                        }
                    });
                });
            });
            panel.beginSheetModalForWindow_completionHandler(&self.ivars().panel, &selection);
        }

        #[unsafe(method(closePreview:))]
        fn close_preview(&self, _sender: Option<&AnyObject>) {
            let panel = self.ivars().panel.clone();
            panel.close();
        }
    }
);

thread_local! {
    static ACTIVE_PREVIEWS: RefCell<Vec<Retained<RecordingPreviewController>>> = const { RefCell::new(Vec::new()) };
}

pub fn show_recording_preview(path: &Path, format: RecordingFormat, mtm: MainThreadMarker) {
    show_preview(path, format, None, mtm);
}

pub(crate) fn show_recovered_preview(file: RecoveredRecording, format: RecordingFormat, error: &str, mtm: MainThreadMarker) {
    let path = file.path.clone();
    show_preview(&path, format, Some((Arc::new(file), error)), mtm);
}

fn show_preview(path: &Path, format: RecordingFormat, recovery: Option<(Arc<RecoveredRecording>, &str)>, mtm: MainThreadMarker) {
    let w = 440.0;
    let media_y = if recovery.is_some() { 82.0 } else { 52.0 };
    let h = media_y + 248.0;
    let screen = NSScreen::mainScreen(mtm)
        .map(|s| s.visibleFrame())
        .unwrap_or_else(|| CGRect::new(CGPoint::new(100.0, 100.0), CGSize::new(1200.0, 800.0)));
    let frame = CGRect::new(
        CGPoint::new(
            screen.origin.x + screen.size.width - w - 24.0,
            screen.origin.y + 24.0,
        ),
        CGSize::new(w, h),
    );

    let panel: Retained<NSPanel> = unsafe {
        msg_send![
            mtm.alloc::<NSPanel>(),
            initWithContentRect: frame,
            styleMask: NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::UtilityWindow,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    unsafe { panel.setReleasedWhenClosed(false) };
    let size_kb = std::fs::metadata(path).map(|m| m.len() / 1024).unwrap_or(0);
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("录制完成");
    panel.setTitle(&NSString::from_str(&format!("{fname} ({size_kb} KB)")));
    panel.setLevel(5);
    panel.setFloatingPanel(true);

    let root = NSView::initWithFrame(
        mtm.alloc::<NSView>(),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)),
    );

    let lang = current_lang();
    if let Some((_, error)) = &recovery {
        let text = lang.pick("未能保存到所选目录。已保留录制，可另存为。", "Recording retained. Choose Save As to use another folder.");
        let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        label.setFrame(CGRect::new(CGPoint::new(14.0, 46.0), CGSize::new(w - 28.0, 32.0)));
        label.setToolTip(Some(&NSString::from_str(&format!("{}\n{error}", path.display()))));
        root.addSubview(&label);
    }
    let media_frame = CGRect::new(CGPoint::new(12.0, media_y), CGSize::new(w - 24.0, h - media_y - 12.0));
    let mut player_opt: Option<Retained<AVPlayer>> = None;

    if format == RecordingFormat::Mp4
        && let Some(url) = NSURL::from_file_path(path)
    {
        // Strict Velo layer-hosting separation for AVPlayerLayer
        let host = NSView::initWithFrame(mtm.alloc::<NSView>(), media_frame);
        let item = unsafe { AVPlayerItem::initWithURL(AVPlayerItem::alloc(mtm), &url) };
        let player = unsafe { AVPlayer::initWithPlayerItem(AVPlayer::alloc(mtm), Some(&item)) };
        let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&player)) };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), media_frame.size));
        CATransaction::commit();
        host.setLayer(Some(&layer));
        host.setWantsLayer(true);
        root.addSubview(&host);
        unsafe {
            player.play();
        }
        player_opt = Some(player);
    } else if let Ok(bytes) = std::fs::read(path)
        && let Some(cg) = crate::platform::pasteboard::decode_cgimage_from_bytes(&bytes)
    {
        let host = NSView::initWithFrame(mtm.alloc::<NSView>(), media_frame);
        let layer = objc2_quartz_core::CALayer::layer();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), media_frame.size));
        layer.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspect });
        let any_img: &AnyObject =
            unsafe { &*((&*cg) as *const objc2_core_graphics::CGImage as *const AnyObject) };
        unsafe {
            layer.setContents(Some(any_img));
        }
        CATransaction::commit();
        host.setLayer(Some(&layer));
        host.setWantsLayer(true);
        root.addSubview(&host);
    }

    let ctrl_alloc = mtm.alloc::<RecordingPreviewController>().set_ivars(PreviewPanelIvars {
        file_path: path.to_path_buf(),
        recovery: recovery.map(|(file, _)| file),
        format,
        player: RefCell::new(player_opt),
        panel: panel.clone(),
    });
    let ctrl: Retained<RecordingPreviewController> = unsafe { msg_send![super(ctrl_alloc), init] };

    panel.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*ctrl)));
    let mut buttons = vec![
        (
            lang.pick("在 Finder 中显示", "Reveal in Finder"),
            12.0,
            132.0,
            sel!(revealInFinder:),
        ),
        (
            lang.pick("复制文件", "Copy File"),
            152.0,
            96.0,
            sel!(copyFile:),
        ),
        (lang.pick("关闭", "Close"), w - 84.0, 72.0, sel!(closePreview:)),
    ];
    if ctrl.ivars().recovery.is_some() {
        buttons.push((lang.pick("另存为…", "Save As…"), 256.0, 90.0, sel!(saveRecordingAs:)));
    }
    for (title, x, bw, action) in buttons {
        let b = NSButton::initWithFrame(
            mtm.alloc::<NSButton>(),
            CGRect::new(CGPoint::new(x, 12.0), CGSize::new(bw, 28.0)),
        );
        b.setTitle(&NSString::from_str(title));
        b.setBezelStyle(NSBezelStyle::Push);
        unsafe {
            b.setTarget(Some(&*ctrl));
            b.setAction(Some(action));
        }
        root.addSubview(&b);
    }

    panel.setContentView(Some(&root));
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    ACTIVE_PREVIEWS.with(|list| list.borrow_mut().push(ctrl));
    panel.makeKeyAndOrderFront(None);
}
