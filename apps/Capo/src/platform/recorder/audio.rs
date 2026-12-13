use super::*;
use objc2_core_media::CMBlockBuffer;

impl RecordingClock {
    /// SCK delivers linear PCM. Pass through entire active packets and cut boundary packets
    /// on sample boundaries. A packet may cover both sides of a very short pause.
    pub(super) fn for_each_audio_segment(
        &self,
        sample: &CMSampleBuffer,
        mut emit: impl FnMut(&CMSampleBuffer, CMTime) -> Result<(), String>,
    ) -> Result<(), String> {
        unsafe {
            let pts = sample.presentation_time_stamp();
            let duration = sample.duration();
            let count = sample.num_samples();
            if count <= 0 || !duration.seconds().is_finite() || duration.value <= 0 {
                return Ok(());
            }
            let end = pts.add(duration);
            let last = self.paused_at.filter(|t| t.compare(end) < 0).unwrap_or(end);
            if last.compare(pts) <= 0 {
                return Ok(());
            }
            let mut segment = |start: CMTime, stop: CMTime, offset| {
                if start.compare(stop) >= 0 {
                    return Ok(());
                }
                if start.compare(pts) == 0 && stop.compare(end) == 0 {
                    return emit(sample, offset);
                }
                let index = |time: CMTime, ceil: bool| {
                    let delta = time.subtract(pts);
                    let a =
                        i128::from(delta.value) * i128::from(duration.timescale) * count as i128;
                    let b = i128::from(duration.value) * i128::from(delta.timescale);
                    (a / b + i128::from(ceil && a % b != 0)).clamp(0, count as i128) as isize
                };
                let first = index(start, true);
                let n = index(stop, false) - first;
                if n > 0 {
                    emit(&*pcm_slice(sample, first, n)?, offset)?;
                }
                Ok(())
            };
            let index = self.pauses.partition_point(|p| p.end.compare(pts) <= 0);
            let mut offset = self.pauses[..index].last().map_or(kCMTimeZero, |p| p.total);
            let mut start = pts;
            for pause in &self.pauses[index..] {
                if pause.start.compare(last) >= 0 {
                    break;
                }
                segment(start, pause.start, offset)?;
                start = pause.end;
                offset = pause.total;
            }
            segment(start, last, offset)
        }
    }
}

/// CMSampleBufferCopySampleBufferForRange only supports interleaved audio. Slice the
/// actual AudioBufferList so microphone and system streams can also be planar float PCM.
fn pcm_slice(
    sample: &CMSampleBuffer,
    first: isize,
    count: isize,
) -> Result<CFRetained<CMSampleBuffer>, String> {
    let check = |code| {
        if code == 0 {
            Ok(())
        } else {
            Err(format!("裁剪音频样本失败: {code}"))
        }
    };
    unsafe {
        let mut bytes = 0;
        check(sample.audio_buffer_list_with_retained_block_buffer(
            &mut bytes,
            std::ptr::null_mut(),
            0,
            None,
            None,
            0,
            std::ptr::null_mut(),
        ))?;
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        let mut block = std::ptr::null_mut::<CMBlockBuffer>();
        check(sample.audio_buffer_list_with_retained_block_buffer(
            std::ptr::null_mut(),
            list,
            bytes,
            None,
            None,
            0,
            &mut block,
        ))?;
        let _backing = CFRetained::from_raw(NonNull::new(block).ok_or("缺少音频数据")?);
        let buffers = std::slice::from_raw_parts_mut(
            (*list).mBuffers.as_mut_ptr(),
            (*list).mNumberBuffers as usize,
        );
        let source_count = sample.num_samples() as usize;
        let mut size = 0;
        for b in buffers.iter_mut() {
            // The format has fixed bytes per PCM frame in each plane.
            if b.mData.is_null() || !(b.mDataByteSize as usize).is_multiple_of(source_count) {
                return Err("无效的 PCM 数据长度".into());
            }
            size = b.mDataByteSize as usize / source_count;
            b.mData = b.mData.byte_add(first as usize * size);
            b.mDataByteSize = (count as usize * size) as u32;
        }
        let mut timing = std::mem::MaybeUninit::uninit();
        check(sample.sample_timing_info(first, NonNull::new_unchecked(timing.as_mut_ptr())))?;
        let desc = sample.format_description().ok_or("缺少音频格式")?;
        let mut raw = std::ptr::null_mut();
        let (sizes, psize) = if buffers.len() == 1 {
            (1, &size as *const _)
        } else {
            (0, std::ptr::null())
        };
        check(CMSampleBuffer::create(
            None,
            None,
            false,
            None,
            std::ptr::null_mut(),
            Some(&desc),
            count,
            1,
            timing.as_ptr(),
            sizes,
            psize,
            NonNull::from(&mut raw),
        ))?;
        let part = CFRetained::from_raw(NonNull::new(raw).ok_or("缺少裁剪音频")?);
        check(part.set_data_buffer_from_audio_buffer_list(
            None,
            None,
            0,
            NonNull::new_unchecked(list),
        ))?;
        check(part.set_data_ready())?;
        Ok(part)
    }
}

/// A hardware AAC input encodes successive PCM buffers contiguously even when their PTS
/// jump. Insert at most 16K frames (and 256 KiB) per call. Leading/trailing silence
/// stays represented by the MP4 track's native time range.
pub(super) fn silence_before(
    cursor: CMTime,
    next: &CMSampleBuffer,
) -> Result<Option<CFRetained<CMSampleBuffer>>, String> {
    use objc2_core_media::CMAudioFormatDescriptionGetStreamBasicDescription;
    unsafe {
        let pts = next.presentation_time_stamp();
        if pts.compare(cursor) <= 0 {
            return Ok(None);
        }
        let desc = next.format_description().ok_or("缺少音频格式")?;
        let format = CMAudioFormatDescriptionGetStreamBasicDescription(&desc)
            .as_ref()
            .ok_or("缺少 PCM 格式")?;
        let gap_frames = (pts.subtract(cursor).seconds() * format.mSampleRate).round() as usize;
        if gap_frames == 0 {
            return Ok(None);
        }
        let planar = format.mFormatFlags & (1 << 5) != 0;
        let planes = if planar {
            format.mChannelsPerFrame as usize
        } else {
            1
        };
        let stride = format.mBytesPerFrame as usize;
        let frame_bytes = stride
            .checked_mul(planes)
            .filter(|n| (1..=262144).contains(n))
            .ok_or("无效的 PCM 帧大小")?;
        let count = gap_frames.min(16_384).min(262_144 / frame_bytes);
        let bytes = count * frame_bytes;
        let mut block = std::ptr::null_mut();
        let check = |code| {
            if code == 0 {
                Ok(())
            } else {
                Err(format!("补齐音频时间轴失败: {code}"))
            }
        };
        check(CMBlockBuffer::create_with_memory_block(
            None,
            std::ptr::null_mut(),
            bytes,
            None,
            std::ptr::null(),
            0,
            bytes,
            0,
            NonNull::from(&mut block),
        ))?;
        let block = CFRetained::from_raw(NonNull::new(block).ok_or("缺少音频缓冲区")?);
        let silence = if format.mBitsPerChannel == 8 && format.mFormatFlags & 4 == 0 {
            0x80u8 as i8
        } else {
            0
        };
        check(CMBlockBuffer::fill_data_bytes(silence, &block, 0, bytes))?;
        let mut timing = std::mem::MaybeUninit::uninit();
        check(next.sample_timing_info(0, NonNull::new_unchecked(timing.as_mut_ptr())))?;
        let mut timing = timing.assume_init();
        timing.presentationTimeStamp = cursor;
        timing.decodeTimeStamp = kCMTimeInvalid;
        let (sizes, psize) = if planar {
            (0, std::ptr::null())
        } else {
            (1, &stride as *const _)
        };
        let mut raw = std::ptr::null_mut();
        check(CMSampleBuffer::create_ready(
            None,
            Some(&block),
            Some(&desc),
            count as isize,
            1,
            &timing,
            sizes,
            psize,
            NonNull::from(&mut raw),
        ))?;
        Ok(Some(CFRetained::from_raw(
            NonNull::new(raw).ok_or("缺少静音样本")?,
        )))
    }
}
