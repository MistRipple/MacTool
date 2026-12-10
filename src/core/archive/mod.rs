pub mod rar_backend;
pub mod sevenz_backend;
pub mod tar_backend;
pub mod zip_backend;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::core::formats::ArchiveFormat;
use crate::core::model::{
    ArchiveError, ArchiveListing, CompressOptions, CompressResult, ExtractMode, ExtractOptions,
    ExtractResult, ProgressUpdate,
};
use crate::core::safety::{DEFAULT_MAX_EXTRACT_BYTES, is_macos_metadata_path, unique_output_path};

pub type ProgressCallback<'a> = &'a mut dyn FnMut(ProgressUpdate);

pub fn list_archive(path: &Path, password: Option<&str>) -> Result<ArchiveListing, ArchiveError> {
    let fmt = ArchiveFormat::from_path(path).ok_or_else(|| {
        ArchiveError::UnsupportedFormat(path.to_string_lossy().into_owned())
    })?;

    match fmt {
        ArchiveFormat::Zip => zip_backend::list_zip(path, password),
        ArchiveFormat::SevenZ => sevenz_backend::list_7z(path, password),
        ArchiveFormat::Rar => rar_backend::list_rar(path, password),
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarZst
        | ArchiveFormat::Gz
        | ArchiveFormat::Xz
        | ArchiveFormat::Bz2
        | ArchiveFormat::Zst => tar_backend::list_tar_or_single(path, fmt),
    }
}

pub fn extract_archive(
    opts: &ExtractOptions,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<ExtractResult, ArchiveError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ArchiveError::Cancelled);
    }

    let fmt = ArchiveFormat::from_path(&opts.archive_path).ok_or_else(|| {
        ArchiveError::UnsupportedFormat(opts.archive_path.to_string_lossy().into_owned())
    })?;

    let target_dir = resolve_extract_destination(opts, fmt)?;
    let created_subfolder = target_dir != opts.destination_dir && !target_dir.exists();
    fs::create_dir_all(&target_dir)?;

    let mut effective_opts = opts.clone();
    effective_opts.destination_dir = target_dir.clone();
    if effective_opts.max_bytes == 0 {
        effective_opts.max_bytes = DEFAULT_MAX_EXTRACT_BYTES;
    }

    let res = match fmt {
        ArchiveFormat::Zip => zip_backend::extract_zip(&effective_opts, cancel, on_progress),
        ArchiveFormat::SevenZ => sevenz_backend::extract_7z(&effective_opts, cancel, on_progress),
        ArchiveFormat::Rar => rar_backend::extract_rar(&effective_opts, cancel, on_progress),
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarZst
        | ArchiveFormat::Gz
        | ArchiveFormat::Xz
        | ArchiveFormat::Bz2
        | ArchiveFormat::Zst => {
            tar_backend::extract_tar_or_single(&effective_opts, fmt, cancel, on_progress)
        }
    };

    if res.is_err() && created_subfolder {
        // Remove empty newly-created subfolder if extraction failed (e.g. wrong password)
        let _ = fs::remove_dir(&target_dir);
    }
    res
}

/// Extracts a single entry into a dedicated temporary cache folder for Quick Look / preview.
pub fn extract_single_for_preview(
    archive_path: &Path,
    entry_path: &str,
    password: Option<&str>,
    preview_root: &Path,
) -> Result<PathBuf, ArchiveError> {
    fs::create_dir_all(preview_root)?;
    let cancel = AtomicBool::new(false);
    let opts = ExtractOptions {
        archive_path: archive_path.to_path_buf(),
        destination_dir: preview_root.to_path_buf(),
        mode: ExtractMode::Direct,
        password: password.map(ToOwned::to_owned),
        selected_paths: Some(vec![entry_path.to_string()]),
        max_bytes: 512 * 1024 * 1024, // 512 MiB cap for single-file preview
    };
    let mut noop = |_: ProgressUpdate| {};
    let _res = extract_archive(&opts, &cancel, &mut noop)?;
    let rel = crate::core::safety::sanitize_archive_path(entry_path)
        .ok_or_else(|| ArchiveError::SecurityViolation(entry_path.to_string()))?;
    let extracted = preview_root.join(rel);
    if extracted.exists() {
        Ok(extracted)
    } else {
        Err(ArchiveError::Io(format!("未能提取预览文件: {entry_path}")))
    }
}

pub fn compress_archive(
    opts: &CompressOptions,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<CompressResult, ArchiveError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ArchiveError::Cancelled);
    }
    if !opts.format.can_create() {
        return Err(ArchiveError::UnsupportedFormat(
            opts.format.display_name().to_string(),
        ));
    }
    if opts.sources.is_empty() {
        return Err(ArchiveError::Io("未选择任何待压缩文件".to_string()));
    }

    if let Some(parent) = opts.output_path.parent() {
        fs::create_dir_all(parent)?;
    }

    // Write to a sibling temporary path and rename atomically on success so cancelled/failed
    // compressions never leave half-written corrupted archives behind.
    let tmp_name = format!(
        ".{}.zipo-tmp-{}",
        opts.output_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "archive".to_string()),
        std::process::id()
    );
    let tmp_path = opts
        .output_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);
    let _ = fs::remove_file(&tmp_path);

    let mut staged_opts = opts.clone();
    staged_opts.output_path = tmp_path.clone();

    let res = match opts.format {
        ArchiveFormat::Zip => zip_backend::compress_zip(&staged_opts, cancel, on_progress),
        ArchiveFormat::SevenZ => sevenz_backend::compress_7z(&staged_opts, cancel, on_progress),
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarZst => {
            tar_backend::compress_tar(&staged_opts, opts.format, cancel, on_progress)
        }
        _ => Err(ArchiveError::UnsupportedFormat(
            opts.format.display_name().to_string(),
        )),
    };

    match res {
        Ok(mut result) => {
            fs::rename(&tmp_path, &opts.output_path)?;
            result.output_path = opts.output_path.clone();
            result.archive_bytes = fs::metadata(&opts.output_path)
                .map(|m| m.len())
                .unwrap_or(result.archive_bytes);
            Ok(result)
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(err)
        }
    }
}

fn resolve_extract_destination(
    opts: &ExtractOptions,
    fmt: ArchiveFormat,
) -> Result<PathBuf, ArchiveError> {
    if opts.selected_paths.is_some() || opts.mode == ExtractMode::Direct {
        return Ok(opts.destination_dir.clone());
    }

    let stem = ArchiveFormat::strip_archive_extension(&opts.archive_path);
    match opts.mode {
        ExtractMode::Direct => Ok(opts.destination_dir.clone()),
        ExtractMode::IntoSubfolder => Ok(unique_output_path(&opts.destination_dir, &stem, None)),
        ExtractMode::Smart => {
            // Single-file streams (.gz/.xz/.bz2/.zst) always extract one file directly.
            if matches!(
                fmt,
                ArchiveFormat::Gz | ArchiveFormat::Xz | ArchiveFormat::Bz2 | ArchiveFormat::Zst
            ) {
                return Ok(opts.destination_dir.clone());
            }
            let listing = list_archive(&opts.archive_path, opts.password.as_deref())?;
            if let Some(root) = listing.single_top_level_root() {
                // Single root folder inside archive -> extract directly if it won't collide,
                // otherwise place in a unique sibling directory.
                if !opts.destination_dir.join(&root).exists() {
                    Ok(opts.destination_dir.clone())
                } else {
                    Ok(unique_output_path(&opts.destination_dir, &stem, None))
                }
            } else {
                // Multiple loose files at archive root -> auto-create named subfolder.
                Ok(unique_output_path(&opts.destination_dir, &stem, None))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct SourceItem {
    pub abs_path: PathBuf,
    /// Normalized forward-slash path inside the archive.
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
}

pub fn collect_source_items(
    sources: &[PathBuf],
    exclude_macos_metadata: bool,
) -> Result<(Vec<SourceItem>, u64), ArchiveError> {
    let mut items = Vec::new();
    let mut total_bytes: u64 = 0;

    for src in sources {
        let meta = fs::symlink_metadata(src)?;
        let Some(base_name) = src.file_name() else {
            continue;
        };
        let rel_root = PathBuf::from(base_name);
        if exclude_macos_metadata && is_macos_metadata_path(&rel_root) {
            continue;
        }
        if meta.is_dir() {
            walk_source_dir(
                src,
                &rel_root,
                exclude_macos_metadata,
                &mut items,
                &mut total_bytes,
            )?;
        } else if meta.is_file() {
            let size = meta.len();
            total_bytes = total_bytes.saturating_add(size);
            items.push(SourceItem {
                abs_path: src.clone(),
                rel_path: path_to_archive_slash(&rel_root),
                is_dir: false,
                size,
            });
        }
    }

    Ok((items, total_bytes))
}

fn walk_source_dir(
    abs_dir: &Path,
    rel_dir: &Path,
    exclude_macos_metadata: bool,
    out: &mut Vec<SourceItem>,
    total_bytes: &mut u64,
) -> Result<(), ArchiveError> {
    out.push(SourceItem {
        abs_path: abs_dir.to_path_buf(),
        rel_path: path_to_archive_slash(rel_dir),
        is_dir: true,
        size: 0,
    });

    let mut entries: Vec<_> = fs::read_dir(abs_dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by(|a, b| {
        natord::compare(
            &a.file_name().to_string_lossy(),
            &b.file_name().to_string_lossy(),
        )
    });

    for entry in entries {
        let child_abs = entry.path();
        let child_rel = rel_dir.join(entry.file_name());
        if exclude_macos_metadata && is_macos_metadata_path(&child_rel) {
            continue;
        }
        let meta = fs::symlink_metadata(&child_abs)?;
        if meta.is_dir() {
            walk_source_dir(&child_abs, &child_rel, exclude_macos_metadata, out, total_bytes)?;
        } else if meta.is_file() {
            let size = meta.len();
            *total_bytes = total_bytes.saturating_add(size);
            out.push(SourceItem {
                abs_path: child_abs,
                rel_path: path_to_archive_slash(&child_rel),
                is_dir: false,
                size,
            });
        }
    }
    Ok(())
}

fn path_to_archive_slash(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub fn matches_selection(entry_path: &str, selected: Option<&[String]>) -> bool {
    let Some(list) = selected else {
        return true;
    };
    let clean = entry_path.trim_matches('/');
    list.iter().any(|sel| {
        let s = sel.trim_matches('/');
        clean == s || clean.starts_with(&format!("{s}/"))
    })
}

pub fn copy_with_cancel_and_budget<R: std::io::Read, W: std::io::Write>(
    reader: &mut R,
    writer: &mut W,
    cancel: &AtomicBool,
    written_total: &mut u64,
    max_bytes: u64,
) -> Result<u64, ArchiveError> {
    let mut buf = [0u8; 64 * 1024];
    let mut file_bytes: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        *written_total = written_total.saturating_add(n as u64);
        if *written_total > max_bytes {
            return Err(ArchiveError::SecurityViolation(format!(
                "解压总大小超过安全上限（{}）",
                crate::core::formats::format_bytes(max_bytes)
            )));
        }
        writer.write_all(&buf[..n])?;
        file_bytes += n as u64;
    }
    Ok(file_bytes)
}

pub fn suggest_output_archive_path(sources: &[PathBuf], format: ArchiveFormat) -> PathBuf {
    let first = sources.first().cloned().unwrap_or_else(|| PathBuf::from("Archive"));
    let parent = first
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = if sources.len() == 1 {
        first
            .file_stem()
            .or_else(|| first.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Archive".to_string())
    } else {
        parent
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Archive".to_string())
    };
    unique_output_path(parent, &stem, Some(format.extension()))
}
