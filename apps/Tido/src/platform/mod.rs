pub mod telemetry;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSRunningApplication, NSWorkspace};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSFileManager, NSNumber, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString, NSURL, NSURLVolumeAvailableCapacityForImportantUsageKey,
    NSURLVolumeAvailableCapacityKey, NSURLVolumeTotalCapacityKey,
};
use std::{
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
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

// The UI polls this counter on quit. No new command may spawn once shutdown starts.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static COMMANDS: AtomicUsize = AtomicUsize::new(0);
struct CommandGuard;
impl Drop for CommandGuard {
    fn drop(&mut self) {
        COMMANDS.fetch_sub(1, SeqCst);
    }
}
pub fn stop_commands() -> bool {
    SHUTDOWN.store(true, SeqCst);
    COMMANDS.load(SeqCst) == 0
}

fn nonblocking(fd: libc::c_int) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn drain(pipe: &mut impl Read, bytes: &mut Vec<u8>) -> Result<bool, String> {
    let mut buf = [0u8; 16384];
    // Bound each turn as well as total output so a noisy child cannot starve cancellation.
    for _ in 0..8 {
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) if bytes.len() + n <= 4 * 1024 * 1024 => bytes.extend_from_slice(&buf[..n]),
            Ok(_) => return Err("output limit exceeded".into()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                break;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(false)
}

/// Drain both pipes without blocking. Keep the group leader unreaped until EOF
/// so even a grandchild holding a pipe cannot outlive the deadline or reuse the PGID.
pub fn run_cmd_bounded(
    bin: &str,
    args: &[&str],
    timeout: Duration,
    prog: Option<&crate::core::Progress>,
) -> Result<Output, String> {
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    COMMANDS.fetch_add(1, SeqCst);
    let _guard = CommandGuard;
    if !bin.starts_with('/') {
        return Err("binary path must be absolute".into());
    }
    let cancelled = || SHUTDOWN.load(SeqCst) || prog.is_some_and(crate::core::Progress::stop);
    if cancelled() {
        return Err("cancelled".into());
    }
    let start = Instant::now();
    let mut child = Command::new(bin)
        .args(args)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let mut out = child.stdout.take().ok_or("stdout")?;
        let mut err = child.stderr.take().ok_or("stderr")?;
        nonblocking(out.as_raw_fd())?;
        nonblocking(err.as_raw_fd())?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        loop {
            let before = stdout.len() + stderr.len();
            let closed = drain(&mut out, &mut stdout)? & drain(&mut err, &mut stderr)?;
            if closed && let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            if cancelled() {
                return Err("cancelled".into());
            }
            if start.elapsed() >= timeout {
                return Err("timeout".into());
            }
            if before == stdout.len() + stderr.len() {
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    })();
    if result.is_err() {
        let group = child.id() as i32;
        if group > 1 {
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn drain_streaming(
    pipe: &mut impl Read,
    bytes: &mut Vec<u8>,
    line_buf: &mut Vec<u8>,
    limit: usize,
    on_line: &mut impl FnMut(&str),
) -> Result<bool, String> {
    let mut buf = [0u8; 16384];
    for _ in 0..8 {
        match pipe.read(&mut buf) {
            Ok(0) => {
                if !line_buf.is_empty() {
                    let text = String::from_utf8_lossy(line_buf);
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        on_line(trimmed);
                    }
                    line_buf.clear();
                }
                return Ok(true);
            }
            Ok(n) if bytes.len() + n <= limit => {
                let chunk = &buf[..n];
                bytes.extend_from_slice(chunk);
                for &b in chunk {
                    if b == b'\n' || b == b'\r' {
                        if !line_buf.is_empty() {
                            let text = String::from_utf8_lossy(line_buf);
                            let trimmed = text.trim();
                            if !trimmed.is_empty() {
                                on_line(trimmed);
                            }
                            line_buf.clear();
                        }
                    } else if line_buf.len() < 1024 {
                        line_buf.push(b);
                    }
                }
            }
            Ok(_) => return Err("output limit exceeded".into()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                break;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(false)
}

/// Execute an absolute-path binary with explicit env vars, bounded output (8 MiB),
/// process-group cancellation/timeout, and live line callbacks from stdout/stderr.
pub fn run_cmd_streaming_env(
    bin: &str,
    args: &[&str],
    envs: &[(&str, &str)],
    timeout: Duration,
    prog: Option<&crate::core::Progress>,
    mut on_line: impl FnMut(&str),
) -> Result<Output, String> {
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    COMMANDS.fetch_add(1, SeqCst);
    let _guard = CommandGuard;
    if !bin.starts_with('/') {
        return Err("binary path must be absolute".into());
    }
    let cancelled = || SHUTDOWN.load(SeqCst) || prog.is_some_and(crate::core::Progress::stop);
    if cancelled() {
        return Err("cancelled".into());
    }
    let start = Instant::now();
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .envs(envs.iter().copied())
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let result = (|| {
        const LIMIT: usize = 8 * 1024 * 1024;
        let mut out = child.stdout.take().ok_or("stdout")?;
        let mut err = child.stderr.take().ok_or("stderr")?;
        nonblocking(out.as_raw_fd())?;
        nonblocking(err.as_raw_fd())?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut out_line = Vec::new();
        let mut err_line = Vec::new();
        loop {
            let before = stdout.len() + stderr.len();
            let out_done =
                drain_streaming(&mut out, &mut stdout, &mut out_line, LIMIT, &mut on_line)?;
            let err_done =
                drain_streaming(&mut err, &mut stderr, &mut err_line, LIMIT, &mut on_line)?;
            if out_done
                && err_done
                && let Some(status) = child.try_wait().map_err(|e| e.to_string())?
            {
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            if cancelled() {
                return Err("cancelled".into());
            }
            if start.elapsed() >= timeout {
                return Err("timeout".into());
            }
            if before == stdout.len() + stderr.len() {
                std::thread::sleep(Duration::from_millis(12));
            }
        }
    })();
    if result.is_err() {
        let group = child.id() as i32;
        if group > 1 {
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

/// Match an exact path, including files still mapped after close(2). The query
/// does not descend into directories or establish that all processes are visible.
pub(crate) fn path_in_use(path: &Path) -> Option<bool> {
    const PROC_ALL_PIDS: u32 = 1;
    unsafe extern "C" {
        fn proc_listpidspath(
            kind: u32,
            info: u32,
            path: *const libc::c_char,
            flags: u32,
            buffer: *mut libc::c_void,
            bytes: libc::c_int,
        ) -> libc::c_int;
    }
    if !path.is_absolute() {
        return None;
    }
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // Any hit suffices, even if more processes reference the file than fit.
    let mut pids = [0 as libc::pid_t; 16];
    let capacity = size_of_val(&pids) as libc::c_int;
    // SAFETY: path is NUL-terminated and the output is a writable, aligned array
    // whose byte length is passed to libproc. Neither pointer escapes this call.
    let bytes = unsafe {
        proc_listpidspath(
            PROC_ALL_PIDS,
            0,
            path.as_ptr(),
            0,
            pids.as_mut_ptr().cast(),
            capacity,
        )
    };
    match bytes {
        0 => Some(false),
        n if n > 0 && n <= capacity && n % size_of::<libc::pid_t>() as i32 == 0 => Some(true),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountedDiskImage {
    pub image_path: PathBuf,
    pub mounts: Vec<(PathBuf, PathBuf)>,
}

pub fn image_path(p: &Path) -> bool {
    p.extension().is_some_and(|e| {
        [
            "dmg",
            "iso",
            "cdr",
            "sparseimage",
            "sparsebundle",
            "backupbundle",
            "img",
            "dmgpart",
        ]
        .iter()
        .any(|ext| e.eq_ignore_ascii_case(ext))
    })
}

/// None includes partial/malformed inventories. Only a valid empty array is "none attached".
pub fn mounted_disk_images_detailed(prog: &crate::core::Progress) -> Option<Vec<MountedDiskImage>> {
    let out = run_cmd_bounded(
        "/usr/bin/hdiutil",
        &["info", "-plist"],
        Duration::from_secs(5),
        Some(prog),
    )
    .ok()?;
    if !out.status.success() || prog.stop() {
        return None;
    }
    parse_images(&out.stdout)
}

fn parse_images(bytes: &[u8]) -> Option<Vec<MountedDiskImage>> {
    objc2::rc::autoreleasepool(|_| {
        let obj = unsafe {
            NSPropertyListSerialization::propertyListWithData_options_format_error(
                &NSData::with_bytes(bytes),
                NSPropertyListMutabilityOptions::Immutable,
                std::ptr::null_mut(),
            )
        }
        .ok()?;
        let dict = obj.downcast::<NSDictionary>().ok()?;
        let images = dict
            .objectForKey(&NSString::from_str("images"))?
            .downcast::<NSArray>()
            .ok()?;
        let mut out = Vec::new();
        for i in 0..images.count() {
            let entry = images.objectAtIndex(i).downcast::<NSDictionary>().ok()?;
            let raw = entry
                .objectForKey(&NSString::from_str("image-path"))?
                .downcast::<NSString>()
                .ok()?;
            let image_path = PathBuf::from(raw.to_string());
            if !image_path.is_absolute() {
                return None;
            }
            let image_path = image_path.canonicalize().unwrap_or(image_path);
            let entities = entry
                .objectForKey(&NSString::from_str("system-entities"))?
                .downcast::<NSArray>()
                .ok()?;
            let mut mounts = Vec::new();
            for j in 0..entities.count() {
                let entity = entities.objectAtIndex(j).downcast::<NSDictionary>().ok()?;
                let Some(mp) = entity.objectForKey(&NSString::from_str("mount-point")) else {
                    continue;
                };
                let mp = PathBuf::from(mp.downcast::<NSString>().ok()?.to_string());
                let device = entity
                    .objectForKey(&NSString::from_str("dev-entry"))?
                    .downcast::<NSString>()
                    .ok()?
                    .to_string();
                let suffix = device.strip_prefix("/dev/disk")?;
                if !mp.is_absolute()
                    || suffix.is_empty()
                    || !suffix.bytes().all(|b| b.is_ascii_digit() || b == b's')
                {
                    return None;
                }
                mounts.push((mp, device.into()));
            }
            out.push(MountedDiskImage { image_path, mounts });
        }
        Some(out)
    })
}

#[cfg(test)]
#[test]
fn malformed_image_inventory_is_not_an_empty_inventory() {
    assert!(parse_images(b"not plist").is_none());
    assert!(
        parse_images(b"<plist><dict><key>images</key><array><dict/></array></dict></plist>")
            .is_none()
    );
    assert!(
        parse_images(b"<plist><dict><key>images</key><array/></dict></plist>")
            .unwrap()
            .is_empty()
    );
    let fixture=b"<plist><dict><key>images</key><array><dict><key>image-path</key><string>/fixture.dmg</string><key>system-entities</key><array><dict><key>mount-point</key><string>/Volumes/Fixture</string><key>dev-entry</key><string>/dev/disk42s1</string></dict></array></dict></array></dict></plist>";
    assert_eq!(
        parse_images(fixture).unwrap()[0].mounts[0].1,
        Path::new("/dev/disk42s1")
    );
}

/// Strictly read-only, bounded measurement of `~/.Trash` item count and allocated bytes.
/// Returns `None` if `.Trash` is inaccessible (e.g. without Full Disk Access).
pub fn trash_size_bytes(home: &Path) -> Option<(usize, u64)> {
    use std::os::macos::fs::MetadataExt as MacMeta;
    let trash_dir = home.join(".Trash");
    let rd = std::fs::read_dir(&trash_dir).ok()?;
    let mut top_items = 0usize;
    let mut total_bytes = 0u64;
    let mut entries_seen = 0usize;
    const MAX_ENTRIES: usize = 10_000;
    const MAX_DEPTH: usize = 3;

    let mut stack: Vec<(PathBuf, usize)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name();
        if name == ".DS_Store" {
            continue;
        }
        let p = entry.path();
        let Ok(meta) = p.symlink_metadata() else {
            continue;
        };
        if meta.is_symlink() || crate::core::scan::cloud(&meta) {
            continue;
        }
        top_items += 1;
        entries_seen += 1;
        if meta.is_file() {
            total_bytes = total_bytes.saturating_add(meta.st_blocks().saturating_mul(512));
        } else if meta.is_dir() {
            stack.push((p, 1));
        }
        if entries_seen >= MAX_ENTRIES {
            return Some((top_items, total_bytes));
        }
    }

    while let Some((dir, depth)) = stack.pop() {
        if entries_seen >= MAX_ENTRIES {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if entries_seen >= MAX_ENTRIES {
                break;
            }
            let p = entry.path();
            let Ok(meta) = p.symlink_metadata() else {
                continue;
            };
            if meta.is_symlink() || crate::core::scan::cloud(&meta) {
                continue;
            }
            entries_seen += 1;
            if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.st_blocks().saturating_mul(512));
            } else if meta.is_dir() && depth < MAX_DEPTH {
                stack.push((p, depth + 1));
            }
        }
    }
    Some((top_items, total_bytes))
}
pub fn trash(p: &Path) -> Result<(), String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(p.to_str().ok_or("UTF-8")?));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| e.localizedDescription().to_string())
}

/// Permanently deletes a single verified file or directory without moving it to Trash.
/// Always rejects root paths, symlinked ancestors, and symlinks themselves.
pub fn remove_permanently(p: &Path) -> Result<(), String> {
    if p.parent().is_none() || !crate::core::exact(p) {
        return Err("refusing to permanently delete invalid or symlinked path".into());
    }
    let meta = p.symlink_metadata().map_err(|e| e.to_string())?;
    if meta.is_symlink() {
        return Err("refusing to permanently delete symlink".into());
    }
    if meta.is_dir() {
        std::fs::remove_dir_all(p).map_err(|e| e.to_string())
    } else {
        std::fs::remove_file(p).map_err(|e| e.to_string())
    }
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
    fn bounds_descendant_pipes_output_and_inflight_cancellation() {
        use super::*;
        let start = Instant::now();
        let timed = run_cmd_bounded(
            "/bin/sh",
            &["-c", "sleep 10 & exit 0"],
            Duration::from_millis(100),
            None,
        );
        assert_eq!(timed.unwrap_err(), "timeout");
        let noisy = run_cmd_bounded("/usr/bin/yes", &["fixture"], Duration::from_secs(4), None);
        assert_eq!(noisy.unwrap_err(), "output limit exceeded");
        let prog = crate::core::Progress::default();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(60));
                prog.cancel();
            });
            let cancelled = run_cmd_bounded(
                "/bin/sh",
                &["-c", "sleep 10 & wait"],
                Duration::from_secs(5),
                Some(&prog),
            );
            assert_eq!(cancelled.unwrap_err(), "cancelled");
        });
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn run_cmd_bounded_enforces_absolute_path_timeout_and_trash_size() {
        use super::*;
        assert!(run_cmd_bounded("echo", &["hi"], Duration::from_secs(1), None).is_err());
        let ok = run_cmd_bounded("/bin/echo", &["tido"], Duration::from_secs(2), None).unwrap();
        assert!(ok.status.success());
        assert_eq!(String::from_utf8_lossy(&ok.stdout).trim(), "tido");
        let timed = run_cmd_bounded("/bin/sleep", &["5"], Duration::from_millis(80), None);
        assert_eq!(timed.unwrap_err(), "timeout");

        let home = std::env::temp_dir().join(format!("tido-trash-sz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".Trash/sub")).unwrap();
        std::fs::write(home.join(".Trash/a.bin"), vec![1u8; 4096]).unwrap();
        std::fs::write(home.join(".Trash/sub/b.bin"), vec![2u8; 4096]).unwrap();
        let (count, bytes) = trash_size_bytes(&home).unwrap();
        assert_eq!(count, 2);
        assert!(bytes >= 4096);
        let _ = std::fs::remove_dir_all(&home);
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

    #[test]
    fn remove_permanently_deletes_fixtures_and_refuses_symlinks() {
        use super::*;
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-perm-rm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nested/sub")).unwrap();
        let file = dir.join("single.txt");
        std::fs::write(&file, b"bye").unwrap();
        let target = dir.join("keep.txt");
        std::fs::write(&target, b"stay").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        std::fs::write(dir.join("nested/sub/item.bin"), vec![7u8; 32]).unwrap();

        assert!(remove_permanently(&link).is_err());
        assert!(target.exists());
        assert!(link.symlink_metadata().is_ok());

        remove_permanently(&file).unwrap();
        assert!(!file.exists());

        remove_permanently(&dir.join("nested")).unwrap();
        assert!(!dir.join("nested").exists());
        assert!(target.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_env_passes_vars_emits_lines_and_cancels() {
        use super::{Duration, run_cmd_streaming_env};
        use std::sync::Arc;
        let mut seen = Vec::new();
        let out = run_cmd_streaming_env(
            "/bin/sh",
            &[
                "-c",
                "printf 'first\\n'; printf 'val=%s\\n' \"$TIDO_BREW_TEST\"",
            ],
            &[("TIDO_BREW_TEST", "ok42")],
            Duration::from_secs(5),
            None,
            |line| seen.push(line.to_owned()),
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(seen, vec!["first", "val=ok42"]);

        let prog = Arc::new(crate::core::Progress::default());
        let stopper = Arc::clone(&prog);
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            stopper.cancel();
        });
        let res = run_cmd_streaming_env(
            "/bin/sh",
            &["-c", "echo starting; sleep 5; echo done"],
            &[],
            Duration::from_secs(5),
            Some(&prog),
            |_| {},
        );
        killer.join().unwrap();
        assert_eq!(res.unwrap_err(), "cancelled");
    }
}
