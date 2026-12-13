//! Offline macOS Vision OCR and text selection for screenshots.

use std::sync::{Arc, Mutex, mpsc};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, msg_send};
use objc2_core_foundation::CGRect;
use objc2_core_graphics::CGImage;
use objc2_core_text::CTLine;
use objc2_foundation::{NSArray, NSAttributedString, NSDictionary, NSError, NSRange, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRectangleObservation, VNRequest,
    VNRequestTextRecognitionLevel,
};

use crate::core::geometry::{Point, Rect};

#[derive(Debug, Clone)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
    /// Normalized top-left origin (`0..1, 0..1`) bounding box of the whole line.
    pub norm_rect: Rect,
    /// Normalized top-left origin bounding box for each Unicode scalar (`char`) in `text`.
    pub char_norm_rects: Vec<Rect>,
}

impl OcrLine {
    pub fn local_rect(&self, sel: Rect) -> Rect {
        norm_to_local(self.norm_rect, sel)
    }

    pub fn char_local_rect(&self, char_idx: usize, sel: Rect) -> Rect {
        if let Some(&r) = self.char_norm_rects.get(char_idx) {
            norm_to_local(r, sel)
        } else {
            self.local_rect(sel)
        }
    }
}

#[derive(Debug, Clone)]
pub struct OcrResult {
    pub full_text: String,
    pub lines: Vec<OcrLine>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OcrSelection {
    pub text: String,
    pub highlight_rects: Vec<Rect>,
}

impl OcrSelection {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

fn norm_to_local(n: Rect, sel: Rect) -> Rect {
    Rect::new(
        sel.x + n.x * sel.width,
        sel.y + n.y * sel.height,
        (n.width * sel.width).max(2.0),
        (n.height * sel.height).max(4.0),
    )
}

fn vision_cgrect_to_norm_top_left(r: CGRect) -> Rect {
    let x = r.origin.x.clamp(0.0, 1.0);
    let w = r.size.width.clamp(0.0, 1.0 - x);
    let h = r.size.height.clamp(0.0, 1.0);
    let y = (1.0 - r.origin.y - h).clamp(0.0, 1.0 - h);
    Rect::new(x, y, w, h)
}

/// One NSString composed sequence, in logical order. Every scalar in the sequence
/// gets the same final rectangle so a combining mark or ZWJ sequence stays together.
struct Cluster {
    scalars: usize,
    advance: f64,
    rect: Option<Rect>,
}

fn fit_clusters(clusters: &mut [Cluster], rect: Rect) {
    let total: f64 = clusters.iter().map(|c| c.advance).sum();
    let mut advance = 0.0;
    for c in clusters {
        let start = rect.x + rect.width * (advance / total);
        advance += c.advance;
        let end = rect.x + rect.width * (advance / total);
        c.rect = Some(Rect::new(start, rect.y, end - start, rect.height));
    }
}

fn character_rects(
    text: &str,
    line: Rect,
    mut vision_box: impl FnMut(NSRange) -> Option<Rect>,
) -> Vec<Rect> {
    let string = NSString::from_str(text);
    let attributed = NSAttributedString::from_nsstring(&string);
    // Core Text supplies font fallback, kerning and caret offsets in NSString's UTF-16 units.
    let shaped = unsafe { CTLine::with_attributed_string((*attributed).as_ref()) };
    let mut clusters: Vec<Cluster> = Vec::new();
    let mut utf16 = 0;
    let mut cluster_end = 0;
    let mut x = 0.0;
    for ch in text.chars() {
        if utf16 == cluster_end {
            let range = string.rangeOfComposedCharacterSequenceAtIndex(utf16);
            cluster_end += range.length;
            let end = unsafe {
                shaped.offset_for_string_index(cluster_end as isize, std::ptr::null_mut())
            };
            clusters.push(Cluster {
                scalars: 0,
                advance: (end - x).abs().max(0.01),
                rect: if ch.is_whitespace() {
                    None
                } else {
                    vision_box(range)
                },
            });
            x = end;
        }
        clusters.last_mut().unwrap().scalars += 1;
        utf16 += ch.len_utf16();
    }

    // Accurate recognition returns either distinct character boxes or the same
    // word box for several ranges. Resolve the space *between words* first, so
    // it does not take the width of a narrow first or last letter in that word.
    let total: f64 = clusters.iter().map(|c| c.advance).sum();
    let mut groups: Vec<_> = clusters
        .chunk_by_mut(|a, b| a.rect == b.rect)
        .map(|group| (group[0].rect, group))
        .collect();
    for i in 0..groups.len() {
        let (before, rest) = groups.split_at_mut(i);
        let ((rect, missing), after) = rest.split_first_mut().unwrap();
        if rect.is_some() {
            continue;
        }
        let prev = before.last_mut().and_then(|(r, _)| r.as_mut());
        let next = after.first_mut().and_then(|(r, _)| r.as_mut());
        let left = prev.as_ref().map_or(line.x, |r| r.max_x());
        let right = next.as_ref().map_or(line.max_x(), |r| r.x);
        // Vision sometimes extends both neighbors to the middle of a whitespace
        // run. Reserve its shaped width while retaining at least half of each box.
        let center = (left + right) * 0.5;
        let width = line.width * missing.iter().map(|c| c.advance).sum::<f64>() / total;
        let left = left
            .min(center - width * 0.5)
            .max(prev.as_ref().map_or(line.x, |r| r.mid_x()));
        let right = right
            .max(center + width * 0.5)
            .min(next.as_ref().map_or(line.max_x(), |r| r.mid_x()));
        if let Some(r) = prev {
            r.width = r.width.min((left - r.x).max(0.0));
        }
        if let Some(r) = next {
            let end = r.max_x();
            r.x = r.x.max(right);
            r.width = end - r.x;
        }
        *rect = Some(Rect::new(
            left,
            line.y,
            (right - left).max(0.0),
            line.height,
        ));
    }
    for (rect, group) in groups {
        fit_clusters(group, rect.unwrap());
    }
    clusters
        .into_iter()
        .flat_map(|c| std::iter::repeat_n(c.rect.unwrap(), c.scalars))
        .collect()
}

/// Shared hit-testing padding (logical points) used consistently by hover cursor, marquee-box
/// preview, and drag-selection anchor lookup so visual feedback always matches selection mode.
const OCR_HIT_PAD: f64 = 6.0;

/// Runs accurate Vision text recognition synchronously on the calling thread (call from a background thread).
pub fn recognize_text_sync(image: &CGImage) -> Result<OcrResult, String> {
    recognize(image, None)
}

enum RecognitionError {
    Cancelled,
    Vision(Retained<NSError>),
}

impl std::fmt::Display for RecognitionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("OCR 已取消"),
            Self::Vision(error) => {
                write!(f, "Vision OCR 执行失败: {}", error.localizedDescription())
            }
        }
    }
}

fn is_reader_failure(domain: &str, code: isize) -> bool {
    domain == "TextRecognition.CRImageReaderError" && code == 1
}

fn recognize(image: &CGImage, task: Option<&Mutex<TaskState>>) -> Result<OcrResult, String> {
    match recognize_native(image, task) {
        Err(RecognitionError::Vision(error))
            if is_reader_failure(&error.domain().to_string(), error.code()) =>
        {
            let cancelled =
                || task.is_some_and(|t| matches!(*t.lock().unwrap(), TaskState::Cancelled));
            if cancelled() {
                return Err(RecognitionError::Cancelled.to_string());
            }
            crate::platform::ocr_worker::recover(image, cancelled).map_err(|second| {
                if cancelled() {
                    RecognitionError::Cancelled.to_string()
                } else {
                    format!(
                        "{}。独立进程恢复失败: {second}",
                        RecognitionError::Vision(error)
                    )
                }
            })
        }
        other => other.map_err(|e| e.to_string()),
    }
}

/// Called only in the isolated recovery process, which performs a single request.
pub(super) fn recognize_in_worker(image: &CGImage) -> Result<OcrResult, String> {
    recognize_native(image, None).map_err(|e| e.to_string())
}

fn recognize_native(
    image: &CGImage,
    task: Option<&Mutex<TaskState>>,
) -> Result<OcrResult, RecognitionError> {
    let request = VNRecognizeTextRequest::new();
    // Accurate revision 2 supports Simplified/Traditional Chinese and English on our
    // deployment target. Prefer it for interactive latency while this OS offers it,
    // and let Vision choose the compute device in both processes.
    #[allow(deprecated)]
    let preferred_revision = objc2_vision::VNRecognizeTextRequestRevision2;
    let supported: Retained<objc2_foundation::NSIndexSet> =
        unsafe { msg_send![objc2::class!(VNRecognizeTextRequest), supportedRevisions] };
    if supported.containsIndex(preferred_revision) {
        unsafe { request.setRevision(preferred_revision) };
    }
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    request.setUsesLanguageCorrection(true);

    // Explicit Simplified/Traditional Chinese + English covers CJK, Latin, numbers, and code
    // accurately. Keep `automaticallyDetectsLanguage = false` because Vision's auto-language pass
    // can add 30-90s latency on macOS 26/27.
    let lang_zh_hans = NSString::from_str("zh-Hans");
    let lang_zh_hant = NSString::from_str("zh-Hant");
    let lang_en = NSString::from_str("en-US");
    let langs = NSArray::from_retained_slice(&[lang_zh_hans, lang_zh_hant, lang_en]);
    request.setRecognitionLanguages(&langs);

    let sel_auto = objc2::sel!(setAutomaticallyDetectsLanguage:);
    let responds_auto: bool = unsafe { msg_send![&*request, respondsToSelector: sel_auto] };
    if responds_auto {
        unsafe {
            let _: () = msg_send![&*request, setAutomaticallyDetectsLanguage: false];
        }
    }

    let empty_opts: Retained<NSDictionary<objc2_vision::VNImageOption, AnyObject>> =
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
    if let Some(task) = task {
        let mut state = task.lock().unwrap();
        if matches!(*state, TaskState::Cancelled) {
            return Err(RecognitionError::Cancelled);
        }
        *state = TaskState::Running(CancelRequest(request.clone()));
    }
    let performed = handler.performRequests_error(&requests);
    if let Some(task) = task {
        let mut state = task.lock().unwrap();
        if matches!(*state, TaskState::Cancelled) {
            return Err(RecognitionError::Cancelled);
        }
        *state = TaskState::Finished;
    }
    performed.map_err(RecognitionError::Vision)?;

    let mut lines = Vec::new();
    if let Some(results) = request.results() {
        for obs in results.iter() {
            let candidates = obs.topCandidates(1);
            if let Some(best) = candidates.firstObject() {
                let text = best.string().to_string();
                let confidence = best.confidence();
                if text.trim().is_empty() {
                    continue;
                }
                let raw_box: CGRect = unsafe { msg_send![&*obs, boundingBox] };
                let line_rect = vision_cgrect_to_norm_top_left(raw_box);
                let char_norm_rects = character_rects(&text, line_rect, |range| {
                    // Vision may return nil for a valid range with no box (e.g. whitespace).
                    let rect: Option<Retained<VNRectangleObservation>> = unsafe {
                        msg_send![&*best, boundingBoxForRange: range, error: std::ptr::null_mut::<*mut NSError>()]
                    };
                    let cb: CGRect = unsafe { msg_send![&*rect?, boundingBox] };
                    (cb.size.width > 0.0 && cb.size.height > 0.0)
                        .then(|| vision_cgrect_to_norm_top_left(cb))
                });

                lines.push(OcrLine {
                    text,
                    confidence,
                    norm_rect: line_rect,
                    char_norm_rects,
                });
            }
        }
    }

    sort_lines_reading_order(&mut lines);

    let full_text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    Ok(OcrResult { full_text, lines })
}

fn sort_lines_reading_order(lines: &mut [OcrLine]) {
    // Vertical overlap is not transitive. Establish rows before sorting their fragments.
    lines.sort_by(|a, b| {
        a.norm_rect
            .y
            .total_cmp(&b.norm_rect.y)
            .then_with(|| a.norm_rect.x.total_cmp(&b.norm_rect.x))
    });
    let mut start = 0;
    while start < lines.len() {
        let mut top = lines[start].norm_rect.y;
        let mut bottom = lines[start].norm_rect.max_y();
        let mut end = start + 1;
        while end < lines.len() {
            let r = lines[end].norm_rect;
            let overlap = bottom.min(r.max_y()) - r.y;
            if overlap <= (bottom - top).min(r.height) * 0.45 {
                break;
            }
            top = r.y;
            bottom = bottom.min(r.max_y());
            end += 1;
        }
        lines[start..end].sort_by(|a, b| a.norm_rect.x.total_cmp(&b.norm_rect.x));
        start = end;
    }
}

/// Returns `true` when `pt` hovers over any recognized OCR text line inside `sel`.
pub fn point_hits_ocr_text(lines: &[OcrLine], sel: Rect, pt: Point) -> bool {
    nearest_line(lines, sel, pt, OCR_HIT_PAD).is_some()
}

/// Selects an entire OCR line at `pt` (single click on text).
pub fn select_ocr_line_at(lines: &[OcrLine], sel: Rect, pt: Point) -> Option<OcrSelection> {
    let line = &lines[nearest_line(lines, sel, pt, OCR_HIT_PAD)?];
    Some(OcrSelection {
        text: line.text.clone(),
        highlight_rects: vec![line.local_rect(sel)],
    })
}

/// Selects all recognized text lines inside `sel` (`⌘A`).
pub fn select_all_ocr(lines: &[OcrLine], sel: Rect) -> OcrSelection {
    let text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let highlight_rects = lines.iter().map(|l| l.local_rect(sel)).collect();
    OcrSelection {
        text,
        highlight_rects,
    }
}

/// Selects characters across OCR lines by dragging from `start` to `end` inside `sel`:
/// - When `start` begins on/near a text line, performs Apple Live-Text-style reading-order
///   character selection from anchor char to active char (across single or multiple lines).
/// - When `start` begins in empty margin/whitespace, selects all characters intersecting the
///   dragged rectangle box.
pub fn select_ocr_by_drag(lines: &[OcrLine], sel: Rect, start: Point, end: Point) -> OcrSelection {
    if lines.is_empty() {
        return OcrSelection::default();
    }

    if let Some(anchor) = nearest_char(lines, sel, start, OCR_HIT_PAD) {
        let active = nearest_char(lines, sel, end, f64::INFINITY).unwrap_or(anchor);
        let (first, last) = if anchor <= active {
            (anchor, active)
        } else {
            (active, anchor)
        };
        return build_range_selection(lines, sel, first, last);
    }

    // Fallback: marquee box selection from whitespace
    let box_rect = Rect::from_points(start, end);
    let mut text_parts: Vec<String> = Vec::new();
    let mut highlight_rects: Vec<Rect> = Vec::new();

    for line in lines {
        let mut line_str = String::new();
        let mut line_union: Option<Rect> = None;
        for (ci, ch) in line.text.chars().enumerate() {
            let cr = line.char_local_rect(ci, sel);
            let center = Point::new(cr.mid_x(), cr.mid_y());
            if box_rect.contains(center) || box_rect.intersect(cr).is_some() {
                line_str.push(ch);
                line_union = Some(match line_union {
                    Some(u) => u.union(cr),
                    None => cr,
                });
            }
        }
        let trimmed = line_str.trim();
        if !trimmed.is_empty() {
            text_parts.push(trimmed.to_string());
            if let Some(u) = line_union {
                highlight_rects.push(u);
            }
        }
    }

    OcrSelection {
        text: text_parts.join("\n"),
        highlight_rects,
    }
}

fn nearest_line(lines: &[OcrLine], sel: Rect, pt: Point, pad: f64) -> Option<usize> {
    // First choose the row under the pointer. Horizontal overshoot past a short
    // line should still select its end even if the row below is much longer.
    let mut best = None;
    for (i, line) in lines.iter().enumerate() {
        let r = line.local_rect(sel);
        let dx = (r.x - pt.x).max(pt.x - r.max_x()).max(0.0);
        let dy = (r.y - pt.y).max(pt.y - r.max_y()).max(0.0);
        let score = (dy, dx, (pt.y - r.mid_y()).abs());
        if dx <= pad && dy <= pad && best.is_none_or(|(s, _)| score < s) {
            best = Some((score, i));
        }
    }
    best.map(|(_, i)| i)
}

fn nearest_char(lines: &[OcrLine], sel: Rect, pt: Point, pad: f64) -> Option<(usize, usize)> {
    let li = nearest_line(lines, sel, pt, pad)?;
    let line = &lines[li];
    let mut best = None;
    for (ci, _) in line.text.chars().enumerate() {
        let r = line.char_local_rect(ci, sel);
        let distance = (r.x - pt.x).max(pt.x - r.max_x()).max(0.0);
        let score = (distance, (pt.x - r.mid_x()).abs());
        if best.is_none_or(|(s, _)| score < s) {
            best = Some((score, ci));
        }
    }
    best.map(|(_, ci)| (li, ci))
}

fn build_range_selection(
    lines: &[OcrLine],
    sel: Rect,
    first: (usize, usize),
    last: (usize, usize),
) -> OcrSelection {
    let mut text_parts: Vec<String> = Vec::new();
    let mut highlight_rects: Vec<Rect> = Vec::new();

    for (li, line) in lines.iter().enumerate().take(last.0 + 1).skip(first.0) {
        let chars: Vec<char> = line.text.chars().collect();
        if chars.is_empty() {
            continue;
        }
        let start_c = if li == first.0 {
            first.1.min(chars.len() - 1)
        } else {
            0
        };
        let mut end_c = if li == last.0 {
            last.1.min(chars.len() - 1)
        } else {
            chars.len() - 1
        };
        // Hit testing returns the first scalar of a composed sequence. Include
        // every scalar that belongs to its single visible rectangle at the end.
        while end_c + 1 < chars.len()
            && line
                .char_norm_rects
                .get(end_c)
                .is_some_and(|r| line.char_norm_rects.get(end_c + 1) == Some(r))
        {
            end_c += 1;
        }
        if start_c > end_c {
            continue;
        }
        let slice: String = chars[start_c..=end_c].iter().collect();
        let mut line_union: Option<Rect> = None;
        for ci in start_c..=end_c {
            let cr = line.char_local_rect(ci, sel);
            line_union = Some(match line_union {
                Some(u) => u.union(cr),
                None => cr,
            });
        }
        text_parts.push(slice);
        if let Some(u) = line_union {
            highlight_rects.push(u);
        }
    }

    OcrSelection {
        text: text_parts.join("\n"),
        highlight_rects,
    }
}

/// A retained immutable image can be transferred to the Vision worker.
pub struct SendCGImage(pub objc2_core_foundation::CFRetained<CGImage>);
// CGImage is immutable. The owned retain follows the image to its worker thread.
unsafe impl Send for SendCGImage {}

// The worker alone configures/performs the request. Vision's cancel operation
// is specifically intended to interrupt a request executing on another thread.
struct CancelRequest(Retained<VNRecognizeTextRequest>);
unsafe impl Send for CancelRequest {}
impl CancelRequest {
    fn cancel(self) {
        unsafe { self.0.cancel() };
    }
}

enum TaskState {
    Pending,
    Running(CancelRequest),
    Cancelled,
    Finished,
}

pub struct OcrTask {
    rx: mpsc::Receiver<Result<OcrResult, String>>,
    state: Arc<Mutex<TaskState>>,
}

impl OcrTask {
    pub fn try_recv(&self) -> Result<Result<OcrResult, String>, mpsc::TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for OcrTask {
    fn drop(&mut self) {
        let old = std::mem::replace(&mut *self.state.lock().unwrap(), TaskState::Cancelled);
        if let TaskState::Running(request) = old {
            // Neither Vision cancellation nor model compilation should block AppKit.
            std::thread::spawn(move || objc2::rc::autoreleasepool(|_| request.cancel()));
        }
    }
}

static SCREENSHOT_OCR: Mutex<()> = Mutex::new(());

/// Screenshot OCR is serialized so reopening the tool while Vision unwinds a
/// cancelled request cannot launch a second model on top of the first one.
/// A dropped request waiting its turn will never construct a Vision model.
pub fn start_ocr(image: objc2_core_foundation::CFRetained<CGImage>) -> OcrTask {
    let (tx, rx) = mpsc::channel();
    let state = Arc::new(Mutex::new(TaskState::Pending));
    let worker_state = Arc::clone(&state);
    let wrapped = SendCGImage(image);
    std::thread::spawn(move || {
        let img = wrapped;
        let _turn = SCREENSHOT_OCR.lock().unwrap();
        if matches!(*worker_state.lock().unwrap(), TaskState::Cancelled) {
            return;
        }
        let res = objc2::rc::autoreleasepool(|_| recognize(&img.0, Some(&worker_state)));
        let _ = tx.send(res);
    });
    OcrTask { rx, state }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_lines() -> Vec<OcrLine> {
        let l1_rect = Rect::new(0.10, 0.10, 0.60, 0.12);
        let l2_rect = Rect::new(0.10, 0.30, 0.70, 0.12);
        vec![
            OcrLine {
                text: "你好世界ABC".to_string(),
                confidence: 0.99,
                norm_rect: l1_rect,
                char_norm_rects: character_rects("你好世界ABC", l1_rect, |_| None),
            },
            OcrLine {
                text: "cargo test --locked".to_string(),
                confidence: 0.99,
                norm_rect: l2_rect,
                char_norm_rects: character_rects("cargo test --locked", l2_rect, |_| None),
            },
        ]
    }

    #[test]
    fn ocr_drag_selects_substrings_multilines_and_boxes() {
        let lines = sample_lines();
        let sel = Rect::new(100.0, 50.0, 400.0, 200.0);

        // 1. Single-line click selects full line
        let line1_mid = Point::new(100.0 + 0.30 * 400.0, 50.0 + 0.16 * 200.0);
        let clicked = select_ocr_line_at(&lines, sel, line1_mid).unwrap();
        assert_eq!(clicked.text, "你好世界ABC");
        assert_eq!(clicked.highlight_rects.len(), 1);

        // 2. Partial horizontal swipe selects exact substring inside line 1
        let c1 = lines[0].char_local_rect(1, sel); // '好'
        let c4 = lines[0].char_local_rect(4, sel); // 'A'
        let partial = select_ocr_by_drag(
            &lines,
            sel,
            Point::new(c1.mid_x(), c1.mid_y()),
            Point::new(c4.mid_x(), c4.mid_y()),
        );
        assert_eq!(partial.text, "好世界A");
        assert_eq!(partial.highlight_rects.len(), 1);

        // 3. Cross-line swipe from line 1 char 2 to line 2 char 4
        let a = lines[0].char_local_rect(2, sel); // '世'
        let b = lines[1].char_local_rect(4, sel); // 'o' in "cargo"
        let multi = select_ocr_by_drag(
            &lines,
            sel,
            Point::new(a.mid_x(), a.mid_y()),
            Point::new(b.mid_x(), b.mid_y()),
        );
        assert_eq!(multi.text, "世界ABC\ncargo");
        assert_eq!(multi.highlight_rects.len(), 2);

        // 4. Box sweep starting in empty margin captures intersecting characters
        let box_sel = select_ocr_by_drag(
            &lines,
            sel,
            Point::new(102.0, 52.0),
            Point::new(100.0 + 0.85 * 400.0, 50.0 + 0.48 * 200.0),
        );
        assert_eq!(box_sel.text, "你好世界ABC\ncargo test --locked");
    }

    fn line_with_boxes(
        text: &str,
        norm_rect: Rect,
        rect: impl FnMut(NSRange) -> Option<Rect>,
    ) -> OcrLine {
        OcrLine {
            text: text.into(),
            confidence: 1.0,
            norm_rect,
            char_norm_rects: character_rects(text, norm_rect, rect),
        }
    }

    #[test]
    fn only_the_observed_reader_error_triggers_recovery() {
        assert!(is_reader_failure("TextRecognition.CRImageReaderError", 1));
        assert!(!is_reader_failure("TextRecognition.CRImageReaderError", 2));
        assert!(!is_reader_failure("VNErrorDomain", 1)); // VNErrorRequestCancelled
    }

    #[test]
    fn repeated_word_boxes_follow_glyph_widths_and_composed_sequences() {
        let area = Rect::new(0.0, 0.0, 800.0, 300.0);
        let text = "Window width and little letters";
        let bounds =
            |left, right| Rect::new(left / 800.0, 28.0 / 300.0, (right - left) / 800.0, 0.1);
        let r = bounds(42.0, 516.0);
        // Actual Accurate English word boxes from this fixture (revision 1).
        let line = line_with_boxes(text, r, |q| {
            Some(match q.location {
                0..=5 => bounds(42.0, 169.5),
                7..=11 => bounds(173.2, 263.2),
                13..=15 => bounds(267.0, 334.5),
                17..=22 => bounds(338.2, 405.7),
                24..=30 => bounds(409.5, 516.0),
                _ => unreachable!("spaces do not have Vision boxes"),
            })
        });
        // Centers recorded from the independently drawn Helvetica 36 fixture.
        let centers = [
            57., 78., 92., 112., 132., 155., 173., 191., 208., 222., 237., 252., 267., 282., 302.,
            322., 337., 346., 354., 363., 373., 382., 396., 411., 420., 434., 449., 459., 474.,
            490., 505.,
        ];
        for (ch, x) in text.chars().zip(centers) {
            let p = Point::new(x, 43.0);
            assert_eq!(
                select_ocr_by_drag(std::slice::from_ref(&line), area, p, p).text,
                ch.to_string(),
                "x={x}"
            );
        }
        for (a, b) in [(78.0, 92.0), (92.0, 78.0)] {
            assert_eq!(
                select_ocr_by_drag(
                    std::slice::from_ref(&line),
                    area,
                    Point::new(a, 43.0),
                    Point::new(b, 43.0)
                )
                .text,
                "in"
            );
        }
        assert!(line.char_norm_rects[0].width > 2.0 * line.char_norm_rects[1].width);
        let mut asked = Vec::new();
        let line = line_with_boxes("Ae\u{301}👩‍💻中", r, |q| {
            asked.push((q.location, q.length));
            Some(r)
        });
        assert_eq!(asked, [(0, 1), (1, 2), (3, 5), (8, 1)]);
        for (idx, expected) in [(1, "e\u{301}"), (3, "👩‍💻")] {
            let rect = line.char_local_rect(idx, area);
            let point = Point::new(rect.mid_x(), rect.mid_y());
            assert_eq!(
                select_ocr_by_drag(std::slice::from_ref(&line), area, point, point).text,
                expected
            );
        }
    }

    #[test]
    fn reading_order_is_independent_of_input_for_overlapping_rows() {
        // A overlaps B, B overlaps C, A does not overlap C. The old comparator
        // compared these by x, x and y respectively, giving a cycle.
        let a = line_with_boxes("A", Rect::new(0.6, 0.10, 0.1, 0.10), |_| None);
        let b = line_with_boxes("B", Rect::new(0.3, 0.15, 0.1, 0.10), |_| None);
        let c = line_with_boxes("C", Rect::new(0.1, 0.20, 0.1, 0.10), |_| None);
        for mut lines in [
            [a.clone(), b.clone(), c.clone()],
            [a.clone(), c.clone(), b.clone()],
            [b.clone(), a.clone(), c.clone()],
            [b.clone(), c.clone(), a.clone()],
            [c.clone(), a.clone(), b.clone()],
            [c, b, a],
        ] {
            sort_lines_reading_order(&mut lines);
            assert_eq!(lines.map(|l| l.text), ["B", "A", "C"]);
        }
    }

    #[test]
    fn adjacent_line_padding_and_horizontal_overshoot_follow_pointer_row() {
        let area = Rect::new(0.0, 0.0, 500.0, 100.0);
        let upper = line_with_boxes("short", Rect::new(0.1, 0.20, 0.2, 0.15), |_| None);
        let lower = line_with_boxes("longer line", Rect::new(0.1, 0.37, 0.8, 0.15), |_| None);
        let lines = [upper, lower];
        assert_eq!(
            select_ocr_line_at(&lines, area, Point::new(60.0, 38.0))
                .unwrap()
                .text,
            "longer line"
        );
        for (a, b) in [(55.0, 410.0), (55.0, 148.0)] {
            assert_eq!(
                select_ocr_by_drag(&lines, area, Point::new(a, 27.0), Point::new(b, 27.0)).text,
                "short"
            );
        }
    }

    fn bilingual_fixture() -> objc2_core_foundation::CFRetained<CGImage> {
        use objc2_app_kit::{NSFont, NSFontAttributeName};
        use objc2_core_foundation::{CGPoint, CGSize};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext,
            CGImageAlphaInfo,
        };
        let space = CGColorSpace::new_device_rgb().unwrap();
        // Core Graphics owns the backing memory. This never creates a window.
        let ctx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                800,
                300,
                8,
                3200,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }
        .unwrap();
        CGContext::set_rgb_fill_color(Some(&ctx), 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(
            Some(&ctx),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(800.0, 300.0)),
        );
        CGContext::set_rgb_fill_color(Some(&ctx), 0.0, 0.0, 0.0, 1.0);
        let font = NSFont::fontWithName_size(&NSString::from_str("Helvetica"), 36.0).unwrap();
        let attrs: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_slices(&[unsafe { NSFontAttributeName }], &[font.as_ref()]);
        for (text, y) in [
            ("Window width and little letters", 245.0),
            ("中文字符选择测试", 175.0),
            ("Office Works", 105.0),
            ("A wider neighboring line", 65.0),
        ] {
            let text = unsafe {
                NSAttributedString::new_with_attributes(&NSString::from_str(text), &attrs)
            };
            let line = unsafe { CTLine::with_attributed_string((*text).as_ref()) };
            CGContext::set_text_position(Some(&ctx), 40.0, y);
            unsafe { line.draw(&ctx) };
        }
        CGBitmapContextCreateImage(Some(&ctx)).unwrap()
    }

    static VISION_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn accurate_vision_selects_visible_positions_on_a_bilingual_bitmap() {
        let _turn = VISION_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let image = bilingual_fixture();
        // Hold the worker slot to deterministically cancel before Vision starts.
        let slot = SCREENSHOT_OCR.lock().unwrap();
        let previous = start_ocr(image.clone());
        let previous_state = previous.state.clone();
        assert!(matches!(
            previous.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        drop(previous);
        assert!(matches!(
            *previous_state.lock().unwrap(),
            TaskState::Cancelled
        ));
        let replacement = start_ocr(image);
        drop(slot);
        let res = replacement
            .rx
            .recv_timeout(std::time::Duration::from_secs(180))
            .unwrap()
            .unwrap();
        let area = Rect::new(0.0, 0.0, 800.0, 300.0);
        // These are pixel coordinates of the drawn glyphs, independent of every OCR box.
        for (a, b, expected) in [
            ((78., 43.), (112., 43.), "ind"),
            ((346., 43.), (396., 43.), "little"),
            ((173., 43.), (173., 43.), " "),
            ((130., 113.), (238., 113.), "字符选择"),
            ((490., 43.), (94., 113.), "rs\n中文"),
            ((54., 183.), (401., 183.), "Office Works"),
        ] {
            for (from, to) in [(a, b), (b, a)] {
                if from == (401., 183.) {
                    continue;
                } // Reverse would start outside the short line (marquee).
                let picked = select_ocr_by_drag(
                    &res.lines,
                    area,
                    Point::new(from.0, from.1),
                    Point::new(to.0, to.1),
                );
                assert_eq!(
                    picked.text, expected,
                    "from {from:?} to {to:?}, full text {:?}",
                    res.full_text
                );
            }
        }
    }

    #[test]
    fn vision_ocr_runs_fast_and_reliably_across_consecutive_calls() {
        let _turn = VISION_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets/screenshots/01-smart-snap-loupe.png");
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let img = crate::platform::pasteboard::decode_cgimage_from_bytes(&bytes)
            .expect("decode screenshot fixture");

        for run in 0..2 {
            let started = std::time::Instant::now();
            let res = recognize_text_sync(&img).expect("Vision OCR must succeed without e5rtError");
            let elapsed = started.elapsed();
            assert!(
                !res.lines.is_empty(),
                "run {run} should recognize text lines"
            );
            assert!(
                res.full_text.contains("Capo") && res.full_text.contains("Display P3"),
                "run {run} should recognize real Chinese/English content: {}",
                res.full_text
            );
            eprintln!("project screenshot OCR run {run}: {elapsed:?}");
            if run > 0 {
                // First use may compile the system's recognition model for tens of seconds.
                assert!(elapsed.as_secs_f64() < 10.0, "warm OCR took {elapsed:?}");
            }
        }
    }
}
