use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::i18n::{self, Lang};
use crate::core::model::{AppSettings, LayoutData};

pub fn app_support_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Pano")
    } else {
        PathBuf::from("/tmp/Pano")
    }
}

pub fn layout_path() -> PathBuf {
    app_support_dir().join("layout.json")
}

pub fn settings_path() -> PathBuf {
    app_support_dir().join("settings.json")
}

/// Only a successful reload or an explicit, backed-up replacement can lift protection.
pub struct LayoutStore {
    path: PathBuf,
    protected: Cell<bool>,
}

impl LayoutStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            protected: Cell::new(false),
        }
    }

    pub fn is_protected(&self) -> bool {
        self.protected.get()
    }

    fn read_original(&self) -> io::Result<Option<Vec<u8>>> {
        let Some(mut meta) = if_present(fs::symlink_metadata(&self.path))? else {
            return Ok(None);
        };
        if meta.is_symlink() {
            meta = fs::metadata(&self.path)?;
        }
        if !meta.is_file() {
            return Err(io::Error::other(i18n::t(
                "布局路径不是普通文件。",
                "Layout path is not a regular file.",
            )));
        }
        fs::read(&self.path).map(Some)
    }

    pub fn load(&self) -> io::Result<Option<LayoutData>> {
        let result = self
            .read_original()
            .and_then(|bytes| bytes.as_deref().map(parse_layout).transpose());
        self.protected.set(result.is_err());
        result
    }

    pub fn save(&self, layout: &LayoutData) -> io::Result<()> {
        if self.is_protected() {
            return Err(io::Error::other(i18n::t(
                "原布局处于保护状态。",
                "Original layout file is protected from auto-overwrite.",
            )));
        }
        // A file may also have become unreadable since the last refresh.
        self.load()?;
        self.write(layout)
    }

    fn write(&self, layout: &LayoutData) -> io::Result<()> {
        let result = write_json_atomic(&self.path, layout);
        self.protected.set(result.is_err());
        result
    }

    /// User chose to persist a replacement. Preserve the exact bytes, even for invalid UTF-8.
    pub fn replace(&self, layout: &LayoutData) -> io::Result<Option<PathBuf>> {
        let backup = if self.is_protected() || self.load().is_err() {
            self.back_up_original()?
        } else {
            None
        };
        self.write(layout)?;
        Ok(backup)
    }

    fn back_up_original(&self) -> io::Result<Option<PathBuf>> {
        let Some(bytes) = self.read_original()? else {
            return Ok(None);
        };
        let dir = self.path.with_file_name("layout-backups");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("layout-original-{}.json", timestamp()));
        let mut file = File::create_new(&path)?;
        if let Err(e) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        Ok(Some(path))
    }

    pub fn export_to(&self, path: &Path, layout: &LayoutData) -> io::Result<()> {
        // A save-panel URL may spell the live path through another directory or symlink.
        if path == self.path
            || same_inode(fs::symlink_metadata(path), fs::symlink_metadata(&self.path))?
            || same_inode(fs::metadata(path), fs::metadata(&self.path))?
        {
            return Err(io::Error::other(i18n::t(
                "请选择原布局文件以外的备份位置。",
                "Please choose a backup location other than the active layout file.",
            )));
        }
        write_json_atomic(path, layout)
    }
}

fn if_present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn same_inode(left: io::Result<fs::Metadata>, right: io::Result<fs::Metadata>) -> io::Result<bool> {
    let Some(left) = if_present(left)? else {
        return Ok(false);
    };
    Ok(if_present(right)?
        .is_some_and(|right| left.dev() == right.dev() && left.ino() == right.ino()))
}

pub fn load_settings() -> AppSettings {
    fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
        .map(AppSettings::sanitized)
        .unwrap_or_default()
}

pub fn save_settings(settings: &AppSettings) -> io::Result<()> {
    write_json_atomic(&settings_path(), settings)
}

pub fn import_layout_from(path: &Path) -> io::Result<LayoutData> {
    parse_layout(&fs::read(path)?)
}

fn parse_layout(bytes: &[u8]) -> io::Result<LayoutData> {
    serde_json::from_slice(bytes).map_err(|e| {
        let msg = match i18n::active_lang() {
            Lang::Zh => format!("布局文件格式无效：{e}"),
            Lang::En => format!("Invalid layout file format: {e}"),
        };
        io::Error::new(io::ErrorKind::InvalidData, msg)
    })
}

fn timestamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn write_json_atomic<T: serde::Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let serialized = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    write_atomic(path, &serialized)
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_file_name(format!(".pano-{}-{}.tmp", std::process::id(), timestamp()));
    let mut file = File::create_new(&tmp)?;
    let result = file.write_all(bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "pano-layout-{name}-{}-{}",
                std::process::id(),
                timestamp()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn store(&self) -> LayoutStore {
            LayoutStore::new(self.0.join("layout.json"))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn first_run_and_valid_older_layout_can_be_saved() {
        let dir = TempDir::new("first");
        let store = dir.store();
        assert!(store.load().unwrap().is_none());
        store.save(&LayoutData::default()).unwrap();
        fs::write(&store.path, br#"{"pages":[[]]}"#).unwrap();
        let mut older = store.load().unwrap().unwrap();
        assert_eq!(older.pages.len(), 1);
        older.next_folder_seq = 27;
        store.save(&older).unwrap();
        assert_eq!(store.load().unwrap().unwrap().next_folder_seq, 27);
        assert!(!dir.0.join("layout-backups").exists());
    }

    #[test]
    fn refresh_autosave_and_export_preserve_invalid_original() {
        let dir = TempDir::new("corrupt");
        let store = dir.store();
        let layout = LayoutData::default();
        store.save(&layout).unwrap();
        let original = b"{\"pages\": [";
        fs::write(&store.path, original).unwrap();
        assert!(store.save(&layout).is_err()); // damaged after a successful load/save
        for _ in 0..2 {
            assert_eq!(store.load().unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert!(store.save(&layout).is_err());
        }
        let alias = dir.0.join("alias");
        symlink(&dir.0, &alias).unwrap();
        assert!(
            store
                .export_to(&alias.join("layout.json"), &layout)
                .is_err()
        );
        let export = dir.0.join("export.json");
        store.export_to(&export, &layout).unwrap();
        assert!(import_layout_from(&export).is_ok());
        assert_eq!(fs::read(&store.path).unwrap(), original);
    }

    #[test]
    fn explicit_import_preserves_each_original_before_enabling_saves() {
        let dir = TempDir::new("recover");
        let store = dir.store();
        let import = dir.0.join("export.json");
        fs::write(&import, br#"{"pages":[[]],"next_folder_seq":41}"#).unwrap();
        let imported = import_layout_from(&import).unwrap();
        let mut backups = Vec::new();
        for bytes in [&b"\xff\xfe"[..], &b"{}"[..]] {
            fs::write(&store.path, bytes).unwrap();
            let backup = store.replace(&imported).unwrap().unwrap();
            backups.push((backup, bytes));
            assert!(!store.is_protected());
            assert_eq!(store.load().unwrap().unwrap().next_folder_seq, 41);
            store.save(&LayoutData::default()).unwrap();
        }
        for (path, bytes) in backups {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn failed_backup_blocks_refresh_and_later_saves_until_recovery_succeeds() {
        let dir = TempDir::new("backup-failure");
        let store = dir.store();
        let layout = LayoutData::default();
        fs::write(&store.path, b"broken").unwrap();
        let backup_dir = dir.0.join("layout-backups");
        fs::write(&backup_dir, b"occupied").unwrap();
        assert!(store.replace(&layout).is_err());
        assert!(store.is_protected());
        assert!(store.save(&layout).is_err());
        assert!(store.load().is_err());
        assert!(store.save(&layout).is_err());
        assert_eq!(fs::read(&store.path).unwrap(), b"broken");
        assert_eq!(fs::read(&backup_dir).unwrap(), b"occupied");
        fs::remove_file(&backup_dir).unwrap();
        let backup = store.replace(&layout).unwrap().unwrap();
        assert_eq!(fs::read(backup).unwrap(), b"broken");
        store.save(&layout).unwrap();
    }

    #[test]
    fn failed_atomic_write_disables_autosaves_after_the_destination_is_repaired() {
        let dir = TempDir::new("failed-write");
        let store = dir.store();
        assert!(store.load().unwrap().is_none());
        // An entry appeared after the read check. Renaming the staged file over it must fail.
        fs::create_dir(&store.path).unwrap();
        assert!(store.write(&LayoutData::default()).is_err());
        fs::remove_dir(&store.path).unwrap();
        let repaired = br#"{"pages":[[]]}"#;
        fs::write(&store.path, repaired).unwrap();
        assert!(store.save(&LayoutData::default()).is_err());
        assert_eq!(fs::read(&store.path).unwrap(), repaired);
    }

    #[test]
    fn unreadable_entry_is_protected_even_if_it_later_becomes_readable() {
        let dir = TempDir::new("read-error");
        let store = dir.store();
        let target = dir.0.join("unavailable.json");
        symlink(&target, &store.path).unwrap();
        assert!(store.load().is_err()); // a dangling link is an existing, unreadable entry
        assert!(store.replace(&LayoutData::default()).is_err());
        assert!(fs::symlink_metadata(&store.path).unwrap().is_symlink());
        let original = br#"{"pages":[],"next_folder_seq":82}"#;
        fs::write(&target, original).unwrap();
        assert!(store.save(&LayoutData::default()).is_err());
        assert_eq!(fs::read(&store.path).unwrap(), original);
        assert_eq!(store.load().unwrap().unwrap().next_folder_seq, 82);
        assert!(!store.is_protected());
    }
}
