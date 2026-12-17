//! macOS native `getattrlistbulk` directory scanner.
//!
//! Fetches hundreds of directory entries (name, object type, mtime, BSD flags including
//! `UF_HIDDEN` & `SF_DATALESS`, file ID, and file data length) per syscall with a 128 KiB buffer,
//! cutting syscall overhead by orders of magnitude compared to `readdir + lstat` while never
//! following symlinks, never crossing mount boundaries, and never triggering iCloud downloads.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::macos::fs::MetadataExt as DarwinMetadata;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::core::changes::Scope;
use crate::core::config::DEFAULT_NOISY_DIR_NAMES;
use crate::core::index::{FreshChild, unix_now};
use crate::core::model::FileId;
use crate::core::model::VolumeMeta;
use crate::core::snapshot::{ROOT_PARENT, SnapshotBuilder, VolumeSnapshot, snapshot_path_for_uuid};
use crate::platform::fsevents::current_event_id;
use crate::platform::volumes::{MountedVolume, is_path_excluded};

// Darwin <sys/attr.h>, <sys/stat.h> & <sys/qos.h> ABI constants verified against MacOSX.sdk.
const ATTR_BIT_MAP_COUNT: u16 = 5;
const ATTR_CMN_NAME: u32 = 0x0000_0001;
const ATTR_CMN_DEVID: u32 = 0x0000_0002;
const ATTR_CMN_OBJTYPE: u32 = 0x0000_0008;
const ATTR_CMN_MODTIME: u32 = 0x0000_0400;
const ATTR_CMN_FLAGS: u32 = 0x0004_0000;
const ATTR_CMN_FILEID: u32 = 0x0200_0000;
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;
const ATTR_FILE_DATALENGTH: u32 = 0x0000_0200;

const FSOPT_NOFOLLOW: u64 = 0x0000_0001;
const UF_HIDDEN: u32 = 0x0000_8000;
pub const SF_DATALESS: u32 = 0x4000_0000;
const QOS_CLASS_UTILITY: u32 = 0x11;

const VDIR: u32 = 2;
const VLNK: u32 = 5;

const BULK_BUF_SIZE: usize = 128 * 1024;
/// 2 Utility-QoS workers keep CPU gentle while saturating NVMe APFS metadata throughput.
const WORKER_COUNT: usize = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct AttrList {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AttributeSet {
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

unsafe extern "C" {
    fn getattrlistat(
        fd: libc::c_int,
        path: *const libc::c_char,
        attrs: *mut AttrList,
        buf: *mut libc::c_void,
        size: usize,
        options: libc::c_ulong,
    ) -> libc::c_int;
    fn getattrlistbulk(
        dirfd: libc::c_int,
        alist: *mut AttrList,
        attribute_buffer: *mut libc::c_void,
        buffer_size: libc::size_t,
        options: u64,
    ) -> libc::c_int;
    fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: libc::c_int)
    -> libc::c_int;
}

#[derive(Debug, Clone)]
pub struct BulkEntry {
    pub name: String,
    pub dev: u64,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub is_symlink: bool,
    pub is_dataless: bool,
    pub file_id: u64,
    pub size: u64,
    pub mtime: i64,
}

/// One reusable kernel page and one page of decoded entries per worker.
/// No syscall runs while a builder or work queue is locked.
pub(crate) struct BulkReader {
    buffer: Vec<u8>,
    entries: Vec<BulkEntry>,
}
impl BulkReader {
    pub(crate) fn new() -> Self {
        Self {
            buffer: vec![0; BULK_BUF_SIZE],
            entries: Vec::new(),
        }
    }

    fn read(
        &mut self,
        dir: &Path,
        devices: [u64; 2],
        scope: &Scope,
        mut consume: impl FnMut(std::vec::Drain<'_, BulkEntry>) -> io::Result<()>,
    ) -> io::Result<()> {
        let meta = std::fs::symlink_metadata(dir)?;
        if !devices.contains(&meta.dev()) {
            return Err(io::Error::other("volume changed"));
        }
        if !meta.is_dir() || meta.st_flags() & SF_DATALESS != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not a local directory",
            ));
        }
        let c_path = CString::new(dir.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in path"))?;

        // O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC ensures we never follow symlinks or trigger
        // unintended file opens.
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: open returned a new descriptor, transferred exactly once.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut alist = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: ATTR_CMN_RETURNED_ATTRS
                | ATTR_CMN_NAME
                | ATTR_CMN_DEVID
                | ATTR_CMN_OBJTYPE
                | ATTR_CMN_MODTIME
                | ATTR_CMN_FLAGS
                | ATTR_CMN_FILEID,
            volattr: 0,
            dirattr: 0,
            fileattr: ATTR_FILE_DATALENGTH,
            forkattr: 0,
        };

        let buf = &mut self.buffer;
        let mut started = false;
        // Both operations return the same Darwin attribute layout. Named
        // events read metadata relative to the verified directory descriptor.
        // Only ENOENT proves that a named entry has disappeared.
        let mut names = match scope {
            Scope::All | Scope::Subtree => None,
            Scope::Names(names) => Some(names.iter()),
        };
        loop {
            let exact = names.is_some();
            let count = if let Some(it) = names.as_mut() {
                let Some(name) = it.next() else {
                    break;
                };
                if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let name =
                    CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
                let rc = unsafe {
                    getattrlistat(
                        fd.as_raw_fd(),
                        name.as_ptr(),
                        &mut alist,
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                        FSOPT_NOFOLLOW,
                    )
                };
                if rc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::NotFound {
                        continue;
                    }
                    return Err(err);
                }
                1
            } else {
                unsafe {
                    getattrlistbulk(
                        fd.as_raw_fd(),
                        &mut alist,
                        buf.as_mut_ptr().cast::<libc::c_void>(),
                        buf.len(),
                        FSOPT_NOFOLLOW,
                    )
                }
            };
            if count < 0 {
                // After the first page, a missing or unreadable directory must
                // abort the transaction. Never commit a partial listing.
                let e = io::Error::last_os_error();
                return Err(if started { io::Error::other(e) } else { e });
            }
            if count == 0 {
                break;
            }

            let mut offset = 0usize;
            for _ in 0..count {
                if offset + 4 > buf.len() {
                    return Err(io::Error::other("invalid bulk offset"));
                }
                let entry_len = u32::from_le_bytes([
                    buf[offset],
                    buf[offset + 1],
                    buf[offset + 2],
                    buf[offset + 3],
                ]) as usize;
                if entry_len < 24 || offset + entry_len > buf.len() {
                    return Err(io::Error::other("invalid bulk length"));
                }
                if let Some(entry) = parse_bulk_entry(&buf[offset..offset + entry_len]) {
                    self.entries.push(entry);
                } else if exact {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid named file metadata",
                    ));
                }
                offset += entry_len;
            }
            if !self.entries.is_empty() {
                started = true;
                consume(self.entries.drain(..)).map_err(io::Error::other)?;
            }
        }
        Ok(())
    }
}

/// Shared policy for the initial scan, replay and live updates.
pub fn permits_dir(path: &Path, mount: &Path, excluded: &[PathBuf]) -> bool {
    let Ok(rel) = path.strip_prefix(mount) else {
        return false;
    };
    if is_path_excluded(path, excluded) {
        return false;
    }
    if mount == Path::new("/")
        && (path.starts_with("/Volumes")
            || path.starts_with("/System/Volumes")
            || path.starts_with("/net")
            || path.starts_with("/home"))
    {
        return false;
    }
    !rel.components().any(|c| match c {
        std::path::Component::Normal(v) => v
            .to_str()
            .is_none_or(|s| DEFAULT_NOISY_DIR_NAMES.contains(&s) || is_opaque_macos_bundle(s)),
        _ => true,
    })
}
pub fn policy_key(excluded: &[PathBuf], pinyin: bool) -> u64 {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update([1, pinyin as u8]);
    for path in excluded {
        h.update(path.as_os_str().as_bytes());
        h.update([0]);
    }
    u64::from_le_bytes(h.finalize()[..8].try_into().unwrap())
}
fn include(
    path: &Path,
    e: &BulkEntry,
    mount: &Path,
    devices: [u64; 2],
    excluded: &[PathBuf],
) -> bool {
    if !devices.contains(&e.dev) || e.dev == 0 || e.file_id == 0 {
        return false;
    }
    if e.is_dir && is_opaque_macos_bundle(&e.name) {
        return !is_path_excluded(path, excluded);
    }
    if e.is_dir {
        return permits_dir(path, mount, excluded);
    }
    !is_path_excluded(path, excluded)
}
pub(crate) fn read_dir_fresh_children(
    reader: &mut BulkReader,
    dir: &Path,
    mount: &Path,
    devices: [u64; 2],
    excluded: &[PathBuf],
    scope: &Scope,
) -> io::Result<Vec<FreshChild>> {
    if !permits_dir(dir, mount, excluded) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "directory excluded",
        ));
    }
    let mut children = Vec::new();
    reader.read(dir, devices, scope, |entries| {
        children.extend(
            entries
                .filter(|e| include(&dir.join(&e.name), e, mount, devices, excluded))
                .map(|e| FreshChild {
                    id: FileId {
                        dev: e.dev,
                        ino: e.file_id,
                    },
                    name: e.name,
                    is_dir: e.is_dir,
                    is_hidden: e.is_hidden,
                    is_symlink: e.is_symlink,
                    is_dataless: e.is_dataless,
                    size: e.size,
                    mtime: e.mtime,
                }),
        );
        Ok(())
    })?;
    Ok(children)
}

fn parse_bulk_entry(entry: &[u8]) -> Option<BulkEntry> {
    let mut pos = 4usize; // skip entry_len
    if pos + 20 > entry.len() {
        return None;
    }
    let ret = AttributeSet {
        commonattr: read_u32(entry, pos),
        volattr: read_u32(entry, pos + 4),
        dirattr: read_u32(entry, pos + 8),
        fileattr: read_u32(entry, pos + 12),
        forkattr: read_u32(entry, pos + 16),
    };
    pos += 20;

    if ret.commonattr & ATTR_CMN_ERROR != 0 {
        // Error attribute precedes others when set, skip corrupted/error entry.
        return None;
    }

    let mut name = String::new();
    if ret.commonattr & ATTR_CMN_NAME != 0 {
        if pos + 8 > entry.len() {
            return None;
        }
        let data_off = read_i32(entry, pos);
        let data_len = read_u32(entry, pos + 4) as usize;
        let name_start = (pos as isize + data_off as isize) as usize;
        pos += 8;
        if name_start <= entry.len() && name_start + data_len <= entry.len() {
            let raw = &entry[name_start..name_start + data_len];
            let trimmed = match memchr::memchr(0, raw) {
                Some(nul) => &raw[..nul],
                None => raw,
            };
            name = std::str::from_utf8(trimmed).ok()?.to_owned();
        }
    }
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }

    let mut dev = 0u64;
    if ret.commonattr & ATTR_CMN_DEVID != 0 {
        if pos + 4 > entry.len() {
            return None;
        }
        dev = u64::from(read_u32(entry, pos));
        pos += 4;
    }

    let mut obj_type = 0u32;
    if ret.commonattr & ATTR_CMN_OBJTYPE != 0 {
        if pos + 4 > entry.len() {
            return None;
        }
        obj_type = read_u32(entry, pos);
        pos += 4;
    }

    let mut mtime = 0i64;
    if ret.commonattr & ATTR_CMN_MODTIME != 0 {
        if pos + 16 > entry.len() {
            return None;
        }
        mtime = read_i64(entry, pos);
        pos += 16; // tv_sec (8) + tv_nsec (8)
    }

    let mut bsd_flags = 0u32;
    if ret.commonattr & ATTR_CMN_FLAGS != 0 {
        if pos + 4 > entry.len() {
            return None;
        }
        bsd_flags = read_u32(entry, pos);
        pos += 4;
    }

    let mut file_id = 0u64;
    if ret.commonattr & ATTR_CMN_FILEID != 0 {
        if pos + 8 > entry.len() {
            return None;
        }
        file_id = read_u64(entry, pos);
        pos += 8;
    }

    let mut size = 0u64;
    if ret.fileattr & ATTR_FILE_DATALENGTH != 0 && pos + 8 <= entry.len() {
        let len = read_i64(entry, pos);
        if len > 0 {
            size = len as u64;
        }
    }

    let is_dir = obj_type == VDIR;
    let is_symlink = obj_type == VLNK;
    let is_hidden = name.starts_with('.') || (bsd_flags & UF_HIDDEN != 0);
    let is_dataless = bsd_flags & SF_DATALESS != 0;

    Some(BulkEntry {
        name,
        dev,
        is_dir,
        is_hidden,
        is_symlink,
        is_dataless,
        file_id,
        size: if is_dir { 0 } else { size },
        mtime,
    })
}

fn dir_device_id(path: &Path) -> Option<u64> {
    std::fs::symlink_metadata(path).ok().map(|m| m.dev())
}

// ---------------------------------------------------------------------------
// Bounded Two-Worker Parallel Volume Scanner
// ---------------------------------------------------------------------------

// The scanner admits exactly the root and its APFS data device. A separate
// inode set for each keeps device identity without storing a device per entry.
#[derive(Default)]
struct Inodes {
    slots: Vec<u64>,
    len: usize,
}
impl Inodes {
    fn insert(&mut self, ino: u64) -> bool {
        // include() rejects inode zero, which is the empty slot.
        debug_assert_ne!(ino, 0);
        if (self.len + 1) * 10 >= self.slots.len() * 7 {
            let mut larger = vec![0; (self.slots.len() * 2).max(1024)];
            for &key in &self.slots {
                if key != 0 {
                    Self::place(&mut larger, key);
                }
            }
            self.slots = larger;
        }
        let inserted = Self::place(&mut self.slots, ino);
        self.len += usize::from(inserted);
        inserted
    }

    fn place(slots: &mut [u64], ino: u64) -> bool {
        let mask = slots.len() - 1;
        let mut p = (ino ^ (ino >> 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15) as usize & mask;
        loop {
            if slots[p] == 0 {
                slots[p] = ino;
                return true;
            }
            if slots[p] == ino {
                return false;
            }
            p = (p + 1) & mask;
        }
    }
}

struct WorkState {
    /// DFS stack (not BFS queue!) keeps concurrent queued `PathBuf`s under ~1,000 entries
    /// instead of hundreds of thousands, preventing `Malloc Small` heap fragmentation.
    stack: Vec<(u32, PathBuf)>,
    active_workers: usize,
    visited_dirs: [Inodes; 2],
}

/// Scans a mounted volume with a bounded two-worker `getattrlistbulk` pool and commits an aligned
/// `.sidx` snapshot atomically to `volumes_dir`.
///
/// Safety guarantees:
/// - Records `FSEventsGetCurrentEventId()` BEFORE scanning so subsequent live `FSEvents` catches
///   any change made during the scan.
/// - Never follows symlinks, never crosses into `/Volumes/<other>` when scanning `/`, and skips
///   APFS `/System/Volumes/Data` duplicate firmlinks via `(st_dev, st_ino)` deduplication.
/// - Never triggers iCloud/dataless downloads (`SF_DATALESS` read from metadata only).
#[allow(clippy::too_many_arguments)]
pub fn scan_volume_to_snapshot<F>(
    volume: &MountedVolume,
    volumes_dir: &Path,
    excluded_paths: &[PathBuf],
    build_pinyin: bool,
    full_disk_access: bool,
    cancel: &AtomicBool,
    on_progress: F,
) -> io::Result<Arc<VolumeSnapshot>>
where
    F: Fn(usize) + Sync,
{
    let start_event_id = current_event_id();
    let root_meta = std::fs::symlink_metadata(&volume.mount_point)?;
    if !root_meta.is_dir() || !permits_dir(&volume.mount_point, &volume.mount_point, excluded_paths)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invalid or excluded root",
        ));
    }
    let root_dev = root_meta.dev();
    let root_id = FileId {
        dev: root_dev,
        ino: root_meta.ino(),
    };
    let is_system_root = volume.mount_point == Path::new("/");

    // On APFS macOS 13+, `/` is the sealed system volume and `/Users`, `/Applications`, `/Library`
    // are firmlinks to `/System/Volumes/Data` (different `st_dev`!). We therefore allow crossing
    // from `/` into the Data volume's device, while NEVER descending into `/System/Volumes` or
    // `/Volumes` (separate external disks get their own volume snapshot!).
    let data_dev = if is_system_root {
        dir_device_id(Path::new("/Users"))
            .or_else(|| dir_device_id(Path::new("/System/Volumes/Data")))
    } else {
        None
    };

    let meta = VolumeMeta {
        uuid: volume.uuid.clone(),
        name: volume.name.clone(),
        mount_point: volume.mount_point.clone(),
        online: true,
        removable: volume.removable,
        last_event_id: start_event_id,
        indexed_at: unix_now(),
        node_count: 0,
        skipped_permission_dirs: 0,
    };

    let mut builder = SnapshotBuilder::new(meta, volumes_dir);
    let devices = [root_dev, data_dev.unwrap_or(0)];
    builder.devices = devices;
    builder.policy = policy_key(excluded_paths, build_pinyin);
    builder.scanned_with_full_access = full_disk_access;
    let scan_error = Mutex::new(None);
    let builder = Mutex::new(builder);
    let work = Mutex::new(WorkState {
        stack: vec![(ROOT_PARENT, volume.mount_point.clone())],
        active_workers: 0,
        visited_dirs: Default::default(),
    });
    let cv = Condvar::new();
    let scanned_total = AtomicUsize::new(0);
    let skipped_perms = AtomicU32::new(0);

    std::thread::scope(|scope| {
        for _ in 0..WORKER_COUNT {
            scope.spawn(|| {
                // Run background indexing at macOS Utility QoS so foreground interaction stays
                // silky smooth and energy-efficient on Apple Silicon efficiency cores.
                unsafe {
                    let _ = pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0);
                }
                let mut reader = BulkReader::new();
                let mut local_next_dirs: Vec<(u32, PathBuf, u64, u64)> = Vec::with_capacity(64);

                loop {
                    let task = {
                        let mut st = work.lock().unwrap();
                        loop {
                            if cancel.load(Ordering::Relaxed)
                                || scan_error.lock().unwrap().is_some()
                            {
                                cv.notify_all();
                                return;
                            }
                            if let Some(item) = st.stack.pop() {
                                st.active_workers += 1;
                                break Some(item);
                            }
                            if st.active_workers == 0 {
                                break None;
                            }
                            st = cv.wait(st).unwrap();
                        }
                    };

                    let Some((parent_id, dir_path)) = task else {
                        return;
                    };

                    let result = reader.read(&dir_path, devices, &Scope::All, |entries| {
                        if cancel.load(Ordering::Relaxed) || scan_error.lock().unwrap().is_some() {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        let added_count = entries.len();
                        {
                            let mut b = builder.lock().unwrap();
                            for entry in entries {
                                let child_path = dir_path.join(&entry.name);
                                if !include(
                                    &child_path,
                                    &entry,
                                    &volume.mount_point,
                                    devices,
                                    excluded_paths,
                                ) {
                                    continue;
                                }
                                let is_opaque_bundle =
                                    entry.is_dir && is_opaque_macos_bundle(&entry.name);

                                let node_id = b.push(
                                    FileId {
                                        dev: entry.dev,
                                        ino: entry.file_id,
                                    },
                                    parent_id,
                                    &entry.name,
                                    entry.is_dir,
                                    entry.is_hidden,
                                    entry.is_symlink,
                                    entry.is_dataless,
                                    entry.size,
                                    entry.mtime,
                                    build_pinyin,
                                )?;

                                if entry.is_dir
                                    && !entry.is_symlink
                                    && !entry.is_dataless
                                    && !is_opaque_bundle
                                {
                                    local_next_dirs.push((
                                        node_id,
                                        child_path,
                                        entry.dev,
                                        entry.file_id,
                                    ));
                                }
                            }
                        }

                        let prev = scanned_total.fetch_add(added_count, Ordering::Relaxed);
                        let now = prev + added_count;
                        if now / 16_384 != prev / 16_384 {
                            on_progress(now);
                        }

                        if !local_next_dirs.is_empty() {
                            let mut st = work.lock().unwrap();
                            for (nid, p, dev, ino) in local_next_dirs.drain(..) {
                                if st.visited_dirs[usize::from(dev != root_dev)].insert(ino) {
                                    st.stack.push((nid, p));
                                }
                            }
                            cv.notify_all();
                        }
                        Ok(())
                    });
                    if let Err(err) = result {
                        if parent_id == ROOT_PARENT
                            || !matches!(
                                err.kind(),
                                io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                            )
                        {
                            scan_error.lock().unwrap().get_or_insert(err);
                        } else if err.kind() == io::ErrorKind::PermissionDenied {
                            skipped_perms.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    let mut st = work.lock().unwrap();
                    st.active_workers -= 1;
                    if st.active_workers == 0 || scan_error.lock().unwrap().is_some() {
                        cv.notify_all();
                    }
                }
            });
        }
    });

    // Free traversal queue & visited-inode set BEFORE streaming the snapshot to disk.
    drop(work);

    let was_cancelled = cancel.load(Ordering::Relaxed);
    let skipped = skipped_perms.into_inner();
    let mut b = builder.into_inner().unwrap();
    b.meta.skipped_permission_dirs = skipped;
    b.meta.node_count = b.len() as u64;
    b.meta.indexed_at = unix_now();
    if was_cancelled {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "scan cancelled"));
    }
    if let Some(err) = scan_error.into_inner().unwrap() {
        return Err(err);
    }
    let after = std::fs::symlink_metadata(&volume.mount_point)?;
    if after.dev() != root_id.dev || after.ino() != root_id.ino {
        return Err(io::Error::other("volume changed during scan"));
    }
    // A restart must replay every change made during enumeration.
    let target = snapshot_path_for_uuid(volumes_dir, &volume.uuid);
    b.write_atomic_and_open(&target)
}

fn is_opaque_macos_bundle(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".app")
        || lower.ends_with(".photoslibrary")
        || lower.ends_with(".musiclibrary")
        || lower.ends_with(".tvlibrary")
        || lower.ends_with(".bundle")
        || lower.ends_with(".framework")
        || lower.ends_with(".kext")
        || lower.ends_with(".xpc")
        || lower.ends_with(".appex")
        || lower.ends_with(".xcodeproj")
        || lower.ends_with(".xcworkspace")
}

#[inline]
fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_i32(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

#[inline]
fn read_i64(b: &[u8], off: usize) -> i64 {
    i64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn getattrlistbulk_reads_files_dirs_symlinks_and_skips_loops() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("vol");
        let sub = root.join("财务");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("报销发票.pdf"), vec![1u8; 4096]).unwrap();
        fs::write(root.join(".hidden"), b"x").unwrap();
        // Symlink loop back to root must never cause infinite recursion.
        symlink(&root, sub.join("loop_back")).unwrap();

        let vol = MountedVolume {
            uuid: "TEST-SCAN".to_string(),
            name: "TestVol".to_string(),
            mount_point: root.clone(),
            removable: false,
        };
        let snap_dir = tmp.path().join("snaps");
        let cancel = AtomicBool::new(false);
        let out =
            scan_volume_to_snapshot(&vol, &snap_dir, &[], true, false, &cancel, |_| {}).unwrap();
        // Should contain: 财务, .hidden, 报销发票.pdf, loop_back (recorded, not traversed).
        assert_eq!(out.len(), 4);

        let mut names: Vec<&str> = (0..out.len() as u32).map(|i| out.name_str(i)).collect();
        names.sort_unstable();
        assert_eq!(names, vec![".hidden", "loop_back", "报销发票.pdf", "财务"]);
    }
}
