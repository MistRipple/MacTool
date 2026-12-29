pub mod brew;
pub mod catalog;
pub mod updater;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }

    pub fn from_code(code: &str) -> Self {
        if code.trim().to_ascii_lowercase().starts_with("en") {
            Lang::En
        } else {
            Lang::Zh
        }
    }

    pub fn as_code(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_speed(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec <= 0.0 {
        return "0 KB/s".to_string();
    }
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    if bytes_per_sec >= MB {
        format!("{:.1} MB/s", bytes_per_sec / MB)
    } else {
        format!("{:.0} KB/s", (bytes_per_sec / KB).max(1.0))
    }
}

pub fn format_downloads_compact(count: u64, lang: Lang) -> String {
    match lang {
        Lang::Zh => {
            if count >= 10_000 {
                format!("{:.1}万+", count as f64 / 10_000.0)
            } else {
                format!("{count}+")
            }
        }
        Lang::En => {
            if count >= 1_000 {
                format!("{:.1}k+", count as f64 / 1_000.0)
            } else {
                format!("{count}+")
            }
        }
    }
}

pub fn format_downloads(count: u64, lang: Lang) -> String {
    let num = format_downloads_compact(count, lang);
    match lang {
        Lang::Zh => format!("{num} 次下载"),
        Lang::En => format!("{num} downloads"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_file_size() {
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(1024 * 64), "64 KB");
        assert_eq!(format_file_size(2_936_012), "2.8 MB");
    }

    #[test]
    fn test_format_speed() {
        assert_eq!(format_speed(0.0), "0 KB/s");
        assert_eq!(format_speed(512.0 * 1024.0), "512 KB/s");
        assert_eq!(format_speed(4.2 * 1024.0 * 1024.0), "4.2 MB/s");
    }

    #[test]
    fn test_lang_pick() {
        assert_eq!(Lang::Zh.pick("中文", "English"), "中文");
        assert_eq!(Lang::En.pick("中文", "English"), "English");
        assert_eq!(Lang::from_code("en-US"), Lang::En);
        assert_eq!(Lang::from_code("zh-Hans"), Lang::Zh);
    }
}
