use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
mod envelope;
mod restore;

const MAX_ARCHIVE: u64 = 1024 * 1024 * 1024;
const MAX_DECODED: usize = 768 * 1024 * 1024;
fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("操作已取消".into())
    } else {
        Ok(())
    }
}
fn ioerr(err: io::Error) -> String {
    err.to_string()
}
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::core::actions::{base64_encode, decode_canonical_base64};
use crate::core::blob_store::{
    Attachment, BlobStore, PendingAttachment, StagedFile, item_attachments, valid_hash,
};
use crate::core::db::{HistoryDb, NewClipInput, RestoreItem, now_unix_secs};
use crate::core::model::{ClipKind, OcrStatus, Pinboard, compute_content_hash, sha256_hex};

const BACKUP_MAGIC_ENC: &[u8; 8] = b"REKOENC1";
const KDF_ROUNDS: usize = 50_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackupSummary {
    pub items_count: usize,
    pub pinboards_count: usize,
    pub blobs_count: usize,
    pub encrypted: bool,
}

/// Exports all clipboard history, pinboards, and referenced blobs to `dest_path`.
/// If `password` is `Some(non_empty)`, encrypts the archive using SHA-256 CTR + HMAC-SHA256.
pub fn export_backup(
    db: &HistoryDb,
    blobs: &BlobStore,
    dest_path: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
) -> Result<BackupSummary, String> {
    checkpoint(cancel)?;
    let pwd = password.map(str::trim);
    if pwd == Some("") {
        return Err("加密备份密码不能为空".into());
    }
    check_backup_destination(db, blobs, dest_path).map_err(|e| format!("备份目标无效：{e}"))?;
    // Hold the attachment lock until the files for this database snapshot have been read.
    let guard = blobs
        .lock_writes()
        .map_err(|e| format!("锁定附件目录失败：{e}"))?;
    let (items, pinboards) = db.backup_snapshot()?;
    let boards: HashMap<_, _> = pinboards
        .iter()
        .map(|pb| (pb.id, pb.name.as_str()))
        .collect();
    let pb_json: Vec<_> = pinboards.iter().map(|pb| json!({
        "name": pb.name, "color_hex": pb.color_hex, "sort_order": pb.sort_order, "created_at": pb.created_at,
    })).collect();
    let mut assets = Assets::new();
    for item in &items {
        for key in item_attachments(
            item.kind,
            item.blob_hash.as_deref(),
            item.blob_ext.as_deref(),
            item.thumb_hash.as_deref(),
            item.rtf_blob_hash.as_deref(),
        )? {
            assets.entry(key).or_default();
        }
    }
    // Pin immutable blobs only while holding the shared capture/GC lock.
    // Encoding and encryption run after releasing it.
    let temp = mistkit::filesystem::Stage::new(blobs.root()).map_err(ioerr)?;
    let snapshot = BlobStore::new(temp.path()).map_err(ioerr)?;
    for key in assets.keys() {
        checkpoint(cancel)?;
        key.pin(blobs, &snapshot).map_err(ioerr)?;
    }
    drop(guard);
    fs::create_dir_all(destination_dir(dest_path)).map_err(ioerr)?;
    let prior = if dest_path.try_exists().map_err(ioerr)? {
        Some(mistkit::filesystem::Identity::read(dest_path).map_err(ioerr)?)
    } else {
        None
    };
    let (stage, file) = StagedFile::create(dest_path).map_err(ioerr)?;
    let mut writer = envelope::output(file, pwd, cancel)?;
    let mut decoded = 0;
    for thumbnail in [false, true] {
        writer
            .write_all(if thumbnail {
                b"],\"thumbnails\":["
            } else {
                b"{\"format\":\"reko-backup-v1\",\"blobs\":["
            })
            .map_err(ioerr)?;
        let mut first = true;
        for (key, content) in &mut assets {
            if matches!(key, Attachment::Thumbnail(_)) != thumbnail {
                continue;
            }
            checkpoint(cancel)?;
            let bytes = key.read(&snapshot).map_err(ioerr)?;
            decoded += bytes.len();
            if decoded > MAX_DECODED {
                return Err("附件合计超过 768 MiB".into());
            }
            validate_attachment_payload(key, &bytes)?;
            if !first {
                writer.write_all(b",").map_err(ioerr)?
            }
            first = false;
            // All hash and extension fields were validated by Attachment.
            let mut metadata = match key {
                Attachment::Blob(hash, ext) => {
                    *content = compute_content_hash(ClipKind::Image, &bytes);
                    json!({"hash":hash,"ext":ext})
                }
                Attachment::Thumbnail(hash) => json!({"image_hash":hash,"hash":sha256_hex(&bytes)}),
            }
            .to_string();
            metadata.pop();
            write!(writer, "{metadata},\"b64\":\"").map_err(ioerr)?;
            for chunk in bytes.chunks(3 * 32768) {
                checkpoint(cancel)?;
                writer
                    .write_all(base64_encode(chunk).as_bytes())
                    .map_err(ioerr)?;
            }
            writer.write_all(b"\"}").map_err(ioerr)?;
        }
    }
    drop(temp);
    writer.write_all(b"],\"pinboards\":").map_err(ioerr)?;
    serde_json::to_writer(&mut writer, &pb_json).map_err(|e| e.to_string())?;
    writer.write_all(b",\"items\":[").map_err(ioerr)?;
    for (idx, item) in items.iter().enumerate() {
        checkpoint(cancel)?;
        if idx > 0 {
            writer.write_all(b",").map_err(ioerr)?
        }
        let names = item
            .pinboard_ids
            .iter()
            .map(|id| {
                boards
                    .get(id)
                    .ok_or_else(|| format!("条目引用了缺失的分组 {id}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let row = json!({
            "content_hash": item.content_hash, "kind": item.kind.as_str(), "plain_text": item.plain_text,
            "note": item.note, "ocr_text": item.ocr_text, "ocr_status": item.ocr_status as i32,
            "pinyin_full": item.pinyin_full, "pinyin_initials": item.pinyin_initials,
            "blob_hash": item.blob_hash, "blob_ext": item.blob_ext, "rtf_blob_hash": item.rtf_blob_hash,
            "thumb_hash": item.thumb_hash, "file_paths": item.file_paths, "byte_size": item.byte_size,
            "width": item.width, "height": item.height, "source_bundle_id": item.source_bundle_id,
            "source_app_name": item.source_app_name, "is_pinned": item.is_pinned,
            "created_at": item.created_at, "last_used_at": item.last_used_at, "copy_count": item.copy_count,
            "pinboards": names,
        });
        check_content_hash(&parse_item(&row)?.input, &assets)?;
        serde_json::to_writer(&mut writer, &row).map_err(|e| e.to_string())?;
    }
    writer.write_all(b"]}").map_err(ioerr)?;
    envelope::finish(writer).map_err(ioerr)?;
    checkpoint(cancel)?;
    check_backup_destination(db, blobs, dest_path).map_err(ioerr)?;
    if let Some(identity) = prior {
        if !identity.matches(dest_path) {
            return Err("备份目标已更改".into());
        }
        stage.replace(dest_path).map_err(ioerr)?;
    } else {
        stage.publish_new(dest_path).map_err(ioerr)?;
    }
    let blobs_count = assets.len();
    Ok(BackupSummary {
        items_count: items.len(),
        pinboards_count: pinboards.len(),
        blobs_count,
        encrypted: pwd.is_some(),
    })
}

fn destination_dir(dest: &Path) -> &Path {
    dest.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn check_backup_destination(db: &HistoryDb, store: &BlobStore, dest: &Path) -> io::Result<()> {
    check_archive_path(db, store, dest)?;
    // Replacing a read-only file by rename can succeed on Unix. Respect the
    // destination's write permissions without truncating its previous contents.
    match fs::symlink_metadata(dest) {
        Ok(meta) => {
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "目标不是可写的普通文件",
                ));
            }
            fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(dest)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    Ok(())
}

fn check_archive_path(db: &HistoryDb, store: &BlobStore, dest: &Path) -> io::Result<()> {
    let canonical_dir = match destination_dir(dest).canonicalize() {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let name = dest
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "备份文件名无效"))?;
    let canonical_dest = canonical_dir.join(name);
    let store_root = store.root().canonicalize()?;
    let protected = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "请选择历史库、设置和附件目录以外的备份文件",
        )
    };
    for tree in [store.blobs_dir(), store.thumbs_dir()] {
        let target = tree.canonicalize()?;
        if canonical_dest.starts_with(target) || dest.starts_with(&tree) {
            return Err(protected());
        }
    }
    let mut fixed = vec![store_root.join("settings.json")];
    for main in [Some(store_root.join("history.db")), db.main_database_path()]
        .into_iter()
        .flatten()
    {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut path = main.as_os_str().to_owned();
            path.push(suffix);
            fixed.push(path.into());
        }
    }
    let directory = fs::metadata(&canonical_dir)?;
    if fixed.iter().any(|path| {
        path.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
            && path
                .parent()
                .and_then(|p| fs::metadata(p).ok())
                .is_some_and(|parent| {
                    parent.dev() == directory.dev() && parent.ino() == directory.ino()
                })
    }) {
        return Err(protected());
    }
    match fs::symlink_metadata(dest) {
        Ok(meta) if meta.is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "请选择普通备份文件",
            ));
        }
        Ok(meta) => {
            if !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "请选择普通备份文件",
                ));
            }
            if fixed.iter().any(|path| {
                fs::metadata(path)
                    .is_ok_and(|file| file.dev() == meta.dev() && file.ino() == meta.ino())
            }) || store.aliases_attachment(&meta)?
            {
                return Err(protected());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Probe a selected archive without opening a file belonging to the active
/// store. Closing an extra descriptor to SQLite can drop its POSIX locks.
pub fn is_encrypted_history_backup(
    db: &HistoryDb,
    blobs: &BlobStore,
    path: &Path,
) -> Result<bool, String> {
    check_archive_path(db, blobs, path).map_err(|e| format!("备份文件无效：{e}"))?;
    is_encrypted_backup(path)
}

pub fn is_encrypted_backup(path: &Path) -> Result<bool, String> {
    let mut header = Vec::with_capacity(BACKUP_MAGIC_ENC.len());
    fs::File::open(path)
        .and_then(|f| {
            f.take(BACKUP_MAGIC_ENC.len() as u64)
                .read_to_end(&mut header)
        })
        .map_err(|e| format!("读取备份文件失败：{e}"))?;
    Ok(header == BACKUP_MAGIC_ENC)
}

/// Restore the entire archive, including board memberships and their assets.
pub fn import_backup(
    db: &HistoryDb,
    blobs: &BlobStore,
    src_path: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
) -> Result<BackupSummary, String> {
    check_archive_path(db, blobs, src_path).map_err(|e| format!("备份文件无效：{e}"))?;
    checkpoint(cancel)?;
    let (reader, encrypted) = envelope::input(src_path, password, cancel)?;
    let restore::Archive {
        root,
        assets,
        mut files,
    } = restore::read(reader, blobs, cancel)?;
    let boards = parse_boards(required(&root, "pinboards", Value::as_array)?)?;
    let board_names: HashSet<_> = boards.iter().map(|p| p.name.as_str()).collect();
    let mut items = Vec::new();
    let mut hashes = HashSet::new();
    let mut referenced = HashSet::new();
    for row in required(&root, "items", Value::as_array)? {
        checkpoint(cancel)?;
        let item = parse_item(row)?;
        if !hashes.insert(item.input.content_hash.clone()) {
            return Err("备份中有重复条目".into());
        }
        for name in &item.pinboards {
            if !board_names.contains(name.as_str()) {
                return Err(format!("条目引用的分组不存在：{name}"));
            }
        }
        for key in item_attachments(
            item.input.kind,
            item.input.blob_hash.as_deref(),
            item.input.blob_ext.as_deref(),
            item.input.thumb_hash.as_deref(),
            item.input.rtf_blob_hash.as_deref(),
        )? {
            if !assets.contains_key(&key) {
                return Err(format!("备份缺少引用的附件：{key:?}"));
            }
            referenced.insert(key);
        }
        check_content_hash(&item.input, &assets)?;
        items.push(item);
    }
    if referenced.len() != assets.len() {
        return Err("备份包含未被条目引用的附件".into());
    }
    drop(root);
    // Stage every validated asset before changing any row. Publication uses
    // no-clobber links inside the write transaction. A failed commit drops the
    // guards and removes only the links created by this restore.
    let _guard = blobs
        .lock_writes()
        .map_err(|e| format!("锁定附件目录失败：{e}"))?;
    checkpoint(cancel)?;
    let (items_count, pinboards_count) = db.restore_backup_rows(&boards, &items, |merged| {
        // A newer local duplicate can keep its own RTF or thumbnail instead of
        // the archive's. Verify any such attachment before reporting success.
        for row in merged {
            for key in item_attachments(
                row.kind,
                row.blob_hash.as_deref(),
                row.blob_ext.as_deref(),
                row.thumb_hash.as_deref(),
                row.rtf_blob_hash.as_deref(),
            )? {
                if !referenced.contains(&key) {
                    let bytes = key
                        .read(blobs)
                        .map_err(|e| format!("读取合并条目的附件 {key:?} 失败：{e}"))?;
                    validate_attachment_payload(&key, &bytes)?;
                }
            }
        }
        for file in &mut files {
            checkpoint(cancel)?;
            file.publish()
                .map_err(|e| format!("写入备份附件失败：{e}"))?;
        }
        Ok(())
    })?;
    for file in &mut files {
        file.commit();
    }
    Ok(BackupSummary {
        items_count,
        pinboards_count,
        blobs_count: files.len(),
        encrypted,
    })
}

type Assets = BTreeMap<Attachment, String>;

fn validate_attachment_payload(key: &Attachment, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err(format!("附件内容为空：{key:?}"));
    }
    if matches!(key, Attachment::Thumbnail(_)) {
        // On disk legacy thumbnails are named for the primary image, so their
        // own bytes have no persisted digest. Check the JPEG before archiving it.
        use objc2_core_foundation::CFData;
        use objc2_image_io::{CGImageSource, CGImageSourceStatus};
        let data = CFData::from_bytes(bytes);
        let valid = bytes.starts_with(&[0xff, 0xd8])
            && bytes.ends_with(&[0xff, 0xd9])
            && unsafe { CGImageSource::with_data(&data, None) }.is_some_and(|source| unsafe {
                source.count() == 1
                    && source.image_at_index(0, None).is_some()
                    && source.status_at_index(0) == CGImageSourceStatus::StatusComplete
            });
        if !valid {
            return Err(format!("缩略图 JPEG 损坏：{key:?}"));
        }
    }
    Ok(())
}

fn required<'a, T>(
    row: &'a Value,
    key: &str,
    parse: impl FnOnce(&'a Value) -> Option<T>,
) -> Result<T, String> {
    optional(row, key, parse)?.ok_or_else(|| format!("备份缺少字段 {key}"))
}

fn optional<'a, T>(
    row: &'a Value,
    key: &str,
    parse: impl FnOnce(&'a Value) -> Option<T>,
) -> Result<Option<T>, String> {
    row.get(key)
        .map(|v| parse(v).ok_or_else(|| format!("备份字段 {key} 类型无效")))
        .transpose()
}

fn parse_boards(rows: &[Value]) -> Result<Vec<Pinboard>, String> {
    let mut seen = HashSet::new();
    let mut boards = Vec::with_capacity(rows.len());
    for row in rows {
        let name = required(row, "name", Value::as_str)?;
        if name.trim().is_empty() || name != name.trim() || !seen.insert(name) {
            return Err("备份中的分组名无效或重复".into());
        }
        boards.push(Pinboard {
            id: 0,
            name: name.to_owned(),
            color_hex: optional(row, "color_hex", Value::as_str)?
                .unwrap_or("#3B82F6")
                .to_owned(),
            sort_order: optional(row, "sort_order", Value::as_i64)?.unwrap_or(boards.len() as i64),
            created_at: optional(row, "created_at", Value::as_i64)?.unwrap_or_else(now_unix_secs),
        });
    }
    Ok(boards)
}

fn string_list(row: &Value, key: &str) -> Result<Vec<String>, String> {
    optional(row, key, Value::as_array)?
        .into_iter()
        .flatten()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("备份字段 {key} 中含有无效值"))
        })
        .collect()
}

fn parse_item(row: &Value) -> Result<RestoreItem, String> {
    let kind_name = required(row, "kind", Value::as_str)?;
    let kind = ClipKind::from_str(kind_name);
    if kind.as_str() != kind_name {
        return Err(format!("不支持的条目类型：{kind_name}"));
    }
    let hash = required(row, "content_hash", Value::as_str)?;
    if !valid_hash(hash) {
        return Err("条目哈希无效".into());
    }
    let text = |key| -> Result<String, String> {
        Ok(optional(row, key, Value::as_str)?
            .unwrap_or_default()
            .to_owned())
    };
    let reference = |key| -> Result<Option<String>, String> {
        match row.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_str()
                .map(|s| Some(s.to_owned()))
                .ok_or_else(|| format!("附件引用 {key} 无效")),
        }
    };
    let number =
        |key| -> Result<i64, String> { Ok(optional(row, key, Value::as_i64)?.unwrap_or(0)) };
    let dimension = |key| -> Result<i32, String> {
        i32::try_from(number(key)?)
            .ok()
            .filter(|n| *n >= 0)
            .ok_or_else(|| format!("图像尺寸 {key} 无效"))
    };
    let status = number("ocr_status")?;
    let copy_count = optional(row, "copy_count", Value::as_i64)?.unwrap_or(1);
    let byte_size = number("byte_size")?;
    if !(0..=3).contains(&status) || copy_count < 1 || byte_size < 0 {
        return Err("备份条目状态、大小或次数无效".into());
    }
    let input = NewClipInput {
        content_hash: hash.to_owned(),
        kind,
        plain_text: text("plain_text")?,
        note: text("note")?,
        ocr_text: text("ocr_text")?,
        ocr_status: OcrStatus::from_i32(status as i32),
        pinyin_full: text("pinyin_full")?,
        pinyin_initials: text("pinyin_initials")?,
        blob_hash: reference("blob_hash")?,
        blob_ext: reference("blob_ext")?,
        thumb_hash: reference("thumb_hash")?,
        rtf_blob_hash: reference("rtf_blob_hash")?,
        file_paths: string_list(row, "file_paths")?,
        byte_size,
        width: dimension("width")?,
        height: dimension("height")?,
        source_bundle_id: text("source_bundle_id")?,
        source_app_name: text("source_app_name")?,
        is_pinned: optional(row, "is_pinned", Value::as_bool)?.unwrap_or(false),
        created_at: optional(row, "created_at", Value::as_i64)?,
        last_used_at: optional(row, "last_used_at", Value::as_i64)?,
    };
    Ok(RestoreItem {
        input,
        copy_count,
        pinboards: string_list(row, "pinboards")?,
    })
}

fn check_content_hash(item: &NewClipInput, assets: &Assets) -> Result<(), String> {
    let expected = match item.kind {
        ClipKind::File => {
            if item.file_paths.is_empty() || item.file_paths.iter().any(String::is_empty) {
                return Err("文件条目缺少路径".into());
            }
            compute_content_hash(ClipKind::File, item.file_paths.join("\n").as_bytes())
        }
        ClipKind::Image => {
            let hash = item.blob_hash.as_deref().ok_or("图像缺少原图")?;
            let expected = compute_content_hash(ClipKind::Image, hash.as_bytes());
            if item.content_hash != expected {
                // Older library clients keyed images directly by payload bytes.
                let key = Attachment::blob(hash, item.blob_ext.as_deref().unwrap_or_default())
                    .map_err(|e| e.to_string())?;
                assets.get(&key).ok_or("图像缺少原图")?.clone()
            } else {
                expected
            }
        }
        _ => compute_content_hash(ClipKind::Text, item.plain_text.as_bytes()),
    };
    if item.content_hash != expected {
        return Err(format!("条目内容与哈希不符：{}", item.content_hash));
    }
    Ok(())
}

fn fill_random(buf: &mut [u8]) -> Result<(), String> {
    use std::io::Read;
    let mut f = fs::File::open("/dev/urandom").map_err(|e| format!("读取系统随机数失败: {e}"))?;
    f.read_exact(buf)
        .map_err(|e| format!("生成加密随机数失败: {e}"))
}

fn derive_keys(password: &str, salt: &[u8; 16]) -> ([u8; 32], [u8; 32]) {
    let mut state = [0u8; 32];
    let mut h = Sha256::new();
    h.update(b"reko-kdf-v1");
    h.update(salt);
    h.update(password.as_bytes());
    state.copy_from_slice(&h.finalize());

    for round in 0..KDF_ROUNDS {
        let mut rh = Sha256::new();
        rh.update(state);
        rh.update(salt);
        rh.update((round as u32).to_le_bytes());
        state.copy_from_slice(&rh.finalize());
    }

    let mut enc_key = [0u8; 32];
    let mut mac_key = [0u8; 32];
    let mut he = Sha256::new();
    he.update(b"enc");
    he.update(state);
    enc_key.copy_from_slice(&he.finalize());

    let mut hm = Sha256::new();
    hm.update(b"mac");
    hm.update(state);
    mac_key.copy_from_slice(&hm.finalize());

    (enc_key, mac_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::compute_content_hash;

    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "reko-backup-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // Historical v1 never serialized thumbnails or copy_count. As in the
    // original exporter, the item array is in panel display order.
    fn v1_archive() -> Value {
        let image = b"original-image";
        let image_hash = sha256_hex(image);
        let rtf = br"{\rtf1 hello}";
        let rtf_hash = sha256_hex(rtf);
        json!({
            "format":"reko-backup-v1",
            "items":[
                {"kind":"rtf", "plain_text":"hello", "content_hash":compute_content_hash(ClipKind::Text,b"hello"), "rtf_blob_hash":rtf_hash, "created_at":10, "last_used_at":40, "pinboards":["work"]},
                {"kind":"image", "content_hash":compute_content_hash(ClipKind::Image,image_hash.as_bytes()), "blob_hash":image_hash, "blob_ext":"png", "created_at":9, "last_used_at":40}
            ],
            "pinboards":[{"name":"work","color_hex":"#aaaaaa","sort_order":7,"created_at":3}],
            "blobs":[{"hash":image_hash,"ext":"png","b64":base64_encode(image)}, {"hash":rtf_hash,"ext":"rtf","b64":base64_encode(rtf)}]
        })
    }

    fn save_fixture(dir: &Path, root: &Value) -> PathBuf {
        let file = dir.join("fixture.json");
        fs::write(&file, serde_json::to_vec(root).unwrap()).unwrap();
        file
    }

    #[test]
    fn legacy_and_new_roundtrips_preserve_time_count_and_ties() {
        let tmp = TempDir::new("ordering");
        let store = BlobStore::new(&tmp.0.join("source")).unwrap();
        let db = HistoryDb::open_in_memory().unwrap();
        let path = save_fixture(&tmp.0, &v1_archive());
        assert_eq!(
            import_backup(&db, &store, &path, None, &AtomicBool::new(false))
                .unwrap()
                .blobs_count,
            2
        );
        let (mut items, boards) = db.backup_snapshot().unwrap();
        assert_eq!(
            items
                .iter()
                .map(|i| (i.kind, i.copy_count, i.created_at, i.last_used_at))
                .collect::<Vec<_>>(),
            [(ClipKind::Rtf, 1, 10, 40), (ClipKind::Image, 1, 9, 40)]
        );
        assert_eq!(items[0].pinboard_ids, [boards[0].id]);
        assert_eq!((boards[0].sort_order, boards[0].created_at), (7, 3));
        assert_eq!(items[1].thumb_hash, None);
        let input = parse_item(&v1_archive()["items"][1]).unwrap().input;
        db.upsert_item(&input).unwrap();
        items[1].copy_count = 2;
        // The updated duplicate keeps the same last_used_at, hence the tie.
        export_backup(&db, &store, &path, None, &AtomicBool::new(false)).unwrap();
        let db2 = HistoryDb::open_in_memory().unwrap();
        let store2 = BlobStore::new(&tmp.0.join("restore")).unwrap();
        for _ in 0..2 {
            import_backup(&db2, &store2, &path, None, &AtomicBool::new(false)).unwrap();
            let (got, got_boards) = db2.backup_snapshot().unwrap();
            assert_eq!(got, items);
            assert_eq!(got_boards, boards);
        }
    }

    #[test]
    fn invalid_archives_leave_database_and_attachments_untouched() {
        let tmp = TempDir::new("preflight");
        let db = HistoryDb::open_in_memory().unwrap();
        let store = BlobStore::new(&tmp.0.join("destination")).unwrap();
        let before = db.backup_snapshot().unwrap();
        for (field, bad) in [
            ("/items/1/kind", json!("imaginary")),
            ("/items/1/content_hash", json!("1".repeat(64))),
            ("/items/1/blob_hash", Value::Null),
            ("/items/1/blob_ext", json!("../bad")),
            ("/items/0/rtf_blob_hash", json!("2".repeat(64))),
            ("/items/0/pinboards", json!(["other"])),
            ("/items/1/created_at", json!("22")),
            ("/blobs/1/b64", json!("bg=A")),
            ("/blobs/0/hash", json!("../../outside")),
            ("/blobs/1/b64", json!(base64_encode(b"changed"))),
            ("/blobs", json!([])),
            ("/pinboards", json!({})),
        ] {
            let mut root = v1_archive();
            *root.pointer_mut(field).unwrap() = bad;
            let src = save_fixture(&tmp.0, &root);
            assert!(
                import_backup(&db, &store, &src, None, &AtomicBool::new(false)).is_err(),
                "accepted {field}"
            );
            assert_eq!(db.backup_snapshot().unwrap(), before);
            assert_eq!(fs::read_dir(store.blobs_dir()).unwrap().count(), 0);
        }
    }

    #[test]
    fn missing_or_corrupt_export_preserves_previous_archive() {
        let tmp = TempDir::new("export");
        let db = HistoryDb::open_in_memory().unwrap();
        let store = BlobStore::new(&tmp.0.join("source")).unwrap();
        let archive = v1_archive();
        let src = save_fixture(&tmp.0, &archive);
        import_backup(&db, &store, &src, None, &AtomicBool::new(false)).unwrap();
        let dest = tmp.0.join("previous.backup");
        fs::write(&dest, b"previous backup").unwrap();
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(export_backup(&db, &store, &dest, None, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"previous backup");
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o600)).unwrap();
        for row in archive["blobs"].as_array().unwrap() {
            let path = store
                .blob_path(row["hash"].as_str().unwrap(), row["ext"].as_str().unwrap())
                .unwrap();
            let good = fs::read(&path).unwrap();
            fs::write(&path, b"damage").unwrap();
            assert!(export_backup(&db, &store, &dest, None, &AtomicBool::new(false)).is_err());
            assert_eq!(fs::read(&dest).unwrap(), b"previous backup");
            fs::remove_file(&path).unwrap();
            assert!(export_backup(&db, &store, &dest, None, &AtomicBool::new(false)).is_err());
            assert_eq!(fs::read(&dest).unwrap(), b"previous backup");
            fs::write(path, good).unwrap();
        }
    }

    #[test]
    fn export_refuses_active_data_paths_and_their_aliases() {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new("active");
        let store = BlobStore::new(&tmp.0.join("data")).unwrap();
        let db_path = tmp.0.join("outside.sqlite");
        let db = HistoryDb::open(&db_path).unwrap();
        let settings = store.root().join("settings.json");
        fs::write(&settings, b"user settings").unwrap();
        let (_, original) = store.put_blob(b"original", "png").unwrap();
        let db_link = tmp.0.join("db-link");

        let asset_link = tmp.0.join("asset-link");
        fs::hard_link(&original, &asset_link).unwrap();
        let settings_link = tmp.0.join("settings-link");
        symlink(&settings, &settings_link).unwrap();
        for path in [
            &db_path,
            &tmp.0.join("outside.sqlite-journal"),
            &settings,
            &settings_link,
            &original,
            &asset_link,
            &store.thumbs_dir().join("export.json"),
        ] {
            // Opening and closing another descriptor to the active SQLite inode
            // would release this process's POSIX record locks.
            let identity = || {
                fs::symlink_metadata(path)
                    .ok()
                    .map(|m| (m.dev(), m.ino(), m.len()))
            };
            let before = identity();
            assert!(
                export_backup(&db, &store, path, None, &AtomicBool::new(false)).is_err(),
                "{}",
                path.display()
            );
            assert_eq!(identity(), before);
        }
        // macOS SQLite may reject *any* SQL on a database with two names.
        // Check the alias before querying SQLite, then verify the original
        // database reopens after the test releases the extra link.
        fs::hard_link(&db_path, &db_link).unwrap();
        let err = export_backup(&db, &store, &db_link, None, &AtomicBool::new(false)).unwrap_err();
        assert!(err.contains("备份目标无效"), "{err}");
        assert!(is_encrypted_history_backup(&db, &store, &db_link).is_err());
        assert!(
            import_backup(&db, &store, &db_link, None, &AtomicBool::new(false))
                .unwrap_err()
                .contains("备份文件无效")
        );
        fs::remove_file(&db_link).unwrap();
        drop(db);
        let db = HistoryDb::open(&db_path).unwrap();
        db.backup_snapshot().unwrap();
        let ordinary = tmp.0.join("saved.json");
        let unrelated = tmp.0.join("previous-copy");
        fs::write(&ordinary, b"old").unwrap();
        fs::hard_link(&ordinary, &unrelated).unwrap();
        export_backup(&db, &store, &ordinary, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read(unrelated).unwrap(), b"old");
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(ordinary).unwrap()).unwrap()["format"],
            "reko-backup-v1"
        );
    }

    #[test]
    fn attachment_write_errors_and_failed_merges_roll_back() {
        let tmp = TempDir::new("rollback");
        let db = HistoryDb::open_in_memory().unwrap();
        let archive = v1_archive();
        let src = save_fixture(&tmp.0, &archive);
        let store = BlobStore::new(&tmp.0.join("dest")).unwrap();
        let before = db.backup_snapshot().unwrap();
        fs::set_permissions(store.blobs_dir(), fs::Permissions::from_mode(0o500)).unwrap();
        // A privileged test runner bypasses directory permissions.
        if unsafe { libc::geteuid() } != 0 {
            assert!(import_backup(&db, &store, &src, None, &AtomicBool::new(false)).is_err());
            assert_eq!(db.backup_snapshot().unwrap(), before);
            assert_eq!(store.total_disk_bytes(), 0);
        }
        fs::set_permissions(store.blobs_dir(), fs::Permissions::from_mode(0o700)).unwrap();
        let (hash, path) = store.put_blob(b"original-image", "png").unwrap();
        fs::write(&path, b"corrupt existing").unwrap();
        assert!(import_backup(&db, &store, &src, None, &AtomicBool::new(false)).is_err());
        assert_eq!(db.backup_snapshot().unwrap(), before);
        assert_eq!(fs::read(&path).unwrap(), b"corrupt existing");
        fs::write(&path, b"original-image").unwrap();
        let mut local = parse_item(&archive["items"][0]).unwrap().input;
        local.rtf_blob_hash = Some(sha256_hex(b"missing local RTF"));
        local.last_used_at = Some(100);
        db.upsert_item(&local).unwrap();
        let before = db.backup_snapshot().unwrap();
        assert!(import_backup(&db, &store, &src, None, &AtomicBool::new(false)).is_err());
        assert_eq!(db.backup_snapshot().unwrap(), before);
        assert_eq!(store.read_blob(&hash, "png").unwrap(), b"original-image");
        assert_eq!(store.total_disk_bytes(), b"original-image".len() as u64);
    }

    #[test]
    fn every_v1_kind_and_optional_rtf_survives_roundtrip() {
        let tmp = TempDir::new("kinds");
        let mut archive = v1_archive();
        let rtf = archive["items"][0]["rtf_blob_hash"].clone();
        let rows = archive["items"].as_array_mut().unwrap();
        for (kind, text) in [
            ("text", "snippet"),
            ("link", "https://example.org"),
            ("color", "#fff"),
        ] {
            rows.push(json!({ "kind": kind, "plain_text":text, "content_hash":compute_content_hash(ClipKind::Text,text.as_bytes()), "rtf_blob_hash":rtf, "last_used_at":10, "created_at":10 }));
        }
        let paths = ["/Volumes/Archive/first", "/Volumes/Archive/second"];
        rows.push(json!({ "kind":"file", "plain_text":paths.join("\n"), "file_paths":paths, "content_hash":compute_content_hash(ClipKind::File, paths.join("\n").as_bytes()), "last_used_at":10, "created_at":10 }));
        let path = save_fixture(&tmp.0, &archive);
        let first = HistoryDb::open_in_memory().unwrap();
        let store = BlobStore::new(&tmp.0.join("first")).unwrap();
        assert_eq!(
            import_backup(&first, &store, &path, None, &AtomicBool::new(false))
                .unwrap()
                .items_count,
            6
        );
        export_backup(&first, &store, &path, None, &AtomicBool::new(false)).unwrap();
        let second = HistoryDb::open_in_memory().unwrap();
        let store = BlobStore::new(&tmp.0.join("second")).unwrap();
        import_backup(&second, &store, &path, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            first.backup_snapshot().unwrap(),
            second.backup_snapshot().unwrap()
        );
    }

    #[test]
    fn symlinked_storage_is_never_read_or_collected() {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new("symlinks");
        let store = BlobStore::new(&tmp.0.join("target")).unwrap();
        let external = tmp.0.join("external");
        let bucket = sha256_hex(b"sample");
        let ext_bucket = external.join(&bucket[..2]);
        fs::create_dir_all(&ext_bucket).unwrap();
        let outside_file = ext_bucket.join(format!("{bucket}.png"));
        fs::write(&outside_file, b"sample").unwrap();
        let path = store.blobs_dir().join(&bucket[..2]);
        symlink(&ext_bucket, &path).unwrap();
        assert!(store.blob_path(&bucket, "png").is_err());
        assert!(store.put_blob(b"sample", "png").is_err());
        assert_eq!(store.total_disk_bytes(), 0);
        assert_eq!(store.garbage_collect(&HashSet::new()).unwrap(), 0);
        fs::remove_file(path).unwrap();
        fs::remove_dir(store.blobs_dir()).unwrap();
        symlink(&external, store.blobs_dir()).unwrap();
        let mode = fs::metadata(&external).unwrap().permissions().mode();
        assert!(BlobStore::new(&tmp.0.join("target")).is_err());
        assert!(store.read_blob(&bucket, "png").is_err());
        assert_eq!(store.garbage_collect(&HashSet::new()).unwrap(), 0);
        assert_eq!(store.total_disk_bytes(), 0);
        assert_eq!(fs::read(outside_file).unwrap(), b"sample");
        assert_eq!(fs::metadata(&external).unwrap().permissions().mode(), mode);
    }

    #[test]
    fn failed_publication_removes_only_its_new_links() {
        let tmp = TempDir::new("links");
        let store = BlobStore::new(&tmp.0).unwrap();
        let (old_hash, persistent) = store.put_blob(b"keep", "png").unwrap();
        let keys = [old_hash, sha256_hex(b"published"), sha256_hex(b"blocked")];
        let key = |i: usize| Attachment::blob(&keys[i], "png").unwrap();
        let bytes: [&[u8]; 3] = [b"keep", b"published", b"blocked"];
        let mut staged: Vec<_> = (0..3)
            .map(|i| PendingAttachment::stage(&store, &key(i), bytes[i], keys[i].clone()).unwrap())
            .collect();
        let blocker = store
            .blobs_dir()
            .join(&keys[2][..2])
            .join(format!("{}.png", keys[2]));
        fs::create_dir_all(blocker.parent().unwrap()).unwrap();
        fs::write(&blocker, b"somebody else's file").unwrap();
        staged[0].publish().unwrap();
        staged[1].publish().unwrap();
        assert!(staged[2].publish().is_err());
        drop(staged);
        assert!(store.blob_path(&keys[1], "png").is_err());
        assert_eq!(fs::read(persistent).unwrap(), b"keep");
        assert_eq!(fs::read(blocker).unwrap(), b"somebody else's file");
    }

    #[test]
    fn encrypted_backup_roundtrip_and_wrong_password() {
        let fixture = TempDir::new("encrypted");
        let tmp = &fixture.0;
        let store = BlobStore::new(tmp).unwrap();
        let db = HistoryDb::open_in_memory().unwrap();

        let previous = tmp.join("do-not-replace.rekobak");
        fs::write(&previous, b"previous backup").unwrap();
        assert!(
            export_backup(&db, &store, &previous, Some("  "), &AtomicBool::new(false)).is_err()
        );
        assert_eq!(fs::read(previous).unwrap(), b"previous backup");
        let png=decode_canonical_base64(b"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVQI12P4z8AAAAMBAQAY3Y2wAAAAAElFTkSuQmCC").unwrap();
        let jpeg = crate::platform::image_io::normalize_clipboard_image(&png, "png")
            .unwrap()
            .thumb_jpeg
            .unwrap();
        let (bhash, _) = store.put_blob(&png, "png").unwrap();
        let thumb = store.put_thumb(&bhash, &jpeg).unwrap();
        let (id, _) = db
            .upsert_item(&NewClipInput {
                content_hash: compute_content_hash(ClipKind::Image, &png),
                kind: ClipKind::Image,
                plain_text: String::new(),
                note: "报销截图".to_string(),
                ocr_text: "金额 128.00".to_string(),
                ocr_status: OcrStatus::Done,
                pinyin_full: "baoxiaojietu".to_string(),
                pinyin_initials: "bxjt".to_string(),
                blob_hash: Some(bhash.clone()),
                blob_ext: Some("png".to_string()),
                thumb_hash: Some(bhash.clone()),
                rtf_blob_hash: None,
                file_paths: Vec::new(),
                byte_size: png.len() as i64,
                width: 1,
                height: 1,
                source_bundle_id: "com.apple.screencaptureui".to_string(),
                source_app_name: "截屏".to_string(),
                is_pinned: true,
                created_at: None,
                last_used_at: None,
            })
            .unwrap();
        let pb = db.create_pinboard("财务", "#F59E0B").unwrap();
        db.add_item_to_pinboard(pb.id, id).unwrap();

        let backup_file = tmp.join("reko.backup");
        let exp = export_backup(
            &db,
            &store,
            &backup_file,
            Some("s3cr3t!"),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(exp.encrypted);
        assert_eq!(exp.items_count, 1);
        assert_eq!(exp.blobs_count, 2);
        assert!(is_encrypted_backup(&backup_file).unwrap());

        // Wrong password must fail cleanly
        let db2 = HistoryDb::open_in_memory().unwrap();
        let store2 = BlobStore::new(&tmp.join("restore")).unwrap();
        assert!(
            import_backup(
                &db2,
                &store2,
                &backup_file,
                Some("wrong"),
                &AtomicBool::new(false)
            )
            .is_err()
        );

        // Correct password restores item, pinboard, and blob
        let imp = import_backup(
            &db2,
            &store2,
            &backup_file,
            Some("s3cr3t!"),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(imp.items_count, 1);
        assert_eq!(imp.pinboards_count, 1);
        assert_eq!(imp.blobs_count, 2);
        assert_eq!(store2.read_blob(&bhash, "png").unwrap(), png);
        assert_eq!(store2.read_thumb(&bhash).unwrap(), jpeg);
        assert_eq!(
            db2.backup_snapshot().unwrap().0[0].thumb_hash.as_ref(),
            Some(&bhash)
        );
        let source = store2.blob_path(&bhash, "png").unwrap();
        let pixel = crate::platform::image_io::decode_file_cg_image(&source, Some(320)).unwrap();
        let local_jpeg =
            crate::platform::image_io::encode_cg_image(&pixel, "public.jpeg", Some(0.4)).unwrap();
        assert_ne!(jpeg, local_jpeg);
        fs::write(store2.thumb_path(&bhash).unwrap(), &local_jpeg).unwrap();
        import_backup(
            &db2,
            &store2,
            &backup_file,
            Some("s3cr3t!"),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(store2.read_thumb(&bhash).unwrap(), local_jpeg);
        let original = fs::read(&backup_file).unwrap();
        fs::write(&thumb, b"broken cached JPEG").unwrap();
        assert!(export_backup(&db, &store, &backup_file, None, &AtomicBool::new(false)).is_err());
        fs::remove_file(thumb).unwrap();
        assert!(export_backup(&db, &store, &backup_file, None, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(backup_file).unwrap(), original);
    }

    #[test]
    fn cancelled_and_oversized_archives_are_never_published() {
        let tmp = TempDir::new("cancel");
        let db = HistoryDb::open_in_memory().unwrap();
        let store = BlobStore::new(&tmp.0.join("data")).unwrap();
        let path = save_fixture(&tmp.0, &v1_archive());
        let original = fs::read(&path).unwrap();
        let cancel = AtomicBool::new(true);
        assert!(export_backup(&db, &store, &path, None, &cancel).is_err());
        assert!(import_backup(&db, &store, &path, None, &cancel).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        cancel.store(false, Ordering::Relaxed);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_ARCHIVE + 1)
            .unwrap();
        assert!(import_backup(&db, &store, &path, None, &cancel).is_err());
        assert!(db.backup_snapshot().unwrap().0.is_empty());
    }

    #[test]
    #[ignore = "measures encrypted backup with 500 MiB of generated attachments"]
    fn large_encrypted_backup_roundtrip() {
        let tmp = TempDir::new("budget");
        let source = BlobStore::new(&tmp.0.join("source")).unwrap();
        let db = HistoryDb::open_in_memory().unwrap();
        let mut bytes = vec![0u8; 5 * 1024 * 1024];
        for i in 0..100 {
            bytes[0] = i;
            let (hash, _) = source.put_blob(&bytes, "png").unwrap();
            let record = NewClipInput {
                content_hash: compute_content_hash(ClipKind::Image, hash.as_bytes()),
                kind: ClipKind::Image,
                plain_text: String::new(),
                note: String::new(),
                ocr_text: String::new(),
                ocr_status: OcrStatus::Done,
                pinyin_full: String::new(),
                pinyin_initials: String::new(),
                blob_hash: Some(hash),
                blob_ext: Some("png".into()),
                thumb_hash: None,
                rtf_blob_hash: None,
                file_paths: Vec::new(),
                byte_size: bytes.len() as i64,
                width: 1024,
                height: 1280,
                source_bundle_id: "org.example.fixture".into(),
                source_app_name: "Fixture".into(),
                is_pinned: false,
                created_at: None,
                last_used_at: None,
            };
            db.upsert_item(&record).unwrap();
        }
        drop(bytes);
        let file = tmp.0.join("full.rekobak");
        let cancel = AtomicBool::new(false);
        let pwd = Some("local-fixture-only");
        let start = std::time::Instant::now();
        let summary = export_backup(&db, &source, &file, pwd, &cancel).unwrap();
        assert_eq!(summary.blobs_count, 100);
        eprintln!(
            "Exported {} bytes in {:?}",
            file.metadata().unwrap().len(),
            start.elapsed()
        );
        let target = BlobStore::new(&tmp.0.join("restore")).unwrap();
        let restored = HistoryDb::open_in_memory().unwrap();
        let start = std::time::Instant::now();
        assert_eq!(
            import_backup(&restored, &target, &file, pwd, &cancel).unwrap(),
            summary
        );
        eprintln!("Imported in {:?}", start.elapsed());
        assert_eq!(restored.backup_snapshot().unwrap().0.len(), 100);
    }
}
