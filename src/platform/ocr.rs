//! Local, offline macOS Vision OCR using `VNRecognizeTextRequest` (Apple Neural Engine).
//! Supports Simplified/Traditional Chinese, English, and Japanese automatically with zero bundled models,
//! and provides line + character-level bounding boxes for Apple Live-Text-style in-screenshot text selection.

use std::sync::mpsc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, msg_send};
use objc2_core_foundation::CGRect;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSRange, NSString};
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

fn build_proportional_char_rects(text: &str, line_rect: Rect) -> Vec<Rect> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    // Weight CJK/wide glyphs ~1.7x Latin/narrow glyphs for natural fallback proportions.
    let weights: Vec<f64> = chars
        .iter()
        .map(|&ch| {
            if ch.is_ascii_whitespace() {
                0.55
            } else if ch.is_ascii() {
                1.0
            } else {
                1.7
            }
        })
        .collect();
    let total: f64 = weights.iter().sum::<f64>().max(1.0);
    let mut out = Vec::with_capacity(chars.len());
    let mut acc = 0.0;
    for w in weights {
        let x = line_rect.x + (acc / total) * line_rect.width;
        let cw = (w / total) * line_rect.width;
        out.push(Rect::new(x, line_rect.y, cw, line_rect.height));
        acc += w;
    }
    out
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
    let responds_auto: bool = unsafe { msg_send![&*request, respondsToSelector: sel_auto] };
    if responds_auto {
        unsafe {
            let _: () = msg_send![&*request, setAutomaticallyDetectsLanguage: true];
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
                if text.trim().is_empty() {
                    continue;
                }
                let raw_box: CGRect = unsafe { msg_send![&*obs, boundingBox] };
                let line_rect = vision_cgrect_to_norm_top_left(raw_box);
                let fallback_chars = build_proportional_char_rects(&text, line_rect);

                // Query character-level bounding boxes from VNRecognizedText::boundingBoxForRange:error:
                // so dragging horizontally selects exact Chinese/English characters!
                let mut char_norm_rects = Vec::with_capacity(fallback_chars.len());
                let mut utf16_offset = 0usize;
                let has_range_sel: bool = unsafe {
                    msg_send![&*best, respondsToSelector: objc2::sel!(boundingBoxForRange:error:)]
                };
                for (idx, ch) in text.chars().enumerate() {
                    let utf16_len = ch.len_utf16();
                    let mut got: Option<Rect> = None;
                    if has_range_sel && !ch.is_whitespace() {
                        let range = NSRange {
                            location: utf16_offset,
                            length: utf16_len,
                        };
                        let mut err_ptr: *mut NSError = std::ptr::null_mut();
                        let rect_obs: Option<Retained<VNRectangleObservation>> = unsafe {
                            msg_send![&*best, boundingBoxForRange: range, error: &mut err_ptr]
                        };
                        if let Some(ro) = rect_obs {
                            let cb: CGRect = unsafe { msg_send![&*ro, boundingBox] };
                            if cb.size.width > 0.0 && cb.size.height > 0.0 {
                                got = Some(vision_cgrect_to_norm_top_left(cb));
                            }
                        }
                    }
                    char_norm_rects.push(got.unwrap_or(fallback_chars[idx]));
                    utf16_offset += utf16_len;
                }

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
    lines.sort_by(|a, b| {
        let overlap_top = a.norm_rect.y.max(b.norm_rect.y);
        let overlap_bottom = a.norm_rect.max_y().min(b.norm_rect.max_y());
        let min_h = a.norm_rect.height.min(b.norm_rect.height).max(1e-4);
        let same_row = (overlap_bottom - overlap_top) > min_h * 0.45;
        if same_row {
            a.norm_rect.x.total_cmp(&b.norm_rect.x)
        } else {
            a.norm_rect.y.total_cmp(&b.norm_rect.y)
        }
    });
}

/// Returns `true` when `pt` hovers over any recognized OCR text line inside `sel`.
pub fn point_hits_ocr_text(lines: &[OcrLine], sel: Rect, pt: Point) -> bool {
    lines.iter().any(|l| {
        let r = l.local_rect(sel);
        let expanded = Rect::new(r.x - 4.0, r.y - 3.0, r.width + 8.0, r.height + 6.0);
        expanded.contains(pt)
    })
}

/// Selects an entire OCR line at `pt` (single click on text).
pub fn select_ocr_line_at(lines: &[OcrLine], sel: Rect, pt: Point) -> Option<OcrSelection> {
    for line in lines {
        let r = line.local_rect(sel);
        let expanded = Rect::new(r.x - 4.0, r.y - 3.0, r.width + 8.0, r.height + 6.0);
        if expanded.contains(pt) {
            return Some(OcrSelection {
                text: line.text.clone(),
                highlight_rects: vec![r],
            });
        }
    }
    None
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
pub fn select_ocr_by_drag(
    lines: &[OcrLine],
    sel: Rect,
    start: Point,
    end: Point,
) -> OcrSelection {
    if lines.is_empty() {
        return OcrSelection::default();
    }

    if let Some(anchor) = find_char_near_point(lines, sel, start, 10.0) {
        let active = find_nearest_char_any(lines, sel, end).unwrap_or(anchor);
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

fn find_char_near_point(
    lines: &[OcrLine],
    sel: Rect,
    pt: Point,
    pad: f64,
) -> Option<(usize, usize)> {
    let mut best: Option<(f64, usize, usize)> = None;
    for (li, line) in lines.iter().enumerate() {
        let lr = line.local_rect(sel);
        let expanded = Rect::new(lr.x - pad, lr.y - pad, lr.width + pad * 2.0, lr.height + pad * 2.0);
        if !expanded.contains(pt) {
            continue;
        }
        let char_count = line.text.chars().count();
        for ci in 0..char_count {
            let cr = line.char_local_rect(ci, sel);
            let d = (pt.x - cr.mid_x()).hypot(pt.y - cr.mid_y());
            if best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, li, ci));
            }
        }
    }
    best.map(|(_, li, ci)| (li, ci))
}

fn find_nearest_char_any(lines: &[OcrLine], sel: Rect, pt: Point) -> Option<(usize, usize)> {
    let mut best_line: Option<(f64, usize)> = None;
    for (li, line) in lines.iter().enumerate() {
        let lr = line.local_rect(sel);
        let dy = if pt.y < lr.y {
            lr.y - pt.y
        } else if pt.y > lr.max_y() {
            pt.y - lr.max_y()
        } else {
            0.0
        };
        let dx = if pt.x < lr.x {
            lr.x - pt.x
        } else if pt.x > lr.max_x() {
            pt.x - lr.max_x()
        } else {
            0.0
        };
        // Prioritize vertical proximity strongly so horizontal drags stay on the right line.
        let score = dy * 4.0 + dx;
        if best_line.is_none_or(|(bs, _)| score < bs) {
            best_line = Some((score, li));
        }
    }
    let (_, li) = best_line?;
    let line = &lines[li];
    let char_count = line.text.chars().count();
    if char_count == 0 {
        return None;
    }
    let mut best_ci = 0usize;
    let mut best_dx = f64::INFINITY;
    for ci in 0..char_count {
        let cr = line.char_local_rect(ci, sel);
        let dx = (pt.x - cr.mid_x()).abs();
        if dx < best_dx {
            best_dx = dx;
            best_ci = ci;
        }
    }
    Some((li, best_ci))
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
        let end_c = if li == last.0 {
            last.1.min(chars.len() - 1)
        } else {
            chars.len() - 1
        };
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
                char_norm_rects: build_proportional_char_rects("你好世界ABC", l1_rect),
            },
            OcrLine {
                text: "cargo test --locked".to_string(),
                confidence: 0.99,
                norm_rect: l2_rect,
                char_norm_rects: build_proportional_char_rects("cargo test --locked", l2_rect),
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
}
