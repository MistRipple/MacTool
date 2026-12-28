//! macOS native `getattrlistbulk` directory reader with zero per-file heap allocations.
//!
//! Reads hundreds of directory entries per syscall into a reusable 128 KiB kernel buffer,
//! returning exact Darwin metadata (name bytes, device ID, vnode type, mtime/ctime with
//! nanoseconds, BSD flags including `SF_DATALESS`, file ID, link count, allocated disk size,
//! and logical data length) while never following symlinks (`O_NOFOLLOW_ANY` + `FSOPT_NOFOLLOW`)
//! and never triggering iCloud downloads.
use super::*;
use std::ffi::{CString, OsStr};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::Ordering::Relaxed;

// Darwin <sys/attr.h>, <sys/vnode.h> & <sys/qos.h> ABI constants verified against MacOSX.sdk.
const ATTR_BIT_MAP_COUNT: u16 = 5;
const ATTR_CMN_NAME: u32 = 0x0000_0001;
const ATTR_CMN_DEVID: u32 = 0x0000_0002;
const ATTR_CMN_OBJTYPE: u32 = 0x0000_0008;
const ATTR_CMN_MODTIME: u32 = 0x0000_0400;
const ATTR_CMN_CHGTIME: u32 = 0x0000_0800;
const ATTR_CMN_FLAGS: u32 = 0x0004_0000;
const ATTR_CMN_FILEID: u32 = 0x0200_0000;
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;

const ATTR_FILE_LINKCOUNT: u32 = 0x0000_0001;
const ATTR_FILE_ALLOCSIZE: u32 = 0x0000_0004;
const ATTR_FILE_DATALENGTH: u32 = 0x0000_0200;

const FSOPT_NOFOLLOW: u64 = 0x0000_0001;
pub(in crate::core) const SF_DATALESS: u32 = 0x4000_0000;
const QOS_CLASS_UTILITY: u32 = 0x11;

const VREG: u32 = 1;
const VDIR: u32 = 2;
const VLNK: u32 = 5;

const BULK_BUF_SIZE: usize = 128 * 1024;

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

/// Demote the current scan worker thread to macOS Utility QoS so foreground AppKit
/// stays responsive and Apple Silicon schedules background walks energy-efficiently.
pub fn set_utility_qos() {
    // SAFETY: `QOS_CLASS_UTILITY` with relative priority 0 is a valid Darwin QoS class.
    unsafe {
        let _ = pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0);
    }
}

/// Borrowed directory entry decoded straight from the reusable 128 KiB kernel buffer.
#[derive(Clone, Copy, Debug)]
pub(in crate::core) struct BulkEntryRef<'a> {
    pub name: &'a [u8],
    pub dev: u64,
    pub obj_type: u32,
    pub mtime: (i64, i64),
    pub ctime: (i64, i64),
    pub flags: u32,
    pub ino: u64,
    pub nlink: u64,
    pub alloc_bytes: u64,
    pub len: u64,
}

impl<'a> BulkEntryRef<'a> {
    #[inline]
    pub fn is_file(&self) -> bool {
        self.obj_type == VREG
    }
    #[inline]
    pub fn is_dir(&self) -> bool {
        self.obj_type == VDIR
    }
    #[inline]
    pub fn is_symlink(&self) -> bool {
        self.obj_type == VLNK
    }
    #[inline]
    pub fn is_cloud(&self) -> bool {
        (self.flags & SF_DATALESS) != 0
    }
    #[inline]
    pub fn name_os(&self) -> &'a OsStr {
        OsStr::from_bytes(self.name)
    }
    #[inline]
    pub fn name_str(&self) -> Option<&'a str> {
        std::str::from_utf8(self.name).ok()
    }
    #[inline]
    pub fn stamp(&self) -> Stamp {
        Stamp {
            dev: self.dev,
            ino: self.ino,
            mtime: self.mtime,
            ctime: self.ctime,
            len: self.len,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::core) enum ReadOutcome {
    Read,
    Excluded,
    NotFound,
    Error,
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::core) struct ReadStats {
    pub skipped: usize,
    pub truncated: bool,
    pub exhausted: bool,
}

impl ReadStats {
    pub fn apply(self, report: &mut Report) {
        report.skipped += self.skipped;
        if self.truncated {
            report.truncated = true;
        }
        if self.exhausted {
            report.exhaust();
        }
    }
}

/// Reusable 128 KiB kernel page for `getattrlistbulk`. Allocate once per worker thread.
pub(in crate::core) struct BulkReader {
    buffer: Vec<u8>,
}

impl BulkReader {
    pub fn new() -> Self {
        Self {
            buffer: vec![0u8; BULK_BUF_SIZE],
        }
    }

    /// Open `dir` with `O_NOFOLLOW_ANY` and stream every entry via `getattrlistbulk`.
    ///
    /// Enforces the per-directory `MAX_ROWS` cutoff and the scan-wide `LIMIT` visit budget,
    /// batching atomic `prog.visited` updates once per kernel page to minimize contention.
    pub fn read_dir(
        &mut self,
        dir: &Path,
        scope: &Scope,
        prog: &Progress,
        stats: &mut ReadStats,
        mut on_entry: impl FnMut(BulkEntryRef<'_>, &mut ReadStats) -> bool,
    ) -> ReadOutcome {
        if prog.stop() || stats.exhausted {
            return ReadOutcome::Read;
        }
        if scope.excluded(dir) {
            return ReadOutcome::Excluded;
        }
        let excluded = scope.excluded_children(dir);
        let fd = match open_dir_nofollow(dir) {
            Ok(fd) => fd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return ReadOutcome::NotFound,
            Err(_) => {
                stats.skipped += 1;
                return ReadOutcome::Error;
            }
        };

        let mut alist = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: ATTR_CMN_RETURNED_ATTRS
                | ATTR_CMN_NAME
                | ATTR_CMN_DEVID
                | ATTR_CMN_OBJTYPE
                | ATTR_CMN_MODTIME
                | ATTR_CMN_CHGTIME
                | ATTR_CMN_FLAGS
                | ATTR_CMN_FILEID,
            volattr: 0,
            dirattr: 0,
            fileattr: ATTR_FILE_LINKCOUNT | ATTR_FILE_ALLOCSIZE | ATTR_FILE_DATALENGTH,
            forkattr: 0,
        };

        let buf = &mut self.buffer;
        let mut remaining = MAX_ROWS;

        loop {
            if prog.stop() || stats.exhausted {
                break;
            }
            let count = unsafe {
                getattrlistbulk(
                    fd.as_raw_fd(),
                    &mut alist,
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                    FSOPT_NOFOLLOW,
                )
            };
            if count < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                stats.skipped += 1;
                return ReadOutcome::Error;
            }
            if count == 0 {
                break;
            }

            // Reserve up to `count` visits in one atomic operation per kernel page.
            let prev = prog.visited.fetch_add(count as u64, Relaxed);
            let mut budget_left = LIMIT.saturating_sub(prev);
            let mut unconsumed = count as u64;
            let mut offset = 0usize;
            let mut stop_dir = false;

            for _ in 0..count {
                if offset + 4 > buf.len() {
                    stats.skipped += 1;
                    stop_dir = true;
                    break;
                }
                let entry_len = read_u32(buf, offset) as usize;
                if entry_len < 24 || offset + entry_len > buf.len() {
                    stats.skipped += 1;
                    stop_dir = true;
                    break;
                }
                let record = &buf[offset..offset + entry_len];
                offset += entry_len;

                if prog.stop() || stats.exhausted {
                    stop_dir = true;
                    break;
                }
                if remaining == 0 {
                    stats.truncated = true;
                    stats.skipped += 1;
                    stop_dir = true;
                    break;
                }
                if budget_left == 0 {
                    stats.exhausted = true;
                    stats.truncated = true;
                    stop_dir = true;
                    break;
                }
                budget_left -= 1;
                unconsumed -= 1;
                remaining -= 1;

                match parse_entry(record) {
                    Parsed::Entry(entry) => {
                        if excluded
                            .iter()
                            .any(|name| protected_name_eq(name, entry.name_os()))
                        {
                            continue;
                        }
                        if !on_entry(entry, stats) {
                            stop_dir = true;
                            break;
                        }
                    }
                    Parsed::SkipDot => {
                        // Do not charge synthetic `.` / `..` if a filesystem ever emits them.
                        remaining += 1;
                        budget_left += 1;
                        unconsumed += 1;
                    }
                    Parsed::Error => {
                        stats.skipped += 1;
                    }
                }
            }

            if unconsumed > 0 {
                prog.visited.fetch_sub(unconsumed, Relaxed);
            }
            if stop_dir {
                break;
            }
        }
        ReadOutcome::Read
    }
}

fn open_dir_nofollow(dir: &Path) -> io::Result<OwnedFd> {
    let c_path = CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in path"))?;
    loop {
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_CLOEXEC,
            )
        };
        if fd >= 0 {
            // SAFETY: `open` succeeded and returned a unique owned file descriptor.
            return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

enum Parsed<'a> {
    Entry(BulkEntryRef<'a>),
    SkipDot,
    Error,
}

fn parse_entry(entry: &[u8]) -> Parsed<'_> {
    let mut pos = 4usize; // skip entry_len
    if pos + 20 > entry.len() {
        return Parsed::Error;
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
        return Parsed::Error;
    }

    let mut name: &[u8] = &[];
    if ret.commonattr & ATTR_CMN_NAME != 0 {
        if pos + 8 > entry.len() {
            return Parsed::Error;
        }
        let data_off = read_i32(entry, pos);
        let data_len = read_u32(entry, pos + 4) as usize;
        let name_start_signed = pos as isize + data_off as isize;
        pos += 8;
        if name_start_signed < 0 {
            return Parsed::Error;
        }
        let name_start = name_start_signed as usize;
        if name_start > entry.len() || name_start + data_len > entry.len() {
            return Parsed::Error;
        }
        let raw = &entry[name_start..name_start + data_len];
        name = match raw.iter().position(|&b| b == 0) {
            Some(nul) => &raw[..nul],
            None => raw,
        };
    }
    if name.is_empty() || name == b"." || name == b".." {
        return Parsed::SkipDot;
    }

    let mut dev = 0u64;
    if ret.commonattr & ATTR_CMN_DEVID != 0 {
        if pos + 4 > entry.len() {
            return Parsed::Error;
        }
        // Match Rust std `MetadataExt::dev()` (`stat.st_dev as u64`, where `dev_t` is `i32`).
        dev = (read_i32(entry, pos) as i64) as u64;
        pos += 4;
    }

    let mut obj_type = 0u32;
    if ret.commonattr & ATTR_CMN_OBJTYPE != 0 {
        if pos + 4 > entry.len() {
            return Parsed::Error;
        }
        obj_type = read_u32(entry, pos);
        pos += 4;
    }

    let mut mtime = (0i64, 0i64);
    if ret.commonattr & ATTR_CMN_MODTIME != 0 {
        if pos + 16 > entry.len() {
            return Parsed::Error;
        }
        mtime = (read_i64(entry, pos), read_i64(entry, pos + 8));
        pos += 16;
    }

    let mut ctime = (0i64, 0i64);
    if ret.commonattr & ATTR_CMN_CHGTIME != 0 {
        if pos + 16 > entry.len() {
            return Parsed::Error;
        }
        ctime = (read_i64(entry, pos), read_i64(entry, pos + 8));
        pos += 16;
    }

    let mut flags = 0u32;
    if ret.commonattr & ATTR_CMN_FLAGS != 0 {
        if pos + 4 > entry.len() {
            return Parsed::Error;
        }
        flags = read_u32(entry, pos);
        pos += 4;
    }

    let mut ino = 0u64;
    if ret.commonattr & ATTR_CMN_FILEID != 0 {
        if pos + 8 > entry.len() {
            return Parsed::Error;
        }
        ino = read_u64(entry, pos);
        pos += 8;
    }

    let mut nlink = 1u64;
    if ret.fileattr & ATTR_FILE_LINKCOUNT != 0 {
        if pos + 4 > entry.len() {
            return Parsed::Error;
        }
        nlink = u64::from(read_u32(entry, pos));
        pos += 4;
    }

    let mut alloc_bytes = 0u64;
    if ret.fileattr & ATTR_FILE_ALLOCSIZE != 0 {
        if pos + 8 > entry.len() {
            return Parsed::Error;
        }
        alloc_bytes = read_i64(entry, pos).max(0) as u64;
        pos += 8;
    }

    let mut len = 0u64;
    if ret.fileattr & ATTR_FILE_DATALENGTH != 0 {
        if pos + 8 > entry.len() {
            return Parsed::Error;
        }
        len = read_i64(entry, pos).max(0) as u64;
    }

    Parsed::Entry(BulkEntryRef {
        name,
        dev,
        obj_type,
        mtime,
        ctime,
        flags,
        ino,
        nlink,
        alloc_bytes,
        len,
    })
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
    use std::os::unix::fs::symlink;

    #[test]
    fn getattrlistbulk_matches_symlink_metadata_bit_for_bit() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-bulk-abi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("子目录")).unwrap();
        fs::write(root.join("empty.bin"), b"").unwrap();
        fs::write(root.join("tiny.txt"), b"hello world!").unwrap();
        fs::write(root.join("multi_block.dat"), vec![0xABu8; 13_337]).unwrap();
        fs::hard_link(root.join("multi_block.dat"), root.join("hardlink.dat")).unwrap();
        symlink(root.join("tiny.txt"), root.join("sym_link")).unwrap();
        symlink(root.join("子目录"), root.join("dir_link")).unwrap();

        let scope = Scope::local(root.clone(), Mode::Space);
        let prog = Progress::default();
        let mut reader = BulkReader::new();
        let mut stats = ReadStats::default();
        let mut seen = HashMap::new();

        let outcome = reader.read_dir(&root, &scope, &prog, &mut stats, |e, _| {
            let name = e.name_os().to_os_string();
            let path = root.join(&name);
            let meta = path.symlink_metadata().unwrap();
            assert_eq!(e.dev, meta.dev(), "dev mismatch for {name:?}");
            assert_eq!(e.ino, meta.ino(), "ino mismatch for {name:?}");
            assert_eq!(e.is_file(), meta.is_file(), "is_file mismatch for {name:?}");
            assert_eq!(e.is_dir(), meta.is_dir(), "is_dir mismatch for {name:?}");
            assert_eq!(
                e.is_symlink(),
                meta.is_symlink(),
                "is_symlink mismatch for {name:?}"
            );
            assert_eq!(e.is_cloud(), cloud(&meta), "cloud mismatch for {name:?}");
            assert_eq!(
                e.mtime,
                (meta.mtime(), meta.mtime_nsec()),
                "mtime mismatch for {name:?}"
            );
            assert_eq!(
                e.ctime,
                (meta.ctime(), meta.ctime_nsec()),
                "ctime mismatch for {name:?}"
            );
            if meta.is_file() {
                assert_eq!(e.len, meta.len(), "len mismatch for {name:?}");
                assert_eq!(
                    e.alloc_bytes,
                    meta.blocks() * 512,
                    "alloc_bytes mismatch for {name:?}"
                );
                assert_eq!(e.nlink, meta.nlink(), "nlink mismatch for {name:?}");
                assert_eq!(e.stamp(), Stamp::new(&meta), "stamp mismatch for {name:?}");
            }
            seen.insert(name.to_string_lossy().into_owned(), e.obj_type);
            true
        });
        assert_eq!(outcome, ReadOutcome::Read);
        assert_eq!(stats.skipped, 0);
        assert_eq!(seen.len(), 7);
        assert_eq!(prog.visited.load(Relaxed), 7);

        // `O_NOFOLLOW_ANY` must reject opening through a symlinked directory.
        let mut link_stats = ReadStats::default();
        let link_out = reader.read_dir(
            &root.join("dir_link"),
            &scope,
            &prog,
            &mut link_stats,
            |_, _| true,
        );
        assert_eq!(link_out, ReadOutcome::Error);
        assert_eq!(link_stats.skipped, 1);

        let _ = fs::remove_dir_all(&root);
    }
}
