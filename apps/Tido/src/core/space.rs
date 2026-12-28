//! Read-only directory index. Child ranges and file names live in two flat arenas.
//! Only the current directory is expanded into full UI rows.
use super::*;
use scan::{BulkReader, Pending, ReadStats, Scope, cloud};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::sync::{Condvar, Mutex};

const NAME_BUDGET: usize = 64 * 1024 * 1024;
const SPACE_WORKERS: usize = 2;
pub(crate) const LARGE_THRESHOLDS: [u64; 3] = [100_000_000, 500_000_000, 1_000_000_000];
const LARGE_LIMIT: usize = 500;
const DIR_FLAG: u32 = 1 << 31;
const NAME_END_MASK: u32 = !DIR_FLAG;

#[derive(Debug, Default)]
struct Node {
    bytes: u64,
    modified: i64,
    name_start: u32,
    /// Low 31 bits store `name_end` (`NAME_BUDGET = 64 MiB << 2^31`); bit 31 stores `directory`.
    name_end_and_dir: u32,
    children: std::ops::Range<u32>,
}

impl Node {
    fn new(bytes: u64, modified: i64, name: std::ops::Range<u32>, directory: bool) -> Self {
        debug_assert!(name.end <= NAME_END_MASK);
        Self {
            bytes,
            modified,
            name_start: name.start,
            name_end_and_dir: (name.end & NAME_END_MASK) | if directory { DIR_FLAG } else { 0 },
            children: 0..0,
        }
    }
    fn is_dir(&self) -> bool {
        (self.name_end_and_dir & DIR_FLAG) != 0
    }
    fn name_range(&self) -> std::ops::Range<usize> {
        self.name_start as usize..(self.name_end_and_dir & NAME_END_MASK) as usize
    }
}

/// Opaque handle returned when detaching a `space::Tree` so callers can drop it off the UI thread.
pub struct ReleasedIndex(#[allow(dead_code)] Tree);

/// Lightweight descendant preview used to render outer sunburst rings directly from `space::Tree`.
#[derive(Clone, Debug)]
pub struct SubChild {
    pub node: u32,
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub is_dir: bool,
    pub children: Vec<SubChild>,
}

#[derive(Debug, Default)]
pub(super) struct Tree {
    nodes: Vec<Node>,
    names: Vec<u8>,
    path: PathBuf,
    stack: Vec<u32>,
    root_deltas: std::collections::HashMap<PathBuf, i64>,
}

impl Tree {
    pub(super) fn retained_bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<Node>()
            + self.names.capacity()
            + self.stack.capacity() * size_of::<u32>()
            + self.path.capacity()
            + self.root_deltas.capacity() * (size_of::<PathBuf>() + size_of::<i64>())
    }
    fn name(&self, node: &Node) -> &std::ffi::OsStr {
        std::ffi::OsStr::from_bytes(&self.names[node.name_range()])
    }
    fn children(&self, id: u32) -> std::ops::Range<u32> {
        self.nodes[id as usize].children.clone()
    }
    fn rows(&self) -> Vec<Row> {
        let id = self.stack.last().copied().unwrap_or(0);
        let at_root = self.stack.is_empty();
        let mut rows: Vec<_> = self
            .children(id)
            .map(|idx| {
                let n = &self.nodes[idx as usize];
                let is_dir = n.is_dir();
                let mut row = Row::display(
                    self.path.join(self.name(n)),
                    if is_dir { Kind::Folder } else { Kind::File },
                    n.bytes,
                );
                row.modified = n.modified;
                if is_dir {
                    row.node = Some(idx)
                }
                if at_root
                    && !self.root_deltas.is_empty()
                    && let Some(&delta) = self.root_deltas.get(&row.path)
                {
                    row.delta = delta;
                }
                row
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.bytes));
        rows
    }
    fn collect_sub_children(
        &self,
        parent: u32,
        parent_path: &Path,
        depth_left: usize,
        max_per_level: usize,
    ) -> Vec<SubChild> {
        if depth_left == 0 {
            return Vec::new();
        }
        let mut kids: Vec<(u32, u64)> = self
            .children(parent)
            .filter_map(|idx| {
                let bytes = self.nodes[idx as usize].bytes;
                (bytes > 0).then_some((idx, bytes))
            })
            .collect();
        kids.sort_by_key(|&(_, bytes)| std::cmp::Reverse(bytes));
        kids.truncate(max_per_level);
        kids.into_iter()
            .map(|(idx, bytes)| {
                let n = &self.nodes[idx as usize];
                let os_name = self.name(n);
                let path = parent_path.join(os_name);
                let is_dir = n.is_dir();
                let children = if is_dir && depth_left > 1 {
                    self.collect_sub_children(idx, &path, depth_left - 1, max_per_level)
                } else {
                    Vec::new()
                };
                SubChild {
                    node: idx,
                    name: os_name.to_string_lossy().into_owned(),
                    path,
                    bytes,
                    is_dir,
                    children,
                }
            })
            .collect()
    }
    fn large_file_rows(
        &self,
        min_bytes: u64,
        prog: &Progress,
        counts: &mut [usize; LARGE_THRESHOLDS.len()],
    ) -> Vec<Row> {
        // Keep only the largest 500 leaves. This runs as part of the background
        // space scan, so changing views does no disk I/O or large tree sort.
        let mut largest: BinaryHeap<Reverse<(u64, i64, PathBuf)>> =
            BinaryHeap::with_capacity(LARGE_LIMIT);
        let mut stack = vec![(0u32, self.path.clone())];
        while let Some((dir_id, dir_path)) = stack.pop() {
            for child_id in self.children(dir_id) {
                if prog.stop() {
                    return Vec::new();
                }
                let node = &self.nodes[child_id as usize];
                if node.bytes < min_bytes {
                    continue;
                }
                let path = dir_path.join(self.name(node));
                if node.is_dir() {
                    stack.push((child_id, path));
                } else {
                    for (count, threshold) in counts.iter_mut().zip(LARGE_THRESHOLDS) {
                        *count += usize::from(node.bytes >= threshold);
                    }
                    let candidate = Reverse((node.bytes, node.modified, path));
                    if largest.len() < LARGE_LIMIT {
                        largest.push(candidate);
                    } else if largest
                        .peek()
                        .is_some_and(|smallest| candidate.0 > smallest.0)
                    {
                        largest.pop();
                        largest.push(candidate);
                    }
                }
            }
        }
        largest
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((bytes, modified, path))| {
                let mut row = Row::display(path, Kind::Large, bytes);
                row.modified = modified;
                row
            })
            .collect()
    }
}

struct RawChild {
    name_range: std::ops::Range<usize>,
    bytes: u64,
    modified: i64,
    is_dir: bool,
    hardlink: Option<(u64, u64, u64)>,
}

struct BuildShared {
    tree: Tree,
    pending: Pending<u32>,
    active_workers: usize,
    report: Report,
    hardlinks: Vec<(u32, u64, u64, u64, PathBuf)>,
}

pub(super) fn build(scope: &Scope, prog: &Progress) -> Report {
    let mut out = Report::default();
    let root = &scope.root;
    if scope.excluded(root) {
        return out;
    }
    let Ok(metadata) = root.symlink_metadata() else {
        out.skipped = 1;
        return out;
    };
    if !metadata.is_dir() || cloud(&metadata) || !exact(root) {
        out.skipped = 1;
        return out;
    }
    let root_dev = metadata.dev();
    let shared = Mutex::new(BuildShared {
        tree: Tree {
            nodes: vec![Node::default()],
            path: root.clone(),
            ..Tree::default()
        },
        pending: Pending::new(0u32, root),
        active_workers: 0,
        report: Report::default(),
        hardlinks: Vec::new(),
    });
    let wake = Condvar::new();
    prog.set_detail("遍历目录结构", "Walking directory tree");

    std::thread::scope(|pool| {
        for _ in 0..SPACE_WORKERS {
            let shared = &shared;
            let wake = &wake;
            pool.spawn(move || {
                scan::set_utility_qos();
                let mut reader = BulkReader::new();
                let mut batch_entries: Vec<RawChild> = Vec::with_capacity(256);
                let mut batch_names: Vec<u8> = Vec::with_capacity(8192);

                loop {
                    let task = {
                        let mut st = shared.lock().unwrap();
                        loop {
                            if prog.stop() || st.report.exhausted {
                                wake.notify_all();
                                return;
                            }
                            if let Some(item) = st.pending.pop() {
                                st.active_workers += 1;
                                break item;
                            }
                            if st.active_workers == 0 {
                                wake.notify_all();
                                return;
                            }
                            st = wake.wait(st).unwrap();
                        }
                    };
                    let (parent, dir, depth) = task;

                    batch_entries.clear();
                    batch_names.clear();
                    let mut stats = ReadStats::default();
                    reader.read_dir(&dir, scope, prog, &mut stats, |e, stats| {
                        if e.is_symlink() {
                            return true;
                        }
                        if e.dev != root_dev || e.is_cloud() {
                            stats.skipped += 1;
                            return true;
                        }
                        let name_start = batch_names.len();
                        batch_names.extend_from_slice(e.name);
                        let name_end = batch_names.len();
                        let (bytes, hardlink) = if e.is_file() {
                            if e.nlink > 1 {
                                (0, Some((e.dev, e.ino, e.alloc_bytes)))
                            } else {
                                (e.alloc_bytes, None)
                            }
                        } else {
                            (0, None)
                        };
                        batch_entries.push(RawChild {
                            name_range: name_start..name_end,
                            bytes,
                            modified: e.mtime.0,
                            is_dir: e.is_dir(),
                            hardlink,
                        });
                        true
                    });

                    {
                        let mut guard = shared.lock().unwrap();
                        let st = &mut *guard;
                        stats.apply(&mut st.report);
                        if !prog.stop() && !batch_entries.is_empty() {
                            let start = st.tree.nodes.len() as u32;
                            let pending_before = st.pending.len();
                            for item in &batch_entries {
                                let name_bytes = &batch_names[item.name_range.clone()];
                                let offset = st.tree.names.len();
                                if offset + name_bytes.len() > NAME_BUDGET {
                                    st.report.exhaust();
                                    break;
                                }
                                st.tree.names.extend_from_slice(name_bytes);
                                let name_end = st.tree.names.len() as u32;
                                let idx = st.tree.nodes.len() as u32;
                                st.tree.nodes.push(Node::new(
                                    item.bytes,
                                    item.modified,
                                    offset as u32..name_end,
                                    item.is_dir,
                                ));
                                if let Some((dev, ino, alloc)) = item.hardlink {
                                    st.hardlinks.push((
                                        idx,
                                        dev,
                                        ino,
                                        alloc,
                                        dir.join(OsStr::from_bytes(name_bytes)),
                                    ));
                                }
                                if item.is_dir && !st.report.exhausted {
                                    let child_path = dir.join(OsStr::from_bytes(name_bytes));
                                    st.pending.push(idx, child_path, depth + 1, &mut st.report);
                                }
                            }
                            st.tree.nodes[parent as usize].children =
                                start..st.tree.nodes.len() as u32;
                            if st.pending.len() > pending_before {
                                wake.notify_all();
                            }
                        }
                        st.active_workers -= 1;
                        if (st.pending.is_empty() && st.active_workers == 0)
                            || prog.stop()
                            || st.report.exhausted
                        {
                            wake.notify_all();
                        }
                    }
                }
            });
        }
    });

    if prog.stop() {
        return Report::default();
    }
    let BuildShared {
        mut tree,
        report,
        mut hardlinks,
        ..
    } = shared.into_inner().unwrap();
    out = report;

    // Keep cross-directory hard-link attribution deterministic across snapshots regardless
    // of worker completion order by attributing each (dev, ino) to its lexicographically first path.
    if !hardlinks.is_empty() {
        hardlinks.sort_unstable_by(|a, b| a.4.cmp(&b.4));
        let mut seen = HashSet::with_capacity(hardlinks.len());
        for (idx, dev, ino, alloc, _) in hardlinks {
            if seen.insert((dev, ino)) {
                tree.nodes[idx as usize].bytes = alloc;
            }
        }
    }

    // Parents are always pushed to `tree.nodes` before their directory enters `pending`,
    // so parent < descendant holds strictly even across parallel workers.
    prog.set_detail("汇总目录占用", "Aggregating folder sizes");
    for idx in (0..tree.nodes.len()).rev() {
        if prog.stop() {
            return Report::default();
        }
        let children = tree.nodes[idx].children.clone();
        let sum = children.map(|i| tree.nodes[i as usize].bytes).sum::<u64>();
        tree.nodes[idx].bytes += sum;
    }
    tree.nodes.shrink_to_fit();
    tree.names.shrink_to_fit();
    out.visited = prog.visited.load(Ordering::Relaxed);
    out.rows = tree.rows();
    // Keep enough candidates for the UI's selectable size thresholds. The
    // background index is the only phase allowed to touch the filesystem.
    out.space_large_rows = tree.large_file_rows(
        scope.minimum.min(LARGE_THRESHOLDS[0]),
        prog,
        &mut out.space_large_counts,
    );
    if prog.stop() {
        return Report::default();
    }
    out.space = Some(tree);
    out
}

impl Report {
    pub fn has_space_index(&self) -> bool {
        self.space.is_some()
    }
    pub fn release_space_index(&mut self) -> Option<ReleasedIndex> {
        self.space.take().map(ReleasedIndex)
    }
    pub fn space_path(&self) -> Option<&Path> {
        self.space.as_ref().map(|t| t.path.as_path())
    }
    pub fn can_go_back(&self) -> bool {
        self.space.as_ref().is_some_and(|t| !t.stack.is_empty())
    }
    pub fn enter(&mut self, index: usize) -> bool {
        let Some(t) = self.space.as_mut() else {
            return false;
        };
        let Some(row) = self.rows.get(index) else {
            return false;
        };
        let Some(id) = row.node else { return false };
        t.stack.push(id);
        t.path.clone_from(&row.path);
        self.rows = t.rows();
        true
    }
    pub fn back(&mut self) -> bool {
        let Some(t) = self.space.as_mut() else {
            return false;
        };
        if t.stack.pop().is_none() {
            return false;
        }
        t.path.pop();
        self.rows = t.rows();
        true
    }
    /// Jump directly to an ancestor depth (0 = scan root) in the loaded `space::Tree`.
    pub fn go_to_depth(&mut self, depth: usize) -> bool {
        let Some(t) = self.space.as_mut() else {
            return false;
        };
        if depth >= t.stack.len() {
            return false;
        }
        while t.stack.len() > depth {
            t.stack.pop();
            t.path.pop();
        }
        self.rows = t.rows();
        true
    }
    /// Drill straight into a chain of nested directory node IDs starting from the current folder.
    pub fn enter_chain(&mut self, chain: &[u32]) -> bool {
        let Some(t) = self.space.as_mut() else {
            return false;
        };
        if chain.is_empty() {
            return false;
        }
        let mut parent = t.stack.last().copied().unwrap_or(0);
        let mut names = Vec::with_capacity(chain.len());
        for &id in chain {
            let range = t.children(parent);
            if !range.contains(&id) {
                return false;
            }
            let node = &t.nodes[id as usize];
            if !node.is_dir() {
                return false;
            }
            names.push(t.name(node).to_os_string());
            parent = id;
        }
        for (&id, name) in chain.iter().zip(names) {
            t.stack.push(id);
            t.path.push(name);
        }
        self.rows = t.rows();
        true
    }
    /// Extract bounded descendant hierarchy for a current-directory row (for outer sunburst rings).
    pub fn sub_children(
        &self,
        row_index: usize,
        depth_limit: usize,
        max_per_level: usize,
    ) -> Vec<SubChild> {
        let Some(t) = self.space.as_ref() else {
            return Vec::new();
        };
        let Some(row) = self.rows.get(row_index) else {
            return Vec::new();
        };
        let Some(node) = row.node else {
            return Vec::new();
        };
        t.collect_sub_children(node, &row.path, depth_limit, max_per_level)
    }
    /// Restore the nearest surviving folder after refreshing the original root.
    pub fn restore_path(&mut self, path: &Path) {
        let Some(t) = self.space.as_mut() else { return };
        let Ok(rel) = path.strip_prefix(&t.path) else {
            return;
        };
        for name in rel.iter() {
            let parent = t.stack.last().copied().unwrap_or(0);
            let Some(idx) = t.children(parent).find(|&i| {
                let n = &t.nodes[i as usize];
                n.is_dir() && t.name(n) == name
            }) else {
                break;
            };
            t.stack.push(idx);
            t.path.push(name)
        }
        if !t.stack.is_empty() {
            self.rows = t.rows()
        }
    }
    /// Attach per-entry size deltas against a prior snapshot of the same Space root.
    pub fn apply_space_deltas(&mut self, previous: &std::collections::HashMap<PathBuf, u64>) {
        if previous.is_empty() {
            return;
        }
        if let Some(t) = self.space.as_mut() {
            t.root_deltas.clear();
            for row in &mut self.rows {
                if let Some(&prev) = previous.get(&row.path) {
                    let delta = (row.bytes as i64).saturating_sub(prev as i64);
                    row.delta = delta;
                    if delta != 0 {
                        t.root_deltas.insert(row.path.clone(), delta);
                    }
                }
            }
        } else {
            for row in &mut self.rows {
                if let Some(&prev) = previous.get(&row.path) {
                    row.delta = (row.bytes as i64).saturating_sub(prev as i64);
                }
            }
        }
    }
    /// The top 500 large-file candidates are prepared by the background scan.
    /// These display-only rows never become deletion plans.
    pub fn show_space_large_files(&mut self, min_bytes: u64) -> bool {
        if !self.has_space_index() {
            return false;
        }
        self.rows = self
            .space_large_rows
            .iter()
            .filter(|row| row.bytes >= min_bytes)
            .cloned()
            .collect();
        true
    }
    pub fn space_large_count(&self, minimum: u64) -> Option<usize> {
        LARGE_THRESHOLDS
            .iter()
            .position(|&v| v == minimum)
            .map(|idx| self.space_large_counts[idx])
    }
    pub fn show_space_directory(&mut self) -> bool {
        let Some(t) = self.space.as_ref() else {
            return false;
        };
        self.rows = t.rows();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_node_and_shrunk_tree_release_index_while_preserving_rows() {
        assert_eq!(size_of::<Node>(), 32);
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-space-compact-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("alpha/nested")).unwrap();
        fs::write(root.join("alpha/nested/data.bin"), vec![1u8; 8192]).unwrap();
        fs::write(root.join("root.txt"), vec![2u8; 4096]).unwrap();

        let mut scope = Scope::local(root.clone(), Mode::Space);
        scope.root = root.clone();
        let mut report = build(&scope, &Progress::default());
        assert!(report.has_space_index());
        let tree = report.space.as_ref().unwrap();
        assert_eq!(tree.nodes.capacity(), tree.nodes.len());
        assert_eq!(tree.names.capacity(), tree.names.len());
        let before = report.retained_bytes();
        let folder_idx = report
            .rows
            .iter()
            .position(|r| r.kind == Kind::Folder)
            .unwrap();
        assert!(report.enter(folder_idx));
        assert!(report.can_go_back());
        let rows_before = report.rows.len();
        let total_before = report.total();

        let detached = report.release_space_index();
        assert!(detached.is_some());
        assert!(!report.has_space_index());
        assert!(!report.can_go_back());
        assert_eq!(report.rows.len(), rows_before);
        assert_eq!(report.total(), total_before);
        assert!(report.retained_bytes() < before);
        drop(detached);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sub_children_enter_chain_and_go_to_depth_navigate_multi_level_tree() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-space-sunburst-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("alpha/beta/gamma")).unwrap();
        fs::write(root.join("alpha/beta/gamma/payload.bin"), vec![3u8; 8192]).unwrap();
        fs::write(root.join("alpha/side.txt"), vec![4u8; 4096]).unwrap();

        let mut scope = Scope::local(root.clone(), Mode::Space);
        scope.root = root.clone();
        let mut report = build(&scope, &Progress::default());
        let alpha_idx = report
            .rows
            .iter()
            .position(|r| r.name() == "alpha")
            .unwrap();
        let alpha_node = report.rows[alpha_idx].node.unwrap();
        let subs = report.sub_children(alpha_idx, 2, 10);
        assert_eq!(subs.len(), 2);
        let beta = subs.iter().find(|c| c.name == "beta").unwrap();
        assert!(beta.is_dir);
        assert_eq!(beta.children.len(), 1);
        assert_eq!(beta.children[0].name, "gamma");

        // Jump straight down two levels via `enter_chain`.
        assert!(report.enter_chain(&[alpha_node, beta.node]));
        assert_eq!(report.space_path(), Some(root.join("alpha/beta").as_path()));
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].name(), "gamma");

        // Jump straight back to root via `go_to_depth(0)`.
        assert!(report.go_to_depth(0));
        assert_eq!(report.space_path(), Some(root.as_path()));
        assert!(!report.can_go_back());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn large_file_preview_counts_all_matches_and_keeps_the_largest_read_only() {
        let mut tree = Tree::default();
        let mut root = Node::new(0, 0, 0..0, true);
        root.children = 1..504;
        tree.nodes.push(root);
        for i in 0..503 {
            let start = tree.names.len() as u32;
            tree.names.extend_from_slice(i.to_string().as_bytes());
            tree.nodes.push(Node::new(
                if i == 502 {
                    500_000_000
                } else {
                    100_000_000 + i as u64
                },
                0,
                start..tree.names.len() as u32,
                false,
            ));
        }
        let mut r = Report::default();
        r.space_large_rows = tree.large_file_rows(
            LARGE_THRESHOLDS[0],
            &Progress::default(),
            &mut r.space_large_counts,
        );
        r.space = Some(tree);
        assert!(r.show_space_large_files(LARGE_THRESHOLDS[0]));
        assert_eq!(r.space_large_count(LARGE_THRESHOLDS[0]), Some(503));
        assert_eq!(r.rows.len(), 500);
        assert_eq!(r.rows.first().unwrap().bytes, 500_000_000);
        assert_eq!(r.rows.last().unwrap().bytes, 100_000_003);
        assert!(r.rows.iter().all(|row| !row.selectable()));
        assert_eq!(r.space_large_count(LARGE_THRESHOLDS[2]), Some(0));
        assert!(r.show_space_large_files(LARGE_THRESHOLDS[2]));
        assert!(r.rows.is_empty());
        assert!(r.show_space_large_files(LARGE_THRESHOLDS[1]));
        assert_eq!(r.space_large_count(LARGE_THRESHOLDS[1]), Some(1));
        assert_eq!(r.rows.len(), 1);
        r.release_space_index();
        assert!(!r.show_space_large_files(LARGE_THRESHOLDS[0]));
        assert_eq!(r.rows.len(), 1);
    }

    #[test]
    fn space_extracts_large_files_and_applies_deltas_without_rescan() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-space-large-delta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Downloads")).unwrap();
        let big = root.join("Downloads/big.mov");
        fs::write(&big, vec![9u8; 64 * 1024]).unwrap();
        fs::write(root.join("Downloads/small.txt"), b"tiny").unwrap();

        let mut scope = Scope::local(root.clone(), Mode::Space);
        scope.root = root.clone();
        scope.minimum = 32 * 1024;
        let mut report = build(&scope, &Progress::default());
        fs::remove_file(&big).unwrap();

        let dl_path = root.join("Downloads");
        let prev_bytes = report
            .rows
            .iter()
            .find(|r| r.path == dl_path)
            .unwrap()
            .bytes;
        let mut prev = std::collections::HashMap::new();
        prev.insert(dl_path.clone(), prev_bytes.saturating_sub(8192));
        report.apply_space_deltas(&prev);
        let dl_row = report.rows.iter().find(|r| r.path == dl_path).unwrap();
        assert_eq!(dl_row.delta, 8192);

        assert!(report.show_space_large_files(scope.minimum));
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].path, big);
        assert!(!report.rows[0].selectable());
        assert!(!cleanup::eligible(
            &report.rows[0],
            &scope,
            &Progress::default()
        ));

        assert!(report.show_space_directory());
        let restored_dl = report.rows.iter().find(|r| r.path == dl_path).unwrap();
        assert_eq!(restored_dl.delta, 8192);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "Manual performance benchmark driven by TIDO_BENCH_DIR"]
    fn bench_space_and_measure_three_rounds() {
        let dir = PathBuf::from(
            std::env::var("TIDO_BENCH_DIR").expect("set TIDO_BENCH_DIR to a canonical directory"),
        );
        let dir = dir.canonicalize().unwrap();
        let mut scope = Scope::local(dir.clone(), Mode::Space);
        scope.root = dir.clone();
        for round in 1..=3 {
            let prog = Progress::default();
            let t0 = std::time::Instant::now();
            let report = build(&scope, &prog);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "round={round} space_ms={ms:.1} visited={} rows={} total={} skipped={} retained_kib={}",
                report.visited,
                report.rows.len(),
                report.total(),
                report.skipped,
                report.retained_bytes() / 1024,
            );
            drop(report);
        }
        let meta = dir.symlink_metadata().unwrap();
        for round in 1..=3 {
            let prog = Progress::default();
            let mut report = Report::default();
            let mut meter = scan::Meter::default();
            let t0 = std::time::Instant::now();
            let meas = meter
                .measure(&dir, &meta, Kind::Cache, &scope, &prog, &mut report)
                .unwrap();
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "round={round} measure_ms={ms:.1} visited={} skipped={} fp={:02x}{:02x}{:02x}{:02x}",
                prog.visited.load(Ordering::Relaxed),
                report.skipped,
                meas.fingerprint[0],
                meas.fingerprint[1],
                meas.fingerprint[2],
                meas.fingerprint[3],
            );
        }
    }
}
