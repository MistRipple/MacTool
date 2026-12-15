//! Pure-Rust settings model & JSON persistence using `serde_json::Value` (zero `serde_derive`
//! proc-macro dependency to keep macOS 27 `strip = "symbols"` builds clean).

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::{Value, json};

/// Resolved UI display language (zero-cost `Copy`, aligned with MistHub's `Lang::pick`).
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

/// User-selectable language preference (persisted in `settings.json`).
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

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh-hans" => Self::Zh,
            "en" | "en-us" => Self::En,
            _ => Self::Auto,
        }
    }

    pub fn resolve(self, system_lang: Lang) -> Lang {
        match self {
            Self::Auto => system_lang,
            Self::Zh => Lang::Zh,
            Self::En => Lang::En,
        }
    }
}

/// User-selectable Light / Dark / Auto appearance preference (persisted in `settings.json`).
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

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::Auto,
        }
    }
}

static ACTIVE_LANG: AtomicU8 = AtomicU8::new(Lang::Zh as u8);
static ACTIVE_THEME: AtomicU8 = AtomicU8::new(ThemePref::Auto as u8);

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

#[inline]
pub fn current_theme_pref() -> ThemePref {
    match ACTIVE_THEME.load(Ordering::Relaxed) {
        1 => ThemePref::Light,
        2 => ThemePref::Dark,
        _ => ThemePref::Auto,
    }
}

pub fn set_current_theme_pref(pref: ThemePref) {
    ACTIVE_THEME.store(pref as u8, Ordering::Relaxed);
}

/// macOS Carbon / NSEvent virtual keycode + modifier mask for global shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    /// macOS virtual key code (e.g., 0 = A, 1 = S, 37 = L, 15 = R, 122 = F1).
    pub key_code: u32,
    pub command: bool,
    pub option: bool,
    pub control: bool,
    pub shift: bool,
}

impl HotkeySpec {
    pub const fn new(
        key_code: u32,
        command: bool,
        option: bool,
        control: bool,
        shift: bool,
    ) -> Self {
        Self {
            key_code,
            command,
            option,
            control,
            shift,
        }
    }

    /// Carbon modifier bitmask (`cmdKey = 1<<8`, `shiftKey = 1<<9`, `optionKey = 1<<11`, `controlKey = 1<<12`).
    pub fn carbon_modifiers(self) -> u32 {
        let mut mask = 0u32;
        if self.command {
            mask |= 1 << 8;
        }
        if self.shift {
            mask |= 1 << 9;
        }
        if self.option {
            mask |= 1 << 11;
        }
        if self.control {
            mask |= 1 << 12;
        }
        mask
    }

    pub fn display_string(self) -> String {
        let mut s = String::new();
        if self.control {
            s.push('⌃');
        }
        if self.option {
            s.push('⌥');
        }
        if self.shift {
            s.push('⇧');
        }
        if self.command {
            s.push('⌘');
        }
        let label = keycode_label(self.key_code);
        s.push_str(label);
        if label == "Key" {
            s.push_str(&format!(" {}", self.key_code));
        }
        s
    }

    fn to_json(self) -> Value {
        json!({
            "key_code": self.key_code,
            "command": self.command,
            "option": self.option,
            "control": self.control,
            "shift": self.shift,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let spec = Self {
            key_code: u32::try_from(obj.get("key_code")?.as_u64()?).ok()?,
            command: obj.get("command").and_then(Value::as_bool).unwrap_or(false),
            option: obj.get("option").and_then(Value::as_bool).unwrap_or(false),
            control: obj.get("control").and_then(Value::as_bool).unwrap_or(false),
            shift: obj.get("shift").and_then(Value::as_bool).unwrap_or(false),
        };
        (spec.key_code <= 127
            && (spec.command || spec.option || spec.control || is_function_keycode(spec.key_code)))
        .then_some(spec)
    }
}

pub fn is_function_keycode(code: u32) -> bool {
    matches!(
        code,
        122 | 120
            | 99
            | 118
            | 96
            | 97
            | 98
            | 100
            | 101
            | 109
            | 103
            | 111
            | 105
            | 107
            | 113
            | 106
            | 64
            | 79
            | 80
            | 90
    )
}

pub fn keycode_label(code: u32) -> &'static str {
    match code {
        0 => "A",
        1 => "S",
        2 => "D",
        3 => "F",
        4 => "H",
        5 => "G",
        6 => "Z",
        7 => "X",
        8 => "C",
        9 => "V",
        11 => "B",
        12 => "Q",
        13 => "W",
        14 => "E",
        15 => "R",
        16 => "Y",
        17 => "T",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        22 => "6",
        23 => "5",
        24 => "=",
        25 => "9",
        26 => "7",
        27 => "-",
        28 => "8",
        29 => "0",
        30 => "]",
        31 => "O",
        32 => "U",
        33 => "[",
        34 => "I",
        35 => "P",
        36 => "↩",
        37 => "L",
        38 => "J",
        39 => "'",
        40 => "K",
        41 => ";",
        42 => "\\",
        43 => ",",
        44 => "/",
        45 => "N",
        46 => "M",
        47 => ".",
        48 => "Tab",
        49 => "Space",
        50 => "`",
        51 => "⌫",
        76 => "⌤",
        115 => "Home",
        116 => "Page Up",
        117 => "⌦",
        119 => "End",
        121 => "Page Down",
        64 => "F17",
        79 => "F18",
        80 => "F19",
        90 => "F20",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        99 => "F3",
        100 => "F8",
        101 => "F9",
        103 => "F11",
        105 => "F13",
        106 => "F16",
        107 => "F14",
        109 => "F10",
        111 => "F12",
        113 => "F15",
        118 => "F4",
        120 => "F2",
        122 => "F1",
        123 => "←",
        124 => "→",
        125 => "↓",
        126 => "↑",
        _ => "Key",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportImageFormat {
    Png,
    Jpeg,
}

impl ExportImageFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("jpeg") || s.eq_ignore_ascii_case("jpg") {
            Self::Jpeg
        } else {
            Self::Png
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingFormat {
    Mp4,
    Gif,
}

impl RecordingFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("gif") {
            Self::Gif
        } else {
            Self::Mp4
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingQuality {
    Share,
    Original,
}

impl RecordingQuality {
    pub fn fps(self, format: RecordingFormat, stored_fps: u32) -> u32 {
        match (format, self) {
            (RecordingFormat::Gif, _) => stored_fps.clamp(10, 15),
            (RecordingFormat::Mp4, Self::Share) => 30,
            (RecordingFormat::Mp4, Self::Original) => stored_fps.clamp(15, 60),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Share => "share",
            Self::Original => "original",
        }
    }

    fn parse_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("original") {
            Self::Original
        } else {
            Self::Share
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapoSettings {
    pub language: LanguagePref,
    pub theme: ThemePref,

    pub hotkey_capture: HotkeySpec,
    pub hotkey_ocr: HotkeySpec,
    pub hotkey_pin_clipboard: HotkeySpec,
    pub hotkey_scroll_capture: HotkeySpec,
    pub hotkey_record: HotkeySpec,

    pub show_menu_bar_icon: bool,
    pub export_format: ExportImageFormat,
    pub jpeg_quality: f64,
    pub preserve_hdr: bool,
    pub save_directory: PathBuf,

    pub double_click_selection_copies: bool,
    pub double_click_pin_collapses: bool,
    pub auto_scroll_capture: bool,

    pub recording_format: RecordingFormat,
    pub recording_quality: RecordingQuality,
    /// Original MP4 frame rate, also used within GIF's lower frame rate limits.
    pub recording_fps: u32,
    pub recording_capture_system_audio: bool,
    pub recording_capture_microphone: bool,
    /// Codec preference for Original MP4 recordings. Share always uses H.264.
    pub recording_use_hevc: bool,

    pub auto_check_updates: bool,
}

impl Default for CapoSettings {
    fn default() -> Self {
        Self {
            language: LanguagePref::Auto,
            theme: ThemePref::Auto,

            // Option+A, Option+O, Option+S, Option+L, Option+R
            hotkey_capture: HotkeySpec::new(0, false, true, false, false),
            hotkey_ocr: HotkeySpec::new(31, false, true, false, false),
            hotkey_pin_clipboard: HotkeySpec::new(1, false, true, false, false),
            hotkey_scroll_capture: HotkeySpec::new(37, false, true, false, false),
            hotkey_record: HotkeySpec::new(15, false, true, false, false),

            show_menu_bar_icon: true,
            export_format: ExportImageFormat::Png,
            jpeg_quality: 0.92,
            preserve_hdr: false,
            save_directory: default_save_directory(),

            double_click_selection_copies: true,
            double_click_pin_collapses: true,
            auto_scroll_capture: false,

            recording_format: RecordingFormat::Mp4,
            recording_quality: RecordingQuality::Share,
            recording_fps: 60,
            recording_capture_system_audio: true,
            recording_capture_microphone: false,
            recording_use_hevc: false,

            auto_check_updates: false,
        }
    }
}

pub fn default_save_directory() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join("Desktop")
    } else {
        PathBuf::from("/tmp")
    }
}

fn settings_file_path() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|s| Path::new(s).is_absolute())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Home directory unavailable"))?;
    Ok(PathBuf::from(home).join("Library/Application Support/Capo/settings.json"))
}

impl CapoSettings {
    pub fn to_json_string(&self) -> String {
        let val = json!({
            "language": self.language.as_str(),
            "theme": self.theme.as_str(),
            "hotkey_capture": self.hotkey_capture.to_json(),
            "hotkey_ocr": self.hotkey_ocr.to_json(),
            "hotkey_pin_clipboard": self.hotkey_pin_clipboard.to_json(),
            "hotkey_scroll_capture": self.hotkey_scroll_capture.to_json(),
            "hotkey_record": self.hotkey_record.to_json(),
            "show_menu_bar_icon": self.show_menu_bar_icon,
            "export_format": self.export_format.as_str(),
            "jpeg_quality": self.jpeg_quality,
            "preserve_hdr": self.preserve_hdr,
            "save_directory": self.save_directory.to_string_lossy(),
            "double_click_selection_copies": self.double_click_selection_copies,
            "double_click_pin_collapses": self.double_click_pin_collapses,
            "auto_scroll_capture": self.auto_scroll_capture,
            "recording_format": self.recording_format.as_str(),
            "recording_quality": self.recording_quality.as_str(),
            "recording_fps": self.recording_fps,
            "recording_capture_system_audio": self.recording_capture_system_audio,
            "recording_capture_microphone": self.recording_capture_microphone,
            "recording_use_hevc": self.recording_use_hevc,
            "auto_check_updates": self.auto_check_updates,
        });
        serde_json::to_string_pretty(&val).expect("serialize settings json")
    }

    pub fn from_json_str(raw: &str) -> Self {
        let mut s = Self::default();
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw) else {
            return s;
        };

        if let Some(v) = obj.get("language").and_then(Value::as_str) {
            s.language = LanguagePref::parse_str(v);
        }
        if let Some(v) = obj.get("theme").and_then(Value::as_str) {
            s.theme = ThemePref::parse_str(v);
        }
        if let Some(hk) = obj.get("hotkey_capture").and_then(HotkeySpec::from_json) {
            s.hotkey_capture = hk;
        }
        let explicit_ocr_hotkey = obj.get("hotkey_ocr").and_then(HotkeySpec::from_json);
        if let Some(hk) = explicit_ocr_hotkey {
            s.hotkey_ocr = hk;
        }
        if let Some(hk) = obj
            .get("hotkey_pin_clipboard")
            .and_then(HotkeySpec::from_json)
        {
            s.hotkey_pin_clipboard = hk;
        }
        if let Some(hk) = obj
            .get("hotkey_scroll_capture")
            .and_then(HotkeySpec::from_json)
        {
            s.hotkey_scroll_capture = hk;
        }
        if let Some(hk) = obj.get("hotkey_record").and_then(HotkeySpec::from_json) {
            s.hotkey_record = hk;
        }
        // Upgrading from a pre-OCR-hotkey config must not collide if the user already bound ⌥O.
        if explicit_ocr_hotkey.is_none() {
            let occupied = [
                s.hotkey_capture,
                s.hotkey_pin_clipboard,
                s.hotkey_scroll_capture,
                s.hotkey_record,
            ];
            if occupied.contains(&s.hotkey_ocr) {
                let fallbacks = [
                    HotkeySpec::new(31, false, true, false, true),  // ⌥⇧O
                    HotkeySpec::new(31, false, true, true, false),  // ⌃⌥O
                    HotkeySpec::new(17, false, true, false, false), // ⌥T
                    HotkeySpec::new(17, false, true, false, true),  // ⌥⇧T
                    HotkeySpec::new(31, true, true, false, true),   // ⌥⇧⌘O
                ];
                if let Some(&alt) = fallbacks.iter().find(|cand| !occupied.contains(cand)) {
                    s.hotkey_ocr = alt;
                }
            }
        }
        if let Some(v) = obj.get("show_menu_bar_icon").and_then(Value::as_bool) {
            s.show_menu_bar_icon = v;
        }
        if let Some(v) = obj.get("export_format").and_then(Value::as_str) {
            s.export_format = ExportImageFormat::parse_str(v);
        }
        if let Some(v) = obj.get("jpeg_quality").and_then(Value::as_f64) {
            s.jpeg_quality = v.clamp(0.3, 1.0);
        }
        if let Some(v) = obj.get("preserve_hdr").and_then(Value::as_bool) {
            s.preserve_hdr = v;
        }
        if let Some(v) = obj.get("save_directory").and_then(Value::as_str)
            && !v.trim().is_empty()
        {
            s.save_directory = PathBuf::from(v);
        }
        if let Some(v) = obj
            .get("double_click_selection_copies")
            .and_then(Value::as_bool)
        {
            s.double_click_selection_copies = v;
        }
        if let Some(v) = obj
            .get("double_click_pin_collapses")
            .and_then(Value::as_bool)
        {
            s.double_click_pin_collapses = v;
        }
        if let Some(v) = obj.get("auto_scroll_capture").and_then(Value::as_bool) {
            s.auto_scroll_capture = v;
        }
        if let Some(v) = obj.get("recording_format").and_then(Value::as_str) {
            s.recording_format = RecordingFormat::parse_str(v);
        }
        if let Some(v) = obj.get("recording_quality").and_then(Value::as_str) {
            s.recording_quality = RecordingQuality::parse_str(v);
        }
        if let Some(v) = obj.get("recording_fps").and_then(Value::as_u64) {
            s.recording_fps = v.clamp(10, 60) as u32;
        }
        if let Some(v) = obj
            .get("recording_capture_system_audio")
            .and_then(Value::as_bool)
        {
            s.recording_capture_system_audio = v;
        }
        if let Some(v) = obj
            .get("recording_capture_microphone")
            .and_then(Value::as_bool)
        {
            s.recording_capture_microphone = v;
        }
        if let Some(v) = obj.get("recording_use_hevc").and_then(Value::as_bool) {
            s.recording_use_hevc = v;
        }
        if let Some(v) = obj.get("auto_check_updates").and_then(Value::as_bool) {
            s.auto_check_updates = v;
        }
        s
    }

    pub fn load() -> Self {
        match settings_file_path().and_then(fs::read_to_string) {
            Ok(raw) => Self::from_json_str(&raw),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_atomic(
            &settings_file_path()?,
            format!("{}\n", self.to_json_string()).as_bytes(),
        )
    }
}

/// Publish a complete per-user file without exposing a partially written configuration.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::sync::atomic::AtomicU64;
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let (tmp, mut file) = loop {
        let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".capo-{}-{seq}.tmp", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = file
        .write_all(bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_json_roundtrip_preserves_fields() {
        let s = CapoSettings {
            language: LanguagePref::En,
            theme: ThemePref::Light,
            export_format: ExportImageFormat::Jpeg,
            recording_format: RecordingFormat::Gif,
            recording_quality: RecordingQuality::Original,
            recording_fps: 24,
            recording_capture_system_audio: false,
            recording_capture_microphone: true,
            recording_use_hevc: true,
            hotkey_capture: HotkeySpec::new(122, false, false, false, false),
            ..CapoSettings::default()
        };
        assert_eq!(s.hotkey_capture.display_string(), "F1");
        assert_eq!(Lang::Zh.pick("中文", "English"), "中文");
        assert_eq!(Lang::En.pick("中文", "English"), "English");
        assert_eq!(LanguagePref::Auto.resolve(Lang::En), Lang::En);

        let json = s.to_json_string();
        let loaded = CapoSettings::from_json_str(&json);
        assert_eq!(loaded, s);
    }

    #[test]
    fn legacy_mp4_uses_share_without_losing_original_and_audio_preferences() {
        let s = CapoSettings::from_json_str(
            r#"{
                "recording_format": "mp4", "recording_fps": 24, "recording_use_hevc": true,
                "recording_capture_system_audio": false, "recording_capture_microphone": true
            }"#,
        );
        assert_eq!(s.recording_quality, RecordingQuality::Share);
        assert_eq!(
            s.recording_quality.fps(s.recording_format, s.recording_fps),
            30
        );
        assert_eq!(
            RecordingQuality::Original.fps(s.recording_format, s.recording_fps),
            24
        );
        assert!(s.recording_use_hevc);
        assert!(!s.recording_capture_system_audio);
        assert!(s.recording_capture_microphone);
        assert_eq!(s, CapoSettings::from_json_str(&s.to_json_string()));
    }

    #[test]
    fn legacy_gif_keeps_its_format_and_custom_rate() {
        let s = CapoSettings::from_json_str(r#"{"recording_format":"gif","recording_fps":12}"#);
        assert_eq!(s.recording_format, RecordingFormat::Gif);
        assert_eq!(
            s.recording_quality.fps(s.recording_format, s.recording_fps),
            12
        );
        assert_eq!(s, CapoSettings::from_json_str(&s.to_json_string()));
    }

    #[test]
    fn missing_and_unknown_quality_use_the_sharing_default() {
        for raw in ["{}", r#"{"recording_quality":"unknown"}"#] {
            let s = CapoSettings::from_json_str(raw);
            assert_eq!(s.recording_format, RecordingFormat::Mp4);
            assert_eq!(s.recording_quality, RecordingQuality::Share);
            assert_eq!(
                s.recording_quality.fps(s.recording_format, s.recording_fps),
                30
            );
            assert_eq!(
                RecordingQuality::Original.fps(s.recording_format, s.recording_fps),
                60
            );
            assert!(!s.recording_use_hevc);
        }
    }

    #[test]
    fn legacy_settings_avoid_colliding_with_an_existing_option_o_hotkey() {
        let default_ocr = HotkeySpec::new(31, false, true, false, false);
        assert_eq!(CapoSettings::from_json_str("{}").hotkey_ocr, default_ocr);

        let migrated = CapoSettings::from_json_str(
            r#"{"hotkey_capture":{"key_code":31,"option":true,"command":false,"control":false,"shift":false}}"#,
        );
        assert_eq!(migrated.hotkey_capture, default_ocr);
        assert_ne!(migrated.hotkey_ocr, default_ocr);

        // An explicit hotkey_ocr value is preserved even on load.
        let explicit = CapoSettings::from_json_str(
            r#"{"hotkey_ocr":{"key_code":17,"option":true,"command":false,"control":false,"shift":false}}"#,
        );
        assert_eq!(
            explicit.hotkey_ocr,
            HotkeySpec::new(17, false, true, false, false)
        );
    }
}
