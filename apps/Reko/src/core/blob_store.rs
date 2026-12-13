use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::core::model::{ClipKind, ensure_private_dir, sha256_hex};

pub(crate) fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Attachment {
    Blob(String, String),
    Thumbnail(String),
}

impl Attachment {
    pub(crate) fn blob(hash: &str, ext: &str) -> io::Result<Self> {
        if !valid_hash(hash)
            || !matches!(
                ext,
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "tiff" | "rtf"
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "附件哈希或扩展名无效",
            ));
        }
        Ok(Self::Blob(hash.to_owned(), ext.to_owned()))
    }

    pub(crate) fn thumbnail(image_hash: &str) -> io::Result<Self> {
        if !valid_hash(image_hash) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "缩略图哈希无效",
            ));
        }
        Ok(Self::Thumbnail(image_hash.to_owned()))
    }

    fn path(&self, store: &BlobStore) -> PathBuf {
        let (dir, hash, ext) = match self {
            Self::Blob(hash, ext) => (store.blobs_dir(), hash, ext.as_str()),
            Self::Thumbnail(hash) => (store.thumbs_dir(), hash, "jpg"),
        };
        dir.join(&hash[..2]).join(format!("{hash}.{ext}"))
    }

    fn existing_path(&self, store: &BlobStore) -> io::Result<PathBuf> {
        let path = self.path(store);
        check_store_dirs(&path, false)?;
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "附件不是普通文件",
            ));
        }
        Ok(path)
    }

    pub(crate) fn pin(&self, source: &BlobStore, snapshot: &BlobStore) -> io::Result<()> {
        let dest = self.path(snapshot);
        check_store_dirs(&dest, true)?;
        fs::hard_link(self.existing_path(source)?, dest)
    }

    pub(crate) fn read(&self, store: &BlobStore) -> io::Result<Vec<u8>> {
        let path = self.path(store);
        check_store_dirs(&path, false)?;
        let bytes = read_regular(&path)?;
        if let Self::Blob(hash, _) = self
            && sha256_hex(&bytes) != *hash
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("附件校验失败：{}", path.display()),
            ));
        }
        Ok(bytes)
    }
}

pub(crate) fn item_attachments(
    kind: ClipKind,
    image_hash: Option<&str>,
    image_ext: Option<&str>,
    thumb_hash: Option<&str>,
    rtf_hash: Option<&str>,
) -> Result<Vec<Attachment>, String> {
    let mut keys = Vec::new();
    match (kind, image_hash, image_ext) {
        (ClipKind::Image, Some(hash), Some(ext)) if ext != "rtf" => {
            keys.push(Attachment::blob(hash, ext).map_err(|e| e.to_string())?);
        }
        (ClipKind::Image, _, _) => return Err("图像缺少有效的原图附件".into()),
        (_, None, None) => (),
        _ => return Err("非图像条目含有原图附件".into()),
    }
    if let Some(hash) = thumb_hash {
        if image_hash != Some(hash) {
            return Err("缩略图未关联到对应原图".into());
        }
        keys.push(Attachment::thumbnail(hash).map_err(|e| e.to_string())?);
    }
    if let Some(hash) = rtf_hash {
        if matches!(kind, ClipKind::File | ClipKind::Image) {
            return Err("附件类型与条目类型不符".into());
        }
        keys.push(Attachment::blob(hash, "rtf").map_err(|e| e.to_string())?);
    } else if kind == ClipKind::Rtf {
        return Err("富文本条目缺少 RTF 附件".into());
    }
    Ok(keys)
}

fn check_store_dirs(path: &Path, create_bucket: bool) -> io::Result<()> {
    let bucket = path.parent().unwrap();
    let base = bucket.parent().unwrap();
    for dir in [base.parent().unwrap(), base, bucket] {
        if create_bucket && dir == bucket {
            match fs::DirBuilder::new().mode(0o700).create(dir) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => (),
            }
        }
        if !fs::symlink_metadata(dir)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("附件目录无效：{}", dir.display()),
            ));
        }
    }
    Ok(())
}

fn read_regular(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "附件不是普通文件",
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A private, exclusive temporary file in the destination directory. Keeping it
/// on the same volume permits atomic replacement or no-clobber publication.
pub(crate) struct StagedFile {
    path: PathBuf,
    cleanup: bool,
}

impl StagedFile {
    pub(crate) fn write(dest: &Path, bytes: &[u8]) -> io::Result<Self> {
        let (tmp, mut file) = Self::create(dest)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(tmp)
    }

    pub(crate) fn create(dest: &Path) -> io::Result<(Self, fs::File)> {
        let dir = dest.parent().unwrap_or(Path::new("."));
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".reko-{}-{n}.tmp", std::process::id()));
            if path.file_name() == dest.file_name() {
                continue;
            }
            let file = match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let tmp = Self {
                path,
                cleanup: true,
            };
            return Ok((tmp, file));
        }
    }

    pub(crate) fn publish_new(mut self, dest: &Path) -> io::Result<()> {
        mistkit::filesystem::publish(&self.path, dest)?;
        self.cleanup = false;
        Ok(())
    }
    pub(crate) fn replace(mut self, dest: &Path) -> io::Result<()> {
        fs::rename(&self.path, dest)?;
        self.cleanup = false;
        Ok(())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if self.cleanup {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Keep the staging link until SQLite commits, so a failed restore can undo
/// exactly the files it installed without touching pre-existing attachments.
pub(crate) struct PendingAttachment {
    dest: PathBuf,
    tmp: Option<StagedFile>,
    digest: String,
    installed: bool,
}

impl PendingAttachment {
    pub(crate) fn stage(
        store: &BlobStore,
        key: &Attachment,
        bytes: &[u8],
        digest: String,
    ) -> io::Result<Self> {
        let dest = key.path(store);
        let tmp = match check_store_dirs(&dest, false).and_then(|()| read_regular(&dest)) {
            Ok(existing) if existing == bytes => None,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("目标附件内容冲突：{}", dest.display()),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Some(StagedFile::write(&store.root().join("restore"), bytes)?)
            }
            Err(e) => return Err(e),
        };
        Ok(Self {
            dest,
            tmp,
            digest,
            installed: false,
        })
    }

    pub(crate) fn publish(&mut self) -> io::Result<()> {
        check_store_dirs(&self.dest, true)?;
        if let Some(tmp) = &self.tmp {
            match fs::hard_link(&tmp.path, &self.dest) {
                Ok(()) => {
                    self.installed = true;
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        if sha256_hex(&read_regular(&self.dest)?) != self.digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("目标附件校验失败：{}", self.dest.display()),
            ));
        }
        Ok(())
    }

    pub(crate) fn commit(&mut self) {
        self.installed = false;
    }
}

impl Drop for PendingAttachment {
    fn drop(&mut self) {
        if self.installed
            && let Some(tmp) = &self.tmp
            && let (Ok(temp), Ok(dest)) = (
                fs::symlink_metadata(&tmp.path),
                fs::symlink_metadata(&self.dest),
            )
            && temp.dev() == dest.dev()
            && temp.ino() == dest.ino()
        {
            let _ = fs::remove_file(&self.dest);
        }
    }
}

/// Content-addressed disk store for clipboard image blobs, thumbnails, and RTF payloads.
#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
}

/// Keep attachments protected from collection until their history row commits.
pub struct BlobWriteGuard<'a> {
    store: &'a BlobStore,
    _dir: fs::File,
}

impl BlobStore {
    pub fn new(app_dir: &Path) -> io::Result<Self> {
        ensure_private_dir(app_dir)?;
        let blobs_dir = app_dir.join("blobs");
        let thumbs_dir = app_dir.join("thumbs");
        ensure_private_dir(&blobs_dir)?;
        ensure_private_dir(&thumbs_dir)?;
        Ok(Self {
            root: app_dir.to_path_buf(),
        })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Serialize restore, capture writes and GC across connections to this store.
    /// The guard releases the directory's advisory lock on drop.
    pub fn lock_writes(&self) -> io::Result<BlobWriteGuard<'_>> {
        let dir = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.root)?;
        dir.lock()?;
        Ok(BlobWriteGuard {
            store: self,
            _dir: dir,
        })
    }

    pub(crate) fn aliases_attachment(&self, file: &fs::Metadata) -> io::Result<bool> {
        // Atomic replacement leaves the other links intact. Explicitly refuse
        // a second name for a live attachment rather than repurposing it.
        if file.nlink() <= 1 {
            return Ok(false);
        }
        for base in [self.blobs_dir(), self.thumbs_dir()] {
            for bucket in store_buckets(&base)? {
                let bucket = bucket?;
                if !bucket.file_type()?.is_dir() {
                    continue;
                }
                for entry in fs::read_dir(bucket.path())? {
                    let meta = entry?.metadata()?;
                    if meta.dev() == file.dev() && meta.ino() == file.ino() {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs")
    }

    pub fn thumbs_dir(&self) -> PathBuf {
        self.root.join("thumbs")
    }

    pub fn blob_path(&self, hash: &str, ext: &str) -> io::Result<PathBuf> {
        Attachment::blob(hash, ext)?.existing_path(self)
    }

    pub fn thumb_path(&self, hash: &str) -> io::Result<PathBuf> {
        Attachment::thumbnail(hash)?.existing_path(self)
    }

    /// Stores raw bytes under `blobs/<xx>/<sha256>.<ext>` (deduplicated).
    pub fn put_blob(&self, bytes: &[u8], ext: &str) -> io::Result<(String, PathBuf)> {
        self.lock_writes()?.put_blob(bytes, ext)
    }

    /// Stores a JPEG thumbnail keyed by the primary image's SHA-256 hash.
    pub fn put_thumb(&self, hash: &str, jpeg_bytes: &[u8]) -> io::Result<PathBuf> {
        self.lock_writes()?.put_thumb(hash, jpeg_bytes)
    }

    pub fn read_blob(&self, hash: &str, ext: &str) -> io::Result<Vec<u8>> {
        Attachment::blob(hash, ext)?.read(self)
    }

    pub fn read_thumb(&self, hash: &str) -> io::Result<Vec<u8>> {
        Attachment::thumbnail(hash)?.read(self)
    }

    /// Removes unreferenced attachments. Callers must hold the store's write lock
    /// from reference collection through this sweep.
    pub(crate) fn garbage_collect(&self, live: &HashSet<Attachment>) -> io::Result<usize> {
        let blobs = gc_dir(&self.blobs_dir(), false, live)?;
        let thumbs = gc_dir(&self.thumbs_dir(), true, live)?;
        Ok(blobs + thumbs)
    }

    /// Computes total disk usage of blobs and thumbnails in bytes.
    pub fn total_disk_bytes(&self) -> u64 {
        dir_size(&self.blobs_dir()) + dir_size(&self.thumbs_dir())
    }
}

impl BlobWriteGuard<'_> {
    pub fn put_blob(&self, bytes: &[u8], ext: &str) -> io::Result<(String, PathBuf)> {
        let hash = sha256_hex(bytes);
        let key = Attachment::blob(&hash, ext)?;
        let mut file = PendingAttachment::stage(self.store, &key, bytes, hash.clone())?;
        file.publish()?;
        file.commit();
        Ok((hash, file.dest.clone()))
    }

    pub fn put_thumb(&self, hash: &str, jpeg_bytes: &[u8]) -> io::Result<PathBuf> {
        let key = Attachment::thumbnail(hash)?;
        let path = key.path(self.store);
        match key.read(self.store) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let mut file =
            PendingAttachment::stage(self.store, &key, jpeg_bytes, sha256_hex(jpeg_bytes))?;
        file.publish()?;
        file.commit();
        Ok(path)
    }
}

fn store_buckets(base: &Path) -> io::Result<fs::ReadDir> {
    for dir in [base.parent().unwrap(), base] {
        if !fs::symlink_metadata(dir)?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "附件目录无效"));
        }
    }
    fs::read_dir(base)
}

fn gc_dir(base: &Path, thumbnails: bool, live: &HashSet<Attachment>) -> io::Result<usize> {
    let mut removed = 0;
    if fs::symlink_metadata(base)?.is_symlink() {
        return Ok(0);
    }
    for bucket in store_buckets(base)? {
        let bucket = bucket?;
        let bucket_name = bucket.file_name();
        let Some(prefix) = bucket_name.to_str() else {
            continue;
        };
        if prefix.len() != 2
            || !prefix
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || !bucket.file_type()?.is_dir()
        {
            continue;
        }
        let mut empty = true;
        for entry in fs::read_dir(bucket.path())? {
            let entry = entry?;
            let name = entry.file_name();
            let key = name.to_str().and_then(|name| {
                let (hash, ext) = name.split_once('.')?;
                if !hash.starts_with(prefix) {
                    return None;
                }
                if thumbnails {
                    if ext != "jpg" {
                        return None;
                    }
                    Attachment::thumbnail(hash).ok()
                } else {
                    Attachment::blob(hash, ext).ok()
                }
            });
            if let Some(key) = key
                && !live.contains(&key)
                && entry.file_type()?.is_file()
            {
                fs::remove_file(entry.path())?;
                removed += 1;
            } else {
                empty = false;
            }
        }
        if empty {
            fs::remove_dir(bucket.path())?;
        }
    }
    Ok(removed)
}

fn dir_size(base: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(buckets) = store_buckets(base) else {
        return 0;
    };
    for bucket in buckets.flatten() {
        let bpath = bucket.path();
        if bucket.file_type().is_ok_and(|t| t.is_dir())
            && let Ok(entries) = fs::read_dir(&bpath)
        {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata()
                    && meta.is_file()
                {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_store_dedup_and_gc() {
        let tmp = std::env::temp_dir().join(format!("reko_blob_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let store = BlobStore::new(&tmp).unwrap();

        let (h1, p1) = store.put_blob(b"hello image bytes", "png").unwrap();
        let (h2, p2) = store.put_blob(b"hello image bytes", "png").unwrap();
        assert_eq!(h1, h2);
        assert_eq!(p1, p2);
        assert!(p1.is_file());

        let (h3, p3) = store.put_blob(b"orphan bytes", "png").unwrap();
        assert!(p3.is_file());

        let mut live = HashSet::new();
        live.insert(Attachment::blob(&h1, "png").unwrap());
        let _guard = store.lock_writes().unwrap();
        let removed = store.garbage_collect(&live).unwrap();
        assert_eq!(removed, 1);
        assert!(p1.is_file());
        assert!(!p3.is_file());
        assert_ne!(h1, h3);

        let _ = fs::remove_dir_all(&tmp);
    }
}
