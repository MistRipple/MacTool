//! Check a proposed recording on the actual machine before starting ScreenCaptureKit.
//! The short-lived probe is released before the writer acquires the encoder.
use super::{Mp4Profile, current_lang};
use objc2_core_foundation::CFNumber;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

type Session = *mut c_void;

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTCompressionSessionCreate(
        allocator: *const c_void,
        width: i32,
        height: i32,
        codec: u32,
        specification: *const c_void,
        attributes: *const c_void,
        data_allocator: *const c_void,
        callback: *const c_void,
        context: *mut c_void,
        out: *mut Session,
    ) -> i32;
    fn VTCompressionSessionPrepareToEncodeFrames(session: Session) -> i32;
    fn VTCompressionSessionInvalidate(session: Session);
    fn VTSessionSetProperty(session: Session, key: *const c_void, value: *const c_void) -> i32;
    static kVTCompressionPropertyKey_ExpectedFrameRate: *const c_void;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: *const c_void);
}

struct Probe(Session);
impl Drop for Probe {
    fn drop(&mut self) {
        // The create call below transferred ownership of this session.
        unsafe {
            VTCompressionSessionInvalidate(self.0);
            CFRelease(self.0);
        }
    }
}

pub(super) fn probe(p: &Mp4Profile) -> Result<(), i32> {
    let codec = u32::from_be_bytes(if p.hevc { *b"hvc1" } else { *b"avc1" });
    let mut raw = null_mut();
    let rate = CFNumber::new_i32(p.fps as i32);
    // No output callback or pixel buffers are needed to prepare an encoder.
    unsafe {
        let status = VTCompressionSessionCreate(
            null(),
            p.width as i32,
            p.height as i32,
            codec,
            null(),
            null(),
            null(),
            null(),
            null_mut(),
            &mut raw,
        );
        if status != 0 || raw.is_null() {
            return Err(status);
        }
        let session = Probe(raw);
        let status = VTSessionSetProperty(
            session.0,
            kVTCompressionPropertyKey_ExpectedFrameRate,
            (&*rate as *const CFNumber).cast(),
        );
        if status != 0 {
            return Err(status);
        }
        let status = VTCompressionSessionPrepareToEncodeFrames(session.0);
        if status == 0 { Ok(()) } else { Err(status) }
    }
}

pub(super) fn validate(
    p: &Mp4Profile,
    writer_accepts: bool,
    test: impl FnOnce(&Mp4Profile) -> Result<(), i32>,
) -> Result<(), String> {
    let failure = if writer_accepts {
        match test(p) {
            Ok(()) => return Ok(()),
            Err(code) => format!("VideoToolbox {code}"),
        }
    } else {
        "AVAssetWriter".into()
    };
    let codec = if p.hevc { "HEVC" } else { "H.264" };
    let advice=current_lang().pick(
        "无法启动所选编码器。请缩小选区、降低帧率，或选择分享画质（H.264，最高 1080p30）。",
        "Encoder unavailable. Reduce the selection or frame rate, or select Share (H.264, up to 1080p30).");
    Err(format!(
        "{codec} {}×{} @ {} fps ({failure})\n{advice}",
        p.width, p.height, p.fps
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejection_stops_capture_before_any_stream_starts() {
        let p = Mp4Profile::share(1920., 1080.).unwrap();
        assert!(validate(&p, false, |_| panic!("invalid writer")).is_err());
        assert!(
            validate(&p, true, |_| Err(-12908))
                .unwrap_err()
                .contains("-12908")
        );
        validate(&p, true, |v| {
            assert_eq!((v.width, v.height, v.fps), (1920, 1080, 30));
            Ok(())
        })
        .unwrap();
    }
}
