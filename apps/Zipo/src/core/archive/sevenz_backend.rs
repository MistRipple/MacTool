use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{
    ArchiveEntry as SzEntry, ArchiveReader, ArchiveWriter, Error as SzError, Password,
};

use crate::core::archive::{
    ProgressCallback, Sources, copy_with_cancel_and_budget, matches_selection,
};
use crate::core::formats::ArchiveFormat;
use crate::core::model::{
    ArchiveEntry, ArchiveError, ArchiveListing, CompressOptions, CompressResult, CompressionLevel,
    EncryptionMode, ExtractOptions, ExtractResult, ProgressUpdate,
};
use crate::core::safety::safe_join;

pub fn list_7z(
    path: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
) -> Result<ArchiveListing, ArchiveError> {
    let archive_file_size = fs::metadata(path)?.len();
    let has_pw = password.is_some_and(|p| !p.is_empty());
    let pw = match password {
        Some(p) if !p.is_empty() => Password::from(p),
        _ => Password::empty(),
    };

    let reader = ArchiveReader::open(path, pw).map_err(|e| map_7z_err(e, has_pw))?;
    let archive = reader.archive();
    let headers_encrypted = has_pw && archive.is_solid;

    let mut entries = super::Directory::new(archive.files.len())?;
    let mut has_encrypted_entries = false;

    for (idx, file) in archive.files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        let clean = file.name.trim_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        let encrypted = file.is_anti_item || entry_uses_aes(archive, idx);
        if encrypted {
            has_encrypted_entries = true;
        }
        let modified_unix = if file.has_last_modified_date {
            filetime_to_unix(file.last_modified_date.into())
        } else {
            None
        };
        entries.push(ArchiveEntry {
            path: clean,
            is_dir: file.is_directory,
            uncompressed_size: file.size,
            compressed_size: 0,
            modified_unix,
            encrypted,
            method: if encrypted {
                "LZMA2 + AES-256".to_string()
            } else {
                "LZMA2".to_string()
            },
            raw_index: idx,
        })?;
    }

    Ok(ArchiveListing {
        archive_path: path.to_path_buf(),
        format: ArchiveFormat::SevenZ,
        archive_file_size,
        entries: entries.items,
        has_encrypted_entries,
        headers_encrypted,
    })
}

pub fn extract_7z(
    opts: &ExtractOptions,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<ExtractResult, ArchiveError> {
    let has_pw = opts.password.as_deref().is_some_and(|p| !p.is_empty());
    let pw = match opts.password.as_deref() {
        Some(p) if !p.is_empty() => Password::from(p),
        _ => Password::empty(),
    };

    let mut reader =
        ArchiveReader::open(&opts.archive_path, pw).map_err(|e| map_7z_err(e, has_pw))?;

    let mut total_items: usize = 0;
    let mut total_bytes: u64 = 0;
    let mut any_target_encrypted = false;
    for (idx, entry) in reader.archive().files.iter().enumerate() {
        let clean = entry.name.trim_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        if matches_selection(&clean, opts.selected_paths.as_deref()) {
            total_items += 1;
            total_bytes = total_bytes.saturating_add(entry.size);
            if entry_uses_aes(reader.archive(), idx) {
                any_target_encrypted = true;
            }
        }
    }
    if any_target_encrypted && !has_pw {
        return Err(ArchiveError::PasswordRequired);
    }

    let mut completed_items: usize = 0;
    let mut extracted_files: usize = 0;
    let mut written_total: u64 = 0;
    let mut captured_err: Option<ArchiveError> = None;

    let run_res = reader.for_each_entries(|entry, data_reader| {
        if cancel.load(Ordering::Relaxed) {
            captured_err = Some(ArchiveError::Cancelled);
            return Ok(false);
        }
        let clean = entry.name.trim_matches('/').replace('\\', "/");
        if clean.is_empty() || !matches_selection(&clean, opts.selected_paths.as_deref()) {
            return Ok(true);
        }

        let dst_path = match safe_join(&opts.destination_dir, &clean) {
            Ok(p) => p,
            Err(msg) => {
                captured_err = Some(ArchiveError::SecurityViolation(msg));
                return Ok(false);
            }
        };

        on_progress(ProgressUpdate {
            current_item: clean.clone(),
            completed_items,
            total_items,
            completed_bytes: written_total,
            total_bytes,
        });

        if entry.is_directory {
            if let Err(e) = fs::create_dir_all(&dst_path) {
                captured_err = Some(ArchiveError::Io(e.to_string()));
                return Ok(false);
            }
            completed_items += 1;
            return Ok(true);
        }

        if let Some(parent) = dst_path.parent()
            && let Err(e) = fs::create_dir_all(parent)
        {
            captured_err = Some(ArchiveError::Io(e.to_string()));
            return Ok(false);
        }

        let mut out_file = match File::create_new(&dst_path) {
            Ok(f) => f,
            Err(e) => {
                captured_err = Some(ArchiveError::Io(e.to_string()));
                return Ok(false);
            }
        };

        let mut adapter = data_reader;
        if let Err(err) = copy_with_cancel_and_budget(
            &mut adapter,
            &mut out_file,
            cancel,
            &mut written_total,
            opts.max_bytes,
        ) {
            if any_target_encrypted
                && !matches!(
                    err,
                    ArchiveError::Cancelled | ArchiveError::SecurityViolation(_)
                )
            {
                captured_err = Some(if has_pw {
                    ArchiveError::WrongPassword
                } else {
                    ArchiveError::PasswordRequired
                });
            } else {
                captured_err = Some(err);
            }
            return Ok(false);
        }

        extracted_files += 1;
        completed_items += 1;
        Ok(true)
    });

    if let Some(err) = captured_err {
        return Err(err);
    }
    if let Err(e) = run_res {
        return Err(map_7z_err(e, has_pw));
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

pub(super) fn compress_7z(
    opts: &CompressOptions,
    Sources { items, total_bytes }: Sources,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<CompressResult, ArchiveError> {
    let mut writer = ArchiveWriter::create(&opts.output_path).map_err(|e| map_7z_err(e, false))?;

    let mut methods = Vec::new();
    let password_ref = opts.password.as_deref().filter(|p| !p.is_empty());
    let encrypted = matches!(opts.encryption, EncryptionMode::Aes256) && password_ref.is_some();

    if let Some(pw) = password_ref
        && encrypted
    {
        methods.push(AesEncoderOptions::new(Password::from(pw)).into());
    }

    let lzma_level = match opts.level {
        CompressionLevel::Store => 0,
        other => other.lzma_level(),
    };
    methods.push(Lzma2Options::from_level(lzma_level).into());
    writer.set_content_methods(methods);
    if encrypted {
        writer.set_encrypt_header(opts.encrypt_headers);
    }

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

        let entry = SzEntry::from_path(&item.abs_path, item.rel_path.clone());
        if item.is_dir {
            writer
                .push_archive_entry::<std::io::Empty>(entry, None)
                .map_err(|e| map_7z_err(e, encrypted))?;
        } else {
            let file = File::open(&item.abs_path)?;
            writer
                .push_archive_entry(entry, Some(BufReader::new(file)))
                .map_err(|e| map_7z_err(e, encrypted))?;
            processed_bytes = processed_bytes.saturating_add(item.size);
            archived_files += 1;
        }
    }

    writer
        .finish()
        .map_err(|e| ArchiveError::Io(e.to_string()))?;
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

fn entry_uses_aes(archive: &sevenz_rust2::Archive, file_index: usize) -> bool {
    let Some(block_idx) = archive
        .stream_map
        .file_block_index
        .get(file_index)
        .copied()
        .flatten()
    else {
        return false;
    };
    let Some(block) = archive.blocks.get(block_idx) else {
        return false;
    };
    block
        .coders
        .iter()
        .any(|c| c.encoder_method_id() == sevenz_rust2::EncoderMethod::AES256_SHA256.id())
}

fn filetime_to_unix(ft: u64) -> Option<i64> {
    // Windows FILETIME (100ns ticks since 1601-01-01) -> Unix seconds
    const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let secs = ft / 10_000_000;
    if secs >= EPOCH_DIFF_SECS {
        Some((secs - EPOCH_DIFF_SECS) as i64)
    } else {
        None
    }
}

fn map_7z_err(err: SzError, password_provided: bool) -> ArchiveError {
    match err {
        SzError::PasswordRequired => ArchiveError::PasswordRequired,
        SzError::MaybeBadPassword(_) => {
            if password_provided {
                ArchiveError::WrongPassword
            } else {
                ArchiveError::PasswordRequired
            }
        }
        SzError::Io(io_err, _) => ArchiveError::Io(io_err.to_string()),
        other => {
            let msg = other.to_string();
            let lower = msg.to_ascii_lowercase();
            if lower.contains("password") || lower.contains("aes") || lower.contains("checksum") {
                if password_provided {
                    ArchiveError::WrongPassword
                } else {
                    ArchiveError::PasswordRequired
                }
            } else {
                ArchiveError::Format(msg)
            }
        }
    }
}
