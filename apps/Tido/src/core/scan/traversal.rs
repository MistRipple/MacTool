//! Bounded DFS directory frontier shared across all traversal modes.
use super::*;

const PENDING_BYTES: usize = 32 * 1024 * 1024;
pub(in crate::core) const MAX_DEPTH: u16 = 160;

pub(in crate::core) struct Pending<T> {
    paths: Vec<(T, PathBuf, u16)>,
    bytes: usize,
}
impl<T> Pending<T> {
    pub(in crate::core) fn new(key: T, root: &Path) -> Self {
        let root = root.to_owned();
        Self {
            bytes: root.capacity(),
            paths: vec![(key, root, 0)],
        }
    }
    pub(in crate::core) fn len(&self) -> usize {
        self.paths.len()
    }
    pub(in crate::core) fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
    pub(in crate::core) fn pop(&mut self) -> Option<(T, PathBuf, u16)> {
        let (key, path, depth) = self.paths.pop()?;
        self.bytes -= path.capacity();
        Some((key, path, depth))
    }
    pub(in crate::core) fn push(
        &mut self,
        key: T,
        path: PathBuf,
        depth: u16,
        report: &mut Report,
    ) -> bool {
        if depth >= MAX_DEPTH
            || self.paths.len() >= MAX_ROWS
            || self.bytes + path.capacity() > PENDING_BYTES
        {
            report.truncated = true;
            report.skipped += 1;
            return false;
        }
        self.bytes += path.capacity();
        self.paths.push((key, path, depth));
        true
    }
}
