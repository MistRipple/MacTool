//! Bounded, atomic storage for Tido's local snapshots and operation history.
use super::{Progress, Stamp, exact, resolve_or_raw};
use mistkit::filesystem::{Identity, Stage, install, publish};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) struct Store {
    pub relative: &'static str,
    pub max_bytes: usize,
    pub max_entries: usize,
}

// Coordinate Tido writers through the directory, since commits replace the
// data file. Other programs need not honor this advisory lock.
// A stalled writer in another instance must not prevent Tido from quitting.
fn lock_dir(path: &Path, progress: Option<&Progress>) -> io::Result<fs::File> {
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_DIRECTORY)
        .open(path)?;
    let start = Instant::now();
    loop {
        if progress.is_some_and(Progress::stop) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match dir.try_lock() {
            Ok(()) => return Ok(dir),
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn check_dir(dir: &fs::File, path: &Path) -> io::Result<()> {
    let opened = dir.metadata()?;
    let current = path.symlink_metadata()?;
    if opened.dev() != current.dev() || opened.ino() != current.ino() || !exact(path) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

impl Store {
    fn path(&self, home: &Path) -> PathBuf {
        resolve_or_raw(home, Path::new(self.relative))
    }

    pub fn read(&self, home: &Path) -> io::Result<Vec<Value>> {
        self.load(&self.path(home)).map(|(entries, _)| entries)
    }

    // Only absence permits creating a fresh history.
    fn load(&self, path: &Path) -> io::Result<(Vec<Value>, Option<Identity>)> {
        let original = match Identity::read(path) {
            Ok(id) => id,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), None)),
            Err(e) => return Err(e),
        };
        let expected = path.symlink_metadata()?;
        if !exact(path) || !expected.is_file() || expected.len() > self.max_bytes as u64 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        if Stamp::new(&meta) != Stamp::new(&expected) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut data = Vec::with_capacity(meta.len() as usize);
        file.take(self.max_bytes as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() != meta.len() as usize || !original.matches(path) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let entries: Vec<Value> = serde_json::from_slice(&data)?;
        if entries.len() > self.max_entries {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((entries, Some(original)))
    }

    // Keep the newest prefix that fits. Never silently drop the new entry.
    fn encode(&self, entries: &[Value]) -> io::Result<Vec<u8>> {
        let mut data = vec![b'['];
        for (i, entry) in entries.iter().take(self.max_entries).enumerate() {
            let start = data.len();
            if i > 0 {
                data.push(b',');
            }
            serde_json::to_writer(&mut data, entry)?;
            if data.len() >= self.max_bytes {
                if i == 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                data.truncate(start);
                break;
            }
        }
        data.push(b']');
        Ok(data)
    }

    pub fn update(
        &self,
        home: &Path,
        change: impl FnOnce(&mut Vec<Value>) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = self.path(home);
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        // Check each parent before creating the next one. Recursive creation
        // could leave folders behind a redirected Library directory.
        if !exact(home) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut parent = home.to_owned();
        for name in dir
            .strip_prefix(home)
            .map_err(|_| io::ErrorKind::InvalidInput)?
        {
            parent.push(name);
            match fs::DirBuilder::new().mode(0o700).create(&parent) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
            if !exact(&parent) || !parent.is_dir() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        let lock = lock_dir(dir, None)?;
        check_dir(&lock, dir)?;
        let (mut entries, original) = self.load(&path)?;
        change(&mut entries)?;
        let data = self.encode(&entries)?;
        check_dir(&lock, dir)?;
        let mut stage = Stage::new(dir)?;
        let tmp = stage.path().join("history.tmp");
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW_ANY)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        check_dir(&lock, dir)?;
        // MistKit checks both identities after an exchange. Failed commits
        // roll back or retain the displaced file for recovery.
        install(&mut stage, &tmp, &path, original, || {
            check_dir(&lock, dir)
                .and_then(|()| lock.sync_all())
                .map_err(|e| e.to_string())
        })
        .map_err(io::Error::other)
    }

    pub fn clear(&self, home: &Path, progress: &Progress) -> io::Result<()> {
        self.clear_with(home, progress, |lock| lock.sync_all())
    }

    fn clear_with(
        &self,
        home: &Path,
        progress: &Progress,
        sync: impl FnOnce(&fs::File) -> io::Result<()>,
    ) -> io::Result<()> {
        if progress.stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let path = self.path(home);
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let lock = match lock_dir(dir, Some(progress)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        check_dir(&lock, dir)?;
        let id = match Identity::read(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        if !exact(&path) || !path.is_file() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut stage = Stage::new(dir)?;
        let tmp = stage.path().join("removed");
        check_dir(&lock, dir)?;
        if !id.matches(&path) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if progress.stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        publish(&path, &tmp)?;
        // Stage drops are best-effort. Unlink explicitly so the UI can report
        // failures, and keep the original recoverable until the last check.
        let commit = || {
            sync(&lock)?;
            check_dir(&lock, dir)?;
            if !id.same_object(&tmp) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if progress.stop() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            fs::remove_file(&tmp)
        };
        if let Err(error) = commit() {
            if check_dir(&lock, dir).is_err() || publish(&tmp, &path).is_err() {
                stage.preserve();
                return Err(io::Error::other(format!(
                    "{error}. Could not restore history from {}",
                    tmp.display()
                )));
            }
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const STORE: Store = Store {
        relative: "Library/Tido/data.json",
        max_bytes: 16,
        max_entries: 3,
    };

    #[test]
    fn store_preserves_replacements_and_refuses_redirected_parents() {
        let tmp = Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let home = tmp.path();
        let path = home.join(STORE.relative);
        let elsewhere = home.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, home.join("Library")).unwrap();
        assert!(STORE.update(home, |_| panic!()).is_err());
        assert!(!elsewhere.join("Tido").exists());
        fs::remove_file(home.join("Library")).unwrap();
        for exists in [false, true] {
            // An external writer creates or replaces the file before publication.
            let result = STORE.update(home, |entries| {
                assert_eq!(path.exists(), exists);
                let new = home.join("replacement");
                fs::write(&new, b"[42]")?;
                fs::rename(new, &path)?;
                entries.insert(0, json!(1));
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(fs::read(&path).unwrap(), b"[42]");
        }
        fs::rename(&path, elsewhere.join("old")).unwrap();
        symlink(elsewhere.join("old"), &path).unwrap();
        assert!(STORE.read(home).is_err());
        assert!(STORE.update(home, |_| panic!()).is_err());
        assert!(STORE.clear(home, &Progress::default()).is_err());
        assert!(path.is_symlink());
        assert_eq!(fs::read(elsewhere.join("old")).unwrap(), b"[42]");
    }

    #[test]
    fn cancelled_clear_of_missing_history_is_interrupted_without_creating_a_directory() {
        let tmp = Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let home = tmp.path();
        let progress = Progress::default();
        progress.cancel();
        let error = STORE.clear(home, &progress).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(STORE.clear(home, &Progress::default()).is_ok());
        assert!(!home.join("Library").exists());
    }

    #[test]
    fn cancelled_clear_restores_history_and_never_overwrites_a_new_log() {
        for replaced in [false, true] {
            let tmp = Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            let home = tmp.path();
            let path = home.join(STORE.relative);
            let dir = path.parent().unwrap();
            fs::create_dir_all(dir).unwrap();
            fs::write(&path, b"[42]").unwrap();
            let progress = Progress::default();
            let result = STORE.clear_with(home, &progress, |_| {
                assert!(!path.exists());
                if replaced {
                    fs::write(&path, b"[43]")?;
                }
                progress.cancel();
                Ok(())
            });
            let error = result.unwrap_err();
            if replaced {
                assert_eq!(error.kind(), io::ErrorKind::Other);
                assert_eq!(fs::read(&path).unwrap(), b"[43]");
                let backup = fs::read_dir(dir)
                    .unwrap()
                    .map(|entry| entry.unwrap().path().join("removed"))
                    .find(|p| p.is_file())
                    .unwrap();
                assert_eq!(fs::read(backup).unwrap(), b"[42]");
            } else {
                assert_eq!(error.kind(), io::ErrorKind::Interrupted);
                assert_eq!(fs::read(&path).unwrap(), b"[42]");
                assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn store_rotates_at_the_byte_limit_and_rejects_an_oversize_new_entry() {
        let tmp = Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let home = tmp.path();
        let path = home.join(STORE.relative);
        let add = |value: Value| {
            STORE.update(home, |entries| {
                entries.insert(0, value);
                Ok(())
            })
        };
        add(json!(22)).unwrap();
        add(json!(33)).unwrap();
        add(json!("123456789")).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(&path).unwrap(), br#"["123456789",33]"#);
        assert!(add(json!("1234567890123")).is_err());
        assert_eq!(fs::read(&path).unwrap(), br#"["123456789",33]"#);
    }
}
