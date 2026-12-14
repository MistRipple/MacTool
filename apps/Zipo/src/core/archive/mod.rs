use mistkit::filesystem::{Stage, publish};
mod rar_backend;
mod sevenz_backend;
mod tar_backend;
mod zip_backend;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::core::formats::ArchiveFormat;
use crate::core::model::{
    ArchiveEntry, ArchiveError, ArchiveListing, CompressOptions, CompressResult, ExtractMode,
    ExtractOptions, ExtractResult, ProgressUpdate,
};
use crate::core::safety::{DEFAULT_MAX_EXTRACT_BYTES, is_macos_metadata_path, unique_output_path};

// Bound the owned directory model across all readers. The native archive
// decoder may keep its own index, so reject expensive declared counts before
// reserving a second vector. Never expose a partial listing to Smart Extract.
const DIRECTORY_BUDGET: usize = 256 * 1024 * 1024;
struct Directory {
    items: Vec<ArchiveEntry>,
    strings: usize,
}
impl Directory {
    fn limit() -> ArchiveError {
        ArchiveError::Format(
            "归档目录元数据超过 256 MiB / Archive directory exceeds 256 MiB".into(),
        )
    }
    fn new(hint: usize) -> Result<Self, ArchiveError> {
        if hint > DIRECTORY_BUDGET / size_of::<ArchiveEntry>() {
            return Err(Self::limit());
        }
        let mut items = Vec::new();
        items
            .try_reserve_exact(hint)
            .map_err(|e| ArchiveError::Io(e.to_string()))?;
        Ok(Self { items, strings: 0 })
    }
    fn push(&mut self, item: ArchiveEntry) -> Result<(), ArchiveError> {
        let cost = self
            .strings
            .saturating_add(item.path.capacity())
            .saturating_add(item.method.capacity());
        let max_items = DIRECTORY_BUDGET.saturating_sub(cost) / size_of::<ArchiveEntry>();
        if self.items.len() >= max_items {
            return Err(Self::limit());
        }
        if self.items.len() == self.items.capacity() {
            let next = (self.items.len() * 2).max(256).min(max_items);
            self.items
                .try_reserve_exact(next - self.items.len())
                .map_err(|e| ArchiveError::Io(e.to_string()))?;
        }
        if self.items.capacity() > max_items {
            return Err(Self::limit());
        }
        self.strings = cost;
        self.items.push(item);
        Ok(())
    }
}

#[test]
fn directory_rejects_oversized_count_and_strings_before_publishing() {
    assert!(Directory::new(usize::MAX).is_err());
    let mut dir = Directory::new(0).unwrap();
    dir.strings = DIRECTORY_BUDGET - 1;
    let err = dir.push(ArchiveEntry {
        path: "two".into(),
        is_dir: false,
        uncompressed_size: 0,
        compressed_size: 0,
        modified_unix: None,
        encrypted: false,
        method: String::new(),
        raw_index: 0,
    });
    assert!(err.is_err() && dir.items.is_empty());
}

pub type ProgressCallback<'a> = &'a mut dyn FnMut(ProgressUpdate);

pub fn list_archive(
    path: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
) -> Result<ArchiveListing, ArchiveError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ArchiveError::Cancelled);
    }
    let fmt = ArchiveFormat::from_path(path)
        .ok_or_else(|| ArchiveError::UnsupportedFormat(path.to_string_lossy().into_owned()))?;

    match fmt {
        ArchiveFormat::Zip => zip_backend::list_zip(path, password, cancel),
        ArchiveFormat::SevenZ => sevenz_backend::list_7z(path, password, cancel),
        ArchiveFormat::Rar => rar_backend::list_rar(path, password, cancel),
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarZst
        | ArchiveFormat::Gz
        | ArchiveFormat::Xz
        | ArchiveFormat::Bz2
        | ArchiveFormat::Zst => tar_backend::list_tar_or_single(path, fmt, cancel),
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

    let target_dir = resolve_extract_destination(opts, fmt, cancel)?;
    fs::create_dir_all(&opts.destination_dir)?;
    // Nothing is exposed to the destination until every backend has finished,
    // including archive CRC/password checks performed after the last entry.
    let stage = Stage::new(&opts.destination_dir)?;
    let unpacked = stage.path().join("contents");
    fs::create_dir(&unpacked)?;
    let mut effective_opts = opts.clone();
    effective_opts.destination_dir = unpacked.clone();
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

    let mut result = res?;
    if cancel.load(Ordering::Relaxed) {
        return Err(ArchiveError::Cancelled);
    }
    result.output_dir = if target_dir != opts.destination_dir {
        commit_unique(&unpacked, &target_dir)?
    } else {
        let entries = unpacked.read_dir()?.collect::<Result<Vec<_>, _>>()?;
        // Direct mode publishes independent entries into a shared directory.
        // Once visible, an entry may already have been edited. Never delete it.
        for (done, entry) in entries.iter().enumerate() {
            if let Err(e) = commit_unique(&entry.path(), &target_dir.join(entry.file_name())) {
                return Err(ArchiveError::Io(format!(
                    "已写入 {done}/{} 项 / Saved {done}/{} entries in {}. {e}",
                    entries.len(),
                    entries.len(),
                    target_dir.display()
                )));
            }
        }
        target_dir
    };
    Ok(result)
}

/// The filesystem arbitrates collisions (including case and Unicode aliases).
/// Never merge into an existing directory or follow a preexisting link.
fn commit_unique(source: &Path, desired: &Path) -> std::io::Result<PathBuf> {
    let mut candidate = desired.to_path_buf();
    for n in 2..=10001 {
        match publish(source, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let mut name = desired.file_stem().unwrap_or_default().to_os_string();
                name.push(format!(" {n}"));
                if let Some(ext) = desired.extension() {
                    name.push(".");
                    name.push(ext);
                }
                candidate = desired.with_file_name(name);
            }
            Err(err) => return Err(err),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Extracts a single entry into a dedicated temporary cache folder for Quick Look / preview.
pub fn extract_single_for_preview(
    archive_path: &Path,
    entry_path: &str,
    password: Option<&str>,
    preview_root: &Path,
    cancel: &AtomicBool,
) -> Result<PathBuf, ArchiveError> {
    fs::create_dir_all(preview_root)?;
    let mut preview = Stage::new(preview_root)?;
    let opts = ExtractOptions {
        archive_path: archive_path.to_path_buf(),
        destination_dir: preview.path().to_path_buf(),
        mode: ExtractMode::Direct,
        password: password.map(ToOwned::to_owned),
        selected_paths: Some(vec![entry_path.to_string()]),
        max_bytes: 512 * 1024 * 1024, // 512 MiB cap for single-file preview
    };
    let mut noop = |_: ProgressUpdate| {};
    let _res = extract_archive(&opts, cancel, &mut noop)?;
    let rel = crate::core::safety::sanitize_archive_path(entry_path)
        .ok_or_else(|| ArchiveError::SecurityViolation(entry_path.to_string()))?;
    let extracted = preview.path().join(rel);
    if extracted.is_file() {
        preview.preserve();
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

    // Freeze the selection before creating anything inside a source folder.
    let sources = collect_source_items(&opts.sources, opts.exclude_macos_metadata, cancel)?;
    let parent = opts
        .output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let stage = Stage::new(parent)?;
    let tmp_path = stage.path().join("archive");
    let mut staged_opts = opts.clone();
    staged_opts.output_path = tmp_path.clone();

    let res = match opts.format {
        ArchiveFormat::Zip => zip_backend::compress_zip(&staged_opts, sources, cancel, on_progress),
        ArchiveFormat::SevenZ => {
            sevenz_backend::compress_7z(&staged_opts, sources, cancel, on_progress)
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarXz
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarZst => {
            tar_backend::compress_tar(&staged_opts, sources, opts.format, cancel, on_progress)
        }
        _ => Err(ArchiveError::UnsupportedFormat(
            opts.format.display_name().to_string(),
        )),
    };

    let mut result = res?;
    if cancel.load(Ordering::Relaxed) {
        return Err(ArchiveError::Cancelled);
    }
    result.archive_bytes = fs::metadata(&tmp_path)?.len();
    result.output_path = commit_unique(&tmp_path, &opts.output_path)?;
    Ok(result)
}

fn resolve_extract_destination(
    opts: &ExtractOptions,
    fmt: ArchiveFormat,
    cancel: &AtomicBool,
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
            let listing = list_archive(&opts.archive_path, opts.password.as_deref(), cancel)?;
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

struct Sources {
    items: Vec<SourceItem>,
    total_bytes: u64,
}

fn collect_source_items(
    sources: &[PathBuf],
    exclude_macos_metadata: bool,
    cancel: &AtomicBool,
) -> Result<Sources, ArchiveError> {
    let mut items = Vec::new();
    let mut total_bytes: u64 = 0;

    for src in sources {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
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
                cancel,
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

    Ok(Sources { items, total_bytes })
}

fn walk_source_dir(
    abs_dir: &Path,
    rel_dir: &Path,
    exclude_macos_metadata: bool,
    cancel: &AtomicBool,
    out: &mut Vec<SourceItem>,
    total_bytes: &mut u64,
) -> Result<(), ArchiveError> {
    out.push(SourceItem {
        abs_path: abs_dir.to_path_buf(),
        rel_path: path_to_archive_slash(rel_dir),
        is_dir: true,
        size: 0,
    });

    let mut entries = Vec::new();
    for entry in fs::read_dir(abs_dir)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        entries.push(entry?);
    }
    entries.sort_by(|a, b| {
        natord::compare(
            &a.file_name().to_string_lossy(),
            &b.file_name().to_string_lossy(),
        )
    });

    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        let child_abs = entry.path();
        let child_rel = rel_dir.join(entry.file_name());
        if exclude_macos_metadata && is_macos_metadata_path(&child_rel) {
            continue;
        }
        let meta = fs::symlink_metadata(&child_abs)?;
        if meta.is_dir() {
            walk_source_dir(
                &child_abs,
                &child_rel,
                exclude_macos_metadata,
                cancel,
                out,
                total_bytes,
            )?;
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
    let first = sources
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("Archive"));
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
