use std::path::{Component, Path, PathBuf};

/// Hard ceiling for uncompressed extraction size to guard against accidental decompression bombs
/// unless explicitly overridden (default: 64 GiB).
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// Sanitizes an archive entry path against Zip Slip (`../`), absolute paths, Windows drive letters,
/// and embedded NUL bytes. Returns a clean relative `PathBuf` or `None` if unsafe/empty.
pub fn sanitize_archive_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();

    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.is_empty() || s == "." || s == ".." {
                    continue;
                }
                // Reject Windows drive prefix like "C:"
                if out.as_os_str().is_empty()
                    && s.len() == 2
                    && s.as_bytes()[0].is_ascii_alphabetic()
                    && s.as_bytes()[1] == b':'
                {
                    return None;
                }
                out.push(part);
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            Component::ParentDir => {
                // Reject any `..` traversal component strictly rather than silently collapsing.
                return None;
            }
        }
    }

    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Joins a sanitized relative path onto `dest_root` and verifies the resulting path remains
/// lexically contained inside `dest_root`.
pub fn safe_join(dest_root: &Path, entry_path: &str) -> Result<PathBuf, String> {
    let rel = sanitize_archive_path(entry_path)
        .ok_or_else(|| format!("拦截不安全的归档路径（可能存在路径穿越）: {entry_path}"))?;
    let joined = dest_root.join(&rel);
    if !joined.starts_with(dest_root) {
        return Err(format!("拦截越界路径: {entry_path}"));
    }
    Ok(joined)
}

/// Returns true if a relative path is macOS Finder / resource-fork metadata that should normally
/// be skipped when creating clean cross-platform archives.
pub fn is_macos_metadata_path(path: &Path) -> bool {
    for comp in path.components() {
        if let Component::Normal(name) = comp {
            let s = name.to_string_lossy();
            if s == ".DS_Store" || s == "__MACOSX" || s.starts_with("._") {
                return true;
            }
        }
    }
    false
}

/// Computes a non-colliding sibling output path (e.g. `foo`, `foo 2`, `foo 3`).
pub fn unique_output_path(dir: &Path, stem: &str, ext: Option<&str>) -> PathBuf {
    let build = |idx: usize| -> PathBuf {
        let base = if idx == 0 {
            stem.to_string()
        } else {
            format!("{stem} {}", idx + 1)
        };
        match ext {
            Some(e) if !e.is_empty() => dir.join(format!("{base}.{e}")),
            _ => dir.join(base),
        }
    };

    for idx in 0..10_000 {
        let candidate = build(idx);
        if !candidate.exists() {
            return candidate;
        }
    }
    build(10_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_zip_slip_and_drive_prefixes() {
        assert!(sanitize_archive_path("../etc/passwd").is_none());
        assert!(sanitize_archive_path("a/../../evil.txt").is_none());
        assert!(sanitize_archive_path("C:\\Windows\\system.ini").is_none());
        assert!(sanitize_archive_path("bad\0name.txt").is_none());
        assert_eq!(
            sanitize_archive_path("/leading/slash/file.txt"),
            Some(PathBuf::from("leading/slash/file.txt"))
        );
        assert_eq!(
            sanitize_archive_path("docs\\nested\\readme.md"),
            Some(PathBuf::from("docs/nested/readme.md"))
        );
    }

    #[test]
    fn detects_macos_junk_files() {
        assert!(is_macos_metadata_path(Path::new(".DS_Store")));
        assert!(is_macos_metadata_path(Path::new("project/.DS_Store")));
        assert!(is_macos_metadata_path(Path::new("__MACOSX/foo")));
        assert!(is_macos_metadata_path(Path::new("dir/._secret.txt")));
        assert!(!is_macos_metadata_path(Path::new("dir/normal.txt")));
    }
}
