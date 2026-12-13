use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::core::formats::ArchiveFormat;
use crate::core::i18n::LanguagePref;
use crate::core::model::{CompressionLevel, ExtractMode};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ThemePref {
    #[default]
    Auto,
    Light,
    Dark,
}

impl ThemePref {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::Auto,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FinderMenuLayout {
    #[default]
    Submenu,
    Flat,
}

impl FinderMenuLayout {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Submenu => "submenu",
            Self::Flat => "flat",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "flat" => Self::Flat,
            _ => Self::Submenu,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipoConfig {
    pub language: LanguagePref,
    pub theme: ThemePref,
    pub default_format: ArchiveFormat,
    pub default_level: CompressionLevel,
    pub default_extract_mode: ExtractMode,
    pub exclude_macos_metadata: bool,
    pub open_folder_after_extract: bool,
    pub finder_menu_layout: FinderMenuLayout,
    pub watched_paths: Vec<String>,
}

impl Default for ZipoConfig {
    fn default() -> Self {
        Self {
            language: LanguagePref::Auto,
            theme: ThemePref::Auto,
            default_format: ArchiveFormat::Zip,
            default_level: CompressionLevel::Normal,
            default_extract_mode: ExtractMode::Smart,
            exclude_macos_metadata: true,
            open_folder_after_extract: true,
            finder_menu_layout: FinderMenuLayout::Submenu,
            watched_paths: vec!["/".to_string()],
        }
    }
}

impl ZipoConfig {
    pub fn effective_watched_paths(&self) -> Vec<String> {
        if self.watched_paths.is_empty() {
            vec!["/".to_string()]
        } else {
            self.watched_paths.clone()
        }
    }

    pub fn to_json_value(&self) -> Value {
        json!({
            "schema_version": 1,
            "language": self.language.as_str(),
            "theme": self.theme.as_str(),
            "default_format": self.default_format.config_key(),
            "default_level": self.default_level.as_str(),
            "default_extract_mode": self.default_extract_mode.as_str(),
            "exclude_macos_metadata": self.exclude_macos_metadata,
            "open_folder_after_extract": self.open_folder_after_extract,
            "finder_menu_layout": self.finder_menu_layout.as_str(),
            "watched_paths": self.watched_paths,
        })
    }

    pub fn from_json_value(v: &Value) -> Self {
        let mut cfg = Self::default();
        if let Some(s) = v.get("language").and_then(Value::as_str) {
            cfg.language = LanguagePref::from_str_lossy(s);
        }
        if let Some(s) = v.get("theme").and_then(Value::as_str) {
            cfg.theme = ThemePref::from_str_lossy(s);
        }
        if let Some(s) = v.get("default_format").and_then(Value::as_str)
            && let Some(fmt) = ArchiveFormat::from_config_key(s)
            && fmt.can_create()
        {
            cfg.default_format = fmt;
        }
        if let Some(s) = v.get("default_level").and_then(Value::as_str) {
            cfg.default_level = CompressionLevel::from_str_lossy(s);
        }
        if let Some(s) = v.get("default_extract_mode").and_then(Value::as_str) {
            cfg.default_extract_mode = ExtractMode::from_str_lossy(s);
        }
        if let Some(b) = v.get("exclude_macos_metadata").and_then(Value::as_bool) {
            cfg.exclude_macos_metadata = b;
        }
        if let Some(b) = v.get("open_folder_after_extract").and_then(Value::as_bool) {
            cfg.open_folder_after_extract = b;
        }
        if let Some(s) = v.get("finder_menu_layout").and_then(Value::as_str) {
            cfg.finder_menu_layout = FinderMenuLayout::from_str_lossy(s);
        }
        if let Some(arr) = v.get("watched_paths").and_then(Value::as_array) {
            let paths: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            if !paths.is_empty() {
                cfg.watched_paths = paths;
            }
        }
        cfg
    }
}

/// Resolves the real user home directory even when called from a sandboxed `.appex` container.
pub fn real_home_dir() -> Option<PathBuf> {
    let raw = std::env::var_os("HOME")?;
    let s = raw.to_string_lossy();
    if let Some(idx) = s.find("/Library/Containers/") {
        return Some(PathBuf::from(&s[..idx]));
    }
    Some(PathBuf::from(raw))
}

pub fn app_support_dir() -> PathBuf {
    real_home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library")
        .join("Application Support")
        .join("Zipo")
}

pub fn cache_dir() -> PathBuf {
    real_home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library")
        .join("Caches")
        .join("dev.zipo.app")
}

pub fn config_path() -> PathBuf {
    app_support_dir().join("config.json")
}

pub fn load_config_from(path: &Path) -> Result<Option<ZipoConfig>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("读取配置失败: {e}"))?;
    let parsed: Value = serde_json::from_str(&raw).map_err(|e| format!("解析配置失败: {e}"))?;
    Ok(Some(ZipoConfig::from_json_value(&parsed)))
}

pub fn load_config() -> Result<Option<ZipoConfig>, String> {
    load_config_from(&config_path())
}

pub fn save_config_to(path: &Path, cfg: &ZipoConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    let serialized = serde_json::to_string_pretty(&cfg.to_json_value())
        .map_err(|e| format!("序列化配置失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serialized).map_err(|e| format!("写入临时配置失败: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("保存配置失败: {e}"))?;
    Ok(())
}

pub fn save_config(cfg: &ZipoConfig) -> Result<(), String> {
    save_config_to(&config_path(), cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_json_roundtrip() {
        let cfg = ZipoConfig {
            language: LanguagePref::En,
            theme: ThemePref::Dark,
            default_format: ArchiveFormat::SevenZ,
            default_level: CompressionLevel::Maximum,
            default_extract_mode: ExtractMode::IntoSubfolder,
            exclude_macos_metadata: false,
            open_folder_after_extract: false,
            finder_menu_layout: FinderMenuLayout::Flat,
            watched_paths: vec!["/Users/test/Desktop".to_string()],
        };
        let parsed = ZipoConfig::from_json_value(&cfg.to_json_value());
        assert_eq!(parsed, cfg);
    }
}
