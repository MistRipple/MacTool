//! Local bounded snapshots. Keep only size summaries, never file contents or hashes.
use super::*;
use scan::Scope;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
};
// Multiple panel workers may finish together. Serialize the full read/modify/rename.
static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[derive(Debug)]
pub struct Snapshot {
    pub root: PathBuf,
    pub minimum: u64,
    pub ignored: Vec<PathBuf>,
}
pub(crate) fn normalized_ignored(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = paths.to_vec();
    out.sort();
    out.dedup();
    out
}
fn frame_ignored(value: &Value) -> Vec<PathBuf> {
    normalized_ignored(&serde_json::from_value::<Vec<PathBuf>>(value.clone()).unwrap_or_default())
}
fn path(s: &Scope) -> PathBuf {
    resolve_or_raw(
        &s.home,
        Path::new("Library/Application Support/Tido/usage.json"),
    )
}
fn read(s: &Scope) -> io::Result<Vec<Value>> {
    let p = path(s);
    if !p.try_exists()? {
        return Ok(Vec::new());
    }
    if !exact(&p) || p.metadata()?.len() > 16_777_216 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&fs::read(p)?)?)
}
pub fn record(s: &Scope, mode: Mode, r: &Report) -> Result<(), SnapshotNotice> {
    if r.truncated {
        return Err(SnapshotNotice::LimitReached);
    }
    if r.inventory_incomplete || r.skipped > 0 {
        return Err(SnapshotNotice::SkippedEntries);
    }
    if r.rows.len() > 10_000 {
        return Err(SnapshotNotice::TooManyRows);
    }
    write_record(s, mode, r).map_err(|_| SnapshotNotice::StoreError)
}
fn write_record(s: &Scope, mode: Mode, r: &Report) -> io::Result<()> {
    let _guard = WRITER
        .lock()
        .map_err(|_| io::Error::other("snapshot writer"))?;
    let mut frames = read(s)?;
    let root = s.root.to_string_lossy();
    let key = mode.title(Lang::En);
    let ignored = normalized_ignored(&s.ignored);
    let mut entries = BTreeMap::<String, u64>::new();
    for row in &r.rows {
        if row.kind != Kind::Original {
            *entries
                .entry(row.path.to_string_lossy().into_owned())
                .or_default() += row.bytes
        }
    }
    let mut frame = json!({"key":key,"root":root,"min":s.minimum,"time":now(),"entries":entries,"ignore":ignored});
    if let Some(i) = frames.iter().position(|x| {
        x["key"] == frame["key"]
            && x["root"] == frame["root"]
            && x["min"] == frame["min"]
            && frame_ignored(&x["ignore"]) == ignored
    }) {
        let old = frames.remove(i);
        frame["previous"] = old["entries"].clone();
        frame["since"] = old["time"].clone()
    }
    frames.insert(0, frame);
    frames.truncate(24);
    let data = loop {
        let b = serde_json::to_vec(&frames)?;
        if b.len() < 16_777_216 {
            break b;
        }
        if frames.len() <= 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        frames.pop();
    };
    let file = path(s);
    let dir = file.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    if !exact(dir) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // Stage inside a private directory on the same volume so write/sync errors
    // automatically clean up the temporary file on drop.
    let stage = mistkit::filesystem::Stage::new(dir)?;
    let tmp = stage.path().join("usage.json");
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(&data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, file)
}

pub fn clear(s: &Scope) -> io::Result<()> {
    let _guard = WRITER
        .lock()
        .map_err(|_| io::Error::other("snapshot writer"))?;
    let file = path(s);
    if !file.try_exists()? {
        return Ok(());
    }
    if !exact(&file) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    fs::remove_file(file)
}

pub fn changes(s: &Scope) -> Report {
    let mut report = Report::default();
    let Ok(frames) = read(s) else {
        report.notice = SnapshotNotice::StoreError;
        return report;
    };
    for frame in frames {
        let Some(m) = MODES.iter().find(|m| frame["key"] == m.title(Lang::En)) else {
            continue;
        };
        let Some(entries) = frame["entries"].as_object() else {
            continue;
        };
        let mut diff = BTreeMap::<&str, i64>::new();
        for (k, v) in entries {
            diff.insert(k, v.as_i64().unwrap_or(0));
        }
        let mut summary = Row::display(
            frame["root"].as_str().unwrap_or_default().into(),
            Kind::Change,
            0,
        );
        let snapshot = std::sync::Arc::new(Snapshot {
            root: summary.path.clone(),
            minimum: frame["min"].as_u64().unwrap_or(s.minimum),
            ignored: frame_ignored(&frame["ignore"]),
        });
        summary.snapshot = Some(snapshot.clone());
        summary.group = *m as usize;
        summary.modified = frame["time"].as_i64().unwrap_or_default();
        summary.bytes = entries
            .values()
            .filter_map(Value::as_u64)
            .fold(0, u64::saturating_add);
        summary.id = "summary".into();
        if let Some(previous) = frame["previous"].as_object() {
            for (k, v) in previous {
                let n = diff.entry(k).or_default();
                *n = n.saturating_sub(v.as_i64().unwrap_or(0))
            }
            summary.delta = diff.values().copied().fold(0, i64::saturating_add);
            if let Some(since) = frame["since"].as_i64().filter(|&ts| ts > 0) {
                summary.note = since.to_string();
            }
        } else {
            report.baseline = true;
            diff.clear()
        }
        let captured = summary.modified;
        report.rows.push(summary);
        let mut diff: Vec<_> = diff.into_iter().filter(|(_, d)| *d != 0).collect();
        diff.sort_by_key(|(_, d)| std::cmp::Reverse(d.unsigned_abs()));
        for (p, d) in diff.into_iter().take(100) {
            let mut row = Row::display(p.into(), Kind::Change, d.unsigned_abs());
            row.delta = d;
            row.modified = captured;
            row.group = *m as usize;
            row.snapshot = Some(snapshot.clone());
            report.rows.push(row)
        }
    }
    report
}
