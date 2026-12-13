use super::*;
use objc2_av_foundation::{
    AVAssetWriterInputPixelBufferAdaptor, AVVideoAverageBitRateKey, AVVideoCodecKey,
    AVVideoCompressionPropertiesKey, AVVideoHeightKey, AVVideoWidthKey,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::CMTime;
use objc2_core_video::*;
use sha2::{Digest, Sha256};
use std::{fs, ptr::NonNull};

// Generate two independent PCM sources so the mixed track can be tested by frequency,
// including the second track, which some players disable when an MP4 contains alternatives.
fn tone_wave(path: &Path, frequency: f64, frames: usize) {
    let mut bytes = Vec::new();
    bytes.extend(b"RIFF");
    bytes.extend(((frames * 2 + 36) as u32).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes()); // PCM
    bytes.extend(1u16.to_le_bytes()); // mono
    bytes.extend(48_000u32.to_le_bytes());
    bytes.extend(96_000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(((frames * 2) as u32).to_le_bytes());
    for i in 0..frames {
        let amplitude = (std::f64::consts::TAU * frequency * i as f64 / 48_000.).sin();
        bytes.extend(((amplitude * 5_000.) as i16).to_le_bytes());
    }
    fs::write(path, bytes).unwrap();
}

fn moving_frame(
    width: usize,
    height: usize,
    frame: usize,
    noise: &[u8],
) -> CFRetained<CVPixelBuffer> {
    unsafe {
        let mut pixel = std::ptr::null_mut();
        assert_eq!(
            CVPixelBufferCreate(
                None,
                width,
                height,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                None,
                NonNull::from(&mut pixel)
            ),
            0
        );
        let pixel = CFRetained::from_raw(NonNull::new(pixel).unwrap());
        let flags = CVPixelBufferLockFlags::empty();
        assert_eq!(CVPixelBufferLockBaseAddress(&pixel, flags), 0);
        let y = CVPixelBufferGetBaseAddressOfPlane(&pixel, 0).cast::<u8>();
        let stride = CVPixelBufferGetBytesPerRowOfPlane(&pixel, 0);
        for row in 0..height {
            let offset = (frame * 104_729 + row * 65_537) % (noise.len() - width);
            y.add(row * stride)
                .copy_from_nonoverlapping(noise.as_ptr().add(offset), width);
        }
        let uv = CVPixelBufferGetBaseAddressOfPlane(&pixel, 1);
        uv.write_bytes(
            128,
            CVPixelBufferGetBytesPerRowOfPlane(&pixel, 1) * height / 2,
        );
        assert_eq!(CVPixelBufferUnlockBaseAddress(&pixel, flags), 0);
        pixel
    }
}

fn fixture(path: &Path, size: (usize, usize), codec: &str, fps: i32, seconds: i32, tones: &[f64]) {
    let times: Vec<_> = (0..fps * seconds)
        .map(|i| unsafe { CMTime::new(i.into(), fps) })
        .collect();
    fixture_at(path, size, codec, &times, seconds, tones);
}

#[allow(deprecated)]
fn fixture_at(
    path: &Path,
    size: (usize, usize),
    codec: &str,
    times: &[CMTime],
    seconds: i32,
    tones: &[f64],
) {
    let (width, height) = size;
    unsafe {
        let writer = AVAssetWriter::initWithURL_fileType_error(
            AVAssetWriter::alloc(),
            &file_url(path).unwrap(),
            AVFileTypeMPEG4.unwrap(),
        )
        .unwrap();
        let compression = NSDictionary::from_slices(
            &[AVVideoAverageBitRateKey.unwrap()],
            &[&*NSNumber::new_i32(32_000_000)],
        );
        let settings = NSDictionary::from_slices(
            &[
                AVVideoCodecKey.unwrap(),
                AVVideoWidthKey.unwrap(),
                AVVideoHeightKey.unwrap(),
                AVVideoCompressionPropertiesKey.unwrap(),
            ],
            &[
                NSString::from_str(codec).as_ref(),
                NSNumber::new_usize(width).as_ref(),
                NSNumber::new_usize(height).as_ref(),
                compression.as_ref(),
            ],
        );
        let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
            AVMediaTypeVideo.unwrap(),
            Some(&settings),
        );
        writer.addInput(&input);
        let adaptor = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(&input, None);
        let mut audio = vec![];
        for (index, frequency) in tones.iter().enumerate() {
            let wav = StagedOutput::new(path.with_extension(format!("{index}.wav"))).unwrap();
            tone_wave(wav.path(), *frequency, 48_000 * seconds as usize);
            let asset = AVAsset::assetWithURL(&file_url(wav.path()).unwrap());
            let track = asset
                .tracksWithMediaType(AVMediaTypeAudio.unwrap())
                .firstObject()
                .unwrap();
            let reader = AVAssetReader::assetReaderWithAsset_error(&asset).unwrap();
            let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                &track, None,
            );
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                AVMediaTypeAudio.unwrap(),
                Some(&aac_settings()),
            );
            let stream = Track::attach(&reader, &writer, output.into_super(), input, None).unwrap();
            assert!(reader.startReading());
            audio.push((stream, reader, wav));
        }
        assert!(writer.startWriting(), "{:?}", writer.error());
        writer.startSessionAtSourceTime(kCMTimeZero);
        let mut seed = 1u32;
        let noise = (0..131_072)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                16 + (seed >> 24) as u8 % 220
            })
            .collect::<Vec<_>>();
        let frame_count = times.len();
        let mut frame = 0;
        // Software HEVC on a virtualized Mac can take over a minute to generate
        // 60 noisy 4K frames. Bound time without progress, as the export pump does.
        let mut last_progress = Instant::now();
        while frame < frame_count || audio.iter().any(|(stream, _, _)| !stream.finished) {
            assert_eq!(
                writer.status(),
                AVAssetWriterStatus::Writing,
                "{:?}",
                writer.error()
            );
            let mut progress = false;
            if frame < frame_count && input.isReadyForMoreMediaData() {
                let pixel = moving_frame(width, height, frame, &noise);
                assert!(
                    adaptor.appendPixelBuffer_withPresentationTime(&pixel, times[frame]),
                    "{:?}",
                    writer.error()
                );
                frame += 1;
                if frame == frame_count {
                    input.markAsFinished();
                }
                progress = true;
            }
            for (stream, _, _) in &mut audio {
                progress |= stream.step(&writer).unwrap();
            }
            if progress {
                last_progress = Instant::now();
            } else {
                assert!(
                    last_progress.elapsed() < Duration::from_secs(60),
                    "fixture writer stalled at frame {frame}/{frame_count}"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        writer.endSessionAtSourceTime(CMTime::new(seconds.into(), 1));
        assert!(writer.finishWriting(), "{:?}", writer.error());
    }
}

struct Video {
    size: (usize, usize),
    codec: u32,
    timestamps: Vec<f64>,
    digest: Vec<u8>,
}

fn sample_bytes(sample: &objc2_core_media::CMSampleBuffer) -> Vec<u8> {
    unsafe {
        let buffer = sample.data_buffer().unwrap();
        let mut data = vec![0u8; buffer.data_length()];
        if !data.is_empty() {
            assert_eq!(
                buffer.copy_data_bytes(
                    0,
                    data.len(),
                    NonNull::new(data.as_mut_ptr()).unwrap().cast()
                ),
                0
            );
        }
        data
    }
}

#[allow(deprecated)]
fn inspect_video(path: &Path) -> Video {
    unsafe {
        let asset = AVAsset::assetWithURL(&file_url(path).unwrap());
        assert!(asset.isPlayable());
        assert!((asset.duration().seconds() - 1.).abs() <= 0.04);
        let track = asset
            .tracksWithMediaType(AVMediaTypeVideo.unwrap())
            .firstObject()
            .unwrap();
        let size = track.naturalSize();
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset).unwrap();
        let output =
            AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(&track, None);
        reader.addOutput(&output);
        assert!(reader.startReading());
        let mut digest = Sha256::new();
        let mut codec = 0;
        let mut timestamps = vec![];
        while let Some(sample) = output.copyNextSampleBuffer() {
            if sample.num_samples() == 0 {
                continue;
            }
            codec = sample.format_description().unwrap().media_sub_type();
            timestamps.push(sample.presentation_time_stamp().seconds());
            digest.update(sample_bytes(&sample));
        }
        assert_eq!(reader.status(), AVAssetReaderStatus::Completed);
        Video {
            size: (size.width as usize, size.height as usize),
            codec,
            timestamps,
            digest: digest.finalize().to_vec(),
        }
    }
}

#[allow(deprecated)]
fn inspect_audio(path: &Path, tones: &[f64]) {
    unsafe {
        let asset = AVAsset::assetWithURL(&file_url(path).unwrap());
        let tracks = asset.tracksWithMediaType(AVMediaTypeAudio.unwrap());
        assert_eq!(tracks.count(), usize::from(!tones.is_empty()));
        if tones.is_empty() {
            return;
        }
        let track = tracks.firstObject().unwrap();
        let hint: Retained<CMFormatDescription> =
            Retained::cast_unchecked(track.formatDescriptions().firstObject().unwrap());
        assert_eq!(hint.media_sub_type(), u32::from_be_bytes(*b"aac "));
        let keys = [
            "AVFormatIDKey",
            "AVNumberOfChannelsKey",
            "AVSampleRateKey",
            "AVLinearPCMBitDepthKey",
            "AVLinearPCMIsFloatKey",
            "AVLinearPCMIsBigEndianKey",
        ]
        .map(NSString::from_str);
        let pcm = NSDictionary::from_slices(
            &keys.each_ref().map(|s| &**s),
            &[
                NSNumber::new_u32(u32::from_be_bytes(*b"lpcm")).as_ref(),
                NSNumber::new_i32(1).as_ref(),
                NSNumber::new_i32(48_000).as_ref(),
                NSNumber::new_i32(16).as_ref(),
                NSNumber::new_bool(false).as_ref(),
                NSNumber::new_bool(false).as_ref(),
            ],
        );
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset).unwrap();
        let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
            &track,
            Some(&pcm),
        );
        reader.addOutput(&output);
        assert!(reader.startReading());
        let mut data = vec![];
        while let Some(sample) = output.copyNextSampleBuffer() {
            data.extend(
                sample_bytes(&sample)
                    .chunks_exact(2)
                    .map(|pair| i16::from_le_bytes([pair[0], pair[1]]) as f64 / 32768.),
            );
        }
        assert!(
            (46_000..=51_000).contains(&data.len()),
            "{} decoded audio samples",
            data.len()
        );
        for &freq in tones {
            if freq == 0. {
                assert!(data.iter().all(|s| s.abs() < 0.001));
                continue;
            }
            let (mut sine, mut cosine) = (0., 0.);
            for (index, value) in data.iter().enumerate() {
                let angle = std::f64::consts::TAU * freq * index as f64 / 48_000.;
                sine += value * angle.sin();
                cosine += value * angle.cos();
            }
            let level = 2. * sine.hypot(cosine) / data.len() as f64;
            assert!(
                level > 0.025,
                "missing {freq} Hz tone, measured amplitude {level}"
            );
        }
    }
}

#[test]
fn moving_4k60_hevc_and_two_audio_tracks_export_at_1080p30() {
    autoreleasepool(|_| {
        let source = StagedOutput::new(std::env::temp_dir().join("original.mp4")).unwrap();
        let out = StagedOutput::new(std::env::temp_dir().join("share.mp4")).unwrap();
        let tones = [439., 997.];
        fixture(source.path(), (3840, 2160), "hvc1", 60, 1, &tones);
        let original = inspect_video(source.path());
        assert_eq!(original.timestamps.len(), 60);
        assert_eq!(original.size, (3840, 2160));
        export_share_video(source.path(), out.path()).unwrap();
        let video = inspect_video(out.path());
        assert_eq!(video.size, (1920, 1080));
        assert_eq!(video.codec, u32::from_be_bytes(*b"avc1"));
        assert_eq!(video.timestamps.len(), 30);
        for (i, pts) in video.timestamps.iter().enumerate() {
            assert!((pts - i as f64 / 30.).abs() < 0.002);
        }
        inspect_audio(out.path(), &tones);
        let before = fs::metadata(source.path()).unwrap().len();
        let metadata = fs::metadata(out.path()).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        let after = metadata.len();
        eprintln!(
            "4K60 HEVC → 1080p30 H.264 with mixed stereo AAC: {before} → {after} bytes in 1s"
        );
        assert!(after < before / 2);
    });
}

#[test]
fn share_h264_passthrough_keeps_compressed_frames_and_mixes_both_tracks() {
    autoreleasepool(|_| {
        use crate::platform::output::{RecordingFile, RecordingOutput};
        let root = StagedOutput::new(std::env::temp_dir().join("moved-video-test")).unwrap();
        let source = RecordingOutput::with_recovery_directory(
            root.path().join("dual-track.mp4"),
            root.path().join("managed"),
        )
        .unwrap();
        let remux = StagedOutput::new(std::env::temp_dir().join("remux.mp4")).unwrap();
        let tones = [439., 997.];
        fixture(source.path(), (320, 180), "avc1", 30, 1, &tones);
        let original = inspect_video(source.path());
        let RecordingFile::Draft(draft) = source.finish() else {
            panic!("expected a draft");
        };
        fs::rename(&draft.path, root.path().join("moved.mp4")).unwrap();
        fs::write(&draft.path, b"replacement file").unwrap();
        let readable = draft.media_path().unwrap();
        mix_share_audio(&readable, remux.path()).unwrap();
        let copy = inspect_video(remux.path());
        assert_eq!(copy.codec, original.codec);
        assert_eq!(copy.digest, original.digest);
        assert_eq!(copy.timestamps, original.timestamps);
        inspect_audio(remux.path(), &tones);
        assert_eq!(fs::read(&draft.path).unwrap(), b"replacement file");
        let compact = StagedOutput::new(std::env::temp_dir().join("compact.mp4")).unwrap();
        export_share_video(&readable, compact.path()).unwrap();
        assert_eq!(inspect_video(compact.path()).timestamps.len(), 30);
        inspect_audio(compact.path(), &tones);
        drop(draft);
        fs::remove_dir_all(root.path()).unwrap();
    });
}

#[test]
fn small_portrait_preserves_single_audio_silence_and_missing_audio() {
    autoreleasepool(|_| {
        for tones in [&[439.][..], &[0.][..], &[][..]] {
            let source = StagedOutput::new(std::env::temp_dir().join("original.mp4")).unwrap();
            let out = StagedOutput::new(std::env::temp_dir().join("share.mp4")).unwrap();
            fixture(source.path(), (96, 160), "avc1", 15, 1, tones);
            export_share_video(source.path(), out.path()).unwrap();
            let video = inspect_video(out.path());
            assert_eq!(video.size, (96, 160));
            assert_eq!(video.timestamps.len(), 15);
            inspect_audio(out.path(), tones);
        }
    });
}

#[test]
fn a_screen_change_held_for_most_of_the_movie_survives_frame_selection() {
    autoreleasepool(|_| {
        let source = StagedOutput::new(std::env::temp_dir().join("still-change.mp4")).unwrap();
        let out = StagedOutput::new(std::env::temp_dir().join("share.mp4")).unwrap();
        let times = [0, 1, 59].map(|i| unsafe { CMTime::new(i, 60) });
        fixture_at(source.path(), (96, 160), "avc1", &times, 1, &[]);
        export_share_video(source.path(), out.path()).unwrap();
        let video = inspect_video(out.path());
        assert_eq!(video.timestamps.len(), 3);
        assert!((video.timestamps[1] - 1. / 60.).abs() < 0.002);

        let mixed = StagedOutput::new(std::env::temp_dir().join("mixed-cadence.mp4")).unwrap();
        let mixed_out = StagedOutput::new(std::env::temp_dir().join("mixed-share.mp4")).unwrap();
        // Alternating 1/60 and 1/30-second holds give 40 source pictures in one second.
        let times: Vec<_> = (0..60)
            .filter(|i| i % 3 != 2)
            .map(|i| unsafe { CMTime::new(i, 60) })
            .collect();
        fixture_at(mixed.path(), (96, 160), "avc1", &times, 1, &[]);
        export_share_video(mixed.path(), mixed_out.path()).unwrap();
        assert_eq!(inspect_video(mixed_out.path()).timestamps.len(), 30);
    });
}

#[test]
fn rejected_exports_preserve_existing_bytes_and_remove_staging() {
    let source = StagedOutput::new(std::env::temp_dir().join("broken.mp4")).unwrap();
    let root = source.path().parent().unwrap();
    fs::write(source.path(), b"unreadable media").unwrap();
    assert!(export_share_video(source.path(), source.path()).is_err());
    assert!(export_share_video(source.path(), &root.join("new.mp4")).is_err());
    assert_eq!(fs::read(source.path()).unwrap(), b"unreadable media");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
#[ignore = "extended high-motion VideoToolbox bitrate measurement"]
fn sustained_high_motion_bitrate() {
    autoreleasepool(|_| {
        let source = StagedOutput::new(std::env::temp_dir().join("long-original.mp4")).unwrap();
        let out = StagedOutput::new(std::env::temp_dir().join("long-share.mp4")).unwrap();
        let seconds = 10;
        fixture(source.path(), (3840, 2160), "hvc1", 60, seconds, &[]);
        export_share_video(source.path(), out.path()).unwrap();
        let before = fs::metadata(source.path()).unwrap().len();
        let after = fs::metadata(out.path()).unwrap().len();
        let rate = after as f64 * 8. / seconds as f64 / 1_000_000.;
        eprintln!("{seconds}s of 4K60 noise at 1080p30: {before} → {after} bytes, {rate:.2} Mbps");
        assert!(after < before / 2);
        assert!(
            (2.5..8.).contains(&rate),
            "unexpected sustained rate {rate:.2} Mbps"
        );
    });
}
