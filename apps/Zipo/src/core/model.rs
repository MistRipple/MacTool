use std::fmt;
use std::path::PathBuf;

use crate::core::formats::ArchiveFormat;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// Normalized forward-slash relative path inside the archive (no leading/trailing slash).
    pub path: String,
    pub is_dir: bool,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
    pub modified_unix: Option<i64>,
    pub encrypted: bool,
    pub method: String,
    /// Optional index inside the backing archive for fast lookup.
    pub raw_index: usize,
}

impl ArchiveEntry {
    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    pub fn parent_dir(&self) -> &str {
        match self.path.rsplit_once('/') {
            Some((parent, _)) => parent,
            None => "",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ArchiveListing {
    pub archive_path: PathBuf,
    pub format: ArchiveFormat,
    pub archive_file_size: u64,
    pub entries: Vec<ArchiveEntry>,
    pub has_encrypted_entries: bool,
    pub headers_encrypted: bool,
}

impl ArchiveListing {
    pub fn file_count(&self) -> usize {
        self.entries.iter().filter(|e| !e.is_dir).count()
    }

    pub fn dir_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_dir).count()
    }

    pub fn total_uncompressed(&self) -> u64 {
        self.entries
            .iter()
            .map(|e| e.uncompressed_size)
            .fold(0, u64::saturating_add)
    }

    /// Returns whether all non-metadata top-level entries share a single common root folder.
    /// Used by Smart Extract to avoid double-nested directories (`foo/foo/`).
    pub fn single_top_level_root(&self) -> Option<String> {
        let mut root: Option<String> = None;
        for entry in &self.entries {
            let trimmed = entry.path.trim_matches('/');
            if trimmed.is_empty() {
                continue;
            }
            let first = trimmed.split('/').next().unwrap_or("");
            if first == "__MACOSX" || first == ".DS_Store" || first.starts_with("._") {
                continue;
            }
            let is_top_level_file = !trimmed.contains('/') && !entry.is_dir;
            if is_top_level_file {
                return None;
            }
            match &root {
                None => root = Some(first.to_string()),
                Some(existing) if existing == first => {}
                Some(_) => return None,
            }
        }
        root
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum EncryptionMode {
    #[default]
    None,
    Aes256,
    ZipCrypto,
}

impl EncryptionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Aes256 => "aes256",
            Self::ZipCrypto => "zipcrypto",
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CompressionLevel {
    Store,
    Fast,
    #[default]
    Normal,
    Maximum,
}

impl CompressionLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Fast => "fast",
            Self::Normal => "normal",
            Self::Maximum => "maximum",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "store" | "0" => Self::Store,
            "fast" | "1" => Self::Fast,
            "maximum" | "max" | "9" => Self::Maximum,
            _ => Self::Normal,
        }
    }

    pub const fn deflate_level(self) -> u32 {
        match self {
            Self::Store => 0,
            Self::Fast => 2,
            Self::Normal => 6,
            Self::Maximum => 9,
        }
    }

    pub const fn lzma_level(self) -> u32 {
        match self {
            Self::Store => 0,
            Self::Fast => 1,
            Self::Normal => 5,
            Self::Maximum => 7,
        }
    }

    pub const fn zstd_level(self) -> i32 {
        match self {
            Self::Store => 1,
            Self::Fast => 1,
            Self::Normal => 3,
            Self::Maximum => 9,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ExtractMode {
    #[default]
    Smart,
    Direct,
    IntoSubfolder,
}

impl ExtractMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Smart => "smart",
            Self::Direct => "direct",
            Self::IntoSubfolder => "subfolder",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "direct" => Self::Direct,
            "subfolder" | "into_subfolder" => Self::IntoSubfolder,
            _ => Self::Smart,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompressOptions {
    pub sources: Vec<PathBuf>,
    pub output_path: PathBuf,
    pub format: ArchiveFormat,
    pub level: CompressionLevel,
    pub encryption: EncryptionMode,
    pub password: Option<String>,
    pub encrypt_headers: bool,
    pub exclude_macos_metadata: bool,
}

#[derive(Clone, Debug)]
pub struct ExtractOptions {
    pub archive_path: PathBuf,
    pub destination_dir: PathBuf,
    pub mode: ExtractMode,
    pub password: Option<String>,
    /// If `Some`, only extract entries whose normalized path is in this set (or starts with a selected dir prefix).
    pub selected_paths: Option<Vec<String>>,
    pub max_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct ProgressUpdate {
    pub current_item: String,
    pub completed_items: usize,
    pub total_items: usize,
    pub completed_bytes: u64,
    pub total_bytes: u64,
}

impl ProgressUpdate {
    pub fn fraction(&self) -> f64 {
        if self.total_bytes > 0 {
            (self.completed_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        } else if self.total_items > 0 {
            (self.completed_items as f64 / self.total_items as f64).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExtractResult {
    pub output_dir: PathBuf,
    pub extracted_files: usize,
    pub extracted_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct CompressResult {
    pub output_path: PathBuf,
    pub archived_files: usize,
    pub source_bytes: u64,
    pub archive_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveError {
    PasswordRequired,
    WrongPassword,
    Cancelled,
    UnsupportedFormat(String),
    SecurityViolation(String),
    Io(String),
    Format(String),
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PasswordRequired => write!(f, "此归档已加密，需要输入密码"),
            Self::WrongPassword => write!(f, "密码不正确，请重试"),
            Self::Cancelled => write!(f, "操作已取消"),
            Self::UnsupportedFormat(s) => write!(f, "不支持的格式: {s}"),
            Self::SecurityViolation(s) => write!(f, "安全拦截: {s}"),
            Self::Io(s) => write!(f, "文件读写错误: {s}"),
            Self::Format(s) => write!(f, "归档格式错误: {s}"),
        }
    }
}

impl std::error::Error for ArchiveError {}

impl From<std::io::Error> for ArchiveError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}
