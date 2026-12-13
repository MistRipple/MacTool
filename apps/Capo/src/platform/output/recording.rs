use super::managed::{Slot, Store};
use super::{CommitMode, StagedOutput, file_at_path};
use std::ffi::{CStr, CString, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

pub(crate) enum RecordingFile {
    Draft(RecordingDraft),
    Recovered(RecordingDraft, String),
    UnsavedGif(UnsavedGif, String),
}

pub(crate) struct UnsavedGif {
    pub suggested_name: OsString,
    bytes: Vec<u8>,
    store: Store,
}

impl UnsavedGif {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[cfg(test)]
    pub(crate) fn save_as(&self, path: PathBuf) -> Result<PathBuf, String> {
        self.save_to(SaveDestination::selected(path)?)
    }

    pub(crate) fn save_to(&self, destination: SaveDestination) -> Result<PathBuf, String> {
        destination.write(|p| write_bytes(p, &self.bytes))
    }

    pub(crate) fn prepare_share(&self) -> Result<ShareFile, String> {
        let share = ShareFile::in_store(self.store.clone(), Path::new(&self.suggested_name))?;
        write_bytes(share.path(), &self.bytes).map_err(|e| e.to_string())?;
        Ok(share)
    }
}

fn write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_data()
}

pub(crate) struct RecordingOutput {
    slot: Slot,
    store: Store,
    recovery_error: Option<String>,
}

impl RecordingOutput {
    pub(crate) fn new(requested: PathBuf) -> Result<Self, String> {
        Self::in_store(&requested, Store::local())
    }

    #[cfg(test)]
    pub(crate) fn with_recovery_directory(
        requested: PathBuf,
        root: PathBuf,
    ) -> Result<Self, String> {
        Self::in_store(&requested, Store::at(&root))
    }

    fn in_store(requested: &Path, store: Store) -> Result<Self, String> {
        let name = requested.file_name().ok_or("Invalid recording filename")?;
        let (slot, recovery_error) = match store.allocate("drafts", name) {
            Ok(slot) => (slot, None),
            Err(error) => (
                store
                    .allocate("recovery", name)
                    .map_err(|e| format!("{error}\n{e}"))?,
                Some(error.to_string()),
            ),
        };
        Ok(Self {
            slot,
            store,
            recovery_error,
        })
    }

    /// Reserve an independent encoder output before finalizing the original recording.
    pub(crate) fn sibling(&self) -> Result<Self, String> {
        Self::in_store(self.path(), self.store.clone())
    }

    pub(crate) fn path(&self) -> &Path {
        &self.slot.path
    }

    pub(crate) fn open_media(&self, create: bool) -> io::Result<File> {
        self.slot.media(create)
    }

    pub(crate) fn finish_gif(mut self, bytes: &[u8]) -> RecordingFile {
        let write = |slot: &Slot| -> io::Result<()> {
            let mut file = slot.media(true)?;
            file.write_all(bytes)?;
            file.sync_data()
        };
        if let Err(error) = write(&self.slot) {
            let name = self.path().file_name().unwrap().to_owned();
            let fallback = self.store.allocate("recovery", &name).and_then(|slot| {
                write(&slot)?;
                Ok(slot)
            });
            match fallback {
                Ok(slot) => {
                    self.slot = slot;
                    self.recovery_error = Some(error.to_string());
                }
                Err(second) => {
                    return RecordingFile::UnsavedGif(
                        UnsavedGif {
                            suggested_name: name,
                            bytes: bytes.to_vec(),
                            store: self.store,
                        },
                        format!("{error}\n{second}"),
                    );
                }
            }
        }
        self.finish()
    }

    pub(crate) fn finish(mut self) -> RecordingFile {
        let mut source = self.open_media(false).ok();
        if let Some(file) = &source
            && !file_at_path(file, self.path())
        {
            // An ancestor can move or lose permissions while AVAssetWriter is finalizing.
            // openat still resolves the completed media. Restore a playable on-disk path.
            let recovered = self
                .store
                .allocate("recovery", self.path().file_name().unwrap())
                .and_then(|slot| {
                    copy_recording(file, &slot.path)?;
                    let copy = slot.media(false)?;
                    Ok((slot, copy))
                });
            match recovered {
                Ok((slot, copy)) => {
                    self.slot = slot;
                    source = Some(copy);
                    self.recovery_error =
                        Some(io::Error::from(io::ErrorKind::NotFound).to_string());
                }
                Err(e) => self.recovery_error = Some(e.to_string()),
            }
        }
        if let Some(file) = &source {
            self.slot.remember_identity(file);
        } else {
            self.recovery_error =
                Some(io::Error::from(io::ErrorKind::PermissionDenied).to_string());
        }
        let draft = RecordingDraft {
            path: self.slot.path.clone(),
            slot: self.slot,
            playback_copy: Mutex::new(None),
            source,
            store: self.store,
            preserve: AtomicBool::new(false),
            saved_in_place: AtomicBool::new(false),
            needs_audio_mix: false,
        };
        if let Some(error) = self.recovery_error {
            draft.preserve_on_close();
            RecordingFile::Recovered(draft, error)
        } else {
            RecordingFile::Draft(draft)
        }
    }
}

/// The preview and its asynchronous exports share this handle. Save As and Copy read the
/// completed inode independently. The original remains available through the last owner.
pub struct RecordingDraft {
    pub path: PathBuf,
    pub(crate) needs_audio_mix: bool,
    slot: Slot,
    playback_copy: Mutex<Option<(Slot, File)>>,
    source: Option<File>,
    store: Store,
    preserve: AtomicBool,
    saved_in_place: AtomicBool,
}

impl RecordingDraft {
    pub(crate) fn byte_len(&self) -> u64 {
        self.source
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .or_else(|| fs::metadata(&self.path).ok())
            .map_or(0, |m| m.len())
    }

    fn original_path(&self) -> Option<PathBuf> {
        let available = match &self.source {
            Some(file) => file_at_path(file, &self.path),
            None => self
                .slot
                .media(false)
                .is_ok_and(|file| file_at_path(&file, &self.path)),
        };
        available.then(|| self.path.clone())
    }

    pub(crate) fn existing_media_path(&self) -> Option<PathBuf> {
        self.original_path().or_else(|| {
            let guard = self.playback_copy.try_lock().ok()?;
            let (slot, file) = guard.as_ref()?;
            file_at_path(file, &slot.path).then(|| slot.path.clone())
        })
    }

    /// AVFoundation requires a named file. Rebuild that name from the open inode if an
    /// ancestor moved, was revoked, or the original URL now points at somebody else's file.
    pub(crate) fn media_path(&self) -> Result<PathBuf, String> {
        if let Some(path) = self.original_path() {
            return Ok(path);
        }
        let mut guard = self.playback_copy.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((slot, file)) = guard.as_ref()
            && file_at_path(file, &slot.path)
        {
            return Ok(slot.path.clone());
        }
        let mut slot = self
            .store
            .allocate("recovery", self.path.file_name().unwrap())
            .map_err(|e| e.to_string())?;
        self.copy_to(&slot.path).map_err(|e| e.to_string())?;
        let file = slot.media(false).map_err(|e| e.to_string())?;
        slot.remember_identity(&file);
        if self.preserve.load(Ordering::Relaxed) {
            slot.mark_recovery();
        }
        let path = slot.path.clone();
        *guard = Some((slot, file));
        Ok(path)
    }

    pub(crate) fn preserve_on_close(&self) {
        self.preserve.store(true, Ordering::Relaxed);
        self.slot.mark_recovery();
        if let Ok(guard) = self.playback_copy.try_lock()
            && let Some((slot, _)) = guard.as_ref()
        {
            slot.mark_recovery();
        }
    }

    pub(crate) fn discard_on_close(&self) {
        if !self.saved_in_place.load(Ordering::Relaxed) {
            self.preserve.store(false, Ordering::Relaxed);
            self.slot.clear_recovery();
            if let Ok(guard) = self.playback_copy.try_lock()
                && let Some((slot, _)) = guard.as_ref()
            {
                slot.clear_recovery();
            }
        }
    }

    pub(crate) fn into_recovery_path(self) -> Result<PathBuf, String> {
        self.preserve_on_close();
        self.media_path().or_else(|error| {
            // A caller requesting a plain path cannot keep our descriptor alive. If the
            // folder moved and recovery is unavailable, return its actual reachable name.
            if let Some(source) = &self.source {
                let mut bytes = [0i8; libc::PATH_MAX as usize];
                if unsafe { libc::fcntl(source.as_raw_fd(), libc::F_GETPATH, bytes.as_mut_ptr()) }
                    == 0
                {
                    let name = unsafe { CStr::from_ptr(bytes.as_ptr()) }.to_bytes();
                    let path = PathBuf::from(OsString::from_vec(name.to_vec()));
                    if file_at_path(source, &path) {
                        return Ok(path);
                    }
                }
            }
            Err(format!("{error} ({})", self.path.display()))
        })
    }

    fn copy_to(&self, destination: &Path) -> io::Result<()> {
        if let Some(file) = &self.source {
            return copy_recording(file, destination);
        }
        let source = self.slot.media(false)?;
        copy_recording(&source, destination)
    }

    #[cfg(test)]
    pub(crate) fn save_as(&self, path: PathBuf) -> Result<PathBuf, String> {
        let target = SaveDestination::selected(path).inspect_err(|_| self.preserve_on_close())?;
        self.save_to(target)
    }

    pub(crate) fn save_to(&self, target: SaveDestination) -> Result<PathBuf, String> {
        if self
            .source
            .as_ref()
            .is_some_and(|file| file_at_path(file, &target.path))
        {
            target.check().inspect_err(|_| self.preserve_on_close())?;
            // A Save panel can spell the same file through a symlinked directory,
            // case folding or /private/var. Its link now belongs to the user.
            self.saved_in_place.store(true, Ordering::Relaxed);
            self.preserve_on_close();
            return Ok(target.path);
        }
        let result = target.write(|p| self.copy_to(p));
        if result.is_err() {
            self.preserve_on_close();
        } else {
            self.discard_on_close();
        }
        result
    }

    pub(crate) fn save_unique(&self, path: PathBuf) -> Result<PathBuf, String> {
        let result = StagedOutput::new(path).and_then(|staged| {
            self.copy_to(staged.path()).map_err(|e| e.to_string())?;
            staged.commit(CommitMode::Unique)
        });
        if result.is_err() {
            self.preserve_on_close();
        } else {
            self.discard_on_close();
        }
        result
    }

    pub(crate) fn prepare_share(&self) -> Result<ShareFile, String> {
        let share = ShareFile::in_store(self.store.clone(), &self.path)?;
        self.copy_to(share.path()).map_err(|e| e.to_string())?;
        Ok(share)
    }
}

impl Drop for RecordingDraft {
    fn drop(&mut self) {
        if self.preserve.load(Ordering::Relaxed) {
            self.slot.retain();
            if let Some((slot, _)) = self
                .playback_copy
                .get_mut()
                .unwrap_or_else(|p| p.into_inner())
            {
                slot.mark_recovery();
                slot.retain();
            }
        }
    }
}

fn copy_recording(source: &File, destination: &Path) -> io::Result<()> {
    let dst = CString::new(destination.as_os_str().as_bytes())?;
    if unsafe { libc::fclonefileat(source.as_raw_fd(), libc::AT_FDCWD, dst.as_ptr(), 0) } == 0 {
        return Ok(());
    }
    let mut dest = File::create_new(destination)?;
    let mut buf = vec![0; 128 * 1024];
    let mut offset = 0;
    loop {
        match source.read_at(&mut buf, offset) {
            Ok(0) => return dest.sync_all(),
            Ok(n) => {
                dest.write_all(&buf[..n])?;
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Captured by the Save panel at acceptance, before dispatching the potentially long copy.
pub(crate) struct SaveDestination {
    path: PathBuf,
    existing: Option<fs::Metadata>,
    parent: Option<fs::Metadata>,
}

impl SaveDestination {
    pub(crate) fn selected(path: PathBuf) -> Result<Self, String> {
        let optional = |result: io::Result<fs::Metadata>| match result {
            Ok(m) => Ok(Some(m)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        };
        let existing = optional(fs::symlink_metadata(&path))?;
        if existing.as_ref().is_some_and(|m| m.is_dir()) {
            return Err(io::Error::from(io::ErrorKind::IsADirectory).to_string());
        }
        let parent = optional(fs::metadata(path.parent().unwrap_or(Path::new("."))))?;
        Ok(Self {
            path,
            existing,
            parent,
        })
    }

    fn check(&self) -> Result<(), String> {
        let current = Self::selected(self.path.clone())?;
        let stamp = |m: &fs::Metadata| (m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec());
        let identity = |m: &fs::Metadata| (m.dev(), m.ino());
        if self.existing.as_ref().map(stamp) != current.existing.as_ref().map(stamp)
            || self
                .parent
                .as_ref()
                .is_some_and(|p| Some(identity(p)) != current.parent.as_ref().map(identity))
        {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).to_string());
        }
        Ok(())
    }

    fn write(self, copy: impl FnOnce(&Path) -> io::Result<()>) -> Result<PathBuf, String> {
        static COMMIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
        self.check()?;
        let staged = StagedOutput::new(self.path.clone())?;
        copy(staged.path()).map_err(|e| e.to_string())?;
        // Two previews may both have confirmed the same existing destination. Serialize
        // their checks and renames, keeping the copy itself outside this critical section.
        let _commit = COMMIT.lock().unwrap_or_else(|p| p.into_inner());
        self.check()?;
        let mode = if self.existing.is_some() {
            CommitMode::Replace
        } else {
            CommitMode::Exact
        };
        staged.commit(mode)
    }
}

/// A private, vacant URL for an encoder or exclusive copy. Only a completed clipboard
/// publication transfers cleanup to the persistent lease maintained by `Store::sweep`.
pub(crate) struct ShareFile {
    slot: Slot,
    store: Store,
}

impl ShareFile {
    pub(crate) fn new(filename: &Path) -> Result<Self, String> {
        Self::in_store(Store::local(), filename)
    }

    fn in_store(store: Store, path: &Path) -> Result<Self, String> {
        let name = path.file_name().ok_or("Invalid recording filename")?;
        let slot = store.allocate("shares", name).map_err(|e| e.to_string())?;
        Ok(Self { slot, store })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.slot.path
    }

    pub(crate) fn duplicate(&self) -> Result<Self, String> {
        let share = Self::in_store(self.store.clone(), self.path())?;
        let file = self.slot.media(false).map_err(|e| e.to_string())?;
        copy_recording(&file, share.path()).map_err(|e| e.to_string())?;
        Ok(share)
    }

    pub(crate) fn publish(
        mut self,
        write_url: impl FnOnce(&Path) -> Result<isize, String>,
    ) -> Result<(), String> {
        let file = self.slot.media(false).map_err(|e| e.to_string())?;
        if file.metadata().map_err(|e| e.to_string())?.len() == 0
            || !file_at_path(&file, self.path())
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData).to_string());
        }
        self.slot.remember_identity(&file);
        self.slot.begin_publication().map_err(|e| e.to_string())?;
        let count = write_url(self.path())?;
        self.slot.published(count);
        Ok(())
    }
}

pub(crate) fn sweep_recordings(count: impl Fn() -> isize) -> bool {
    Store::local().sweep(count, SystemTime::now())
}

#[cfg(test)]
mod tests;
