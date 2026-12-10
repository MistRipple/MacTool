use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use lzma_rust2::{XzOptions, XzReader, XzWriter};

use crate::core::archive::{
    ProgressCallback, collect_source_items, copy_with_cancel_and_budget, matches_selection,
};
use crate::core::encoding::decode_archive_filename;
use crate::core::formats::ArchiveFormat;
use crate::core::model::{
    ArchiveEntry, ArchiveError, ArchiveListing, CompressOptions, CompressResult, ExtractOptions,
    ExtractResult, ProgressUpdate,
};
use crate::core::safety::safe_join;

/// Streaming pure-Rust Zstd frame writer backed by `zstd-rs` (RFC 8878 concatenated frames).
struct ZstdFrameWriter<W: Write> {
    inner: W,
    compressor: zstd_rs::Compressor,
    buf: Vec<u8>,
    out_buf: Vec<u8>,
    frame_limit: usize,
}

impl<W: Write> ZstdFrameWriter<W> {
    fn new(inner: W, level: i32) -> io::Result<Self> {
        let clamped = level.clamp(zstd_rs::MIN_LEVEL, zstd_rs::MAX_LEVEL).max(1);
        let cfg = zstd_rs::CompressionConfig {
            level: clamped,
            ..zstd_rs::CompressionConfig::DEFAULT
        };
        let compressor = zstd_rs::Compressor::new(cfg)
            .map_err(|e| io::Error::other(format!("zstd init error: {e:?}")))?;
        Ok(Self {
            inner,
            compressor,
            buf: Vec::with_capacity(512 * 1024),
            out_buf: Vec::with_capacity(512 * 1024),
            frame_limit: 512 * 1024,
        })
    }

    fn flush_frame(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        self.out_buf.clear();
        self.compressor
            .compress(&self.buf, None, &mut self.out_buf)
            .map_err(|e| io::Error::other(format!("zstd compress error: {e:?}")))?;
        self.inner.write_all(&self.out_buf)?;
        self.buf.clear();
        Ok(())
    }

    fn finish(mut self) -> io::Result<W> {
        if self.buf.is_empty() {
            // Ensure at least one valid empty zstd frame if stream had 0 bytes.
            self.out_buf.clear();
            self.compressor
                .compress(&[], None, &mut self.out_buf)
                .map_err(|e| io::Error::other(format!("zstd compress error: {e:?}")))?;
            self.inner.write_all(&self.out_buf)?;
        } else {
            self.flush_frame()?;
        }
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for ZstdFrameWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut offset = 0;
        while offset < data.len() {
            let space = self.frame_limit - self.buf.len();
            let take = space.min(data.len() - offset);
            self.buf.extend_from_slice(&data[offset..offset + take]);
            offset += take;
            if self.buf.len() >= self.frame_limit {
                self.flush_frame()?;
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_frame()?;
        self.inner.flush()
    }
}

fn open_decompressed_reader(
    path: &Path,
    fmt: ArchiveFormat,
) -> Result<Box<dyn Read>, ArchiveError> {
    let file = BufReader::new(File::open(path)?);
    let reader: Box<dyn Read> = match fmt {
        ArchiveFormat::Tar => Box::new(file),
        ArchiveFormat::TarGz | ArchiveFormat::Gz => Box::new(GzDecoder::new(file)),
        ArchiveFormat::TarXz | ArchiveFormat::Xz => Box::new(XzReader::new(file, true)),
        ArchiveFormat::TarBz2 | ArchiveFormat::Bz2 => {
            Box::new(bzip2_turbo_rs::io::Decoder::new(file))
        }
        ArchiveFormat::TarZst | ArchiveFormat::Zst => {
            let dec = ruzstd::decoding::StreamingDecoder::new(file)
                .map_err(|e| ArchiveError::Format(format!("Zstd 解码初始化失败: {e}")))?;
            Box::new(dec)
        }
        _ => {
            return Err(ArchiveError::UnsupportedFormat(
                fmt.display_name().to_string(),
            ));
        }
    };
    Ok(reader)
}

pub fn list_tar_or_single(
    path: &Path,
    fmt: ArchiveFormat,
) -> Result<ArchiveListing, ArchiveError> {
    let archive_file_size = fs::metadata(path)?.len();

    if matches!(
        fmt,
        ArchiveFormat::Gz | ArchiveFormat::Xz | ArchiveFormat::Bz2 | ArchiveFormat::Zst
    ) {
        let inner_name = ArchiveFormat::strip_archive_extension(path);
        return Ok(ArchiveListing {
            archive_path: path.to_path_buf(),
            format: fmt,
            archive_file_size,
            entries: vec![ArchiveEntry {
                path: inner_name,
                is_dir: false,
                uncompressed_size: archive_file_size,
                compressed_size: archive_file_size,
                modified_unix: None,
                encrypted: false,
                method: fmt.display_name().to_string(),
                raw_index: 0,
            }],
            has_encrypted_entries: false,
            headers_encrypted: false,
        });
    }

    let reader = open_decompressed_reader(path, fmt)?;
    let mut archive = tar::Archive::new(reader);
    let mut entries = Vec::new();

    for (idx, item) in archive
        .entries()
        .map_err(|e| ArchiveError::Format(e.to_string()))?
        .enumerate()
    {
        let entry = item.map_err(|e| ArchiveError::Format(e.to_string()))?;
        let raw_bytes = entry.path_bytes();
        let decoded = decode_archive_filename(&raw_bytes);
        let clean = decoded.trim_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        let header = entry.header();
        let is_dir = header.entry_type().is_dir();
        let size = header.size().unwrap_or(0);
        let modified_unix = header.mtime().ok().map(|v| v as i64);

        entries.push(ArchiveEntry {
            path: clean,
            is_dir,
            uncompressed_size: size,
            compressed_size: 0,
            modified_unix,
            encrypted: false,
            method: fmt.display_name().to_string(),
            raw_index: idx,
        });
    }

    Ok(ArchiveListing {
        archive_path: path.to_path_buf(),
        format: fmt,
        archive_file_size,
        entries,
        has_encrypted_entries: false,
        headers_encrypted: false,
    })
}

pub fn extract_tar_or_single(
    opts: &ExtractOptions,
    fmt: ArchiveFormat,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<ExtractResult, ArchiveError> {
    if matches!(
        fmt,
        ArchiveFormat::Gz | ArchiveFormat::Xz | ArchiveFormat::Bz2 | ArchiveFormat::Zst
    ) {
        let inner_name = ArchiveFormat::strip_archive_extension(&opts.archive_path);
        let dst_path = safe_join(&opts.destination_dir, &inner_name)
            .map_err(ArchiveError::SecurityViolation)?;
        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)?;
        }
        on_progress(ProgressUpdate {
            current_item: inner_name.clone(),
            completed_items: 0,
            total_items: 1,
            completed_bytes: 0,
            total_bytes: 0,
        });
        let mut reader = open_decompressed_reader(&opts.archive_path, fmt)?;
        let mut out_file = File::create(&dst_path)?;
        let mut written_total: u64 = 0;
        if let Err(err) = copy_with_cancel_and_budget(
            &mut reader,
            &mut out_file,
            cancel,
            &mut written_total,
            opts.max_bytes,
        ) {
            let _ = fs::remove_file(&dst_path);
            return Err(err);
        }
        on_progress(ProgressUpdate {
            current_item: String::new(),
            completed_items: 1,
            total_items: 1,
            completed_bytes: written_total,
            total_bytes: written_total,
        });
        return Ok(ExtractResult {
            output_dir: opts.destination_dir.clone(),
            extracted_files: 1,
            extracted_bytes: written_total,
        });
    }

    let reader = open_decompressed_reader(&opts.archive_path, fmt)?;
    let mut archive = tar::Archive::new(reader);

    let mut extracted_files: usize = 0;
    let mut written_total: u64 = 0;
    let mut seen: usize = 0;

    for item in archive
        .entries()
        .map_err(|e| ArchiveError::Format(e.to_string()))?
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        let mut entry = item.map_err(|e| ArchiveError::Format(e.to_string()))?;
        let raw_bytes = entry.path_bytes();
        let decoded = decode_archive_filename(&raw_bytes);
        let clean = decoded.trim_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        if !matches_selection(&clean, opts.selected_paths.as_deref()) {
            continue;
        }

        let entry_type = entry.header().entry_type();
        // Guard against symlink / hardlink / device escape attacks inside untrusted tarballs.
        if entry_type.is_symlink() || entry_type.is_hard_link() || entry_type.is_character_special()
            || entry_type.is_block_special()
            || entry_type.is_fifo()
        {
            continue;
        }

        let dst_path =
            safe_join(&opts.destination_dir, &clean).map_err(ArchiveError::SecurityViolation)?;

        on_progress(ProgressUpdate {
            current_item: clean.clone(),
            completed_items: seen,
            total_items: seen + 1,
            completed_bytes: written_total,
            total_bytes: 0,
        });

        if entry_type.is_dir() {
            fs::create_dir_all(&dst_path)?;
            seen += 1;
            continue;
        }

        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mode = entry.header().mode().ok();
        let mut out_file = File::create(&dst_path)?;
        if let Err(err) = copy_with_cancel_and_budget(
            &mut entry,
            &mut out_file,
            cancel,
            &mut written_total,
            opts.max_bytes,
        ) {
            let _ = fs::remove_file(&dst_path);
            return Err(err);
        }
        if let Some(m) = mode {
            let sanitized = m & 0o777;
            if sanitized != 0 {
                let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(sanitized));
            }
        }
        extracted_files += 1;
        seen += 1;
    }

    on_progress(ProgressUpdate {
        current_item: String::new(),
        completed_items: seen,
        total_items: seen,
        completed_bytes: written_total,
        total_bytes: written_total,
    });

    Ok(ExtractResult {
        output_dir: opts.destination_dir.clone(),
        extracted_files,
        extracted_bytes: written_total,
    })
}

pub fn compress_tar(
    opts: &CompressOptions,
    fmt: ArchiveFormat,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<CompressResult, ArchiveError> {
    let (items, total_bytes) = collect_source_items(&opts.sources, opts.exclude_macos_metadata)?;
    let out_file = BufWriter::new(File::create(&opts.output_path)?);

    let (archived_files, processed_bytes) = match fmt {
        ArchiveFormat::Tar => {
            let mut builder = tar::Builder::new(out_file);
            let res = write_tar_entries(&mut builder, &items, total_bytes, cancel, on_progress)?;
            let mut inner = builder.into_inner()?;
            inner.flush()?;
            res
        }
        ArchiveFormat::TarGz => {
            let encoder = GzEncoder::new(out_file, Compression::new(opts.level.deflate_level()));
            let mut builder = tar::Builder::new(encoder);
            let res = write_tar_entries(&mut builder, &items, total_bytes, cancel, on_progress)?;
            let encoder = builder.into_inner()?;
            let mut inner = encoder.finish()?;
            inner.flush()?;
            res
        }
        ArchiveFormat::TarXz => {
            let xz_opts = XzOptions::with_preset(opts.level.lzma_level().clamp(0, 9));
            let encoder = XzWriter::new(out_file, xz_opts)?;
            let mut builder = tar::Builder::new(encoder);
            let res = write_tar_entries(&mut builder, &items, total_bytes, cancel, on_progress)?;
            let encoder = builder.into_inner()?;
            let mut inner = encoder.finish()?;
            inner.flush()?;
            res
        }
        ArchiveFormat::TarBz2 => {
            let bz_level = match opts.level {
                crate::core::model::CompressionLevel::Store
                | crate::core::model::CompressionLevel::Fast => bzip2_turbo_rs::Level::FASTEST,
                crate::core::model::CompressionLevel::Normal => bzip2_turbo_rs::Level::DEFAULT,
                crate::core::model::CompressionLevel::Maximum => bzip2_turbo_rs::Level::BEST,
            };
            let encoder = bzip2_turbo_rs::io::Encoder::new(out_file, bz_level);
            let mut builder = tar::Builder::new(encoder);
            let res = write_tar_entries(&mut builder, &items, total_bytes, cancel, on_progress)?;
            let encoder = builder.into_inner()?;
            let mut inner = encoder.finish()?;
            inner.flush()?;
            res
        }
        ArchiveFormat::TarZst => {
            let encoder = ZstdFrameWriter::new(out_file, opts.level.zstd_level())?;
            let mut builder = tar::Builder::new(encoder);
            let res = write_tar_entries(&mut builder, &items, total_bytes, cancel, on_progress)?;
            let encoder = builder.into_inner()?;
            let mut inner = encoder.finish()?;
            inner.flush()?;
            res
        }
        _ => {
            return Err(ArchiveError::UnsupportedFormat(
                fmt.display_name().to_string(),
            ));
        }
    };

    let archive_bytes = fs::metadata(&opts.output_path)?.len();
    on_progress(ProgressUpdate {
        current_item: String::new(),
        completed_items: items.len(),
        total_items: items.len(),
        completed_bytes: processed_bytes,
        total_bytes: total_bytes.max(processed_bytes),
    });

    Ok(CompressResult {
        output_path: opts.output_path.clone(),
        archived_files,
        source_bytes: processed_bytes,
        archive_bytes,
    })
}

fn write_tar_entries<W: Write>(
    builder: &mut tar::Builder<W>,
    items: &[crate::core::archive::SourceItem],
    total_bytes: u64,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<(usize, u64), ArchiveError> {
    let total_items = items.len();
    let mut archived_files: usize = 0;
    let mut processed_bytes: u64 = 0;

    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        on_progress(ProgressUpdate {
            current_item: item.rel_path.clone(),
            completed_items: idx,
            total_items,
            completed_bytes: processed_bytes,
            total_bytes,
        });

        if item.is_dir {
            builder.append_dir(&item.rel_path, &item.abs_path)?;
        } else {
            let mut file = File::open(&item.abs_path)?;
            builder.append_file(&item.rel_path, &mut file)?;
            processed_bytes = processed_bytes.saturating_add(item.size);
            archived_files += 1;
        }
    }

    Ok((archived_files, processed_bytes))
}
