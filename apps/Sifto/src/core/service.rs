//! One writer owns scanning, event replay and atomic compaction. Searches retain
//! immutable versions. Only swapping an Arc takes the publication lock.
use super::{
    changes::{DirtyDirs, Gap, Gaps, MAX_PENDING, Scope},
    config::{AppConfig, volumes_dir},
    index::{IndexEngine, Listing, VolumeStore},
    model::VolumeMeta,
    snapshot::{VolumeSnapshot, snapshot_path_for_uuid},
};
use crate::platform::{
    fsevents::{Changes, FsEventsWatcher, current_event_id},
    scanner::{
        BulkReader, permits_dir, policy_key, read_dir_fresh_children, scan_volume_to_snapshot,
    },
    volumes::{MountedVolume, discover_local_volumes, has_full_disk_access},
};
#[cfg(test)]
use std::collections::BTreeSet;
use std::collections::HashSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::{
    Arc, Condvar, Mutex, RwLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

const BATCH: usize = 128;
const MAX_DELTA: usize = 150_000;
const QUIET: Duration = Duration::from_millis(600);
const BACKGROUND_BATCH: Duration = Duration::from_secs(6);

mod activity;
mod volumes;
use activity::{Activity, ActivityLog, Operation, Scan};

/// A user rebuild is independent of settings changes and kernel events.
/// Only a deliberate rebuild can supersede a pending recovery unconditionally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Settings,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Startup,
    Manual,
    Settings,
    Mounts,
    Root,
    Timer,
    Files,
}

#[derive(Default)]
struct Pending {
    dirs: DirtyDirs,
    event: u64,
    reload: Option<AppConfig>,
    remove: HashSet<String>,
    topology: bool,
    root_changed: bool,
    manual: bool,
    gaps: Gaps,
    pressure: bool,
    deadline: Option<Instant>,
}
impl Pending {
    fn schedule(&mut self, at: Instant) -> bool {
        if self.deadline.is_some_and(|d| d <= at) {
            return false;
        }
        self.deadline = Some(at);
        true
    }
    fn push(&mut self, changes: Changes) {
        self.topology |= changes.topology;
        self.root_changed |= changes.root_changed;
        self.gaps.merge(changes.gaps);
        self.event = self.event.max(changes.max_event_id);
        if self.gaps.stream.is_none() {
            self.dirs.merge(changes.dirs);
            if self.dirs.len() > MAX_PENDING {
                self.gaps.stream = Some(Gap::QueueLimit);
            }
        }
        if self.gaps.stream.is_some() {
            self.dirs = DirtyDirs::default();
        }
    }
    fn ready(&self) -> bool {
        self.reload.is_some()
            || self.pressure
            || !self.remove.is_empty()
            || self.deadline.is_some_and(|d| Instant::now() >= d)
    }
}
#[derive(Clone, Copy)]
pub enum Notice {
    Progress,
    Structure,
    Changed,
    Finished { scanned: bool, failed: bool },
}
// Only work is taken by the writer. Visibility and undelivered updates
// survive a drain and are synchronized with publication by this same lock.
#[derive(Default)]
struct Inbox {
    subscription: u64,
    work: Pending,
    visible: bool,
    deferred: bool,
}
#[derive(Default)]
pub struct IndexService {
    current: RwLock<Arc<IndexEngine>>,
    offline: RwLock<Vec<VolumeMeta>>,
    pending: Mutex<Inbox>,
    activity: ActivityLog,
    wake: Condvar,
    stopped: AtomicBool,
    pub scanning: AtomicBool,
    pub scanned: AtomicUsize,
    pub watching: AtomicBool,
    pub access: AtomicBool,
    pub incomplete: AtomicBool,
}
impl IndexService {
    /// Render a bounded, anonymous report only after the user asks to copy it.
    pub fn diagnostics(&self) -> String {
        self.activity.export()
    }
    pub fn offline(&self) -> Vec<VolumeMeta> {
        self.offline.read().unwrap().clone()
    }
    pub fn view(&self) -> Arc<IndexEngine> {
        Arc::clone(&self.current.read().unwrap())
    }
    fn publish(&self, index: &Arc<IndexEngine>) {
        let version = Arc::clone(index);
        let previous = std::mem::replace(&mut *self.current.write().unwrap(), version);
        drop(previous);
    }
    pub fn start(
        self: &Arc<Self>,
        cfg: AppConfig,
        notify: impl Fn(Notice) + Send + Sync + 'static,
    ) {
        let svc = self.clone();
        std::thread::Builder::new()
            .name("sifto-index".into())
            .spawn(move || {
                let mut worker = Writer::new(&svc, cfg, volumes_dir(), &notify);
                objc2::rc::autoreleasepool(|_| worker.reload(Trigger::Startup));
                while let Some(work) = svc.wait(worker.next_deadline()) {
                    objc2::rc::autoreleasepool(|_| worker.process(work));
                }
            })
            .expect("index coordinator");
    }
    fn wait(&self, maintenance: Option<Instant>) -> Option<Pending> {
        let mut g = self.pending.lock().unwrap();
        loop {
            if self.stopped.load(Ordering::Acquire) {
                return None;
            }
            if g.work.ready() {
                return Some(std::mem::take(&mut g.work));
            }
            let deadline = g.work.deadline.into_iter().chain(maintenance).min();
            if let Some(at) = deadline {
                let Some(time) = at.checked_duration_since(Instant::now()) else {
                    return Some(Pending::default());
                };
                g = self.wake.wait_timeout(g, time).unwrap().0;
            } else {
                g = self.wake.wait(g).unwrap();
            }
        }
    }
    pub fn stop(&self) {
        let _guard = self.pending.lock().unwrap();
        self.stopped.store(true, Ordering::Release);
        self.wake.notify_one();
    }
    pub fn request(&self, cfg: AppConfig, request: Request) {
        let mut p = self.pending.lock().unwrap();
        p.work.reload = Some(cfg);
        p.work.manual |= request == Request::Manual;
        self.wake.notify_one();
    }
    pub fn release_pages(&self) {
        self.pending.lock().unwrap().work.pressure = true;
        self.wake.notify_one();
    }
    pub fn forget(&self, uuid: String) {
        self.pending.lock().unwrap().work.remove.insert(uuid);
        self.wake.notify_one();
    }
    // The first event sets a fixed upper bound. A steady stream of writes
    // must neither wake the writer for every batch nor starve refresh.
    fn enqueue(&self, changes: Changes, subscription: Option<u64>) {
        let mut inbox = self.pending.lock().unwrap();
        if subscription.is_some_and(|id| id != inbox.subscription) {
            return;
        }
        let delay = if subscription.is_none()
            || !changes.gaps.is_empty()
            || changes.topology
            || changes.root_changed
        {
            Duration::ZERO
        } else if inbox.visible {
            QUIET
        } else {
            BACKGROUND_BATCH
        };
        inbox.work.push(changes);
        if inbox.work.schedule(Instant::now() + delay) {
            self.wake.notify_one();
        }
    }
    fn queue_recovery(&self, volume: &mut VolumeStore, now: Instant, reason: Gap) {
        if volume.maintenance.schedule(now, reason) {
            self.activity.record(Activity::new(
                Trigger::Files,
                Operation::Queued(reason),
                Some(volume),
            ));
        }
    }

    pub fn changed(&self, changes: Changes) {
        self.enqueue(changes, None);
    }

    pub fn set_visible(&self, visible: bool) -> bool {
        let mut inbox = self.pending.lock().unwrap();
        if visible
            && !inbox.visible
            && inbox.work.deadline.is_some()
            && inbox.work.schedule(Instant::now())
        {
            self.wake.notify_one();
        }
        inbox.visible = visible;
        visible && std::mem::take(&mut inbox.deferred)
    }

    fn wants_update(&self) -> bool {
        let mut inbox = self.pending.lock().unwrap();
        inbox.deferred = !inbox.visible;
        inbox.visible
    }
}

struct Writer<'a> {
    index: Arc<IndexEngine>,
    cfg: AppConfig,
    excluded: Vec<PathBuf>,
    dir: PathBuf,
    watcher: Option<FsEventsWatcher>,
    service: &'a Arc<IndexService>,
    notify: &'a (dyn Fn(Notice) + Send + Sync),
    scan_failed: bool,
}

impl<'a> Writer<'a> {
    fn new(
        service: &'a Arc<IndexService>,
        cfg: AppConfig,
        dir: PathBuf,
        notify: &'a (dyn Fn(Notice) + Send + Sync),
    ) -> Self {
        Self {
            index: Arc::default(),
            excluded: cfg.effective_exclusions(),
            cfg,
            dir,
            watcher: None,
            service,
            notify,
            scan_failed: false,
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.index
            .volumes
            .iter()
            .filter(|v| v.meta.online)
            .filter_map(|v| v.maintenance.deadline())
            .min()
    }

    fn process(&mut self, work: Pending) {
        self.schedule_recovery(&work.gaps);
        let now = Instant::now();
        let trigger = if let Some(cfg) = work.reload {
            self.excluded = cfg.effective_exclusions();
            self.cfg = cfg;
            Some(if work.manual {
                Trigger::Manual
            } else {
                Trigger::Settings
            })
        } else if work.root_changed {
            Some(Trigger::Root)
        } else if work.topology {
            Some(Trigger::Mounts)
        } else if self.recovery_due(now) {
            Some(Trigger::Timer)
        } else {
            None
        };
        if let Some(trigger) = trigger {
            self.reload(trigger);
        }
        let mut changed = false;
        let mut structure = false;
        for id in work.remove {
            let eligible = self
                .service
                .offline
                .read()
                .unwrap()
                .iter()
                .any(|m| m.uuid == id);
            if !eligible || discover_local_volumes().iter().any(|v| v.uuid == id) {
                self.failed();
                continue;
            }
            let path = snapshot_path_for_uuid(&self.dir, &id);
            // Only touch the exact verified local snapshot requested in Settings.
            if !path.symlink_metadata().is_ok_and(|m| m.is_file())
                || !VolumeSnapshot::open_mmap(&path)
                    .is_ok_and(|s| s.meta.uuid == id && s.meta.removable)
            {
                self.failed();
                continue;
            }
            let result = if self.index.volumes.iter().any(|v| v.meta.uuid == id) {
                Arc::make_mut(&mut self.index).remove_volume_snapshot(&id, &self.dir)
            } else {
                IndexEngine::remove_saved_snapshot(&id, &self.dir).map(|_| true)
            };
            if result.is_ok_and(|removed| removed) {
                self.service
                    .offline
                    .write()
                    .unwrap()
                    .retain(|m| m.uuid != id);
                structure = true;
                changed = true;
            } else {
                self.failed();
            }
        }

        if !work.dirs.is_empty() {
            changed |= self.apply_changes(&work.dirs, work.event);
        }
        changed |= self.persist_due(Instant::now());
        if work.pressure {
            Arc::make_mut(&mut self.index).release_caches();
        }
        if changed || work.pressure {
            self.service.publish(&self.index);
        }
        if changed {
            if structure {
                (self.notify)(Notice::Structure);
            } else if self.service.wants_update() {
                (self.notify)(Notice::Changed);
            }
        }
        if work.pressure {
            crate::platform::pinyin::release_cache();
            self.index.advise_dontneed_all();
            mistkit::memory::release_unused_pages();
        }
    }

    fn recovery_due(&self, now: Instant) -> bool {
        self.index
            .volumes
            .iter()
            .any(|v| v.meta.online && v.maintenance.recovery_due(now).is_some())
    }

    fn schedule_recovery(&mut self, gaps: &Gaps) {
        if gaps.is_empty() {
            return;
        }
        // A stream-wide gap covers precisely the mounted bases at the time of
        // loss. Later attachments receive a new baseline and no inherited work.
        let now = Instant::now();
        for v in &mut Arc::make_mut(&mut self.index).volumes {
            if v.meta.online
                && let Some(reason) = gaps.for_mount(&v.meta.mount_point)
            {
                self.service.queue_recovery(v, now, reason);
            }
        }
        self.sync_status();
    }

    fn incomplete(&self) -> bool {
        self.scan_failed
            || self.watcher.is_none()
            || self
                .index
                .volumes
                .iter()
                .any(|v| v.meta.online && (v.maintenance.gap() || v.maintenance.write_failed()))
    }

    fn sync_status(&self) {
        let flag = self.incomplete();
        if self.service.incomplete.swap(flag, Ordering::AcqRel) != flag {
            (self.notify)(Notice::Structure);
        }
    }

    fn apply_changes(&mut self, dirs: &DirtyDirs, event: u64) -> bool {
        // Stage one version per batch. Only failed volumes need to restore
        // their prior state. No second copy of the active directory caches
        // is made on the normal path.
        let prior = Arc::clone(&self.index);
        let index = Arc::make_mut(&mut self.index);
        let mut changed = false;
        let mut read_failed = false;
        for (v, before) in index.volumes.iter_mut().zip(&prior.volumes) {
            if !v.meta.online {
                continue;
            }
            let start = Instant::now();
            match refresh_volume(
                v,
                &self.excluded,
                self.cfg.pinyin_enabled,
                dirs,
                event,
                &self.service.stopped,
            ) {
                Ok(updated) => changed |= updated,
                Err(e) => {
                    *v = before.clone();
                    match e.kind() {
                        io::ErrorKind::Interrupted => break,
                        io::ErrorKind::FileTooLarge => {
                            self.service
                                .queue_recovery(v, Instant::now(), Gap::BatchLimit)
                        }
                        kind if !v.maintenance.read_failed => {
                            v.maintenance.read_failed = true;
                            read_failed = true;
                            self.service.activity.record(
                                Activity::new(Trigger::Files, Operation::ReadFailed, Some(v))
                                    .finish(start.elapsed(), Err(kind)),
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
        if changed {
            index.bump_generation();
        }
        if read_failed {
            self.failed();
        }
        self.sync_status();
        changed
    }

    fn persist_due(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for i in 0..self.index.volumes.len() {
            let v = &self.index.volumes[i];
            if !v.meta.online || self.service.stopped.load(Ordering::Acquire) {
                continue;
            }
            let Some(reason) = v.maintenance.flush_due(now, v.pending_edits()) else {
                continue;
            };
            let compact =
                v.pending_edits() >= super::maintenance::MAX_EDITS || !v.checkpoint_fits();
            let operation = if compact {
                Operation::Compact(reason)
            } else {
                Operation::Checkpoint(reason)
            };
            let event = Activity::new(Trigger::Timer, operation, Some(v));
            let start = Instant::now();
            let index = Arc::make_mut(&mut self.index);
            let saved = if compact {
                index.compact_volume(i, &self.dir)
            } else {
                index.checkpoint_volume(i, &self.dir)
            };
            let result = match saved {
                Ok(revision) => {
                    changed = true;
                    Ok(revision)
                }
                Err(err) => {
                    index.volumes[i]
                        .maintenance
                        .retry_write(now.max(Instant::now()));
                    self.failed();
                    Err(err.kind())
                }
            };
            self.service
                .activity
                .record(event.finish(start.elapsed(), result));
        }
        if changed {
            self.sync_status();
        }
        changed
    }
    fn failed(&self) {
        if self.service.incomplete.swap(true, Ordering::AcqRel) {
            return;
        }
        (self.notify)(Notice::Finished {
            scanned: false,
            failed: true,
        });
    }
}
#[cfg(test)]
fn replay_from(index: &IndexEngine) -> Option<u64> {
    index
        .volumes
        .iter()
        .filter(|v| v.meta.online)
        .map(|v| v.meta.last_event_id)
        .min()
}
fn refresh_volume(
    vol: &mut VolumeStore,
    excluded: &[PathBuf],
    pinyin: bool,
    dirs: &DirtyDirs,
    event: u64,
    cancel: &AtomicBool,
) -> io::Result<bool> {
    let mut pending: std::collections::BTreeMap<_, _> = dirs
        .by_dir
        .iter()
        .filter(|(path, _)| permits_dir(path, &vol.meta.mount_point, excluded))
        .map(|(path, scope)| (path.clone(), scope.clone()))
        .collect();
    if pending.is_empty() {
        return Ok(false);
    }
    let mut reader = BulkReader::new();
    let mut changed = false;
    let mount = vol.meta.mount_point.clone();
    let devices = vol.base.as_ref().unwrap().devices;
    let mut completed = HashSet::new();
    while !pending.is_empty() {
        let mut updates = Vec::new();
        let mut entries = 0;
        while updates.len() < BATCH
            && entries < 25_000
            && let Some((path, scope)) = pending.pop_first()
        {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if !completed.insert(path.clone()) {
                continue;
            }
            let fresh = match read_dir_fresh_children(
                &mut reader,
                &path,
                &mount,
                devices,
                excluded,
                &scope,
            ) {
                Ok(children) => {
                    entries += children.len();
                    if scope == Scope::Subtree {
                        for child in &children {
                            if !child.is_dir || child.is_symlink || child.is_dataless {
                                continue;
                            }
                            let next = path.join(&child.name);
                            if permits_dir(&next, &mount, excluded) && !completed.contains(&next) {
                                pending.insert(next, Scope::Subtree);
                                if pending.len() + completed.len() > MAX_PENDING {
                                    return Err(io::ErrorKind::FileTooLarge.into());
                                }
                            }
                        }
                    }
                    let mut scope = scope;
                    if let Scope::Names(ref mut names) = scope {
                        names.extend(children.iter().map(|ch| {
                            crate::platform::pinyin::normalize_nfc(&ch.name).into_owned()
                        }));
                    }
                    Some(Listing { scope, children })
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound && path != mount => None,
                Err(_)
                    if path != mount
                        && std::fs::symlink_metadata(&path).is_ok_and(|m| {
                            !m.is_dir()
                                || std::os::macos::fs::MetadataExt::st_flags(&m)
                                    & super::super::platform::scanner::SF_DATALESS
                                    != 0
                        }) =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            updates.push((path, fresh));
        }
        changed |= vol.apply_dir_refresh_batch(&updates, 0, pinyin);
        for path in vol.discovered.drain(..) {
            if permits_dir(&path, &mount, excluded) {
                completed.remove(&path);
                pending.entry(path).or_insert(Scope::All);
            }
        }
        if vol.pending_edits() >= MAX_DELTA || pending.len() > MAX_PENDING {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "rebuild large index change",
            ));
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if !vol.maintenance.gap() {
        vol.meta.last_event_id = vol.meta.last_event_id.max(event);
    }
    Ok(changed)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod resource_profile;
