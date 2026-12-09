use std::path::{Path, PathBuf};

use crate::core::config::{FileTypeEntry, NamingStyle};
use crate::core::i18n::{Lang, localized_windows_stem};

/// Compute the initial filename (without collision suffix) for a given file type, naming style, and language.
pub fn base_stem_for_lang(entry: &FileTypeEntry, style: NamingStyle, lang: Lang) -> String {
    match style {
        NamingStyle::MacOS => lang.pick("未命名", "Untitled").to_string(),
        NamingStyle::Windows => localized_windows_stem(entry, lang).into_owned(),
    }
}

/// Compute the initial filename (without collision suffix) using Chinese defaults (backwards compatible).
pub fn base_stem(entry: &FileTypeEntry, style: NamingStyle) -> String {
    base_stem_for_lang(entry, style, Lang::Zh)
}

/// Normalize an extension by trimming whitespace, leading dots, and lowercasing.
pub fn normalize_extension(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('.')
        .trim()
        .to_ascii_lowercase()
}

/// Sanitize a filename stem so it never contains path separators or control characters.
pub fn sanitize_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '/' | ':' | '\0' | '\n' | '\r'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "未命名".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Format the candidate filename for `attempt` (`0` = first name, `1` = second copy, etc.).
pub fn candidate_filename(stem: &str, ext: &str, style: NamingStyle, attempt: u32) -> String {
    let safe_stem = sanitize_stem(stem);
    let norm_ext = normalize_extension(ext);
    let indexed_stem = if attempt == 0 {
        safe_stem
    } else {
        let num = attempt + 1;
        match style {
            NamingStyle::MacOS => format!("{safe_stem} {num}"),
            NamingStyle::Windows => format!("{safe_stem} ({num})"),
        }
    };

    if norm_ext.is_empty() {
        indexed_stem
    } else {
        format!("{indexed_stem}.{norm_ext}")
    }
}

/// Resolve a non-colliding file path inside `dir` using the configured naming style and language.
pub fn next_available_path_for_lang(
    dir: &Path,
    entry: &FileTypeEntry,
    style: NamingStyle,
    lang: Lang,
) -> PathBuf {
    let stem = base_stem_for_lang(entry, style, lang);
    for attempt in 0..10_000u32 {
        let name = candidate_filename(&stem, &entry.extension, style, attempt);
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let fallback = candidate_filename(&format!("{stem}-{ts}"), &entry.extension, style, 0);
    dir.join(fallback)
}

/// Resolve a non-colliding file path inside `dir` using the configured naming style.
pub fn next_available_path(dir: &Path, entry: &FileTypeEntry, style: NamingStyle) -> PathBuf {
    next_available_path_for_lang(dir, entry, style, Lang::Zh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::{EntrySource, TemplateKind};

    fn sample_txt() -> FileTypeEntry {
        FileTypeEntry {
            id: "txt".to_string(),
            extension: "txt".to_string(),
            display_name: "纯文本文档".to_string(),
            windows_stem: "新建文本文档".to_string(),
            enabled: true,
            app_name: Some("文本编辑".to_string()),
            app_bundle_id: Some("com.apple.TextEdit".to_string()),
            source: EntrySource::Builtin,
            template_kind: TemplateKind::Empty,
            custom_template_filename: None,
        }
    }

    #[test]
    fn formats_macos_and_windows_collision_names() {
        assert_eq!(
            candidate_filename("未命名", "txt", NamingStyle::MacOS, 0),
            "未命名.txt"
        );
        assert_eq!(
            candidate_filename("未命名", "txt", NamingStyle::MacOS, 1),
            "未命名 2.txt"
        );
        assert_eq!(
            candidate_filename("新建文本文档", ".TXT", NamingStyle::Windows, 0),
            "新建文本文档.txt"
        );
        assert_eq!(
            candidate_filename("新建文本文档", "txt", NamingStyle::Windows, 1),
            "新建文本文档 (2).txt"
        );
    }

    #[test]
    fn picks_next_non_colliding_file() {
        let tmp = std::env::temp_dir().join(format!("meno-naming-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let entry = sample_txt();
        let p1 = next_available_path(&tmp, &entry, NamingStyle::MacOS);
        assert_eq!(p1.file_name().unwrap(), "未命名.txt");
        std::fs::write(&p1, b"").unwrap();

        let p2 = next_available_path(&tmp, &entry, NamingStyle::MacOS);
        assert_eq!(p2.file_name().unwrap(), "未命名 2.txt");
        std::fs::write(&p2, b"").unwrap();

        let p3 = next_available_path(&tmp, &entry, NamingStyle::MacOS);
        assert_eq!(p3.file_name().unwrap(), "未命名 3.txt");

        let p_en1 = next_available_path_for_lang(&tmp, &entry, NamingStyle::MacOS, Lang::En);
        assert_eq!(p_en1.file_name().unwrap(), "Untitled.txt");
        std::fs::write(&p_en1, b"").unwrap();

        let p_en2 = next_available_path_for_lang(&tmp, &entry, NamingStyle::MacOS, Lang::En);
        assert_eq!(p_en2.file_name().unwrap(), "Untitled 2.txt");

        let p_win_en = next_available_path_for_lang(&tmp, &entry, NamingStyle::Windows, Lang::En);
        assert_eq!(p_win_en.file_name().unwrap(), "New Text Document.txt");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
