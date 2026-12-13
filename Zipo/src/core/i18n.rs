use std::sync::atomic::{AtomicU8, Ordering};

use objc2_foundation::{NSArray, NSString, NSUserDefaults};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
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

    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum LanguagePref {
    #[default]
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

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh-hans" | "zh-hant" => Self::Zh,
            "en" | "en-us" | "en-gb" => Self::En,
            _ => Self::Auto,
        }
    }

    pub const fn resolve(self, system: Lang) -> Lang {
        match self {
            Self::Auto => system,
            Self::Zh => Lang::Zh,
            Self::En => Lang::En,
        }
    }
}

static CURRENT_LANG: AtomicU8 = AtomicU8::new(0);

pub fn current_lang() -> Lang {
    match CURRENT_LANG.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Zh,
    }
}

pub fn set_current_lang(lang: Lang) {
    CURRENT_LANG.store(lang as u8, Ordering::Relaxed);
}

pub fn detect_system_lang() -> Lang {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleLanguages");
    if let Some(arr) = defaults.stringArrayForKey(&key) {
        let arr_ref: &NSArray<NSString> = &arr;
        if let Some(first) = arr_ref.firstObject() {
            let s = first.to_string().to_ascii_lowercase();
            if s.starts_with("zh") {
                return Lang::Zh;
            }
            if s.starts_with("en") {
                return Lang::En;
            }
        }
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            let lower = val.to_ascii_lowercase();
            if lower.starts_with("zh") {
                return Lang::Zh;
            }
            if lower.starts_with("en") {
                return Lang::En;
            }
        }
    }
    Lang::Zh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_pref_roundtrip_and_pick() {
        assert_eq!(LanguagePref::from_str_lossy("zh"), LanguagePref::Zh);
        assert_eq!(LanguagePref::from_str_lossy("EN-US"), LanguagePref::En);
        assert_eq!(LanguagePref::from_str_lossy("auto"), LanguagePref::Auto);
        assert_eq!(Lang::Zh.pick("压缩", "Compress"), "压缩");
        assert_eq!(Lang::En.pick("压缩", "Compress"), "Compress");
        assert_eq!(LanguagePref::Auto.resolve(Lang::En), Lang::En);
    }
}
