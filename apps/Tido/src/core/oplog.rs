//! Bounded local operation log (`operations.json`). Never stores file contents or secrets.
use super::{Progress, i18n::Lang, local_store::Store, now};
use serde_json::{Value, json};
use std::{io, path::Path};

const STORE: Store = Store {
    relative: "Library/Application Support/Tido/operations.json",
    max_bytes: 4 * 1024 * 1024,
    max_entries: 200,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Clean,
    Uninstall,
    Slim,
    Optimize,
}

impl OpKind {
    pub fn label(self, l: Lang) -> &'static str {
        match self {
            Self::Clean => l.t("清理", "Clean"),
            Self::Uninstall => l.t("卸载", "Uninstall"),
            Self::Slim => l.t("应用瘦身", "App Slim"),
            Self::Optimize => l.t("系统优化", "Optimize"),
        }
    }

    fn as_key(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Uninstall => "uninstall",
            Self::Slim => "slim",
            Self::Optimize => "optimize",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        match s {
            "clean" => Some(Self::Clean),
            "uninstall" => Some(Self::Uninstall),
            "slim" => Some(Self::Slim),
            "optimize" => Some(Self::Optimize),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpEntry {
    pub time: u64,
    pub kind: OpKind,
    pub summary: String,
    pub items: usize,
    pub bytes: u64,
}

impl OpEntry {
    pub fn new(kind: OpKind, summary: impl Into<String>, items: usize, bytes: u64) -> Self {
        Self {
            time: now(),
            kind,
            summary: summary.into(),
            items,
            bytes,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "time": self.time,
            "kind": self.kind.as_key(),
            "summary": self.summary,
            "items": self.items,
            "bytes": self.bytes,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            time: v.get("time")?.as_u64()?,
            kind: OpKind::from_key(v.get("kind")?.as_str()?)?,
            summary: v.get("summary")?.as_str()?.to_owned(),
            items: v.get("items")?.as_u64()? as usize,
            bytes: v.get("bytes")?.as_u64()?,
        })
    }
}

fn parse(v: &Value) -> io::Result<OpEntry> {
    OpEntry::from_json(v).ok_or_else(|| io::ErrorKind::InvalidData.into())
}

pub fn read(home: &Path) -> io::Result<Vec<OpEntry>> {
    let entries = STORE.read(home)?;
    entries.iter().map(parse).collect()
}

pub fn append(home: &Path, entry: OpEntry) -> io::Result<()> {
    STORE.update(home, |entries| {
        // Preserve fields from compatible versions when rotating records.
        for previous in entries.iter() {
            parse(previous)?;
        }
        entries.insert(0, entry.to_json());
        Ok(())
    })
}

pub fn clear(home: &Path) -> io::Result<()> {
    clear_with_progress(home, &Progress::default())
}

pub(crate) fn clear_with_progress(home: &Path, progress: &Progress) -> io::Result<()> {
    STORE.clear(home, progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    #[test]
    fn invalid_or_oversize_logs_are_never_reset_on_append() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let home = tmp.path();
        let log = home.join(STORE.relative);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        let entry = OpEntry::new(OpKind::Optimize, "QuickLook", 1, 0);
        for data in [
            b"[".to_vec(),
            b"{}".to_vec(),
            serde_json::to_vec(&json!([entry.to_json(), {"kind":"future"}])).unwrap(),
            serde_json::to_vec(&vec![entry.to_json(); STORE.max_entries + 1]).unwrap(),
            format!("[]{}", " ".repeat(STORE.max_bytes)).into_bytes(),
        ] {
            fs::write(&log, &data).unwrap();
            assert!(read(home).is_err());
            assert!(append(home, entry.clone()).is_err());
            assert_eq!(fs::read(&log).unwrap(), data);
        }
        clear(home).unwrap();
        assert!(!log.exists());
    }

    #[test]
    fn concurrent_append_keeps_zero_byte_actions_and_compatible_fields() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let home = tmp.path();
        let log = home.join(STORE.relative);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        let mut old = OpEntry::new(OpKind::Clean, "old", 1, 3).to_json();
        old["extra"] = json!({"version": 2});
        fs::write(&log, json!([old]).to_string()).unwrap();
        std::thread::scope(|scope| {
            for i in 0..8 {
                scope.spawn(move || {
                    append(
                        home,
                        OpEntry::new(OpKind::Optimize, format!("task-{i}"), 1, 0),
                    )
                    .unwrap()
                });
            }
        });
        let entries = read(home).unwrap();
        assert_eq!(entries.len(), 9);
        assert!(entries[..8].iter().all(|item| item.bytes == 0));
        assert_eq!(STORE.read(home).unwrap()[8], old);
    }

    #[test]
    fn oplog_appends_newest_first_caps_entries_and_clears() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let home = tmp.path();
        assert!(read(home).unwrap().is_empty());
        for i in 0..(STORE.max_entries + 12) {
            append(
                home,
                OpEntry {
                    time: i as u64,
                    kind: if i % 2 == 0 {
                        OpKind::Clean
                    } else {
                        OpKind::Optimize
                    },
                    summary: format!("op-{i}"),
                    items: i,
                    bytes: i as u64 * 1024,
                },
            )
            .unwrap();
        }
        let entries = read(home).unwrap();
        assert_eq!(entries.len(), STORE.max_entries);
        assert_eq!(entries[0].summary, format!("op-{}", STORE.max_entries + 11));
        assert_eq!(entries[STORE.max_entries - 1].summary, "op-12");

        clear(home).unwrap();
        assert!(read(home).unwrap().is_empty());
    }
}
