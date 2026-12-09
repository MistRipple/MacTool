//! Local, offline macOS Vision OCR using `VNRecognizeTextRequest` (Apple Neural Engine).
//! Supports Simplified/Traditional Chinese, English, and Japanese automatically with zero bundled models.

use std::sync::mpsc;

use objc2::AnyThread;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

#[derive(Debug, Clone)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
}

#[derive(Debug, Clone)]
pub struct OcrResult {
    pub full_text: String,
    pub lines: Vec<OcrLine>,
}

/// Runs accurate Vision text recognition synchronously on the calling thread (call from a background thread).
pub fn recognize_text_sync(image: &CGImage) -> Result<OcrResult, String> {
    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    request.setUsesLanguageCorrection(true);

    // Prefer zh-Hans, zh-Hant, en-US, ja-JP; also enable automatic detection on macOS 13+ when supported.
    let lang_zh_hans = NSString::from_str("zh-Hans");
    let lang_zh_hant = NSString::from_str("zh-Hant");
    let lang_en = NSString::from_str("en-US");
    let lang_ja = NSString::from_str("ja-JP");
    let langs = NSArray::from_retained_slice(&[lang_zh_hans, lang_zh_hant, lang_en, lang_ja]);
    request.setRecognitionLanguages(&langs);

    let sel_auto = objc2::sel!(setAutomaticallyDetectsLanguage:);
    let responds_auto: bool = unsafe { objc2::msg_send![&*request, respondsToSelector: sel_auto] };
    if responds_auto {
        unsafe {
            let _: () = objc2::msg_send![&*request, setAutomaticallyDetectsLanguage: true];
        }
    }

    let empty_opts: objc2::rc::Retained<NSDictionary<objc2_vision::VNImageOption, objc2::runtime::AnyObject>> =
        NSDictionary::new();
    let handler = unsafe {
        VNImageRequestHandler::initWithCGImage_options(
            VNImageRequestHandler::alloc(),
            image,
            &empty_opts,
        )
    };

    let base_req: &VNRequest = &request;
    let requests = NSArray::from_slice(&[base_req]);
    handler
        .performRequests_error(&requests)
        .map_err(|e| format!("Vision OCR 执行失败: {}", e.localizedDescription()))?;

    let mut lines = Vec::new();
    if let Some(results) = request.results() {
        for obs in results.iter() {
            let candidates = obs.topCandidates(1);
            if let Some(best) = candidates.firstObject() {
                let text = best.string().to_string();
                let confidence = best.confidence();
                if !text.trim().is_empty() {
                    lines.push(OcrLine { text, confidence });
                }
            }
        }
    }

    let full_text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    Ok(OcrResult { full_text, lines })
}

/// Runs OCR on a background thread and invokes `on_complete` via an `mpsc::Receiver` polling or callback.
/// Uses `CFRetained<CGImage>` safely across threads (CGImage is immutable & thread-safe).
pub struct SendCGImage(pub objc2_core_foundation::CFRetained<CGImage>);
// CGImage is immutable. The owned retain follows the image to its worker thread.
unsafe impl Send for SendCGImage {}

pub fn recognize_text_async(
    image: objc2_core_foundation::CFRetained<CGImage>,
) -> mpsc::Receiver<Result<OcrResult, String>> {
    let (tx, rx) = mpsc::channel();
    let wrapped = SendCGImage(image);
    std::thread::spawn(move || {
        let img = wrapped;
        let res = objc2::rc::autoreleasepool(|_| recognize_text_sync(&img.0));
        let _ = tx.send(res);
    });
    rx
}
