use super::*;
use crate::platform::output::StagedOutput;
use objc2_av_foundation::{AVAsset, AVAssetReader, AVAssetReaderStatus, AVAssetReaderTrackOutput};
use objc2_core_foundation::CFMutableDictionary;
use objc2_core_media::{CMFormatDescription, CMVideoFormatDescriptionCreateForImageBuffer};
use objc2_core_video::*;
use objc2_screen_capture_kit::{SCFrameStatus, SCStreamFrameInfoStatus};
use std::{fs, time::Instant};

fn options(quality: RecordingQuality) -> RecordingOptions {
    RecordingOptions {
        display_id: 0,
        source_rect_points: Rect::new(0., 0., 1920., 1080.),
        backing_scale: 2.,
        format: RecordingFormat::Mp4,
        quality,
        fps: 60,
        use_hevc: false,
        capture_system_audio: false,
        capture_microphone: false,
        output_path: PathBuf::new(),
    }
}

#[test]
fn bounds_retina_portrait_and_small_crops() {
    for (w, h, expected) in [
        (3840., 2160., (1920, 1080)),
        (2160., 3840., (1080, 1920)),
        (3000., 2000., (1620, 1080)),
        (1000., 1000., (1000, 1000)),
        (639., 357., (638, 356)),
        (20., 2000., (18, 1920)),
    ] {
        let p = Mp4Profile::share(w, h).unwrap();
        assert_eq!((p.width, p.height), expected);
        assert_eq!(p.fps, 30);
        assert!(!p.hevc);
        assert!(p.bitrate.unwrap() <= 5_000_000);
    }
    assert!(Mp4Profile::share(f64::NAN, 64.).is_err());
    assert!(Mp4Profile::share(1., 64.).is_err());
    let mut opts = options(RecordingQuality::Share);
    opts.use_hevc = true;
    let p = Mp4Profile::for_options(&opts).unwrap();
    assert!(!p.hevc);
    assert_eq!(p.bitrate, Some(5_000_000));
    opts.quality = RecordingQuality::Original;
    let p = Mp4Profile::for_options(&opts).unwrap();
    assert_eq!((p.width, p.height, p.fps, p.hevc), (3840, 2160, 60, true));
}

struct Pixels {
    pixel: CFRetained<CVPixelBuffer>,
    description: CFRetained<CMFormatDescription>,
}

impl Pixels {
    fn new(w: usize, h: usize, paint: impl FnOnce(&mut [u8], usize), uv: [u8; 2]) -> Self {
        unsafe {
            let mut raw = std::ptr::null_mut();
            assert_eq!(
                CVPixelBufferCreate(
                    None,
                    w,
                    h,
                    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                    None,
                    NonNull::from(&mut raw)
                ),
                0
            );
            let pixel = CFRetained::from_raw(NonNull::new(raw).unwrap());
            let flags = CVPixelBufferLockFlags::empty();
            assert_eq!(CVPixelBufferLockBaseAddress(&pixel, flags), 0);
            let stride = CVPixelBufferGetBytesPerRowOfPlane(&pixel, 0);
            let y = std::slice::from_raw_parts_mut(
                CVPixelBufferGetBaseAddressOfPlane(&pixel, 0).cast(),
                stride * h,
            );
            paint(y, stride);
            let stride = CVPixelBufferGetBytesPerRowOfPlane(&pixel, 1);
            let chroma = std::slice::from_raw_parts_mut(
                CVPixelBufferGetBaseAddressOfPlane(&pixel, 1).cast::<u8>(),
                stride * h / 2,
            );
            for pair in chroma.chunks_exact_mut(2) {
                pair.copy_from_slice(&uv);
            }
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
            Self {
                pixel,
                description: CFRetained::from_raw(NonNull::new(desc.cast_mut()).unwrap()),
            }
        }
    }

    fn sample(&self, pts: CMTime, status: SCFrameStatus) -> CFRetained<CMSampleBuffer> {
        unsafe {
            let mut timing = CMSampleTimingInfo {
                duration: kCMTimeInvalid,
                presentationTimeStamp: pts,
                decodeTimeStamp: kCMTimeInvalid,
            };
            let mut raw = std::ptr::null_mut();
            assert_eq!(
                CMSampleBuffer::create_ready_with_image_buffer(
                    None,
                    &self.pixel,
                    &self.description,
                    NonNull::from(&mut timing),
                    NonNull::from(&mut raw)
                ),
                0
            );
            let sample = CFRetained::from_raw(NonNull::new(raw).unwrap());
            let array = sample.sample_attachments_array(true).unwrap();
            let dict = &*array.value_at_index(0).cast::<CFMutableDictionary>();
            let value = CFNumber::new_isize(status.0);
            CFMutableDictionary::set_value(
                Some(dict),
                std::ptr::from_ref(SCStreamFrameInfoStatus).cast(),
                std::ptr::from_ref(&*value).cast(),
            );
            sample
        }
    }
}

#[allow(deprecated)]
fn decode(
    path: &Path,
    expected_duration: f64,
    size: (usize, usize),
    mut inspect: impl FnMut(f64, f64, [u8; 3]),
) -> usize {
    unsafe {
        let asset = AVAsset::assetWithURL(&NSURL::from_file_path(path).unwrap());
        let duration = asset.duration().seconds();
        assert!(
            (duration - expected_duration).abs() <= 0.002,
            "asset duration {duration}"
        );
        let track = asset
            .tracksWithMediaType(AVMediaTypeVideo.unwrap())
            .firstObject()
            .unwrap();
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset).unwrap();
        let settings = NSDictionary::from_slices(
            &[&*NSString::from_str("PixelFormatType")],
            &[NSNumber::new_u32(kCVPixelFormatType_32BGRA).as_ref()],
        );
        let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
            &track,
            Some(&settings),
        );
        reader.addOutput(&output);
        assert!(reader.startReading());
        let mut n = 0;
        while let Some(sample) = output.copyNextSampleBuffer() {
            let pixel = sample.image_buffer().unwrap();
            assert_eq!(
                (
                    CVPixelBufferGetWidth(&pixel),
                    CVPixelBufferGetHeight(&pixel)
                ),
                size
            );
            let flags = CVPixelBufferLockFlags::ReadOnly;
            assert_eq!(CVPixelBufferLockBaseAddress(&pixel, flags), 0);
            let base = CVPixelBufferGetBaseAddress(&pixel).cast::<u8>();
            let rgb = [*base.add(2), *base.add(1), *base];
            assert_eq!(CVPixelBufferUnlockBaseAddress(&pixel, flags), 0);
            inspect(
                sample.presentation_time_stamp().seconds(),
                sample.duration().seconds(),
                rgb,
            );
            n += 1;
        }
        assert_eq!(
            reader.status(),
            AVAssetReaderStatus::Completed,
            "{:?}",
            reader.error()
        );
        assert!(n > 0);
        n
    }
}

// ScreenCaptureKit uses one host timebase for video and audio. Exercise the recording
// callback, delayed delivery across pause, stationary tail, storage recovery and Save As.
#[test]
fn paused_private_frames_and_idle_status_never_reach_the_recovered_movie() {
    let scratch = StagedOutput::new(std::env::temp_dir().join("mp4-recovery")).unwrap();
    let root = scratch.path().join("store");
    let output =
        RecordingOutput::with_recovery_directory("synthetic.mp4".into(), root.clone()).unwrap();
    let mut opts = options(RecordingQuality::Share);
    opts.capture_microphone = true;
    let profile = Mp4Profile::share(64., 64.).unwrap();
    let mut writer = Mp4WriterState::new(output.path(), &opts, &profile).unwrap();
    let mut clock = RecordingClock::new();
    let pts = |s| unsafe { CMTime::new(s, 10) };
    let white = Pixels::new(64, 64, |y, _| y.fill(235), [128, 128]);
    let red = Pixels::new(64, 64, |y, _| y.fill(63), [102, 240]);
    let blue = Pixels::new(64, 64, |y, _| y.fill(32), [240, 118]);
    let mut send = |pixels: &Pixels, t, status, clock: &RecordingClock| {
        writer
            .append(
                &pixels.sample(pts(t), status),
                SCStreamOutputType::Screen,
                clock,
            )
            .unwrap()
    };
    send(&white, 100, SCFrameStatus::Started, &clock);
    assert!(clock.toggle(pts(110)));
    send(&red, 120, SCFrameStatus::Complete, &clock);
    assert!(!clock.toggle(pts(150)));
    send(&red, 130, SCFrameStatus::Complete, &clock); // queued before resume
    send(&red, 161, SCFrameStatus::Idle, &clock);
    send(&red, 162, SCFrameStatus::Blank, &clock);
    send(&red, 163, SCFrameStatus::Suspended, &clock);
    send(&red, 164, SCFrameStatus::Stopped, &clock);
    send(&blue, 170, SCFrameStatus::Complete, &clock);
    assert!(clock.toggle(pts(197)));
    send(&red, 200, SCFrameStatus::Complete, &clock);
    let stop = clock.stop_at(pts(270));
    assert_eq!(
        writer.finish(stop).unwrap(),
        RecordingStopReason::MissingAudioSamples
    );
    // Simulate a renamed draft directory after finalization.
    fs::rename(root.join("drafts"), root.join("moved-drafts")).unwrap();
    let RecordingFile::Recovered(draft, _) = output.finish() else {
        panic!("expected recovery")
    };
    let saved = scratch.path().join("export.mp4");
    fs::write(&saved, b"previous movie").unwrap();
    draft.save_as(saved.clone()).unwrap();
    let n = decode(&saved, 5.7, (64, 64), |pts, _, rgb| {
        if pts < 0.001 {
            assert!(rgb.iter().all(|c| *c > 240), "white: {rgb:?}");
        } else {
            assert!((pts - 3.).abs() < 0.002);
            assert!(rgb[2] > 220 && rgb[0] < 30 && rgb[1] < 30, "blue: {rgb:?}");
        }
    });
    assert_eq!(n, 2);
    keep_fixture(&saved, "pause-tail.mp4");
    drop(draft);
    fs::remove_dir_all(scratch.path()).unwrap();
}

#[test]
fn pause_and_stop_cut_planar_pcm_at_sample_boundaries() {
    use objc2_core_media::{CMAudioFormatDescriptionCreate, CMBlockBuffer};
    unsafe {
        let mut asbd = std::mem::zeroed();
        let format = NonNull::from(&mut asbd);
        let mut desc = std::ptr::null();
        let make_description = |out| {
            CMAudioFormatDescriptionCreate(
                None,
                format,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                None,
                out,
            )
        };
        asbd.mSampleRate = 48_000.;
        asbd.mFormatID = u32::from_be_bytes(*b"lpcm");
        asbd.mFormatFlags = 1 | 8 | 32; // float, packed, non-interleaved
        asbd.mChannelsPerFrame = 2;
        asbd.mBytesPerPacket = 4;
        asbd.mBytesPerFrame = 4;
        asbd.mFramesPerPacket = 1;
        asbd.mBitsPerChannel = 32;
        assert_eq!(make_description(NonNull::from(&mut desc)), 0);
        let desc = CFRetained::from_raw(NonNull::new(desc.cast_mut()).unwrap());
        let count = 48_000;
        let mut data: Vec<f32> = (0..2 * count).map(|i| i as f32).collect();
        let bytes = data.len() * 4;
        let mut raw = std::ptr::null_mut();
        assert_eq!(
            CMBlockBuffer::create_with_memory_block(
                None,
                std::ptr::null_mut(),
                bytes,
                None,
                std::ptr::null(),
                0,
                bytes,
                0,
                NonNull::from(&mut raw)
            ),
            0
        );
        let block = CFRetained::from_raw(NonNull::new(raw).unwrap());
        assert_eq!(
            CMBlockBuffer::replace_data_bytes(
                NonNull::new(data.as_mut_ptr().cast()).unwrap(),
                &block,
                0,
                bytes
            ),
            0
        );
        let frame = |n| CMTime::new(n, 48_000);
        let timing = CMSampleTimingInfo {
            duration: frame(1),
            presentationTimeStamp: frame(0),
            decodeTimeStamp: kCMTimeInvalid,
        };
        let mut raw = std::ptr::null_mut();
        assert_eq!(
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(&desc),
                count,
                1,
                &timing,
                0,
                std::ptr::null(),
                NonNull::from(&mut raw)
            ),
            0
        );
        let sample = CFRetained::from_raw(NonNull::new(raw).unwrap());
        // A microphone returning after an hour must not allocate an hour of silence.
        let silence = audio::silence_before(CMTime::new(-3600, 1), &sample)
            .unwrap()
            .unwrap();
        assert_eq!(silence.num_samples(), 16_384);
        let data = silence.data_buffer().unwrap();
        assert!(data.data_length() <= 262_144);
        let mut bytes = vec![1u8; data.data_length()];
        assert_eq!(
            data.copy_data_bytes(
                0,
                bytes.len(),
                NonNull::new(bytes.as_mut_ptr().cast()).unwrap()
            ),
            0
        );
        assert!(bytes.iter().all(|&b| b == 0));
        let mut clock = RecordingClock::new();
        assert!(clock.toggle(frame(12_000)));
        assert!(!clock.toggle(frame(24_000)));
        clock.stop_at(frame(36_000));
        let mut actual = Vec::new();
        clock
            .for_each_audio_segment(&sample, |part, offset| {
                assert_eq!(part.num_samples(), 12_000);
                let start = part.presentation_time_stamp();
                let block = part.data_buffer().unwrap();
                let mut left = 0f32;
                let mut right = 0f32;
                assert_eq!(
                    block.copy_data_bytes(0, 4, NonNull::from(&mut left).cast()),
                    0
                );
                assert_eq!(
                    block.copy_data_bytes(12_000 * 4, 4, NonNull::from(&mut right).cast()),
                    0
                );
                actual.push((start.subtract(offset).seconds(), left, right));
                Ok(())
            })
            .unwrap();
        assert_eq!(actual, [(0., 0., 48_000.), (0.25, 24_000., 72_000.)]);
    }
}

#[test]
fn remux_failure_keeps_original_bytes_available_on_close() {
    let scratch = StagedOutput::new(std::env::temp_dir().join("failed-audio-mix")).unwrap();
    let output =
        RecordingOutput::with_recovery_directory("dual.mp4".into(), scratch.path().join("store"))
            .unwrap();
    let bytes = b"source bytes rejected by the audio remuxer";
    fs::write(output.path(), bytes).unwrap();
    let RecordingFile::Recovered(draft, error) = finish_mp4_output(output, true) else {
        panic!("expected retained original")
    };
    assert!(draft.needs_audio_mix && !error.is_empty());
    let path = draft.media_path().unwrap();
    drop(draft);
    assert_eq!(fs::read(path).unwrap(), bytes);
    fs::remove_dir_all(scratch.path()).unwrap();
}

#[test]
fn recovered_encoder_drains_before_replacing_the_waiting_frame() {
    let scratch = StagedOutput::new(std::env::temp_dir().join("encoder-recovery.mp4")).unwrap();
    let opts = options(RecordingQuality::Share);
    let profile = Mp4Profile::share(64., 64.).unwrap();
    let mut writer = Mp4WriterState::new(scratch.path(), &opts, &profile).unwrap();
    let pixels = Pixels::new(64, 64, |y, _| y.fill(128), [128, 128]);
    let sample = |i| pixels.sample(unsafe { CMTime::new(i, 30) }, SCFrameStatus::Complete);
    // A full encoder cannot advance the pending frame. Frame 2 supersedes 1.
    for i in 0..=2 {
        writer.queue_video(VideoFrame {
            sample: sample(i),
            pts: unsafe { CMTime::new(i, 30) },
            repeated: false,
        });
    }
    assert_eq!(writer.skipped_frames, 1);
    assert!(unsafe { writer.video_input.isReadyForMoreMediaData() });
    writer
        .append(
            &sample(3),
            SCStreamOutputType::Screen,
            &RecordingClock::new(),
        )
        .unwrap();
    assert_eq!(
        writer.finish(Duration::from_secs(1)).unwrap(),
        RecordingStopReason::SkippedVideoFrames(1)
    );
    let mut pts = Vec::new();
    assert_eq!(
        decode(scratch.path(), 1., (64, 64), |time, _, _| {
            pts.push((time * 30.).round() as i32);
        }),
        3
    );
    assert_eq!(pts, [0, 2, 3]);
}

fn keep_fixture(path: &Path, name: &str) {
    if let Some(dir) = std::env::var_os("CAPO_RECORDER_BENCH_DIR") {
        fs::copy(path, Path::new(&dir).join(name)).unwrap();
    }
}

#[test]
#[ignore = "native encoder comparison with synthetic moving frames"]
fn benchmark_recording_profiles() {
    measure_profile(options(RecordingQuality::Share), false, "share.mp4");
    measure_profile(options(RecordingQuality::Original), false, "original.mp4");
}

#[test]
#[ignore = "paced native encoder measurement, requires an idle physical Mac"]
fn paced_recording_profiles() {
    measure_profile(options(RecordingQuality::Share), true, "share-paced.mp4");
    let original = options(RecordingQuality::Original);
    measure_profile(original.clone(), true, "h264-paced.mp4");
    measure_profile(
        RecordingOptions {
            use_hevc: true,
            ..original
        },
        true,
        "hevc-paced.mp4",
    );
}

fn measure_profile(opts: RecordingOptions, paced: bool, name: &str) {
    let quality = opts.quality;
    let p = Mp4Profile::for_options(&opts).unwrap();
    // Cache eight deterministic moving, textured desktop surfaces before timing. Same
    // scene and angular motion at both sizes, sampled at each profile's frame rate.
    let surfaces: Vec<_> = (0..8)
        .map(|phase| {
            Pixels::new(
                p.width,
                p.height,
                |y, stride| {
                    for (row, scan) in y.chunks_mut(stride).enumerate() {
                        for (x, v) in scan[..p.width].iter_mut().enumerate() {
                            let x = (x * 1920 / p.width + phase * 11) % 1920;
                            let y = (row * 1080 / p.height + phase * 7) % 1080;
                            *v = if y % 48 < 4 || x % 160 < 2 {
                                55
                            } else if x < 690 && (y % 23 < 8) && (x / 7 + y / 23) % 11 < 8 {
                                65
                            } else if x < 690 {
                                224
                            } else {
                                32 + (((x / 3) ^ (y / 5)) % 176) as u8
                            };
                        }
                    }
                },
                [128, 128],
            )
        })
        .collect();
    let scratch = StagedOutput::new(std::env::temp_dir().join("bench.mp4")).unwrap();
    let mut writer = Mp4WriterState::new(scratch.path(), &opts, &p).unwrap();
    let count = p.fps * 6;
    let clock = RecordingClock::new();
    let start = Instant::now();
    let mut append_times = Vec::new();
    for i in 0..count {
        if paced {
            let due = Duration::from_secs_f64(i as f64 / p.fps as f64);
            std::thread::sleep(due.saturating_sub(start.elapsed()));
        } else {
            while !unsafe { writer.video_input.isReadyForMoreMediaData() } {
                assert!(start.elapsed() < Duration::from_secs(60));
                std::thread::sleep(Duration::from_micros(250));
            }
        }
        let surface = &surfaces[(i * 30 / p.fps % 8) as usize];
        let sample = surface.sample(
            unsafe { CMTime::new(i.into(), p.fps as i32) },
            SCFrameStatus::Complete,
        );
        let before = Instant::now();
        writer
            .append(&sample, SCStreamOutputType::Screen, &clock)
            .unwrap();
        append_times.push(before.elapsed());
    }
    let submitted = start.elapsed();
    let reason = writer.finish(Duration::from_secs(6)).unwrap();
    let elapsed = start.elapsed();
    let bytes = fs::metadata(scratch.path()).unwrap().len();
    let decoded = decode(scratch.path(), 6., (p.width, p.height), |_, _, _| {});
    if paced {
        let skipped = writer.skipped_frames;
        assert_eq!(decoded as u64 + skipped, u64::from(count));
        assert_eq!(
            reason,
            if skipped == 0 {
                RecordingStopReason::UserStopped
            } else {
                RecordingStopReason::SkippedVideoFrames(skipped)
            }
        );
        eprintln!(
            "{name} submitted {count}, decoded {decoded}, skipped {skipped}, feed {:.3}s, finish {:.3}s",
            submitted.as_secs_f64(),
            (elapsed - submitted).as_secs_f64()
        );
    } else {
        assert_eq!(decoded, count as usize);
    }
    append_times.sort();
    eprintln!(
        "{quality:?} {}x{} {}fps: {decoded} frames, {:.3}s encode+finish, {:.1} frames/s, {} us append p95, {bytes} bytes, {:.3} Mb/s",
        p.width,
        p.height,
        p.fps,
        elapsed.as_secs_f64(),
        decoded as f64 / elapsed.as_secs_f64(),
        append_times[append_times.len() * 95 / 100].as_micros(),
        bytes as f64 * 8. / 6e6
    );
    keep_fixture(scratch.path(), name);
}
