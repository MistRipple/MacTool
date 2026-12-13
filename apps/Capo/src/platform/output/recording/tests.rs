use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::{Arc, Barrier};
use std::time::Duration;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

struct Fixture(StagedOutput);

impl Fixture {
    fn new() -> Self {
        let stage =
            StagedOutput::new(std::env::temp_dir().join("recording-storage-fixture")).unwrap();
        fs::create_dir(stage.path()).unwrap();
        Self(stage)
    }
    fn root(&self) -> &Path {
        self.0.path()
    }
    fn store(&self) -> Store {
        Store::at(&self.root().join("managed"))
    }
    fn output(&self, name: &str) -> RecordingOutput {
        RecordingOutput::in_store(
            &self.root().join("user-selected-folder").join(name),
            self.store(),
        )
        .unwrap()
    }
    fn draft(&self) -> RecordingDraft {
        let output = self.output("Clip.mp4");
        output
            .open_media(true)
            .unwrap()
            .write_all(b"complete video")
            .unwrap();
        let RecordingFile::Draft(draft) = output.finish() else {
            panic!("expected ordinary draft")
        };
        draft
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(self.root()).unwrap();
    }
}

#[test]
fn stop_is_private_and_save_and_copy_can_be_repeated() {
    let f = Fixture::new();
    let draft = f.draft();
    assert!(draft.path.starts_with(f.root().join("managed/drafts")));
    assert!(!f.root().join("user-selected-folder").exists());
    let parent = draft.path.parent().unwrap();
    assert_eq!(
        fs::metadata(parent).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let copies = [
        draft.prepare_share().unwrap(),
        draft.prepare_share().unwrap(),
    ];
    assert_ne!(copies[0].path(), copies[1].path());
    assert!(!f.root().join("user-selected-folder").exists());
    let exports = [f.root().join("first.mp4"), f.root().join("second.mp4")];
    for dst in &exports {
        assert_eq!(draft.save_as(dst.clone()).unwrap(), *dst);
    }
    let source = draft.path.clone();
    drop(draft);
    assert!(!source.exists());
    for path in exports
        .iter()
        .map(PathBuf::as_path)
        .chain(copies.iter().map(ShareFile::path))
    {
        assert_eq!(fs::read(path).unwrap(), b"complete video");
    }
    let unposted = copies[0].path().to_owned();
    drop(copies);
    assert!(!unposted.exists());
}

#[test]
fn save_failure_and_lost_directory_keep_the_original_available() {
    let f = Fixture::new();
    let blocked = f.root().join("blocked");
    fs::write(&blocked, b"untouched").unwrap();
    let draft = f.draft();
    let path = draft.path.clone();
    assert!(draft.save_as(blocked.join("export.mp4")).is_err());
    drop(draft);
    f.store().sweep(
        || panic!("no clipboard access needed"),
        SystemTime::now() + 100 * DAY,
    );
    assert_eq!(fs::read(path).unwrap(), b"complete video");
    assert_eq!(fs::read(blocked).unwrap(), b"untouched");

    let output = f.output("Moved.mp4");
    output
        .open_media(true)
        .unwrap()
        .write_all(b"original movie")
        .unwrap();
    fs::rename(f.root().join("managed/drafts"), f.root().join("moved")).unwrap();
    let RecordingFile::Recovered(draft, _) = output.finish() else {
        panic!("lost encoder folder")
    };
    assert!(draft.path.starts_with(f.root().join("managed/recovery")));
    fs::rename(&draft.path, f.root().join("manually-moved.mp4")).unwrap();
    fs::write(&draft.path, b"replacement").unwrap();
    let saved = draft.save_as(f.root().join("new/export.mp4")).unwrap();
    assert_eq!(fs::read(saved).unwrap(), b"original movie");
    assert!(draft.existing_media_path().is_none());
    let playable = draft.media_path().unwrap();
    assert_eq!(playable.extension().unwrap(), "mp4");
    assert!(playable.starts_with(f.root().join("managed/recovery")));
    assert_eq!(fs::read(&playable).unwrap(), b"original movie");
    assert_eq!(draft.media_path().unwrap(), playable);
    assert_eq!(draft.existing_media_path().unwrap(), playable);
    let replacement = draft.path.clone();
    drop(draft);
    f.store().sweep(|| 0, SystemTime::now() + 100 * DAY);
    assert_eq!(fs::read(replacement).unwrap(), b"replacement");
    assert!(!playable.exists());
}

#[test]
fn open_file_saves_elsewhere_even_when_draft_and_recovery_paths_are_inaccessible() {
    let f = Fixture::new();
    let output = f.output("Clip.mp4");
    output
        .open_media(true)
        .unwrap()
        .write_all(b"held inode")
        .unwrap();
    let managed = f.root().join("managed");
    let relocated = f.root().join("relocated");
    let foreign_marker = relocated
        .join(
            output
                .path()
                .parent()
                .unwrap()
                .strip_prefix(&managed)
                .unwrap(),
        )
        .join(".keep");
    fs::rename(&managed, &relocated).unwrap();
    fs::write(&foreign_marker, b"outside managed storage").unwrap();
    fs::write(&managed, b"replacement parent").unwrap();
    let RecordingFile::Recovered(draft, _) = output.finish() else {
        panic!("expected recovery");
    };
    assert!(draft.media_path().is_err());
    let target = f.root().join("elsewhere.mp4");
    fs::write(&target, b"previous recording").unwrap();
    let saved = draft.save_unique(target.clone()).unwrap();
    assert_ne!(saved, target);
    assert_eq!(fs::read(saved).unwrap(), b"held inode");
    assert_eq!(fs::read(target).unwrap(), b"previous recording");
    let still_reachable = draft.into_recovery_path().unwrap();
    assert_eq!(fs::read(still_reachable).unwrap(), b"held inode");
    assert_eq!(
        fs::read(foreign_marker).unwrap(),
        b"outside managed storage"
    );
}

#[test]
fn concurrent_copy_save_and_discard_keep_each_owner_independent() {
    let f = Fixture::new();
    let draft = Arc::new(f.draft());
    let source = draft.path.clone();
    let barrier = Arc::new(Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|n| {
            let draft = Arc::clone(&draft);
            let barrier = Arc::clone(&barrier);
            let dest = f.root().join(format!("saved-{n}.mp4"));
            std::thread::spawn(move || {
                barrier.wait();
                let share = draft.prepare_share().unwrap();
                let saved = draft.save_as(dest).unwrap();
                (share, saved)
            })
        })
        .collect();
    draft.discard_on_close();
    drop(draft);
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(!source.exists());
    for (share, saved) in &results {
        assert_eq!(fs::read(share.path()).unwrap(), fs::read(saved).unwrap());
        assert_eq!(
            results
                .iter()
                .filter(|(s, _)| s.path() == share.path())
                .count(),
            1
        );
    }
    let active = f.output("Partial.mp4");
    active
        .open_media(true)
        .unwrap()
        .write_all(b"partial")
        .unwrap();
    let path = active.path().to_owned();
    drop(active);
    assert!(!path.parent().unwrap().exists());
}

#[test]
fn clipboard_files_survive_owner_exit_until_a_full_grace_after_replacement() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let draft = f.draft();
    let share = draft.prepare_share().unwrap();
    let first = share.path().to_owned();
    share.publish(|_| Ok(100)).unwrap();
    let cached = draft.prepare_share().unwrap();
    let share = cached.duplicate().unwrap();
    let second = share.path().to_owned();
    share.publish(|_| Ok(101)).unwrap();
    drop(cached);
    drop(draft);
    let restarted = f.store();
    restarted.sweep(|| 101, now + 30 * DAY);
    for path in [&first, &second] {
        assert_eq!(fs::read(path).unwrap(), b"complete video");
    }
    restarted.sweep(|| 101, now + 31 * DAY);
    assert!(!first.exists());
    restarted.sweep(|| 101, now + 100 * DAY);
    assert_eq!(fs::read(&second).unwrap(), b"complete video");
    restarted.sweep(|| 102, now + 101 * DAY);
    assert!(second.exists());
    restarted.sweep(|| 102, now + 102 * DAY);
    assert!(!second.exists());
}

#[test]
fn crashed_unpublished_objects_expire_and_pending_publications_favor_recipients() {
    let f = Fixture::new();
    let now = SystemTime::now();
    let mut orphan = f.output("Orphan.gif");
    let path = orphan.path().to_owned();
    orphan.open_media(true).unwrap().write_all(b"gif").unwrap();
    f.store().sweep(|| 0, now + 99 * DAY);
    assert!(path.exists()); // An active lock protects even a very old preview.
    orphan.slot.retain(); // Simulate process exit without running application destructors.
    drop(orphan);
    f.store().sweep(|| 0, now + 5 * DAY);
    assert!(path.exists());
    f.store().sweep(|| 0, now + 8 * DAY);
    assert!(!path.exists());

    let draft = f.draft();
    let mut share = draft.prepare_share().unwrap();
    let path = share.path().to_owned();
    share.slot.begin_publication().unwrap();
    share.slot.retain(); // The process quit after posting but before persisting changeCount.
    drop(share);
    f.store().sweep(|| 40, now + 100 * DAY);
    f.store().sweep(|| 40, now + 200 * DAY);
    assert_eq!(fs::read(&path).unwrap(), b"complete video");
    f.store().sweep(|| 41, now + 201 * DAY);
    f.store().sweep(|| 41, now + 202 * DAY);
    assert!(!path.exists());
}

#[test]
fn garbage_collection_rejects_symlinked_categories_entries_and_unmanaged_files() {
    let f = Fixture::new();
    let draft = f.draft();
    let share = draft.prepare_share().unwrap();
    let original = share.path().to_owned();
    share.publish(|_| Ok(1)).unwrap();
    drop(draft);
    let now = SystemTime::now();
    f.store().sweep(|| 2, now);
    let category = f.root().join("managed/shares");
    let external = f.root().join("outside");
    fs::rename(&category, &external).unwrap();
    symlink(&external, &category).unwrap();
    f.store().sweep(|| 2, now + 5 * DAY);
    assert_eq!(fs::read(&original).unwrap(), b"complete video");
    fs::remove_file(&category).unwrap();
    fs::create_dir(&category).unwrap();
    symlink(
        external.join(original.parent().unwrap().file_name().unwrap()),
        original.parent().unwrap(),
    )
    .unwrap();
    let extra = category.join("personal.mp4");
    fs::write(&extra, b"mine").unwrap();
    f.store().sweep(|| 2, now + 6 * DAY);
    assert_eq!(fs::read(original).unwrap(), b"complete video");
    assert_eq!(fs::read(extra).unwrap(), b"mine");
}

#[test]
fn gif_can_save_and_share_memory_bytes_after_both_private_destinations_fail() {
    let f = Fixture::new();
    let output = f.output("Clip.gif");
    fs::write(output.path(), b"occupied").unwrap();
    fs::write(f.root().join("managed/recovery"), b"occupied").unwrap();
    let RecordingFile::UnsavedGif(gif, _) = output.finish_gif(b"GIF89a") else {
        panic!("expected in-memory fallback")
    };
    assert_eq!(gif.bytes(), b"GIF89a");
    assert!(gif.save_as(f.root().to_owned()).is_err());
    let saved = gif.save_as(f.root().join("out.gif")).unwrap();
    let share = gif.prepare_share().unwrap();
    drop(gif);
    assert_eq!(fs::read(share.path()).unwrap(), fs::read(saved).unwrap());
}

#[test]
fn newer_destination_survives_a_long_save_as() {
    let f = Fixture::new();
    let dest = f.root().join("target.mp4");
    let initial = SaveDestination::selected(dest.clone()).unwrap();
    let result = initial.write(|staged| {
        fs::write(staged, b"encoded")?;
        fs::write(&dest, b"concurrent edit")
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&dest).unwrap(), b"concurrent edit");
    let replacement = SaveDestination::selected(dest.clone()).unwrap();
    fs::rename(&dest, f.root().join("earlier.mp4")).unwrap();
    fs::write(&dest, b"another file").unwrap();
    assert!(f.draft().save_to(replacement).is_err());
    assert_eq!(fs::read(dest).unwrap(), b"another file");
}

#[test]
fn saving_to_an_alias_of_the_draft_transfers_ownership_to_the_user() {
    let f = Fixture::new();
    let draft = f.draft();
    let alias = f.root().join("alias");
    symlink(draft.path.parent().unwrap(), &alias).unwrap();
    let saved = draft
        .save_as(alias.join(draft.path.file_name().unwrap()))
        .unwrap();
    draft.discard_on_close();
    drop(draft);
    f.store().sweep(|| 0, SystemTime::now() + 100 * DAY);
    assert_eq!(fs::read(saved).unwrap(), b"complete video");
}
