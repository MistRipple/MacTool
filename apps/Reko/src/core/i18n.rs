use crate::core::model::{AppLanguage, ClipKind};

/// Resolved concrete UI language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    /// Resolves `AppLanguage` into `Zh` or `En` (inspecting macOS preferred languages when `System`).
    pub fn resolve(pref: AppLanguage) -> Self {
        match pref {
            AppLanguage::ZhHans => Lang::Zh,
            AppLanguage::En => Lang::En,
            AppLanguage::System => detect_system_language(),
        }
    }

    /// Concise bilingual selector helper.
    #[inline]
    pub fn t<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }

    pub fn kind_label(self, kind: ClipKind) -> &'static str {
        match (self, kind) {
            (Lang::Zh, ClipKind::Text) => "文本",
            (Lang::Zh, ClipKind::Rtf) => "富文本",
            (Lang::Zh, ClipKind::Image) => "图片",
            (Lang::Zh, ClipKind::File) => "文件",
            (Lang::Zh, ClipKind::Link) => "链接",
            (Lang::Zh, ClipKind::Color) => "颜色",
            (Lang::En, ClipKind::Text) => "Text",
            (Lang::En, ClipKind::Rtf) => "Rich Text",
            (Lang::En, ClipKind::Image) => "Image",
            (Lang::En, ClipKind::File) => "File",
            (Lang::En, ClipKind::Link) => "Link",
            (Lang::En, ClipKind::Color) => "Color",
        }
    }

    pub fn format_relative_time(self, ts_secs: i64, now_secs: i64) -> String {
        let diff = now_secs.saturating_sub(ts_secs).max(0);
        match self {
            Lang::Zh => {
                if diff < 10 {
                    "刚刚".to_string()
                } else if diff < 60 {
                    format!("{diff} 秒前")
                } else if diff < 3600 {
                    format!("{} 分钟前", diff / 60)
                } else if diff < 86_400 {
                    format!("{} 小时前", diff / 3600)
                } else {
                    format!("{} 天前", diff / 86_400)
                }
            }
            Lang::En => {
                if diff < 10 {
                    "Just now".to_string()
                } else if diff < 60 {
                    format!("{diff}s ago")
                } else if diff < 3600 {
                    format!("{}m ago", diff / 60)
                } else if diff < 86_400 {
                    format!("{}h ago", diff / 3600)
                } else {
                    format!("{}d ago", diff / 86_400)
                }
            }
        }
    }
}

fn detect_system_language() -> Lang {
    // Check AppleLanguages via Foundation NSUserDefaults first, falling back to LANG env var.
    let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
    let key = objc2_foundation::NSString::from_str("AppleLanguages");
    if let Some(arr) = defaults.stringArrayForKey(&key)
        && let Some(first) = arr.firstObject()
    {
        let s = first.to_string().to_ascii_lowercase();
        return if s.starts_with("zh") {
            Lang::Zh
        } else {
            Lang::En
        };
    }
    match std::env::var("LANG") {
        Ok(lang) if !lang.is_empty() && !lang.to_ascii_lowercase().starts_with("zh") => Lang::En,
        _ => Lang::Zh,
    }
}
