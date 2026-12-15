//! One-shot recognition. No image filenames, pixels or text on the command line or disk.
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const FLAG: &str = "--mistkit-recognize";
pub fn requested() -> bool {
    std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(FLAG))
}
pub fn read_bounded(input: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Recognition payload too large",
        ));
    }
    Ok(bytes)
}

pub enum Input {
    Attachment(std::fs::File),
    Pixels(Box<dyn AsRef<[u8]> + Send>),
}

struct Reap(Child);
impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Spawn only after the caller has acquired its serial OCR slot. Drain stdout concurrently
/// so cancellation and the deadline work even when the worker is blocked in Vision or I/O.
pub fn run(
    mut command: Command,
    input: Input,
    limit: u64,
    cancelled: impl Fn() -> bool,
) -> io::Result<Vec<u8>> {
    let check = || {
        if cancelled() {
            Err(io::Error::new(io::ErrorKind::Interrupted, "OCR cancelled"))
        } else {
            Ok(())
        }
    };
    check()?;
    let (stdin, write) = match input {
        Input::Attachment(file) => (Stdio::from(file), None),
        Input::Pixels(data) => (Stdio::piped(), Some(data)),
    };
    let mut worker = Reap(command.stdin(stdin).stdout(Stdio::piped()).spawn()?);
    let stdin = worker.0.stdin.take();
    let stdout = worker.0.stdout.take().expect("piped stdout");
    let io = std::thread::Builder::new()
        .name("ocr-pipe".into())
        .spawn(move || {
            if let (Some(mut stream), Some(data)) = (stdin, write) {
                stream.write_all(data.as_ref().as_ref())?;
            }
            read_bounded(stdout, limit)
        })?;
    let deadline = Instant::now() + Duration::from_secs(240);
    let status = loop {
        if let Err(e) = check() {
            break Err(e);
        }
        match worker.0.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(status)) => {
                break Err(io::Error::other(format!(
                    "Recognition process exited with {status}"
                )));
            }
            Err(err) => break Err(err),
            Ok(None) if Instant::now() >= deadline => {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Recognition timed out",
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    drop(worker);
    let reply = io
        .join()
        .map_err(|_| io::Error::other("Recognition pipe closed"))?;
    status?;
    reply
}
/// Load Vision only in the one-shot worker. Linking the framework in a common
/// dependency would also load it into the long-lived menu bar process.
#[cfg(feature = "vision")]
mod vision {
    use objc2::{
        msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject},
    };
    use objc2_core_foundation::CGRect;
    use objc2_core_graphics::CGImage;
    use objc2_foundation::{NSArray, NSDictionary, NSError, NSRange, NSString};
    use std::sync::OnceLock;

    /// Created exclusively from a VNRecognizedTextObservation and its top candidate.
    pub struct RecognizedLine {
        observation: Retained<AnyObject>,
        candidate: Retained<AnyObject>,
        pub text: String,
    }

    impl RecognizedLine {
        pub fn confidence(&self) -> f32 {
            // SAFETY: VNRecognizedText.confidence returns VNConfidence (float).
            unsafe { msg_send![&*self.candidate, confidence] }
        }

        pub fn bounds(&self) -> CGRect {
            // SAFETY: VNDetectedObjectObservation.boundingBox returns a CGRect.
            unsafe { msg_send![&*self.observation, boundingBox] }
        }

        /// Vision uses UTF-16 ranges and may have no rectangle for whitespace.
        pub fn bounds_for_range(&self, range: NSRange) -> Option<CGRect> {
            // SAFETY: VNRecognizedText returns a nullable VNRectangleObservation
            // and accepts a null error output pointer.
            unsafe {
                let rect: Option<Retained<AnyObject>> = msg_send![
                    &*self.candidate, boundingBoxForRange: range,
                    error: std::ptr::null_mut::<*mut NSError>()
                ];
                Some(msg_send![&*rect?, boundingBox])
            }
        }
    }

    pub fn recognize(image: &CGImage) -> Result<Vec<RecognizedLine>, String> {
        static LOADED: OnceLock<bool> = OnceLock::new();
        if !LOADED.get_or_init(|| {
            // SAFETY: fixed system path. Keep the handle for the worker's lifetime
            // because the runtime retains classes and autoreleased objects.
            !unsafe {
                libc::dlopen(
                    c"/System/Library/Frameworks/Vision.framework/Vision".as_ptr(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                )
            }
            .is_null()
        }) {
            return Err("Unable to load Vision.framework".into());
        }
        let request_class =
            AnyClass::get(c"VNRecognizeTextRequest").ok_or("Missing VNRecognizeTextRequest")?;
        let handler_class =
            AnyClass::get(c"VNImageRequestHandler").ok_or("Missing VNImageRequestHandler")?;
        let languages =
            NSArray::from_retained_slice(&["zh-Hans", "zh-Hant", "en-US"].map(NSString::from_str));
        let options = NSDictionary::<NSString, AnyObject>::new();

        // SAFETY: the selectors and argument types below follow VNRequest,
        // VNRecognizeTextRequest and VNImageRequestHandler on macOS 13+.
        // Both the request and image outlive the synchronous performRequests: call.
        unsafe {
            let request: Retained<AnyObject> = msg_send![request_class, new];
            // VNRecognizeTextRequestRevision3 (NSUInteger, macOS 13+), Accurate (NSInteger).
            // Keep automaticallyDetectsLanguage off: enabling it forces multi-language ANE
            // recompilation on every disposable worker launch (>100s stalls).
            let _: () = msg_send![&*request, setRevision: 3usize];
            let _: () = msg_send![&*request, setRecognitionLevel: 0isize];
            let _: () = msg_send![&*request, setUsesLanguageCorrection: true];
            let _: () = msg_send![&*request, setRecognitionLanguages: &*languages];
            let _: () = msg_send![&*request, setAutomaticallyDetectsLanguage: false];
            let handler: objc2::rc::Allocated<AnyObject> = msg_send![handler_class, alloc];
            let handler: Retained<AnyObject> =
                msg_send![handler, initWithCGImage: image, options: &*options];
            let requests = NSArray::from_slice(&[&*request]);
            let status: Result<(), Retained<NSError>> =
                msg_send![&*handler, performRequests: &*requests, error: _];
            status.map_err(|e| e.localizedDescription().to_string())?;
            let results: Option<Retained<NSArray<AnyObject>>> = msg_send![&*request, results];
            let mut lines = Vec::new();
            if let Some(results) = results {
                for observation in results.iter() {
                    let candidates: Retained<NSArray<AnyObject>> =
                        msg_send![&*observation, topCandidates: 1usize];
                    if let Some(candidate) = candidates.firstObject() {
                        let value: Retained<NSString> = msg_send![&*candidate, string];
                        let text = value.to_string();
                        if !text.trim().is_empty() {
                            lines.push(RecognizedLine {
                                observation,
                                candidate,
                                text,
                            });
                        }
                    }
                }
            }
            Ok(lines)
        }
    }
}

#[cfg(feature = "vision")]
pub use vision::{RecognizedLine, recognize};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_output_and_reaps_cancelled_worker() {
        assert_eq!(read_bounded(&b"abc"[..], 3).unwrap(), b"abc");
        assert!(read_bounded(&b"abc"[..], 2).is_err());
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("10");
        let calls = std::cell::Cell::new(0);
        let result = run(cmd, Input::Pixels(Box::new(Vec::<u8>::new())), 8, || {
            calls.set(calls.get() + 1);
            calls.get() > 1
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}
