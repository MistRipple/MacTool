use std::cmp::Ordering;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::core::formats::{is_supported_image_path, is_supported_media_path};

/// Manages the ordered list of images inside a directory and tracks the current photo.
#[derive(Debug, Clone)]
pub struct Gallery {
    dir: PathBuf,
    items: Vec<PathBuf>,
    current: usize,
}

impl Gallery {
    /// Opens either an image file (scanning its parent directory and focusing on that file)
    /// or a directory (scanning all images inside and starting at the first one).
    pub fn open_path(path: &Path) -> io::Result<Option<Self>> {
        let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if resolved.is_dir() {
            let items = scan_directory(&resolved, None)?;
            if items.is_empty() {
                return Ok(None);
            }
            return Ok(Some(Self {
                dir: resolved,
                items,
                current: 0,
            }));
        }

        let Some(parent) = resolved.parent().map(Path::to_path_buf) else {
            return Ok(None);
        };

        let target_name = resolved.file_name().map(OsStr::to_os_string);
        let mut items = scan_directory(&parent, target_name.as_deref())?;

        // Even if the opened file has an uncommon extension or was hidden, ensure it's present.
        let pos = items.iter().position(|p| p == &resolved).or_else(|| {
            target_name.as_ref().and_then(|name| {
                items
                    .iter()
                    .position(|p| p.file_name() == Some(name.as_os_str()))
            })
        });

        let current = match pos {
            Some(idx) => idx,
            None => {
                if resolved.is_file() {
                    items.push(resolved.clone());
                    sort_paths_naturally(&mut items);
                    items
                        .iter()
                        .position(|p| p == &resolved)
                        .unwrap_or(0)
                } else {
                    return Ok(None);
                }
            }
        };

        if items.is_empty() {
            return Ok(None);
        }

        Ok(Some(Self {
            dir: parent,
            items,
            current,
        }))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn current_path(&self) -> Option<&PathBuf> {
        self.items.get(self.current)
    }

    /// Moves to the next image with wrap-around. Returns `Some(path)` if changed.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&PathBuf> {
        if self.items.len() <= 1 {
            return None;
        }
        self.current = (self.current + 1) % self.items.len();
        self.items.get(self.current)
    }

    /// Moves to the previous image with wrap-around. Returns `Some(path)` if changed.
    pub fn prev(&mut self) -> Option<&PathBuf> {
        if self.items.len() <= 1 {
            return None;
        }
        self.current = if self.current == 0 {
            self.items.len() - 1
        } else {
            self.current - 1
        };
        self.items.get(self.current)
    }

    /// Jumps to the first image in the directory.
    pub fn first(&mut self) -> Option<&PathBuf> {
        if self.items.is_empty() || self.current == 0 {
            return None;
        }
        self.current = 0;
        self.items.get(self.current)
    }

    /// Jumps to the last image in the directory.
    pub fn last(&mut self) -> Option<&PathBuf> {
        if self.items.is_empty() || self.current + 1 == self.items.len() {
            return None;
        }
        self.current = self.items.len() - 1;
        self.items.get(self.current)
    }

    /// Removes the current image from the in-memory list (e.g. after trashing it)
    /// and seamlessly advances to the next remaining image (or previous if it was the last).
    pub fn remove_current(&mut self) -> Option<&PathBuf> {
        if self.items.is_empty() {
            return None;
        }
        self.items.remove(self.current);
        if self.items.is_empty() {
            self.current = 0;
            return None;
        }
        if self.current >= self.items.len() {
            self.current = self.items.len() - 1;
        }
        self.items.get(self.current)
    }

    /// Returns neighboring image paths to pre-decode in priority order: +1, -1, +2, -2, ...
    /// Videos are excluded because AVPlayer streams them natively on demand.
    pub fn prefetch_paths(&self, radius: usize) -> Vec<PathBuf> {
        let len = self.items.len();
        if len <= 1 || radius == 0 {
            return Vec::new();
        }
        let mut seen = HashSet::with_capacity(radius * 2 + 1);
        seen.insert(self.current);
        let mut result = Vec::with_capacity(radius * 2);

        for step in 1..=radius {
            let next_idx = (self.current + step) % len;
            if seen.insert(next_idx) && is_supported_image_path(&self.items[next_idx]) {
                result.push(self.items[next_idx].clone());
            }
            let prev_idx = (self.current + len - (step % len)) % len;
            if seen.insert(prev_idx) && is_supported_image_path(&self.items[prev_idx]) {
                result.push(self.items[prev_idx].clone());
            }
        }
        result
    }

    /// Rescans the current directory to pick up externally added/removed files
    /// while preserving focus on the current file if it still exists.
    pub fn refresh(&mut self) -> io::Result<()> {
        let current_file = self.current_path().cloned();
        let target_name = current_file
            .as_ref()
            .and_then(|p| p.file_name())
            .map(OsStr::to_os_string);
        let items = scan_directory(&self.dir, target_name.as_deref())?;
        if items.is_empty() {
            self.items.clear();
            self.current = 0;
            return Ok(());
        }
        let next_idx = current_file
            .as_ref()
            .and_then(|cur| items.iter().position(|p| p == cur))
            .unwrap_or_else(|| self.current.min(items.len() - 1));
        self.items = items;
        self.current = next_idx;
        Ok(())
    }
}

fn scan_directory(dir: &Path, allow_hidden_name: Option<&OsStr>) -> io::Result<Vec<PathBuf>> {
    let mut items = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        let Some(file_name) = path.file_name() else {
            continue;
        };
        let name_str = file_name.to_string_lossy();
        // Skip hidden files and macOS AppleDouble metadata files (._foo.jpg)
        // unless the user explicitly opened that exact hidden file.
        if name_str.starts_with('.') && Some(file_name) != allow_hidden_name {
            continue;
        }
        if !is_supported_media_path(&path) {
            continue;
        }
        // Follow symlinks via metadata check so symlinked images work too.
        if let Ok(meta) = fs::metadata(&path)
            && meta.is_file()
        {
            items.push(path);
        }
    }
    sort_paths_naturally(&mut items);
    Ok(items)
}

pub fn sort_paths_naturally(paths: &mut [PathBuf]) {
    paths.sort_by(|a, b| compare_paths_naturally(a, b));
}

fn compare_paths_naturally(a: &Path, b: &Path) -> Ordering {
    let name_a = a
        .file_name()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let name_b = b
        .file_name()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    natord::compare_ignore_case(&name_a, &name_b)
        .then_with(|| natord::compare(&name_a, &name_b))
        .then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("velo_test_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scans_and_naturally_sorts_directory_ignoring_dotfiles_and_non_images() {
        let dir = make_temp_dir("natural_sort");
        for f in [
            "img10.jpg",
            "img2.jpg",
            "img1.png",
            "clip3.mp4",
            "._img1.png",
            ".hidden.jpg",
            "notes.txt",
        ] {
            fs::write(dir.join(f), b"stub").unwrap();
        }

        let mut gallery = Gallery::open_path(&dir.join("img2.jpg"))
            .unwrap()
            .expect("gallery should open");

        // Natural order: clip3.mp4, img1.png, img2.jpg, img10.jpg
        assert_eq!(gallery.len(), 4);
        assert_eq!(gallery.current_index(), 2);
        assert_eq!(
            gallery.current_path().unwrap().file_name().unwrap(),
            "img2.jpg"
        );

        assert_eq!(
            gallery.next().unwrap().file_name().unwrap(),
            "img10.jpg"
        );
        // Wraps around from last to first (video included seamlessly)
        assert_eq!(gallery.next().unwrap().file_name().unwrap(), "clip3.mp4");
        // Wraps around backwards from first to last
        assert_eq!(
            gallery.prev().unwrap().file_name().unwrap(),
            "img10.jpg"
        );

        // Prefetch order prioritizes +1 then -1 and skips video files
        let prefetch = gallery.prefetch_paths(2);
        assert_eq!(prefetch.len(), 2);
        assert_eq!(prefetch[0].file_name().unwrap(), "img2.jpg");
        assert_eq!(prefetch[1].file_name().unwrap(), "img1.png");

        // Deleting last item moves smoothly to new last item
        let next_after_del = gallery.remove_current().unwrap();
        assert_eq!(next_after_del.file_name().unwrap(), "img2.jpg");
        assert_eq!(gallery.len(), 3);

        let _ = fs::remove_dir_all(&dir);
    }
}
