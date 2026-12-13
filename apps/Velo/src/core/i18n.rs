use std::sync::atomic::{AtomicU8, Ordering};

/// Resolved display language for Velo UI strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    Zh = 0,
    En = 1,
}

impl Lang {
    /// Zero-allocation bilingual string selector (following MistHub's `Lang::pick` convention).
    #[inline]
    pub const fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }

    pub fn from_locale_tag(tag: &str) -> Self {
        let lower = tag.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Self::Zh
        } else {
            Self::En
        }
    }
}

/// Persisted user preference for UI language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LangPref {
    System,
    Zh,
    En,
}

impl LangPref {
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-hans" | "zh-cn" => Self::Zh,
            "en" | "en-us" | "en-gb" => Self::En,
            _ => Self::System,
        }
    }

    pub const fn as_code(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    #[inline]
    pub const fn resolve(self, system_lang: Lang) -> Lang {
        match self {
            Self::System => system_lang,
            Self::Zh => Lang::Zh,
            Self::En => Lang::En,
        }
    }
}

static ACTIVE_LANG: AtomicU8 = AtomicU8::new(Lang::Zh as u8);

/// Fast lock-free read of the currently active UI language.
#[inline]
pub fn current_lang() -> Lang {
    match ACTIVE_LANG.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Zh,
    }
}

/// Updates the process-wide active UI language.
#[inline]
pub fn set_current_lang(lang: Lang) {
    ACTIVE_LANG.store(lang as u8, Ordering::Relaxed);
}

/// Convenience helper for picking a static localized string using the active language.
#[inline]
pub fn tr<'a>(zh: &'a str, en: &'a str) -> &'a str {
    current_lang().pick(zh, en)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_pref_roundtrips_and_resolves_system_locale() {
        assert_eq!(LangPref::from_code("system"), LangPref::System);
        assert_eq!(LangPref::from_code("zh"), LangPref::Zh);
        assert_eq!(LangPref::from_code("EN-US"), LangPref::En);
        assert_eq!(LangPref::from_code("unknown"), LangPref::System);

        assert_eq!(LangPref::System.resolve(Lang::Zh), Lang::Zh);
        assert_eq!(LangPref::System.resolve(Lang::En), Lang::En);
        assert_eq!(LangPref::Zh.resolve(Lang::En), Lang::Zh);
        assert_eq!(LangPref::En.resolve(Lang::Zh), Lang::En);

        assert_eq!(Lang::from_locale_tag("zh-Hans-CN"), Lang::Zh);
        assert_eq!(Lang::from_locale_tag("en-US"), Lang::En);
        assert_eq!(Lang::Zh.pick("中文", "English"), "中文");
        assert_eq!(Lang::En.pick("中文", "English"), "English");
    }
}
