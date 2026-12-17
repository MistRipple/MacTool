//! Zero-allocation bilingual localization (`Lang`, `LanguagePref`) and appearance preference
//! (`ThemePref`), aligned with MistRipple's native macOS HIG architecture.

use std::sync::atomic::{AtomicU8, Ordering};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LanguagePref {
    Auto = 0,
    Zh = 1,
    En = 2,
}

impl LanguagePref {
    pub const fn from_int(v: isize) -> Self {
        match v {
            1 => Self::Zh,
            2 => Self::En,
            _ => Self::Auto,
        }
    }

    pub const fn to_int(self) -> isize {
        self as isize
    }

    #[inline]
    pub const fn resolve(self, system: Lang) -> Lang {
        match self {
            Self::Auto => system,
            Self::Zh => Lang::Zh,
            Self::En => Lang::En,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ThemePref {
    Auto = 0,
    Light = 1,
    Dark = 2,
}

impl ThemePref {
    pub const fn from_int(v: isize) -> Self {
        match v {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::Auto,
        }
    }

    pub const fn to_int(self) -> isize {
        self as isize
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

/// Formats a byte count using macOS decimal (base-1000) units matching Finder.
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    const TB: f64 = 1_000_000_000_000.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats an integer with ASCII thousands commas for monospaced-digit UI columns.
pub fn format_thousands(n: u64) -> String {
    let raw = n.to_string();
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 3);
    for (idx, &ch) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch as char);
    }
    out
}

/// Formats a Unix timestamp (seconds) in compact human-friendly form (`今天 18:42`, `昨天 16:15`,
/// `12-12 09:30`, or `2025-11-04`). Missing/zero timestamps are explicitly marked `"—"`.
pub fn format_relative_timestamp(secs: i64, now_secs: i64, lang: Lang) -> String {
    if secs <= 0 {
        return "—".to_string();
    }
    let Some(t) = local_tm(secs) else {
        return "—".to_string();
    };
    let Some(now) = local_tm(now_secs) else {
        return format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            1900 + t.tm_year,
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min
        );
    };

    if t.tm_year == now.tm_year && t.tm_yday == now.tm_yday {
        return format!(
            "{} {:02}:{:02}",
            lang.pick("今天", "Today"),
            t.tm_hour,
            t.tm_min
        );
    }
    if t.tm_year == now.tm_year && t.tm_yday + 1 == now.tm_yday {
        return format!(
            "{} {:02}:{:02}",
            lang.pick("昨天", "Yesterday"),
            t.tm_hour,
            t.tm_min
        );
    }
    if t.tm_year == now.tm_year {
        format!(
            "{:02}-{:02} {:02}:{:02}",
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min
        )
    } else {
        format!(
            "{:04}-{:02}-{:02}",
            1900 + t.tm_year,
            t.tm_mon + 1,
            t.tm_mday
        )
    }
}

pub fn format_full_timestamp(secs: i64) -> String {
    if secs <= 0 {
        return "—".to_string();
    }
    let Some(t) = local_tm(secs) else {
        return "—".to_string();
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        1900 + t.tm_year,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min
    )
}

fn local_tm(secs: i64) -> Option<libc::tm> {
    let mut t = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: localtime_r writes to `t` and returns null on error.
    let ptr = unsafe { libc::localtime_r(&secs, t.as_mut_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { t.assume_init() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers_and_bytes_cleanly() {
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1_284_610), "1,284,610");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2_400_000), "2.4 MB");
        assert_eq!(format_bytes(3_500_000_000), "3.50 GB");
    }

    #[test]
    fn resolves_language_preferences() {
        assert_eq!(Lang::from_system_code("zh-Hans-CN"), Lang::Zh);
        assert_eq!(Lang::from_system_code("en-US"), Lang::En);
        assert_eq!(LanguagePref::Auto.resolve(Lang::En), Lang::En);
        assert_eq!(LanguagePref::Zh.resolve(Lang::En), Lang::Zh);
    }
}
