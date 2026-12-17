//! Bounded process-local event history. No filenames, volume identifiers,
//! queries or error messages. Formatting and allocation happen only on export.
use super::super::{index::VolumeStore, maintenance::Flush};
use super::{Gap, Trigger};
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const CAPACITY: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scan {
    Missing,
    Reconnected,
    IdentityChanged,
    PolicyChanged,
    AccessChanged,
    InvalidCursor,
    Manual,
    Recovery(Gap),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Scan(Scan),
    Compact(Flush),
    Checkpoint(Flush),
    Queued(Gap),
    ReadFailed,
    WatchFailed,
}

#[derive(Clone, Copy)]
pub(super) struct Activity {
    at: SystemTime,
    trigger: Trigger,
    operation: Operation,
    before: Option<u32>,
    pending: usize,
    after: Option<u32>,
    elapsed: Duration,
    error: Option<std::io::ErrorKind>,
}
impl Activity {
    pub fn new(trigger: Trigger, operation: Operation, volume: Option<&VolumeStore>) -> Self {
        Self {
            at: SystemTime::now(),
            trigger,
            operation,
            before: volume.map(|v| v.revision),
            pending: volume.map_or(0, VolumeStore::pending_edits),
            after: None,
            elapsed: Duration::ZERO,
            error: None,
        }
    }
    pub fn finish(mut self, elapsed: Duration, result: Result<u32, std::io::ErrorKind>) -> Self {
        self.elapsed = elapsed;
        match result {
            Ok(revision) => self.after = Some(revision),
            Err(error) => self.error = Some(error),
        }
        self
    }

    fn json(&self) -> serde_json::Value {
        let ms = self
            .at
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let (job, reason) = match self.operation {
            Operation::Scan(Scan::Recovery(g)) => ("recover", format!("{g:?}")),
            Operation::Scan(s) => ("scan", format!("{s:?}")),
            Operation::Checkpoint(f) => ("checkpoint", format!("{f:?}")),
            Operation::Compact(f) => ("compact", format!("{f:?}")),
            Operation::Queued(g) => ("queued", format!("{g:?}")),
            Operation::ReadFailed => ("read", "Incomplete".into()),
            Operation::WatchFailed => ("watch", "Unavailable".into()),
        };
        let outcome = match (self.operation, self.error) {
            (_, Some(e)) => format!("{e:?}"),
            (Operation::Queued(_), _) => "pending".into(),
            (Operation::WatchFailed, _) => "failed".into(),
            _ => "ok".into(),
        };
        serde_json::json!({
            "unix_ms":ms,"trigger":format!("{:?}",self.trigger),"task":job,
            "reason":reason,"base":self.before,"new_base":self.after,
            "pending_edits":self.pending,"elapsed_ms":self.elapsed.as_millis(),"result":outcome
        })
    }
}

pub(super) struct ActivityLog(Mutex<VecDeque<Activity>>);
impl Default for ActivityLog {
    fn default() -> Self {
        Self(Mutex::new(VecDeque::with_capacity(CAPACITY)))
    }
}
impl ActivityLog {
    pub fn record(&self, event: Activity) {
        let mut events = self.0.lock().unwrap();
        if events.len() == CAPACITY {
            events.pop_front();
        }
        events.push_back(event);
    }
    pub fn export(&self) -> String {
        let events = self.0.lock().unwrap().clone();
        let items: Vec<_> = events.iter().map(Activity::json).collect();
        serde_json::json!({"app":"Sifto","version":env!("CARGO_PKG_VERSION"),"events":items})
            .to_string()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_is_bounded_and_excludes_raw_error_text() {
        let log = ActivityLog::default();
        for i in 0..CAPACITY + 5 {
            log.record(
                Activity::new(Trigger::Timer, Operation::Compact(Flush::Idle), None)
                    .finish(Duration::from_millis(i as u64), Ok(i as u32)),
            );
        }
        let err = std::io::Error::other("/Users/person/private-name");
        log.record(
            Activity::new(Trigger::Files, Operation::ReadFailed, None)
                .finish(Duration::ZERO, Err(err.kind())),
        );
        let text = log.export();
        assert!(!text.contains("/Users"));
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let events = json["events"].as_array().unwrap();
        assert_eq!(events.len(), CAPACITY);
        assert_eq!(events[0]["new_base"], 6);
        assert_eq!(events.last().unwrap()["result"], "Other");
    }
}
