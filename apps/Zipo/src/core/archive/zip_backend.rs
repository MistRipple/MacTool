use std::fs::{self, File};
use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

use crate::core::archive::{
    ProgressCallback, Sources, copy_with_cancel_and_budget, matches_selection,
};
use crate::core::encoding::decode_archive_filename;
use crate::core::formats::ArchiveFormat;
use crate::core::model::{
    ArchiveEntry, ArchiveError, ArchiveListing, CompressOptions, CompressResult, CompressionLevel,
    EncryptionMode, ExtractOptions, ExtractResult, ProgressUpdate,
};
use crate::core::safety::safe_join;

pub fn list_zip(
    path: &Path,
    _password: Option<&str>,
    cancel: &AtomicBool,
) -> Result<ArchiveListing, ArchiveError> {
    let archive_file_size = fs::metadata(path)?.len();
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(BufReader::new(file)).map_err(map_zip_err)?;

    let mut entries = super::Directory::new(archive.len())?;
    let mut has_encrypted_entries = false;

    for i in 0..archive.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        let raw = archive.by_index_raw(i).map_err(map_zip_err)?;
        let decoded = decode_archive_filename(raw.name_raw());
        let is_dir = raw.is_dir() || decoded.ends_with('/');
        let clean = decoded.trim_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        let encrypted = raw.encrypted();
        if encrypted {
            has_encrypted_entries = true;
        }
        let modified_unix = raw.last_modified().and_then(dos_datetime_to_unix);
        entries.push(ArchiveEntry {
            path: clean,
            is_dir,
            uncompressed_size: raw.size(),
            compressed_size: raw.compressed_size(),
            modified_unix,
            encrypted,
            method: format!("{:?}", raw.compression()),
            raw_index: i,
        })?;
    }

    Ok(ArchiveListing {
        archive_path: path.to_path_buf(),
        format: ArchiveFormat::Zip,
        archive_file_size,
        entries: entries.items,
        has_encrypted_entries,
        headers_encrypted: false,
    })
}

pub fn extract_zip(
    opts: &ExtractOptions,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<ExtractResult, ArchiveError> {
    let file = File::open(&opts.archive_path)?;
    let mut archive = ZipArchive::new(BufReader::new(file)).map_err(map_zip_err)?;

    let total_entries = archive.len();
    let mut total_bytes: u64 = 0;
    let mut targets: Vec<(usize, String, bool, u64, bool)> = Vec::new();

    for i in 0..total_entries {
        let raw = archive.by_index_raw(i).map_err(map_zip_err)?;
        let decoded = decode_archive_filename(raw.name_raw());
        let is_dir = raw.is_dir() || decoded.ends_with('/');
        let clean = decoded.trim_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        if !matches_selection(&clean, opts.selected_paths.as_deref()) {
            continue;
        }
        total_bytes = total_bytes.saturating_add(raw.size());
        targets.push((i, clean, is_dir, raw.size(), raw.encrypted()));
    }

    let total_items = targets.len();
    let mut extracted_files: usize = 0;
    let mut written_total: u64 = 0;

    for (idx, (raw_idx, clean_path, is_dir, _size, encrypted)) in targets.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }

        let dst_path = safe_join(&opts.destination_dir, &clean_path)
            .map_err(ArchiveError::SecurityViolation)?;

        on_progress(ProgressUpdate {
            current_item: clean_path.clone(),
            completed_items: idx,
            total_items,
            completed_bytes: written_total,
            total_bytes,
        });

        if is_dir {
            fs::create_dir_all(&dst_path)?;
            continue;
        }

        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut entry = if encrypted {
            let Some(pw) = opts.password.as_deref().filter(|s| !s.is_empty()) else {
                return Err(ArchiveError::PasswordRequired);
            };
            match archive.by_index_decrypt(raw_idx, pw.as_bytes()) {
                Ok(entry) => entry,
                Err(ZipError::InvalidPassword) => return Err(ArchiveError::WrongPassword),
                Err(e) => return Err(map_zip_err(e)),
            }
        } else {
            archive.by_index(raw_idx).map_err(map_zip_err)?
        };

        let unix_mode = entry.unix_mode();
        let mut out_file = File::create_new(&dst_path)?;
        if let Err(err) = copy_with_cancel_and_budget(
            &mut entry,
            &mut out_file,
            cancel,
            &mut written_total,
            opts.max_bytes,
        ) {
            if encrypted
                && !matches!(
                    err,
                    ArchiveError::Cancelled | ArchiveError::SecurityViolation(_)
                )
            {
                return Err(ArchiveError::WrongPassword);
            }
            return Err(err);
        }

        if let Some(mode) = unix_mode {
            let sanitized_mode = mode & 0o777;
            if sanitized_mode != 0 {
                let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(sanitized_mode));
            }
        }
        extracted_files += 1;
    }

    on_progress(ProgressUpdate {
        current_item: String::new(),
        completed_items: total_items,
        total_items,
        completed_bytes: written_total,
        total_bytes: total_bytes.max(written_total),
    });

    Ok(ExtractResult {
        output_dir: opts.destination_dir.clone(),
        extracted_files,
        extracted_bytes: written_total,
    })
}

pub(super) fn compress_zip(
    opts: &CompressOptions,
    Sources { items, total_bytes }: Sources,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<CompressResult, ArchiveError> {
    let out_file = File::create(&opts.output_path)?;
    let mut writer = ZipWriter::new(out_file);

    let method = match opts.level {
        CompressionLevel::Store => CompressionMethod::Stored,
        _ => CompressionMethod::Deflated,
    };

    let mut base_options = SimpleFileOptions::default().compression_method(method);
    if method == CompressionMethod::Deflated {
        base_options = base_options.compression_level(Some(opts.level.deflate_level() as i64));
    }

    let password_ref = opts.password.as_deref().filter(|p| !p.is_empty());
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

        let mut file_opts = base_options;
        if let Ok(meta) = fs::metadata(&item.abs_path) {
            let mode = meta.permissions().mode() & 0o777;
            if mode != 0 {
                file_opts = file_opts.unix_permissions(mode);
            }
        }

        if item.is_dir {
            let dir_name = format!("{}/", item.rel_path.trim_end_matches('/'));
            writer
                .add_directory(dir_name, file_opts)
                .map_err(map_zip_err)?;
            continue;
        }

        if let Some(pw) = password_ref {
            file_opts = match opts.encryption {
                EncryptionMode::Aes256 | EncryptionMode::ZipCrypto => {
                    file_opts.with_aes_encryption(AesMode::Aes256, pw)
                }
                EncryptionMode::None => file_opts,
            };
        }

        writer
            .start_file(&item.rel_path, file_opts)
            .map_err(map_zip_err)?;
        let mut src_file = File::open(&item.abs_path)?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ArchiveError::Cancelled);
            }
            let n = std::io::Read::read(&mut src_file, &mut buf)?;
            if n == 0 {
                break;
            }
            std::io::Write::write_all(&mut writer, &buf[..n])?;
            processed_bytes = processed_bytes.saturating_add(n as u64);
        }
        archived_files += 1;
    }

    writer.finish().map_err(map_zip_err)?;
    let archive_bytes = fs::metadata(&opts.output_path)?.len();

    on_progress(ProgressUpdate {
        current_item: String::new(),
        completed_items: total_items,
        total_items,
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

fn dos_datetime_to_unix(dt: zip::DateTime) -> Option<i64> {
    let month = time::Month::try_from(dt.month()).ok()?;
    let date = time::Date::from_calendar_date(dt.year() as i32, month, dt.day()).ok()?;
    let t = time::Time::from_hms(dt.hour(), dt.minute(), dt.second()).ok()?;
    Some(date.with_time(t).assume_utc().unix_timestamp())
}

fn map_zip_err(err: ZipError) -> ArchiveError {
    match err {
        ZipError::InvalidPassword => ArchiveError::WrongPassword,
        ZipError::Io(e) => ArchiveError::Io(e.to_string()),
        ZipError::UnsupportedArchive(msg) => {
            if msg.to_ascii_lowercase().contains("password") {
                ArchiveError::PasswordRequired
            } else {
                ArchiveError::UnsupportedFormat(msg.to_string())
            }
        }
        other => ArchiveError::Format(other.to_string()),
    }
}
