mod managed;
mod recording;
pub use recording::RecordingDraft;
pub(crate) use recording::{
    RecordingFile, RecordingOutput, SaveDestination, ShareFile, UnsavedGif, sweep_recordings,
};

use std::ffi::CString;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::MetadataExt;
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
    directory: File,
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
                        directory: File::open(&dir).map_err(|e| e.to_string())?,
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
        let src =
            CString::new(self.staged.file_name().unwrap().as_bytes()).map_err(|e| e.to_string())?;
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
                    self.directory.as_raw_fd(),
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

fn file_at_path(file: &File, path: &Path) -> bool {
    match (file.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(opened), Ok(current)) => opened.dev() == current.dev() && opened.ino() == current.ino(),
        _ => false,
    }
}

impl Drop for StagedOutput {
    fn drop(&mut self) {
        let dir = self.staged.parent().unwrap();
        if file_at_path(&self.directory, dir) {
            if let Ok(name) = CString::new(self.staged.file_name().unwrap().as_bytes()) {
                unsafe { libc::unlinkat(self.directory.as_raw_fd(), name.as_ptr(), 0) };
            }
            let _ = std::fs::remove_dir(dir);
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
