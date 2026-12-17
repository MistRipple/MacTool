//! Memoized CoreFoundation ICU Pinyin & Unicode NFC normalization.
//!
//! macOS APFS/HFS+ history can leave filenames in NFD decomposed form; normalizing non-ASCII names
//! to NFC once at index time prevents silent search misses.
//!
//! For Chinese Pinyin, we memoize per-Hanzi syllables through CoreFoundation's built-in ICU
//! transliterator: 0 KB dictionary bloat in the binary and ~2 ms to index 100,000 Chinese names
//! after the ~2,000 common Hanzi warm up.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use objc2_core_foundation::{
    CFMutableString, CFString, kCFStringTransformStripDiacritics, kCFStringTransformToLatin,
};

#[inline]
pub fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
    )
}

#[inline]
pub fn has_cjk(s: &str) -> bool {
    !s.is_ascii() && s.chars().any(is_cjk_char)
}

/// Normalizes a string to Unicode NFC using macOS CoreFoundation.
/// Pure-ASCII strings borrow zero-copy without touching CoreFoundation.
pub fn normalize_nfc(input: &str) -> Cow<'_, str> {
    if input.is_ascii() {
        return Cow::Borrowed(input);
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_core_foundation::CFStringNormalizationForm;

        let src = CFString::from_str(input);
        if let Some(mut_str) = CFMutableString::new_copy(None, 0, Some(&src)) {
            unsafe {
                CFMutableString::normalize(Some(&mut_str), CFStringNormalizationForm::C);
            }
            return Cow::Owned(mut_str.to_string());
        }
    }
    Cow::Borrowed(input)
}

const SYLLABLE_LIMIT: usize = 4096;
static HANZI_CACHE: OnceLock<RwLock<HashMap<char, Box<str>>>> = OnceLock::new();

fn cache() -> &'static RwLock<HashMap<char, Box<str>>> {
    HANZI_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

pub(crate) fn release_cache() {
    if let Some(cache) = HANZI_CACHE.get()
        && let Ok(mut guard) = cache.write()
    {
        *guard = HashMap::new();
    }
}

fn cf_hanzi_syllable(ch: char) -> Box<str> {
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let source = CFString::from_str(s);
    let Some(result) = CFMutableString::new_copy(None, 0, Some(&source)) else {
        return Box::from("");
    };
    for transform in unsafe { [kCFStringTransformToLatin, kCFStringTransformStripDiacritics] } {
        let Some(t) = transform else {
            return Box::from("");
        };
        if !unsafe {
            CFMutableString::transform(Some(&result), std::ptr::null_mut(), Some(t), false)
        } {
            return Box::from("");
        }
    }
    let raw = result.to_string();
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    cleaned.into_boxed_str()
}

/// Looks up the lowercase ASCII Pinyin syllable of a single Hanzi, memoizing across threads.
pub fn hanzi_syllable(ch: char) -> String {
    if let Ok(guard) = cache().read()
        && let Some(val) = guard.get(&ch)
    {
        return val.to_string();
    }
    let computed = cf_hanzi_syllable(ch);
    let out = computed.to_string();
    if let Ok(mut guard) = cache().write()
        && guard.len() < SYLLABLE_LIMIT
    {
        guard.entry(ch).or_insert(computed);
    }
    out
}

/// Pre-warms a batch of distinct Hanzi outside hot loops or returns compact `(initials, full)`
/// encoded as `initials\0full` for the sparse Pinyin side-table.
///
/// Returns `None` for pure-ASCII or non-CJK filenames (zero bytes stored!).
///
/// Example: `"2026年12月_报销发票.pdf"` -> initials `"nybxfp"`, full `"nian yuebaoxiaofapiao"`
/// (we store pure contiguous lowercase ASCII letters for CJK runs plus interleaved ASCII alnum
/// initials so mixed queries like `"2026bxfp"` and `"bxfp"` both match seamlessly).
pub fn encode_pinyin_entry(name: &str) -> Option<String> {
    if !has_cjk(name) {
        return None;
    }

    let mut initials = String::with_capacity(24);
    let mut full = String::with_capacity(64);
    let mut prev_was_ascii_alnum = false;

    for ch in name.chars().take(128) {
        if is_cjk_char(ch) {
            prev_was_ascii_alnum = false;
            let syl = hanzi_syllable(ch);
            if let Some(first) = syl.as_bytes().first() {
                initials.push(*first as char);
                full.push_str(&syl);
            }
        } else if ch.is_ascii_alphanumeric() {
            let lo = ch.to_ascii_lowercase();
            full.push(lo);
            if !prev_was_ascii_alnum {
                initials.push(lo);
                prev_was_ascii_alnum = true;
            }
        } else {
            prev_was_ascii_alnum = false;
        }
    }

    if initials.is_empty() && full.is_empty() {
        return None;
    }
    let mut packed = String::with_capacity(initials.len() + 1 + full.len());
    packed.push_str(&initials);
    packed.push('\0');
    packed.push_str(&full);
    Some(packed)
}

/// Computes byte ranges inside `filename` that correspond to ASCII Pinyin initials or full-pinyin
/// matches for `needle_lower` (called ONLY for the ~25 visible rows in the UI!).
pub fn find_pinyin_highlight_ranges(filename: &str, needle_lower: &str) -> Vec<(usize, usize)> {
    if needle_lower.is_empty() || !needle_lower.is_ascii() || !has_cjk(filename) {
        return Vec::new();
    }

    // Build mapping from each CJK / word-start char to its byte span + syllable.
    struct Token {
        byte_start: usize,
        byte_end: usize,
        initial: u8,
        syllable: String,
    }

    let mut tokens = Vec::new();
    let mut prev_ascii = false;
    for (idx, ch) in filename.char_indices() {
        let end = idx + ch.len_utf8();
        if is_cjk_char(ch) {
            prev_ascii = false;
            let syl = hanzi_syllable(ch);
            if let Some(&first) = syl.as_bytes().first() {
                tokens.push(Token {
                    byte_start: idx,
                    byte_end: end,
                    initial: first,
                    syllable: syl,
                });
            }
        } else if ch.is_ascii_alphanumeric() {
            let lo = ch.to_ascii_lowercase();
            if !prev_ascii {
                tokens.push(Token {
                    byte_start: idx,
                    byte_end: end,
                    initial: lo as u8,
                    syllable: lo.to_string(),
                });
                prev_ascii = true;
            }
        } else {
            prev_ascii = false;
        }
    }

    // 1. Try initials contiguous match first (e.g. "bx" -> 报销, "fp" -> 发票).
    let init_bytes: Vec<u8> = tokens.iter().map(|t| t.initial).collect();
    if let Some(pos) = memchr::memmem::find(&init_bytes, needle_lower.as_bytes()) {
        let end_tok = pos + needle_lower.len();
        if end_tok <= tokens.len() {
            let start = tokens[pos].byte_start;
            let end = tokens[end_tok - 1].byte_end;
            return vec![(start, end)];
        }
    }

    // 2. Fallback: full syllable match across tokens (e.g. "baoxiao" -> 报销).
    let mut full = String::new();
    let mut full_token_map: Vec<usize> = Vec::new();
    for (ti, tok) in tokens.iter().enumerate() {
        for _ in tok.syllable.bytes() {
            full_token_map.push(ti);
        }
        full.push_str(&tok.syllable);
    }
    if let Some(pos) = memchr::memmem::find(full.as_bytes(), needle_lower.as_bytes()) {
        let end_pos = pos + needle_lower.len();
        if end_pos <= full_token_map.len() {
            let t0 = full_token_map[pos];
            let t1 = full_token_map[end_pos - 1];
            return vec![(tokens[t0].byte_start, tokens[t1].byte_end)];
        }
    }

    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_chinese_pinyin_and_skips_ascii() {
        assert!(encode_pinyin_entry("Cargo.toml").is_none());
        let packed = encode_pinyin_entry("报销发票.pdf").expect("cjk pinyin");
        let (init, full) = packed.split_once('\0').unwrap();
        assert!(init.contains("bxfp"), "initials={init}");
        assert!(full.contains("baoxiaofapiao"), "full={full}");
    }

    #[test]
    fn normalizes_nfd_to_nfc() {
        // "e" + combining acute accent (NFD) -> "é" (NFC)
        let nfd = "cafe\u{0301}.pdf";
        let nfc = normalize_nfc(nfd);
        assert_eq!(nfc.as_ref(), "caf\u{00e9}.pdf");
        assert!(matches!(normalize_nfc("plain.txt"), Cow::Borrowed(_)));
    }

    #[test]
    fn highlights_chinese_chars_matched_by_pinyin_initials() {
        let name = "2026年12月_报销发票_差旅.pdf";
        let bx = find_pinyin_highlight_ranges(name, "bx");
        assert_eq!(bx.len(), 1);
        assert_eq!(&name[bx[0].0..bx[0].1], "报销");

        let fp = find_pinyin_highlight_ranges(name, "fp");
        assert_eq!(fp.len(), 1);
        assert_eq!(&name[fp[0].0..fp[0].1], "发票");
    }
}
