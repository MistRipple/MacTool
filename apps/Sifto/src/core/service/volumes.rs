//! Volume discovery and scan decisions. A stream attachment never implies a
//! rebuild. A gap is serviced only when the affected base's deadline is due.
use super::*;

fn plan_scan(
    vol: Option<&VolumeStore>,
    mount: &MountedVolume,
    trigger: Trigger,
    policy: u64,
    access: bool,
    current: u64,
    now: Instant,
) -> Option<Scan> {
    if trigger == Trigger::Manual {
        return Some(Scan::Manual);
    }
    let Some(v) = vol else {
        return Some(Scan::Missing);
    };
    let Some(base) = v.base.as_ref() else {
        return Some(Scan::Missing);
    };
    if !same_mount(mount, v) {
        return Some(Scan::IdentityChanged);
    }
    if !v.meta.online {
        return Some(Scan::Reconnected);
    }
    if base.policy != policy {
        return Some(Scan::PolicyChanged);
    }
    if (!access && base.scanned_with_full_access) || access_expanded(v, access) {
        return Some(Scan::AccessChanged);
    }
    if v.meta.last_event_id == 0 || v.meta.last_event_id > current {
        return Some(Scan::InvalidCursor);
    }
    v.maintenance.recovery_due(now).map(Scan::Recovery)
}

impl Writer<'_> {
    pub(super) fn reload(&mut self, trigger: Trigger) {
        let all = discover_local_volumes();
        self.reconcile(trigger, &all, has_full_disk_access, Instant::now());
    }

    pub(super) fn reconcile(
        &mut self,
        trigger: Trigger,
        all: &[MountedVolume],
        check_access: impl FnOnce() -> bool,
        now: Instant,
    ) {
        let svc = self.service;
        let mounted = all
            .iter()
            .filter(|m| !m.removable || self.cfg.index_removable)
            .cloned()
            .collect::<Vec<_>>();
        if trigger == Trigger::Mounts
            && self.watcher.is_some()
            && !self.recovery_due(now)
            && same_topology(&mounted, &self.index)
        {
            return;
        }
        let access = check_access();
        let mut roots: Vec<_> = mounted.iter().map(|v| v.mount_point.clone()).collect();
        if roots.is_empty() {
            roots.push("/".into());
        }
        let replace_watch = self
            .watcher
            .as_ref()
            .is_none_or(|watcher| !watcher.monitors(&roots, &self.excluded));
        // A recovery uses the live stream already collecting changes. Reopening
        // it after every scan forces historical replay and can overflow again.
        let (subscription, gaps) = {
            let mut inbox = svc.pending.lock().unwrap();
            if replace_watch {
                inbox.subscription = inbox.subscription.wrapping_add(1);
            }
            (inbox.subscription, std::mem::take(&mut inbox.work.gaps))
        };
        self.schedule_recovery(&gaps);
        if replace_watch {
            self.watcher.take();
        }
        let excluded = &self.excluded;
        let policy = policy_key(excluded, self.cfg.pinyin_enabled);
        let connected: HashSet<_> = all.iter().map(|v| v.uuid.clone()).collect();
        let current = current_event_id();
        let index = Arc::make_mut(&mut self.index);
        // Import persisted data once at startup. A settings change may make an
        // offline snapshot visible. An ordinary mount never rereads active bases.
        if matches!(trigger, Trigger::Startup | Trigger::Settings) {
            let online = if trigger == Trigger::Startup {
                connected.clone()
            } else {
                HashSet::new()
            };
            index.load_saved_snapshots(&self.dir, &online);
        }
        {
            let mut offline = svc.offline.write().unwrap();
            offline.retain(|v| !connected.contains(&v.uuid));
            for v in &index.volumes {
                if v.meta.removable
                    && !connected.contains(&v.meta.uuid)
                    && !offline.iter().any(|o| o.uuid == v.meta.uuid)
                {
                    let mut meta = v.meta.clone();
                    meta.online = false;
                    offline.push(meta);
                }
            }
        }
        let mut scans = Vec::new();
        for m in &mounted {
            let vol = index.volumes.iter().find(|v| v.meta.uuid == m.uuid);
            if let Some(reason) = plan_scan(vol, m, trigger, policy, access, current, now) {
                scans.push((m, reason));
            }
        }
        // No unchecked paths or data from a wider permission scope are
        // exposed while scanning a replaced volume.
        index.volumes.retain_mut(|v| {
            let Some(base) = v.base.as_ref() else {
                return false;
            };
            if base.policy != policy || !access && base.scanned_with_full_access {
                return false;
            }
            if let Some(m) = mounted.iter().find(|m| m.uuid == v.meta.uuid) {
                if !same_mount(m, v) {
                    return false;
                }
                v.meta.name.clone_from(&m.name);
                v.meta.removable = m.removable;
                return true;
            }
            v.meta.online = false;
            self.cfg.search_offline
                && self.cfg.index_removable
                && v.meta.removable
                && !connected.contains(&v.meta.uuid)
        });
        index.bump_generation();

        if replace_watch {
            // A volume being rebuilt has no need for its old history. Start
            // before the scan, retaining older cursors only for unchanged bases.
            let since = self
                .index
                .volumes
                .iter()
                .filter(|v| v.meta.online && !scans.iter().any(|(m, _)| m.uuid == v.meta.uuid))
                .map(|v| v.meta.last_event_id)
                .min()
                .unwrap_or(current)
                .min(current);
            let weak = Arc::downgrade(svc);
            self.watcher = FsEventsWatcher::start(&roots, excluded, Some(since), move |changes| {
                if let Some(svc) = weak.upgrade() {
                    svc.enqueue(changes, Some(subscription));
                }
            });
            if self.watcher.is_none() {
                svc.activity
                    .record(Activity::new(trigger, Operation::WatchFailed, None));
            }
        }
        svc.watching
            .store(self.watcher.is_some(), Ordering::Release);
        svc.access.store(access, Ordering::Release);
        svc.scanning.store(!scans.is_empty(), Ordering::Release);
        svc.scanned.store(0, Ordering::Relaxed);
        svc.publish(&self.index);
        (self.notify)(Notice::Structure);
        self.scan_failed = false;
        let mut scanned = false;
        let mut previous = 0;
        for (vol, reason) in scans {
            if svc.stopped.load(Ordering::Acquire) {
                return;
            }
            let existing = self.index.volumes.iter().find(|v| v.meta.uuid == vol.uuid);
            let activity = Activity::new(trigger, Operation::Scan(reason), existing);
            let start = Instant::now();
            let tick = AtomicUsize::new(0);
            let output = scan_volume_to_snapshot(
                vol,
                &self.dir,
                excluded,
                self.cfg.pinyin_enabled,
                access,
                &svc.stopped,
                |p| {
                    svc.scanned.store(previous + p, Ordering::Relaxed);
                    let elapsed = start.elapsed().as_millis() as usize;
                    let last = tick.load(Ordering::Relaxed);
                    if elapsed.saturating_sub(last) > 250
                        && tick
                            .compare_exchange(last, elapsed, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                        && svc.pending.lock().unwrap().visible
                    {
                        (self.notify)(Notice::Progress);
                    }
                },
            );

            let result = match output {
                Ok(out) => {
                    let _ = std::fs::remove_file(
                        snapshot_path_for_uuid(&self.dir, &out.meta.uuid).with_extension("sdelta"),
                    );
                    previous += out.len();
                    scanned = true;
                    let index = Arc::make_mut(&mut self.index);
                    let v = index.replace_volume_snapshot(out, true);
                    v.maintenance.scan_attempted(Instant::now().max(now));
                    let revision = v.revision;
                    svc.publish(&self.index);
                    (self.notify)(Notice::Structure);
                    Ok(revision)
                }
                Err(err) => {
                    self.scan_failed = true;
                    // A failed rescan leaves the previous baseline and its
                    // edits intact. Consume the expired timer to avoid spinning.
                    if let Some(v) = Arc::make_mut(&mut self.index)
                        .volumes
                        .iter_mut()
                        .find(|v| v.meta.uuid == vol.uuid)
                    {
                        v.maintenance.scan_attempted(Instant::now().max(now));
                        v.maintenance.read_failed = true;
                    }
                    Err(err.kind())
                }
            };
            svc.activity
                .record(activity.finish(start.elapsed(), result));
        }
        if svc.stopped.load(Ordering::Acquire) {
            return;
        }
        if scanned {
            crate::platform::pinyin::release_cache();
        }
        svc.watching
            .store(self.watcher.is_some(), Ordering::Release);
        svc.scanning.store(false, Ordering::Release);
        let failed = self.incomplete();
        svc.incomplete.store(failed, Ordering::Release);
        (self.notify)(Notice::Finished {
            scanned,
            failed: self.scan_failed || self.watcher.is_none(),
        });
    }
}
// Some directories remain restricted even with Full Disk Access. Their count
// alone cannot tell whether the saved scan was made under narrower access.
pub(super) fn access_expanded(v: &VolumeStore, access: bool) -> bool {
    access
        && v.meta.skipped_permission_dirs > 0
        && v.base
            .as_ref()
            .is_some_and(|base| !base.scanned_with_full_access)
}

pub(super) fn same_topology(mounted: &[MountedVolume], index: &IndexEngine) -> bool {
    let online = index.volumes.iter().filter(|v| v.meta.online);
    mounted.len() == online.clone().count()
        && mounted.iter().all(|m| {
            online.clone().any(|v| {
                v.meta.uuid == m.uuid
                    && v.meta.name == m.name
                    && v.meta.removable == m.removable
                    && same_mount(m, v)
            })
        })
}

fn same_mount(m: &MountedVolume, v: &VolumeStore) -> bool {
    v.meta.mount_point == m.mount_point
        && v.base.as_ref().is_some_and(|b| {
            std::fs::symlink_metadata(&m.mount_point).is_ok_and(|meta| meta.dev() == b.devices[0])
        })
}
