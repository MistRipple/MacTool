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
    AVMediaTypeVideo,
};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFType, Type};
use objc2_core_graphics::CGDirectDisplayID;
use objc2_core_graphics::CGImage;
use objc2_core_media::{
    CMClock, CMSampleBuffer, CMSampleTimingInfo, CMTime, kCMTimeInvalid, kCMTimeZero,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use objc2_screen_capture_kit::SCStreamOutputType;

use crate::core::geometry::Rect;
use crate::core::settings::{RecordingFormat, RecordingQuality, current_lang};
use crate::platform::capture::{RegionStreamConfig, RegionStreamSession, sample_buffer_to_cgimage};
use crate::platform::ocr::SendCGImage;
pub use crate::platform::output::RecordingDraft;
use crate::platform::output::{RecordingFile, RecordingOutput};
use crate::platform::pasteboard::animated_gif_data;

#[derive(Debug, Clone)]
pub struct RecordingOptions {
    pub display_id: CGDirectDisplayID,
    pub source_rect_points: Rect,
    pub backing_scale: f64,
    pub format: RecordingFormat,
    pub quality: RecordingQuality,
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

pub(crate) struct Mp4Profile {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) fps: u32,
    hevc: bool,
    bitrate: Option<u32>,
}

mod encoder;

impl Mp4Profile {
    pub(crate) fn share(w: f64, h: f64) -> Result<Self, String> {
        let (long, short) = (1920., 1080.);
        let (max_w, max_h) = if w >= h { (long, short) } else { (short, long) };
        let (width, height) = Self::dimensions(w, h, (max_w / w).min(max_h / h))?;
        // An average target leaves the hardware encoder free to spend fewer bits on still UI.
        let bitrate = (5_000_000 * width as u64 * height as u64 / (1920 * 1080)).max(256_000);
        Ok(Self {
            width,
            height,
            fps: RecordingQuality::Share.fps(RecordingFormat::Mp4, 30),
            hevc: false,
            bitrate: Some(bitrate as u32),
        })
    }

    fn for_options(opts: &RecordingOptions) -> Result<Self, String> {
        let w = opts.source_rect_points.width * opts.backing_scale;
        let h = opts.source_rect_points.height * opts.backing_scale;
        if opts.quality == RecordingQuality::Share {
            return Self::share(w, h);
        }
        // Pixel ceilings bound memory allocation. The native encoder separately
        // validates the requested dimensions, codec and frame rate on this Mac.
        let (max_edge, max_pixels) = if opts.use_hevc {
            (8192., 8192. * 4320.)
        } else {
            (4096., 4096. * 2304.)
        };
        let scale = (max_edge / w.max(h)).min((max_pixels / (w * h)).sqrt());
        let (width, height) = Self::dimensions(w, h, scale)?;
        Ok(Self {
            width,
            height,
            fps: opts.quality.fps(RecordingFormat::Mp4, opts.fps),
            hevc: opts.use_hevc,
            bitrate: None,
        })
    }

    fn dimensions(w: f64, h: f64, scale: f64) -> Result<(usize, usize), String> {
        if !w.is_finite() || !h.is_finite() || w < 2. || h < 2. {
            return Err(current_lang()
                .pick("无效的录制区域尺寸", "Invalid recording dimensions")
                .into());
        }
        let even = |side: f64| {
            (((side * scale.min(1.)).round() as usize & !1).max(2)).min(side.floor() as usize & !1)
        };
        Ok((even(w), even(h)))
    }

    pub(crate) fn video_settings(&self) -> Retained<NSDictionary<NSString, AnyObject>> {
        use objc2_av_foundation::*;
        unsafe {
            let fps = NSNumber::new_u32(self.fps);
            let reorder = NSNumber::new_bool(false);
            let mut keys = vec![
                AVVideoExpectedSourceFrameRateKey.unwrap(),
                AVVideoAllowFrameReorderingKey.unwrap(),
            ];
            let mut values: Vec<&AnyObject> = vec![fps.as_ref(), reorder.as_ref()];
            let bitrate = self.bitrate.map(NSNumber::new_u32);
            if let Some(bitrate) = &bitrate {
                keys.push(AVVideoAverageBitRateKey.unwrap());
                values.push(bitrate.as_ref());
            }
            let compression = NSDictionary::from_slices(&keys, &values);
            let color = NSDictionary::from_slices(
                &[
                    AVVideoColorPrimariesKey.unwrap(),
                    AVVideoTransferFunctionKey.unwrap(),
                    AVVideoYCbCrMatrixKey.unwrap(),
                ],
                &[
                    AVVideoColorPrimaries_ITU_R_709_2.unwrap(),
                    AVVideoTransferFunction_ITU_R_709_2.unwrap(),
                    AVVideoYCbCrMatrix_ITU_R_709_2.unwrap(),
                ],
            );
            let codec = if self.hevc {
                AVVideoCodecTypeHEVC
            } else {
                AVVideoCodecTypeH264
            }
            .unwrap();
            let width = NSNumber::new_usize(self.width);
            let height = NSNumber::new_usize(self.height);
            let values: [&AnyObject; 5] = [
                codec.as_ref(),
                width.as_ref(),
                height.as_ref(),
                compression.as_ref(),
                color.as_ref(),
            ];
            NSDictionary::from_slices(
                &[
                    AVVideoCodecKey.unwrap(),
                    AVVideoWidthKey.unwrap(),
                    AVVideoHeightKey.unwrap(),
                    AVVideoCompressionPropertiesKey.unwrap(),
                    AVVideoColorPropertiesKey.unwrap(),
                ],
                &values,
            )
        }
    }
}

pub(crate) fn aac_settings() -> Retained<NSDictionary<NSString, AnyObject>> {
    // Stereo AAC-LC, 48 kHz, 128 kbps.
    let format = NSNumber::new_u32(u32::from_be_bytes(*b"aac "));
    let rate = NSNumber::new_f64(48_000.);
    let channels = NSNumber::new_i32(2);
    let bitrate = NSNumber::new_i32(128_000);
    let keys = [
        "AVFormatIDKey",
        "AVSampleRateKey",
        "AVNumberOfChannelsKey",
        "AVEncoderBitRateKey",
    ]
    .map(NSString::from_str);
    NSDictionary::from_slices(
        &keys.each_ref().map(|k| &**k),
        &[
            format.as_ref(),
            rate.as_ref(),
            channels.as_ref(),
            bitrate.as_ref(),
        ],
    )
}

mod audio;

fn host_time() -> CMTime {
    unsafe { CMClock::host_time_clock().time() }
}

#[derive(Clone, Copy)]
struct Pause {
    start: CMTime,
    end: CMTime,
    total: CMTime,
}

#[derive(Clone)]
struct RecordingClock {
    started: CMTime,
    paused_at: Option<CMTime>,
    pauses: Arc<Vec<Pause>>,
    pause_offset: CMTime,
}

impl RecordingClock {
    fn new() -> Self {
        Self {
            started: host_time(),
            paused_at: None,
            pauses: Arc::default(),
            pause_offset: unsafe { kCMTimeZero },
        }
    }

    fn toggle(&mut self, now: CMTime) -> bool {
        if let Some(paused) = self.paused_at.take() {
            self.pause_offset = unsafe { self.pause_offset.add(now.subtract(paused)) };
            Arc::make_mut(&mut self.pauses).push(Pause {
                start: paused,
                end: now,
                total: self.pause_offset,
            });
            false
        } else {
            self.paused_at = Some(now);
            true
        }
    }

    fn sample_offset(&self, pts: CMTime) -> Option<CMTime> {
        if self
            .paused_at
            .is_some_and(|start| unsafe { pts.compare(start) >= 0 })
        {
            return None;
        }
        // Callbacks can arrive after the user resumes, including audio captured before
        // the pause. Locate the source PTS on the timeline, independent of arrival order.
        let index = self
            .pauses
            .partition_point(|p| unsafe { p.start.compare(pts) } <= 0);
        match self.pauses[..index].last() {
            Some(p) if unsafe { p.end.compare(pts) } > 0 => None,
            Some(p) => Some(p.total),
            None => Some(unsafe { kCMTimeZero }),
        }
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

/// ScreenCaptureKit sends status callbacks even when the desktop has no new pixels.
fn screen_has_new_image(sample: &CMSampleBuffer) -> bool {
    use objc2_screen_capture_kit::{SCFrameStatus, SCStreamFrameInfoStatus};
    unsafe {
        let Some(array) = sample.sample_attachments_array(false) else {
            return false;
        };
        if array.count() == 0 {
            return false;
        }
        let dict = array.value_at_index(0).cast::<CFDictionary>();
        let key = std::ptr::from_ref(SCStreamFrameInfoStatus).cast();
        let status = (*dict)
            .value(key)
            .cast::<CFType>()
            .as_ref()
            .and_then(|n| n.downcast_ref::<CFNumber>())
            .and_then(CFNumber::as_i64);
        status.is_some_and(|s| {
            matches!(
                SCFrameStatus(s as isize),
                SCFrameStatus::Complete | SCFrameStatus::Started
            )
        }) && sample.image_buffer().is_some()
    }
}

struct VideoFrame {
    sample: CFRetained<CMSampleBuffer>,
    // A repeated still for audio interleaving does not represent a new screen update.
    repeated: bool,
    pts: CMTime,
}

impl VideoFrame {
    fn ending_at(&self, end: CMTime) -> Result<CFRetained<CMSampleBuffer>, String> {
        unsafe {
            let timing = CMSampleTimingInfo {
                duration: end.subtract(self.pts),
                presentationTimeStamp: self.pts,
                decodeTimeStamp: kCMTimeInvalid,
            };
            let mut raw = std::ptr::null_mut();
            let code = CMSampleBuffer::create_copy_with_new_timing(
                None,
                &self.sample,
                1,
                &timing,
                NonNull::from(&mut raw),
            );
            if code != 0 {
                return Err(format!("调整视频帧时长失败: {code}"));
            }
            NonNull::new(raw)
                .map(|p| CFRetained::from_raw(p))
                .ok_or_else(|| "缺少视频样本".into())
        }
    }
}

#[derive(Default)]
struct AudioTrack {
    input: Option<Retained<AVAssetWriterInput>>,
    backlog: std::collections::VecDeque<CFRetained<CMSampleBuffer>>,
    received: bool,
    overflowed: bool,
    last_end: Option<CMTime>,
}

impl AudioTrack {
    fn drain(&mut self) -> Result<bool, String> {
        let Some(input) = &self.input else {
            return Ok(true);
        };
        unsafe {
            // Bound work per callback even after a device delivered no samples for minutes.
            // The AAC writer concatenates separated PCM packets unless actual silence spans the gap.
            for _ in 0..4 {
                let Some(next) = self.backlog.front() else {
                    break;
                };
                if !input.isReadyForMoreMediaData() {
                    break;
                }
                let silence = match self.last_end {
                    Some(end) => audio::silence_before(end, next)?,
                    None => None,
                };
                let sample = silence.unwrap_or_else(|| self.backlog.pop_front().unwrap());
                if !input.appendSampleBuffer(&sample) {
                    return Ok(false);
                }
                self.last_end = Some(sample.presentation_time_stamp().add(sample.duration()));
                self.received = true;
            }
        }
        Ok(true)
    }

    fn push(&mut self, sample: &CMSampleBuffer, offset: CMTime) -> Result<(), String> {
        if self.input.is_none() {
            return Ok(());
        }
        // Limit SCK-owned audio buffers during prolonged storage or encoder stalls.
        if self.backlog.len() >= 32 {
            self.overflowed = true;
            return Ok(());
        }
        self.backlog.push_back(if offset.value == 0 {
            sample.retain()
        } else {
            retime_sample(sample, offset)?
        });
        Ok(())
    }
}

struct Mp4WriterState {
    writer: Retained<AVAssetWriter>,
    video_input: Retained<AVAssetWriterInput>,
    system: AudioTrack,
    microphone: AudioTrack,
    // Delay one image until its actual display duration is known. Under backpressure
    // keep only the newest change as well. Neither operation copies pixel planes.
    pending: Option<VideoFrame>,
    newest: Option<VideoFrame>,
    share_quality: bool,
    session_start: Option<CMTime>,
    frame_interval: CMTime,
    error: Option<String>,
    frame_count: u64,
    skipped_frames: u64,
}
// Accessed exclusively from inside `Mutex<Mp4WriterState>` on the serial dispatch queue & stop().
unsafe impl Send for Mp4WriterState {}

impl Mp4WriterState {
    fn new(path: &Path, opts: &RecordingOptions, profile: &Mp4Profile) -> Result<Self, String> {
        let url = NSURL::from_file_path(path).ok_or_else(|| "无效的录制输出路径".to_string())?;
        let writer = unsafe {
            AVAssetWriter::initWithURL_fileType_error(
                AVAssetWriter::alloc(),
                &url,
                AVFileTypeMPEG4.expect("AVFileTypeMPEG4"),
            )
        }
        .map_err(|e| format!("创建 AVAssetWriter 失败: {}", e.localizedDescription()))?;

        let video_settings = profile.video_settings();
        let accepted = unsafe {
            writer.canApplyOutputSettings_forMediaType(
                Some(&video_settings),
                AVMediaTypeVideo.expect("AVMediaTypeVideo"),
            )
        };
        encoder::validate(profile, accepted, encoder::probe)?;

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
            let audio_settings = aac_settings();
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
            system: AudioTrack {
                input: audio_input,
                ..AudioTrack::default()
            },
            microphone: AudioTrack {
                input: microphone_input,
                ..AudioTrack::default()
            },
            share_quality: opts.quality == RecordingQuality::Share,
            session_start: None,
            frame_interval: unsafe { CMTime::new(1, profile.fps as i32) },
            pending: None,
            newest: None,
            error: None,
            frame_count: 0,
            skipped_frames: 0,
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

    fn start_session(&mut self, pts: CMTime) -> CMTime {
        *self.session_start.get_or_insert_with(|| {
            unsafe { self.writer.startSessionAtSourceTime(pts) };
            pts
        })
    }

    fn queue_video(&mut self, mut frame: VideoFrame) {
        if let Some(last) = self.newest.as_ref().or(self.pending.as_ref()) {
            let order = unsafe { frame.pts.compare(last.pts) };
            if order > 0 && self.newest.is_some() && !last.repeated {
                self.skipped_frames += 1;
            }
            if order >= 0 {
                self.newest = Some(frame);
            }
        } else {
            // Fill any short audio lead-in with the first picture.
            frame.pts = self.start_session(frame.pts);
            self.pending = Some(frame);
        }
    }

    fn flush_video(&mut self, end: Option<CMTime>) -> Result<(), String> {
        while let Some(frame) = &self.pending {
            let Some(until) = self.newest.as_ref().map(|next| next.pts).or(end) else {
                break;
            };
            if unsafe { until.compare(frame.pts) } > 0 {
                if !unsafe { self.video_input.isReadyForMoreMediaData() } {
                    break;
                }
                if !unsafe {
                    self.video_input
                        .appendSampleBuffer(&*frame.ending_at(until)?)
                } {
                    return Err(self.failure());
                }
                self.frame_count += 1;
            }
            self.pending = self.newest.take();
        }
        Ok(())
    }

    fn append(
        &mut self,
        sample: &CMSampleBuffer,
        kind: SCStreamOutputType,
        clock: &RecordingClock,
    ) -> Result<(), String> {
        if unsafe { self.writer.status() } != AVAssetWriterStatus::Writing {
            return Err(self.failure());
        }
        let pts = unsafe { sample.presentation_time_stamp() };
        let offset = clock.sample_offset(pts);
        if kind == SCStreamOutputType::Screen {
            // Never retain paused images, including when the resumed desktop stays idle.
            if let Some(offset) = offset
                && screen_has_new_image(sample)
            {
                // A previous callback may have found a full encoder. Give both waiting
                // pictures a chance to advance before the new sample can supersede one.
                if self.newest.is_some() {
                    self.flush_video(None)?;
                }
                self.queue_video(VideoFrame {
                    sample: sample.retain(),
                    repeated: false,
                    pts: unsafe { pts.subtract(offset) },
                });
            }
        } else if matches!(
            kind,
            SCStreamOutputType::Audio | SCStreamOutputType::Microphone
        ) {
            clock.for_each_audio_segment(sample, |sample, offset| {
                let active = unsafe { sample.presentation_time_stamp().subtract(offset) };
                self.start_session(active);
                // Keep muxed tracks advancing if SCK sends minutes of audio over a still desktop.
                if let Some(pending) = &self.pending
                    && self.newest.is_none()
                    && unsafe { active.subtract(pending.pts).seconds() } >= 0.25
                {
                    self.newest = Some(VideoFrame {
                        sample: pending.sample.clone(),
                        repeated: true,
                        pts: active,
                    });
                }
                let track = if kind == SCStreamOutputType::Audio {
                    &mut self.system
                } else {
                    &mut self.microphone
                };
                track.push(sample, offset)
            })?;
        }
        self.flush_video(None)?;
        if !self.system.drain()? || !self.microphone.drain()? {
            return Err(self.failure());
        }
        Ok(())
    }

    fn finish(&mut self, stop: Duration) -> Result<RecordingStopReason, String> {
        if let Some(error) = &self.error {
            self.cancel_if_writing();
            return Err(error.clone());
        }
        if unsafe { self.writer.status() } != AVAssetWriterStatus::Writing {
            return Err(self.failure());
        }
        let Some(frame) = self.newest.as_ref().or(self.pending.as_ref()) else {
            self.cancel_if_writing();
            return Err("未捕获到任何视频帧（录制时间过短）".into());
        };
        let stop = unsafe { CMTime::with_seconds(stop.as_secs_f64(), 1_000_000_000) };
        let end = if unsafe { stop.compare(frame.pts) } > 0 {
            stop
        } else {
            unsafe { frame.pts.add(self.frame_interval) }
        };
        // Only the finish worker waits for backpressure. Mark each track done when it
        // drains so an empty audio source cannot stall the other inputs at the end.
        let mut deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut audio_finished = [false; 2];
        let mut video_finished = false;
        loop {
            let before = (
                self.system.last_end,
                self.microphone.last_end,
                self.frame_count,
            );
            let mut failed = false;
            for (track, finished) in [&mut self.system, &mut self.microphone]
                .into_iter()
                .zip(&mut audio_finished)
            {
                if *finished {
                    continue;
                }
                if !track.drain()? {
                    failed = true;
                    break;
                }
                if track.backlog.is_empty() {
                    if let Some(input) = &track.input {
                        unsafe { input.markAsFinished() };
                    }
                    *finished = true;
                }
            }
            if failed {
                return Err(self.failure());
            }
            if !video_finished {
                self.flush_video(Some(end))?;
                if self.pending.is_none() {
                    unsafe { self.video_input.markAsFinished() };
                    video_finished = true;
                }
            }
            if video_finished && audio_finished == [true; 2] {
                break;
            }
            if unsafe { self.writer.status() } != AVAssetWriterStatus::Writing {
                return Err(self.failure());
            }
            if before
                != (
                    self.system.last_end,
                    self.microphone.last_end,
                    self.frame_count,
                )
            {
                deadline = std::time::Instant::now() + Duration::from_secs(5);
                continue;
            }
            if std::time::Instant::now() >= deadline {
                self.cancel_if_writing();
                return Err("等待视频编码器写入剩余样本超时".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        unsafe { self.writer.endSessionAtSourceTime(end) };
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
        if [&self.system, &self.microphone]
            .iter()
            .any(|track| track.input.is_some() && (!track.received || track.overflowed))
        {
            Ok(RecordingStopReason::MissingAudioSamples)
        } else if self.skipped_frames > 0 {
            Ok(RecordingStopReason::SkippedVideoFrames(self.skipped_frames))
        } else {
            Ok(RecordingStopReason::UserStopped)
        }
    }
}

/// Finish the original first, keeping its inode alive throughout the mix. Either the
/// separate, complete remux or the complete two-track original reaches the preview.
fn finish_mp4_output(output: RecordingOutput, mix_audio: bool) -> RecordingFile {
    if !mix_audio {
        return output.finish();
    }
    let sibling = output.sibling();
    let (mut original, warning) = match output.finish() {
        RecordingFile::Draft(draft) => (draft, None),
        RecordingFile::Recovered(draft, error) => (draft, Some(error)),
        other => return other,
    };
    let mix = || -> Result<RecordingFile, String> {
        let target = sibling?;
        crate::platform::share_video::mix_share_audio(&original.media_path()?, target.path())?;
        let result = target.finish();
        match &result {
            RecordingFile::Draft(draft) | RecordingFile::Recovered(draft, _) => {
                draft.media_path()?;
            }
            RecordingFile::UnsavedGif(_, error) => return Err(error.clone()),
        }
        Ok(result)
    };
    match mix() {
        Ok(result) => {
            original.discard_on_close();
            match (result, warning) {
                (RecordingFile::Draft(draft), Some(error)) => {
                    draft.preserve_on_close();
                    RecordingFile::Recovered(draft, error)
                }
                (RecordingFile::Recovered(draft, error), Some(prior)) => {
                    RecordingFile::Recovered(draft, format!("{prior}\n{error}"))
                }
                (result, _) => result,
            }
        }
        Err(error) => {
            original.needs_audio_mix = true;
            original.preserve_on_close();
            let message = current_lang().pick(
                "未能合并录音。完整的双音轨视频已保留。",
                "Audio mixing failed. The complete two-track recording is available.",
            );
            let error = match warning {
                Some(prior) => format!("{prior}\n{message} {error}"),
                None => format!("{message} {error}"),
            };
            RecordingFile::Recovered(original, error)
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
    SkippedVideoFrames(u64),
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
    requested_path: PathBuf,
    clock: Arc<Mutex<RecordingClock>>,
}

impl ActiveRecorder {
    pub fn start(mut opts: RecordingOptions) -> Result<Self, String> {
        opts.apply_microphone_support(objc2::available!(macos = 15.0));
        let output = RecordingOutput::new(opts.output_path.clone())?;

        let clock = Arc::new(Mutex::new(RecordingClock::new()));

        match opts.format {
            RecordingFormat::Mp4 => {
                let profile = Mp4Profile::for_options(&opts)?;
                let mp4_state = Arc::new(Mutex::new(Mp4WriterState::new(
                    output.path(),
                    &opts,
                    &profile,
                )?));

                let stream_cfg = RegionStreamConfig {
                    display_id: opts.display_id,
                    source_rect_points: opts.source_rect_points,
                    output_px_width: profile.width,
                    output_px_height: profile.height,
                    video_yuv: true,
                    fps: profile.fps,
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
                        // No encoder work while holding the clock shared with the HUD.
                        let snapshot = clock.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        if let Ok(mut st) = mp4_state.lock()
                            && st.error.is_none()
                            && let Err(e) = st.append(sample, kind, &snapshot)
                        {
                            st.error = Some(e);
                        }
                    })?
                };

                Ok(Self {
                    stream,
                    backend: RecorderBackend::Mp4(mp4_state),
                    output,
                    requested_path: opts.output_path,
                    clock,
                })
            }
            RecordingFormat::Gif => {
                let raw_w = opts.source_rect_points.width.round().max(2.0);
                let raw_h = opts.source_rect_points.height.round().max(2.0);
                let down = (1280.0 / raw_w.max(raw_h)).min(1.0);
                let stream_fps = opts.quality.fps(RecordingFormat::Gif, opts.fps);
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
                    output_px_width: ((raw_w * down).round() as usize & !1).max(2),
                    output_px_height: ((raw_h * down).round() as usize & !1).max(2),
                    video_yuv: false,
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
                    requested_path: opts.output_path,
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
        let requested = self.requested_path.clone();
        self.finish_with_reason().and_then(|(file, _)| match file {
            RecordingFile::Draft(draft) | RecordingFile::Recovered(draft, _) => {
                draft.save_unique(requested).or_else(|save_error| {
                    draft
                        .into_recovery_path()
                        .map_err(|e| format!("{save_error}\n{e}"))
                })
            }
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
        self.stream.stop_and_drain();
        let interrupted = self.stream.interruption();
        let result = match self.backend {
            RecorderBackend::Mp4(state) => {
                let mut st = state.lock().map_err(|_| "录制状态锁异常".to_string())?;
                st.finish(end).map(|reason| {
                    let mix_audio =
                        st.share_quality && st.system.received && st.microphone.received;
                    (finish_mp4_output(self.output, mix_audio), reason)
                })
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
mod media_tests;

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
                quality: RecordingQuality::Share,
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
        let scratch = StagedOutput::new(std::env::temp_dir().join("gif-recovery-tests")).unwrap();
        let configured = scratch.path().join("configured");
        let store = scratch.path().join("store");
        let recovery = store.join("recovery");
        fs::create_dir_all(&configured).unwrap();
        let output =
            RecordingOutput::with_recovery_directory(configured.join("animated.gif"), store)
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
        fs::write(output.path(), b"occupied draft").unwrap();
        let (encoded, _) = state.encode(end).unwrap();
        let result = output.finish_gif(unsafe { encoded.as_bytes_unchecked() });
        let RecordingFile::Recovered(recording, _) = result else {
            panic!("expected recovery")
        };
        assert!(recording.path.starts_with(&recovery));
        let original = fs::read(&recording.path).unwrap();
        assert!(recording.save_as(configured.clone()).is_err());
        assert_eq!(fs::read(&recording.path).unwrap(), original);
        let saved = recording.save_as(configured.join("export.gif")).unwrap();
        let draft_path = recording.path.clone();
        drop(recording);
        assert!(!draft_path.exists());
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
        let root = StagedOutput::new(std::env::temp_dir().join("unsaved-gif")).unwrap();
        let requested = root.path().join("configured/record.gif");
        let store = root.path().join("store");
        let blocked = store.join("recovery");
        let output = RecordingOutput::with_recovery_directory(requested.clone(), store).unwrap();
        fs::write(&blocked, b"occupied").unwrap();
        fs::write(output.path(), b"occupied draft").unwrap();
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
        fs::create_dir(root.path().join("third")).unwrap();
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
