//! Recording directories are private and exclusively locked while an encoder, preview or
//! pasteboard publication owns them. Cleanup opens each child relative to its parent and
//! never follows links or recursively deletes directories.
use super::file_at_path;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const ORPHAN_AGE: Duration = Duration::from_secs(7 * DAY.as_secs());
const NAME: &CStr = c".capo-filename";
const KEEP: &CStr = c".keep";
const IDENTITY: &CStr = c".capo-inode";
const PUBLISHING: &CStr = c".publishing";

#[derive(Clone)]
pub(super) struct Store {
    base: PathBuf,
    relative: PathBuf,
}

impl Store {
    pub(super) fn local() -> Self {
        let base = std::env::var_os("HOME")
            .filter(|s| Path::new(s).is_absolute())
            .map(|s| PathBuf::from(s).join("Library/Application Support"))
            .unwrap_or_else(std::env::temp_dir);
        Self {
            base,
            relative: "Capo/Recordings".into(),
        }
    }

    #[cfg(test)]
    pub(super) fn at(root: &Path) -> Self {
        Self {
            base: root.parent().unwrap().into(),
            relative: root.file_name().unwrap().into(),
        }
    }

    fn category(&self, category: &str, create: bool) -> io::Result<(PathBuf, File)> {
        if create {
            fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(&self.base)?;
        }
        let mut dir = File::open(&self.base)?;
        let relative = self.relative.join(category);
        for part in relative.components() {
            let Component::Normal(part) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            let name = CString::new(part.as_bytes())?;
            if create {
                match mkdir(&dir, &name) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    result => result?,
                }
            }
            dir = open_dir(&dir, &name)?;
        }
        Ok((self.base.join(relative), dir))
    }

    pub(super) fn allocate(&self, category: &str, filename: &OsStr) -> io::Result<Slot> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let media_name = media_name(filename)?;
        let (path, parent) = self.category(category, true)?;
        loop {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("Recording-{}-{seq}", std::process::id());
            let child = CString::new(name.as_bytes())?;
            match mkdir(&parent, &child) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                result => result?,
            }
            let dir = open_dir(&parent, &child)?;
            lock(&dir)?;
            let slot = Slot {
                path: path.join(name).join(filename),
                dir,
                parent,
                child,
                media_name,
                keep: false,
                identity: None,
            };
            let mut marker = open_file(&slot.dir, NAME, true)?;
            marker.write_all(filename.as_bytes())?;
            return Ok(slot);
        }
    }

    /// Sample changeCount only after taking the individual slot lock, so an older scan
    /// cannot retire a file concurrently published by another window or instance.
    pub(super) fn sweep(&self, count: impl Fn() -> isize, now: SystemTime) -> bool {
        let mut has_shares = false;
        for category in ["drafts", "recovery", "shares"] {
            let Ok((path, parent)) = self.category(category, false) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(&path) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                if !is_slot(&name) {
                    continue;
                }
                let Ok(child) = CString::new(name.as_bytes()) else {
                    continue;
                };
                let Ok(dir) = open_dir(&parent, &child) else {
                    continue;
                };
                if lock(&dir).is_err() {
                    has_shares |= category == "shares";
                    continue;
                }
                if !file_at_path(&dir, &entry.path()) {
                    continue;
                }
                let Ok(mut marker) = open_file(&dir, NAME, false) else {
                    continue;
                };
                let mut name = Vec::new();
                if Read::by_ref(&mut marker)
                    .take(256)
                    .read_to_end(&mut name)
                    .is_err()
                {
                    continue;
                }
                let filename = OsString::from_vec(name);
                let Ok(media_name) = media_name(&filename) else {
                    continue;
                };
                let Ok(parent) = parent.try_clone() else {
                    continue;
                };
                let identity = match open_file(&dir, IDENTITY, false) {
                    Ok(mut marker) => {
                        let mut id = [0; 16];
                        if marker.read_exact(&mut id).is_err() {
                            continue;
                        }
                        Some((
                            u64::from_le_bytes(id[..8].try_into().unwrap()),
                            u64::from_le_bytes(id[8..].try_into().unwrap()),
                        ))
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    Err(_) => continue,
                };
                let mut slot = Slot {
                    path: entry.path().join(filename),
                    parent,
                    dir,
                    child,
                    media_name,
                    keep: true,
                    identity,
                };
                if category == "shares" {
                    slot.sweep_share(&count, now);
                    has_shares |= slot.keep;
                } else if stat(&slot.dir, KEEP).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                    && slot.old_enough(now, ORPHAN_AGE)
                {
                    slot.keep = false;
                }
            }
        }
        has_shares
    }
}

fn is_slot(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|s| s.strip_prefix("Recording-"))
        .and_then(|s| s.split_once('-'))
        .is_some_and(|(pid, seq)| pid.parse::<u32>().is_ok() && seq.parse::<u64>().is_ok())
}

fn media_name(name: &OsStr) -> io::Result<CString> {
    let path = Path::new(name);
    if path.file_name() != Some(name)
        || !matches!(
            path.extension().and_then(OsStr::to_str),
            Some("mp4" | "gif")
        )
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid recording filename",
        ));
    }
    Ok(CString::new(name.as_bytes())?)
}

fn mkdir(parent: &File, name: &CStr) -> io::Result<()> {
    cvt(unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) }).map(|_| ())
}

fn cvt(rc: i32) -> io::Result<i32> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

fn open(parent: &File, name: &CStr, flags: i32) -> io::Result<File> {
    let fd = cvt(unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600,
        )
    })?;
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn open_dir(parent: &File, name: &CStr) -> io::Result<File> {
    open(parent, name, libc::O_RDONLY | libc::O_DIRECTORY)
}

fn open_file(parent: &File, name: &CStr, create: bool) -> io::Result<File> {
    let flags = if create {
        libc::O_RDWR | libc::O_CREAT | libc::O_EXCL
    } else {
        libc::O_RDONLY | libc::O_NONBLOCK
    };
    let file = open(parent, name, flags)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

fn stat(dir: &File, name: &CStr) -> io::Result<libc::stat> {
    let mut info = std::mem::MaybeUninit::uninit();
    cvt(unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            info.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })?;
    Ok(unsafe { info.assume_init() })
}

fn lock(dir: &File) -> io::Result<()> {
    cvt(unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }).map(|_| ())
}

fn unlink(dir: &File, name: &CStr) {
    unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
}

pub(super) struct Slot {
    pub(super) path: PathBuf,
    dir: File,
    parent: File,
    child: CString,
    media_name: CString,
    keep: bool,
    identity: Option<(u64, u64)>,
}

impl Slot {
    pub(super) fn media(&self, create: bool) -> io::Result<File> {
        open_file(&self.dir, &self.media_name, create)
    }

    pub(super) fn remember_identity(&mut self, file: &File) {
        self.identity = file.metadata().ok().map(|m| (m.dev(), m.ino()));
        if file_at_path(&self.dir, self.path.parent().unwrap())
            && let Some((dev, ino)) = self.identity
            && let Ok(mut marker) = open_file(&self.dir, IDENTITY, true)
        {
            let _ = marker.write_all(&[dev.to_le_bytes(), ino.to_le_bytes()].concat());
        }
    }

    pub(super) fn mark_recovery(&self) {
        if file_at_path(&self.dir, self.path.parent().unwrap()) {
            let _ = open_file(&self.dir, KEEP, true);
        }
    }
    pub(super) fn clear_recovery(&self) {
        if file_at_path(&self.dir, self.path.parent().unwrap()) {
            unlink(&self.dir, KEEP);
        }
    }
    pub(super) fn retain(&mut self) {
        self.keep = true;
    }

    fn old_enough(&self, now: SystemTime, age: Duration) -> bool {
        self.dir
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|elapsed| elapsed >= age)
    }

    /// Mark before calling AppKit. A crash between writing the URL and recording the
    /// change count conservatively adopts the first observed generation after restart.
    pub(super) fn begin_publication(&self) -> io::Result<()> {
        open_file(&self.dir, PUBLISHING, true)?.sync_all()
    }

    pub(super) fn published(&mut self, count: isize) {
        self.retain();
        self.rename_marker(PUBLISHING, &format!(".board-{count}"));
    }

    fn rename_marker(&self, from: &CStr, to: &str) -> bool {
        let Ok(to) = CString::new(to) else {
            return false;
        };
        unsafe {
            libc::renameatx_np(
                self.dir.as_raw_fd(),
                from.as_ptr(),
                self.dir.as_raw_fd(),
                to.as_ptr(),
                libc::RENAME_EXCL,
            ) == 0
        }
    }

    fn sweep_share(&mut self, count: &impl Fn() -> isize, now: SystemTime) {
        let Ok(entries) = fs::read_dir(self.path.parent().unwrap()) else {
            return;
        };
        for entry in entries {
            let Ok(entry) = entry else { return };
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            let Ok(marker) = CString::new(s) else {
                continue;
            };
            if marker.as_c_str() == PUBLISHING {
                self.rename_marker(PUBLISHING, &format!(".board-{}", count()));
                return;
            }
            if let Some(generation) = s
                .strip_prefix(".board-")
                .and_then(|s| s.parse::<isize>().ok())
            {
                if generation != count() {
                    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                    self.rename_marker(&marker, &format!(".retired-{seconds}"));
                }
                return;
            }
            if let Some(retired) = s
                .strip_prefix(".retired-")
                .and_then(|s| s.parse::<u64>().ok())
            {
                if let Ok(elapsed) = now.duration_since(UNIX_EPOCH)
                    && elapsed.as_secs().saturating_sub(retired) >= DAY.as_secs()
                {
                    unlink(&self.dir, &marker);
                    self.keep = false;
                }
                return;
            }
        }
        // An interrupted export never reached the pasteboard.
        self.keep = !self.old_enough(now, ORPHAN_AGE);
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if self.keep || !file_at_path(&self.dir, self.path.parent().unwrap()) {
            return;
        }
        if let Ok(s) = stat(&self.dir, &self.media_name) {
            if s.st_mode & libc::S_IFMT != libc::S_IFREG
                || self
                    .identity
                    .is_some_and(|id| id != (s.st_dev as u64, s.st_ino))
            {
                return;
            }
            unlink(&self.dir, &self.media_name);
        }
        unlink(&self.dir, NAME);
        unlink(&self.dir, IDENTITY);
        unlink(&self.dir, KEEP);
        unlink(&self.dir, PUBLISHING);
        unsafe {
            libc::unlinkat(
                self.parent.as_raw_fd(),
                self.child.as_ptr(),
                libc::AT_REMOVEDIR,
            )
        };
    }
}
