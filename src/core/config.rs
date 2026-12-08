use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Distributed notification posted whenever Meno's config changes on disk.
pub const CONFIG_CHANGED_NOTIFICATION: &str = "dev.meno.app.configChanged";

/// How new-file items are presented in the Finder right-click menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuLayout {
    /// Collapsed under a single `"新建文件 ▶"` submenu (default).
    Submenu,
    /// Flattened directly into the top-level Finder context menu.
    Flat,
}

impl MenuLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Submenu => "submenu",
            Self::Flat => "flat",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "flat" => Self::Flat,
            _ => Self::Submenu,
        }
    }
}

/// Default filename style for newly created files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamingStyle {
    /// `未命名.txt`, `未命名 2.txt` (default).
    MacOS,
    /// `新建文本文档.txt`, `新建文本文档 (2).txt`.
    Windows,
}

impl NamingStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MacOS => "macos",
            Self::Windows => "windows",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "windows" => Self::Windows,
            _ => Self::MacOS,
        }
    }
}

/// Scope of directories monitored by the Finder Sync Extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchScope {
    /// Monitor `/` (all local folders, Home, Desktop, Documents, Downloads, and external volumes).
    AllLocal,
    /// Monitor only the user's home directory (`~`).
    HomeOnly,
}

impl WatchScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllLocal => "all_local",
            Self::HomeOnly => "home_only",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "home_only" => Self::HomeOnly,
            _ => Self::AllLocal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntrySource {
    /// Curated built-in or universally recognized type.
    Builtin,
    /// Automatically discovered from an installed macOS `.app`'s `CFBundleDocumentTypes`.
    Discovered,
    /// Added manually by the user (optionally with a custom template file).
    Custom,
}

impl EntrySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Discovered => "discovered",
            Self::Custom => "custom",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "discovered" => Self::Discovered,
            "custom" => Self::Custom,
            _ => Self::Builtin,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateKind {
    Empty,
    Rtf,
    Docx,
    Xlsx,
    Pptx,
    Html,
    Json,
    Xml,
    Svg,
    Shell,
    Drawio,
    CustomFile,
}

impl TemplateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Rtf => "rtf",
            Self::Docx => "docx",
            Self::Xlsx => "xlsx",
            Self::Pptx => "pptx",
            Self::Html => "html",
            Self::Json => "json",
            Self::Xml => "xml",
            Self::Svg => "svg",
            Self::Shell => "shell",
            Self::Drawio => "drawio",
            Self::CustomFile => "custom_file",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "rtf" => Self::Rtf,
            "docx" => Self::Docx,
            "xlsx" => Self::Xlsx,
            "pptx" => Self::Pptx,
            "html" => Self::Html,
            "json" => Self::Json,
            "xml" => Self::Xml,
            "svg" => Self::Svg,
            "shell" => Self::Shell,
            "drawio" => Self::Drawio,
            "custom_file" => Self::CustomFile,
            _ => Self::Empty,
        }
    }

    pub fn has_structured_template(self) -> bool {
        !matches!(self, Self::Empty)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTypeEntry {
    pub id: String,
    pub extension: String,
    pub display_name: String,
    pub windows_stem: String,
    pub enabled: bool,
    pub app_name: Option<String>,
    pub app_bundle_id: Option<String>,
    pub source: EntrySource,
    pub template_kind: TemplateKind,
    pub custom_template_filename: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenoConfig {
    pub schema_version: u32,
    pub menu_layout: MenuLayout,
    pub naming_style: NamingStyle,
    pub submenu_title: String,
    pub watch_scope: WatchScope,
    pub icloud_compat_enabled: bool,
    pub custom_watched_paths: Vec<String>,
    pub file_types: Vec<FileTypeEntry>,
}

impl Default for MenoConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            menu_layout: MenuLayout::Submenu,
            naming_style: NamingStyle::MacOS,
            submenu_title: "新建文件".to_string(),
            watch_scope: WatchScope::AllLocal,
            icloud_compat_enabled: false,
            custom_watched_paths: Vec::new(),
            file_types: Vec::new(),
        }
    }
}

impl MenoConfig {
    pub fn enabled_file_types(&self) -> Vec<&FileTypeEntry> {
        self.file_types.iter().filter(|e| e.enabled).collect()
    }

    /// Reorders `file_types[idx]` up (`delta = -1`) or down (`delta = 1`).
    /// When `only_enabled` is `true`, swaps with the nearest enabled neighbor so reordering works
    /// intuitively inside the "已启用" filter view as well as the full list.
    pub fn move_file_type(&mut self, idx: usize, move_up: bool, only_enabled: bool) -> bool {
        if idx >= self.file_types.len() {
            return false;
        }
        let target = if move_up {
            (0..idx)
                .rev()
                .find(|&i| !only_enabled || self.file_types[i].enabled)
        } else {
            ((idx + 1)..self.file_types.len())
                .find(|&i| !only_enabled || self.file_types[i].enabled)
        };
        if let Some(other) = target {
            self.file_types.swap(idx, other);
            true
        } else {
            false
        }
    }

    pub fn effective_watched_paths(&self) -> Vec<String> {
        let mut paths = match self.watch_scope {
            WatchScope::AllLocal => vec!["/".to_string()],
            WatchScope::HomeOnly => {
                if let Some(home) = real_home_dir() {
                    vec![home.to_string_lossy().to_string()]
                } else {
                    vec!["/".to_string()]
                }
            }
        };
        for p in &self.custom_watched_paths {
            let trimmed = p.trim();
            if !trimmed.is_empty() && !paths.iter().any(|existing| existing == trimmed) {
                paths.push(trimmed.to_string());
            }
        }
        paths
    }

    pub fn to_json_value(&self) -> Value {
        let items: Vec<Value> = self
            .file_types
            .iter()
            .map(|e| {
                json!({
                    "id": e.id,
                    "extension": e.extension,
                    "display_name": e.display_name,
                    "windows_stem": e.windows_stem,
                    "enabled": e.enabled,
                    "app_name": e.app_name,
                    "app_bundle_id": e.app_bundle_id,
                    "source": e.source.as_str(),
                    "template_kind": e.template_kind.as_str(),
                    "custom_template_filename": e.custom_template_filename,
                })
            })
            .collect();

        json!({
            "schema_version": self.schema_version,
            "menu_layout": self.menu_layout.as_str(),
            "naming_style": self.naming_style.as_str(),
            "submenu_title": self.submenu_title,
            "watch_scope": self.watch_scope.as_str(),
            "icloud_compat_enabled": self.icloud_compat_enabled,
            "custom_watched_paths": self.custom_watched_paths,
            "file_types": items,
        })
    }

    pub fn to_pretty_json(&self) -> String {
        serde_json::to_string_pretty(&self.to_json_value()).expect("serialize meno config")
    }

    pub fn from_json_bytes(raw: &[u8]) -> Result<Self, String> {
        let v: Value =
            serde_json::from_slice(raw).map_err(|e| format!("解析配置文件失败: {e}"))?;
        let obj = v
            .as_object()
            .ok_or_else(|| "配置文件格式无效：根节点必须为 JSON 对象".to_string())?;

        let schema_version = obj
            .get("schema_version")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1);

        let menu_layout = obj
            .get("menu_layout")
            .and_then(Value::as_str)
            .map(MenuLayout::from_str_lossy)
            .unwrap_or(MenuLayout::Submenu);

        let naming_style = obj
            .get("naming_style")
            .and_then(Value::as_str)
            .map(NamingStyle::from_str_lossy)
            .unwrap_or(NamingStyle::MacOS);

        let submenu_title = obj
            .get("submenu_title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("新建文件")
            .to_string();

        let watch_scope = obj
            .get("watch_scope")
            .and_then(Value::as_str)
            .map(WatchScope::from_str_lossy)
            .unwrap_or(WatchScope::AllLocal);

        let icloud_compat_enabled = obj
            .get("icloud_compat_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let custom_watched_paths = obj
            .get("custom_watched_paths")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let mut file_types = Vec::new();
        if let Some(arr) = obj.get("file_types").and_then(Value::as_array) {
            for item in arr {
                let Some(map) = item.as_object() else {
                    continue;
                };
                let Some(id) = map.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let Some(ext) = map.get("extension").and_then(Value::as_str) else {
                    continue;
                };
                let display_name = map
                    .get("display_name")
                    .and_then(Value::as_str)
                    .unwrap_or(ext)
                    .to_string();
                let windows_stem = map
                    .get("windows_stem")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("新建{display_name}"));
                let enabled = map
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let app_name = map
                    .get("app_name")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let app_bundle_id = map
                    .get("app_bundle_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let source = map
                    .get("source")
                    .and_then(Value::as_str)
                    .map(EntrySource::from_str_lossy)
                    .unwrap_or(EntrySource::Builtin);
                let template_kind = map
                    .get("template_kind")
                    .and_then(Value::as_str)
                    .map(TemplateKind::from_str_lossy)
                    .unwrap_or(TemplateKind::Empty);
                let custom_template_filename = map
                    .get("custom_template_filename")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);

                file_types.push(FileTypeEntry {
                    id: id.to_string(),
                    extension: ext.to_ascii_lowercase(),
                    display_name,
                    windows_stem,
                    enabled,
                    app_name,
                    app_bundle_id,
                    source,
                    template_kind,
                    custom_template_filename,
                });
            }
        }

        Ok(Self {
            schema_version,
            menu_layout,
            naming_style,
            submenu_title,
            watch_scope,
            icloud_compat_enabled,
            custom_watched_paths,
            file_types,
        })
    }
}

/// Detects whether macOS iCloud Drive "Desktop & Documents Folders" synchronization is enabled.
/// On macOS 14+, Apple suppresses `FIFinderSync` context menus on iCloud-synced Desktop/Documents.
pub fn is_icloud_desktop_synced() -> bool {
    if let Ok(out) = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.finder", "FXICloudDriveDesktop"])
        .output()
        && out.status.success()
    {
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if raw == "1" || raw.eq_ignore_ascii_case("true") || raw.eq_ignore_ascii_case("yes") {
            return true;
        }
        if raw == "0" || raw.eq_ignore_ascii_case("false") || raw.eq_ignore_ascii_case("no") {
            return false;
        }
    }

    if let Some(home) = real_home_dir() {
        let cloud_desktop = home
            .join("Library")
            .join("Mobile Documents")
            .join("com~apple~CloudDocs")
            .join("Desktop");
        if cloud_desktop.is_dir() {
            return true;
        }
    }
    false
}

/// Resolve the real user home directory even when running inside a macOS App Sandbox container
/// (`~/Library/Containers/<bundle-id>/Data`), where `$HOME` points to the container instead of `/Users/<name>`.
pub fn real_home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME") {
        let p = PathBuf::from(home);
        let s = p.to_string_lossy();
        if let Some(idx) = s.find("/Library/Containers/") {
            let real = PathBuf::from(&s[..idx]);
            if real.is_dir() {
                return Some(real);
            }
        }
        return Some(p);
    }
    None
}

/// Shared application support directory: `~/Library/Application Support/Meno`.
pub fn app_support_dir() -> PathBuf {
    real_home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library")
        .join("Application Support")
        .join("Meno")
}

/// Path to `~/Library/Application Support/Meno/config.json`.
pub fn config_file_path() -> PathBuf {
    app_support_dir().join("config.json")
}

/// Path to `~/Library/Application Support/Meno/templates`.
pub fn custom_templates_dir() -> PathBuf {
    app_support_dir().join("templates")
}

/// Load `config.json` from `path` if it exists and parses cleanly.
pub fn load_config_from_path(path: &Path) -> Option<MenoConfig> {
    let bytes = fs::read(path).ok()?;
    MenoConfig::from_json_bytes(&bytes).ok()
}

/// Atomically persist `config` to `path` (write temporary sibling + rename).
pub fn save_config_to_path(config: &MenoConfig, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    fs::write(&tmp, config.to_pretty_json()).map_err(|e| format!("写入临时配置失败: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替换配置文件失败: {e}")
    })
}

/// Load existing config or return `None` if first launch.
pub fn load_config() -> Option<MenoConfig> {
    load_config_from_path(&config_file_path())
}

/// Atomically save config to `~/Library/Application Support/Meno/config.json`.
pub fn save_config(config: &MenoConfig) -> Result<(), String> {
    save_config_to_path(config, &config_file_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_config_json() {
        let mut cfg = MenoConfig {
            menu_layout: MenuLayout::Flat,
            naming_style: NamingStyle::Windows,
            ..Default::default()
        };
        cfg.file_types.push(FileTypeEntry {
            id: "docx".to_string(),
            extension: "docx".to_string(),
            display_name: "Word 文档".to_string(),
            windows_stem: "新建 Word 文档".to_string(),
            enabled: true,
            app_name: Some("WPS Office".to_string()),
            app_bundle_id: Some("com.kingsoft.wpsoffice.mac".to_string()),
            source: EntrySource::Builtin,
            template_kind: TemplateKind::Docx,
            custom_template_filename: None,
        });

        let raw = cfg.to_pretty_json();
        let parsed = MenoConfig::from_json_bytes(raw.as_bytes()).unwrap();
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn defaults_match_user_preferences() {
        let cfg = MenoConfig::default();
        assert_eq!(cfg.menu_layout, MenuLayout::Submenu);
        assert_eq!(cfg.naming_style, NamingStyle::MacOS);
        assert_eq!(cfg.watch_scope, WatchScope::AllLocal);
    }

    #[test]
    fn reorders_both_all_and_only_enabled_items() {
        let mk = |id: &str, enabled: bool| FileTypeEntry {
            id: id.to_string(),
            extension: id.to_string(),
            display_name: id.to_string(),
            windows_stem: id.to_string(),
            enabled,
            app_name: None,
            app_bundle_id: None,
            source: EntrySource::Builtin,
            template_kind: TemplateKind::Empty,
            custom_template_filename: None,
        };
        let mut cfg = MenoConfig {
            file_types: vec![
                mk("txt", true),
                mk("rtf", false),
                mk("docx", true),
                mk("xlsx", true),
            ],
            ..Default::default()
        };

        // Moving docx (idx 2) up in only_enabled mode swaps across disabled rtf with txt (idx 0)
        assert!(cfg.move_file_type(2, true, true));
        assert_eq!(cfg.file_types[0].id, "docx");
        assert_eq!(cfg.file_types[2].id, "txt");

        // Moving txt (idx 2) down in full list swaps with xlsx (idx 3)
        assert!(cfg.move_file_type(2, false, false));
        assert_eq!(cfg.file_types[3].id, "txt");
        assert!(!cfg.move_file_type(3, false, false));
    }
}
