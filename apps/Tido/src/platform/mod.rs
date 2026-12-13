use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSRunningApplication, NSWorkspace};
use objc2_foundation::{
    NSData, NSDictionary, NSFileManager, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString, NSURL,
};
use std::{io::Read, os::unix::fs::OpenOptionsExt, path::Path};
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
pub fn running(id: &str) -> bool {
    !id.is_empty()
        && !NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(id))
            .is_empty()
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
pub fn disk(p: &Path) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: statvfs fills the struct on success and c is a terminated path.
    if unsafe { libc::statvfs(c.as_ptr(), s.as_mut_ptr()) } != 0 {
        return None;
    }
    let s = unsafe { s.assume_init() };
    Some((
        s.f_blocks as u64 * s.f_frsize,
        s.f_bavail as u64 * s.f_frsize,
    ))
}

#[cfg(test)]
mod tests {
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
