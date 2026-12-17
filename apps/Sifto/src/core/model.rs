//! Compact core value types, bitflags, category taxonomy, sorting, and hotkey specs.

use std::path::PathBuf;

use crate::core::i18n::Lang;

// ---------------------------------------------------------------------------
// File Flags & Category Taxonomy (packed into 16 bits per node)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTarget {
    pub volume: String,
    pub path: PathBuf,
    pub id: FileId,
    pub dataless: bool,
    pub symlink: bool,
}
pub const FLAG_DATA_VOLUME: u16 = 1 << 5;
pub const FLAG_IS_DIR: u16 = 1 << 0;
pub const FLAG_IS_HIDDEN: u16 = 1 << 1;
pub const FLAG_IS_SYMLINK: u16 = 1 << 2;
pub const FLAG_IS_DATALESS: u16 = 1 << 3;
pub const FLAG_HAS_NON_ASCII: u16 = 1 << 4;
const CATEGORY_SHIFT: u16 = 8;
const CATEGORY_MASK: u16 = 0x0F << CATEGORY_SHIFT;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FileCategory {
    Other = 0,
    Document = 1,
    Folder = 2,
    Image = 3,
    Media = 4,
    Archive = 5,
    Code = 6,
    App = 7,
}

impl FileCategory {
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Document,
            2 => Self::Folder,
            3 => Self::Image,
            4 => Self::Media,
            5 => Self::Archive,
            6 => Self::Code,
            7 => Self::App,
            _ => Self::Other,
        }
    }

    pub const fn sf_symbol(self) -> &'static str {
        match self {
            Self::Document => "doc.text",
            Self::Folder => "folder",
            Self::Image => "photo",
            Self::Media => "film",
            Self::Archive => "archivebox",
            Self::Code => "chevron.left.forwardslash.chevron.right",
            Self::App => "app.dashed",
            Self::Other => "doc",
        }
    }

    pub const fn localized_kind(self, lang: Lang) -> &'static str {
        match self {
            Self::Document => lang.pick("文稿", "Document"),
            Self::Folder => lang.pick("文件夹", "Folder"),
            Self::Image => lang.pick("图片", "Image"),
            Self::Media => lang.pick("音视频", "Media"),
            Self::Archive => lang.pick("压缩包", "Archive"),
            Self::Code => lang.pick("源码与脚本", "Source Code"),
            Self::App => lang.pick("应用程序", "Application"),
            Self::Other => lang.pick("文件", "File"),
        }
    }
}

#[inline]
pub const fn pack_flags(
    is_dir: bool,
    is_hidden: bool,
    is_symlink: bool,
    is_dataless: bool,
    has_non_ascii: bool,
    category: FileCategory,
) -> u16 {
    let mut f = ((category as u16) & 0x0F) << CATEGORY_SHIFT;
    if is_dir {
        f |= FLAG_IS_DIR;
    }
    if is_hidden {
        f |= FLAG_IS_HIDDEN;
    }
    if is_symlink {
        f |= FLAG_IS_SYMLINK;
    }
    if is_dataless {
        f |= FLAG_IS_DATALESS;
    }
    if has_non_ascii {
        f |= FLAG_HAS_NON_ASCII;
    }
    f
}

#[inline]
pub const fn flags_category(flags: u16) -> FileCategory {
    FileCategory::from_u8(((flags & CATEGORY_MASK) >> CATEGORY_SHIFT) as u8)
}

#[inline]
pub const fn flags_is_dir(flags: u16) -> bool {
    flags & FLAG_IS_DIR != 0
}

#[inline]
pub const fn flags_is_hidden(flags: u16) -> bool {
    flags & FLAG_IS_HIDDEN != 0
}

#[inline]
pub const fn flags_is_dataless(flags: u16) -> bool {
    flags & FLAG_IS_DATALESS != 0
}

#[inline]
pub const fn flags_has_non_ascii(flags: u16) -> bool {
    flags & FLAG_HAS_NON_ASCII != 0
}

/// Extracts lowercase ASCII file extension (without leading dot, max 16 bytes) for interning.
pub fn extract_extension(name: &str, is_dir: bool) -> Option<String> {
    // Only `.app` bundles get an extension when `is_dir == true` so ordinary folders like
    // `project.v2` aren't polluted into the extension interner.
    if is_dir {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".app") && name.len() > 4 {
            return Some("app".to_string());
        }
        return None;
    }
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    let ext = &name[dot + 1..];
    if ext.len() > 16 || !ext.is_ascii() || ext.bytes().any(|b| b == b'/' || b == b' ') {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

pub fn classify_entry(ext_lower: Option<&str>, is_dir: bool) -> FileCategory {
    if is_dir {
        if ext_lower == Some("app") {
            return FileCategory::App;
        }
        return FileCategory::Folder;
    }
    let Some(ext) = ext_lower else {
        return FileCategory::Other;
    };
    match ext {
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "markdown"
        | "rtf" | "csv" | "tsv" | "pages" | "numbers" | "key" | "epub" | "mobi" | "azw3"
        | "odt" | "ods" | "odp" | "tex" | "org" | "wps" | "xmind" | "mindnode" => {
            FileCategory::Document
        }
        "png" | "jpg" | "jpeg" | "webp" | "heic" | "heif" | "gif" | "svg" | "bmp" | "tif"
        | "tiff" | "ico" | "icns" | "psd" | "ai" | "eps" | "sketch" | "fig" | "xd" | "raw"
        | "cr2" | "cr3" | "nef" | "arw" | "dng" | "avif" | "jxl" => FileCategory::Image,
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "flv" | "wmv" | "m2ts" | "mp3" | "wav"
        | "flac" | "aac" | "m4a" | "ogg" | "opus" | "wma" | "aiff" | "mid" | "midi" => {
            FileCategory::Media
        }
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst"
        | "lz4" | "dmg" | "pkg" | "iso" | "cab" | "jar" | "war" | "apk" | "ipa" => {
            FileCategory::Archive
        }
        "rs" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "m" | "mm" | "swift" | "py" | "js"
        | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "go" | "java" | "kt" | "kts" | "rb" | "php"
        | "sh" | "bash" | "zsh" | "fish" | "ps1" | "lua" | "zig" | "nim" | "dart" | "scala"
        | "clj" | "ex" | "exs" | "erl" | "hs" | "ml" | "r" | "sql" | "html" | "htm" | "css"
        | "scss" | "sass" | "less" | "vue" | "svelte" | "astro" | "json" | "jsonc" | "yaml"
        | "yml" | "toml" | "xml" | "plist" | "ini" | "conf" | "env" | "dockerfile" | "makefile"
        | "cmake" | "gradle" | "proto" | "graphql" => FileCategory::Code,
        "app" | "prefpane" | "qlgenerator" | "appex" => FileCategory::App,
        _ => FileCategory::Other,
    }
}

// ---------------------------------------------------------------------------
// Sidebar Scope, Sorting & Volume Metadata
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ScopeFilter {
    All = 0,
    Document = 1,
    Folder = 2,
    Image = 3,
    Media = 4,
    Archive = 5,
    Code = 6,
    App = 7,
}

impl ScopeFilter {
    pub const ALL_SCOPES: [ScopeFilter; 8] = [
        Self::All,
        Self::Document,
        Self::Folder,
        Self::Image,
        Self::Media,
        Self::Archive,
        Self::Code,
        Self::App,
    ];

    pub const fn from_tag(tag: isize) -> Self {
        match tag {
            1 => Self::Document,
            2 => Self::Folder,
            3 => Self::Image,
            4 => Self::Media,
            5 => Self::Archive,
            6 => Self::Code,
            7 => Self::App,
            _ => Self::All,
        }
    }

    pub const fn category(self) -> Option<FileCategory> {
        match self {
            Self::All => None,
            Self::Document => Some(FileCategory::Document),
            Self::Folder => Some(FileCategory::Folder),
            Self::Image => Some(FileCategory::Image),
            Self::Media => Some(FileCategory::Media),
            Self::Archive => Some(FileCategory::Archive),
            Self::Code => Some(FileCategory::Code),
            Self::App => Some(FileCategory::App),
        }
    }

    pub const fn sf_symbol(self) -> &'static str {
        match self {
            Self::All => "square.grid.2x2",
            Self::Document => "doc.text",
            Self::Folder => "folder",
            Self::Image => "photo",
            Self::Media => "film",
            Self::Archive => "archivebox",
            Self::Code => "chevron.left.forwardslash.chevron.right",
            Self::App => "app.dashed",
        }
    }

    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::All => lang.pick("全部文件", "All Files"),
            Self::Document => lang.pick("文档", "Documents"),
            Self::Folder => lang.pick("文件夹", "Folders"),
            Self::Image => lang.pick("图片与设计", "Images"),
            Self::Media => lang.pick("视频与音频", "Media"),
            Self::Archive => lang.pick("压缩包", "Archives"),
            Self::Code => lang.pick("源码与脚本", "Code"),
            Self::App => lang.pick("应用程序", "Applications"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SortColumn {
    Relevance = 0,
    Size = 1,
    Modified = 2,
    Name = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SortOrder {
    Asc = 0,
    Desc = 1,
}

impl SortOrder {
    pub const fn toggled(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeMeta {
    pub uuid: String,
    pub name: String,
    pub mount_point: PathBuf,
    pub online: bool,
    pub removable: bool,
    pub last_event_id: u64,
    pub indexed_at: i64,
    pub node_count: u64,
    pub skipped_permission_dirs: u32,
}

// ---------------------------------------------------------------------------
// Global Hotkey Spec (Carbon virtual key codes)
// ---------------------------------------------------------------------------

pub const MOD_CMD: u32 = 1 << 0;
pub const MOD_OPT: u32 = 1 << 1;
pub const MOD_SHIFT: u32 = 1 << 2;
pub const MOD_CTRL: u32 = 1 << 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotKeySpec {
    pub key_code: u32,
    pub modifiers: u32,
}

impl HotKeySpec {
    /// Default zero-conflict shortcut: `⌥F` (`kVK_ANSI_F = 3`).
    pub const DEFAULT_SUMMON: Self = Self {
        key_code: 3,
        modifiers: MOD_OPT,
    };

    pub const PRESETS: [(&'static str, Self); 4] = [
        (
            "⌥F",
            Self {
                key_code: 3,
                modifiers: MOD_OPT,
            },
        ),
        (
            "⌥Space",
            Self {
                key_code: 49,
                modifiers: MOD_OPT,
            },
        ),
        (
            "⌃⌥F",
            Self {
                key_code: 3,
                modifiers: MOD_CTRL | MOD_OPT,
            },
        ),
        (
            "⌘⇧E",
            Self {
                key_code: 14,
                modifiers: MOD_CMD | MOD_SHIFT,
            },
        ),
    ];

    pub fn display_string(self) -> String {
        let mut s = String::new();
        if self.modifiers & MOD_CTRL != 0 {
            s.push('⌃');
        }
        if self.modifiers & MOD_OPT != 0 {
            s.push('⌥');
        }
        if self.modifiers & MOD_SHIFT != 0 {
            s.push('⇧');
        }
        if self.modifiers & MOD_CMD != 0 {
            s.push('⌘');
        }
        s.push_str(keycode_label(self.key_code));
        s
    }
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
        31 => "O",
        32 => "U",
        34 => "I",
        35 => "P",
        37 => "L",
        38 => "J",
        40 => "K",
        45 => "N",
        46 => "M",
        49 => "Space",
        _ => "?",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_pack_and_unpack_roundtrip() {
        let f = pack_flags(false, true, false, true, true, FileCategory::Document);
        assert!(!flags_is_dir(f));
        assert!(flags_is_hidden(f));
        assert!(flags_is_dataless(f));
        assert!(flags_has_non_ascii(f));
        assert_eq!(flags_category(f), FileCategory::Document);
    }

    #[test]
    fn classifies_common_file_extensions() {
        assert_eq!(extract_extension("报销.PDF", false).as_deref(), Some("pdf"));
        assert_eq!(classify_entry(Some("pdf"), false), FileCategory::Document);
        assert_eq!(classify_entry(Some("rs"), false), FileCategory::Code);
        assert_eq!(classify_entry(Some("app"), true), FileCategory::App);
        assert_eq!(extract_extension("project.v2", true), None);
        assert_eq!(classify_entry(None, true), FileCategory::Folder);
    }
}
