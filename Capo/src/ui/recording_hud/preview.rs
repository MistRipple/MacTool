mod layout;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::{Retained, Weak, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSApplication, NSBackingStoreType, NSBezelStyle, NSButton,
    NSCellImagePosition, NSColor, NSControlSize, NSEvent, NSEventModifierFlags, NSFont, NSImage,
    NSModalResponseOK, NSPanel, NSPasteboard, NSProgressIndicator, NSProgressIndicatorStyle,
    NSSavePanel, NSScreen, NSTextField, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWorkspace,
};
use objc2_av_foundation::AVPlayer;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use super::media::Media;
use crate::core::geometry::Rect;
use crate::core::settings::{Lang, RecordingFormat, RecordingQuality, current_lang};
use crate::platform::output::{RecordingFile, SaveDestination, ShareFile};
use crate::platform::pasteboard::copy_share_file;
use crate::platform::recorder::{GIF_FRAME_LIMIT, RecordingStopReason};

thread_local! {
    static ACTIVE_PREVIEWS: RefCell<Vec<Retained<RecordingPreviewController>>> = const { RefCell::new(Vec::new()) };
    static LATEST_COPY: Cell<u64> = const { Cell::new(0) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Idle,
    Copy,
    Save,
}

#[derive(Clone, Copy)]
struct CopyRequest {
    sequence: u64,
    pasteboard_change: isize,
}

impl CopyRequest {
    fn is_current(self, latest_sequence: u64, current_change: isize) -> bool {
        self.sequence == latest_sequence && self.pasteboard_change == current_change
    }
}

struct PreparedCopy {
    request: CopyRequest,
    result: Result<(ShareFile, Option<Arc<ShareFile>>), String>,
}

struct PreviewRootIvars {
    controller: RefCell<Option<Weak<RecordingPreviewController>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PreviewRootIvars]
    struct PreviewRootView;

    unsafe impl NSObjectProtocol for PreviewRootView {}

    impl PreviewRootView {
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let flags = event
                .modifierFlags()
                .intersection(NSEventModifierFlags::DeviceIndependentFlagsMask);
            if flags == NSEventModifierFlags::Command
                && let Some(chars) = event.charactersIgnoringModifiers()
                && chars.to_string().eq_ignore_ascii_case("c")
                && let Some(ctrl) = self
                    .ivars()
                    .controller
                    .borrow()
                    .as_ref()
                    .and_then(Weak::load)
            {
                ctrl.start_copy();
                true
            } else {
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            }
        }
    }
);

struct PreviewIvars {
    media: Arc<Media>,
    format: RecordingFormat,
    quality: RecordingQuality,
    directory: PathBuf,
    saved_path: RefCell<Option<PathBuf>>,
    cached_share: RefCell<Option<Arc<ShareFile>>>,
    operation: Cell<Operation>,
    delivered: Cell<bool>,
    pending_copy: RefCell<Option<PreparedCopy>>,
    closing: Cell<bool>,
    window_closed: Cell<bool>,
    confirming: Cell<bool>,
    applying_layout: Cell<bool>,
    user_resized: Cell<bool>,
    feedback_generation: Cell<u64>,
    aspect: f64,
    copy_title: String,
    save_title: String,
    copy_size: CGSize,
    save_size: CGSize,
    notice: String,
    notice_detail: Option<String>,
    panel: Retained<NSPanel>,
    media_host: Retained<NSView>,
    player: RefCell<Option<Retained<AVPlayer>>>,
    metadata: Retained<NSTextField>,
    status: Retained<NSTextField>,
    spinner: Retained<NSProgressIndicator>,
    copy_button: Retained<NSButton>,
    save_button: Retained<NSButton>,
    reveal_button: Retained<NSButton>,
    close_button: Retained<NSButton>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PreviewIvars]
    struct RecordingPreviewController;

    unsafe impl NSObjectProtocol for RecordingPreviewController {}

    unsafe impl NSWindowDelegate for RecordingPreviewController {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _sender: &NSWindow) -> bool {
            self.approve_close()
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _notification: &NSNotification) {
            if !self.ivars().applying_layout.get() {
                self.ivars().user_resized.set(true);
                self.layout_to_current_content();
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            let iv = self.ivars();
            if let Some(player) = iv.player.borrow().as_ref() { unsafe { player.pause() }; }
            if !iv.closing.get() && !iv.delivered.get() {
                // NSWindow.close bypasses windowShouldClose. Retain even a memory-only GIF and
                // restore its panel after the current AppKit close completes.
                iv.media.set_retained(true);
                let ui = MainThreadBound::new(self.retain(), self.mtm());
                DispatchQueue::main().exec_async(move || {
                    let this = ui.into_inner(MainThreadMarker::new().expect("main queue"));
                    if !this.ivars().closing.get() { this.present(); }
                });
                return;
            }
            iv.closing.set(true);
            iv.window_closed.set(true);
            self.retire_if_finished();
        }
    }

    impl RecordingPreviewController {
        #[unsafe(method(copyRecording:))]
        fn copy_recording(&self, _sender: Option<&AnyObject>) {
            self.start_copy();
        }

        #[unsafe(method(saveRecordingAs:))]
        fn save_recording_as(&self, _sender: Option<&AnyObject>) {
            let iv = self.ivars();
            if iv.operation.get() != Operation::Idle || iv.closing.get() || iv.panel.attachedSheet().is_some() { return; }
            let panel = NSSavePanel::savePanel(self.mtm());
            panel.setNameFieldStringValue(&NSString::from_str(&iv.media.name().to_string_lossy()));
            panel.setDirectoryURL(NSURL::from_directory_path(&iv.directory).as_deref());
            let ext = match iv.format { RecordingFormat::Mp4 => "mp4", RecordingFormat::Gif => "gif" };
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_slice(&[&*NSString::from_str(ext)])));
            let chooser = panel.clone();
            let this = self.retain();
            let selection = RcBlock::new(move |response| {
                if response == NSModalResponseOK && let Some(path) = chooser.URL().and_then(|url| url.to_file_path()) {
                    this.save_to(path);
                }
            });
            panel.beginSheetModalForWindow_completionHandler(&iv.panel, &selection);
        }

        #[unsafe(method(revealSavedFile:))]
        fn reveal_saved_file(&self, _sender: Option<&AnyObject>) {
            if let Some(path) = self.ivars().saved_path.borrow().as_ref()
                && let Some(url) = NSURL::from_file_path(path)
            {
                NSWorkspace::sharedWorkspace()
                    .activateFileViewerSelectingURLs(&NSArray::from_slice(&[&*url]));
            }
        }

        #[unsafe(method(closePreview:))]
        fn close_preview(&self, _sender: Option<&AnyObject>) {
            if self.approve_close() { self.close_approved(); }
        }
    }
);

impl RecordingPreviewController {
    fn start_copy(&self) {
        let lang = current_lang();
        if !self.begin(
            Operation::Copy,
            lang.pick("正在准备分享文件…", "Preparing file to copy…"),
        ) {
            return;
        }
        // A slower export must not overwrite a newer copy made in Capo or another app.
        let sequence = LATEST_COPY.with(|seq| {
            seq.set(seq.get().wrapping_add(1));
            seq.get()
        });
        let request = CopyRequest {
            sequence,
            pasteboard_change: NSPasteboard::generalPasteboard().changeCount(),
        };
        let iv = self.ivars();
        let (format, quality) = (iv.format, iv.quality);
        let media = Arc::clone(&iv.media);
        let cached = iv.cached_share.borrow().clone();
        let ui = MainThreadBound::new(self.retain(), self.mtm());
        std::thread::spawn(move || {
            let prepared = autoreleasepool(|_| media.prepare_copy(format, quality, cached));
            DispatchQueue::main().exec_async(move || {
                let this = ui.into_inner(MainThreadMarker::new().expect("main queue"));
                let copy = PreparedCopy {
                    request,
                    result: prepared,
                };
                if this.ivars().confirming.get() {
                    this.ivars().pending_copy.replace(Some(copy));
                } else {
                    this.publish_copy(copy);
                }
            });
        });
    }

    fn present(&self) {
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        self.ivars().panel.makeKeyAndOrderFront(None);
    }

    fn publish_copy(&self, copy: PreparedCopy) {
        let iv = self.ivars();
        let lang = current_lang();
        let result = copy.result.and_then(|(file, cache)| {
            iv.cached_share.replace(cache);
            if iv.closing.get() && !iv.delivered.get() {
                return Ok(());
            }
            if !copy.request.is_current(
                LATEST_COPY.get(),
                NSPasteboard::generalPasteboard().changeCount(),
            ) {
                if iv.closing.get() {
                    return Ok(());
                }
                return Err(lang
                    .pick(
                        "剪贴板内容已更改，请重新复制。",
                        "The clipboard changed. Copy again to replace it.",
                    )
                    .into());
            }
            copy_share_file(file)
        });
        self.finish(result, Operation::Copy);
    }

    fn save_to(&self, destination: PathBuf) {
        let lang = current_lang();
        if !self.begin(
            Operation::Save,
            lang.pick("正在保存录制…", "Saving recording…"),
        ) {
            return;
        }
        let target = match SaveDestination::selected(destination) {
            Ok(target) => target,
            Err(error) => {
                self.finish(Err(error), Operation::Save);
                return;
            }
        };
        let media = Arc::clone(&self.ivars().media);
        let ui = MainThreadBound::new(self.retain(), self.mtm());
        std::thread::spawn(move || {
            let result = media.save_to(target);
            DispatchQueue::main().exec_async(move || {
                let this = ui.into_inner(MainThreadMarker::new().expect("main queue"));
                if let Ok(path) = &result {
                    this.ivars().saved_path.replace(Some(path.clone()));
                    this.ivars()
                        .save_button
                        .setToolTip(Some(&NSString::from_str(&path.to_string_lossy())));
                }
                this.finish(result.map(|_| ()), Operation::Save);
            });
        });
    }

    fn update_layout(&self) {
        if let Some(screen) = self
            .ivars()
            .panel
            .screen()
            .or_else(|| NSScreen::mainScreen(self.mtm()))
        {
            self.layout(screen.visibleFrame(), false);
        }
    }

    fn set_status(&self, text: &str, detail: Option<&str>, color: &NSColor) {
        let field = &self.ivars().status;
        let value = NSString::from_str(text);
        let tooltip = detail.map(|d| NSString::from_str(&format!("{text}\n{d}")));
        field.setStringValue(&value);
        field.setToolTip(if text.is_empty() {
            None
        } else {
            Some(tooltip.as_deref().unwrap_or(&value))
        });
        field.setTextColor(Some(color));
        self.update_layout();
    }

    fn begin(&self, operation: Operation, status: &str) -> bool {
        let iv = self.ivars();
        if iv.closing.get() || iv.operation.get() != Operation::Idle || iv.confirming.get() {
            return false;
        }
        iv.operation.set(operation);
        iv.feedback_generation
            .set(iv.feedback_generation.get().wrapping_add(1));
        iv.copy_button.setEnabled(false);
        iv.save_button.setEnabled(false);
        self.set_status(status, None, &NSColor::secondaryLabelColor());
        unsafe {
            iv.spinner.startAnimation(None);
        }
        true
    }

    fn finish(&self, result: Result<(), String>, action: Operation) {
        let iv = self.ivars();
        iv.operation.set(Operation::Idle);
        unsafe {
            iv.spinner.stopAnimation(None);
        }
        if iv.closing.get() {
            if !iv.delivered.get() || result.is_ok() {
                self.retire_if_finished();
                return;
            }
            // The user closed a previously delivered preview during a second export.
            // If that export failed, keep the recording available and show the error.
            iv.closing.set(false);
            iv.window_closed.set(false);
            self.present();
        }
        iv.copy_button.setEnabled(true);
        iv.save_button.setEnabled(true);
        let lang = current_lang();
        match result {
            Ok(()) => {
                iv.delivered.set(true);
                iv.media.set_retained(false);
                iv.close_button
                    .setTitle(&NSString::from_str(lang.pick("关闭", "Close")));
                iv.close_button.setToolTip(Some(&NSString::from_str(
                    lang.pick("关闭（Esc）", "Close (Esc)"),
                )));
                // Inline button feedback avoids jarring window-height jumps for short success confirmations.
                match action {
                    Operation::Copy => {
                        iv.copy_button
                            .setTitle(&NSString::from_str(lang.pick("✓ 已复制", "✓ Copied")));
                        iv.save_button.setTitle(&NSString::from_str(&iv.save_title));
                    }
                    Operation::Save => {
                        iv.save_button
                            .setTitle(&NSString::from_str(lang.pick("✓ 已保存", "✓ Saved")));
                        iv.copy_button.setTitle(&NSString::from_str(&iv.copy_title));
                    }
                    Operation::Idle => {}
                }
                self.set_status(
                    &iv.notice,
                    iv.notice_detail.as_deref(),
                    &NSColor::secondaryLabelColor(),
                );
                let generation = iv.feedback_generation.get();
                let owner = MainThreadBound::new(Weak::new(self), self.mtm());
                let deadline = Duration::from_millis(1600)
                    .try_into()
                    .expect("short deadline");
                let _ = DispatchQueue::main().after(deadline, move || {
                    let owner = owner.into_inner(MainThreadMarker::new().expect("main queue"));
                    if let Some(this) = owner.load()
                        && this.ivars().feedback_generation.get() == generation
                    {
                        let iv = this.ivars();
                        iv.copy_button.setTitle(&NSString::from_str(&iv.copy_title));
                        iv.save_button.setTitle(&NSString::from_str(&iv.save_title));
                    }
                });
            }
            Err(error) => {
                iv.media.set_retained(true);
                let hint = lang.pick("录制已保留", "Recording retained");
                self.set_status(
                    &format!("{hint} · {error}"),
                    None,
                    &NSColor::systemOrangeColor(),
                );
            }
        }
    }

    fn approve_close(&self) -> bool {
        let iv = self.ivars();
        if iv.closing.get() {
            return true;
        }
        if iv.confirming.get() || iv.panel.attachedSheet().is_some() {
            return false;
        }
        // An accepted Save As may already be committing to the chosen destination.
        if !iv.delivered.get() && iv.operation.get() == Operation::Save {
            return false;
        }
        if !iv.delivered.get() {
            iv.confirming.set(true);
            let discard = confirm_discard(self.mtm(), false);
            iv.confirming.set(false);
            iv.closing.set(discard);
            if discard {
                iv.media.set_retained(false);
            }
            let pending = iv.pending_copy.take();
            if let Some(copy) = pending {
                self.publish_copy(copy);
            }
            return discard;
        }
        iv.closing.set(true);
        iv.media.set_retained(false);
        true
    }

    fn close_approved(&self) {
        let owner = self.retain();
        self.ivars().panel.close();
        // Already-closed windows do not send windowWillClose a second time.
        owner.ivars().window_closed.set(true);
        owner.retire_if_finished();
    }

    fn retire_if_finished(&self) {
        let iv = self.ivars();
        if !iv.window_closed.get() || iv.operation.get() != Operation::Idle {
            return;
        }
        let _during_close = self.retain();
        iv.panel.setDelegate(None);
        ACTIVE_PREVIEWS.with_borrow_mut(|list| list.retain(|ctrl| !std::ptr::eq(&**ctrl, self)));
    }
}

fn confirm_discard(mtm: MainThreadMarker, quitting: bool) -> bool {
    let lang = current_lang();
    let alert = NSAlert::new(mtm);
    let title = if quitting {
        lang.pick(
            "丢弃未保存的录制并退出？",
            "Discard unsaved recordings and quit?",
        )
    } else {
        lang.pick("丢弃这段录制？", "Discard this recording?")
    };
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(lang.pick(
        "尚未复制或保存的录制将被删除。",
        "Recordings you haven’t copied or saved will be deleted.",
    )));
    alert.addButtonWithTitle(&NSString::from_str(lang.pick("取消", "Cancel")));
    let discard = alert.addButtonWithTitle(&NSString::from_str(lang.pick("丢弃", "Discard")));
    discard.setKeyEquivalent(&NSString::from_str(""));
    alert.runModal() == NSAlertSecondButtonReturn
}

pub(crate) fn previews_allow_quit() -> bool {
    let previews = ACTIVE_PREVIEWS.with_borrow(Clone::clone);
    if let Some(active) = previews.iter().find(|ctrl| {
        let iv = ctrl.ivars();
        iv.operation.get() != Operation::Idle
            || iv.confirming.get()
            || iv.panel.attachedSheet().is_some()
    }) {
        if !active.ivars().closing.get() {
            active.present();
        }
        return false;
    }
    if let Some(unsaved) = previews.iter().find(|ctrl| !ctrl.ivars().delivered.get()) {
        unsaved.present();
        unsaved.ivars().confirming.set(true);
        let discard = confirm_discard(unsaved.mtm(), true);
        unsaved.ivars().confirming.set(false);
        if !discard {
            return false;
        }
    }
    // A modal confirmation runs a nested event loop. Recheck that every current preview was
    // included in the decision and that a newly requested operation has not started.
    if !ACTIVE_PREVIEWS.with_borrow(|current| {
        current.iter().all(|ctrl| {
            previews.iter().any(|old| std::ptr::eq(&**old, &**ctrl))
                && ctrl.ivars().operation.get() == Operation::Idle
                && ctrl.ivars().panel.attachedSheet().is_none()
        })
    }) {
        return false;
    }
    for ctrl in previews {
        ctrl.ivars().closing.set(true);
        ctrl.ivars().media.set_retained(false);
        ctrl.close_approved();
    }
    true
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

fn stop_notice(reason: RecordingStopReason, lang: Lang) -> String {
    match reason {
        RecordingStopReason::UserStopped => String::new(),
        RecordingStopReason::GifFrameLimit => match lang {
            Lang::Zh => format!("已达到 GIF 的 {GIF_FRAME_LIMIT} 帧上限。"),
            Lang::En => format!("GIF reached the {GIF_FRAME_LIMIT}-frame limit."),
        },
        RecordingStopReason::GifMemoryLimit => lang
            .pick("已达到 GIF 内存上限。", "GIF reached its memory limit.")
            .into(),
        RecordingStopReason::CaptureInterrupted => lang
            .pick(
                "录制已中断，已保留收到的画面。",
                "Capture was interrupted. The recorded portion is available.",
            )
            .into(),
        RecordingStopReason::SkippedVideoFrames(n) => match lang {
            Lang::Zh => format!("编码器繁忙，跳过了 {n} 帧。下次可降低帧率或缩小选区。"),
            Lang::En => format!(
                "The encoder skipped {n} {}. Try a lower frame rate or a smaller area.",
                if n == 1 { "frame" } else { "frames" }
            ),
        },
        RecordingStopReason::MissingAudioSamples => lang
            .pick(
                "所选音轨中的部分或全部音频缺失。",
                "Some or all audio is missing from a selected track.",
            )
            .into(),
    }
}

fn media_info(
    format: RecordingFormat,
    quality: RecordingQuality,
    bytes: u64,
    duration: Option<f64>,
) -> String {
    let lang = current_lang();
    let kind = match (format, quality) {
        (RecordingFormat::Mp4, RecordingQuality::Share) => lang.pick("MP4 · 分享", "MP4 · Share"),
        (RecordingFormat::Mp4, RecordingQuality::Original) => {
            lang.pick("MP4 · 原画质", "MP4 · Original")
        }
        (RecordingFormat::Gif, _) => "GIF",
    };
    let size = if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1000 {
        format!("{:.1} KB", bytes as f64 / 1000.0)
    } else {
        format!("{bytes} B")
    };
    if let Some(seconds) = duration {
        let tenths = (seconds * 10.0).round() as u64;
        format!(
            "{kind} · {}:{:02}.{} · {size}",
            tenths / 600,
            tenths / 10 % 60,
            tenths % 10
        )
    } else {
        format!("{kind} · {size}")
    }
}

pub(crate) fn show_recording_preview(
    file: RecordingFile,
    format: RecordingFormat,
    quality: RecordingQuality,
    reason: RecordingStopReason,
    capture_rect: Rect,
    directory: &Path,
    mtm: MainThreadMarker,
) {
    let ctrl = build_preview(file, format, quality, reason, capture_rect, directory, mtm);
    ACTIVE_PREVIEWS.with_borrow_mut(|list| list.push(ctrl.clone()));
    ctrl.present();
}

fn build_preview(
    file: RecordingFile,
    format: RecordingFormat,
    quality: RecordingQuality,
    reason: RecordingStopReason,
    capture_rect: Rect,
    directory: &Path,
    mtm: MainThreadMarker,
) -> Retained<RecordingPreviewController> {
    let lang = current_lang();
    let (media, warning, detail) = match file {
        RecordingFile::Draft(draft) => (Media::Disk(draft), "", None),
        RecordingFile::Recovered(draft, error) => {
            let warning = if draft.needs_audio_mix {
                lang.pick(
                    "音轨合并失败。复制时将重试，也可另存原始音轨。",
                    "Audio mixing failed. Copy to retry, or Save As to keep the original tracks.",
                )
            } else {
                lang.pick(
                    "已恢复录制。可复制或另存为。",
                    "Recording recovered. Copy it or choose Save As.",
                )
            };
            let detail = format!("{error}\n{}", draft.path.display());
            (Media::Disk(draft), warning, Some(detail))
        }
        RecordingFile::UnsavedGif(gif, error) => (
            Media::MemoryGif(gif),
            lang.pick(
                "GIF 仅保留在内存中，请复制或另存为。",
                "This GIF is held in memory. Copy it or choose Save As.",
            ),
            Some(error),
        ),
    };
    let original_hint = if format == RecordingFormat::Mp4
        && quality == RecordingQuality::Original
        && warning.is_empty()
        && reason == RecordingStopReason::UserStopped
    {
        lang.pick(
            "复制将生成较小的 MP4 文件，另存为可保留原画质。",
            "Copy exports a compact MP4. Save As keeps the original quality.",
        )
    } else {
        ""
    };
    let notice = [warning, &stop_notice(reason, lang), original_hint]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let media = Arc::new(media);
    let center = CGPoint::new(capture_rect.mid_x(), capture_rect.mid_y());
    let screen = NSScreen::screens(mtm)
        .iter()
        .find(|s| objc2_core_graphics::CGRectContainsPoint(s.frame(), center))
        .or_else(|| NSScreen::mainScreen(mtm))
        .map(|s| s.visibleFrame())
        .unwrap_or_else(|| rect(0.0, 0.0, 1024.0, 768.0));
    let aspect = capture_rect.width / capture_rect.height;
    let frame = rect(screen.origin.x, screen.origin.y, 320.0, 180.0);
    let panel: Retained<NSPanel> = unsafe {
        msg_send![mtm.alloc::<NSPanel>(), initWithContentRect: frame, styleMask: NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable | NSWindowStyleMask::UtilityWindow, backing: NSBackingStoreType::Buffered, defer: false]
    };
    unsafe {
        panel.setReleasedWhenClosed(false);
    }
    panel.setTitle(&NSString::from_str(
        lang.pick("录制预览", "Recording Preview"),
    ));
    panel.setFloatingPanel(true);
    panel.setHidesOnDeactivate(false);
    let root_alloc = mtm.alloc::<PreviewRootView>().set_ivars(PreviewRootIvars {
        controller: RefCell::new(None),
    });
    let root: Retained<PreviewRootView> = unsafe {
        msg_send![super(root_alloc), initWithFrame: CGRect::new(CGPoint::ZERO, frame.size)]
    };
    let media_host = NSView::initWithFrame(mtm.alloc(), root.bounds());
    media_host.setWantsLayer(true);
    if let Some(layer) = media_host.layer() {
        let backdrop = CGColor::new_srgb(0.08, 0.08, 0.09, 1.0);
        layer.setBackgroundColor(Some(&backdrop));
    }
    root.addSubview(&media_host);
    let initial_path = match media.as_ref() {
        Media::Disk(file) => file.existing_media_path(),
        Media::MemoryGif(_) => None,
    };
    let bytes = media.byte_len();
    let metadata = NSTextField::labelWithString(
        &NSString::from_str(&media_info(format, quality, bytes, None)),
        mtm,
    );
    metadata.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
        12.0, 0.0,
    )));
    metadata.setTextColor(Some(&NSColor::secondaryLabelColor()));
    metadata.setToolTip(Some(&metadata.stringValue()));
    root.addSubview(&metadata);
    let spinner = NSProgressIndicator::initWithFrame(mtm.alloc(), CGRect::ZERO);
    spinner.setStyle(NSProgressIndicatorStyle::Spinning);
    spinner.setControlSize(NSControlSize::Small);
    spinner.setDisplayedWhenStopped(false);
    root.addSubview(&spinner);
    let status = NSTextField::wrappingLabelWithString(&NSString::from_str(&notice), mtm);
    status.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    status.setTextColor(Some(&NSColor::secondaryLabelColor()));
    status.setMaximumNumberOfLines(3);
    #[allow(deprecated)]
    if let Some(cell) = status.cell() {
        cell.setTruncatesLastVisibleLine(true);
    }
    if !notice.is_empty() {
        let tooltip = detail
            .as_ref()
            .map_or_else(|| notice.clone(), |d| format!("{notice}\n{d}"));
        status.setToolTip(Some(&NSString::from_str(&tooltip)));
    }
    root.addSubview(&status);
    let make_button = |title: &str| {
        let button = NSButton::initWithFrame(mtm.alloc(), CGRect::ZERO);
        button.setTitle(&NSString::from_str(title));
        button.setBezelStyle(NSBezelStyle::Push);
        root.addSubview(&button);
        button
    };
    let copy_title = match format {
        RecordingFormat::Mp4 => lang.pick("复制视频", "Copy Video"),
        RecordingFormat::Gif => lang.pick("复制 GIF", "Copy GIF"),
    };
    let save_title = lang.pick("另存为…", "Save As…");
    let measure_dual = |button: &NSButton, normal: &str, feedback: &str| -> CGSize {
        button.setTitle(&NSString::from_str(feedback));
        let fb = button.sizeThatFits(CGSize::new(1000.0, 1000.0));
        button.setTitle(&NSString::from_str(normal));
        let norm = button.sizeThatFits(CGSize::new(1000.0, 1000.0));
        CGSize::new(
            norm.width.max(fb.width).ceil(),
            norm.height.max(fb.height).ceil(),
        )
    };
    let close_button = make_button(lang.pick("丢弃…", "Discard…"));
    close_button.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    close_button.setToolTip(Some(&NSString::from_str(
        lang.pick("丢弃并关闭（Esc）", "Discard & Close (Esc)"),
    )));
    let save_button = make_button(save_title);
    save_button.setKeyEquivalent(&NSString::from_str("s"));
    save_button.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
    save_button.setToolTip(Some(&NSString::from_str(
        lang.pick("另存为…（⌘S）", "Save As… (⌘S)"),
    )));
    let save_size = measure_dual(&save_button, save_title, lang.pick("✓ 已保存", "✓ Saved"));
    let copy_button = make_button(copy_title);
    copy_button.setKeyEquivalent(&NSString::from_str("\r"));
    copy_button.setToolTip(Some(&NSString::from_str(match format {
        RecordingFormat::Mp4 => {
            lang.pick("复制视频文件（Enter / ⌘C）", "Copy video file (Enter / ⌘C)")
        }
        RecordingFormat::Gif => {
            lang.pick("复制 GIF 文件（Enter / ⌘C）", "Copy GIF file (Enter / ⌘C)")
        }
    })));
    let copy_size = measure_dual(&copy_button, copy_title, lang.pick("✓ 已复制", "✓ Copied"));

    let reveal_button = make_button("");
    if let Some(sym) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str("folder"),
        Some(&NSString::from_str(
            lang.pick("在访达中显示", "Reveal in Finder"),
        )),
    ) {
        reveal_button.setImage(Some(&sym));
        reveal_button.setImagePosition(NSCellImagePosition::ImageOnly);
    } else {
        reveal_button.setTitle(&NSString::from_str(lang.pick("访达", "Finder")));
    }
    reveal_button.setToolTip(Some(&NSString::from_str(
        lang.pick("在访达中显示", "Reveal in Finder"),
    )));
    reveal_button.setHidden(true);

    let alloc = mtm
        .alloc::<RecordingPreviewController>()
        .set_ivars(PreviewIvars {
            media: media.clone(),
            format,
            quality,
            directory: directory.into(),
            saved_path: RefCell::new(None),
            cached_share: RefCell::new(None),
            operation: Cell::new(Operation::Idle),
            delivered: Cell::new(false),
            pending_copy: RefCell::new(None),
            closing: Cell::new(false),
            window_closed: Cell::new(false),
            confirming: Cell::new(false),
            applying_layout: Cell::new(false),
            user_resized: Cell::new(false),
            feedback_generation: Cell::new(0),
            aspect: if aspect.is_finite() && aspect > 0.0 {
                aspect
            } else {
                16.0 / 9.0
            },
            copy_title: copy_title.to_string(),
            save_title: save_title.to_string(),
            copy_size,
            save_size,
            notice,
            notice_detail: detail,
            panel: panel.clone(),
            player: RefCell::new(None),
            media_host,
            metadata,
            status,
            spinner,
            copy_button,
            save_button,
            reveal_button,
            close_button,
        });
    let ctrl: Retained<RecordingPreviewController> = unsafe { msg_send![super(alloc), init] };
    *root.ivars().controller.borrow_mut() = Some(Weak::from_retained(&ctrl));
    let iv = ctrl.ivars();
    for (button, action) in [
        (&iv.close_button, sel!(closePreview:)),
        (&iv.save_button, sel!(saveRecordingAs:)),
        (&iv.reveal_button, sel!(revealSavedFile:)),
        (&iv.copy_button, sel!(copyRecording:)),
    ] {
        unsafe {
            button.setTarget(Some(&*ctrl));
            button.setAction(Some(action));
        }
    }
    panel.setContentView(Some(&root));
    ctrl.layout(screen, true);
    iv.player
        .replace(media.display(format, initial_path.as_deref(), &iv.media_host, mtm));
    panel.setDelegate(Some(ProtocolObject::from_ref(&*ctrl)));
    let owner = MainThreadBound::new(Weak::from_retained(&ctrl), mtm);
    std::thread::spawn(move || {
        // AVFoundation cannot resolve /dev/fd URLs in its media service. Only a missing
        // source path needs a named private copy; retain its descriptor and copy with the draft.
        let path = match media.as_ref() {
            Media::Disk(file) => file.media_path().map(Some),
            Media::MemoryGif(_) => Ok(None),
        };
        let duration = path
            .as_ref()
            .ok()
            .and_then(|path| autoreleasepool(|_| media.duration(format, path.as_deref())));
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main queue");
            let owner = owner.into_inner(mtm);
            let Some(this) = owner.load() else {
                return;
            };
            let iv = this.ivars();
            if iv.closing.get() {
                return;
            }
            let host = &iv.media_host;
            match path {
                Ok(path) if path != initial_path => {
                    for view in host.subviews() {
                        view.removeFromSuperview();
                    }
                    iv.player
                        .replace(iv.media.display(format, path.as_deref(), host, mtm));
                }
                Err(error) if initial_path.is_none() => {
                    let text = current_lang().pick(
                        "预览暂不可用，可以另存为后打开。",
                        "Preview unavailable. Choose Save As to open a copy.",
                    );
                    let label =
                        NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
                    label.setFrame(rect(
                        16.0,
                        host.bounds().size.height / 2.0,
                        host.bounds().size.width - 32.0,
                        34.0,
                    ));
                    label.setToolTip(Some(&NSString::from_str(&error)));
                    host.addSubview(&label);
                }
                _ => {}
            }
            let info = NSString::from_str(&media_info(format, quality, bytes, duration));
            iv.metadata.setStringValue(&info);
            iv.metadata.setToolTip(Some(&info));
            this.update_layout();
        });
    });
    ctrl
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delayed_copy_requires_both_the_current_request_and_unchanged_clipboard() {
        let request = CopyRequest {
            sequence: 4,
            pasteboard_change: 12,
        };
        assert!(request.is_current(4, 12));
        assert!(!request.is_current(5, 12));
        assert!(!request.is_current(4, 13));
        assert!(!request.is_current(5, 13));
    }
}
