use std::ffi::CString;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitMode {
    /// Find an available sibling filename.
    Unique,
    /// Write only if the requested filename is available.
    Exact,
    /// The user confirmed replacement in a save dialog.
    Replace,
}

/// A private sibling directory gives the encoder a fresh path on the destination filesystem.
/// Completed bytes become visible at their final name in a single rename.
pub(crate) struct StagedOutput {
    requested: PathBuf,
    staged: PathBuf,
    keep_file: bool,
}

pub(crate) enum RecordingFile {
    Saved(PathBuf),
    Recovered(RecoveredRecording, String),
    UnsavedGif(UnsavedGif, String),
}

pub(crate) struct UnsavedGif {
    pub suggested_name: std::ffi::OsString,
    bytes: Vec<u8>,
}

impl UnsavedGif {
    pub(crate) fn save_as(&self, path: PathBuf) -> Result<PathBuf, String> {
        let output = StagedOutput::new(path)?;
        let mut file = File::create_new(output.path()).map_err(|e| e.to_string())?;
        file.write_all(&self.bytes)
            .and_then(|_| file.sync_data())
            .map_err(|e| e.to_string())?;
        output.commit(CommitMode::Replace)
    }
}

/// The handle also permits Save As when access to the original folder has been revoked.
#[derive(Debug)]
pub struct RecoveredRecording {
    pub path: PathBuf,
    source: Option<File>,
}

pub(crate) struct RecordingOutput {
    stage: StagedOutput,
    directory: File,
    recovery_dir: PathBuf,
    in_recovery: bool,
}

impl StagedOutput {
    pub(crate) fn new(requested: PathBuf) -> Result<Self, String> {
        let parent = requested
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned();
        Self::in_directory(requested, &parent, ".capo-output")
    }

    fn in_directory(requested: PathBuf, parent: &Path, prefix: &str) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let filename = requested.file_name().ok_or("无效的输出文件名")?;
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建输出目录: {e}"))?;
        loop {
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!("{prefix}-{}-{serial}", std::process::id()));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    return Ok(Self {
                        staged: dir.join(filename),
                        requested,
                        keep_file: false,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("无法创建临时目录: {e}")),
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.staged
    }

    pub(crate) fn commit(self, mode: CommitMode) -> Result<PathBuf, String> {
        self.rename_from(libc::AT_FDCWD, &self.staged, mode)
    }

    fn rename_from(
        &self,
        directory_fd: i32,
        source: &Path,
        mode: CommitMode,
    ) -> Result<PathBuf, String> {
        let src = CString::new(source.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        let flags = if mode == CommitMode::Replace {
            0
        } else {
            libc::RENAME_EXCL
        };
        let mut path = self.requested.clone();
        for i in 2.. {
            let dst = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
            if unsafe {
                libc::renameatx_np(
                    directory_fd,
                    src.as_ptr(),
                    libc::AT_FDCWD,
                    dst.as_ptr(),
                    flags,
                )
            } == 0
            {
                return Ok(path);
            }
            let error = std::io::Error::last_os_error();
            if mode != CommitMode::Unique || error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(format!("无法保存文件: {error}"));
            }
            let mut name = self
                .requested
                .file_stem()
                .unwrap_or_default()
                .to_os_string();
            name.push(format!(" ({i})"));
            if let Some(ext) = self.requested.extension() {
                name.push(".");
                name.push(ext);
            }
            path.set_file_name(name);
        }
        unreachable!()
    }
}

impl RecordingOutput {
    pub(crate) fn new(requested: PathBuf) -> Result<Self, String> {
        let recovery_dir = std::env::var_os("HOME")
            .filter(|s| Path::new(s).is_absolute())
            .map(|s| PathBuf::from(s).join("Library/Application Support/Capo/Recovered Recordings"))
            .unwrap_or_else(|| std::env::temp_dir().join("Capo Recovered Recordings"));
        Self::with_recovery_directory(requested, recovery_dir)
    }

    pub(super) fn with_recovery_directory(
        requested: PathBuf,
        recovery_dir: PathBuf,
    ) -> Result<Self, String> {
        let (stage, in_recovery) = match StagedOutput::new(requested.clone()) {
            Ok(stage) => (stage, false),
            Err(_) => (
                StagedOutput::in_directory(requested, &recovery_dir, "Recording")?,
                true,
            ),
        };
        Self::from_stage(stage, recovery_dir, in_recovery)
    }

    fn from_stage(
        stage: StagedOutput,
        recovery_dir: PathBuf,
        in_recovery: bool,
    ) -> Result<Self, String> {
        let directory = File::open(stage.path().parent().unwrap()).map_err(|e| e.to_string())?;
        Ok(Self {
            stage,
            directory,
            recovery_dir,
            in_recovery,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        self.stage.path()
    }

    /// Resolve the private directory by descriptor even if its parent is renamed or loses access.
    pub(crate) fn open_media(&self, create: bool) -> io::Result<File> {
        let name = CString::new(self.path().file_name().unwrap().as_bytes())?;
        let flags = if create {
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL
        } else {
            libc::O_RDONLY
        };
        let fd = unsafe {
            libc::openat(
                self.directory.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                0o600,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }

    /// ImageIO has already produced a complete GIF. A full or read-only output volume can
    /// still reject the write, so retain those bytes until a different volume accepts them.
    pub(crate) fn finish_gif(mut self, bytes: &[u8]) -> RecordingFile {
        match self.write_encoded(bytes) {
            Ok(()) => self.finish(),
            Err(error) => RecordingFile::UnsavedGif(
                UnsavedGif {
                    suggested_name: self.stage.requested.file_name().unwrap().to_owned(),
                    bytes: bytes.to_vec(),
                },
                error,
            ),
        }
    }

    fn write_encoded(&mut self, bytes: &[u8]) -> Result<(), String> {
        let write = |out: &Self| -> io::Result<()> {
            let mut file = out.open_media(true)?;
            file.write_all(bytes)?;
            file.sync_data()
        };
        let Err(error) = write(self) else {
            return Ok(());
        };
        if self.in_recovery {
            return Err(error.to_string());
        }
        let fallback = StagedOutput::in_directory(
            self.stage.requested.clone(),
            &self.recovery_dir,
            "Recording",
        )?;
        let fallback = Self::from_stage(fallback, self.recovery_dir.clone(), true)?;
        write(&fallback).map_err(|e| format!("{error}\n{e}"))?;
        *self = fallback;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> RecordingFile {
        let media = RecoveredRecording {
            path: self.path().into(),
            source: self.open_media(false).ok(),
        };
        let result = if self.in_recovery {
            media.publish(self.stage.requested.clone(), CommitMode::Unique)
        } else {
            self.stage.rename_from(
                self.directory.as_raw_fd(),
                Path::new(self.path().file_name().unwrap()),
                CommitMode::Unique,
            )
        };
        let error = match result {
            Ok(path) => return RecordingFile::Saved(path),
            Err(error) => error,
        };
        if !self.in_recovery {
            // Failures here must leave the full recording available for another Save As attempt.
            let recovered = StagedOutput::in_directory(
                self.stage.requested.clone(),
                &self.recovery_dir,
                "Recording",
            )
            .and_then(|mut recovery| {
                media.copy_to(recovery.path()).map_err(|e| e.to_string())?;
                let source = File::open(recovery.path()).map_err(|e| e.to_string())?;
                recovery.keep_file = true;
                Ok(RecoveredRecording {
                    path: recovery.staged.clone(),
                    source: Some(source),
                })
            });
            match recovered {
                Ok(recording) => return RecordingFile::Recovered(recording, error),
                Err(recovery_error) => {
                    self.stage.keep_file = true;
                    return RecordingFile::Recovered(media, format!("{error}\n{recovery_error}"));
                }
            }
        }
        self.stage.keep_file = true;
        RecordingFile::Recovered(media, error)
    }
}

impl Drop for RecordingOutput {
    fn drop(&mut self) {
        if self.stage.keep_file {
            return;
        }
        if let Ok(name) = CString::new(self.path().file_name().unwrap().as_bytes()) {
            unsafe { libc::unlinkat(self.directory.as_raw_fd(), name.as_ptr(), 0) };
        }
        let parent = self.path().parent().unwrap();
        if file_at_path(&self.directory, parent) {
            let _ = std::fs::remove_dir(parent);
        }
        // Path traversal could now reach a replacement directory. We cleaned up by descriptor.
        self.stage.keep_file = true;
    }
}

impl RecoveredRecording {
    fn copy_to(&self, path: &Path) -> io::Result<()> {
        let source = match &self.source {
            Some(file) => file.try_clone()?,
            None => File::open(&self.path)?,
        };
        let dest = CString::new(path.as_os_str().as_bytes())?;
        if unsafe { libc::fclonefileat(source.as_raw_fd(), libc::AT_FDCWD, dest.as_ptr(), 0) } == 0
        {
            return Ok(());
        }
        let mut out = File::create_new(path)?;
        let mut buffer = vec![0; 128 * 1024];
        let mut offset = 0;
        loop {
            match source.read_at(&mut buffer, offset) {
                Ok(0) => return out.sync_all(),
                Ok(count) => {
                    out.write_all(&buffer[..count])?;
                    offset += count as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn publish(&self, destination: PathBuf, mode: CommitMode) -> Result<PathBuf, String> {
        let out = StagedOutput::new(destination)?;
        self.copy_to(out.path()).map_err(|e| e.to_string())?;
        out.commit(mode)
    }

    pub(crate) fn save_as(&self, destination: PathBuf) -> Result<PathBuf, String> {
        if self
            .source
            .as_ref()
            .is_some_and(|file| file_at_path(file, &destination))
        {
            return Ok(destination);
        }
        let saved = self.publish(destination, CommitMode::Replace)?;
        if self
            .source
            .as_ref()
            .is_some_and(|file| file_at_path(file, &self.path))
        {
            remove_staged_file(&self.path);
        }
        Ok(saved)
    }
}

fn file_at_path(file: &File, path: &Path) -> bool {
    match (file.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(opened), Ok(current)) => opened.dev() == current.dev() && opened.ino() == current.ino(),
        _ => false,
    }
}

fn remove_staged_file(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir(dir);
    }
}

impl Drop for StagedOutput {
    fn drop(&mut self) {
        if !self.keep_file {
            remove_staged_file(&self.staged);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::{Arc, Barrier};

    #[test]
    fn ordinary_recording_renames_the_same_inode_without_a_recovery_copy() {
        let root = StagedOutput::new(std::env::temp_dir().join("normal-recording")).unwrap();
        let path = root.path().join("target/record.mp4");
        let recovery = root.path().join("local-recovery");
        let output =
            RecordingOutput::with_recovery_directory(path.clone(), recovery.clone()).unwrap();
        let mut file = output.open_media(true).unwrap();
        file.write_all(b"movie").unwrap();
        let scratch = output.path().parent().unwrap().to_owned();
        assert!(scratch.starts_with(path.parent().unwrap()));
        assert!(matches!(output.finish(), RecordingFile::Saved(saved) if saved == path));
        assert!(file_at_path(&file, &path));
        assert!(!recovery.exists());
        assert!(!scratch.exists());
        fs::remove_dir_all(root.path()).unwrap();
    }

    #[test]
    fn unwritable_destination_preserves_recovery_across_close_and_saves_original_after_move() {
        use std::os::unix::fs::PermissionsExt;
        let root = StagedOutput::new(std::env::temp_dir().join("recover-recording")).unwrap();
        let folder = root.path().join("target");
        let recovery = root.path().join("local-recovery");
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        let output =
            RecordingOutput::with_recovery_directory(folder.join("record.mp4"), recovery.clone())
                .unwrap();
        let mut file = output.open_media(true).unwrap();
        file.write_all(b"finished media").unwrap();
        let result = output.finish();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let RecordingFile::Recovered(media, _) = result else {
            panic!("expected recovery")
        };
        assert!(media.path.starts_with(&recovery));
        let recovered_path = media.path.clone();
        drop(media);
        assert_eq!(fs::read(&recovered_path).unwrap(), b"finished media");
        let reopened = RecoveredRecording {
            source: Some(File::open(&recovered_path).unwrap()),
            path: recovered_path.clone(),
        };
        assert_eq!(
            reopened.save_as(recovered_path.clone()).unwrap(),
            recovered_path
        );
        fs::rename(&recovered_path, folder.join("manually-moved.mp4")).unwrap();
        fs::write(&recovered_path, b"another file").unwrap();
        let saved = reopened.save_as(folder.join("export.mp4")).unwrap();
        assert_eq!(fs::read(&saved).unwrap(), b"finished media");
        assert_eq!(fs::read(&recovered_path).unwrap(), b"another file");
        fs::remove_dir_all(root.path()).unwrap();
    }

    #[test]
    fn save_as_still_reads_open_media_when_both_directories_are_unavailable() {
        use std::os::unix::fs::PermissionsExt;
        let root = StagedOutput::new(std::env::temp_dir().join("unavailable-recording")).unwrap();
        let folder = root.path().join("target");
        let recovery = root.path().join("unavailable");
        let output =
            RecordingOutput::with_recovery_directory(folder.join("record.gif"), recovery.clone())
                .unwrap();
        output
            .open_media(true)
            .unwrap()
            .write_all(b"recording")
            .unwrap();
        fs::write(&recovery, b"occupied").unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        let RecordingFile::Recovered(media, _) = output.finish() else {
            panic!("expected recovery")
        };
        let result = media.save_as(root.path().join("another-volume.gif"));
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(fs::read(result.unwrap()).unwrap(), b"recording");
        assert_eq!(fs::read(&recovery).unwrap(), b"occupied");
        fs::remove_dir_all(root.path()).unwrap();
    }

    #[test]
    fn concurrent_outputs_never_clobber_existing_files_or_follow_destination_symlinks() {
        let root = StagedOutput::new(std::env::temp_dir().join("capo-output-tests")).unwrap();
        let dir = root.path().parent().unwrap();
        let original = dir.join("untouched");
        let requested = dir.join("record.mp4");
        fs::write(&original, b"keep").unwrap();
        symlink(&original, &requested).unwrap();
        let exact = StagedOutput::new(requested.clone()).unwrap();
        fs::write(exact.path(), b"rejected").unwrap();
        let scratch = exact.path().parent().unwrap().to_owned();
        assert!(exact.commit(CommitMode::Exact).is_err());
        assert!(!scratch.exists());
        let barrier = Arc::new(Barrier::new(2));
        let paths: Vec<_> = std::thread::scope(|scope| {
            let workers: Vec<_> = [b'a', b'b']
                .into_iter()
                .map(|value| {
                    let writer = StagedOutput::new(requested.clone()).unwrap();
                    let barrier = Arc::clone(&barrier);
                    scope.spawn(move || {
                        fs::write(writer.path(), [value]).unwrap();
                        barrier.wait();
                        let saved = writer.commit(CommitMode::Unique).unwrap();
                        assert_eq!(fs::read(&saved).unwrap(), [value]);
                        saved
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        assert_ne!(paths[0], paths[1]);
        assert!(requested.is_symlink());
        let replace = StagedOutput::new(requested.clone()).unwrap();
        fs::write(replace.path(), b"new").unwrap();
        assert_eq!(replace.commit(CommitMode::Replace).unwrap(), requested);
        assert_eq!(fs::read(&original).unwrap(), b"keep");
        assert_eq!(fs::read(&requested).unwrap(), b"new");
        for p in paths.iter().chain([&original, &requested]) {
            fs::remove_file(p).unwrap();
        }
    }
}
