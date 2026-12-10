//! Hardware-accelerated native screen recorder (`SCStream` + `AVAssetWriter` VideoToolbox H.264/HEVC
//! with native macOS 13+ system audio & macOS 15+ microphone) and high-efficiency GIF recorder (ImageIO).
//! Zero FFmpeg dependency; zero resources allocated when idle.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterStatus, AVFileTypeMPEG4, AVMediaTypeAudio,
    AVMediaTypeVideo, AVVideoCodecKey, AVVideoCodecTypeH264, AVVideoCodecTypeHEVC,
    AVVideoHeightKey, AVVideoWidthKey,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGDirectDisplayID;
use objc2_core_graphics::CGImage;
use objc2_core_media::{
    CMClock, CMSampleBuffer, CMSampleTimingInfo, CMTime, kCMTimeInvalid, kCMTimeZero,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use objc2_screen_capture_kit::SCStreamOutputType;

use crate::core::geometry::Rect;
use crate::core::settings::RecordingFormat;
use crate::platform::capture::{RegionStreamConfig, RegionStreamSession, sample_buffer_to_cgimage};
use crate::platform::ocr::SendCGImage;
pub use crate::platform::output::RecoveredRecording;
use crate::platform::output::{RecordingFile, RecordingOutput};
use crate::platform::pasteboard::animated_gif_data;

#[derive(Debug, Clone)]
pub struct RecordingOptions {
    pub display_id: CGDirectDisplayID,
    pub source_rect_points: Rect,
    pub backing_scale: f64,
    pub format: RecordingFormat,
    pub fps: u32,
    pub use_hevc: bool,
    pub capture_system_audio: bool,
    pub capture_microphone: bool,
    pub output_path: PathBuf,
}

impl RecordingOptions {
    fn apply_microphone_support(&mut self, supported: bool) {
        self.capture_microphone &= self.format == RecordingFormat::Mp4 && supported;
    }
}

fn host_time() -> CMTime {
    unsafe { CMClock::host_time_clock().time() }
}

struct RecordingClock {
    started: CMTime,
    paused_at: Option<CMTime>,
    resumed_at: Option<CMTime>,
    pause_offset: CMTime,
}

impl RecordingClock {
    fn new() -> Self {
        Self {
            started: host_time(),
            paused_at: None,
            resumed_at: None,
            pause_offset: unsafe { kCMTimeZero },
        }
    }

    fn toggle(&mut self, now: CMTime) -> bool {
        if let Some(paused) = self.paused_at.take() {
            self.pause_offset = unsafe { self.pause_offset.add(now.subtract(paused)) };
            self.resumed_at = Some(now);
            false
        } else {
            self.paused_at = Some(now);
            true
        }
    }

    fn sample_offset(&self, pts: CMTime) -> Option<CMTime> {
        if self.paused_at.is_some()
            || self
                .resumed_at
                .is_some_and(|start| unsafe { pts.compare(start) < 0 })
        {
            return None;
        }
        Some(self.pause_offset)
    }

    fn stop_at(&mut self, now: CMTime) -> Duration {
        let end = *self.paused_at.get_or_insert(now);
        Duration::from_secs_f64(unsafe { end.subtract(self.pause_offset).seconds() })
    }

    fn elapsed(&self) -> u64 {
        let end = self.paused_at.unwrap_or_else(host_time);
        unsafe {
            end.subtract(self.started)
                .subtract(self.pause_offset)
                .seconds() as u64
        }
    }
}

/// Shift all timing entries together, preserving sample durations and invalid decode timestamps.
fn retime_sample(
    sample: &CMSampleBuffer,
    offset: CMTime,
) -> Result<CFRetained<CMSampleBuffer>, String> {
    unsafe {
        let mut count = 0;
        let code = sample.sample_timing_info_array(0, std::ptr::null_mut(), &mut count);
        if code != 0 || count < 1 {
            return Err(format!("读取媒体时间戳失败: {code}"));
        }
        let blank = CMSampleTimingInfo {
            duration: kCMTimeInvalid,
            presentationTimeStamp: kCMTimeInvalid,
            decodeTimeStamp: kCMTimeInvalid,
        };
        let mut timing = vec![blank; count as usize];
        let code =
            sample.sample_timing_info_array(count, timing.as_mut_ptr(), std::ptr::null_mut());
        if code != 0 {
            return Err(format!("读取媒体时间戳失败: {code}"));
        }
        for entry in &mut timing {
            entry.presentationTimeStamp = entry.presentationTimeStamp.subtract(offset);
            if entry.decodeTimeStamp.seconds().is_finite() {
                entry.decodeTimeStamp = entry.decodeTimeStamp.subtract(offset);
            }
        }
        let mut raw = std::ptr::null_mut();
        let code = CMSampleBuffer::create_copy_with_new_timing(
            None,
            sample,
            count,
            timing.as_ptr(),
            NonNull::from(&mut raw),
        );
        if code != 0 {
            return Err(format!("调整媒体时间戳失败: {code}"));
        }
        NonNull::new(raw)
            .map(|p| CFRetained::from_raw(p))
            .ok_or_else(|| "缺少媒体样本".into())
    }
}

struct Mp4WriterState {
    writer: Retained<AVAssetWriter>,
    video_input: Retained<AVAssetWriterInput>,
    audio_input: Option<Retained<AVAssetWriterInput>>,
    microphone_input: Option<Retained<AVAssetWriterInput>>,
    received_system_audio: bool,
    received_microphone: bool,
    session_started: bool,
    error: Option<String>,
    frame_count: u64,
}
// Accessed exclusively from inside `Mutex<Mp4WriterState>` on the serial dispatch queue & stop().
unsafe impl Send for Mp4WriterState {}

impl Mp4WriterState {
    fn new(
        path: &Path,
        opts: &RecordingOptions,
        out_w: usize,
        out_h: usize,
    ) -> Result<Self, String> {
        let url = NSURL::from_file_path(path).ok_or_else(|| "无效的录制输出路径".to_string())?;
        let writer = unsafe {
            AVAssetWriter::initWithURL_fileType_error(
                AVAssetWriter::alloc(),
                &url,
                AVFileTypeMPEG4.expect("AVFileTypeMPEG4"),
            )
        }
        .map_err(|e| format!("创建 AVAssetWriter 失败: {}", e.localizedDescription()))?;

        let codec_val: &NSString = unsafe {
            if opts.use_hevc {
                AVVideoCodecTypeHEVC.expect("AVVideoCodecTypeHEVC")
            } else {
                AVVideoCodecTypeH264.expect("AVVideoCodecTypeH264")
            }
        };
        let w_num = NSNumber::new_usize(out_w);
        let h_num = NSNumber::new_usize(out_h);
        let v_keys = unsafe {
            [
                AVVideoCodecKey.expect("AVVideoCodecKey"),
                AVVideoWidthKey.expect("AVVideoWidthKey"),
                AVVideoHeightKey.expect("AVVideoHeightKey"),
            ]
        };
        let v_vals: [&AnyObject; 3] = [codec_val.as_ref(), w_num.as_ref(), h_num.as_ref()];
        let video_settings: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_slices(&v_keys, &v_vals);

        let video_input = unsafe {
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                AVMediaTypeVideo.expect("AVMediaTypeVideo"),
                Some(&video_settings),
            )
        };
        unsafe {
            video_input.setExpectsMediaDataInRealTime(true);
            if writer.canAddInput(&video_input) {
                writer.addInput(&video_input);
            } else {
                return Err("无法向 AVAssetWriter 添加视频轨道".to_string());
            }
        }

        let make_audio_input = |enabled: bool| -> Result<_, String> {
            if !enabled {
                return Ok(None);
            }
            // AAC 48kHz stereo 128kbps
            let k_fmt = NSString::from_str("AVFormatIDKey");
            let k_rate = NSString::from_str("AVSampleRateKey");
            let k_ch = NSString::from_str("AVNumberOfChannelsKey");
            let k_br = NSString::from_str("AVEncoderBitRateKey");
            let v_fmt = NSNumber::new_u32(u32::from_be_bytes(*b"aac "));
            let v_rate = NSNumber::new_f64(48_000.0);
            let v_ch = NSNumber::new_i32(2);
            let v_br = NSNumber::new_i32(128_000);
            let a_keys = [&*k_fmt, &*k_rate, &*k_ch, &*k_br];
            let a_vals: [&AnyObject; 4] = [
                v_fmt.as_ref(),
                v_rate.as_ref(),
                v_ch.as_ref(),
                v_br.as_ref(),
            ];
            let audio_settings: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(&a_keys, &a_vals);
            let ai = unsafe {
                AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                    AVMediaTypeAudio.expect("AVMediaTypeAudio"),
                    Some(&audio_settings),
                )
            };
            unsafe {
                ai.setExpectsMediaDataInRealTime(true);
                if writer.canAddInput(&ai) {
                    writer.addInput(&ai);
                    Ok(Some(ai))
                } else {
                    Err("无法添加所选录音轨道".into())
                }
            }
        };
        let audio_input = make_audio_input(opts.capture_system_audio)?;
        let microphone_input = make_audio_input(opts.capture_microphone)?;

        if !unsafe { writer.startWriting() } {
            let msg = unsafe { writer.error() }
                .map(|e| e.localizedDescription().to_string())
                .unwrap_or_else(|| "未知错误".to_string());
            return Err(format!("启动视频编码器失败: {msg}"));
        }

        Ok(Self {
            writer,
            video_input,
            audio_input,
            microphone_input,
            received_microphone: false,
            received_system_audio: false,
            error: None,
            session_started: false,
            frame_count: 0,
        })
    }

    fn cancel_if_writing(&self) {
        if unsafe { self.writer.status() } == AVAssetWriterStatus::Writing {
            unsafe { self.writer.cancelWriting() };
        }
    }

    fn failure(&self) -> String {
        unsafe { self.writer.error() }
            .map(|e| e.localizedDescription().to_string())
            .unwrap_or_else(|| "视频编码器未能完成写入".into())
    }

    fn append(
        &mut self,
        sample: &CMSampleBuffer,
        kind: SCStreamOutputType,
        offset: CMTime,
    ) -> Result<(), String> {
        if unsafe { self.writer.status() } != AVAssetWriterStatus::Writing {
            return Err(self.failure());
        }
        let video = kind == SCStreamOutputType::Screen;
        let input = if video {
            if unsafe { sample.image_buffer() }.is_none() {
                return Ok(());
            }
            &self.video_input
        } else {
            let track = if kind == SCStreamOutputType::Audio {
                &self.audio_input
            } else {
                &self.microphone_input
            };
            let Some(input) = track.as_ref().filter(|_| self.session_started) else {
                return Ok(());
            };
            input
        };
        if !unsafe { input.isReadyForMoreMediaData() } {
            return Ok(());
        }
        let retimed;
        let sample = if offset.value != 0 {
            retimed = retime_sample(sample, offset)?;
            &retimed
        } else {
            sample
        };
        if !self.session_started {
            unsafe {
                self.writer
                    .startSessionAtSourceTime(sample.presentation_time_stamp())
            };
            self.session_started = true;
        }
        if !unsafe { input.appendSampleBuffer(sample) } {
            return Err(self.failure());
        }
        if video {
            self.frame_count += 1;
        } else if kind == SCStreamOutputType::Audio {
            self.received_system_audio = true;
        } else {
            self.received_microphone = true;
        }
        Ok(())
    }

    fn finish(&self) -> Result<RecordingStopReason, String> {
        if let Some(error) = &self.error {
            self.cancel_if_writing();
            return Err(error.clone());
        }
        if unsafe { self.writer.status() } != AVAssetWriterStatus::Writing {
            return Err(self.failure());
        }
        if self.frame_count == 0 {
            self.cancel_if_writing();
            return Err("未捕获到任何视频帧（录制时间过短）".into());
        }
        unsafe {
            self.video_input.markAsFinished();
            for track in self.audio_input.iter().chain(&self.microphone_input) {
                track.markAsFinished();
            }
        }
        let (tx, rx) = mpsc::channel();
        let done = RcBlock::new(move || {
            let _ = tx.send(());
        });
        unsafe { self.writer.finishWritingWithCompletionHandler(&done) };
        if rx.recv_timeout(Duration::from_secs(30)).is_err() {
            self.cancel_if_writing();
            return Err("等待视频编码器完成写入超时".into());
        }
        if unsafe { self.writer.status() } != AVAssetWriterStatus::Completed {
            return Err(self.failure());
        }
        if (self.audio_input.is_some() && !self.received_system_audio)
            || (self.microphone_input.is_some() && !self.received_microphone)
        {
            Ok(RecordingStopReason::MissingAudioSamples)
        } else {
            Ok(RecordingStopReason::UserStopped)
        }
    }
}

pub const GIF_FRAME_LIMIT: usize = 450;
const GIF_RASTER_BUDGET: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingStopReason {
    UserStopped,
    GifFrameLimit,
    GifMemoryLimit,
    MissingAudioSamples,
    CaptureInterrupted,
}

struct GifState {
    frames: Vec<(SendCGImage, f64)>,
    last_frame_at: Option<Duration>,
    raster_bytes: usize,
    memory_limit_hit: bool,
    target_interval: Duration,
}

impl GifState {
    fn at_frame_limit(&self) -> bool {
        self.frames.len() >= GIF_FRAME_LIMIT
    }

    fn collect_frame(&mut self, now: Duration, decode: impl FnOnce() -> Option<SendCGImage>) {
        if self.at_frame_limit() || self.memory_limit_hit {
            return;
        }
        let delay = match self.last_frame_at {
            Some(prev) => {
                let dt = now.saturating_sub(prev);
                if dt < self.target_interval.mul_f64(0.75) {
                    return;
                }
                dt.as_secs_f64()
            }
            None => self.target_interval.as_secs_f64(),
        };
        if let Some(image) = decode() {
            let bytes = CGImage::bytes_per_row(Some(&image.0))
                .saturating_mul(CGImage::height(Some(&image.0)));
            if self.raster_bytes.saturating_add(bytes) > GIF_RASTER_BUDGET {
                self.memory_limit_hit = true;
                return;
            }
            self.raster_bytes += bytes;
            // Each GIF frame has the same raster size, so we can stop without decoding one extra.
            self.memory_limit_hit = GIF_RASTER_BUDGET - self.raster_bytes < bytes;
            if let Some((_, previous_delay)) = self.frames.last_mut() {
                *previous_delay = delay;
            }
            self.frames
                .push((image, self.target_interval.as_secs_f64()));
            self.last_frame_at = Some(now);
        }
    }

    fn encode(
        &mut self,
        end: Duration,
    ) -> Result<
        (
            CFRetained<objc2_core_foundation::CFMutableData>,
            RecordingStopReason,
        ),
        String,
    > {
        if let (Some(last), Some((_, delay))) = (self.last_frame_at, self.frames.last_mut()) {
            *delay = end.saturating_sub(last).as_secs_f64();
        }
        // A manual stop can arrive between the last captured frame and the HUD tick.
        let reason = if self.at_frame_limit() {
            RecordingStopReason::GifFrameLimit
        } else if self.memory_limit_hit {
            RecordingStopReason::GifMemoryLimit
        } else {
            RecordingStopReason::UserStopped
        };
        let frames: Vec<_> = self
            .frames
            .drain(..)
            .map(|(image, delay)| (image.0, delay))
            .collect();
        Ok((animated_gif_data(&frames)?, reason))
    }
}

enum RecorderBackend {
    Mp4(Arc<Mutex<Mp4WriterState>>),
    Gif(Arc<Mutex<GifState>>),
}

pub struct ActiveRecorder {
    stream: RegionStreamSession,
    backend: RecorderBackend,
    output: RecordingOutput,
    clock: Arc<Mutex<RecordingClock>>,
}

impl ActiveRecorder {
    pub fn start(mut opts: RecordingOptions) -> Result<Self, String> {
        opts.apply_microphone_support(objc2::available!(macos = 15.0));
        let output = RecordingOutput::new(opts.output_path.clone())?;
        let scale = opts.backing_scale.max(1.0);
        let (out_w, out_h, stream_fps) = match opts.format {
            RecordingFormat::Mp4 => (
                ((opts.source_rect_points.width * scale).round() as usize & !1).max(2),
                ((opts.source_rect_points.height * scale).round() as usize & !1).max(2),
                opts.fps.clamp(15, 60),
            ),
            RecordingFormat::Gif => {
                // Keep GIF crisp yet lightweight (1x logical resolution up to 1280px on the longest edge, 10–15fps).
                let raw_w = opts.source_rect_points.width.round().max(2.0);
                let raw_h = opts.source_rect_points.height.round().max(2.0);
                let down = (1280.0 / raw_w.max(raw_h)).min(1.0);
                (
                    ((raw_w * down).round() as usize & !1).max(2),
                    ((raw_h * down).round() as usize & !1).max(2),
                    opts.fps.clamp(10, 15),
                )
            }
        };

        let clock = Arc::new(Mutex::new(RecordingClock::new()));

        match opts.format {
            RecordingFormat::Mp4 => {
                let mp4_state = Arc::new(Mutex::new(Mp4WriterState::new(
                    output.path(),
                    &opts,
                    out_w,
                    out_h,
                )?));

                let stream_cfg = RegionStreamConfig {
                    display_id: opts.display_id,
                    source_rect_points: opts.source_rect_points,
                    output_px_width: out_w,
                    output_px_height: out_h,
                    fps: stream_fps,
                    shows_cursor: true,
                    capture_system_audio: opts.capture_system_audio,
                    capture_microphone: opts.capture_microphone,
                };

                let stream = {
                    let mp4_state = Arc::clone(&mp4_state);
                    let clock = Arc::clone(&clock);
                    RegionStreamSession::start(stream_cfg, move |sample, kind| {
                        if !unsafe { sample.data_is_ready() } {
                            return;
                        }
                        let pts = unsafe { sample.presentation_time_stamp() };
                        let offset = clock.lock().ok().and_then(|clock| clock.sample_offset(pts));
                        let Some(offset) = offset else {
                            return;
                        };
                        if let Ok(mut st) = mp4_state.lock()
                            && st.error.is_none()
                            && let Err(e) = st.append(sample, kind, offset)
                        {
                            st.error = Some(e);
                        }
                    })?
                };

                Ok(Self {
                    stream,
                    backend: RecorderBackend::Mp4(mp4_state),
                    output,
                    clock,
                })
            }
            RecordingFormat::Gif => {
                let gif_state = Arc::new(Mutex::new(GifState {
                    frames: Vec::new(),
                    last_frame_at: None,
                    raster_bytes: 0,
                    memory_limit_hit: false,
                    target_interval: Duration::from_secs_f64(1.0 / stream_fps as f64),
                }));

                let stream_cfg = RegionStreamConfig {
                    display_id: opts.display_id,
                    source_rect_points: opts.source_rect_points,
                    output_px_width: out_w,
                    output_px_height: out_h,
                    fps: stream_fps,
                    shows_cursor: true,
                    capture_system_audio: false,
                    capture_microphone: false,
                };

                let stream = {
                    let gif_state = Arc::clone(&gif_state);
                    let clock = Arc::clone(&clock);
                    RegionStreamSession::start(stream_cfg, move |sample, kind| {
                        if kind != SCStreamOutputType::Screen {
                            return;
                        }
                        let pts = unsafe { sample.presentation_time_stamp() };
                        let offset = clock.lock().ok().and_then(|clock| clock.sample_offset(pts));
                        let Some(offset) = offset else {
                            return;
                        };
                        let Ok(now) =
                            Duration::try_from_secs_f64(unsafe { pts.subtract(offset).seconds() })
                        else {
                            return;
                        };
                        let Ok(mut st) = gif_state.lock() else {
                            return;
                        };
                        st.collect_frame(now, || sample_buffer_to_cgimage(sample).map(SendCGImage));
                    })?
                };

                Ok(Self {
                    stream,
                    backend: RecorderBackend::Gif(gif_state),
                    output,
                    clock,
                })
            }
        }
    }

    pub fn is_paused(&self) -> bool {
        self.clock
            .lock()
            .is_ok_and(|clock| clock.paused_at.is_some())
    }

    pub fn toggle_pause(&self) -> bool {
        self.clock
            .lock()
            .is_ok_and(|mut clock| clock.toggle(host_time()))
    }

    pub fn elapsed_secs(&self) -> u64 {
        self.clock
            .lock()
            .map(|clock| clock.elapsed())
            .unwrap_or_default()
    }

    pub(crate) fn should_finalize(&self) -> bool {
        if self.stream.interruption().is_some() {
            return true;
        }
        match &self.backend {
            RecorderBackend::Gif(state) => state
                .try_lock()
                .is_ok_and(|st| st.at_frame_limit() || st.memory_limit_hit),
            RecorderBackend::Mp4(state) => state.try_lock().is_ok_and(|st| {
                st.error.is_some() || unsafe { st.writer.status() } == AVAssetWriterStatus::Failed
            }),
        }
    }

    pub(crate) fn discard(self) {
        self.stream.stop();
        if let RecorderBackend::Mp4(state) = &self.backend
            && let Ok(st) = state.lock()
        {
            st.cancel_if_writing();
        }
    }

    /// Stops capturing and finalizes the `.mp4` or `.gif` file cleanly.
    pub fn finish(self) -> Result<PathBuf, String> {
        self.finish_with_reason().and_then(|(file, _)| match file {
            RecordingFile::Saved(path) => Ok(path),
            RecordingFile::Recovered(recording, _) => Ok(recording.path),
            RecordingFile::UnsavedGif(_, error) => Err(error),
        })
    }

    pub(crate) fn stop_clock(&self) -> Duration {
        self.clock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop_at(host_time())
    }

    pub(crate) fn finish_with_reason(self) -> Result<(RecordingFile, RecordingStopReason), String> {
        let end = self.stop_clock();
        let interrupted = self.stream.interruption();
        self.stream.stop();
        let result = match self.backend {
            RecorderBackend::Mp4(state) => {
                let st = state.lock().map_err(|_| "录制状态锁异常".to_string())?;
                st.finish().map(|reason| (self.output.finish(), reason))
            }
            RecorderBackend::Gif(state) => {
                let mut st = state.lock().map_err(|_| "GIF 状态锁异常".to_string())?;
                st.encode(end).map(|(data, reason)| {
                    (
                        self.output.finish_gif(unsafe { data.as_bytes_unchecked() }),
                        reason,
                    )
                })
            }
        };
        match (result, interrupted) {
            (Ok((file, _)), Some(_)) => Ok((file, RecordingStopReason::CaptureInterrupted)),
            (Err(error), Some(cause)) => Err(format!("{cause} ({error})")),
            (result, None) => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::pixel_ops::RgbaBuffer;
    use crate::platform::output::StagedOutput;
    use crate::platform::pasteboard::{cgimage_to_rgba, rgba_to_cgimage};
    use objc2_core_foundation::CFData;
    use objc2_image_io::CGImageSource;

    #[test]
    fn migrated_microphone_preference_uses_available_tracks() {
        let settings = crate::core::settings::CapoSettings::from_json_str(
            r#"{"recording_capture_microphone":true,"recording_capture_system_audio":true}"#,
        );
        for (format, supported, expected_mic) in [
            (RecordingFormat::Mp4, false, false),
            (RecordingFormat::Mp4, true, true),
            (RecordingFormat::Gif, true, false),
        ] {
            let mut options = RecordingOptions {
                display_id: 0,
                source_rect_points: Rect::new(0., 0., 64., 64.),
                backing_scale: 1.,
                format,
                fps: 30,
                use_hevc: false,
                capture_system_audio: settings.recording_capture_system_audio,
                capture_microphone: settings.recording_capture_microphone,
                output_path: PathBuf::new(),
            };
            options.apply_microphone_support(supported);
            assert_eq!(options.capture_microphone, expected_mic);
            assert!(options.capture_system_audio);
        }
        assert!(settings.recording_capture_microphone);
    }

    #[test]
    fn mp4_removes_pauses_and_preserves_video_when_requested_audio_is_empty() {
        use objc2_av_foundation::AVAsset;
        use objc2_core_media::CMVideoFormatDescriptionCreateForImageBuffer;
        use objc2_core_video::{
            CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetDataSize,
            CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
        };

        // The writer uses synthetic BGRA pixels, without starting a screen or microphone stream.
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let scratch = StagedOutput::new(std::env::temp_dir().join("synthetic-media")).unwrap();
        let configured = scratch.path().join("configured");
        let recovery = scratch.path().join("recovery");
        let output = RecordingOutput::with_recovery_directory(
            configured.join("synthetic.mp4"),
            recovery.clone(),
        )
        .unwrap();
        assert!(output.path().starts_with(&configured));
        let opts = RecordingOptions {
            display_id: 0,
            source_rect_points: Rect::new(0., 0., 64., 64.),
            backing_scale: 1.,
            format: RecordingFormat::Mp4,
            fps: 30,
            use_hevc: false,
            capture_system_audio: false,
            capture_microphone: true,
            output_path: output.path().into(),
        };
        let mut writer = Mp4WriterState::new(output.path(), &opts, 64, 64).unwrap();
        let mut clock = RecordingClock::new();
        unsafe {
            let mut pixel = std::ptr::null_mut();
            assert_eq!(
                CVPixelBufferCreate(
                    None,
                    64,
                    64,
                    crate::platform::capture::PIXEL_FORMAT_BGRA32,
                    None,
                    NonNull::from(&mut pixel)
                ),
                0
            );
            let pixel = CFRetained::from_raw(NonNull::new(pixel).unwrap());
            let flags = CVPixelBufferLockFlags::empty();
            assert_eq!(CVPixelBufferLockBaseAddress(&pixel, flags), 0);
            CVPixelBufferGetBaseAddress(&pixel).write_bytes(0, CVPixelBufferGetDataSize(&pixel));
            assert_eq!(CVPixelBufferUnlockBaseAddress(&pixel, flags), 0);
            let mut desc = std::ptr::null();
            assert_eq!(
                CMVideoFormatDescriptionCreateForImageBuffer(
                    None,
                    &pixel,
                    NonNull::from(&mut desc)
                ),
                0
            );
            let desc = CFRetained::from_raw(NonNull::new(desc.cast_mut()).unwrap());
            for tick in [0, 1, 42] {
                let pts = CMTime::new(tick, 10);
                if tick == 42 {
                    assert!(clock.toggle(CMTime::new(2, 10)));
                    assert!(clock.sample_offset(CMTime::new(30, 10)).is_none());
                    assert!(!clock.toggle(pts));
                    assert!(clock.sample_offset(CMTime::new(41, 10)).is_none());
                }
                let mut timing = CMSampleTimingInfo {
                    duration: CMTime::new(1, 10),
                    presentationTimeStamp: pts,
                    decodeTimeStamp: kCMTimeInvalid,
                };
                let mut sample = std::ptr::null_mut();
                assert_eq!(
                    CMSampleBuffer::create_ready_with_image_buffer(
                        None,
                        &pixel,
                        &desc,
                        NonNull::from(&mut timing),
                        NonNull::from(&mut sample)
                    ),
                    0
                );
                let sample = CFRetained::from_raw(NonNull::new(sample).unwrap());
                writer
                    .append(
                        &sample,
                        SCStreamOutputType::Screen,
                        clock.sample_offset(pts).unwrap(),
                    )
                    .unwrap();
            }
            assert_eq!(writer.frame_count, 3);
            fs::set_permissions(&configured, fs::Permissions::from_mode(0o000)).unwrap();
            let encoded = writer.finish();
            let file = output.finish();
            fs::set_permissions(&configured, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(encoded.unwrap(), RecordingStopReason::MissingAudioSamples);
            let RecordingFile::Recovered(recording, _) = file else {
                panic!("expected recovery")
            };
            assert!(recording.path.starts_with(&recovery));
            let verify_playback = |path: &Path| {
                let url = NSURL::from_file_path(path).unwrap();
                let movie = AVAsset::assetWithURL(&url);
                #[allow(deprecated)]
                let seconds = movie.duration().seconds();
                assert!((seconds - 0.3).abs() < 0.002, "encoded duration {seconds}");
                #[allow(deprecated)]
                let playable = movie.isPlayable();
                assert!(playable);
            };
            verify_playback(&recording.path);
            let saved = configured.join("export.mp4");
            fs::write(&saved, b"previous movie").unwrap();
            assert_eq!(recording.save_as(saved.clone()).unwrap(), saved);
            verify_playback(&saved);
        }
        fs::remove_dir_all(scratch.path()).unwrap();
    }

    fn gif_delay_centiseconds(source: &CGImageSource, i: usize) -> u64 {
        use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType};
        use objc2_image_io::{
            kCGImagePropertyGIFDictionary, kCGImagePropertyGIFUnclampedDelayTime,
        };
        unsafe {
            let props = source.properties_at_index(i, None).unwrap();
            let gif = props.value((kCGImagePropertyGIFDictionary as *const CFString).cast())
                as *const CFType;
            let gif = gif
                .as_ref()
                .unwrap()
                .downcast_ref::<CFDictionary>()
                .unwrap();
            let delay = gif.value((kCGImagePropertyGIFUnclampedDelayTime as *const CFString).cast())
                as *const CFType;
            let delay = delay
                .as_ref()
                .unwrap()
                .downcast_ref::<CFNumber>()
                .unwrap()
                .as_f64()
                .unwrap();
            (delay * 100.0).round() as u64
        }
    }

    #[test]
    fn gif_keeps_long_still_intervals_and_paused_tail_through_save_as() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let scratch = StagedOutput::new(std::env::temp_dir().join("gif-recovery-tests")).unwrap();
        let configured = scratch.path().join("configured");
        let recovery = scratch.path().join("recovery");
        let output = RecordingOutput::with_recovery_directory(
            configured.join("animated.gif"),
            recovery.clone(),
        )
        .unwrap();
        let mut state = GifState {
            frames: Vec::new(),
            last_frame_at: None,
            raster_bytes: 0,
            memory_limit_hit: false,
            target_interval: Duration::from_millis(100),
        };
        let mut clock = RecordingClock::new();
        let pts = |cs| unsafe { CMTime::new(cs, 100) };
        for (time, color) in [(100_000, 0u8), (170_305, 255)] {
            let pixels = RgbaBuffer::from_rgba(1, 1, vec![color, color, color, 255]).unwrap();
            let sample = pts(time);
            let offset = clock.sample_offset(sample).unwrap();
            let active = Duration::from_secs_f64(unsafe { sample.subtract(offset).seconds() });
            state.collect_frame(active, || rgba_to_cgimage(&pixels, None).map(SendCGImage));
            if color == 0 {
                assert!(clock.toggle(pts(100_075)));
                assert!(!clock.toggle(pts(100_375)));
            }
        }
        assert!(clock.toggle(pts(240_642)));
        let end = clock.stop_at(pts(280_000));
        fs::set_permissions(
            output.path().parent().unwrap(),
            fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        fs::set_permissions(&configured, fs::Permissions::from_mode(0o000)).unwrap();
        let (encoded, _) = state.encode(end).unwrap();
        let result = output.finish_gif(unsafe { encoded.as_bytes_unchecked() });
        fs::set_permissions(&configured, fs::Permissions::from_mode(0o700)).unwrap();
        let RecordingFile::Recovered(recording, _) = result else {
            panic!("expected recovery")
        };
        assert!(recording.path.starts_with(&recovery));
        let original = fs::read(&recording.path).unwrap();
        assert!(recording.save_as(configured.clone()).is_err());
        assert_eq!(fs::read(&recording.path).unwrap(), original);
        let saved = recording.save_as(configured.join("export.gif")).unwrap();
        assert!(!recording.path.exists());
        assert_eq!(fs::read(&saved).unwrap(), original);
        let data = CFData::from_bytes(&original);
        let gif = unsafe { CGImageSource::with_data(&data, None) }.unwrap();
        assert_eq!(unsafe { gif.count() }, 4);
        for (i, expected) in [35_003, 35_002, 35_169, 35_168].into_iter().enumerate() {
            assert_eq!(gif_delay_centiseconds(&gif, i), expected, "frame {i}");
            let frame = unsafe { gif.image_at_index(i, None) }.unwrap();
            assert_eq!(
                cgimage_to_rgba(&frame).unwrap().data[0],
                if i < 2 { 0 } else { 255 }
            );
        }
        fs::remove_dir_all(scratch.path()).unwrap();
    }

    #[test]
    fn encoded_gif_survives_two_write_failures_in_memory_and_can_retry_elsewhere() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let root = StagedOutput::new(std::env::temp_dir().join("unsaved-gif")).unwrap();
        let requested = root.path().join("configured/record.gif");
        let blocked = root.path().join("blocked");
        let output =
            RecordingOutput::with_recovery_directory(requested.clone(), blocked.clone()).unwrap();
        fs::write(&blocked, b"occupied").unwrap();
        fs::set_permissions(
            output.path().parent().unwrap(),
            fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        let pixel = RgbaBuffer::from_rgba(1, 1, vec![255, 255, 255, 255]).unwrap();
        let frame = rgba_to_cgimage(&pixel, None).unwrap();
        let encoded = animated_gif_data(&[(frame, 3.5)]).unwrap();
        let RecordingFile::UnsavedGif(gif, _) =
            output.finish_gif(unsafe { encoded.as_bytes_unchecked() })
        else {
            panic!("expected a GIF held only in memory")
        };
        assert!(!requested.exists());
        assert_eq!(gif.suggested_name, "record.gif");
        assert!(gif.save_as(blocked.join("try.gif")).is_err());
        assert_eq!(fs::read(&blocked).unwrap(), b"occupied");
        let path = gif.save_as(root.path().join("third/finished.gif")).unwrap();
        let bytes = fs::read(path).unwrap();
        assert_eq!(bytes, unsafe { encoded.as_bytes_unchecked() });
        let data = CFData::from_bytes(&bytes);
        let source = unsafe { CGImageSource::with_data(&data, None) }.unwrap();
        assert_eq!(gif_delay_centiseconds(&source, 0), 350);
        let frame = unsafe { source.image_at_index(0, None) }.unwrap();
        assert_eq!(cgimage_to_rgba(&frame).unwrap().data, pixel.data);
        fs::remove_dir_all(root.path()).unwrap();
    }

    #[test]
    fn gif_byte_budget_preserves_last_accepted_frame() {
        let pixel = RgbaBuffer::from_rgba(1, 1, vec![255, 255, 255, 255]).unwrap();
        let frame = rgba_to_cgimage(&pixel, None).unwrap();
        let bytes = CGImage::bytes_per_row(Some(&frame));
        let mut state = GifState {
            frames: vec![],
            last_frame_at: None,
            target_interval: Duration::from_millis(100),
            raster_bytes: GIF_RASTER_BUDGET - bytes,
            memory_limit_hit: false,
        };
        state.collect_frame(Duration::ZERO, || Some(SendCGImage(frame)));
        assert!(state.memory_limit_hit);
        state.collect_frame(Duration::from_secs(1), || {
            panic!("decoded past byte budget")
        });
        let (data, reason) = state.encode(Duration::from_secs(1)).unwrap();
        assert_eq!(reason, RecordingStopReason::GifMemoryLimit);
        let gif = unsafe { CGImageSource::with_data(&data, None) }.unwrap();
        assert_eq!(unsafe { gif.count() }, 1);
        assert_eq!(gif_delay_centiseconds(&gif, 0), 100);
        let saved = unsafe { gif.image_at_index(0, None) }.unwrap();
        assert_eq!(cgimage_to_rgba(&saved).unwrap().data, pixel.data);
    }

    #[test]
    fn gif_stops_at_the_accepted_frame_limit_and_saves_the_final_frame() {
        let interval = Duration::from_millis(100);
        let start = Duration::ZERO;
        let black = RgbaBuffer::from_rgba(1, 1, vec![0, 0, 0, 255]).unwrap();
        let white = RgbaBuffer::from_rgba(1, 1, vec![255, 255, 255, 255]).unwrap();
        let body = rgba_to_cgimage(&black, None).unwrap();
        let last = rgba_to_cgimage(&white, None).unwrap();
        // Manual stop one frame before the cap and stop at the cap use the same save path.
        for count in [GIF_FRAME_LIMIT - 1, GIF_FRAME_LIMIT] {
            let mut state = GifState {
                frames: Vec::new(),
                last_frame_at: None,
                raster_bytes: 0,
                memory_limit_hit: false,
                target_interval: interval,
            };
            for i in 0..count {
                let now = start + interval * i as u32;
                state.collect_frame(now, || None);
                assert!(!state.at_frame_limit());
                let frame = if i + 1 == count { &last } else { &body };
                state.collect_frame(now, || Some(SendCGImage(frame.clone())));
                state.collect_frame(now, || panic!("duplicate timestamp decoded"));
            }
            let full = count == GIF_FRAME_LIMIT;
            assert_eq!(state.at_frame_limit(), full);
            if full {
                state.collect_frame(start + interval * count as u32, || {
                    panic!("extra frame decoded")
                });
            }

            let dir =
                std::env::temp_dir().join(format!("capo-gif-limit-{}-{count}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("recording.gif");
            let (data, reason) = state.encode(start + interval * count as u32).unwrap();
            std::fs::write(&path, unsafe { data.as_bytes_unchecked() }).unwrap();
            let bytes = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            std::fs::remove_dir(dir).unwrap();
            let data = CFData::from_bytes(&bytes);
            let source = unsafe { CGImageSource::with_data(&data, None) }.unwrap();
            assert_eq!(unsafe { source.count() }, count);
            let last_frame = unsafe { source.image_at_index(count - 1, None) }.unwrap();
            assert_eq!(cgimage_to_rgba(&last_frame).unwrap().data, white.data);
            let expected = if full {
                RecordingStopReason::GifFrameLimit
            } else {
                RecordingStopReason::UserStopped
            };
            assert_eq!(reason, expected);
        }
    }
}
