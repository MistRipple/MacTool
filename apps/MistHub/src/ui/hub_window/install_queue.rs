use std::collections::VecDeque;

use misthub::core::updater::UpdateManifest;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SelfUpdatePhase {
    #[default]
    Idle,
    Waiting,
    Applying,
}

pub(super) enum InstallJob {
    App(String),
    SelfUpdate(UpdateManifest),
}

#[derive(Default)]
pub(super) struct InstallQueue {
    apps: VecDeque<String>,
    manifest: Option<UpdateManifest>,
    phase: SelfUpdatePhase,
}

impl InstallQueue {
    pub(super) fn phase(&self) -> SelfUpdatePhase {
        self.phase
    }

    pub(super) fn manifest(&self) -> Option<&UpdateManifest> {
        self.manifest.as_ref()
    }

    pub(super) fn has_queued_apps(&self) -> bool {
        !self.apps.is_empty()
    }

    pub(super) fn contains_app(&self, app_id: &str) -> bool {
        self.apps.iter().any(|queued| queued == app_id)
    }

    pub(super) fn enqueue(&mut self, app_id: String) {
        if self.phase == SelfUpdatePhase::Idle && !self.apps.contains(&app_id) {
            self.apps.push_back(app_id);
        }
    }

    pub(super) fn remove_app(&mut self, app_id: &str) -> bool {
        let before = self.apps.len();
        self.apps.retain(|queued| queued != app_id);
        self.apps.len() != before
    }

    pub(super) fn offer_self_update(&mut self, manifest: Option<UpdateManifest>) {
        if self.phase == SelfUpdatePhase::Idle {
            self.manifest = manifest;
        }
    }

    pub(super) fn request_self_update(&mut self, manifest: UpdateManifest) -> bool {
        if self.phase != SelfUpdatePhase::Idle {
            return false;
        }
        self.manifest = Some(manifest);
        self.phase = SelfUpdatePhase::Waiting;
        true
    }

    pub(super) fn next_job(
        &mut self,
        apps_running: bool,
        actions_running: bool,
    ) -> Option<InstallJob> {
        if apps_running || self.phase == SelfUpdatePhase::Applying {
            return None;
        }
        if let Some(app_id) = self.apps.pop_front() {
            return Some(InstallJob::App(app_id));
        }
        if self.phase == SelfUpdatePhase::Waiting && !actions_running {
            let manifest = self.manifest.clone()?;
            self.phase = SelfUpdatePhase::Applying;
            return Some(InstallJob::SelfUpdate(manifest));
        }
        None
    }

    pub(super) fn self_update_failed(&mut self) {
        self.phase = SelfUpdatePhase::Idle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(build: u32) -> UpdateManifest {
        UpdateManifest {
            version: "1.0.0".into(),
            build,
            min_macos: "13.0".into(),
            arch: "arm64".into(),
            url: "https://example.com/MistHub.zip".into(),
            sha256: String::new(),
            size: 1,
            notes: String::new(),
            ed25519_sig: String::new(),
        }
    }

    #[test]
    fn accepted_update_waits_for_active_and_queued_apps() {
        let mut queue = InstallQueue::default();
        queue.enqueue("second".into());
        queue.enqueue("third".into());
        assert!(queue.request_self_update(manifest(1)));
        assert!(queue.next_job(true, false).is_none());
        for expected in ["second", "third"] {
            assert!(
                matches!(queue.next_job(false, false), Some(InstallJob::App(id)) if id == expected)
            );
            assert!(queue.next_job(true, false).is_none());
        }
        assert!(matches!(
            queue.next_job(false, false),
            Some(InstallJob::SelfUpdate(_))
        ));
        assert!(queue.next_job(false, false).is_none());
    }

    #[test]
    fn self_update_waits_for_post_install_setup() {
        let mut queue = InstallQueue::default();
        queue.request_self_update(manifest(1));
        assert!(queue.next_job(true, false).is_none());
        assert!(queue.next_job(false, true).is_none());
        assert!(matches!(
            queue.next_job(false, false),
            Some(InstallJob::SelfUpdate(_))
        ));
    }

    #[test]
    fn refresh_and_duplicate_requests_preserve_the_accepted_update() {
        let mut queue = InstallQueue::default();
        queue.offer_self_update(Some(manifest(1)));
        assert!(queue.next_job(false, false).is_none());
        assert!(queue.request_self_update(manifest(1)));
        queue.offer_self_update(None);
        queue.offer_self_update(Some(manifest(2)));
        assert!(!queue.request_self_update(manifest(2)));
        assert_eq!(queue.manifest(), Some(&manifest(1)));
        assert!(
            matches!(queue.next_job(false, false), Some(InstallJob::SelfUpdate(m)) if m.build == 1)
        );
        assert!(!queue.request_self_update(manifest(2)));
    }

    #[test]
    fn removing_queued_app_allows_handoff_and_failed_update_can_retry() {
        let mut queue = InstallQueue::default();
        queue.enqueue("cancelled".into());
        queue.request_self_update(manifest(1));
        queue.remove_app("cancelled");
        assert!(matches!(
            queue.next_job(false, false),
            Some(InstallJob::SelfUpdate(_))
        ));
        queue.enqueue("too-late".into());
        assert!(!queue.has_queued_apps());
        queue.self_update_failed();
        assert!(queue.next_job(false, false).is_none());
        queue.enqueue("retry-app".into());
        assert!(
            matches!(queue.next_job(false, false), Some(InstallJob::App(id)) if id == "retry-app")
        );
        assert!(queue.request_self_update(queue.manifest().unwrap().clone()));
        assert!(matches!(
            queue.next_job(false, false),
            Some(InstallJob::SelfUpdate(_))
        ));
    }

    #[test]
    fn waiting_update_freezes_new_enqueues_while_draining_existing() {
        let mut queue = InstallQueue::default();
        queue.enqueue("existing".into());
        assert!(queue.request_self_update(manifest(1)));
        queue.enqueue("new-while-waiting".into());
        assert!(
            matches!(queue.next_job(false, false), Some(InstallJob::App(id)) if id == "existing")
        );
        assert!(!queue.has_queued_apps());
        assert!(matches!(
            queue.next_job(false, false),
            Some(InstallJob::SelfUpdate(m)) if m.build == 1
        ));
    }
}
