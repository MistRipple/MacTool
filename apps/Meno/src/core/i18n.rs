//! Zero-allocation bilingual localization (`Lang`, `LanguagePref`) and appearance preference
//! (`ThemePref`), aligned with MistHub's pure-Rust macOS HIG architecture.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::core::config::{EntrySource, FileTypeEntry};

/// Resolved UI & Finder extension display language (`Copy`, zero-cost `pick`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    Zh = 0,
    En = 1,
}

impl Lang {
    #[inline]
    pub const fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }

    pub fn from_system_code(code: &str) -> Self {
        let lower = code.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Self::Zh
        } else {
            Self::En
        }
    }
}

/// User-selectable language preference persisted in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguagePref {
    Auto,
    Zh,
    En,
}

impl LanguagePref {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh-hans" | "zh-hant" => Self::Zh,
            "en" | "en-us" | "en-gb" => Self::En,
            _ => Self::Auto,
        }
    }

    #[inline]
    pub const fn resolve(self, system_lang: Lang) -> Lang {
        match self {
            Self::Auto => system_lang,
            Self::Zh => Lang::Zh,
            Self::En => Lang::En,
        }
    }
}

/// User-selectable appearance preference persisted in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ThemePref {
    Auto = 0,
    Light = 1,
    Dark = 2,
}

impl ThemePref {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::Auto,
        }
    }
}

static ACTIVE_LANG: AtomicU8 = AtomicU8::new(Lang::Zh as u8);

#[inline]
pub fn current_lang() -> Lang {
    if ACTIVE_LANG.load(Ordering::Relaxed) == Lang::En as u8 {
        Lang::En
    } else {
        Lang::Zh
    }
}

pub fn set_current_lang(lang: Lang) {
    ACTIVE_LANG.store(lang as u8, Ordering::Relaxed);
}

/// Detects the current macOS preferred language via `NSUserDefaults` (`AppleLanguages`) with
/// environment fallback, spawning zero subprocesses.
pub fn detect_system_lang() -> Lang {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSString, NSUserDefaults};

        let defaults = NSUserDefaults::standardUserDefaults();
        if let Some(langs) = defaults.stringArrayForKey(&NSString::from_str("AppleLanguages"))
            && let Some(first) = langs.firstObject()
        {
            return Lang::from_system_code(&first.to_string());
        }
    }

    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var)
            && !val.trim().is_empty()
            && !val.eq_ignore_ascii_case("C")
            && !val.eq_ignore_ascii_case("POSIX")
        {
            return Lang::from_system_code(&val);
        }
    }
    Lang::Zh
}

/// Zero-copy English/Chinese display name for built-in and discovered file types.
/// Custom user-authored entries always preserve their user-chosen name verbatim.
pub fn localized_type_name(entry: &FileTypeEntry, lang: Lang) -> Cow<'_, str> {
    if lang == Lang::Zh || entry.source == EntrySource::Custom {
        return Cow::Borrowed(&entry.display_name);
    }

    let mapped = match entry.extension.as_str() {
        "txt" => Some("Plain Text"),
        "md" => Some("Markdown Document"),
        "rtf" => Some("Rich Text Document"),
        "docx" => Some("Word Document"),
        "doc" => Some("Word 97-2004 Document"),
        "xlsx" => Some("Excel Workbook"),
        "xls" => Some("Excel 97-2004 Workbook"),
        "pptx" => Some("PowerPoint Presentation"),
        "ppt" => Some("PowerPoint 97-2004"),
        "csv" => Some("CSV Spreadsheet"),
        "tsv" => Some("TSV Spreadsheet"),
        "html" | "htm" => Some("HTML Document"),
        "css" => Some("CSS Stylesheet"),
        "scss" => Some("SCSS Stylesheet"),
        "less" => Some("Less Stylesheet"),
        "js" => Some("JavaScript File"),
        "jsx" => Some("JSX Component"),
        "ts" => Some("TypeScript File"),
        "tsx" => Some("TSX Component"),
        "json" => Some("JSON File"),
        "yaml" | "yml" => Some("YAML File"),
        "toml" => Some("TOML Config"),
        "xml" => Some("XML File"),
        "svg" => Some("SVG Vector"),
        "sh" => Some("Shell Script"),
        "zsh" => Some("Zsh Script"),
        "py" => Some("Python Script"),
        "rb" => Some("Ruby Script"),
        "rs" => Some("Rust Source"),
        "go" => Some("Go Source"),
        "java" => Some("Java Source"),
        "kt" => Some("Kotlin Source"),
        "swift" => Some("Swift Source"),
        "c" => Some("C Source"),
        "h" => Some("C Header"),
        "cpp" | "cc" | "cxx" => Some("C++ Source"),
        "hpp" => Some("C++ Header"),
        "m" => Some("Objective-C Source"),
        "mm" => Some("Objective-C++ Source"),
        "cs" => Some("C# Source"),
        "php" => Some("PHP Script"),
        "lua" => Some("Lua Script"),
        "sql" => Some("SQL Script"),
        "vue" => Some("Vue Component"),
        "svelte" => Some("Svelte Component"),
        "ini" => Some("INI Config"),
        "conf" => Some("Config File"),
        "env" => Some("Environment File"),
        "log" => Some("Log File"),
        "tex" => Some("LaTeX Document"),
        "drawio" => Some("Draw.io Diagram"),
        "pages" => Some("Pages Document"),
        "numbers" => Some("Numbers Spreadsheet"),
        "key" => Some("Keynote Presentation"),
        "mindnode" => Some("MindNode Document"),
        "xmind" => Some("XMind Map"),
        "psd" => Some("Photoshop Document"),
        "ai" => Some("Illustrator Document"),
        "sketch" => Some("Sketch Document"),
        "fig" => Some("Figma File"),
        _ => None,
    };
    if let Some(en_name) = mapped {
        return Cow::Borrowed(en_name);
    }

    if let Some(prefix) = entry.display_name.strip_suffix(" 文件") {
        return Cow::Owned(format!("{prefix} File"));
    }
    if let Some(prefix) = entry.display_name.strip_suffix(" 文档") {
        return Cow::Owned(format!("{prefix} Document"));
    }
    Cow::Borrowed(&entry.display_name)
}

/// Localized Windows-style base stem (e.g. `新建文本文档` vs `New Text Document`).
pub fn localized_windows_stem(entry: &FileTypeEntry, lang: Lang) -> Cow<'_, str> {
    if lang == Lang::Zh {
        let trimmed = entry.windows_stem.trim();
        if !trimmed.is_empty() {
            return Cow::Borrowed(trimmed);
        }
        return Cow::Owned(format!("新建{}", entry.display_name.trim()));
    }

    if entry.source == EntrySource::Custom {
        let name = entry.display_name.trim();
        if !name.is_empty() {
            return Cow::Owned(format!("New {name}"));
        }
    }

    let stem = match entry.extension.as_str() {
        "txt" => Some("New Text Document"),
        "md" => Some("New Markdown Document"),
        "rtf" => Some("New Rich Text Document"),
        "docx" => Some("New Word Document"),
        "xlsx" => Some("New Excel Workbook"),
        "pptx" => Some("New PowerPoint Presentation"),
        "csv" => Some("New CSV Spreadsheet"),
        "html" => Some("New HTML Document"),
        "json" => Some("New JSON File"),
        "xml" => Some("New XML File"),
        "svg" => Some("New SVG Vector"),
        "sh" => Some("New Shell Script"),
        "drawio" => Some("New Draw.io Diagram"),
        _ => None,
    };
    if let Some(s) = stem {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(format!("New {}", localized_type_name(entry, Lang::En)))
    }
}

/// Localized submenu root title (auto-translates default `"新建文件"` / `"New File"`).
pub fn localized_submenu_title(raw: &str, lang: Lang) -> Cow<'_, str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "新建文件" || trimmed.eq_ignore_ascii_case("new file") {
        Cow::Borrowed(lang.pick("新建文件", "New File"))
    } else {
        Cow::Borrowed(trimmed)
    }
}

/// Localized friendly app display name (translates Chinese default labels in English mode).
pub fn localized_app_name(raw: &str, lang: Lang) -> Cow<'_, str> {
    if lang == Lang::Zh {
        return Cow::Borrowed(raw);
    }
    match raw.trim() {
        "文本编辑" => Cow::Borrowed("TextEdit"),
        "系统默认" => Cow::Borrowed("System Default"),
        "自定义类型" => Cow::Borrowed("Custom Type"),
        "预览" => Cow::Borrowed("Preview"),
        "终端" => Cow::Borrowed("Terminal"),
        other => Cow::Borrowed(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::TemplateKind;

    fn sample_entry(ext: &str, name: &str, source: EntrySource) -> FileTypeEntry {
        FileTypeEntry {
            id: ext.to_string(),
            extension: ext.to_string(),
            display_name: name.to_string(),
            windows_stem: format!("新建 {name}"),
            enabled: true,
            app_name: Some("文本编辑".to_string()),
            app_bundle_id: None,
            source,
            template_kind: TemplateKind::Empty,
            custom_template_filename: None,
        }
    }

    #[test]
    fn resolves_language_and_theme_prefs() {
        assert_eq!(LanguagePref::from_str_lossy("en-US"), LanguagePref::En);
        assert_eq!(LanguagePref::from_str_lossy("zh-Hans"), LanguagePref::Zh);
        assert_eq!(LanguagePref::from_str_lossy("auto"), LanguagePref::Auto);
        assert_eq!(LanguagePref::Auto.resolve(Lang::En), Lang::En);
        assert_eq!(LanguagePref::Zh.resolve(Lang::En), Lang::Zh);

        assert_eq!(ThemePref::from_str_lossy("dark"), ThemePref::Dark);
        assert_eq!(ThemePref::from_str_lossy("light"), ThemePref::Light);
        assert_eq!(ThemePref::from_str_lossy("anything"), ThemePref::Auto);
    }

    #[test]
    fn localizes_builtin_and_preserves_custom_names() {
        let docx = sample_entry("docx", "Word 文档", EntrySource::Builtin);
        assert_eq!(localized_type_name(&docx, Lang::Zh), "Word 文档");
        assert_eq!(localized_type_name(&docx, Lang::En), "Word Document");
        assert_eq!(localized_windows_stem(&docx, Lang::En), "New Word Document");

        let discovered = sample_entry("zig", "ZIG 文件", EntrySource::Discovered);
        assert_eq!(localized_type_name(&discovered, Lang::En), "ZIG File");

        let custom = sample_entry("myfmt", "我的专属格式", EntrySource::Custom);
        assert_eq!(localized_type_name(&custom, Lang::En), "我的专属格式");
        assert_eq!(localized_submenu_title("新建文件", Lang::En), "New File");
        assert_eq!(localized_submenu_title("New File", Lang::Zh), "新建文件");
    }
}
