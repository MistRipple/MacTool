//! Background export of local recordings. The reader scales video during decode and mixes
//! system and microphone tracks on their original timeline. The writer receives one sample at
//! a time per input, so memory use is independent of recording length.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAsset, AVAssetReader, AVAssetReaderAudioMixOutput, AVAssetReaderOutput, AVAssetReaderStatus,
    AVAssetReaderTrackOutput, AVAssetTrack, AVAssetWriter, AVAssetWriterInput, AVAssetWriterStatus,
    AVFileTypeMPEG4, AVMediaTypeAudio, AVMediaTypeVideo,
};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMTimeRoundingMethod, kCMTimeZero,
};
use objc2_core_video::{
    kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString, NSURL};

use crate::core::settings::current_lang;

use super::output::{CommitMode, StagedOutput};
use super::recorder::{Mp4Profile, aac_settings};

pub(crate) fn export_share_video(source: &Path, destination: &Path) -> Result<(), String> {
    export(source, destination, VideoMode::Encode)
}

/// The Share recorder has already encoded video to the requested profile. Only mix its audio.
pub(crate) fn mix_share_audio(source: &Path, destination: &Path) -> Result<(), String> {
    export(source, destination, VideoMode::Passthrough)
}

#[derive(Clone, Copy)]
enum VideoMode {
    Encode,
    Passthrough,
}

fn export(source: &Path, destination: &Path, mode: VideoMode) -> Result<(), String> {
    // The exclusive rename also protects the original if the caller supplies the same path.
    if destination.symlink_metadata().is_ok() {
        return Err(current_lang()
            .pick("分享文件已存在", "The share file already exists")
            .into());
    }
    let stage = StagedOutput::new(destination.into())?;
    autoreleasepool(|_| transcode(source, stage.path(), mode))?;
    std::fs::set_permissions(stage.path(), std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    stage.commit(CommitMode::Exact).map(|_| ())
}

fn file_url(path: &Path) -> Result<Retained<NSURL>, String> {
    NSURL::from_file_path(path).ok_or_else(|| {
        current_lang()
            .pick("无效的录制路径", "Invalid recording path")
            .into()
    })
}

fn media_error(error: Option<Retained<NSError>>, fallback: &str) -> String {
    error.map_or_else(|| fallback.into(), |e| e.localizedDescription().to_string())
}

/// AVAssetReader does not supply a duration for decoded images. One frame of lookahead
/// distinguishes a redundant 60 fps sample from a change held on screen for several seconds.
struct FrameRateLimit {
    fps: i32,
    end: CMTime,
    last_slot: Option<i64>,
    next: Option<Retained<CMSampleBuffer>>,
}

impl FrameRateLimit {
    fn read(&mut self, output: &AVAssetReaderOutput) -> Option<Retained<CMSampleBuffer>> {
        unsafe {
            let mut sample = match self.next.take() {
                Some(next) => next,
                None if self.last_slot.is_none() => output.copyNextSampleBuffer()?,
                None => return None,
            };
            loop {
                let next = output.copyNextSampleBuffer();
                let pts = sample.presentation_time_stamp();
                let end = next
                    .as_ref()
                    .map_or(self.end, |s| s.presentation_time_stamp());
                // Jitter around the 30 fps grid should not drop every other screen update.
                let slot = pts
                    .add(CMTime::new(1, 4 * self.fps))
                    .convert_scale(self.fps, CMTimeRoundingMethod::RoundTowardNegativeInfinity)
                    .value;
                // A picture that starts between ticks can still be the picture visible at
                // the next tick. Reserve that tick so a later change cannot spend it again.
                let due_slot = self.last_slot.map_or(slot, |last| (last + 1).max(slot));
                let due = CMTime::new(due_slot, self.fps);
                if due_slot == slot || end.compare(due.add(CMTime::new(1, 4 * self.fps))) > 0 {
                    self.next = next;
                    self.last_slot = Some(due_slot);
                    return Some(sample);
                }
                sample = next?;
            }
        }
    }
}

struct Track {
    output: Retained<AVAssetReaderOutput>,
    input: Retained<AVAssetWriterInput>,
    rate_limit: Option<FrameRateLimit>,
    finished: bool,
    wrote_samples: bool,
}

impl Track {
    fn attach(
        reader: &AVAssetReader,
        writer: &AVAssetWriter,
        output: Retained<AVAssetReaderOutput>,
        input: Retained<AVAssetWriterInput>,
        rate_limit: Option<FrameRateLimit>,
    ) -> Result<Self, String> {
        unsafe {
            output.setAlwaysCopiesSampleData(false);
            if !reader.canAddOutput(&output) || !writer.canAddInput(&input) {
                return Err(current_lang()
                    .pick(
                        "无法添加分享视频的媒体轨道",
                        "Could not add a media track to the share file",
                    )
                    .into());
            }
            reader.addOutput(&output);
            writer.addInput(&input);
        }
        Ok(Self {
            output,
            input,
            rate_limit,
            finished: false,
            wrote_samples: false,
        })
    }

    /// Service each ready input in turn. Exhausted inputs are marked immediately so the
    /// interleaver can drain another track even when the two tracks end at different times.
    fn step(&mut self, writer: &AVAssetWriter) -> Result<bool, String> {
        unsafe {
            if self.finished || !self.input.isReadyForMoreMediaData() {
                return Ok(false);
            }
            let sample = match &mut self.rate_limit {
                Some(limit) => limit.read(&self.output),
                None => self.output.copyNextSampleBuffer(),
            };
            let Some(sample) = sample else {
                self.input.markAsFinished();
                self.finished = true;
                return Ok(true);
            };
            if sample.num_samples() == 0 {
                return Ok(true);
            }
            if !self.input.appendSampleBuffer(&sample) {
                return Err(media_error(
                    writer.error(),
                    current_lang().pick("无法写入分享视频样本", "Could not write a media sample"),
                ));
            }
            self.wrote_samples = true;
            Ok(true)
        }
    }
}

fn video_track(
    reader: &AVAssetReader,
    writer: &AVAssetWriter,
    track: &AVAssetTrack,
    mode: VideoMode,
) -> Result<Track, String> {
    unsafe {
        let media_type = AVMediaTypeVideo.expect("AVMediaTypeVideo");
        let mut transform = track.preferredTransform();
        let (decode, input, fps_limit) = match mode {
            VideoMode::Encode => {
                let size = track.naturalSize();
                let profile = Mp4Profile::share(size.width, size.height)?;
                let width = NSNumber::new_usize(profile.width);
                let height = NSNumber::new_usize(profile.height);
                let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
                let settings: Retained<NSDictionary<NSString, AnyObject>> =
                    NSDictionary::from_slices::<NSString>(
                        &[
                            kCVPixelBufferPixelFormatTypeKey.as_ref(),
                            kCVPixelBufferWidthKey.as_ref(),
                            kCVPixelBufferHeightKey.as_ref(),
                        ],
                        &[format.as_ref(), width.as_ref(), height.as_ref()],
                    );
                transform.tx *= profile.width as f64 / size.width;
                transform.ty *= profile.height as f64 / size.height;
                let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                    media_type,
                    Some(&profile.video_settings()),
                );
                (
                    Some(settings),
                    input,
                    Some(FrameRateLimit {
                        fps: profile.fps as i32,
                        end: track.timeRange().end(),
                        last_slot: None,
                        next: None,
                    }),
                )
            }
            VideoMode::Passthrough => {
                // AVAssetTrack documents formatDescriptions as an array of CMFormatDescription.
                // MP4 passthrough requires its compressed format hint (including H.264 SPS/PPS).
                let hint = track
                    .formatDescriptions()
                    .firstObject()
                    .ok_or(current_lang().pick(
                        "缺少录制视频格式",
                        "The recording is missing its video format",
                    ))?;
                let hint: Retained<CMFormatDescription> = Retained::cast_unchecked(hint);
                let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(media_type, None, Some(&hint));
                (None, input, None)
            }
        };
        input.setTransform(transform);
        let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
            track,
            decode.as_deref(),
        );
        Track::attach(reader, writer, output.into_super(), input, fps_limit)
    }
}

// The synchronous asset properties support Ventura and are read only on the export worker.
#[allow(deprecated)]
fn transcode(source: &Path, destination: &Path, mode: VideoMode) -> Result<(), String> {
    unsafe {
        let source_url = file_url(source)?;
        let output_url = file_url(destination)?;
        let asset = AVAsset::assetWithURL(&source_url);
        let duration = asset.duration();
        let seconds = duration.seconds();
        let video_type = AVMediaTypeVideo.expect("AVMediaTypeVideo");
        let audio_type = AVMediaTypeAudio.expect("AVMediaTypeAudio");
        let video = asset.tracksWithMediaType(video_type).firstObject().ok_or(
            current_lang().pick("录制文件缺少视频轨道", "The recording has no video track"),
        )?;
        if !seconds.is_finite() || seconds <= 0.0 {
            return Err(current_lang()
                .pick("无效的录制时长", "Invalid recording duration")
                .into());
        }
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset)
            .map_err(|e| e.localizedDescription().to_string())?;
        let writer = AVAssetWriter::initWithURL_fileType_error(
            AVAssetWriter::alloc(),
            &output_url,
            AVFileTypeMPEG4.expect("AVFileTypeMPEG4"),
        )
        .map_err(|e| e.localizedDescription().to_string())?;
        let mut tracks = vec![video_track(&reader, &writer, &video, mode)?];
        let audio = asset.tracksWithMediaType(audio_type);
        if !audio.is_empty() {
            let mixed =
                AVAssetReaderAudioMixOutput::assetReaderAudioMixOutputWithAudioTracks_audioSettings(
                    &audio, None,
                );
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                audio_type,
                Some(&aac_settings()),
            );
            tracks.push(Track::attach(
                &reader,
                &writer,
                mixed.into_super(),
                input,
                None,
            )?);
        }
        if !reader.startReading() {
            return Err(media_error(
                reader.error(),
                current_lang().pick("无法读取录制文件", "Could not read the recording"),
            ));
        }
        if !writer.startWriting() {
            reader.cancelReading();
            return Err(media_error(
                writer.error(),
                current_lang().pick("无法开始分享视频编码", "Could not start the video encoder"),
            ));
        }
        writer.startSessionAtSourceTime(kCMTimeZero);
        let result = pump(&reader, &writer, &mut tracks);
        if let Err(error) = result {
            reader.cancelReading();
            if writer.status() == AVAssetWriterStatus::Writing {
                writer.cancelWriting();
            }
            return Err(error);
        }
        writer.endSessionAtSourceTime(duration);
        // Finalization may take time on a slow volume. This API is called on a background worker.
        if !writer.finishWriting() {
            return Err(media_error(
                writer.error(),
                current_lang().pick("无法完成分享视频", "Could not finish the share file"),
            ));
        }
        let expected_audio_tracks =
            usize::from(tracks.get(1).is_some_and(|audio| audio.wrote_samples));
        verify_export(&output_url, seconds, expected_audio_tracks)
    }
}

#[allow(deprecated)]
fn verify_export(url: &NSURL, seconds: f64, audio_tracks: usize) -> Result<(), String> {
    unsafe {
        let asset = AVAsset::assetWithURL(url);
        let video = asset.tracksWithMediaType(AVMediaTypeVideo.expect("AVMediaTypeVideo"));
        let audio = asset.tracksWithMediaType(AVMediaTypeAudio.expect("AVMediaTypeAudio"));
        let duration = asset.duration().seconds();
        if !asset.isPlayable()
            || video.count() != 1
            || audio.count() != audio_tracks
            || !duration.is_finite()
            || (duration - seconds).abs() > 0.1
        {
            return Err(current_lang()
                .pick(
                    "分享文件的媒体轨道或时长异常",
                    "The exported tracks or duration could not be verified",
                )
                .into());
        }
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset)
            .map_err(|e| e.localizedDescription().to_string())?;
        let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        let settings = NSDictionary::from_slices::<NSString>(
            &[kCVPixelBufferPixelFormatTypeKey.as_ref()],
            &[format.as_ref()],
        );
        let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
            &video.objectAtIndex(0),
            Some(&settings),
        );
        output.setAlwaysCopiesSampleData(false);
        reader.addOutput(&output);
        let readable = reader.startReading()
            && output
                .copyNextSampleBuffer()
                .is_some_and(|sample| sample.image_buffer().is_some());
        reader.cancelReading();
        if !readable {
            return Err(media_error(
                reader.error(),
                current_lang().pick(
                    "无法读取分享视频的首帧",
                    "Could not decode the first exported frame",
                ),
            ));
        }
        Ok(())
    }
}

fn pump(
    reader: &AVAssetReader,
    writer: &AVAssetWriter,
    tracks: &mut [Track],
) -> Result<(), String> {
    let mut last_progress = Instant::now();
    while tracks.iter().any(|track| !track.finished) {
        if unsafe { writer.status() } != AVAssetWriterStatus::Writing {
            return Err(media_error(
                unsafe { writer.error() },
                current_lang().pick("分享视频写入中断", "The video encoder stopped writing"),
            ));
        }
        if unsafe { reader.status() } == AVAssetReaderStatus::Failed {
            return Err(media_error(
                unsafe { reader.error() },
                current_lang().pick("录制文件读取中断", "Reading the recording was interrupted"),
            ));
        }
        let progressed = autoreleasepool(|_| {
            let mut progress = false;
            for track in &mut *tracks {
                progress |= track.step(writer)?;
            }
            Ok::<_, String>(progress)
        })?;
        if progressed {
            last_progress = Instant::now();
        } else if last_progress.elapsed() > Duration::from_secs(120) {
            return Err(current_lang()
                .pick(
                    "分享视频编码长时间没有进展",
                    "The video encoder stopped making progress",
                )
                .into());
        } else {
            std::thread::sleep(Duration::from_millis(3));
        }
    }
    if unsafe { reader.status() } != AVAssetReaderStatus::Completed || !tracks[0].wrote_samples {
        return Err(media_error(
            unsafe { reader.error() },
            current_lang().pick(
                "无法完整读取录制视频",
                "Could not read the complete video track",
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
