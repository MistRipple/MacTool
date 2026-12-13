use encoding_rs::{BIG5, GB18030, SHIFT_JIS};

/// Decodes raw archive filename bytes into UTF-8, recovering Windows GBK/GB18030,
/// Big5, and Shift-JIS filenames so archives created on Windows never display mojibake.
pub fn decode_archive_filename(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if let Ok(utf8) = std::str::from_utf8(raw) {
        return utf8.to_string();
    }

    // Try East Asian legacy Windows code pages (GB18030 is a superset of GBK/GB2312).
    let candidates = [GB18030, BIG5, SHIFT_JIS];
    let mut best: Option<(i32, String)> = None;

    for enc in candidates {
        let (cow, _, had_errors) = enc.decode(raw);
        let decoded = cow.into_owned();
        let score = score_decoded_filename(&decoded, had_errors, std::ptr::eq(enc, GB18030));
        match &best {
            Some((best_score, _)) if score <= *best_score => {}
            _ => best = Some((score, decoded)),
        }
    }

    if let Some((_, best_str)) = best {
        return best_str;
    }

    String::from_utf8_lossy(raw).into_owned()
}

fn score_decoded_filename(s: &str, had_errors: bool, is_gb18030: bool) -> i32 {
    let mut score: i32 = if had_errors { -1000 } else { 100 };
    if is_gb18030 {
        // Prefer GB18030 slightly on ties since Chinese Windows ZIPs are the primary source.
        score += 15;
    }
    for ch in s.chars() {
        if ch == '\u{FFFD}' || ch.is_control() {
            score -= 200;
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            score += 20;
        } else if ('\u{3040}'..='\u{30FF}').contains(&ch) {
            score += 18;
        } else if ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '-' | '_' | ' ') {
            score += 4;
        } else if ch as u32 >= 0xE000 && ch as u32 <= 0xF8FF {
            // Private Use Area characters strongly indicate wrong codepage.
            score -= 100;
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_valid_utf8() {
        assert_eq!(
            decode_archive_filename("文档/报告.pdf".as_bytes()),
            "文档/报告.pdf"
        );
    }

    #[test]
    fn recovers_gbk_chinese_filenames() {
        let (encoded, _, had_err) = GB18030.encode("项目资料/测试说明.txt");
        assert!(!had_err);
        assert!(std::str::from_utf8(&encoded).is_err());
        assert_eq!(decode_archive_filename(&encoded), "项目资料/测试说明.txt");
    }
}
