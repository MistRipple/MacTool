use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::core::config::app_support_dir;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HandoffActionKind {
    Preview,
    SmartExtract,
    ExtractHere,
    ExtractTo,
    QuickCompressZip,
    CompressWithOptions,
}

impl HandoffActionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::SmartExtract => "smart_extract",
            Self::ExtractHere => "extract_here",
            Self::ExtractTo => "extract_to",
            Self::QuickCompressZip => "quick_compress_zip",
            Self::CompressWithOptions => "compress_options",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "preview" => Some(Self::Preview),
            "smart_extract" => Some(Self::SmartExtract),
            "extract_here" => Some(Self::ExtractHere),
            "extract_to" => Some(Self::ExtractTo),
            "quick_compress_zip" => Some(Self::QuickCompressZip),
            "compress_options" => Some(Self::CompressWithOptions),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAction {
    pub id: String,
    pub kind: HandoffActionKind,
    pub paths: Vec<PathBuf>,
    pub target_dir: Option<PathBuf>,
}

pub fn pending_actions_dir() -> PathBuf {
    app_support_dir().join("pending_actions")
}

/// Writes a handoff request JSON from `ZipoFinderSync.appex` for `Zipo.app` to execute.
pub fn write_pending_action(
    kind: HandoffActionKind,
    paths: &[PathBuf],
    target_dir: Option<&Path>,
) -> Result<String, String> {
    let dir = pending_actions_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建交接目录失败: {e}"))?;
    cleanup_stale_actions(&dir);

    let now_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let id = format!("{}-{}", std::process::id(), now_nanos);

    let path_strings: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let payload = json!({
        "id": id,
        "kind": kind.as_str(),
        "paths": path_strings,
        "target_dir": target_dir.map(|p| p.to_string_lossy().into_owned()),
    });

    let serialized =
        serde_json::to_string(&payload).map_err(|e| format!("序列化交接任务失败: {e}"))?;
    let file_path = dir.join(format!("{id}.json"));
    fs::write(&file_path, serialized).map_err(|e| format!("写入交接任务失败: {e}"))?;
    Ok(id)
}

/// Reads and consumes a handoff action by ID (`zipo://run?id=<id>`).
pub fn consume_pending_action(id: &str) -> Result<PendingAction, String> {
    if id.is_empty()
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("无效的交接任务 ID".to_string());
    }
    let file_path = pending_actions_dir().join(format!("{id}.json"));
    let raw = fs::read_to_string(&file_path).map_err(|e| format!("读取交接任务失败: {e}"))?;
    let _ = fs::remove_file(&file_path);

    let v: Value = serde_json::from_str(&raw).map_err(|e| format!("解析交接任务失败: {e}"))?;
    let kind_str = v
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "缺少任务类型".to_string())?;
    let kind = HandoffActionKind::from_str_lossy(kind_str)
        .ok_or_else(|| format!("未知任务类型: {kind_str}"))?;

    let paths: Vec<PathBuf> = v
        .get("paths")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();

    let target_dir = v
        .get("target_dir")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    Ok(PendingAction {
        id: id.to_string(),
        kind,
        paths,
        target_dir,
    })
}

/// Parses a `zipo://run?id=<id>` URL and returns the `<id>`.
pub fn parse_zipo_handoff_url(url_str: &str) -> Option<String> {
    let rest = url_str.strip_prefix("zipo://run?")?;
    for pair in rest.split('&') {
        if let Some(val) = pair.strip_prefix("id=")
            && !val.is_empty()
        {
            return Some(val.to_string());
        }
    }
    None
}

fn cleanup_stale_actions(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
            && let Ok(age) = now.duration_since(modified)
            && age.as_secs() > 300
        {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_handoff_url_and_roundtrips_action() {
        assert_eq!(
            parse_zipo_handoff_url("zipo://run?id=1234-5678"),
            Some("1234-5678".to_string())
        );
        assert_eq!(parse_zipo_handoff_url("https://example.com"), None);

        let id = write_pending_action(
            HandoffActionKind::SmartExtract,
            &[PathBuf::from("/tmp/a.zip")],
            Some(Path::new("/tmp")),
        )
        .unwrap();
        let consumed = consume_pending_action(&id).unwrap();
        assert_eq!(consumed.kind, HandoffActionKind::SmartExtract);
        assert_eq!(consumed.paths, vec![PathBuf::from("/tmp/a.zip")]);
        assert!(consume_pending_action(&id).is_err());
    }
}
