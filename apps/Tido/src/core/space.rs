//! Read-only directory index. Child ranges and file names live in two flat arenas.
//! Only the current directory is expanded into full UI rows.
use super::*;
use scan::{Directory, Meter, Pending, Scope, cloud};
use std::os::unix::ffi::OsStrExt;

const NAME_BUDGET: usize = 64 * 1024 * 1024;
#[derive(Debug, Default)]
struct Node {
    bytes: u64,
    modified: i64,
    name: std::ops::Range<u32>,
    children: std::ops::Range<u32>,
    directory: bool,
}

#[derive(Debug, Default)]
pub(super) struct Tree {
    nodes: Vec<Node>,
    names: Vec<u8>,
    path: PathBuf,
    stack: Vec<u32>,
}

impl Tree {
    pub(super) fn retained_bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<Node>()
            + self.names.capacity()
            + self.stack.capacity() * size_of::<u32>()
            + self.path.capacity()
    }
    fn name(&self, node: &Node) -> &std::ffi::OsStr {
        std::ffi::OsStr::from_bytes(&self.names[node.name.start as usize..node.name.end as usize])
    }
    fn children(&self, id: u32) -> std::ops::Range<u32> {
        self.nodes[id as usize].children.clone()
    }
    fn rows(&self) -> Vec<Row> {
        let id = self.stack.last().copied().unwrap_or(0);
        let mut rows: Vec<_> = self
            .children(id)
            .map(|idx| {
                let n = &self.nodes[idx as usize];
                let mut row = Row::display(
                    self.path.join(self.name(n)),
                    if n.directory {
                        Kind::Folder
                    } else {
                        Kind::File
                    },
                    n.bytes,
                );
                row.modified = n.modified;
                if n.directory {
                    row.node = Some(idx)
                }
                row
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.bytes));
        rows
    }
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
    let mut meter = Meter::default();
    let mut tree = Tree {
        nodes: vec![Node::default()],
        path: root.clone(),
        ..Tree::default()
    };
    let mut pending = Pending::new(0u32, root);
    while let Some((parent, dir)) = pending.pop() {
        if prog.stop() || out.exhausted {
            break;
        }
        let Some(mut entries) = Directory::open(&dir, scope, prog, &mut out) else {
            continue;
        };
        let start = tree.nodes.len() as u32;
        let pending_start = pending.len();
        while let Some(path) = entries.next(&mut out) {
            let Ok(m) = path.symlink_metadata() else {
                out.skipped += 1;
                continue;
            };
            if m.is_symlink() {
                continue;
            }
            if m.dev() != metadata.dev() || cloud(&m) {
                out.skipped += 1;
                continue;
            }
            let Some(name) = path.file_name() else {
                continue;
            };
            let offset = tree.names.len();
            if offset + name.len() > NAME_BUDGET {
                out.exhaust();
                break;
            }
            tree.names.extend_from_slice(name.as_bytes());
            let idx = tree.nodes.len() as u32;
            tree.nodes.push(Node {
                bytes: meter.bytes(&m),
                modified: m.mtime(),
                name: offset as u32..tree.names.len() as u32,
                directory: m.is_dir(),
                ..Node::default()
            });
            if m.is_dir() {
                pending.push(idx, path, &mut out);
            }
        }
        // Keep cross-directory hard-link attribution stable across snapshots.
        pending.sort_from(pending_start);
        tree.nodes[parent as usize].children = start..tree.nodes.len() as u32;
    }
    // Parents precede descendants. Sum the children once, without revisiting the disk.
    for idx in (0..tree.nodes.len()).rev() {
        if prog.stop() {
            return Report::default();
        }
        let children = tree.nodes[idx].children.clone();
        let sum = children.map(|i| tree.nodes[i as usize].bytes).sum::<u64>();
        tree.nodes[idx].bytes += sum;
    }
    out.visited = prog.visited.load(Ordering::Relaxed);
    out.rows = tree.rows();
    out.space = Some(tree);
    out
}

impl Report {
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
                n.directory && t.name(n) == name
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
}
