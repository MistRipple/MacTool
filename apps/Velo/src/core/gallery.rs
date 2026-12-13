use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::core::formats::{is_supported_image_path, is_supported_media_path};

/// Resolve the parent, never the selected directory entry. A symlink stays a
/// distinct gallery item even when its target also appears in the directory.
pub(crate) fn entry_path(path: &Path) -> PathBuf {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(base) = parent.canonicalize()
    {
        return base.join(name);
    }
    path.to_owned()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PresentedEntry {
    dev: u64,
    ino: u64,
    changed: (i64, i64),
    target: mistkit::filesystem::Identity,
}
impl PresentedEntry {
    pub(crate) fn read(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = path.symlink_metadata().ok()?;
        let target = mistkit::filesystem::Identity::read(&path.canonicalize().ok()?).ok()?;
        Some(Self {
            dev: m.dev(),
            ino: m.ino(),
            changed: (m.ctime(), m.ctime_nsec()),
            target,
        })
    }
}

/// Manages the ordered list of images inside a directory and tracks the current photo.
#[derive(Debug, Clone)]
pub struct Gallery {
    dir: PathBuf,
    items: Arc<Vec<PathBuf>>,
    // A directly opened file excluded by the scan is visible only in its own window.
    // Store its insertion position so even these windows can share the directory list.
    explicit_item: Option<(usize, PathBuf)>,
    current: usize,
}

/// Directory snapshots live for one open request. Later requests see fresh disk contents.
#[derive(Default)]
pub(crate) struct GalleryBatch {
    directories: HashMap<PathBuf, io::Result<Arc<Vec<PathBuf>>>>,
}

impl GalleryBatch {
    /// The caller normalizes the parent once when deduplicating the requested paths.
    pub(crate) fn open_resolved(&mut self, path: &Path) -> io::Result<Option<Gallery>> {
        let metadata = fs::metadata(path);
        let directory = metadata.as_ref().is_ok_and(fs::Metadata::is_dir);
        let dir = if directory {
            path
        } else if let Some(parent) = path.parent() {
            parent
        } else {
            return Ok(None);
        };
        let snapshot = self
            .directories
            .entry(dir.to_owned())
            .or_insert_with(|| scan_directory(dir).map(Arc::new));
        let items = snapshot.as_ref().map_err(|err| match err.raw_os_error() {
            Some(code) => io::Error::from_raw_os_error(code),
            None => io::Error::new(err.kind(), err.to_string()),
        })?;
        let (current, explicit_item) = if directory {
            if items.is_empty() {
                return Ok(None);
            }
            (0, None)
        } else if metadata.is_ok_and(|meta| meta.is_file()) {
            match items.binary_search_by(|item| compare_paths_naturally(item, path)) {
                Ok(index) => (index, None),
                Err(index) => (index, Some((index, path.to_owned()))),
            }
        } else {
            return Ok(None);
        };
        Ok(Some(Gallery {
            dir: dir.to_owned(),
            items: Arc::clone(items),
            explicit_item,
            current,
        }))
    }
}

impl Gallery {
    /// Opens a file or the first media item in a directory.
    pub fn open_path(path: &Path) -> io::Result<Option<Self>> {
        let resolved = entry_path(path);
        GalleryBatch::default().open_resolved(&resolved)
    }

    pub(crate) fn single(path: &Path) -> Self {
        Self {
            dir: path.parent().unwrap_or(Path::new(".")).to_owned(),
            items: Arc::new(vec![path.to_owned()]),
            explicit_item: None,
            current: 0,
        }
    }
    fn path_at(&self, mut index: usize) -> Option<&PathBuf> {
        if let Some((insert_at, path)) = &self.explicit_item {
            match index.cmp(insert_at) {
                Ordering::Equal => return Some(path),
                Ordering::Greater => index -= 1,
                Ordering::Less => {}
            }
        }
        self.items.get(index)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn len(&self) -> usize {
        self.items.len() + usize::from(self.explicit_item.is_some())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn current_path(&self) -> Option<&PathBuf> {
        self.path_at(self.current)
    }

    /// Moves to the next image with wrap-around. Returns `Some(path)` if changed.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&PathBuf> {
        if self.len() <= 1 {
            return None;
        }
        self.current = (self.current + 1) % self.len();
        self.current_path()
    }

    /// Moves to the previous image with wrap-around. Returns `Some(path)` if changed.
    pub fn prev(&mut self) -> Option<&PathBuf> {
        if self.len() <= 1 {
            return None;
        }
        self.current = if self.current == 0 {
            self.len() - 1
        } else {
            self.current - 1
        };
        self.current_path()
    }

    /// Jumps to the first image in the directory.
    pub fn first(&mut self) -> Option<&PathBuf> {
        if self.is_empty() || self.current == 0 {
            return None;
        }
        self.current = 0;
        self.current_path()
    }

    /// Jumps to the last image in the directory.
    pub fn last(&mut self) -> Option<&PathBuf> {
        if self.is_empty() || self.current + 1 == self.len() {
            return None;
        }
        self.current = self.len() - 1;
        self.current_path()
    }

    /// Removes the current image from the in-memory list (e.g. after trashing it)
    /// and seamlessly advances to the next remaining image (or previous if it was the last).
    pub fn remove_current(&mut self) -> Option<&PathBuf> {
        if self.is_empty() {
            return None;
        }
        if self
            .explicit_item
            .as_ref()
            .is_some_and(|(idx, _)| *idx == self.current)
        {
            self.explicit_item = None;
        } else {
            let items = Arc::make_mut(&mut self.items);
            if let Some((idx, path)) = self.explicit_item.take() {
                items.insert(idx, path);
            }
            items.remove(self.current);
        }
        self.current = self.current.min(self.len().saturating_sub(1));
        self.current_path()
    }

    /// Returns neighboring image paths to pre-decode in priority order: +1, -1, +2, -2, ...
    /// Videos are excluded because AVPlayer streams them natively on demand.
    pub fn prefetch_paths(&self, radius: usize) -> Vec<PathBuf> {
        let len = self.len();
        if len <= 1 || radius == 0 {
            return Vec::new();
        }
        let mut seen = HashSet::with_capacity(radius * 2 + 1);
        seen.insert(self.current);
        let mut result = Vec::with_capacity(radius * 2);

        for step in 1..=radius {
            let next_idx = (self.current + step) % len;
            let prev_idx = (self.current + len - (step % len)) % len;
            for idx in [next_idx, prev_idx] {
                if seen.insert(idx)
                    && let Some(path) = self.path_at(idx)
                    && is_supported_image_path(path)
                {
                    result.push(path.clone());
                }
            }
        }
        result
    }

    /// Rescans the current directory to pick up externally added/removed files
    /// while preserving focus on the current file (including an explicitly opened
    /// hidden or uncommon file if it still exists on disk).
    pub fn refresh(&mut self) -> io::Result<()> {
        let current_file = self.current_path().cloned();
        let prev_explicit = self.explicit_item.as_ref().map(|(_, p)| p.clone());
        let items = scan_directory(&self.dir)?;

        let explicit_item = prev_explicit.and_then(|path| {
            if !fs::metadata(&path).is_ok_and(|m| m.is_file()) {
                return None;
            }
            match items.binary_search_by(|item| compare_paths_naturally(item, &path)) {
                Ok(_) => None,
                Err(idx) => Some((idx, path)),
            }
        });

        let new_len = items.len() + usize::from(explicit_item.is_some());
        self.items = Arc::new(items);
        self.explicit_item = explicit_item;
        self.current = current_file
            .as_deref()
            .and_then(|cur| self.position_of(cur))
            .unwrap_or_else(|| self.current.min(new_len.saturating_sub(1)));
        Ok(())
    }

    fn position_of(&self, target: &Path) -> Option<usize> {
        if let Some((insert_at, explicit)) = &self.explicit_item {
            if explicit == target {
                return Some(*insert_at);
            }
            let idx = self
                .items
                .binary_search_by(|item| compare_paths_naturally(item, target))
                .ok()?;
            return Some(if idx >= *insert_at { idx + 1 } else { idx });
        }
        self.items
            .binary_search_by(|item| compare_paths_naturally(item, target))
            .ok()
    }
}

fn scan_directory(dir: &Path) -> io::Result<Vec<PathBuf>> {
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
        // Skip hidden files and macOS AppleDouble metadata files (._foo.jpg).
        // Directly opened hidden files are tracked per-window via `Gallery::explicit_item`.
        if name_str.starts_with('.') {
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
    fn batch_shares_a_snapshot_but_navigation_removal_and_refresh_are_local() {
        let dir = fs::canonicalize(make_temp_dir("shared_batch")).unwrap();
        let first = dir.join("img2.jpg");
        let last = dir.join("img10.jpg");
        fs::write(&first, b"stub").unwrap();
        fs::write(&last, b"stub").unwrap();

        let mut batch = GalleryBatch::default();
        let mut folder = batch.open_resolved(&dir).unwrap().unwrap();
        // Adding a file between opens makes an accidental second scan observable.
        fs::write(dir.join("img1.jpg"), b"stub").unwrap();
        let mut a = batch.open_resolved(&first).unwrap().unwrap();
        let b = batch.open_resolved(&last).unwrap().unwrap();
        assert!(Arc::ptr_eq(&folder.items, &a.items));
        assert!(Arc::ptr_eq(&a.items, &b.items));
        assert_eq!((folder.len(), a.len(), b.len()), (2, 2, 2));
        assert_eq!(a.next(), Some(&last));
        assert_eq!(folder.current_path(), Some(&first));
        assert_eq!(a.remove_current(), Some(&first));
        assert_eq!(b.current_path(), Some(&last));
        assert_eq!((folder.len(), a.len(), b.len()), (2, 1, 2));

        folder.refresh().unwrap();
        assert_eq!(folder.current_path(), Some(&first));
        assert_eq!(folder.current_index(), 1);
        assert_eq!((folder.len(), a.len(), b.len()), (3, 1, 2));
        assert_eq!(Gallery::open_path(&dir).unwrap().unwrap().len(), 3);
        fs::remove_file(&last).unwrap();
        assert!(batch.open_resolved(&last).unwrap().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn explicitly_opened_hidden_and_uncommon_files_only_appear_in_their_own_window() {
        let dir = fs::canonicalize(make_temp_dir("batch_exceptions")).unwrap();
        let hidden = dir.join(".hidden.jpg");
        let other = dir.join(".other.jpg");
        let uncommon = dir.join("img5.rare");
        let first = dir.join("img2.jpg");
        let last = dir.join("img10.jpg");
        for path in [&hidden, &other, &uncommon, &first, &last] {
            fs::write(path, b"stub").unwrap();
        }

        let mut batch = GalleryBatch::default();
        let mut a = batch.open_resolved(&hidden).unwrap().unwrap();
        let mut b = batch.open_resolved(&uncommon).unwrap().unwrap();
        let regular = batch.open_resolved(&dir).unwrap().unwrap();
        assert!(Arc::ptr_eq(&a.items, &regular.items));
        assert!(Arc::ptr_eq(&b.items, &regular.items));
        assert_eq!((a.len(), b.len(), regular.len()), (3, 3, 2));
        assert_eq!(a.current_path(), Some(&hidden));
        assert_eq!(b.current_path(), Some(&uncommon));
        assert_eq!(b.current_index(), 1);
        assert_eq!(a.prefetch_paths(2), [&first, &last].map(PathBuf::clone));
        assert_eq!(b.prefetch_paths(2), [&last, &first].map(PathBuf::clone));
        assert_eq!(a.remove_current(), Some(&first));
        assert_eq!(b.first(), Some(&first));
        assert_eq!(b.remove_current(), Some(&uncommon));
        assert_eq!(b.last(), Some(&last));
        assert_eq!(b.prev(), Some(&uncommon));
        assert_eq!(regular.current_path(), Some(&first));

        // Refreshing preserves an explicitly opened uncommon file while picking up new files,
        // and drops it cleanly once removed from disk.
        let added = dir.join("img1.jpg");
        fs::write(&added, b"stub").unwrap();
        let mut c = Gallery::open_path(&uncommon).unwrap().unwrap();
        assert_eq!(c.current_path(), Some(&uncommon));
        let added2 = dir.join("img20.jpg");
        fs::write(&added2, b"stub").unwrap();
        c.refresh().unwrap();
        assert_eq!(c.current_path(), Some(&uncommon));
        assert_eq!(c.len(), 5);
        fs::remove_file(&uncommon).unwrap();
        c.refresh().unwrap();
        assert_eq!(c.len(), 4);
        assert_ne!(c.current_path(), Some(&uncommon));

        fs::remove_dir_all(dir).unwrap();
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

        assert_eq!(gallery.next().unwrap().file_name().unwrap(), "img10.jpg");
        // Wraps around from last to first (video included seamlessly)
        assert_eq!(gallery.next().unwrap().file_name().unwrap(), "clip3.mp4");
        // Wraps around backwards from first to last
        assert_eq!(gallery.prev().unwrap().file_name().unwrap(), "img10.jpg");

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

    #[test]
    fn entry_identity_survives_browse_but_not_replacement() {
        let root = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
        let dir = root.path().canonicalize().unwrap();
        let orig = dir.join("original.jpg");
        let folder = dir.join("album");
        fs::create_dir(&folder).unwrap();
        fs::write(&orig, "original").unwrap();
        let link = folder.join("link.jpg");
        std::os::unix::fs::symlink(&orig, &link).unwrap();
        for path in [&folder, &link] {
            assert_eq!(
                Gallery::open_path(path).unwrap().unwrap().current_path(),
                Some(&link)
            )
        }
        let previous = PresentedEntry::read(&link).unwrap();
        fs::rename(&link, folder.join("old")).unwrap();
        fs::write(&link, "new").unwrap();
        assert_ne!(PresentedEntry::read(&link), Some(previous));
    }
}
