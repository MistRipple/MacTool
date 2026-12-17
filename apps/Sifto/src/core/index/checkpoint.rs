//! Atomic checkpoints persist only the bounded overlay. The immutable base's
//! fingerprint prevents an old checkpoint from being paired with a new scan.
use super::*;
use mistkit::filesystem::{Stage, exchange, publish};
use serde::{Deserialize, Serialize};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};

const MAGIC: &[u8; 8] = b"SIFTODL1";
const HEADER: usize = 44;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Row {
    dev: u64,
    ino: u64,
    parent: u32,
    name: String,
    flags: u16,
    ext: Option<String>,
    size: u64,
    mtime: i64,
    pinyin: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct State {
    cursor: u64,
    read_failed: bool,
    tombstones: Vec<u64>,
    times: HashMap<u32, i64>,
    rows: Vec<Option<Row>>,
}

struct CheckedWriter<W> {
    inner: W,
    checksum: crc32fast::Hasher,
    bytes: u64,
}
impl<W: Write> Write for CheckedWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.bytes + data.len() as u64 > MAX_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let n = self.inner.write(data)?;
        self.checksum.update(&data[..n]);
        self.bytes += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(super) fn path(dir: &Path, uuid: &str) -> PathBuf {
    snapshot_path_for_uuid(dir, uuid).with_extension("sdelta")
}

/// Unlinking the base is the atomic commit boundary. A crash before it leaves
/// both files usable. A crash after it can leave only an orphaned checkpoint,
/// which is never loaded without a base and is reclaimed at the next import.
pub(super) fn remove_snapshot(dir: &Path, uuid: &str) -> io::Result<()> {
    let base = snapshot_path_for_uuid(dir, uuid);
    let overlay = path(dir, uuid);
    fs::remove_file(base)?;
    let _ = fs::remove_file(overlay);
    Ok(())
}

impl VolumeStore {
    pub(in crate::core) fn checkpoint_fits(&self) -> bool {
        let mut estimate = 1024
            + self.tombstones.len() as u64 * 24
            + self.dir_times.len() as u64 * 48
            + self.delta.len() as u64 * 256;
        for i in 0..self.delta.len() {
            let strings = self.delta.names[i].len()
                + self.delta.exts[i].as_deref().map_or(0, str::len)
                + self.delta.pinyin[i].as_deref().map_or(0, str::len);
            estimate = estimate.saturating_add(strings as u64 * 6);
        }
        estimate <= MAX_BYTES
    }

    pub(super) fn checkpoint(&mut self, dir: &Path) -> io::Result<u32> {
        if self.pending_edits() >= super::super::maintenance::MAX_EDITS || !self.checkpoint_fits() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let base = self.base.as_ref().ok_or(io::ErrorKind::InvalidData)?;
        let state = State {
            cursor: self.meta.last_event_id,
            read_failed: self.maintenance.read_failed,
            tombstones: self.tombstones.as_ref().clone(),
            times: self.dir_times.as_ref().clone(),
            rows: (0..self.delta.len())
                .map(|i| {
                    (!self.delta.deleted[i]).then(|| Row {
                        dev: self.delta.ids[i].dev,
                        ino: self.delta.ids[i].ino,
                        parent: self.delta.parents[i],
                        name: self.delta.names[i].to_string(),
                        flags: self.delta.flags[i],
                        ext: self.delta.exts[i].as_deref().map(str::to_owned),
                        size: self.delta.sizes[i],
                        mtime: self.delta.mtimes[i],
                        pinyin: self.delta.pinyin[i].as_deref().map(str::to_owned),
                    })
                })
                .collect(),
        };
        fs::create_dir_all(dir)?;
        let stage = Stage::new(dir)?;
        let staged = stage.path().join("overlay");
        let file = fs::File::create(&staged)?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        writer.write_all(MAGIC)?;
        writer.write_all(&base.fingerprint())?;
        writer.write_all(&[0; 4])?;
        let mut checked = CheckedWriter {
            inner: writer,
            checksum: crc32fast::Hasher::new(),
            bytes: HEADER as u64,
        };
        serde_json::to_writer(&mut checked, &state).map_err(|e| {
            io::Error::new(e.io_error_kind().unwrap_or(io::ErrorKind::InvalidData), e)
        })?;
        let checksum = checked.checksum.finalize();
        let mut writer = checked.inner;
        writer.seek(SeekFrom::Start(40))?;
        writer.write_all(&checksum.to_le_bytes())?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        let target = path(dir, &self.meta.uuid);
        if target.exists() {
            exchange(&staged, &target)?;
        } else {
            publish(&staged, &target)?;
        }
        self.maintenance = self.maintenance.compacted();
        Ok(self.revision)
    }

    pub(super) fn restore_checkpoint(&mut self, dir: &Path) -> io::Result<()> {
        let target = path(dir, &self.meta.uuid);
        let mut file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&target)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid overlay checkpoint");
        if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_BYTES {
            return Err(invalid());
        }
        let mut header = [0; HEADER];
        file.read_exact(&mut header)?;
        if &header[..8] != MAGIC {
            return Err(invalid());
        }
        let base = self.base.as_ref().ok_or_else(invalid)?;
        // A crash after base publication can leave its former checkpoint.
        // That checkpoint belongs to a different generation and contributes no edits.
        if header[8..40] != base.fingerprint() {
            // A completed base publication supersedes this overlay. Cleanup
            // failure does not make that new, already verified base incomplete.
            let _ = fs::remove_file(&target);
            return Ok(());
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES
            || crc32fast::hash(&bytes) != u32::from_le_bytes(header[40..44].try_into().unwrap())
        {
            return Err(invalid());
        }
        let state: State = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if state.cursor < base.meta.last_event_id
            || state.rows.len() >= super::super::maintenance::MAX_EDITS
            || state.tombstones.len() != base.len().div_ceil(64)
            || state.times.len() >= super::super::maintenance::MAX_EDITS
        {
            return Err(invalid());
        }
        if !base.len().is_multiple_of(64)
            && state
                .tombstones
                .last()
                .is_some_and(|word| word >> (base.len() % 64) != 0)
        {
            return Err(invalid());
        }
        let mut next = self.clone();
        next.tombstoned_count = state
            .tombstones
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum();
        next.tombstones = Arc::new(state.tombstones);
        next.dir_times = Arc::new(state.times);
        let mut delta = DeltaStore::default();
        for row in state.rows {
            let i = delta.len();
            let (id, parent, name, flags, ext, size, mtime, pinyin, deleted) = match row {
                Some(row) => {
                    if row.name.is_empty()
                        || row.name == "."
                        || row.name == ".."
                        || row.name.contains(['/', '\0'])
                        || row.name.len() > 1024
                    {
                        return Err(invalid());
                    }
                    delta.live += 1;
                    (
                        FileId {
                            dev: row.dev,
                            ino: row.ino,
                        },
                        row.parent,
                        row.name,
                        row.flags,
                        row.ext,
                        row.size,
                        row.mtime,
                        row.pinyin,
                        false,
                    )
                }
                None => (
                    FileId { dev: 0, ino: 0 },
                    ROOT_PARENT,
                    String::new(),
                    0,
                    None,
                    0,
                    0,
                    None,
                    true,
                ),
            };
            if !deleted
                && parent != ROOT_PARENT
                && (parent >= make_delta_id(i)
                    || !if is_delta_id(parent) {
                        let p = delta_index(parent);
                        p < delta.len() && !delta.deleted[p] && flags_is_dir(delta.flags[p])
                    } else {
                        (parent as usize) < base.len()
                            && !next.is_base_deleted(parent)
                            && flags_is_dir(base.flags(parent))
                    })
            {
                return Err(invalid());
            }
            delta.ids.push(id);
            delta.parents.push(parent);
            delta.names.push(name.into());
            delta.flags.push(flags);
            delta.exts.push(ext.map(Into::into));
            delta.sizes.push(size);
            delta.mtimes.push(mtime);
            delta.pinyin.push(pinyin.map(Into::into));
            delta.deleted.push(deleted);
        }
        if next.dir_times.keys().any(|&id| {
            id as usize >= base.len() || next.is_base_deleted(id) || !flags_is_dir(base.flags(id))
        }) {
            return Err(invalid());
        }
        // No live base descendant may outlive its retired parent.
        for id in 0..base.node_count {
            let parent = base.parent(id);
            if !next.is_base_deleted(id)
                && parent != ROOT_PARENT
                && ((parent as usize) >= base.len() || next.is_base_deleted(parent))
            {
                return Err(invalid());
            }
        }
        next.delta = Arc::new(delta);
        if next.pending_edits() >= super::super::maintenance::MAX_EDITS {
            return Err(invalid());
        }
        next.meta.last_event_id = state.cursor;
        next.meta.node_count = next.live_node_count();
        next.maintenance.read_failed = state.read_failed;
        *self = next;
        Ok(())
    }
}

use std::os::unix::fs::OpenOptionsExt;

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(dir: &Path) -> VolumeStore {
        let meta = VolumeMeta {
            uuid: "checkpoint-test".into(),
            name: "Fixture".into(),
            mount_point: "/".into(),
            online: true,
            removable: true,
            last_event_id: 10,
            indexed_at: 20,
            node_count: 0,
            skipped_permission_dirs: 0,
        };
        let mut builder = SnapshotBuilder::new(meta, dir);
        builder
            .push(
                Default::default(),
                ROOT_PARENT,
                "docs",
                true,
                false,
                false,
                false,
                0,
                10,
                true,
            )
            .unwrap();
        builder
            .push(
                Default::default(),
                0,
                "old.txt",
                false,
                false,
                false,
                false,
                4,
                10,
                true,
            )
            .unwrap();
        for n in 0..4096 {
            builder
                .push(
                    Default::default(),
                    ROOT_PARENT,
                    &format!("stable-{n}.bin"),
                    false,
                    false,
                    false,
                    false,
                    n,
                    10,
                    true,
                )
                .unwrap();
        }
        VolumeStore::from_snapshot(
            builder
                .write_atomic_and_open(&snapshot_path_for_uuid(dir, "checkpoint-test"))
                .unwrap(),
            true,
        )
    }

    fn child(name: &str, is_dir: bool, mtime: i64) -> FreshChild {
        FreshChild {
            id: Default::default(),
            name: name.into(),
            is_dir,
            is_hidden: name.starts_with('.'),
            is_symlink: name == "link",
            is_dataless: name == "cloud",
            size: 15,
            mtime,
        }
    }

    fn edit(v: &mut VolumeStore) {
        v.apply_dir_refresh(
            Path::new("/docs"),
            Some(&[child("旧文件.pdf", false, 20), child("folder", true, 20)]),
            11,
            true,
        );
        v.apply_dir_refresh(
            Path::new("/docs/folder"),
            Some(&[child("deep.txt", false, 20)]),
            12,
            true,
        );
        v.apply_dir_refresh(
            Path::new("/docs"),
            Some(&[
                child("报销单.pdf", false, 30),
                child(".hidden", false, 30),
                child("link", false, 30),
                child("cloud", false, 30),
                child("folder", true, 30),
            ]),
            13,
            true,
        );
        let batch = [(
            PathBuf::from("/"),
            Some(Listing {
                scope: Scope::Names(["docs".into()].into()),
                children: vec![child("docs", true, 99)],
            }),
        )];
        v.apply_dir_refresh_batch(&batch, 14, true);
    }

    type Entry = (u32, PathBuf, FileId, u16, u64, i64, Option<String>);
    fn contents(v: &VolumeStore) -> Vec<Entry> {
        (0..v.base.as_ref().unwrap().len() + v.delta.len())
            .map(|n| {
                if n < v.base.as_ref().unwrap().len() {
                    n as u32
                } else {
                    make_delta_id(n - v.base.as_ref().unwrap().len())
                }
            })
            .filter(|&id| v.live(id))
            .map(|id| {
                (
                    id,
                    v.reconstruct_path(id),
                    v.node_identity(id),
                    v.node_flags(id),
                    v.node_size(id),
                    v.node_mtime(id),
                    v.node_pinyin(id).map(|(a, b)| {
                        format!(
                            "{}|{}",
                            String::from_utf8_lossy(a),
                            String::from_utf8_lossy(b)
                        )
                    }),
                )
            })
            .collect()
    }

    #[test]
    fn overlay_roundtrip_keeps_ids_metadata_and_the_immutable_base() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = fixture(dir.path());
        let base_path = snapshot_path_for_uuid(dir.path(), &v.meta.uuid);
        let original = fs::read(&base_path).unwrap();
        edit(&mut v);
        v.maintenance.read_failed = true;
        let before = contents(&v);
        let cursor = v.cursor();
        let revision = v.revision;
        let edits = v.pending_edits();
        v.checkpoint(dir.path()).unwrap();
        assert_eq!(v.revision, revision);
        assert_eq!(v.cursor(), cursor);
        assert_eq!(v.pending_edits(), edits);
        assert_eq!(v.maintenance.deadline(), None);
        assert!(v.maintenance.read_failed);
        assert_eq!(fs::read(&base_path).unwrap(), original);
        let bytes = fs::metadata(path(dir.path(), &v.meta.uuid)).unwrap().len();
        assert!(bytes < original.len() as u64 / 20);
        let mut restored =
            VolumeStore::from_snapshot(VolumeSnapshot::open_mmap(&base_path).unwrap(), false);
        restored.restore_checkpoint(dir.path()).unwrap();
        assert_eq!(contents(&restored), before);
        assert_eq!(restored.delta.len(), v.delta.len());
        assert_eq!(restored.live_node_count(), v.live_node_count());
        assert_eq!(restored.meta.last_event_id, 14);
        assert_eq!(restored.meta.node_count, restored.live_node_count());
        assert!(restored.maintenance.read_failed);
        assert!(!restored.meta.online);
    }

    fn rewrite(bytes: &[u8], change: impl FnOnce(&mut State)) -> Vec<u8> {
        let mut state: State = serde_json::from_slice(&bytes[HEADER..]).unwrap();
        change(&mut state);
        let payload = serde_json::to_vec(&state).unwrap();
        let mut result = bytes[..HEADER].to_vec();
        result[40..44].copy_from_slice(&crc32fast::hash(&payload).to_le_bytes());
        result.extend(payload);
        result
    }

    #[test]
    fn corrupt_and_semantically_invalid_checkpoints_never_partially_restore() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = fixture(dir.path());
        edit(&mut v);
        v.checkpoint(dir.path()).unwrap();
        let target = path(dir.path(), &v.meta.uuid);
        let good = fs::read(&target).unwrap();
        let base = Arc::clone(v.base.as_ref().unwrap());
        let mut wrong_crc = good.clone();
        *wrong_crc.last_mut().unwrap() ^= 1;
        let variants = [
            wrong_crc,
            good[..30].to_vec(),
            rewrite(&good, |s| s.cursor = 1),
            rewrite(&good, |s| s.tombstones.clear()),
            rewrite(&good, |s| *s.tombstones.last_mut().unwrap() |= 1 << 63),
            rewrite(&good, |s| {
                s.times.insert(1, 200);
            }),
            rewrite(&good, |s| {
                s.rows.iter_mut().flatten().next().unwrap().parent = make_delta_id(200)
            }),
            rewrite(&good, |s| {
                s.rows.iter_mut().flatten().next().unwrap().name = "../outside".into()
            }),
            rewrite(&good, |s| s.tombstones[0] |= 1),
        ];
        for broken in variants {
            fs::write(&target, broken).unwrap();
            let mut original = VolumeStore::from_snapshot(Arc::clone(&base), true);
            let before = contents(&original);
            assert!(original.restore_checkpoint(dir.path()).is_err());
            assert_eq!(contents(&original), before);
            assert!(original.delta.is_empty());
            assert_eq!(original.meta.last_event_id, 10);
            let mut engine = IndexEngine::new();
            engine.load_saved_snapshots(dir.path(), &HashSet::from([v.meta.uuid.clone()]));
            assert_eq!(engine.volumes.len(), 1);
            assert!(engine.volumes[0].maintenance.read_failed);
            assert!(engine.volumes[0].maintenance.gap());
        }
    }

    #[test]
    fn stale_overlay_is_discarded_after_a_new_base_and_failed_save_is_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = fixture(dir.path());
        edit(&mut v);
        v.checkpoint(dir.path()).unwrap();
        let target = path(dir.path(), &v.meta.uuid);
        let saved = fs::read(&target).unwrap();
        let base_path = snapshot_path_for_uuid(dir.path(), &v.meta.uuid);
        let original = fs::read(&base_path).unwrap();
        v.apply_dir_refresh(Path::new("/docs/folder"), Some(&[]), 15, true);
        assert!(v.checkpoint(&base_path).is_err());
        assert_eq!(fs::read(&target).unwrap(), saved);
        assert_eq!(fs::read(&base_path).unwrap(), original);
        assert!(v.maintenance.deadline().is_some());
        v.checkpoint(dir.path()).unwrap();
        let before = contents(&v)
            .into_iter()
            .map(|(_, p, ..)| p)
            .collect::<HashSet<_>>();
        v.compact_to_disk(dir.path()).unwrap();
        assert!(!target.exists());
        fs::write(&target, saved).unwrap(); // Simulate a crash before stale-file cleanup.
        let mut restored = VolumeStore::from_snapshot(Arc::clone(v.base.as_ref().unwrap()), true);
        restored.restore_checkpoint(dir.path()).unwrap();
        assert!(restored.delta.is_empty());
        assert_eq!(
            contents(&restored)
                .into_iter()
                .map(|(_, p, ..)| p)
                .collect::<HashSet<_>>(),
            before
        );
        assert!(!target.exists());
    }

    #[test]
    fn oversized_and_redirected_checkpoint_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = fixture(dir.path());
        let target = path(dir.path(), &v.meta.uuid);
        let external = dir.path().join("untouched");
        fs::write(&external, b"keep").unwrap();
        std::os::unix::fs::symlink(&external, &target).unwrap();
        assert!(v.restore_checkpoint(dir.path()).is_err());
        assert_eq!(fs::read(&external).unwrap(), b"keep");
        fs::remove_file(&target).unwrap();
        fs::File::create(&target)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(v.restore_checkpoint(dir.path()).is_err());
        assert!(v.delta.is_empty());
    }

    #[test]
    fn forgetting_commits_at_base_removal_and_never_hides_uncommitted_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = fixture(dir.path());
        edit(&mut v);
        v.checkpoint(dir.path()).unwrap();
        let base_path = snapshot_path_for_uuid(dir.path(), &v.meta.uuid);
        let target = path(dir.path(), &v.meta.uuid);
        let saved = fs::read(&target).unwrap();
        let base_bytes = fs::read(&base_path).unwrap();
        fs::remove_file(&base_path).unwrap();
        assert!(remove_snapshot(dir.path(), &v.meta.uuid).is_err());
        assert_eq!(fs::read(&target).unwrap(), saved);
        fs::write(&base_path, base_bytes).unwrap();
        remove_snapshot(dir.path(), &v.meta.uuid).unwrap();
        assert!(!target.exists() && !base_path.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(!contents(&v).is_empty()); // Existing mapped readers remain safe.
    }

    #[test]
    fn interrupted_forget_leaves_only_an_orphan_that_import_reclaims() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = fixture(dir.path());
        edit(&mut v);
        v.checkpoint(dir.path()).unwrap();
        let base_path = snapshot_path_for_uuid(dir.path(), &v.meta.uuid);
        let overlay = path(dir.path(), &v.meta.uuid);
        // Simulate process death at the only destructive commit boundary.
        fs::remove_file(base_path).unwrap();
        let external = dir.path().join("untouched");
        fs::write(&external, b"keep").unwrap();
        let link = dir.path().join("orphan.sdelta");
        std::os::unix::fs::symlink(&external, &link).unwrap();
        let mut index = IndexEngine::new();
        index.load_saved_snapshots(dir.path(), &HashSet::new());
        assert!(index.volumes.is_empty());
        assert!(!overlay.exists());
        assert!(!link.exists());
        assert_eq!(fs::read(&external).unwrap(), b"keep");
        assert!(!contents(&v).is_empty());
    }
}
