use std::sync::atomic::{AtomicU8, Ordering};

use objc2_foundation::{NSString, NSUserDefaults};
use serde::{Deserialize, Serialize};

/// User-facing language preference persisted in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppLanguage {
    /// Follow macOS preferred system language (`AppleLanguages`).
    #[default]
    Auto,
    /// Simplified Chinese (`中文`).
    Zh,
    /// English.
    En,
}

/// Concrete resolved UI language (`1 byte`, `Copy`, zero heap allocation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

const LANG_UNSET: u8 = 0;
const LANG_ZH: u8 = 1;
const LANG_EN: u8 = 2;

static ACTIVE_LANG: AtomicU8 = AtomicU8::new(LANG_UNSET);

impl Lang {
    /// Zero-allocation bilingual text selector (modeled on MistHub's `Lang::pick`).
    #[inline]
    pub const fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }

    pub fn from_locale_tag(tag: &str) -> Self {
        let lower = tag.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Lang::Zh
        } else {
            Lang::En
        }
    }
}

impl AppLanguage {
    #[inline]
    pub fn resolve(self) -> Lang {
        match self {
            AppLanguage::Auto => detect_system_lang(),
            AppLanguage::Zh => Lang::Zh,
            AppLanguage::En => Lang::En,
        }
    }
}

/// Detects macOS system preferred language via `NSUserDefaults("AppleLanguages")`
/// (with `LC_ALL`/`LANG` fallback). Zero extra frameworks, zero blocking I/O.
pub fn detect_system_lang() -> Lang {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleLanguages");
    if let Some(arr) = defaults.stringArrayForKey(&key)
        && let Some(first) = arr.iter().next()
    {
        return Lang::from_locale_tag(&first.to_string());
    }
    for env_key in ["LC_ALL", "LANG"] {
        if let Ok(val) = std::env::var(env_key)
            && !val.trim().is_empty()
        {
            return Lang::from_locale_tag(&val);
        }
    }
    Lang::Zh
}

/// Updates the process-wide resolved UI language (lock-free 1-instruction write).
pub fn set_active_language(pref: AppLanguage) -> Lang {
    let resolved = pref.resolve();
    let encoded = match resolved {
        Lang::Zh => LANG_ZH,
        Lang::En => LANG_EN,
    };
    ACTIVE_LANG.store(encoded, Ordering::Relaxed);
    resolved
}

/// Returns the active resolved UI language (lock-free 1-instruction read).
#[inline]
pub fn active_lang() -> Lang {
    match ACTIVE_LANG.load(Ordering::Relaxed) {
        LANG_ZH => Lang::Zh,
        LANG_EN => Lang::En,
        _ => set_active_language(AppLanguage::Auto),
    }
}

/// Shorthand for `active_lang().pick(zh, en)` with zero heap allocation.
#[inline]
pub fn t<'a>(zh: &'a str, en: &'a str) -> &'a str {
    active_lang().pick(zh, en)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_pick_and_locale_parsing_work() {
        assert_eq!(Lang::Zh.pick("偏好设置", "Settings"), "偏好设置");
        assert_eq!(Lang::En.pick("偏好设置", "Settings"), "Settings");
        assert_eq!(Lang::from_locale_tag("zh-Hans-CN"), Lang::Zh);
        assert_eq!(Lang::from_locale_tag("zh_TW.UTF-8"), Lang::Zh);
        assert_eq!(Lang::from_locale_tag("en-US"), Lang::En);
        assert_eq!(Lang::from_locale_tag("ja-JP"), Lang::En);
    }

    #[test]
    fn explicit_app_language_resolves_deterministically() {
        assert_eq!(AppLanguage::Zh.resolve(), Lang::Zh);
        assert_eq!(AppLanguage::En.resolve(), Lang::En);
        assert_eq!(set_active_language(AppLanguage::En), Lang::En);
        assert_eq!(active_lang(), Lang::En);
        assert_eq!(t("关闭", "Off"), "Off");
        assert_eq!(set_active_language(AppLanguage::Zh), Lang::Zh);
        assert_eq!(active_lang(), Lang::Zh);
        assert_eq!(t("关闭", "Off"), "关闭");
    }
}
