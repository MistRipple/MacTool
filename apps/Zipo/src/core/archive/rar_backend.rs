use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use unrar_ng::Archive;
use unrar_ng::error::{Code as RarCode, UnrarError};

use crate::core::archive::{ProgressCallback, matches_selection};
use crate::core::formats::ArchiveFormat;
use crate::core::model::{
    ArchiveEntry, ArchiveError, ArchiveListing, ExtractOptions, ExtractResult, ProgressUpdate,
};
use crate::core::safety::safe_join;

pub fn list_rar(
    path: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
) -> Result<ArchiveListing, ArchiveError> {
    let archive_file_size = fs::metadata(path)?.len();
    let has_pw = password.is_some_and(|p| !p.is_empty());

    let archive = match password {
        Some(pw) if !pw.is_empty() => Archive::with_password(path, pw),
        _ => Archive::new(path),
    };

    let mut open = archive
        .open_for_listing()
        .map_err(|e| map_rar_err(e, has_pw))?;

    let mut entries = super::Directory::new(0)?;
    let mut has_encrypted_entries = false;
    let mut idx = 0usize;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        let Some(before_file) = open.read_header().map_err(|e| map_rar_err(e, has_pw))? else {
            break;
        };
        let header = before_file.entry();
        let raw_name = header.filename.to_string_lossy();
        let clean = raw_name.trim_matches('/').replace('\\', "/");
        if !clean.is_empty() {
            let encrypted = header.is_encrypted();
            if encrypted {
                has_encrypted_entries = true;
            }
            entries.push(ArchiveEntry {
                path: clean,
                is_dir: header.is_directory(),
                uncompressed_size: header.unpacked_size,
                compressed_size: 0,
                modified_unix: dos_u32_to_unix(header.file_time),
                encrypted,
                method: if encrypted {
                    "RAR (AES)".to_string()
                } else {
                    "RAR".to_string()
                },
                raw_index: idx,
            })?;
            idx += 1;
        }
        open = before_file.skip().map_err(|e| map_rar_err(e, has_pw))?;
    }

    Ok(ArchiveListing {
        archive_path: path.to_path_buf(),
        format: ArchiveFormat::Rar,
        archive_file_size,
        entries: entries.items,
        has_encrypted_entries,
        headers_encrypted: has_pw && has_encrypted_entries,
    })
}

pub fn extract_rar(
    opts: &ExtractOptions,
    cancel: &AtomicBool,
    on_progress: ProgressCallback<'_>,
) -> Result<ExtractResult, ArchiveError> {
    let has_pw = opts.password.as_deref().is_some_and(|p| !p.is_empty());

    // Pre-pass listing for accurate progress totals when possible.
    let (total_items, total_bytes) =
        match list_rar(&opts.archive_path, opts.password.as_deref(), cancel) {
            Ok(listing) => {
                let mut count = 0usize;
                let mut bytes = 0u64;
                for e in &listing.entries {
                    if matches_selection(&e.path, opts.selected_paths.as_deref()) {
                        count += 1;
                        bytes = bytes.saturating_add(e.uncompressed_size);
                    }
                }
                (count, bytes)
            }
            Err(ArchiveError::PasswordRequired) => return Err(ArchiveError::PasswordRequired),
            Err(ArchiveError::WrongPassword) => return Err(ArchiveError::WrongPassword),
            Err(ArchiveError::Cancelled) => return Err(ArchiveError::Cancelled),
            Err(_) => (0, 0),
        };

    let archive = match opts.password.as_deref() {
        Some(pw) if !pw.is_empty() => Archive::with_password(&opts.archive_path, pw),
        _ => Archive::new(&opts.archive_path),
    };

    let mut open = archive
        .open_for_processing()
        .map_err(|e| map_rar_err(e, has_pw))?;

    let mut completed_items = 0usize;
    let mut extracted_files = 0usize;
    let mut written_total: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }

        let Some(before_file) = open.read_header().map_err(|e| map_rar_err(e, has_pw))? else {
            break;
        };

        let clean = before_file
            .entry()
            .filename
            .to_string_lossy()
            .trim_matches('/')
            .replace('\\', "/");
        let is_dir = before_file.entry().is_directory();
        let is_encrypted = before_file.entry().is_encrypted();
        let entry_size = before_file.entry().unpacked_size;

        if clean.is_empty() || !matches_selection(&clean, opts.selected_paths.as_deref()) {
            open = before_file.skip().map_err(|e| map_rar_err(e, has_pw))?;
            continue;
        }

        if is_encrypted && !has_pw {
            return Err(ArchiveError::PasswordRequired);
        }

        let dst_path =
            safe_join(&opts.destination_dir, &clean).map_err(ArchiveError::SecurityViolation)?;

        written_total = written_total.saturating_add(entry_size);
        if written_total > opts.max_bytes {
            return Err(ArchiveError::SecurityViolation(format!(
                "RAR 解压总大小超过安全上限（{}）",
                crate::core::formats::format_bytes(opts.max_bytes)
            )));
        }

        on_progress(ProgressUpdate {
            current_item: clean.clone(),
            completed_items,
            total_items: total_items.max(completed_items + 1),
            completed_bytes: written_total.saturating_sub(entry_size),
            total_bytes,
        });

        if is_dir {
            fs::create_dir_all(&dst_path)?;
            open = before_file.skip().map_err(|e| map_rar_err(e, has_pw))?;
        } else {
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent)?;
            }
            // UnRAR accepts a filename. Give it a fresh, isolated directory
            // and admit only a regular, single-link result of the declared length.
            let tmp = mistkit::filesystem::Stage::new(&opts.destination_dir)?;
            let item = tmp.path().join("item");
            open = before_file
                .extract_to(&item)
                .map_err(|e| map_rar_err(e, has_pw))?;
            let meta = item.symlink_metadata()?;
            if !meta.is_file()
                || std::os::unix::fs::MetadataExt::nlink(&meta) != 1
                || meta.len() != entry_size
            {
                return Err(ArchiveError::SecurityViolation(clean));
            }
            mistkit::filesystem::publish(&item, &dst_path)?;
            extracted_files += 1;
        }
        completed_items += 1;
    }

    on_progress(ProgressUpdate {
        current_item: String::new(),
        completed_items,
        total_items: total_items.max(completed_items),
        completed_bytes: written_total,
        total_bytes: total_bytes.max(written_total),
    });

    Ok(ExtractResult {
        output_dir: opts.destination_dir.clone(),
        extracted_files,
        extracted_bytes: written_total,
    })
}

fn dos_u32_to_unix(dos: u32) -> Option<i64> {
    if dos == 0 {
        return None;
    }
    let year = (((dos >> 25) & 0x7f) + 1980) as i32;
    let month = ((dos >> 21) & 0x0f) as u8;
    let day = ((dos >> 16) & 0x1f) as u8;
    let hour = ((dos >> 11) & 0x1f) as u8;
    let minute = ((dos >> 5) & 0x3f) as u8;
    let second = ((dos & 0x1f) * 2) as u8;
    let m = time::Month::try_from(month).ok()?;
    let d = time::Date::from_calendar_date(year, m, day).ok()?;
    let t = time::Time::from_hms(hour, minute, second.min(59)).ok()?;
    Some(d.with_time(t).assume_utc().unix_timestamp())
}

fn map_rar_err(err: UnrarError, password_provided: bool) -> ArchiveError {
    match err.code {
        RarCode::MissingPassword => ArchiveError::PasswordRequired,
        RarCode::BadPassword => {
            if password_provided {
                ArchiveError::WrongPassword
            } else {
                ArchiveError::PasswordRequired
            }
        }
        RarCode::BadData if password_provided => ArchiveError::WrongPassword,
        RarCode::EOpen | RarCode::ERead | RarCode::ECreate | RarCode::EWrite => {
            ArchiveError::Io(err.to_string())
        }
        _ => ArchiveError::Format(err.to_string()),
    }
}
