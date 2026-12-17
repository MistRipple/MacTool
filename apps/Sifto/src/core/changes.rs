//! A directory is either being enumerated or has a precise set of changed
//! names. A full listing subsumes all names, regardless of delivery order.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::platform::pinyin::normalize_nfc;
pub(crate) const MAX_PENDING: usize = 8192;
const NAMES_PER_DIRECTORY: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    Stream,
    UserDropped,
    KernelDropped,
    IdsWrapped,
    Root,
    QueueLimit,
    BatchLimit,
    InvalidCheckpoint,
}

/// A stream loss invalidates all its roots. A coalesced notification for a
/// monitored mount affects that root only and must not mask later file events.
#[derive(Default, Debug)]
pub struct Gaps {
    pub(crate) stream: Option<Gap>,
    pub(crate) roots: BTreeSet<PathBuf>,
}
impl Gaps {
    pub fn is_empty(&self) -> bool {
        self.stream.is_none() && self.roots.is_empty()
    }
    pub(crate) fn for_mount(&self, path: &Path) -> Option<Gap> {
        self.stream
            .or_else(|| self.roots.contains(path).then_some(Gap::Root))
    }
    pub(crate) fn merge(&mut self, other: Self) {
        self.stream = self.stream.or(other.stream);
        if self.stream.is_some() {
            self.roots.clear();
        } else {
            self.roots.extend(other.roots);
        }
    }
}

#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub enum Scope {
    #[default]
    All,
    Subtree,
    Names(BTreeSet<String>),
}
impl Scope {
    pub(crate) fn includes(&self, name: &str) -> bool {
        match self {
            Self::All | Self::Subtree => true,
            Self::Names(names) => names.contains(name),
        }
    }
}
#[derive(Debug, Default)]
pub struct DirtyDirs {
    pub(crate) by_dir: BTreeMap<PathBuf, Scope>,
    names: usize,
}
impl DirtyDirs {
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.by_dir.keys()
    }
    pub fn len(&self) -> usize {
        self.by_dir.len()
    }
    pub fn is_empty(&self) -> bool {
        self.by_dir.is_empty()
    }
    pub(crate) fn mark(&mut self, dir: &Path, name: Option<&str>) {
        let entry = self
            .by_dir
            .entry(dir.to_owned())
            .or_insert_with(|| Scope::Names(BTreeSet::new()));
        let Scope::Names(names) = entry else { return };
        if let Some(name) = name {
            let name = normalize_nfc(name);
            if names.contains(name.as_ref()) {
                return;
            }
            if names.len() < NAMES_PER_DIRECTORY && self.names < MAX_PENDING {
                names.insert(name.into_owned());
                self.names += 1;
                return;
            }
        }
        self.names -= names.len();
        *entry = Scope::All;
    }
    pub(crate) fn subtree(&mut self, path: &Path) {
        if let Some(Scope::Names(names)) = self.by_dir.insert(path.to_owned(), Scope::Subtree) {
            self.names -= names.len();
        }
    }
    pub(crate) fn merge(&mut self, other: Self) {
        for (dir, scope) in other.by_dir {
            match scope {
                Scope::All => self.mark(&dir, None),
                Scope::Subtree => self.subtree(&dir),
                Scope::Names(names) => {
                    for name in names {
                        self.mark(&dir, Some(&name));
                    }
                }
            }
            if self.len() > MAX_PENDING {
                break;
            }
        }
    }
}
impl FromIterator<PathBuf> for DirtyDirs {
    fn from_iter<T: IntoIterator<Item = PathBuf>>(iter: T) -> Self {
        Self {
            by_dir: iter.into_iter().map(|d| (d, Scope::All)).collect(),
            names: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalescing_is_bounded_and_full_listings_dominate() {
        let dir = Path::new("/docs");
        let mut d = DirtyDirs::default();
        for i in 0..NAMES_PER_DIRECTORY {
            d.mark(dir, Some(&i.to_string()));
        }
        assert_eq!(d.names, NAMES_PER_DIRECTORY);
        d.mark(dir, Some("another"));
        d.mark(dir, Some("later"));
        assert_eq!(d.names, 0);
        assert_eq!(d.by_dir[dir], Scope::All);
        let mut other = DirtyDirs::default();
        other.mark(dir, Some("earlier"));
        other.merge(d);
        assert_eq!(other.by_dir[dir], Scope::All);
        assert_eq!(other.names, 0);
    }
}
