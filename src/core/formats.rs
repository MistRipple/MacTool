use std::path::Path;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ArchiveFormat {
    Zip,
    SevenZ,
    Rar,
    Tar,
    TarGz,
    TarXz,
    TarBz2,
    TarZst,
    Gz,
    Xz,
    Bz2,
    Zst,
}

impl ArchiveFormat {
    pub const CREATABLE: [ArchiveFormat; 7] = [
        ArchiveFormat::Zip,
        ArchiveFormat::SevenZ,
        ArchiveFormat::TarGz,
        ArchiveFormat::TarZst,
        ArchiveFormat::TarXz,
        ArchiveFormat::TarBz2,
        ArchiveFormat::Tar,
    ];

    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            return Some(Self::TarGz);
        }
        if name.ends_with(".tar.xz") || name.ends_with(".txz") {
            return Some(Self::TarXz);
        }
        if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") || name.ends_with(".tbz") {
            return Some(Self::TarBz2);
        }
        if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
            return Some(Self::TarZst);
        }
        let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
        match ext.as_str() {
            "zip" | "cbz" => Some(Self::Zip),
            "7z" => Some(Self::SevenZ),
            "rar" | "cbr" => Some(Self::Rar),
            "tar" => Some(Self::Tar),
            "gz" => Some(Self::Gz),
            "xz" => Some(Self::Xz),
            "bz2" => Some(Self::Bz2),
            "zst" => Some(Self::Zst),
            _ => None,
        }
    }

    pub fn is_supported_archive(path: &Path) -> bool {
        Self::from_path(path).is_some()
    }

    pub fn strip_archive_extension(path: &Path) -> String {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "archive".to_string());
        let lower = name.to_ascii_lowercase();
        for suffix in [
            ".tar.gz",
            ".tar.xz",
            ".tar.bz2",
            ".tar.zst",
            ".tgz",
            ".txz",
            ".tbz2",
            ".tbz",
            ".tzst",
            ".zip",
            ".cbz",
            ".7z",
            ".rar",
            ".cbr",
            ".tar",
            ".gz",
            ".xz",
            ".bz2",
            ".zst",
        ] {
            if lower.ends_with(suffix) && name.len() > suffix.len() {
                return name[..name.len() - suffix.len()].to_string();
            }
        }
        name
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZ => "7z",
            Self::Rar => "rar",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
            Self::TarXz => "tar.xz",
            Self::TarBz2 => "tar.bz2",
            Self::TarZst => "tar.zst",
            Self::Gz => "gz",
            Self::Xz => "xz",
            Self::Bz2 => "bz2",
            Self::Zst => "zst",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::SevenZ => "7z",
            Self::Rar => "RAR",
            Self::Tar => "TAR",
            Self::TarGz => "TAR.GZ",
            Self::TarXz => "TAR.XZ",
            Self::TarBz2 => "TAR.BZ2",
            Self::TarZst => "TAR.ZST",
            Self::Gz => "GZIP",
            Self::Xz => "XZ",
            Self::Bz2 => "BZIP2",
            Self::Zst => "ZSTD",
        }
    }

    pub const fn config_key(self) -> &'static str {
        self.extension()
    }

    pub fn from_config_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "zip" => Some(Self::Zip),
            "7z" => Some(Self::SevenZ),
            "rar" => Some(Self::Rar),
            "tar" => Some(Self::Tar),
            "tar.gz" | "tgz" => Some(Self::TarGz),
            "tar.xz" | "txz" => Some(Self::TarXz),
            "tar.bz2" | "tbz2" => Some(Self::TarBz2),
            "tar.zst" | "tzst" => Some(Self::TarZst),
            "gz" => Some(Self::Gz),
            "xz" => Some(Self::Xz),
            "bz2" => Some(Self::Bz2),
            "zst" => Some(Self::Zst),
            _ => None,
        }
    }

    pub const fn can_create(self) -> bool {
        matches!(
            self,
            Self::Zip
                | Self::SevenZ
                | Self::Tar
                | Self::TarGz
                | Self::TarXz
                | Self::TarBz2
                | Self::TarZst
        )
    }

    pub const fn can_encrypt(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZ)
    }

    pub const fn can_encrypt_headers(self) -> bool {
        matches!(self, Self::SevenZ)
    }

    pub const fn is_readonly(self) -> bool {
        !self.can_create()
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_ratio(compressed: u64, uncompressed: u64) -> String {
    if uncompressed == 0 {
        return "—".to_string();
    }
    let pct = (compressed as f64 / uncompressed as f64) * 100.0;
    format!("{pct:.0}%")
}

pub fn format_unix_timestamp(ts: Option<i64>) -> String {
    let Some(secs) = ts else {
        return "—".to_string();
    };
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(secs) else {
        return "—".to_string();
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        dt.year(),
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_compound_and_simple_extensions() {
        assert_eq!(
            ArchiveFormat::from_path(Path::new("backup.tar.gz")),
            Some(ArchiveFormat::TarGz)
        );
        assert_eq!(
            ArchiveFormat::from_path(Path::new("backup.TAR.ZST")),
            Some(ArchiveFormat::TarZst)
        );
        assert_eq!(
            ArchiveFormat::from_path(Path::new("secret.7z")),
            Some(ArchiveFormat::SevenZ)
        );
        assert_eq!(
            ArchiveFormat::from_path(Path::new("photos.rar")),
            Some(ArchiveFormat::Rar)
        );
        assert_eq!(ArchiveFormat::from_path(Path::new("notes.txt")), None);
        assert_eq!(
            ArchiveFormat::strip_archive_extension(Path::new("/tmp/project.tar.gz")),
            "project"
        );
        assert!(ArchiveFormat::SevenZ.can_encrypt_headers());
        assert!(ArchiveFormat::Zip.can_encrypt());
        assert!(!ArchiveFormat::Zip.can_encrypt_headers());
        assert!(ArchiveFormat::Rar.is_readonly());
    }
}
