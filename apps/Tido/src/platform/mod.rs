use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSRunningApplication, NSWorkspace};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSFileManager, NSNumber, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString, NSURL, NSURLVolumeAvailableCapacityForImportantUsageKey,
    NSURLVolumeAvailableCapacityKey, NSURLVolumeTotalCapacityKey,
};
use std::{
    collections::HashSet,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};
pub fn bundle_id(app: &Path) -> Option<String> {
    objc2::rc::autoreleasepool(|_| {
        let p = app.join("Contents/Info.plist");
        const LIMIT: u64 = 4 * 1024 * 1024;
        let meta = p.symlink_metadata().ok()?;
        if !meta.is_file()
            || meta.len() > LIMIT
            || crate::core::scan::cloud(&meta)
            || !crate::core::exact(&p)
        {
            return None;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&p)
            .ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        let data = NSData::with_bytes(&bytes);
        let obj = unsafe {
            NSPropertyListSerialization::propertyListWithData_options_format_error(
                &data,
                NSPropertyListMutabilityOptions::Immutable,
                std::ptr::null_mut(),
            )
        }
        .ok()?;
        let dict = obj.downcast::<NSDictionary>().ok()?;
        let id = dict
            .objectForKey(&NSString::from_str("CFBundleIdentifier"))?
            .downcast::<NSString>()
            .ok()?
            .to_string();
        valid_id(&id).then_some(id)
    })
}
pub fn valid_id(id: &str) -> bool {
    id.contains('.')
        && id.len() < 256
        && id.split('.').all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}
/// Return `id` followed by any stripped host Bundle IDs for common updater/helper suffixes
/// (e.g. `com.microsoft.VSCode.ShipIt` -> `com.microsoft.VSCode`).
pub fn host_bundle_ids(id: &str) -> Vec<&str> {
    const HELPER_SUFFIXES: &[&str] = &[
        ".shipit",
        ".helper",
        ".renderer",
        ".gpu",
        ".plugin",
        ".alerts",
        ".updater",
        ".autoupdate",
        ".squirrel",
        ".lssharedfilelist",
    ];
    let mut out = Vec::with_capacity(3);
    if id.is_empty() {
        return out;
    }
    out.push(id);
    let mut cur = id;
    for _ in 0..2 {
        let lower = cur.to_ascii_lowercase();
        let Some(suffix) = HELPER_SUFFIXES.iter().find(|&&s| lower.ends_with(s)) else {
            break;
        };
        let prefix = &cur[..cur.len() - suffix.len()];
        if !valid_id(prefix) || prefix.matches('.').count() < 2 {
            break;
        }
        out.push(prefix);
        cur = prefix;
    }
    out
}

pub fn running(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    host_bundle_ids(id).into_iter().any(|candidate| {
        !NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
            candidate,
        ))
        .is_empty()
    })
}

/// Return canonical paths of disk images (`.dmg` etc.) currently attached via DiskImages.
/// Returns an empty set if `hdiutil` is unavailable or fails.
pub fn mounted_disk_images() -> HashSet<PathBuf> {
    let mut out = HashSet::new();
    let Ok(output) = Command::new("/usr/bin/hdiutil")
        .args(["info", "-plist"])
        .output()
    else {
        return out;
    };
    if !output.status.success() || output.stdout.is_empty() {
        return out;
    }
    objc2::rc::autoreleasepool(|_| {
        let data = NSData::with_bytes(&output.stdout);
        let Ok(obj) = (unsafe {
            NSPropertyListSerialization::propertyListWithData_options_format_error(
                &data,
                NSPropertyListMutabilityOptions::Immutable,
                std::ptr::null_mut(),
            )
        }) else {
            return;
        };
        let Ok(dict) = obj.downcast::<NSDictionary>() else {
            return;
        };
        let Some(images_obj) = dict.objectForKey(&NSString::from_str("images")) else {
            return;
        };
        let Ok(images) = images_obj.downcast::<NSArray>() else {
            return;
        };
        let key = NSString::from_str("image-path");
        for i in 0..images.count() {
            let item = images.objectAtIndex(i);
            let Ok(entry) = item.downcast::<NSDictionary>() else {
                continue;
            };
            let Some(path_obj) = entry.objectForKey(&key) else {
                continue;
            };
            let Ok(path_ns) = path_obj.downcast::<NSString>() else {
                continue;
            };
            let p = PathBuf::from(path_ns.to_string());
            if let Ok(canon) = p.canonicalize() {
                out.insert(canon);
            } else {
                out.insert(p);
            }
        }
    });
    out
}
pub fn trash(p: &Path) -> Result<(), String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(p.to_str().ok_or("UTF-8")?));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| e.localizedDescription().to_string())
}
pub fn open_external_url(url: &str) -> bool {
    NSURL::URLWithString(&NSString::from_str(url))
        .is_some_and(|u| NSWorkspace::sharedWorkspace().openURL(&u))
}
pub fn write_plain_text_to_pasteboard(s: &str) -> Result<(), String> {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    unsafe { pb.setString_forType(&NSString::from_str(s), NSPasteboardTypeString) }
        .then_some(())
        .ok_or_else(|| "Pasteboard".into())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSpace {
    pub total: u64,
    /// Available space including APFS purgeable space (matches Finder & macOS System Settings).
    pub available: u64,
    /// Immediately free non-purgeable space (`statvfs` / `NSURLVolumeAvailableCapacityKey`).
    pub immediate: u64,
}
fn statvfs_disk(p: &Path) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: statvfs fills the struct on success and c is a terminated path.
    if unsafe { libc::statvfs(c.as_ptr(), s.as_mut_ptr()) } != 0 {
        return None;
    }
    let s = unsafe { s.assume_init() };
    Some((
        (s.f_blocks as u64).saturating_mul(s.f_frsize),
        (s.f_bavail as u64).saturating_mul(s.f_frsize),
    ))
}
pub fn disk(p: &Path) -> Option<DiskSpace> {
    let fallback = statvfs_disk(p);
    let url_info = p.to_str().and_then(|s| {
        objc2::rc::autoreleasepool(|_| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(s));
            let keys = unsafe {
                NSArray::from_slice(&[
                    NSURLVolumeTotalCapacityKey,
                    NSURLVolumeAvailableCapacityForImportantUsageKey,
                    NSURLVolumeAvailableCapacityKey,
                ])
            };
            let vals = url.resourceValuesForKeys_error(&keys).ok()?;
            let get = |key: &objc2_foundation::NSURLResourceKey| -> Option<u64> {
                vals.objectForKey(key)?
                    .downcast::<NSNumber>()
                    .ok()
                    .and_then(|n| u64::try_from(n.longLongValue()).ok())
            };
            let total = unsafe { get(NSURLVolumeTotalCapacityKey) };
            let important = unsafe { get(NSURLVolumeAvailableCapacityForImportantUsageKey) };
            let immediate = unsafe { get(NSURLVolumeAvailableCapacityKey) };
            Some((total, important, immediate))
        })
    });
    match (url_info, fallback) {
        (Some((total, important, immediate)), fb) => {
            let total = total.or_else(|| fb.map(|(t, _)| t))?;
            let immediate = immediate.or_else(|| fb.map(|(_, f)| f)).unwrap_or(0);
            let available = important.unwrap_or(immediate).max(immediate).min(total);
            Some(DiskSpace {
                total,
                available,
                immediate,
            })
        }
        (None, Some((total, immediate))) => Some(DiskSpace {
            total,
            available: immediate,
            immediate,
        }),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn host_bundle_ids_strips_updater_and_helper_suffixes_without_mangling_app_ids() {
        use super::host_bundle_ids;
        assert_eq!(
            host_bundle_ids("com.microsoft.VSCode.ShipIt"),
            vec!["com.microsoft.VSCode.ShipIt", "com.microsoft.VSCode"]
        );
        assert_eq!(
            host_bundle_ids("com.example.App.Helper.Renderer"),
            vec![
                "com.example.App.Helper.Renderer",
                "com.example.App.Helper",
                "com.example.App",
            ]
        );
        assert_eq!(
            host_bundle_ids("dev.tidofixture.sample.beta"),
            vec!["dev.tidofixture.sample.beta"]
        );
        assert!(host_bundle_ids("").is_empty());
    }

    #[test]
    fn native_trash_round_trip_for_own_fixture() {
        use super::*;
        objc2::rc::autoreleasepool(|_| {
            let dir = std::env::temp_dir().join(format!("tido-round-trip-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let file = dir.join(format!("tido-empty-test-{}.txt", std::process::id()));
            std::fs::write(&file, b"Tido isolated Trash test").unwrap();
            let url = NSURL::fileURLWithPath(&NSString::from_str(file.to_str().unwrap()));
            let mut result = None;
            NSFileManager::defaultManager()
                .trashItemAtURL_resultingItemURL_error(&url, Some(&mut result))
                .unwrap();
            let destination = result.unwrap().path().unwrap().to_string();
            assert!(!file.exists());
            assert_eq!(
                std::fs::read(&destination).unwrap(),
                b"Tido isolated Trash test"
            );
            std::fs::rename(destination, &file).unwrap();
            std::fs::remove_file(file).unwrap();
            std::fs::remove_dir(dir).unwrap();
        })
    }
}
