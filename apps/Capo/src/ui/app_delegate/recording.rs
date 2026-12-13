use objc2::rc::Weak;

use super::*;
use crate::core::settings::RecordingFormat;
use crate::platform::pasteboard::timestamped_filename;
use crate::platform::recorder::{ActiveRecorder, RecordingOptions};
use crate::ui::recording_hud::{RecordingFinishEvent, show_recording_preview};

impl CapoAppDelegate {
    pub(super) fn start_recording(
        &self,
        display_id: CGDirectDisplayID,
        local_rect: Rect,
        global_appkit_rect: Rect,
        backing_scale: f64,
        previous: Option<Retained<CapoOverlayWindow>>,
    ) {
        if self.ivars().active_recording.borrow().is_some() {
            self.ivars().changing_capture.set(false);
            self.show_toast(current_lang().pick(
                "已有录制正在进行或即将进入预览",
                "A recording is already in progress or finishing",
            ));
            return;
        }
        let settings = self.ivars().settings.borrow();
        let format = settings.recording_format;
        let quality = settings.recording_quality;
        let directory = settings.save_directory.clone();
        let ext = match format {
            RecordingFormat::Mp4 => "mp4",
            RecordingFormat::Gif => "gif",
        };
        let options = RecordingOptions {
            display_id,
            source_rect_points: local_rect,
            backing_scale,
            format,
            quality,
            fps: settings.recording_fps,
            use_hevc: settings.recording_use_hevc,
            capture_system_audio: settings.recording_capture_system_audio,
            capture_microphone: settings.recording_capture_microphone,
            output_path: directory.join(timestamped_filename("Capo_Rec", ext)),
        };
        drop(settings);

        self.hide_overlays();
        self.ivars().starting_recording.set(true);
        self.update_recording_menu();
        let owner = Weak::new(self);
        let mtm = self.ivars().mtm;
        // ScreenCaptureKit discovery and the start callback can both take time. Keep
        // AppKit responsive and retain the original picker until the stream is live.
        in_background(
            mtm,
            move || ActiveRecorder::start(options),
            move |result| {
                let Some(this) = owner.load() else {
                    if let Ok(recorder) = result {
                        std::thread::spawn(move || recorder.discard());
                    }
                    return;
                };
                let delegate = Weak::new(&*this);
                let visibility_delegate = Weak::new(&*this);
                let result = result.and_then(|recorder| {
                    RecordingHudController::attach(
                        recorder,
                        format,
                        global_appkit_rect,
                        move |event| {
                            let Some(owner) = delegate.load() else { return };
                            owner.ivars().active_recording.borrow_mut().take();
                            owner.update_recording_menu();
                            match event {
                                RecordingFinishEvent::Preview(file, format, reason) => {
                                    show_recording_preview(
                                        *file,
                                        format,
                                        quality,
                                        reason,
                                        global_appkit_rect,
                                        &directory,
                                        mtm,
                                    );
                                }
                                RecordingFinishEvent::Error(message) => owner.show_toast(&message),
                                RecordingFinishEvent::Cancelled => owner.show_toast(
                                    current_lang().pick("已取消录制", "Recording discarded"),
                                ),
                            }
                        },
                        move |visible| {
                            let Some(owner) = visibility_delegate.load() else {
                                return;
                            };
                            owner.update_recording_menu();
                            if !visible {
                                let hk = owner
                                    .ivars()
                                    .settings
                                    .borrow()
                                    .hotkey_record
                                    .display_string();
                                let msg = match current_lang() {
                                    crate::core::settings::Lang::Zh => format!(
                                        "已隐藏录制工具条 · 可从菜单栏红点恢复，或按 {hk} 结束"
                                    ),
                                    crate::core::settings::Lang::En => format!(
                                        "Controls hidden · Restore from menu bar, or press {hk} to finish"
                                    ),
                                };
                                owner.show_toast(&msg);
                            }
                        },
                        mtm,
                    )
                });
                this.ivars().starting_recording.set(false);
                match result {
                    Ok(controller) => {
                        *this.ivars().active_recording.borrow_mut() = Some(controller);
                        this.update_recording_menu();
                        this.dismiss_overlays();
                    }
                    Err(error) => {
                        this.update_recording_menu();
                        this.restore_overlays(previous.as_deref());
                        this.show_toast(&error);
                    }
                }
                this.ivars().changing_capture.set(false);
            },
        );
    }
}
