use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::core::model::{AppSettings, LayoutData};

pub fn app_support_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Pano")
    } else {
        PathBuf::from("/tmp/Pano")
    }
}

pub fn layout_path() -> PathBuf {
    app_support_dir().join("layout.json")
}

pub fn settings_path() -> PathBuf {
    app_support_dir().join("settings.json")
}

pub fn load_layout() -> Option<LayoutData> {
    let data = fs::read_to_string(layout_path()).ok()?;
    serde_json::from_str(&data).ok()
}

pub fn save_layout(layout: &LayoutData) -> io::Result<()> {
    write_json_atomic(&layout_path(), layout)
}

pub fn load_settings() -> AppSettings {
    fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
        .map(AppSettings::sanitized)
        .unwrap_or_default()
}

pub fn save_settings(settings: &AppSettings) -> io::Result<()> {
    write_json_atomic(&settings_path(), settings)
}

pub fn export_layout_to(path: &Path, layout: &LayoutData) -> io::Result<()> {
    write_json_atomic(path, layout)
}

pub fn import_layout_from(path: &Path) -> io::Result<LayoutData> {
    let content = fs::read_to_string(path)?;
    serde_json::from_str(&content)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("Invalid layout JSON: {e}")))
}

fn write_json_atomic<T: serde::Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let serialized = serde_json::to_string_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    fs::write(&tmp, serialized)?;
    fs::rename(&tmp, path)?;
    Ok(())
}
