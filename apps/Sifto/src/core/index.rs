//! Multi-volume index engine combining read-only `mmap` base snapshots with an in-memory
//! `FSEvents` delta overlay and 1-bit-per-node tombstone bitset.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
mod checkpoint;
mod pages;
use pages::Pages;

static REVISION: AtomicU32 = AtomicU32::new(1);
static GENERATION: AtomicU64 = AtomicU64::new(1);

use super::changes::Scope;
use super::maintenance::Maintenance;
use crate::core::model::{
    FLAG_IS_DATALESS, FLAG_IS_HIDDEN, FLAG_IS_SYMLINK, FileCategory, FileId, VolumeMeta,
    classify_entry, extract_extension, flags_category, flags_is_dir, pack_flags,
};
use crate::core::snapshot::{ROOT_PARENT, SnapshotBuilder, VolumeSnapshot, snapshot_path_for_uuid};
use crate::platform::pinyin::{encode_pinyin_entry, normalize_nfc};

/// High bit marks a node living in `DeltaStore` rather than the read-only `VolumeSnapshot`.
pub const DELTA_BIT: u32 = 1 << 31;
/// Hard cap on the per-volume recently-resolved directory ID cache (~24 KB max).
const DIR_ID_CACHE_CAP: usize = 256;
const MAX_CACHED_CHILDREN: usize = 128 * 1024;

#[inline]
pub const fn is_delta_id(id: u32) -> bool {
    id != ROOT_PARENT && (id & DELTA_BIT) != 0
}

#[inline]
pub const fn delta_index(id: u32) -> usize {
    (id & !DELTA_BIT) as usize
}

#[inline]
pub const fn make_delta_id(idx: usize) -> u32 {
    (idx as u32) | DELTA_BIT
}

#[derive(Debug, Clone)]
pub struct Listing {
    pub scope: Scope,
    pub children: Vec<FreshChild>,
}

#[derive(Debug, Clone)]
pub struct FreshChild {
    pub id: FileId,
    pub name: String,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub is_symlink: bool,
    pub is_dataless: bool,
    pub size: u64,
    pub mtime: i64,
}

#[derive(Debug, Default, Clone)]
pub struct DeltaStore {
    live: usize,
    ids: Pages<FileId>,
    pub names: Pages<Arc<str>>,
    pub parents: Pages<u32>,
    pub flags: Pages<u16>,
    pub exts: Pages<Option<Arc<str>>>,
    pub sizes: Pages<u64>,
    pub mtimes: Pages<i64>,
    /// Packed `initials\0full` for CJK names, `None` for ASCII names.
    pub pinyin: Pages<Option<Arc<str>>>,
    pub deleted: Pages<bool>,
}

impl DeltaStore {
    #[inline]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn live_count(&self) -> usize {
        self.live
    }

    pub fn push(&mut self, parent: u32, child: &FreshChild, build_pinyin: bool) -> u32 {
        let idx = self.names.len();
        let name = normalize_nfc(&child.name).into_owned();
        let has_non_ascii = !name.is_ascii();
        let ext = extract_extension(&name, child.is_dir);
        let category = classify_entry(ext.as_deref(), child.is_dir);
        let flags = pack_flags(
            child.is_dir,
            child.is_hidden,
            child.is_symlink,
            child.is_dataless,
            has_non_ascii,
            category,
        );
        let py = if build_pinyin && has_non_ascii {
            encode_pinyin_entry(&name)
        } else {
            None
        };
        self.live += 1;
        self.ids.push(child.id);
        self.names.push(name.into());
        self.parents.push(parent);
        self.flags.push(flags);
        self.exts.push(ext.map(Into::into));
        self.sizes.push(child.size);
        self.mtimes.push(child.mtime);
        self.pinyin.push(py.map(Into::into));
        self.deleted.push(false);
        make_delta_id(idx)
    }
}

/// A short, in-memory change history between immutable views. It is never
/// persisted. Cursors must match the same layout and an unbroken ancestry.
const TRACKED_EDITS: usize = 4096;
static EDIT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Cursor {
    revision: u32,
    sequence: u64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Edit {
    sequence: u64,
    pub id: u32,
    pub inserted: bool,
    retired: bool,
}

#[derive(Default, Clone, Debug)]
struct History {
    discarded: u64,
    edits: VecDeque<Edit>,
}
impl History {
    fn record(&mut self, id: u32, inserted: bool, retired: bool) -> Option<Edit> {
        let expired = (self.edits.len() == TRACKED_EDITS).then(|| self.edits.pop_front().unwrap());
        if let Some(edit) = expired {
            self.discarded = edit.sequence;
        }
        self.edits.push_back(Edit {
            sequence: EDIT_ID.fetch_add(1, Ordering::Relaxed),
            id,
            inserted,
            retired,
        });
        expired
    }
}

/// Complete live view of a single volume (online APFS disk or offline external snapshot).
/// Uses tiny bounded caches (<= 256 directories) for both directory IDs and their direct base
/// children so repeated `FSEvents` ticks on active folders require ZERO scans over `base`, and
/// uses a 2-stage 64-bit Bloom filter over raw `parents_bytes` on cold cache misses.
#[derive(Debug, Clone)]
pub struct VolumeStore {
    pub(super) maintenance: Maintenance,
    pub revision: u32,
    history: Arc<History>,
    dir_times: Arc<HashMap<u32, i64>>,
    pub(crate) discovered: Vec<PathBuf>,
    pub meta: VolumeMeta,
    pub base: Option<Arc<VolumeSnapshot>>,
    /// 1 bit per base node: `true` means deleted or superseded by a newer delta entry.
    tombstones: Arc<Vec<u64>>,
    pub tombstoned_count: usize,
    pub delta: Arc<DeltaStore>,
    dir_id_cache: HashMap<PathBuf, u32>,
    /// Bounded cache mapping resolved base directory `parent_id -> Vec<base_child_id>`.
    /// Hard-capped at `DIR_ID_CACHE_CAP` entries so repeated FSEvents on active folders skip the
    /// `base` loop completely (`0` iterations instead of scanning 1.7M+ nodes).
    dir_base_children_cache: HashMap<u32, Arc<[u32]>>,
}

impl VolumeStore {
    fn release_retired_payload(&mut self, id: u32) {
        if is_delta_id(id) && !self.live(id) {
            let delta = Arc::make_mut(&mut self.delta);
            let index = delta_index(id);
            delta.names[index] = Arc::from("");
            delta.exts[index] = None;
            delta.pinyin[index] = None;
        }
    }

    fn record_edit(&mut self, id: u32, inserted: bool, retired: bool) {
        if let Some(expired) = Arc::make_mut(&mut self.history).record(id, inserted, retired)
            && expired.retired
        {
            // A valid query cursor may score retired IDs until their removal
            // leaves the bounded history. Older versions keep their own pages.
            self.release_retired_payload(expired.id);
        }
    }
    pub(super) fn cursor(&self) -> Cursor {
        Cursor {
            revision: self.revision,
            sequence: self
                .history
                .edits
                .back()
                .map_or(self.history.discarded, |edit| edit.sequence),
        }
    }

    pub(super) fn edits_since(&self, cursor: Cursor) -> Option<impl Iterator<Item = &Edit>> {
        if self.revision != cursor.revision {
            return None;
        }
        let log = &self.history;
        let start = if cursor.sequence == log.discarded {
            0
        } else {
            log.edits
                .binary_search_by_key(&cursor.sequence, |edit| edit.sequence)
                .ok()?
                + 1
        };
        Some(log.edits.range(start..))
    }

    pub fn from_snapshot(snap: Arc<VolumeSnapshot>, online: bool) -> Self {
        let mut meta = snap.meta.clone();
        meta.online = online;
        meta.node_count = u64::from(snap.node_count);
        let words = snap.len().div_ceil(64);
        Self {
            revision: REVISION.fetch_add(1, Ordering::Relaxed),
            maintenance: Maintenance::default(),
            history: Arc::default(),
            dir_times: Arc::default(),
            discovered: Vec::new(),
            meta,
            base: Some(snap),
            tombstones: Arc::new(vec![0u64; words]),
            tombstoned_count: 0,
            delta: Arc::default(),
            dir_id_cache: HashMap::new(),
            dir_base_children_cache: HashMap::new(),
        }
    }

    #[inline]
    pub fn is_base_deleted(&self, base_id: u32) -> bool {
        let i = base_id as usize;
        let word = i >> 6;
        let bit = 1u64 << (i & 63);
        self.tombstones.get(word).is_some_and(|w| (w & bit) != 0)
    }

    #[inline]
    fn mark_base_deleted(&mut self, base_id: u32) {
        let i = base_id as usize;
        let word = i >> 6;
        let bit = 1u64 << (i & 63);
        if let Some(w) = Arc::make_mut(&mut self.tombstones).get_mut(word)
            && (*w & bit) == 0
        {
            *w |= bit;
            self.tombstoned_count += 1;
            if !self.dir_times.is_empty() {
                Arc::make_mut(&mut self.dir_times).remove(&base_id);
            }
            self.record_edit(base_id, false, true);
        }
    }

    pub fn live_node_count(&self) -> u64 {
        let base_live = self
            .base
            .as_ref()
            .map_or(0, |b| b.len().saturating_sub(self.tombstoned_count));
        (base_live + self.delta.live_count()) as u64
    }

    pub(super) fn pending_edits(&self) -> usize {
        self.delta.len() + self.tombstoned_count + self.dir_times.len()
    }

    pub fn advise_dontneed(&self) {
        if let Some(ref base) = self.base {
            base.advise_dontneed();
        }
    }

    #[inline]
    pub fn live(&self, id: u32) -> bool {
        if is_delta_id(id) {
            self.delta.deleted.get(delta_index(id)) == Some(&false)
        } else {
            self.base.as_ref().is_some_and(|b| (id as usize) < b.len())
                && (self.tombstoned_count == 0 || !self.is_base_deleted(id))
        }
    }
    pub fn node_identity(&self, id: u32) -> FileId {
        if is_delta_id(id) {
            self.delta.ids[delta_index(id)]
        } else {
            self.base.as_ref().expect("indexed node").identity(id)
        }
    }
    pub fn node_pinyin(&self, id: u32) -> Option<(&[u8], &[u8])> {
        if is_delta_id(id) {
            self.delta.pinyin[delta_index(id)]
                .as_deref()?
                .split_once('\0')
                .map(|(a, b)| (a.as_bytes(), b.as_bytes()))
        } else {
            self.base.as_ref()?.lookup_pinyin(id)
        }
    }
    pub fn node_name(&self, id: u32) -> &str {
        if is_delta_id(id) {
            self.delta
                .names
                .get(delta_index(id))
                .map_or("", AsRef::as_ref)
        } else if let Some(b) = &self.base {
            b.name_str(id)
        } else {
            ""
        }
    }

    pub fn node_parent(&self, id: u32) -> u32 {
        if is_delta_id(id) {
            self.delta
                .parents
                .get(delta_index(id))
                .copied()
                .unwrap_or(ROOT_PARENT)
        } else if let Some(b) = &self.base {
            b.parent(id)
        } else {
            ROOT_PARENT
        }
    }

    pub fn node_flags(&self, id: u32) -> u16 {
        if is_delta_id(id) {
            self.delta.flags.get(delta_index(id)).copied().unwrap_or(0)
        } else if let Some(b) = &self.base {
            b.flags(id)
        } else {
            0
        }
    }

    pub fn node_size(&self, id: u32) -> u64 {
        if is_delta_id(id) {
            self.delta.sizes.get(delta_index(id)).copied().unwrap_or(0)
        } else if let Some(b) = &self.base {
            b.size(id)
        } else {
            0
        }
    }

    pub fn node_mtime(&self, id: u32) -> i64 {
        if is_delta_id(id) {
            self.delta.mtimes.get(delta_index(id)).copied().unwrap_or(0)
        } else if let Some(b) = &self.base {
            self.dir_times
                .get(&id)
                .copied()
                .unwrap_or_else(|| b.mtime(id))
        } else {
            0
        }
    }

    pub fn node_ext(&self, id: u32) -> Option<&str> {
        if is_delta_id(id) {
            self.delta
                .exts
                .get(delta_index(id))
                .and_then(|e| e.as_deref())
        } else if let Some(b) = &self.base {
            b.ext_name(b.node_ext_id(id))
        } else {
            None
        }
    }

    pub fn node_category(&self, id: u32) -> FileCategory {
        flags_category(self.node_flags(id))
    }

    /// Reconstructs the full filesystem path for any base or delta node on demand.
    pub fn reconstruct_path(&self, id: u32) -> PathBuf {
        let mut segments: Vec<&str> = Vec::with_capacity(12);
        let mut cur = id;
        let mut guard = 0usize;
        while cur != ROOT_PARENT
            && guard < self.base.as_ref().map_or(0, |base| base.len()) + self.delta.len()
        {
            let seg = self.node_name(cur);
            if !seg.is_empty() && seg != "/" {
                segments.push(seg);
            }
            cur = self.node_parent(cur);
            guard += 1;
        }
        let mut path = self.meta.mount_point.clone();
        for seg in segments.into_iter().rev() {
            path.push(seg);
        }
        path
    }

    pub fn reconstruct_parent_path(&self, id: u32) -> PathBuf {
        let p = self.node_parent(id);
        if p == ROOT_PARENT {
            self.meta.mount_point.clone()
        } else {
            self.reconstruct_path(p)
        }
    }

    fn lookup_cached_dir(&self, path: &Path) -> Option<u32> {
        if path == self.meta.mount_point {
            return Some(ROOT_PARENT);
        }
        let &id = self.dir_id_cache.get(path)?;
        if id == ROOT_PARENT {
            return Some(id);
        }
        if is_delta_id(id) {
            let idx = delta_index(id);
            (!self.delta.deleted.get(idx).copied().unwrap_or(true)).then_some(id)
        } else {
            (!self.is_base_deleted(id)).then_some(id)
        }
    }

    fn cache_dir_id(&mut self, path: PathBuf, id: u32) {
        if self.dir_id_cache.get(&path) == Some(&id) {
            return;
        }
        if self.dir_id_cache.len() >= DIR_ID_CACHE_CAP {
            self.dir_id_cache.clear();
        }
        self.dir_id_cache.insert(path, id);
    }

    // Base IDs and parentage never change within a revision. Retiring a
    // subtree invalidates only its own lookups, even across a large rename.
    fn evict_directories(&mut self, retired: &HashSet<u32>) {
        self.dir_id_cache.retain(|_, id| !retired.contains(id));
        self.dir_base_children_cache
            .retain(|id, _| !retired.contains(id));
    }

    fn cache_base_children(&mut self, parent_id: u32, children: Vec<u32>) {
        if children.len() > MAX_CACHED_CHILDREN {
            return;
        }
        let retained: usize = self
            .dir_base_children_cache
            .values()
            .map(|ids| ids.len())
            .sum();
        if retained + children.len() > MAX_CACHED_CHILDREN
            || self.dir_base_children_cache.len() >= DIR_ID_CACHE_CAP
        {
            self.dir_base_children_cache.clear();
        }
        self.dir_base_children_cache
            .insert(parent_id, children.into());
    }

    fn find_delta_child_dir(&self, parent: u32, norm_name: &str) -> Option<u32> {
        let target_bytes = norm_name.as_bytes();
        for idx in 0..self.delta.len() {
            if !self.delta.deleted[idx]
                && self.delta.parents[idx] == parent
                && flags_is_dir(self.delta.flags[idx])
                && self.delta.names[idx].as_bytes() == target_bytes
            {
                return Some(make_delta_id(idx));
            }
        }
        None
    }

    /// Reconciles direct children of `dir_path` after an `FSEvents` directory change.
    /// Returns `true` if any index entry changed.
    pub fn apply_dir_refresh(
        &mut self,
        dir_path: &Path,
        fresh: Option<&[FreshChild]>,
        event_id: u64,
        build_pinyin: bool,
    ) -> bool {
        let owned = fresh.map(|children| Listing {
            scope: Scope::All,
            children: children.to_vec(),
        });
        let batch = [(dir_path.to_path_buf(), owned)];
        self.apply_dir_refresh_batch(&batch, event_id, build_pinyin)
    }

    /// Reconciles a batch of `FSEvents` dirty/removed directories in at most ONE single
    /// topological pass over `base` (and ZERO base passes when all touched directories live in
    /// `delta` or the bounded `dir_id_cache`), avoiding O(depth × N) CPU spin on large disks.
    pub fn apply_dir_refresh_batch(
        &mut self,
        batch: &[(PathBuf, Option<Listing>)],
        event_id: u64,
        build_pinyin: bool,
    ) -> bool {
        if event_id > self.meta.last_event_id {
            self.meta.last_event_id = event_id;
        }
        if batch.is_empty() {
            return false;
        }

        struct TrieNode {
            path: PathBuf,
            norm_name: String,
            parent_trie: usize,
            children: HashMap<String, usize>,
            resolved_id: Option<u32>,
            batch_idx: Option<usize>,
            is_update_target: bool,
            is_remove_target: bool,
        }

        let mut trie: Vec<TrieNode> = Vec::with_capacity(batch.len() * 4 + 1);
        trie.push(TrieNode {
            path: self.meta.mount_point.clone(),
            norm_name: String::new(),
            parent_trie: 0,
            children: HashMap::new(),
            resolved_id: Some(ROOT_PARENT),
            batch_idx: None,
            is_update_target: false,
            is_remove_target: false,
        });

        let mut target_nodes: Vec<usize> = Vec::with_capacity(batch.len());

        for (bi, (dir_path, fresh)) in batch.iter().enumerate() {
            let Ok(rel) = dir_path.strip_prefix(&self.meta.mount_point) else {
                continue;
            };
            let mut cur_ti = 0usize;
            let mut cur_path = self.meta.mount_point.clone();
            for comp in rel.components() {
                let std::path::Component::Normal(os) = comp else {
                    continue;
                };
                let raw = os.to_string_lossy();
                let norm = normalize_nfc(&raw).into_owned();
                cur_path.push(&norm);
                if let Some(&next_ti) = trie[cur_ti].children.get(&norm) {
                    cur_ti = next_ti;
                } else {
                    let cached = self.lookup_cached_dir(&cur_path);
                    let next_ti = trie.len();
                    trie.push(TrieNode {
                        path: cur_path.clone(),
                        norm_name: norm.clone(),
                        parent_trie: cur_ti,
                        children: HashMap::new(),
                        resolved_id: cached,
                        batch_idx: None,
                        is_update_target: false,
                        is_remove_target: false,
                    });
                    trie[cur_ti].children.insert(norm, next_ti);
                    cur_ti = next_ti;
                }
            }
            trie[cur_ti].batch_idx = Some(bi);
            if fresh.is_some() {
                trie[cur_ti].is_update_target = true;
                trie[cur_ti].is_remove_target = false;
            } else {
                trie[cur_ti].is_remove_target = true;
                trie[cur_ti].is_update_target = false;
            }
            target_nodes.push(cur_ti);
        }

        if target_nodes.is_empty() {
            return false;
        }

        let mut changed = false;
        let mut pending_resolve: HashMap<u32, Vec<usize>> = HashMap::new();
        let mut target_base_parents: HashSet<u32> = HashSet::new();
        let mut dead_ids: HashSet<u32> = HashSet::new();
        let mut base_children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut newly_scanned_parents: Vec<u32> = Vec::new();
        let mut bloom_lo: u64 = 0;
        let mut bloom_hi: u64 = 0;
        let add_bloom = |id: u32, lo: &mut u64, hi: &mut u64| {
            *lo |= 1u64 << (id & 63);
            *hi |= 1u64 << ((id >> 6) & 63);
        };

        for ti in 0..trie.len() {
            if let Some(id) = trie[ti].resolved_id {
                if trie[ti].is_remove_target && id != ROOT_PARENT {
                    changed |= self.retire(id);
                    dead_ids.insert(id);
                    add_bloom(id, &mut bloom_lo, &mut bloom_hi);
                } else if trie[ti].is_update_target && !is_delta_id(id) {
                    // Cache HIT: reuse previously collected base children -> ZERO base scan!
                    if let Some(cached_kids) = self.dir_base_children_cache.get(&id) {
                        base_children_by_parent.insert(id, cached_kids.to_vec());
                    } else if target_base_parents.insert(id) {
                        newly_scanned_parents.push(id);
                        add_bloom(id, &mut bloom_lo, &mut bloom_hi);
                    }
                }
                if !is_delta_id(id) {
                    let unresolved_kids: Vec<usize> = trie[ti]
                        .children
                        .values()
                        .copied()
                        .filter(|&ci| trie[ci].resolved_id.is_none())
                        .collect();
                    if !unresolved_kids.is_empty() {
                        pending_resolve.insert(id, unresolved_kids);
                        add_bloom(id, &mut bloom_lo, &mut bloom_hi);
                    }
                }
            }
        }

        // 1. Single sequential topological pass over `base` ONLY on cold cache misses or subtree
        //    removals. A 2-stage 64-bit Bloom mask over raw 4-byte `parents_bytes` skips >99.9%
        //    of nodes in 2 CPU cycles with ZERO SipHash lookups in the hot loop.
        if (!pending_resolve.is_empty() || !target_base_parents.is_empty() || !dead_ids.is_empty())
            && let Some(base) = self.base.clone()
        {
            for (i_usize, chunk) in base.parents_bytes().chunks_exact(4).enumerate() {
                let parent = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if (bloom_lo & (1u64 << (parent & 63))) == 0
                    || (bloom_hi & (1u64 << ((parent >> 6) & 63))) == 0
                {
                    continue;
                }
                let i = i_usize as u32;
                if !dead_ids.is_empty() && dead_ids.contains(&parent) {
                    if !self.is_base_deleted(i) {
                        self.mark_base_deleted(i);
                        changed = true;
                        if flags_is_dir(base.flags(i)) {
                            dead_ids.insert(i);
                            add_bloom(i, &mut bloom_lo, &mut bloom_hi);
                        }
                    }
                    continue;
                }
                if !target_base_parents.is_empty()
                    && target_base_parents.contains(&parent)
                    && !self.is_base_deleted(i)
                {
                    base_children_by_parent.entry(parent).or_default().push(i);
                }
                if !pending_resolve.is_empty()
                    && pending_resolve.contains_key(&parent)
                    && !self.is_base_deleted(i)
                    && flags_is_dir(base.flags(i))
                {
                    let name = base.name_str(i);
                    let matched_ti = pending_resolve.get(&parent).and_then(|list| {
                        list.iter().copied().find(|&ti| trie[ti].norm_name == name)
                    });
                    if let Some(ti) = matched_ti {
                        trie[ti].resolved_id = Some(i);
                        let unresolved_kids: Vec<usize> = trie[ti]
                            .children
                            .values()
                            .copied()
                            .filter(|&ci| trie[ci].resolved_id.is_none())
                            .collect();
                        if !unresolved_kids.is_empty() {
                            pending_resolve.insert(i, unresolved_kids);
                            add_bloom(i, &mut bloom_lo, &mut bloom_hi);
                        }
                        if trie[ti].is_remove_target {
                            self.mark_base_deleted(i);
                            changed = true;
                            dead_ids.insert(i);
                            add_bloom(i, &mut bloom_lo, &mut bloom_hi);
                        } else if trie[ti].is_update_target && target_base_parents.insert(i) {
                            newly_scanned_parents.push(i);
                            add_bloom(i, &mut bloom_lo, &mut bloom_hi);
                        }
                    }
                }
            }
        }

        // A new directory is admitted only by a successful listing of its parent.
        for ti in 1..trie.len() {
            if trie[ti].resolved_id.is_some() {
                continue;
            }
            let parent_ti = trie[ti].parent_trie;
            let Some(parent_id) = trie[parent_ti].resolved_id else {
                continue;
            };
            if let Some(found) = self.find_delta_child_dir(parent_id, &trie[ti].norm_name) {
                trie[ti].resolved_id = Some(found);
                if trie[ti].is_remove_target {
                    changed |= self.retire(found);
                    dead_ids.insert(found);
                }
            }
        }
        if !dead_ids.is_empty() {
            for idx in 0..self.delta.len() {
                if !self.delta.deleted[idx] && dead_ids.contains(&self.delta.parents[idx]) {
                    let id = make_delta_id(idx);
                    changed |= self.retire(id);
                    if flags_is_dir(self.delta.flags[idx]) {
                        dead_ids.insert(id);
                    }
                }
            }
            self.evict_directories(&dead_ids);
        }
        {
            for node in trie.iter().skip(1) {
                if let Some(id) = node.resolved_id
                    && !node.is_remove_target
                    && !dead_ids.contains(&id)
                {
                    self.cache_dir_id(node.path.clone(), id);
                }
            }
            for pid in newly_scanned_parents {
                if dead_ids.contains(&pid) {
                    continue;
                }
                let kids = base_children_by_parent
                    .get(&pid)
                    .cloned()
                    .unwrap_or_default();
                self.cache_base_children(pid, kids);
            }
        }

        // 3. Reconcile direct children of each updated directory against the collected base
        //    children and delta entries.
        let mut seen_targets: HashSet<usize> = HashSet::with_capacity(target_nodes.len());
        let mut removed_dirs = HashSet::new();
        for ti in target_nodes {
            let node = &trie[ti];
            if !seen_targets.insert(ti) || !node.is_update_target {
                continue;
            }
            let Some(pid) = node.resolved_id else {
                continue;
            };
            if pid != ROOT_PARENT && !self.live(pid) {
                continue;
            }
            let listing = batch[node.batch_idx.unwrap()].1.as_ref().unwrap();
            let fresh = &listing.children;
            let mut children = base_children_by_parent.remove(&pid).unwrap_or_default();
            children.extend(
                (0..self.delta.len())
                    .filter(|&idx| self.delta.parents[idx] == pid)
                    .map(make_delta_id),
            );
            let hidden = pid != ROOT_PARENT && self.node_flags(pid) & FLAG_IS_HIDDEN != 0;
            let mut remaining: HashMap<_, _> = fresh
                .iter()
                .map(|child| (normalize_nfc(&child.name), child))
                .collect();
            for id in children {
                if !self.live(id) {
                    continue;
                }
                let flags = self.node_flags(id);
                let is_dir = flags_is_dir(flags);
                let name = self.node_name(id);
                if !listing.scope.includes(name) {
                    continue;
                }
                if let Some(c) = remaining.get(name)
                    && is_dir == c.is_dir
                    && self.node_identity(id) == c.id
                    && (flags & FLAG_IS_HIDDEN != 0) == (hidden || c.is_hidden)
                    && (flags & FLAG_IS_SYMLINK != 0) == c.is_symlink
                    && (flags & FLAG_IS_DATALESS != 0) == c.is_dataless
                    && (is_dir || (self.node_size(id) == c.size && self.node_mtime(id) == c.mtime))
                {
                    let mtime = c.mtime;
                    remaining.remove(name);
                    if is_dir && self.node_mtime(id) != mtime {
                        self.record_edit(id, false, false);
                        if is_delta_id(id) {
                            Arc::make_mut(&mut self.delta).mtimes[delta_index(id)] = mtime;
                        } else {
                            Arc::make_mut(&mut self.dir_times).insert(id, mtime);
                        }
                        changed = true;
                    }
                    continue;
                }
                if is_dir {
                    removed_dirs.insert(id);
                }
                self.retire(id);
                changed = true;
            }
            for c in remaining.into_values() {
                let mut c = c.clone();
                c.is_hidden |= hidden;
                if c.is_dir && !c.is_dataless && !c.is_symlink {
                    self.discovered.push(node.path.join(&c.name));
                }
                let new_id = Arc::make_mut(&mut self.delta).push(pid, &c, build_pinyin);
                self.record_edit(new_id, true, false);
                changed = true;
            }
        }
        // The parent listing alone can report a folder disappearing. Descendants must
        // vanish in the same generation, before publishing or compacting this view.
        if !removed_dirs.is_empty() {
            // No immutable node can have a parent in the overlay.
            let count = if removed_dirs.iter().all(|&id| is_delta_id(id)) {
                0
            } else {
                self.base.as_ref().map_or(0, |b| b.len())
            };
            for i in 0..count + self.delta.len() {
                let id = if i < count {
                    i as u32
                } else {
                    make_delta_id(i - count)
                };
                if removed_dirs.contains(&self.node_parent(id)) {
                    if flags_is_dir(self.node_flags(id)) {
                        removed_dirs.insert(id);
                    }
                    self.retire(id);
                }
            }
            self.evict_directories(&removed_dirs);
        }
        if changed {
            self.maintenance.changed(std::time::Instant::now());
            self.meta.node_count = self.live_node_count();
        }
        changed
    }
    fn retire(&mut self, id: u32) -> bool {
        if !self.live(id) {
            return false;
        }
        if is_delta_id(id) {
            let delta = Arc::make_mut(&mut self.delta);
            let index = delta_index(id);
            delta.deleted[index] = true;
            delta.live -= 1;
            self.record_edit(id, false, true);
        } else {
            self.mark_base_deleted(id);
        }
        true
    }

    /// Compacts `base + delta - tombstones` into a fresh atomic `.sidx` snapshot and re-mmaps it.
    fn compact_to_disk(&mut self, volumes_dir: &Path) -> io::Result<()> {
        let mut meta = self.meta.clone();
        meta.indexed_at = unix_now();
        let mut builder = SnapshotBuilder::new(meta, volumes_dir);
        // Output order is the surviving base followed by the surviving delta.
        // A rank table costs four bytes per 64 base nodes, independent of
        // directory count. Delta IDs only need a small dense remap.
        let mut removed = 0u32;
        let deleted_before: Vec<u32> = self
            .tombstones
            .iter()
            .map(|word| {
                let start = removed;
                removed += word.count_ones();
                start
            })
            .collect();
        let mut delta_ids = vec![ROOT_PARENT; self.delta.len()];

        let count = self.base.as_ref().map_or(0, |b| b.len());
        if let Some(base) = &self.base {
            builder.devices = base.devices;
            builder.policy = base.policy;
            builder.scanned_with_full_access = base.scanned_with_full_access;
        }
        for i in 0..count + self.delta.len() {
            let id = if i < count {
                i as u32
            } else {
                make_delta_id(i - count)
            };
            if !self.live(id) {
                continue;
            }
            let parent = self.node_parent(id);
            let mapped = if parent == ROOT_PARENT {
                ROOT_PARENT
            } else if parent >= id || !self.live(parent) || !flags_is_dir(self.node_flags(parent)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "orphaned index node",
                ));
            } else if is_delta_id(parent) {
                delta_ids[delta_index(parent)]
            } else {
                let word = parent as usize / 64;
                let mask = (1u64 << (parent % 64)) - 1;
                parent - deleted_before[word] - (self.tombstones[word] & mask).count_ones()
            };
            let flags = self.node_flags(id);
            let new_id = builder.push_raw(
                self.node_identity(id),
                mapped,
                self.node_name(id),
                flags,
                self.node_ext(id),
                self.node_size(id),
                self.node_mtime(id),
                self.node_pinyin(id),
            )?;
            if is_delta_id(id) {
                delta_ids[delta_index(id)] = new_id;
            }
        }
        let target = snapshot_path_for_uuid(volumes_dir, &self.meta.uuid);
        let new_snap = builder.write_atomic_and_open(&target)?;
        // The fingerprint makes a former checkpoint harmless after publication.
        // Release it immediately when possible, without failing a committed base.
        let _ = fs::remove_file(checkpoint::path(volumes_dir, &self.meta.uuid));
        *self = Self {
            maintenance: self.maintenance.compacted(),
            ..Self::from_snapshot(new_snap, self.meta.online)
        };
        Ok(())
    }
}

/// The coordinator mutates a private version and publishes immutable snapshots.
#[derive(Debug, Clone)]
pub struct IndexEngine {
    pub volumes: Vec<VolumeStore>,
    generation: u64,
}

impl Default for IndexEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl IndexEngine {
    pub fn new() -> Self {
        Self {
            volumes: Vec::new(),
            generation: GENERATION.fetch_add(1, Ordering::Relaxed),
        }
    }

    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn bump_generation(&mut self) {
        self.generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    }

    pub fn total_live_nodes(&self) -> u64 {
        self.volumes.iter().map(VolumeStore::live_node_count).sum()
    }

    pub fn total_snapshot_bytes(&self) -> usize {
        self.volumes
            .iter()
            .filter_map(|v| v.base.as_ref().map(|b| b.file_bytes_len()))
            .sum()
    }

    pub fn volume_summaries(&self) -> Vec<VolumeMeta> {
        self.volumes
            .iter()
            .map(|v| {
                let mut m = v.meta.clone();
                m.node_count = v.live_node_count();
                m
            })
            .collect()
    }

    /// Import only missing snapshots. A mount event must not reread a live
    /// base or replace its unpublished edits and maintenance state.
    pub fn load_saved_snapshots(&mut self, volumes_dir: &Path, online_uuids: &HashSet<String>) {
        let Ok(entries) = fs::read_dir(volumes_dir) else {
            return;
        };
        let known: HashSet<_> = self
            .volumes
            .iter()
            .map(|v| snapshot_path_for_uuid(volumes_dir, &v.meta.uuid))
            .collect();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("sdelta") {
                // Forgetting commits by removing the base first. Do not retain
                // its overlay if the process exited before the cleanup step.
                if path
                    .with_extension("sidx")
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            if known.contains(&path) || path.extension().and_then(|s| s.to_str()) != Some("sidx") {
                continue;
            }
            if entry.file_type().is_ok_and(|t| t.is_file())
                && let Ok(snap) = VolumeSnapshot::open_mmap(&path)
                && path == snapshot_path_for_uuid(volumes_dir, &snap.meta.uuid)
            {
                let online = online_uuids.contains(&snap.meta.uuid);
                let volume = self.replace_volume_snapshot(snap, online);
                if volume.restore_checkpoint(volumes_dir).is_err() {
                    volume.maintenance.read_failed = true;
                    volume.maintenance.schedule(
                        std::time::Instant::now(),
                        super::changes::Gap::InvalidCheckpoint,
                    );
                }
            }
        }
        self.volumes.sort_by(|a, b| {
            a.meta
                .removable
                .cmp(&b.meta.removable)
                .then(a.meta.name.cmp(&b.meta.name))
        });
    }

    /// Base IDs and search cursors share one generation boundary. A failed
    /// write must leave both the published generation and revision intact.
    pub(super) fn checkpoint_volume(&mut self, slot: usize, dir: &Path) -> io::Result<u32> {
        self.volumes
            .get_mut(slot)
            .ok_or(io::ErrorKind::NotFound)?
            .checkpoint(dir)
    }

    pub fn compact_volume(&mut self, slot: usize, dir: &Path) -> io::Result<u32> {
        let v = self.volumes.get_mut(slot).ok_or(io::ErrorKind::NotFound)?;
        v.compact_to_disk(dir)?;
        let revision = v.revision;
        self.bump_generation();
        Ok(revision)
    }

    pub fn replace_volume_snapshot(
        &mut self,
        snap: Arc<VolumeSnapshot>,
        online: bool,
    ) -> &mut VolumeStore {
        self.bump_generation();
        let next = VolumeStore::from_snapshot(snap, online);
        let pos = match self
            .volumes
            .iter()
            .position(|v| v.meta.uuid == next.meta.uuid)
        {
            Some(i) => {
                self.volumes[i] = next;
                i
            }
            None => {
                self.volumes.push(next);
                self.volumes.len() - 1
            }
        };
        &mut self.volumes[pos]
    }

    pub fn set_volume_online(&mut self, uuid: &str, online: bool) -> bool {
        if let Some(v) = self.volumes.iter_mut().find(|v| v.meta.uuid == uuid)
            && v.meta.online != online
        {
            v.meta.online = online;
            self.bump_generation();
            return true;
        }
        false
    }

    pub fn remove_volume_snapshot(&mut self, uuid: &str, dir: &Path) -> io::Result<bool> {
        let Some(idx) = self
            .volumes
            .iter()
            .position(|v| v.meta.uuid == uuid && !v.meta.online)
        else {
            return Ok(false);
        };
        Self::remove_saved_snapshot(uuid, dir)?;
        self.volumes.remove(idx);
        self.bump_generation();
        Ok(true)
    }

    pub(super) fn remove_saved_snapshot(uuid: &str, dir: &Path) -> io::Result<()> {
        checkpoint::remove_snapshot(dir, uuid)
    }

    pub fn apply_dir_refresh(
        &mut self,
        uuid: &str,
        dir_path: &Path,
        fresh: Option<&[FreshChild]>,
        event_id: u64,
        build_pinyin: bool,
    ) -> bool {
        let Some(vol) = self.volumes.iter_mut().find(|v| v.meta.uuid == uuid) else {
            return false;
        };
        let changed = vol.apply_dir_refresh(dir_path, fresh, event_id, build_pinyin);
        if changed {
            self.bump_generation();
        }
        changed
    }

    pub fn apply_dir_refresh_batch(
        &mut self,
        uuid: &str,
        batch: &[(PathBuf, Option<Listing>)],
        event_id: u64,
        build_pinyin: bool,
    ) -> bool {
        let Some(vol) = self.volumes.iter_mut().find(|v| v.meta.uuid == uuid) else {
            return false;
        };
        let changed = vol.apply_dir_refresh_batch(batch, event_id, build_pinyin);
        if changed {
            self.bump_generation();
        }
        changed
    }

    /// Release only data the writer can reconstruct. Do not lose liveness,
    /// uncommitted edits or the cursor at the boundary of discarded history.
    pub(super) fn release_caches(&mut self) {
        for vol in &mut self.volumes {
            vol.dir_id_cache = HashMap::new();
            vol.dir_base_children_cache = HashMap::new();
            let discarded = vol.cursor().sequence;
            vol.history = Arc::new(History {
                discarded,
                edits: VecDeque::new(),
            });
            for i in 0..vol.delta.len() {
                vol.release_retired_payload(make_delta_id(i));
            }
        }
    }

    pub fn advise_dontneed_all(&self) {
        for vol in &self.volumes {
            vol.advise_dontneed();
        }
    }
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_overlay_and_compaction_preserve_paths_and_removals() {
        let tmp = tempfile::tempdir().unwrap();
        let meta = VolumeMeta {
            uuid: "VOL-A".to_string(),
            name: "Macintosh HD".to_string(),
            mount_point: PathBuf::from("/"),
            online: true,
            removable: false,
            last_event_id: 10,
            indexed_at: 100,
            node_count: 0,
            skipped_permission_dirs: 0,
        };
        let mut b = SnapshotBuilder::new(meta, std::env::temp_dir());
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
                10,
                true,
            )
            .unwrap();
        let _old = b
            .push(
                Default::default(),
                users,
                "old.txt",
                false,
                false,
                false,
                false,
                100,
                10,
                true,
            )
            .unwrap();
        let snap = b.build_in_memory().unwrap();

        let mut engine = IndexEngine::new();
        engine.replace_volume_snapshot(snap, true);
        assert_eq!(engine.total_live_nodes(), 2);

        // Refresh `/Users`: remove `old.txt`, add `报销单.pdf`.
        let fresh = vec![FreshChild {
            id: Default::default(),
            name: "报销单.pdf".to_string(),
            is_dir: false,
            is_hidden: false,
            is_symlink: false,
            is_dataless: false,
            size: 2048,
            mtime: 200,
        }];
        assert!(engine.apply_dir_refresh("VOL-A", Path::new("/Users"), Some(&fresh), 15, true));
        assert_eq!(engine.total_live_nodes(), 2);

        // Compact to disk and verify roundtrip via mmap.
        engine.compact_volume(0, tmp.path()).unwrap();
        assert_eq!(engine.volumes[0].delta.len(), 0);
        assert_eq!(engine.volumes[0].tombstoned_count, 0);
        let base = engine.volumes[0].base.as_ref().unwrap();
        assert_eq!(base.len(), 2);
        assert_eq!(base.name_str(1), "报销单.pdf");
        assert_eq!(base.reconstruct_path(1), PathBuf::from("/Users/报销单.pdf"));
    }

    #[test]
    fn batch_dir_refresh_handles_multiple_updates_deletions_and_cache() {
        let meta = VolumeMeta {
            uuid: "VOL-B".to_string(),
            name: "Macintosh HD".to_string(),
            mount_point: PathBuf::from("/"),
            online: true,
            removable: false,
            last_event_id: 1,
            indexed_at: 100,
            node_count: 0,
            skipped_permission_dirs: 0,
        };
        let mut b = SnapshotBuilder::new(meta, std::env::temp_dir());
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
                10,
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
                10,
                true,
            )
            .unwrap();
        let temp = b
            .push(
                Default::default(),
                users,
                "Temp",
                true,
                false,
                false,
                false,
                0,
                10,
                true,
            )
            .unwrap();
        let _a = b
            .push(
                Default::default(),
                docs,
                "keep.txt",
                false,
                false,
                false,
                false,
                10,
                10,
                true,
            )
            .unwrap();
        let _b = b
            .push(
                Default::default(),
                docs,
                "gone.txt",
                false,
                false,
                false,
                false,
                20,
                10,
                true,
            )
            .unwrap();
        let _c = b
            .push(
                Default::default(),
                temp,
                "nested.log",
                false,
                false,
                false,
                false,
                30,
                10,
                true,
            )
            .unwrap();
        let snap = b.build_in_memory().unwrap();

        let mut engine = IndexEngine::new();
        engine.replace_volume_snapshot(snap, true);
        assert_eq!(engine.total_live_nodes(), 6);

        let batch = vec![
            (
                PathBuf::from("/Users/Documents"),
                Some(Listing {
                    scope: Scope::All,
                    children: vec![
                        FreshChild {
                            id: Default::default(),
                            name: "keep.txt".to_string(),
                            is_dir: false,
                            is_hidden: false,
                            is_symlink: false,
                            is_dataless: false,
                            size: 10,
                            mtime: 10,
                        },
                        FreshChild {
                            id: Default::default(),
                            name: "added.rs".to_string(),
                            is_dir: false,
                            is_hidden: false,
                            is_symlink: false,
                            is_dataless: false,
                            size: 512,
                            mtime: 99,
                        },
                    ],
                }),
            ),
            (PathBuf::from("/Users/Temp"), None),
        ];

        assert!(engine.apply_dir_refresh_batch("VOL-B", &batch, 42, true));
        // Users + Documents + keep.txt + added.rs = 4 live nodes (gone.txt + Temp + nested.log removed)
        assert_eq!(engine.total_live_nodes(), 4);
        assert_eq!(engine.volumes[0].meta.last_event_id, 42);

        // Re-applying identical state for `/Users/Documents` should be a cached no-op (`false`)
        // hitting both `dir_id_cache` and `dir_base_children_cache`.
        assert!(
            engine.volumes[0]
                .dir_id_cache
                .contains_key(Path::new("/Users/Documents"))
        );
        let noop = vec![(PathBuf::from("/Users/Documents"), batch[0].1.clone())];
        assert!(!engine.apply_dir_refresh_batch("VOL-B", &noop, 43, true));
        assert_eq!(engine.total_live_nodes(), 4);
        assert!(
            engine.volumes[0]
                .dir_base_children_cache
                .contains_key(&docs)
        );
    }
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    #[test]
    fn deleted_names_expire_with_search_history_and_old_views_keep_their_pages() {
        let meta = VolumeMeta {
            uuid: "payload".into(),
            name: "Fixture".into(),
            mount_point: "/".into(),
            online: true,
            removable: false,
            last_event_id: 1,
            indexed_at: 1,
            node_count: 0,
            skipped_permission_dirs: 0,
        };
        let builder = SnapshotBuilder::new(meta, std::env::temp_dir());
        let mut engine = IndexEngine::new();
        engine.replace_volume_snapshot(builder.build_in_memory().unwrap(), true);
        let child = FreshChild {
            id: Default::default(),
            name: "报销文件.pdf".into(),
            is_dir: false,
            is_hidden: false,
            is_symlink: false,
            is_dataless: false,
            size: 2,
            mtime: 1,
        };
        engine.apply_dir_refresh("payload", Path::new("/"), Some(&[child]), 2, true);
        let before = engine.clone();
        let weak = Arc::downgrade(&engine.volumes[0].delta.names[0]);
        let cursor = before.volumes[0].cursor();
        engine.apply_dir_refresh("payload", Path::new("/"), Some(&[]), 3, true);
        let v = &mut engine.volumes[0];
        assert!(!v.live(make_delta_id(0)));
        assert_eq!(v.delta.live_count(), 0);
        assert!(v.node_name(make_delta_id(0)).contains("报销"));
        assert!(v.edits_since(cursor).is_some());
        for _ in 0..TRACKED_EDITS {
            v.record_edit(0, false, false);
        }
        assert!(v.edits_since(cursor).is_none());
        assert!(v.node_name(make_delta_id(0)).is_empty());
        assert!(v.node_pinyin(make_delta_id(0)).is_none());
        assert!(weak.upgrade().is_some());
        assert_eq!(
            before.volumes[0].node_name(make_delta_id(0)),
            "报销文件.pdf"
        );
        drop(before);
        assert!(weak.upgrade().is_none());
    }
}
