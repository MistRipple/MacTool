//! Aligned SoA binary volume snapshot (`.sidx` v2) with zero-copy read-only `mmap`
//! and atomic `mistkit::filesystem::Stage` persistence.
//!
//! Layout guarantees:
//! - Every section is padded to an 8-byte boundary.
//! - All bounds and the full CRC32 checksum are validated ONCE at open time.
//! - Hot search arrays (`name_offsets`, `parents`, `flags`, `ext_ids`, `names_arena`, sparse
//!   `pinyin`) are separated from cold metadata arrays (`sizes`, `mtimes`) so typical name-only
//!   queries never fault cold metadata pages into physical RAM.
//! - Snapshot files live strictly under `~/Library/Application Support/Sifto/volumes/` on the
//!   local filesystem and are NEVER modified in place—replacements are staged on the same volume
//!   and swapped atomically so existing read-only `Mmap` readers remain sound.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};

use std::path::{Path, PathBuf};

use std::sync::Arc;

use memmap2::Mmap;
use mistkit::filesystem::{Stage, exchange, publish};

use crate::core::model::{
    FLAG_DATA_VOLUME, FLAG_IS_HIDDEN, FileId, VolumeMeta, classify_entry, extract_extension,
    pack_flags,
};
use crate::platform::pinyin::{encode_pinyin_entry, normalize_nfc};

const MAGIC: &[u8; 8] = b"SIFTOIDX";
const FORMAT_VERSION: u32 = 2;
const HEADER_LEN: usize = 128;
const HEADER_REMOVABLE: u32 = 1;
const HEADER_FULL_DISK_ACCESS: u32 = 1 << 1;
pub const ROOT_PARENT: u32 = u32::MAX;
mod columns;
use columns::{Blocks, Column};

#[inline]
const fn align8(n: usize) -> usize {
    (n + 7) & !7
}

#[derive(Debug)]
enum Backing {
    Mmap(Mmap),
    Owned(Vec<u8>),
}

impl Backing {
    #[inline]
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Mmap(m) => m.as_ref(),
            Self::Owned(v) => v.as_slice(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SectionRanges {
    name_offsets: (usize, usize),
    parents: (usize, usize),
    flags: (usize, usize),
    ext_ids: (usize, usize),
    sizes: (usize, usize),
    mtimes: (usize, usize),
    inodes: (usize, usize),
    names_arena: (usize, usize),
    ext_offsets: (usize, usize),
    ext_arena: (usize, usize),
    pinyin_node_ids: (usize, usize),
    pinyin_offsets: (usize, usize),
    pinyin_arena: (usize, usize),
}

/// Immutable, zero-copy read-only SoA snapshot of a single volume.
#[derive(Debug)]
pub struct VolumeSnapshot {
    backing: Backing,
    ranges: SectionRanges,
    pub node_count: u32,
    pub ext_count: u32,
    pub pinyin_count: u32,
    pub meta: VolumeMeta,
    pub devices: [u64; 2],
    pub policy: u64,
    pub scanned_with_full_access: bool,
    ext_lookup: HashMap<String, u16>,
}

impl VolumeSnapshot {
    /// Opens an existing `.sidx` file via read-only `mmap` after verifying magic, version, bounds,
    /// and CRC32 checksum via `F_NOCACHE` streaming I/O so cold sections never fault into process
    /// RSS until queried.
    pub fn open_mmap(path: &Path) -> io::Result<Arc<Self>> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len() as usize;
        if len < HEADER_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot truncated",
            ));
        }
        verify_file_crc_nocache(&mut file, len)?;

        // SAFETY: `.sidx` files live exclusively in Sifto's private local App Support directory
        // and are replaced only by atomic rename (`Stage` + `exchange`/`publish`), never mutated
        // in place.
        let mmap = unsafe { Mmap::map(&file)? };
        Self::from_backing(Backing::Mmap(mmap), false)
    }

    /// Advises the macOS VM that clean file-backed snapshot pages need not remain mapped in
    /// process RSS until accessed again (safe read-only hint, zero data loss).
    pub fn advise_dontneed(&self) {
        if let Backing::Mmap(ref mmap) = self.backing
            && !mmap.is_empty()
        {
            unsafe {
                let _ = libc::madvise(
                    mmap.as_ptr().cast_mut().cast::<libc::c_void>(),
                    mmap.len(),
                    libc::MADV_DONTNEED,
                );
            }
        }
    }

    /// Loads a snapshot directly from an owned byte buffer (useful for unit tests and in-memory
    /// staging).
    pub fn from_bytes(bytes: Vec<u8>) -> io::Result<Arc<Self>> {
        Self::from_backing(Backing::Owned(bytes), true)
    }

    fn from_backing(backing: Backing, verify_crc: bool) -> io::Result<Arc<Self>> {
        let data = backing.as_bytes();
        if data.len() < HEADER_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot shorter than header",
            ));
        }
        if &data[0..8] != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid snapshot magic",
            ));
        }
        let version = read_u32(data, 8);
        if version != FORMAT_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported snapshot version {version}"),
            ));
        }
        if verify_crc {
            let expected_crc = read_u32(data, 12);
            let actual_crc = crc32fast::hash(&data[16..]);
            if expected_crc != actual_crc {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "snapshot checksum mismatch",
                ));
            }
        }

        let node_count = read_u32(data, 16);
        let ext_count = read_u32(data, 20);
        let pinyin_count = read_u32(data, 24);
        let header_flags = read_u32(data, 28);
        let last_event_id = read_u64(data, 32);
        let indexed_at = read_i64(data, 40);
        let names_len = read_u64(data, 48) as usize;
        let ext_arena_len = read_u64(data, 56) as usize;
        let pinyin_arena_len = read_u64(data, 64) as usize;
        let meta_json_len = read_u64(data, 72) as usize;
        let skipped_permission_dirs = read_u32(data, 80);

        if node_count >= crate::core::index::DELTA_BIT
            || ext_count > u16::MAX as u32
            || pinyin_count > node_count
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid snapshot counts",
            ));
        }
        let n = node_count as usize;
        let e = ext_count as usize;
        let p = pinyin_count as usize;

        let mut cursor = HEADER_LEN;
        let take = |cur: &mut usize, bytes: usize| -> io::Result<(usize, usize)> {
            let start = *cur;
            let end = start
                .checked_add(bytes)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "offset overflow"))?;
            if end > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "snapshot section out of bounds",
                ));
            }
            *cur = align8(end);
            Ok((start, end))
        };

        let meta_range = take(&mut cursor, meta_json_len)?;
        let name_offsets = take(&mut cursor, (n + 1) * 4)?;
        let parents = take(&mut cursor, n * 4)?;
        let flags = take(&mut cursor, n * 2)?;
        let ext_ids = take(&mut cursor, n * 2)?;
        let sizes = take(&mut cursor, n * 8)?;
        let mtimes = take(&mut cursor, n * 8)?;
        let inodes = take(&mut cursor, n * 8)?;
        let names_arena = take(&mut cursor, names_len)?;
        let ext_offsets = take(&mut cursor, (e + 1) * 4)?;
        let ext_arena = take(&mut cursor, ext_arena_len)?;
        let pinyin_node_ids = take(&mut cursor, p * 4)?;
        let pinyin_offsets = take(&mut cursor, (p + 1) * 4)?;
        let pinyin_arena = take(&mut cursor, pinyin_arena_len)?;

        let meta_json: serde_json::Value =
            serde_json::from_slice(&data[meta_range.0..meta_range.1]).map_err(|err| {
                io::Error::new(io::ErrorKind::InvalidData, format!("invalid meta: {err}"))
            })?;
        let uuid = meta_json["uuid"].as_str().unwrap_or_default().to_string();
        let name = meta_json["name"]
            .as_str()
            .unwrap_or("Macintosh HD")
            .to_string();
        let mount_point = PathBuf::from(meta_json["mount_point"].as_str().unwrap_or("/"));

        let ranges = SectionRanges {
            name_offsets,
            parents,
            flags,
            ext_ids,
            sizes,
            mtimes,
            inodes,
            names_arena,
            ext_offsets,
            ext_arena,
            pinyin_node_ids,
            pinyin_offsets,
            pinyin_arena,
        };

        // Build small extension lookup dictionary (< 2,000 entries typically).
        let mut ext_lookup = HashMap::with_capacity(e);
        let ext_off_slice = &data[ranges.ext_offsets.0..ranges.ext_offsets.1];
        let ext_arena_slice = &data[ranges.ext_arena.0..ranges.ext_arena.1];
        for idx in 0..e {
            let s = read_u32(ext_off_slice, idx * 4) as usize;
            let t = read_u32(ext_off_slice, (idx + 1) * 4) as usize;
            if s <= t
                && t <= ext_arena_slice.len()
                && let Ok(ext_str) = std::str::from_utf8(&ext_arena_slice[s..t])
                && let Ok(id) = u16::try_from(idx + 1)
            {
                ext_lookup.insert(ext_str.to_string(), id);
            }
        }

        Ok(Arc::new(Self {
            devices: [read_u64(data, 88), read_u64(data, 96)],
            policy: read_u64(data, 104),
            scanned_with_full_access: header_flags & HEADER_FULL_DISK_ACCESS != 0,
            backing,
            ranges,
            node_count,
            ext_count,
            pinyin_count,
            meta: VolumeMeta {
                uuid,
                name,
                mount_point,
                online: false,
                removable: header_flags & HEADER_REMOVABLE != 0,
                last_event_id,
                indexed_at,
                node_count: u64::from(node_count),
                skipped_permission_dirs,
            },
            ext_lookup,
        }))
    }

    pub(super) fn fingerprint(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(&self.backing.as_bytes()[..HEADER_LEN]).into()
    }

    #[inline]
    pub fn file_bytes_len(&self) -> usize {
        self.backing.as_bytes().len()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.node_count as usize
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.node_count == 0
    }

    #[inline]
    pub fn ext_id(&self, ext_lower: &str) -> Option<u16> {
        self.ext_lookup.get(ext_lower).copied()
    }

    #[inline]
    pub fn ext_name(&self, ext_id: u16) -> Option<&str> {
        if ext_id == 0 {
            return None;
        }
        let idx = (ext_id - 1) as usize;
        if idx >= self.ext_count as usize {
            return None;
        }
        let data = self.backing.as_bytes();
        let offs = &data[self.ranges.ext_offsets.0..self.ranges.ext_offsets.1];
        let arena = &data[self.ranges.ext_arena.0..self.ranges.ext_arena.1];
        let s = read_u32(offs, idx * 4) as usize;
        let e = read_u32(offs, (idx + 1) * 4) as usize;
        if s <= e && e <= arena.len() {
            std::str::from_utf8(&arena[s..e]).ok()
        } else {
            None
        }
    }

    #[inline]
    pub fn name_bytes(&self, idx: u32) -> &[u8] {
        let i = idx as usize;
        let data = self.backing.as_bytes();
        let offs = &data[self.ranges.name_offsets.0..self.ranges.name_offsets.1];
        let arena = &data[self.ranges.names_arena.0..self.ranges.names_arena.1];
        let s = read_u32(offs, i * 4) as usize;
        let e = read_u32(offs, (i + 1) * 4) as usize;
        if s <= e && e <= arena.len() {
            &arena[s..e]
        } else {
            b""
        }
    }

    #[inline]
    pub fn name_str(&self, idx: u32) -> &str {
        std::str::from_utf8(self.name_bytes(idx)).unwrap_or("")
    }

    #[inline]
    pub fn parent(&self, idx: u32) -> u32 {
        let data = self.backing.as_bytes();
        let slice = &data[self.ranges.parents.0..self.ranges.parents.1];
        read_u32(slice, (idx as usize) * 4)
    }

    /// Raw little-endian `u32` parent-ID column slice for branch-light sequential scans.
    #[inline]
    pub fn parents_bytes(&self) -> &[u8] {
        let data = self.backing.as_bytes();
        &data[self.ranges.parents.0..self.ranges.parents.1]
    }

    #[inline]
    pub fn flags(&self, idx: u32) -> u16 {
        let data = self.backing.as_bytes();
        let slice = &data[self.ranges.flags.0..self.ranges.flags.1];
        read_u16(slice, (idx as usize) * 2)
    }

    #[inline]
    pub fn node_ext_id(&self, idx: u32) -> u16 {
        let data = self.backing.as_bytes();
        let slice = &data[self.ranges.ext_ids.0..self.ranges.ext_ids.1];
        read_u16(slice, (idx as usize) * 2)
    }

    /// Cold metadata column: only faulted into physical RAM when size filtering/sorting/display runs.
    #[inline]
    pub fn identity(&self, id: u32) -> FileId {
        FileId {
            dev: self.devices[usize::from(self.flags(id) & FLAG_DATA_VOLUME != 0)],
            ino: read_u64(
                self.backing.as_bytes(),
                self.ranges.inodes.0 + id as usize * 8,
            ),
        }
    }
    #[inline]
    pub fn size(&self, idx: u32) -> u64 {
        let data = self.backing.as_bytes();
        let slice = &data[self.ranges.sizes.0..self.ranges.sizes.1];
        read_u64(slice, (idx as usize) * 8)
    }

    /// Cold metadata column: only faulted into physical RAM when mtime filtering/sorting/display runs.
    #[inline]
    pub fn mtime(&self, idx: u32) -> i64 {
        let data = self.backing.as_bytes();
        let slice = &data[self.ranges.mtimes.0..self.ranges.mtimes.1];
        read_i64(slice, (idx as usize) * 8)
    }

    #[inline]
    pub fn pinyin_len(&self) -> usize {
        self.pinyin_count as usize
    }

    #[inline]
    pub fn pinyin_node_id(&self, p_idx: usize) -> u32 {
        let data = self.backing.as_bytes();
        let slice = &data[self.ranges.pinyin_node_ids.0..self.ranges.pinyin_node_ids.1];
        read_u32(slice, p_idx * 4)
    }

    /// Returns `(initials_bytes, full_bytes)` for entry `p_idx` in the sparse Pinyin side-table.
    #[inline]
    pub fn pinyin_entry_bytes(&self, p_idx: usize) -> (&[u8], &[u8]) {
        let data = self.backing.as_bytes();
        let offs = &data[self.ranges.pinyin_offsets.0..self.ranges.pinyin_offsets.1];
        let arena = &data[self.ranges.pinyin_arena.0..self.ranges.pinyin_arena.1];
        let s = read_u32(offs, p_idx * 4) as usize;
        let e = read_u32(offs, (p_idx + 1) * 4) as usize;
        if s > e || e > arena.len() {
            return (b"", b"");
        }
        let slice = &arena[s..e];
        match memchr::memchr(0, slice) {
            Some(sep) => (&slice[..sep], &slice[sep + 1..]),
            None => (slice, b""),
        }
    }

    /// Binary-searches the sparse Pinyin side-table for `node_id` in O(log P).
    pub fn lookup_pinyin(&self, node_id: u32) -> Option<(&[u8], &[u8])> {
        let count = self.pinyin_count as usize;
        if count == 0 {
            return None;
        }
        let data = self.backing.as_bytes();
        let ids = &data[self.ranges.pinyin_node_ids.0..self.ranges.pinyin_node_ids.1];
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let val = read_u32(ids, mid * 4);
            if val < node_id {
                lo = mid + 1;
            } else if val > node_id {
                hi = mid;
            } else {
                return Some(self.pinyin_entry_bytes(mid));
            }
        }
        None
    }

    /// Reconstructs the full path of `idx` on demand (zero stored path strings!).
    pub fn reconstruct_path(&self, idx: u32) -> PathBuf {
        let mut segments: Vec<&str> = Vec::with_capacity(12);
        let mut cur = idx;
        let mut guard = 0usize;
        while cur != ROOT_PARENT && (cur as usize) < self.len() && guard < self.len() {
            let seg = self.name_str(cur);
            if !seg.is_empty() && seg != "/" {
                segments.push(seg);
            }
            cur = self.parent(cur);
            guard += 1;
        }
        let mut path = self.meta.mount_point.clone();
        for seg in segments.into_iter().rev() {
            path.push(seg);
        }
        path
    }

    /// Reconstructs parent directory display path on demand (e.g. `~/Documents/财务/2026`).
    pub fn reconstruct_parent_path(&self, idx: u32) -> PathBuf {
        let p = self.parent(idx);
        if p == ROOT_PARENT {
            self.meta.mount_point.clone()
        } else {
            self.reconstruct_path(p)
        }
    }
}

// ---------------------------------------------------------------------------
// Snapshot Builder & Atomic Persistence
// ---------------------------------------------------------------------------

pub struct SnapshotBuilder {
    pub meta: VolumeMeta,
    pub devices: [u64; 2],
    pub policy: u64,
    pub scanned_with_full_access: bool,
    blocks: Blocks,
    hidden: Vec<u64>,
    count: usize,
    ext_map: HashMap<String, u16>,
    ext_offsets: Vec<u32>,
    ext_arena: Vec<u8>,
    name_offsets: Column,
    names_arena: Column,
    parents: Column,
    flags: Column,
    ext_ids: Column,
    sizes: Column,
    mtimes: Column,
    inodes: Column,
    pinyin_node_ids: Column,
    pinyin_offsets: Column,
    pinyin_arena: Column,
}

impl SnapshotBuilder {
    pub fn new(meta: VolumeMeta, scratch_dir: impl Into<PathBuf>) -> Self {
        Self {
            meta,
            devices: [0; 2],
            policy: 0,
            scanned_with_full_access: false,
            blocks: Blocks::new(scratch_dir.into()),
            hidden: Vec::new(),
            count: 0,
            ext_map: HashMap::new(),
            ext_offsets: vec![0],
            ext_arena: Vec::new(),
            name_offsets: Column::offsets(),
            names_arena: Column::default(),
            parents: Column::words(),
            flags: Column::default(),
            ext_ids: Column::default(),
            sizes: Column::longs(),
            mtimes: Column::longs(),
            inodes: Column::longs(),
            pinyin_node_ids: Column::words(),
            pinyin_offsets: Column::offsets(),
            pinyin_arena: Column::default(),
        }
    }
    pub fn len(&self) -> usize {
        self.count
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn intern_ext(&mut self, ext_lower: &str) -> u16 {
        if let Some(&id) = self.ext_map.get(ext_lower) {
            return id;
        }
        let next = self.ext_map.len() + 1;
        let Ok(id) = u16::try_from(next) else {
            return 0;
        };
        self.ext_arena.extend_from_slice(ext_lower.as_bytes());
        self.ext_offsets.push(self.ext_arena.len() as u32);
        self.ext_map.insert(ext_lower.to_string(), id);
        id
    }

    /// Appends a node to the SoA columns and returns its `u32` node index.
    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        file: FileId,
        parent: u32,
        raw_name: &str,
        is_dir: bool,
        is_hidden: bool,
        is_symlink: bool,
        is_dataless: bool,
        size: u64,
        mtime: i64,
        build_pinyin: bool,
    ) -> io::Result<u32> {
        let name = normalize_nfc(raw_name);
        let has_non_ascii = !name.is_ascii();
        let ext = extract_extension(&name, is_dir);
        let category = classify_entry(ext.as_deref(), is_dir);
        let packed_flags = pack_flags(
            is_dir,
            is_hidden,
            is_symlink,
            is_dataless,
            has_non_ascii,
            category,
        );

        let py = if build_pinyin && has_non_ascii {
            encode_pinyin_entry(&name)
        } else {
            None
        };
        self.push_raw(
            file,
            parent,
            &name,
            packed_flags,
            ext.as_deref(),
            size,
            mtime,
            py.as_deref()
                .and_then(|v| v.split_once('\0'))
                .map(|(a, b)| (a.as_bytes(), b.as_bytes())),
        )
    }

    /// Appends a pre-normalized node (fast path used during snapshot compaction).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_raw(
        &mut self,
        file: FileId,
        parent: u32,
        name: &str,
        flags: u16,
        ext_lower: Option<&str>,
        size: u64,
        mtime: i64,
        pinyin_packed: Option<(&[u8], &[u8])>,
    ) -> io::Result<u32> {
        if self.count >= (crate::core::index::DELTA_BIT - 1) as usize
            || (parent != ROOT_PARENT && parent as usize >= self.count)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid snapshot node or parent",
            ));
        }
        let id = self.count as u32;
        let ext_id = ext_lower.map_or(0, |e| self.intern_ext(e));
        let mut flags = flags & !FLAG_DATA_VOLUME;
        if file.dev != 0 && file.dev == self.devices[1] {
            flags |= FLAG_DATA_VOLUME;
        }
        if parent != ROOT_PARENT && self.hidden[parent as usize / 64] & (1u64 << (parent % 64)) != 0
        {
            flags |= FLAG_IS_HIDDEN;
        }
        if id.is_multiple_of(64) {
            self.hidden.push(0);
        }
        if flags & FLAG_IS_HIDDEN != 0 {
            self.hidden[id as usize / 64] |= 1u64 << (id % 64);
        }
        let store = &mut self.blocks;
        self.names_arena.append(name.as_bytes(), store)?;
        self.name_offsets
            .append_offset(self.names_arena.len(), store)?;
        self.parents.append(&parent.to_le_bytes(), store)?;
        self.flags.append(&flags.to_le_bytes(), store)?;
        self.ext_ids.append(&ext_id.to_le_bytes(), store)?;
        self.sizes.append(&size.to_le_bytes(), store)?;
        self.mtimes.append(&mtime.to_le_bytes(), store)?;
        self.inodes.append(&file.ino.to_le_bytes(), store)?;
        if let Some((init, full)) = pinyin_packed {
            self.pinyin_node_ids.append(&id.to_le_bytes(), store)?;
            self.pinyin_arena.append(init, store)?;
            self.pinyin_arena.append(&[0], store)?;
            self.pinyin_arena.append(full, store)?;
            self.pinyin_offsets
                .append_offset(self.pinyin_arena.len(), store)?;
        }
        self.count += 1;
        Ok(id)
    }

    /// Streams the snapshot directly to disk via a same-volume `mistkit::filesystem::Stage`
    /// with an incremental CRC32 hasher (zero intermediate `Vec<u8>` copy!) and re-opens it as a
    /// read-only `Mmap`.
    pub fn write_atomic_and_open(self, target_path: &Path) -> io::Result<Arc<VolumeSnapshot>> {
        let parent = target_path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent dir"))?;
        fs::create_dir_all(parent)?;

        let stage = Stage::new(parent)?;
        let staged_file = stage.path().join("snapshot.sidx");
        {
            let file = File::create(&staged_file)?;
            let mut writer = BufWriter::with_capacity(256 * 1024, file);
            self.write_streaming(&mut writer)?;
            writer.flush()?;
            writer.get_ref().sync_all()?;
        }
        // Release all in-memory builder columns BEFORE mapping the committed snapshot.
        drop(self);

        let mapped = VolumeSnapshot::open_mmap(&staged_file)?;
        if target_path.exists() {
            exchange(&staged_file, target_path)?;
        } else {
            publish(&staged_file, target_path)?;
        }
        drop(stage);

        Ok(mapped)
    }

    fn write_streaming<W: Write + Seek>(&self, writer: &mut W) -> io::Result<()> {
        let meta_json = serde_json::json!({
            "uuid": self.meta.uuid,
            "name": self.meta.name,
            "mount_point": self.meta.mount_point.to_string_lossy(),
        });
        let meta_bytes = serde_json::to_vec(&meta_json)
            .map_err(|e| io::Error::other(format!("meta json: {e}")))?;

        let n = self.count;
        let e = self.ext_map.len();
        let p = self.pinyin_node_ids.len() / 4;

        if n >= crate::core::index::DELTA_BIT as usize
            || self.names_arena.len() > u32::MAX as usize
            || self.pinyin_arena.len() > u32::MAX as usize
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot exceeds format limits",
            ));
        }
        let mut hdr = [0u8; HEADER_LEN];
        hdr[88..96].copy_from_slice(&self.devices[0].to_le_bytes());
        hdr[96..104].copy_from_slice(&self.devices[1].to_le_bytes());
        hdr[104..112].copy_from_slice(&self.policy.to_le_bytes());
        hdr[0..8].copy_from_slice(MAGIC);
        hdr[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        hdr[16..20].copy_from_slice(&(n as u32).to_le_bytes());
        hdr[20..24].copy_from_slice(&(e as u32).to_le_bytes());
        hdr[24..28].copy_from_slice(&(p as u32).to_le_bytes());
        let mut header_flags = 0u32;
        if self.meta.removable {
            header_flags |= HEADER_REMOVABLE;
        }
        if self.scanned_with_full_access {
            header_flags |= HEADER_FULL_DISK_ACCESS;
        }
        hdr[28..32].copy_from_slice(&header_flags.to_le_bytes());
        hdr[32..40].copy_from_slice(&self.meta.last_event_id.to_le_bytes());
        hdr[40..48].copy_from_slice(&self.meta.indexed_at.to_le_bytes());
        hdr[48..56].copy_from_slice(&(self.names_arena.len() as u64).to_le_bytes());
        hdr[56..64].copy_from_slice(&(self.ext_arena.len() as u64).to_le_bytes());
        hdr[64..72].copy_from_slice(&(self.pinyin_arena.len() as u64).to_le_bytes());
        hdr[72..80].copy_from_slice(&(meta_bytes.len() as u64).to_le_bytes());
        hdr[80..84].copy_from_slice(&self.meta.skipped_permission_dirs.to_le_bytes());

        let mut hasher = crc32fast::Hasher::new();
        writer.write_all(&hdr)?;
        hasher.update(&hdr[16..]);

        stream_aligned_bytes(writer, &mut hasher, &meta_bytes)?;
        self.name_offsets
            .stream(&self.blocks, writer, &mut hasher)?;
        self.parents.stream(&self.blocks, writer, &mut hasher)?;
        self.flags.stream(&self.blocks, writer, &mut hasher)?;
        self.ext_ids.stream(&self.blocks, writer, &mut hasher)?;
        self.sizes.stream(&self.blocks, writer, &mut hasher)?;
        self.mtimes.stream(&self.blocks, writer, &mut hasher)?;
        self.inodes.stream(&self.blocks, writer, &mut hasher)?;
        self.names_arena.stream(&self.blocks, writer, &mut hasher)?;
        stream_aligned_u32(writer, &mut hasher, &self.ext_offsets)?;
        stream_aligned_bytes(writer, &mut hasher, &self.ext_arena)?;
        self.pinyin_node_ids
            .stream(&self.blocks, writer, &mut hasher)?;
        self.pinyin_offsets
            .stream(&self.blocks, writer, &mut hasher)?;
        self.pinyin_arena
            .stream(&self.blocks, writer, &mut hasher)?;

        let crc = hasher.finalize();
        writer.seek(SeekFrom::Start(12))?;
        writer.write_all(&crc.to_le_bytes())?;
        Ok(())
    }

    /// Builds an in-memory snapshot directly without touching disk (for tests or preview batches).
    pub fn build_in_memory(&self) -> io::Result<Arc<VolumeSnapshot>> {
        let mut bytes = io::Cursor::new(Vec::new());
        self.write_streaming(&mut bytes)?;
        VolumeSnapshot::from_bytes(bytes.into_inner())
    }
}

/// Verifies magic, version, and CRC32 using a single 256 KiB buffer with Darwin `F_NOCACHE`
/// so opening an 80+ MiB `.sidx` snapshot never faults cold sections into process RSS.
fn verify_file_crc_nocache(file: &mut File, len: usize) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let fd = {
        use std::os::unix::io::AsRawFd;
        let fd = file.as_raw_fd();
        unsafe {
            let _ = libc::fcntl(fd, libc::F_NOCACHE, 1);
        }
        fd
    };

    let result = (|| -> io::Result<()> {
        file.seek(SeekFrom::Start(0))?;
        let mut hdr = [0u8; HEADER_LEN];
        file.read_exact(&mut hdr)?;
        if &hdr[0..8] != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid snapshot magic",
            ));
        }
        let version = read_u32(&hdr, 8);
        if version != FORMAT_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported snapshot version {version}"),
            ));
        }
        let expected_crc = read_u32(&hdr, 12);
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&hdr[16..]);
        let mut buf = [0u8; 64 * 1024];
        let mut remaining = len.saturating_sub(HEADER_LEN);
        while remaining > 0 {
            let to_read = remaining.min(buf.len());
            let n = file.read(&mut buf[..to_read])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "snapshot truncated",
                ));
            }
            hasher.update(&buf[..n]);
            remaining -= n;
        }
        if hasher.finalize() != expected_crc {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot checksum mismatch",
            ));
        }
        Ok(())
    })();

    #[cfg(target_os = "macos")]
    unsafe {
        let _ = libc::fcntl(fd, libc::F_NOCACHE, 0);
    }

    result
}

/// Safe filename for a volume snapshot (`<sanitized-uuid>.sidx`).
pub fn snapshot_path_for_uuid(volumes_dir: &Path, uuid: &str) -> PathBuf {
    let clean: String = uuid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let stem = if clean.is_empty() {
        "root".to_string()
    } else {
        clean
    };
    volumes_dir.join(format!("{stem}.sidx"))
}

fn stream_pad_8<W: Write>(w: &mut W, h: &mut crc32fast::Hasher, len: usize) -> io::Result<()> {
    let rem = len & 7;
    if rem != 0 {
        let zeros = [0u8; 8];
        let pad = &zeros[..(8 - rem)];
        w.write_all(pad)?;
        h.update(pad);
    }
    Ok(())
}

fn stream_aligned_bytes<W: Write>(
    w: &mut W,
    h: &mut crc32fast::Hasher,
    slice: &[u8],
) -> io::Result<()> {
    w.write_all(slice)?;
    h.update(slice);
    stream_pad_8(w, h, slice.len())
}

fn stream_aligned_u32<W: Write>(
    w: &mut W,
    h: &mut crc32fast::Hasher,
    slice: &[u32],
) -> io::Result<()> {
    for &v in slice {
        let b = v.to_le_bytes();
        w.write_all(&b)?;
        h.update(&b);
    }
    stream_pad_8(w, h, slice.len() * 4)
}

#[inline]
fn read_u16(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

#[inline]
fn read_u32(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

#[inline]
fn read_u64(data: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        data[off],
        data[off + 1],
        data[off + 2],
        data[off + 3],
        data[off + 4],
        data[off + 5],
        data[off + 6],
        data[off + 7],
    ])
}

#[inline]
fn read_i64(data: &[u8], off: usize) -> i64 {
    i64::from_le_bytes([
        data[off],
        data[off + 1],
        data[off + 2],
        data[off + 3],
        data[off + 4],
        data[off + 5],
        data[off + 6],
        data[off + 7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::{FileCategory, flags_category};

    fn sample_meta() -> VolumeMeta {
        VolumeMeta {
            uuid: "TEST-VOL-001".to_string(),
            name: "Macintosh HD".to_string(),
            mount_point: PathBuf::from("/"),
            online: true,
            removable: false,
            last_event_id: 42_000,
            indexed_at: 1_765_800_000,
            node_count: 0,
            skipped_permission_dirs: 0,
        }
    }

    #[test]
    fn roundtrips_atomic_mmap_snapshot_and_verifies_crc() {
        let tmp = tempfile::tempdir().unwrap();
        let target = snapshot_path_for_uuid(tmp.path(), "TEST-VOL-001");

        let mut b = SnapshotBuilder::new(sample_meta(), tmp.path());
        let users = b
            .push(
                Default::default(),
                ROOT_PARENT,
                "Users",
                true,
                false,
                false,
                false,
                0,
                100,
                true,
            )
            .unwrap();
        let docs = b
            .push(
                Default::default(),
                users,
                "Documents",
                true,
                false,
                false,
                false,
                0,
                200,
                true,
            )
            .unwrap();
        let pdf = b
            .push(
                Default::default(),
                docs,
                "2026年12月_报销发票.pdf",
                false,
                false,
                false,
                false,
                2_400_000,
                1_765_800_000,
                true,
            )
            .unwrap();

        let snap = b.write_atomic_and_open(&target).unwrap();
        assert_eq!(snap.len(), 3);
        assert_eq!(snap.name_str(pdf), "2026年12月_报销发票.pdf");
        assert_eq!(snap.size(pdf), 2_400_000);
        assert_eq!(snap.mtime(pdf), 1_765_800_000);
        assert_eq!(flags_category(snap.flags(pdf)), FileCategory::Document);
        assert_eq!(snap.ext_name(snap.node_ext_id(pdf)), Some("pdf"));
        assert_eq!(
            snap.reconstruct_path(pdf),
            PathBuf::from("/Users/Documents/2026年12月_报销发票.pdf")
        );
        let (init, full) = snap.lookup_pinyin(pdf).expect("cjk pinyin");
        assert!(std::str::from_utf8(init).unwrap().contains("bxfp"));
        assert!(std::str::from_utf8(full).unwrap().contains("baoxiaofapiao"));

        // Corrupt a single byte and ensure both in-memory and F_NOCACHE mmap checksum reject it.
        let mut raw = fs::read(&target).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x55;
        assert!(VolumeSnapshot::from_bytes(raw.clone()).is_err());
        let bad_path = tmp.path().join("corrupt.sidx");
        fs::write(&bad_path, &raw).unwrap();
        assert!(VolumeSnapshot::open_mmap(&bad_path).is_err());
    }
}
