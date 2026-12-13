//! Classify the actual installation without creating a probe or guessing from /Volumes.
use std::{ffi::CString, os::unix::ffi::OsStrExt, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOrigin {
    /// Installed via Homebrew Cask (Caskroom metadata present).
    Homebrew,
    /// Installed as a standalone writable `.app` bundle (e.g. DMG drag to `/Applications`).
    StandaloneWritable,
    /// Running from a read-only mount (e.g. `/Volumes/...`), App Translocation, or non-writable folder.
    ReadOnly,
    /// Running directly from `cargo run` / `target/` rather than a `.app` bundle.
    Development,
}

const CASKROOMS: [&str; 2] = ["/opt/homebrew/Caskroom", "/usr/local/Caskroom"];

/// A Caskroom with the same token may represent a different installation.
/// Match the bundle reached via the versioned app entry, including custom appdirs.
pub fn managed_by_homebrew(app: &Path, token: &str) -> bool {
    let Ok(target) = app.canonicalize() else {
        return false;
    };
    is_registered(&target, token)
}

fn is_registered(target: &Path, token: &str) -> bool {
    CASKROOMS
        .iter()
        .any(|root| belongs_to(target, token, Path::new(root)))
}

fn belongs_to(target: &Path, token: &str, root: &Path) -> bool {
    let Some(name) = target.file_name() else {
        return false;
    };
    if token.is_empty() || Path::new(token).file_name() != Some(token.as_ref()) {
        return false;
    }
    let dir = root.join(token);
    let Ok(versions) = dir.read_dir() else {
        return false;
    };
    versions.flatten().any(|e| {
        !e.file_name().as_bytes().starts_with(b".")
            && e.file_type().is_ok_and(|t| t.is_dir())
            && e.path()
                .join(name)
                .canonicalize()
                .is_ok_and(|p| p == target)
    })
}

pub fn detect(app: &Path, product: &str) -> InstallOrigin {
    if !app
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        || !app.join("Contents/MacOS").join(product).is_file()
    {
        return InstallOrigin::Development;
    }
    let Ok(target) = app.canonicalize() else {
        return InstallOrigin::ReadOnly;
    };
    let writable = target
        .parent()
        .and_then(|parent| CString::new(parent.as_os_str().as_bytes()).ok())
        .is_some_and(|p| unsafe { libc::access(p.as_ptr(), libc::W_OK | libc::X_OK) == 0 });
    classify(&target, volume_flags(&target), writable, product)
}

fn volume_flags(target: &Path) -> Option<u32> {
    let name = CString::new(target.as_os_str().as_bytes()).ok()?;
    let mut volume = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::statfs(name.as_ptr(), volume.as_mut_ptr()) } != 0 {
        return None;
    }
    // statfs initialized the entire buffer on success.
    Some(unsafe { volume.assume_init() }.f_flags)
}

fn classify(target: &Path, flags: Option<u32>, writable: bool, product: &str) -> InstallOrigin {
    if !writable
        || flags.is_none_or(|v| v & libc::MNT_RDONLY as u32 != 0)
        || target.iter().any(|part| part == "AppTranslocation")
    {
        return InstallOrigin::ReadOnly;
    }
    if target.ancestors().any(|dir| {
        dir.file_name()
            .is_some_and(|name| name == "dist" || name == "target")
            && dir
                .parent()
                .is_some_and(|project| project.join("Cargo.toml").is_file())
    }) {
        return InstallOrigin::Development;
    }
    if is_registered(target, product) {
        InstallOrigin::Homebrew
    } else {
        InstallOrigin::StandaloneWritable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn writable_volumes_and_translocated_apps_are_distinct() {
        let external = Path::new("/Volumes/External SSD/Apps/Editor.app");
        assert_eq!(
            classify(external, Some(0), true, "editor"),
            InstallOrigin::StandaloneWritable
        );
        for (path, flags, writable) in [
            (external, Some(libc::MNT_RDONLY as u32), true),
            (external, Some(0), false),
            (external, None, true),
            (
                Path::new("/private/var/folders/AppTranslocation/xyz/d/Editor.app"),
                Some(0),
                true,
            ),
            (
                Path::new("/Applications/Editor.app"),
                Some(libc::MNT_RDONLY as u32),
                true,
            ),
        ] {
            assert_eq!(
                classify(path, flags, writable, "editor"),
                InstallOrigin::ReadOnly
            );
        }
    }

    #[test]
    fn folder_name_alone_does_not_mark_a_copy_as_development() {
        let fixture = crate::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
        let target = fixture.path().join("dist/v1.0.0/Editor.app");
        assert_eq!(
            classify(&target, Some(0), true, "editor"),
            InstallOrigin::StandaloneWritable
        );
        fs::write(fixture.path().join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(
            classify(&target, Some(0), true, "editor"),
            InstallOrigin::Development
        );
    }

    #[test]
    fn only_the_registered_copy_matches_on_both_prefixes() {
        let fixture =
            crate::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let a = fixture.path().join("Applications/Editor.app");
        let b = fixture.path().join("Work/Editor.app");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        for prefix in CASKROOMS {
            let room = fixture.path().join(prefix.trim_start_matches('/'));
            let version = room.join("editor/1.0.0");
            fs::create_dir_all(&version).unwrap();
            assert!(!belongs_to(&a, "editor", &room));
            symlink(&a, version.join("Editor.app")).unwrap();
            assert!(belongs_to(&a, "editor", &room));
            assert!(!belongs_to(&b, "editor", &room));
            assert!(!belongs_to(&a, "../editor", &room));
        }
    }
}
