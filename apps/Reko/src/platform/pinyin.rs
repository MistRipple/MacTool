use objc2_core_foundation::{
    CFMutableString, CFString, kCFStringTransformStripDiacritics, kCFStringTransformToLatin,
};

/// Converts mixed Chinese/English text into `(pinyin_full, pinyin_initials)` using macOS's
/// built-in CoreFoundation ICU transliterator (zero external dictionary tables, 0 KB binary bloat).
///
/// Example: `"公司发票抬头"` -> `("gongsifapiaotaitou", "gsfptt")`.
pub fn extract_pinyin_keys(input: &str) -> (String, String) {
    // Limit indexing length so huge pasted logs stay instant and compact in SQLite.
    let truncated: String = input.chars().take(2048).collect();
    if !truncated.chars().any(is_cjk_char) {
        return (String::new(), String::new());
    }

    let latin = match cf_to_latin_ascii(&truncated) {
        Some(s) => s,
        None => return (String::new(), String::new()),
    };

    let mut full = String::with_capacity(latin.len());
    let mut initials = String::with_capacity(latin.len() / 3);
    for token in latin.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        full.push_str(&lower);
        if let Some(first) = lower.chars().next() {
            initials.push(first);
        }
    }
    (full, initials)
}

/// Builds combined pinyin search fields across note + plain_text + ocr_text.
pub fn build_combined_pinyin(note: &str, plain_text: &str, ocr_text: &str) -> (String, String) {
    let mut merged = String::new();
    if !note.is_empty() {
        merged.extend(note.chars().take(2048));
        merged.push(' ');
    }
    if !plain_text.is_empty() {
        merged.extend(plain_text.chars().take(1024));
        merged.push(' ');
    }
    if !ocr_text.is_empty() {
        merged.extend(ocr_text.chars().take(1024));
    }
    extract_pinyin_keys(&merged)
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
    )
}

fn cf_to_latin_ascii(text: &str) -> Option<String> {
    let source = CFString::from_str(text);
    let result = CFMutableString::new_copy(None, 0, Some(&source))?;
    for transform in unsafe { [kCFStringTransformToLatin, kCFStringTransformStripDiacritics] } {
        // A null range applies the transform to the entire privately owned mutable string.
        if !unsafe {
            CFMutableString::transform(Some(&result), std::ptr::null_mut(), Some(transform?), false)
        } {
            return None;
        }
    }
    Some(result.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_chinese_to_pinyin_and_initials() {
        let (full, init) = extract_pinyin_keys("公司发票抬头");
        assert_eq!(full, "gongsifapiaotaitou");
        assert_eq!(init, "gsfptt");

        let (en_full, en_init) = extract_pinyin_keys("pure english 123");
        assert!(en_full.is_empty());
        assert!(en_init.is_empty());
    }
}
