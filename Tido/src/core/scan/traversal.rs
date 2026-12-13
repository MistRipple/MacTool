//! One policy for all directory walks. A per-directory cutoff is local. Only
//! exhausting the scan-wide work budget stops processing already admitted paths.
use super::*;

const PENDING_BYTES: usize = 32 * 1024 * 1024;

pub(in crate::core) struct Directory<'a> {
    reader: fs::ReadDir,
    remaining: usize,
    scope: &'a Scope,
    progress: &'a Progress,
}

impl<'a> Directory<'a> {
    pub(in crate::core) fn open(
        path: &Path,
        scope: &'a Scope,
        progress: &'a Progress,
        report: &mut Report,
    ) -> Option<Self> {
        if scope.excluded(path) || progress.stop() || report.exhausted {
            return None;
        }
        if !exact(path) {
            if !matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            {
                report.skipped += 1;
            }
            return None;
        }
        match fs::read_dir(path) {
            Ok(reader) => Some(Self {
                reader,
                remaining: MAX_ROWS,
                scope,
                progress,
            }),
            Err(_) => {
                report.skipped += 1;
                None
            }
        }
    }

    pub(in crate::core) fn next(&mut self, report: &mut Report) -> Option<PathBuf> {
        while !self.progress.stop() && !report.exhausted {
            let item = self.reader.next()?;
            if self.remaining == 0 {
                report.truncated = true;
                report.skipped += 1;
                return None;
            }
            if !tick(self.progress, report) {
                return None;
            }
            self.remaining -= 1;
            let Ok(entry) = item else {
                report.skipped += 1;
                continue;
            };
            let path = entry.path();
            if !self.scope.excluded(&path) {
                return Some(path);
            }
        }
        None
    }
}

pub(in crate::core) struct Pending<T> {
    paths: Vec<(T, PathBuf)>,
    bytes: usize,
}
impl<T> Pending<T> {
    pub(in crate::core) fn new(key: T, root: &Path) -> Self {
        let root = root.to_owned();
        Self {
            bytes: root.capacity(),
            paths: vec![(key, root)],
        }
    }
    pub(in crate::core) fn len(&self) -> usize {
        self.paths.len()
    }
    pub(in crate::core) fn sort_from(&mut self, start: usize) {
        self.paths[start..].sort_unstable_by(|a, b| a.1.cmp(&b.1));
    }
    pub(in crate::core) fn pop(&mut self) -> Option<(T, PathBuf)> {
        let (key, path) = self.paths.pop()?;
        self.bytes -= path.capacity();
        Some((key, path))
    }
    pub(in crate::core) fn push(&mut self, key: T, path: PathBuf, report: &mut Report) -> bool {
        if self.paths.len() >= MAX_ROWS || self.bytes + path.capacity() > PENDING_BYTES {
            report.truncated = true;
            report.skipped += 1;
            return false;
        }
        self.bytes += path.capacity();
        self.paths.push((key, path));
        true
    }
}
impl Pending<()> {
    // Fingerprints must be independent of the order returned by the filesystem.
    pub(super) fn push_sorted(&mut self, mut dir: Directory<'_>, report: &mut Report) {
        let start = self.paths.len();
        while let Some(path) = dir.next(report) {
            if !self.push((), path, report) {
                break;
            }
        }
        self.sort_from(start);
    }
}
