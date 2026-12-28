//! Local bounded snapshots. Keep only size summaries, never file contents or hashes.
use super::*;
use scan::Scope;
use serde_json::{Value, json};
use std::{collections::BTreeMap, io};

const STORE: local_store::Store = local_store::Store {
    relative: "Library/Application Support/Tido/usage.json",
    max_bytes: 16 * 1024 * 1024,
    max_entries: 24,
};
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
fn valid_frame(frame: &Value) -> bool {
    let sizes = |v: &Value| {
        v.as_object().is_some_and(|entries| {
            entries.len() <= 10_000
                && entries
                    .iter()
                    .all(|(path, n)| Path::new(path).is_absolute() && n.as_u64().is_some())
        })
    };
    frame["key"].is_string()
        && frame["root"]
            .as_str()
            .is_some_and(|p| Path::new(p).is_absolute())
        && frame["time"].is_u64()
        && frame.get("min").is_none_or(Value::is_u64)
        && frame
            .get("ignore")
            .is_none_or(|v| v.as_array().is_some_and(|a| a.iter().all(Value::is_string)))
        && sizes(&frame["entries"])
        && frame.get("previous").is_none_or(sizes)
        && frame.get("since").is_none_or(Value::is_u64)
}
fn read(s: &Scope) -> io::Result<Vec<Value>> {
    let frames = STORE.read(&s.home)?;
    if !frames.iter().all(valid_frame) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(frames)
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
    let root = s.root.to_string_lossy();
    let key = mode.title(Lang::En);
    let ignored = normalized_ignored(&s.ignored);
    let mut entries = BTreeMap::<String, u64>::new();
    for row in &r.rows {
        if row.kind != Kind::Original {
            let total = entries
                .entry(row.path.to_string_lossy().into_owned())
                .or_default();
            *total = total.saturating_add(row.bytes);
        }
    }
    let mut frame = json!({"key":key,"root":root,"min":s.minimum,"time":now(),"entries":entries,"ignore":ignored});
    STORE.update(&s.home, |frames| {
        if !frames.iter().all(valid_frame) {
            return Err(io::ErrorKind::InvalidData.into());
        }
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
        if !valid_frame(&frame) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        frames.insert(0, frame);
        Ok(())
    })
}

pub fn clear(s: &Scope) -> io::Result<()> {
    clear_with_progress(s, &Progress::default())
}

pub(crate) fn clear_with_progress(s: &Scope, progress: &Progress) -> io::Result<()> {
    STORE.clear(&s.home, progress)
}

/// Load path -> bytes from the latest matching local snapshot for `(mode, root)`.
/// When `use_previous` is true, reads the `"previous"` field of the newest matching frame
/// (the prior scan right after `record()` rotated it).
pub fn snapshot_entries(
    s: &Scope,
    mode: Mode,
    use_previous: bool,
) -> std::collections::HashMap<PathBuf, u64> {
    let mut map = std::collections::HashMap::new();
    let Ok(frames) = read(s) else {
        return map;
    };
    let root = s.root.to_string_lossy();
    let key = mode.title(Lang::En);
    let ignored = normalized_ignored(&s.ignored);
    let Some(frame) = frames.into_iter().find(|x| {
        x["key"] == key
            && x["root"] == root.as_ref()
            && x["min"] == s.minimum
            && frame_ignored(&x["ignore"]) == ignored
    }) else {
        return map;
    };
    let field = if use_previous { "previous" } else { "entries" };
    if let Some(entries) = frame[field].as_object() {
        for (k, v) in entries {
            if let Some(bytes) = v.as_u64() {
                map.insert(PathBuf::from(k), bytes);
            }
        }
    }
    map
}

fn signed_delta(n: i128) -> i64 {
    n.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

pub fn changes(s: &Scope) -> Report {
    // A failed snapshot load must not hide an independent activity history.
    let mut report = Report {
        activity: oplog::read(&s.home).ok(),
        ..Report::default()
    };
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
        let mut diff = BTreeMap::<&str, i128>::new();
        for (k, v) in entries {
            diff.insert(k, i128::from(v.as_u64().unwrap_or_default()));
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
                *n = n.saturating_sub(i128::from(v.as_u64().unwrap_or_default()))
            }
            summary.delta = signed_delta(diff.values().sum());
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
            let mut row = Row::display(p.into(), Kind::Change, d.unsigned_abs() as u64);
            row.delta = signed_delta(d);
            row.modified = captured;
            row.group = *m as usize;
            row.snapshot = Some(snapshot.clone());
            report.rows.push(row)
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use mistkit::filesystem::Stage;
    use oplog::{OpEntry, OpKind};

    #[test]
    fn history_files_fail_and_clear_independently() {
        let tmp = Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let home = tmp.path();
        let s = Scope::local(home.to_owned(), Mode::Space);
        let op = OpEntry::new(OpKind::Optimize, "QuickLook", 1, 0);
        oplog::append(home, op.clone()).unwrap();
        let usage = home.join(STORE.relative);
        let activity = usage.with_file_name("operations.json");
        let report = changes(&s);
        assert!(report.rows.is_empty());
        assert_eq!(report.notice, SnapshotNotice::None);
        assert_eq!(report.activity.unwrap(), std::slice::from_ref(&op));
        for broken in [
            "[",
            "[{}]",
            r#"[{"key":"Disk Usage","root":"/","time":0,"entries":{"bad":23}}]"#,
        ] {
            fs::write(&usage, broken).unwrap();
            let report = changes(&s);
            assert_eq!(report.notice, SnapshotNotice::StoreError);
            assert_eq!(report.activity.unwrap(), std::slice::from_ref(&op));
            assert_eq!(
                record(&s, Mode::Space, &Report::default()),
                Err(SnapshotNotice::StoreError)
            );
            assert_eq!(fs::read_to_string(&usage).unwrap(), broken);
        }
        clear(&s).unwrap();
        assert_eq!(oplog::read(home).unwrap(), [op]);
        record(&s, Mode::Space, &Report::default()).unwrap();
        fs::write(&activity, b"[").unwrap();
        let report = changes(&s);
        assert_eq!(report.rows.len(), 1);
        assert!(report.activity.is_none());
        oplog::clear(home).unwrap();
        let report = changes(&s);
        assert_eq!(report.rows.len(), 1);
        assert!(report.activity.unwrap().is_empty());
    }

    #[test]
    fn snapshots_bound_sums_and_signed_differences() {
        let tmp = Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let s = Scope::local(tmp.path().to_owned(), Mode::Space);
        let big = Report {
            rows: vec![
                Row::display(s.root.join("a"), Kind::File, u64::MAX),
                Row::display(s.root.join("a"), Kind::File, 1),
                Row::display(s.root.join("b"), Kind::File, u64::MAX),
            ],
            ..Default::default()
        };
        let empty = Report::default();
        record(&s, Mode::Space, &empty).unwrap();
        record(&s, Mode::Space, &big).unwrap();
        let grown = changes(&s);
        assert_eq!(grown.total(), u64::MAX);
        assert_eq!(grown.rows[0].bytes, u64::MAX);
        assert_eq!(grown.rows[0].delta, i64::MAX);
        record(&s, Mode::Space, &empty).unwrap();
        let shrunk = changes(&s);
        assert_eq!(shrunk.rows[0].delta, i64::MIN);
        assert_eq!(shrunk.rows[1].bytes, u64::MAX);
    }
}
