use std::path::Path;

/// Image file extensions supported natively by macOS ImageIO.
pub const SUPPORTED_IMAGE_EXTENSIONS: &[&str] = &[
    // Common raster & modern formats
    "jpg", "jpeg", "jpe", "jfif", "png", "webp", "gif", "bmp", "dib", "tif", "tiff", "heic", "heif",
    "hif", "avif", "jxl", "ico", "icns", "jp2", "j2k", "psd", "tga", "exr", "hdr", "dds", "pbm",
    "pgm", "ppm", "pnm", // Camera RAW formats
    "dng", "cr2", "cr3", "nef", "nrw", "arw", "srf", "sr2", "orf", "raf", "rw2", "pef", "srw",
    "3fr", "rwl", "iiq", "mrw", "erf", "kdc", "dcr",
];

/// Common video file extensions supported natively with hardware decoding via macOS AVFoundation.
pub const SUPPORTED_VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "m4v"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

/// Classifies `path` as an image or video supported by Velo.
pub fn media_kind(path: &Path) -> Option<MediaKind> {
    let ext = path.extension().and_then(|e| e.to_str())?;
    if SUPPORTED_IMAGE_EXTENSIONS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
    {
        return Some(MediaKind::Image);
    }
    if SUPPORTED_VIDEO_EXTENSIONS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
    {
        return Some(MediaKind::Video);
    }
    None
}

/// Returns true if `path` has a supported image extension (case-insensitive).
pub fn is_supported_image_path(path: &Path) -> bool {
    media_kind(path) == Some(MediaKind::Image)
}

/// Returns true if `path` has a supported video extension (case-insensitive).
pub fn is_supported_video_path(path: &Path) -> bool {
    media_kind(path) == Some(MediaKind::Video)
}

/// Returns true if `path` is any photo or video supported by Velo.
pub fn is_supported_media_path(path: &Path) -> bool {
    media_kind(path).is_some()
}

/// Formats a byte count into a compact human-readable string (e.g. `2.4 MB`).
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

/// Formats a duration in seconds as `MM:SS` or `H:MM:SS`.
pub fn format_duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "00:00".to_string();
    }
    let total = seconds.floor() as u64;
    let hrs = total / 3600;
    let mins = (total % 3600) / 60;
    let secs = total % 60;
    if hrs > 0 {
        format!("{hrs}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_images_and_common_videos_case_insensitively() {
        assert_eq!(
            media_kind(Path::new("/tmp/photo.JPG")),
            Some(MediaKind::Image)
        );
        assert_eq!(
            media_kind(Path::new("/tmp/IMG_1024.HEIC")),
            Some(MediaKind::Image)
        );
        assert_eq!(
            media_kind(Path::new("/tmp/shot.cr3")),
            Some(MediaKind::Image)
        );
        assert_eq!(
            media_kind(Path::new("/tmp/clip.MP4")),
            Some(MediaKind::Video)
        );
        assert_eq!(
            media_kind(Path::new("/tmp/iphone.mov")),
            Some(MediaKind::Video)
        );
        assert_eq!(
            media_kind(Path::new("/tmp/movie.m4v")),
            Some(MediaKind::Video)
        );
        assert_eq!(media_kind(Path::new("/tmp/readme.md")), None);
        assert_eq!(media_kind(Path::new("/tmp/no_extension")), None);
        assert!(is_supported_media_path(Path::new("/tmp/clip.mp4")));
        assert!(is_supported_video_path(Path::new("/tmp/clip.mov")));
        assert!(!is_supported_image_path(Path::new("/tmp/clip.mp4")));
    }

    #[test]
    fn formats_sizes_and_durations_readably() {
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(2_500_000), "2.4 MB");
        assert_eq!(format_duration(0.0), "00:00");
        assert_eq!(format_duration(65.9), "01:05");
        assert_eq!(format_duration(3725.0), "1:02:05");
    }
}
