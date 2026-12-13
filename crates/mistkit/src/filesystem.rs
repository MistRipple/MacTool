use std::{
    ffi::CString,
    fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Capture the directory entry, without following its final symlink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    dev: u64,
    ino: u64,
    changed: (i64, i64),
    size: u64,
}
impl Identity {
    pub fn read(path: &Path) -> io::Result<Self> {
        let m = path.symlink_metadata()?;
        if !(m.is_file() || m.is_dir()) {
            return Err(io::Error::other("expected a regular file or directory"));
        }
        Ok(Self {
            dev: m.dev(),
            ino: m.ino(),
            changed: (m.ctime(), m.ctime_nsec()),
            size: m.len(),
        })
    }
    pub fn matches(self, path: &Path) -> bool {
        Self::read(path).is_ok_and(|current| current == self)
    }
    pub fn same_object(self, path: &Path) -> bool {
        Self::read(path).is_ok_and(|m| (m.dev, m.ino) == (self.dev, self.ino))
    }
}

fn rename(from: &Path, to: &Path, flag: libc::c_uint) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // Both arguments remain NUL-terminated for the duration of the call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), flag) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
/// Atomic even when a destination appears between validation and commit.
pub fn publish(from: &Path, to: &Path) -> io::Result<()> {
    rename(from, to, libc::RENAME_EXCL)
}
pub fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    rename(a, b, libc::RENAME_SWAP)
}

/// A private same-volume directory, created exclusively. Never clean a replacement.
#[derive(Debug)]
pub struct Stage {
    dir: PathBuf,
    original: Identity,
    cleanup: bool,
}
impl Stage {
    pub fn new(parent: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!(".mist-{}-{:x}-{seq}", std::process::id(), unsafe {
                libc::arc4random()
            }));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    return Ok(Self {
                        original: Identity::read(&dir)?,
                        dir,
                        cleanup: true,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
    pub fn path(&self) -> &Path {
        &self.dir
    }
    pub fn preserve(&mut self) {
        self.cleanup = false;
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if self.cleanup && self.original.same_object(&self.dir) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusive_commit_never_replaces_an_entry() {
        let d = Stage::new(&std::env::temp_dir()).unwrap();
        let a = d.path().join("original");
        let b = d.path().join("new");
        fs::write(&a, "keep").unwrap();
        fs::write(&b, "new").unwrap();
        let id = Identity::read(&a).unwrap();
        assert_eq!(
            publish(&b, &a).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(id.matches(&a));
        exchange(&a, &b).unwrap();
        assert!(id.same_object(&b));
        assert_eq!(fs::read_to_string(&b).unwrap(), "keep");
    }
}

/// Replace in one APFS exchange. The caller must keep the private stage on
/// rollback failure. Recovery never moves a pathname that changed owners.
pub fn install(
    stage: &mut Stage,
    new: &Path,
    target: &Path,
    expected: Option<Identity>,
    launch: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if new.parent() != Some(stage.path()) || !stage.original.same_object(stage.path()) {
        return Err("Staging directory changed".into());
    }
    let incoming = Identity::read(new).map_err(|e| e.to_string())?;
    let Some(old) = expected else {
        publish(new, target).map_err(|e| e.to_string())?;
        if let Err(error) = launch() {
            if !incoming.same_object(target) || publish(target, new).is_err() {
                return Err(format!(
                    "{error}. Could not undo installation at {}",
                    target.display()
                ));
            }
            return Err(error);
        }
        return Ok(());
    };
    if !old.matches(target) {
        return Err("Application changed during review".into());
    }
    exchange(new, target).map_err(|e| e.to_string())?;
    let result = if old.same_object(new) && incoming.same_object(target) {
        launch()
    } else {
        Err("Application changed during installation".into())
    };
    if let Err(error) = result {
        if !incoming.same_object(target) || !old.same_object(new) || exchange(new, target).is_err()
        {
            stage.preserve();
            return Err(format!(
                "{error}. Restore failed. Backup retained at {}",
                new.display()
            ));
        }
        return Err(format!("{error}. Previous installation restored."));
    }
    Ok(())
}

#[cfg(test)]
mod transaction_tests {
    use super::*;
    #[test]
    fn failed_first_launch_removes_only_the_new_app() {
        let d = Stage::new(&std::env::temp_dir()).unwrap();
        let mut stage = Stage::new(d.path()).unwrap();
        let new = stage.path().join("New.app");
        let target = d.path().join("New.app");
        fs::create_dir(&new).unwrap();
        assert!(
            install(&mut stage, &new, &target, None, || Err(
                "Launch failed".into()
            ))
            .is_err()
        );
        assert!(!target.exists());
        let link = d.path().join("redirect");
        std::os::unix::fs::symlink(stage.path(), &link).unwrap();
        assert!(Reviewed::capture(&link.join("New.app")).is_err());
    }
    #[test]
    fn rollback_is_real_and_failed_rollback_keeps_backup() {
        for interfere in [false, true] {
            let d = Stage::new(&std::env::temp_dir()).unwrap();
            let mut s = Stage::new(d.path()).unwrap();
            let old = d.path().join("app");
            let new = s.path().join("app");
            fs::write(&old, "old").unwrap();
            fs::write(&new, "new").unwrap();
            let result = install(
                &mut s,
                &new,
                &old,
                Some(Identity::read(&old).unwrap()),
                || {
                    if interfere {
                        fs::rename(&old, d.path().join("moved")).unwrap()
                    }
                    Err("Cannot launch".into())
                },
            );
            drop(s);
            assert!(result.is_err());
            assert_eq!(fs::read(if interfere { new } else { old }).unwrap(), b"old");
        }
    }
}

/// Bounded metadata fingerprint for a reviewed residual. Unknown or incomplete
/// trees cannot become a destructive plan. Do not follow links or mount points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewed {
    hash: [u8; 32],
    pub bytes: u64,
}
impl Reviewed {
    pub fn capture(root: &Path) -> io::Result<Self> {
        use sha2::{Digest, Sha256};
        // /var and /tmp are system aliases. Resolve just that namespace
        // boundary, never a nested redirect inside the user's Library.
        for parent in root.ancestors().skip(1) {
            if parent == Path::new("/var") || parent == Path::new("/tmp") {
                break;
            }
            if !parent.symlink_metadata()?.is_dir() {
                return Err(io::Error::other("Unverified ancestor"));
            }
        }
        let dev = root.symlink_metadata()?.dev();
        let mut bytes = 0u64;
        let mut pending = vec![root.to_owned()];
        let mut left = 100_000usize;
        let mut hash = Sha256::new();
        while let Some(path) = pending.pop() {
            let meta = path.symlink_metadata()?;
            if meta.dev() != dev || !(meta.is_dir() || meta.is_file()) {
                return Err(io::Error::other("Unverified entry"));
            }
            let name = path.as_os_str().as_bytes();
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name);
            for n in [
                meta.dev(),
                meta.ino(),
                meta.ctime() as u64,
                meta.ctime_nsec() as u64,
                meta.len(),
            ] {
                hash.update(n.to_le_bytes());
            }
            if meta.is_dir() {
                let index = pending.len();
                for item in path.read_dir()? {
                    left = left
                        .checked_sub(1)
                        .ok_or_else(|| io::Error::other("Too many entries"))?;
                    pending.push(item?.path());
                }
                pending[index..].sort_unstable();
            } else {
                bytes = bytes.saturating_add(meta.len())
            }
        }
        Ok(Self {
            hash: hash.finalize().into(),
            bytes,
        })
    }
    pub fn matches(&self, path: &Path) -> bool {
        Self::capture(path).is_ok_and(|r| r == *self)
    }
}
