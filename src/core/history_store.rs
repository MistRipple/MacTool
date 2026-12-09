use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

use super::blob_store::BlobStore;
use super::db::HistoryDb;
use super::model::{AppSettings, ensure_private_dir};

/// The index and its attachments must always belong to the same durable store.
pub fn open_history_store(root: &Path) -> Result<(HistoryDb, BlobStore), String> {
    ensure_private_dir(root).map_err(|e| e.to_string())?;
    let path = root.join("history.db");
    // An existing store requires its original schema. SQLite's usual CREATE path
    // would also accept a blank or unrelated database and orphan all old blobs.
    let db = if path.try_exists().map_err(|e| e.to_string())?
        || has_history_files(root).map_err(|e| e.to_string())?
    {
        HistoryDb::open_existing_history(&path)?
    } else {
        HistoryDb::open(&path)?
    };
    let blobs = BlobStore::new(root).map_err(|e| e.to_string())?;
    Ok((db, blobs))
}

fn has_history_files(root: &Path) -> io::Result<bool> {
    for name in ["history.db-wal", "history.db-shm", "history.db-journal"] {
        if root.join(name).try_exists()? {
            return Ok(true);
        }
    }
    for name in ["blobs", "thumbs"] {
        match fs::read_dir(root.join(name)) {
            Ok(mut entries) => {
                if entries.next().transpose()?.is_some() {
                    return Ok(true);
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

pub fn collect_unreferenced(db: &HistoryDb, blobs: &BlobStore) -> Result<(), String> {
    let _guard = blobs.lock_writes().map_err(|e| e.to_string())?;
    let live = db.referenced_attachments()?;
    blobs
        .garbage_collect(&live)
        .map_err(|e| format!("清理历史附件失败：{e}"))?;
    Ok(())
}

pub fn enforce_retention(
    db: &HistoryDb,
    blobs: &BlobStore,
    settings: &AppSettings,
) -> Result<(), String> {
    let image_budget = (settings.max_image_disk_mb as u64).saturating_mul(1024 * 1024);
    db.prune_to_limits(settings.max_items, image_budget, settings.expire_days)?;
    collect_unreferenced(db, blobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::db::NewClipInput;
    use crate::core::model::{ClipKind, OcrStatus, compute_content_hash};

    fn temporary_root(case: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "reko-{case}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        root
    }

    fn pinned_image(hash: &str) -> NewClipInput {
        NewClipInput {
            content_hash: compute_content_hash(ClipKind::Image, hash.as_bytes()),
            kind: ClipKind::Image,
            plain_text: String::new(),
            note: String::new(),
            ocr_text: String::new(),
            ocr_status: OcrStatus::NotApplicable,
            pinyin_full: String::new(),
            pinyin_initials: String::new(),
            blob_hash: Some(hash.into()),
            blob_ext: Some("png".into()),
            thumb_hash: None,
            rtf_blob_hash: None,
            file_paths: vec![],
            byte_size: 14,
            width: 1,
            height: 1,
            source_bundle_id: String::new(),
            source_app_name: String::new(),
            is_pinned: true,
            created_at: None,
            last_used_at: None,
        }
    }

    #[test]
    fn gc_waits_for_capture_commit_and_preserves_files_with_broken_references() {
        use std::sync::mpsc;
        use std::time::Duration;
        let root = temporary_root("capture-gc");
        let (db, store) = open_history_store(&root).unwrap();
        let (other_db, other_store) = open_history_store(&root).unwrap();
        std::thread::scope(|scope| {
            let guard = store.lock_writes().unwrap();
            let (hash, _) = guard.put_blob(b"new image", "png").unwrap();
            guard.put_thumb(&hash, b"thumbnail").unwrap();
            let mut image = pinned_image(&hash);
            image.thumb_hash = Some(hash.clone());
            let (entered, started) = mpsc::channel();
            let (completed, result) = mpsc::channel();
            scope.spawn(move || {
                entered.send(()).unwrap();
                completed
                    .send(collect_unreferenced(&other_db, &other_store))
                    .unwrap();
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                result.recv_timeout(Duration::from_millis(100)),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            let (id, _) = db.upsert_item(&image).unwrap();
            drop(guard);
            result
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(store.read_blob(&hash, "png").unwrap(), b"new image");
            assert_eq!(store.read_thumb(&hash).unwrap(), b"thumbnail");

            db.delete_item(id).unwrap();
            image.blob_hash = None;
            image.thumb_hash = None;
            db.upsert_item(&image).unwrap();
            assert!(collect_unreferenced(&db, &store).is_err());
            assert_eq!(store.read_blob(&hash, "png").unwrap(), b"new image");
        });
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gc_uses_exact_references_and_preserves_unmanaged_files() {
        let root = temporary_root("gc-keys");
        let (db, store) = open_history_store(&root).unwrap();
        let (hash, original) = store.put_blob(b"shared data", "png").unwrap();
        let (_, unused_ext) = store.put_blob(b"shared data", "jpg").unwrap();
        let unused_thumb = store.put_thumb(&hash, b"thumbnail").unwrap();
        let unmanaged = original.with_extension("other");
        fs::write(&unmanaged, b"keep").unwrap();
        db.upsert_item(&pinned_image(&hash)).unwrap();
        collect_unreferenced(&db, &store).unwrap();
        assert!(original.is_file());
        assert!(unmanaged.is_file());
        assert!(!unused_ext.exists());
        assert!(!unused_thumb.exists());
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gc_reports_failed_sweeps_and_can_retry_after_clear() {
        use std::os::unix::fs::PermissionsExt;
        let root = temporary_root("gc-error");
        let (db, store) = open_history_store(&root).unwrap();
        let (hash, original) = store.put_blob(b"expired image", "png").unwrap();
        let mut image = pinned_image(&hash);
        image.is_pinned = false;
        db.upsert_item(&image).unwrap();
        if unsafe { libc::geteuid() } != 0 {
            let bucket = original.parent().unwrap();
            fs::set_permissions(bucket, fs::Permissions::from_mode(0o500)).unwrap();
            let error = db
                .clear_unpinned()
                .and_then(|_| collect_unreferenced(&db, &store))
                .unwrap_err();
            assert!(error.contains("清理历史附件失败"));
            assert!(original.is_file());
            fs::set_permissions(bucket, fs::Permissions::from_mode(0o700)).unwrap();
            collect_unreferenced(&db, &store).unwrap();
            assert!(!original.exists());
        }
        let thumbs = store.thumbs_dir();
        fs::remove_dir(&thumbs).unwrap();
        fs::write(&thumbs, b"unexpected file").unwrap();
        assert!(enforce_retention(&db, &store, &AppSettings::default()).is_err());
        assert_eq!(fs::read(thumbs).unwrap(), b"unexpected file");
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_startup_preserves_attachments_until_the_index_can_be_opened() {
        let root = temporary_root("startup");
        let (db, store) = open_history_store(&root).unwrap();
        let (hash, attachment) = store.put_blob(b"existing image", "png").unwrap();
        let image = pinned_image(&hash);
        let (id, _) = db.upsert_item(&image).unwrap();
        drop(db);
        let index = root.join("history.db");
        let saved = fs::read(&index).unwrap();
        for contents in [Some(&b"unreadable sqlite index"[..]), Some(&b""[..]), None] {
            if let Some(bytes) = contents {
                fs::write(&index, bytes).unwrap();
            } else {
                fs::remove_file(&index).unwrap();
            }
            assert!(open_history_store(&root).is_err());
            assert_eq!(fs::read(&attachment).unwrap(), b"existing image");
        }
        assert!(!index.exists());
        fs::write(&index, saved).unwrap();
        let (db, store) = open_history_store(&root).unwrap();
        enforce_retention(&db, &store, &AppSettings::default()).unwrap();
        assert_eq!(db.get_item(id).unwrap().unwrap().blob_hash, image.blob_hash);
        assert_eq!(fs::read(attachment).unwrap(), b"existing image");
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }
}
