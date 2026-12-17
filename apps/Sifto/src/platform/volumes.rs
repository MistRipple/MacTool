//! macOS mounted volume discovery and Full Disk Access probing (zero subprocesses).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use objc2_foundation::{
    NSFileManager, NSString, NSURL, NSURLVolumeIsInternalKey, NSURLVolumeIsLocalKey,
    NSURLVolumeIsRemovableKey, NSURLVolumeLocalizedNameKey, NSURLVolumeUUIDStringKey,
    NSVolumeEnumerationOptions,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedVolume {
    pub uuid: String,
    pub name: String,
    pub mount_point: PathBuf,
    pub removable: bool,
}

/// Discovers local mounted macOS volumes (system root `/` plus any local external/removable
/// volumes under `/Volumes/...`), excluding virtual/system APFS helper mounts.
pub fn discover_local_volumes() -> Vec<MountedVolume> {
    let mut out = Vec::new();
    let mut seen_uuids = HashSet::new();

    let fm = NSFileManager::defaultManager();
    let opts = NSVolumeEnumerationOptions::SkipHiddenVolumes;
    let Some(urls) = fm.mountedVolumeURLsIncludingResourceValuesForKeys_options(None, opts) else {
        return fallback_root_volume();
    };

    for url in urls.iter() {
        let Some(path_ns) = url.path() else {
            continue;
        };
        let mount_point = PathBuf::from(path_ns.to_string());

        // Skip virtual helper volumes & Time Machine snapshots; keep `/` and user `/Volumes/*`.
        let path_str = mount_point.to_string_lossy();
        if path_str != "/" && !path_str.starts_with("/Volumes/") {
            continue;
        }
        if path_str.contains(".timemachine") || path_str.starts_with("/System/Volumes") {
            continue;
        }

        // Only index local volumes by default (skip remote SMB/AFP/NFS network mounts).
        let is_local = url_bool(&url, unsafe { NSURLVolumeIsLocalKey }).unwrap_or(path_str == "/");
        if !is_local {
            continue;
        }

        let is_internal =
            url_bool(&url, unsafe { NSURLVolumeIsInternalKey }).unwrap_or(path_str == "/");
        let is_removable =
            url_bool(&url, unsafe { NSURLVolumeIsRemovableKey }).unwrap_or(!is_internal);
        let removable = path_str != "/" && (!is_internal || is_removable);

        let uuid = url_string(&url, unsafe { NSURLVolumeUUIDStringKey })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if path_str == "/" {
                    "ROOT-APFS".to_string()
                } else {
                    format!(
                        "VOL-{}",
                        mount_point
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "EXTERNAL".to_string())
                    )
                }
            });

        if !seen_uuids.insert(uuid.clone()) {
            continue;
        }

        let name = url_string(&url, unsafe { NSURLVolumeLocalizedNameKey })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if path_str == "/" {
                    "Macintosh HD".to_string()
                } else {
                    mount_point
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "External".to_string())
                }
            });

        out.push(MountedVolume {
            uuid,
            name,
            mount_point,
            removable,
        });
    }

    if out.is_empty() {
        return fallback_root_volume();
    }

    // Keep system root first, then external drives alphabetically.
    out.sort_by(|a, b| a.removable.cmp(&b.removable).then(a.name.cmp(&b.name)));
    out
}

fn fallback_root_volume() -> Vec<MountedVolume> {
    vec![MountedVolume {
        uuid: "ROOT-APFS".to_string(),
        name: "Macintosh HD".to_string(),
        mount_point: PathBuf::from("/"),
        removable: false,
    }]
}

fn url_string(url: &NSURL, key: &objc2_foundation::NSURLResourceKey) -> Option<String> {
    let mut val = None;
    let ok = unsafe { url.getResourceValue_forKey_error(&mut val, key) };
    if ok.is_ok()
        && let Some(obj) = val
        && let Ok(s) = obj.downcast::<NSString>()
    {
        return Some(s.to_string());
    }
    None
}

fn url_bool(url: &NSURL, key: &objc2_foundation::NSURLResourceKey) -> Option<bool> {
    let mut val = None;
    let ok = unsafe { url.getResourceValue_forKey_error(&mut val, key) };
    if ok.is_ok()
        && let Some(obj) = val
        && let Ok(num) = obj.downcast::<objc2_foundation::NSNumber>()
    {
        return Some(num.boolValue());
    }
    None
}

/// Non-invasive read probe checking whether Sifto currently has macOS Full Disk Access.
/// Never writes or modifies any TCC or user file.
pub fn has_full_disk_access() -> bool {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    let probes = [
        home.join("Library/Application Support/com.apple.TCC/TCC.db"),
        home.join("Library/Safari"),
        home.join("Library/Mail"),
        PathBuf::from("/Library/Application Support/com.apple.TCC/TCC.db"),
    ];
    for p in probes {
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if meta.is_dir() {
                if std::fs::read_dir(&p).is_ok() {
                    return true;
                }
            } else if std::fs::File::open(&p).is_ok() {
                return true;
            }
        }
    }
    false
}

/// Opens macOS System Settings -> Privacy & Security -> Full Disk Access directly.
pub fn open_full_disk_access_settings() {
    use objc2_app_kit::NSWorkspace;
    let Some(url) = NSURL::URLWithString(&NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
    )) else {
        return;
    };
    let ws = NSWorkspace::sharedWorkspace();
    ws.openURL(&url);
}

/// Checks if `path` matches or lies under any excluded path prefix.
pub fn is_path_excluded(path: &Path, excluded: &[PathBuf]) -> bool {
    excluded.iter().any(|ex| path.starts_with(ex))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_at_least_root_volume() {
        let vols = discover_local_volumes();
        assert!(!vols.is_empty());
        assert_eq!(vols[0].mount_point, PathBuf::from("/"));
        assert!(!vols[0].uuid.is_empty());
    }
}
