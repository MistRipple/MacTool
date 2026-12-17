//! CoreServices feeds a bounded, coalescing inbox owned by the index coordinator.
use super::{scanner::permits_dir, volumes::is_path_excluded};
use crate::core::changes::{DirtyDirs, Gap, Gaps, MAX_PENDING};
use crate::core::config::frequent_exclusions;
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSString};
use std::ffi::{CStr, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type FSEventStreamRef = *mut c_void;
type ConstFSEventStreamRef = *const c_void;
type FSEventStreamEventId = u64;
type FSEventStreamCreateFlags = u32;
type FSEventStreamEventFlags = u32;
type DispatchQueueRef = *mut c_void;

const K_FS_EVENT_STREAM_EVENT_ID_SINCE_NOW: u64 = 0xFFFF_FFFF_FFFF_FFFF;
const K_FS_EVENT_STREAM_CREATE_FLAG_WATCH_ROOT: u32 = 0x0000_0004;
const K_FS_EVENT_STREAM_CREATE_FLAG_IGNORE_SELF: u32 = 0x0000_0008;
const K_FS_EVENT_STREAM_CREATE_FLAG_FILE_EVENTS: u32 = 0x0000_0010;

const K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUBDIRS: u32 = 0x0000_0001;
// A stream-wide loss invalidates the cursor even if the first path
// reported happens to be in the exclusion set.
const USER_DROPPED: u32 = 0x2;
const KERNEL_DROPPED: u32 = 0x4;
const IDS_WRAPPED: u32 = 0x8;

fn stream_gap(flags: u32) -> Option<Gap> {
    if flags & IDS_WRAPPED != 0 {
        Some(Gap::IdsWrapped)
    } else if flags & KERNEL_DROPPED != 0 {
        Some(Gap::KernelDropped)
    } else if flags & USER_DROPPED != 0 {
        Some(Gap::UserDropped)
    } else {
        None
    }
}
const K_FS_EVENT_STREAM_EVENT_FLAG_ROOT_CHANGED: u32 = 0x0000_0020;
const K_FS_EVENT_STREAM_EVENT_FLAG_MOUNT: u32 = 0x0000_0040;
const K_FS_EVENT_STREAM_EVENT_FLAG_UNMOUNT: u32 = 0x0000_0080;
const K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_CREATED: u32 = 0x0000_0100;
const K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_REMOVED: u32 = 0x0000_0200;
const K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_RENAMED: u32 = 0x0000_0800;
const K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_MODIFIED: u32 = 0x0000_1000;
const K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_IS_DIR: u32 = 0x0002_0000;
const ITEM_METADATA: u32 = 0x400 | 0x8000;
const RELEVANT_EVENT_MASK: u32 = K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUBDIRS
    | K_FS_EVENT_STREAM_EVENT_FLAG_ROOT_CHANGED
    | K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_CREATED
    | K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_REMOVED
    | K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_RENAMED
    | K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_MODIFIED
    | ITEM_METADATA;

#[repr(C)]
struct FSEventStreamContext {
    version: isize,
    info: *mut c_void,
    retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: Option<extern "C" fn(*const c_void) -> *const c_void>,
}

type FSEventStreamCallback = unsafe extern "C" fn(
    stream_ref: ConstFSEventStreamRef,
    client_callback_info: *mut c_void,
    num_events: usize,
    event_paths: *mut c_void,
    event_flags: *const FSEventStreamEventFlags,
    event_ids: *const FSEventStreamEventId,
);

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventsGetCurrentEventId() -> FSEventStreamEventId;
    fn FSEventStreamCreate(
        allocator: *const c_void,
        callback: FSEventStreamCallback,
        context: *mut FSEventStreamContext,
        paths_to_watch: *const c_void,
        since_when: FSEventStreamEventId,
        latency: f64,
        flags: FSEventStreamCreateFlags,
    ) -> FSEventStreamRef;
    fn FSEventStreamSetExclusionPaths(stream: FSEventStreamRef, paths: *const c_void) -> u8;
    fn FSEventStreamSetDispatchQueue(stream_ref: FSEventStreamRef, q: DispatchQueueRef);
    fn FSEventStreamStart(stream_ref: FSEventStreamRef) -> bool;
    fn FSEventStreamStop(stream_ref: FSEventStreamRef);
    fn FSEventStreamInvalidate(stream_ref: FSEventStreamRef);
    fn FSEventStreamRelease(stream_ref: FSEventStreamRef);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const libc::c_char, attr: *const c_void) -> DispatchQueueRef;
    fn dispatch_release(object: *mut c_void);

}

/// Returns the system-wide current `FSEvents` event ID (recorded before an initial scan).
pub fn current_event_id() -> u64 {
    unsafe { FSEventsGetCurrentEventId() }
}

#[derive(Debug, Default)]
pub struct Changes {
    pub dirs: DirtyDirs,
    pub max_event_id: u64,
    pub topology: bool,
    pub root_changed: bool,
    pub gaps: Gaps,
}

struct CallbackBox {
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    on_batch: Box<dyn Fn(Changes) + Send + Sync>,
}
impl CallbackBox {
    fn collect(&self, change: &mut Changes, path: &Path, flag: u32) {
        let root_changed = flag & K_FS_EVENT_STREAM_EVENT_FLAG_ROOT_CHANGED != 0;
        if root_changed {
            change.root_changed = true;
            change.topology = true;
        }
        if let Some(reason) = stream_gap(flag) {
            change.gaps.stream = Some(reason);
            return;
        }
        if is_path_excluded(path, &self.excluded) {
            return;
        }
        if flag & (K_FS_EVENT_STREAM_EVENT_FLAG_MOUNT | K_FS_EVENT_STREAM_EVENT_FLAG_UNMOUNT) != 0
            && (path.starts_with("/Volumes") || self.roots.iter().any(|root| root == path))
        {
            change.topology = true;
        }
        if flag != 0 && flag & RELEVANT_EVENT_MASK == 0 {
            return;
        }
        let allowed = |p: &Path| {
            self.roots
                .iter()
                .any(|root| permits_dir(p, root, &self.excluded))
        };
        let tree = flag & K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUBDIRS != 0;
        if tree && self.roots.iter().any(|root| root == path) {
            change.gaps.roots.insert(path.to_owned());
            return;
        }
        // Hierarchically coalesced events cover the indicated subtree, not
        // sibling directories on the rest of the volume.
        if tree && allowed(path) {
            change.dirs.subtree(path);
        } else if flag & K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_IS_DIR != 0 && allowed(path) {
            change.dirs.mark(path, None);
        }
        if let Some(parent) = path.parent()
            && allowed(parent)
        {
            change
                .dirs
                .mark(parent, path.file_name().and_then(|s| s.to_str()));
        }
        if change.dirs.len() > MAX_PENDING {
            change.gaps.stream = Some(Gap::QueueLimit);
        }
    }
}

extern "C" fn retain_context(ptr: *const c_void) -> *const c_void {
    // FSEventStream owns a reference until the last queued callback is released.
    unsafe { Arc::increment_strong_count(ptr.cast::<CallbackBox>()) };
    ptr
}
extern "C" fn release_context(ptr: *const c_void) {
    unsafe { Arc::decrement_strong_count(ptr.cast::<CallbackBox>()) };
}

unsafe extern "C" fn fs_callback(
    _stream_ref: ConstFSEventStreamRef,
    info: *mut c_void,
    num_events: usize,
    event_paths: *mut c_void,
    event_flags: *const FSEventStreamEventFlags,
    event_ids: *const FSEventStreamEventId,
) {
    if info.is_null() || event_paths.is_null() || num_events == 0 {
        return;
    }
    let ctx = unsafe { &*(info as *const CallbackBox) };
    let paths_ptr = event_paths as *const *const libc::c_char;
    let mut change = Changes::default();
    for i in 0..num_events {
        let flag = unsafe { *event_flags.add(i) };
        let eid = unsafe { *event_ids.add(i) };
        change.max_event_id = change.max_event_id.max(eid);
        let ptr = unsafe { *paths_ptr.add(i) };
        let raw = if ptr.is_null() {
            None
        } else {
            unsafe { CStr::from_ptr(ptr) }.to_str().ok()
        };
        if let Some(raw) = raw {
            ctx.collect(&mut change, Path::new(raw), flag);
        } else {
            change.gaps.stream = stream_gap(flag).or_else(|| {
                (flag & K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUBDIRS != 0).then_some(Gap::Stream)
            });
            change.root_changed |= flag & K_FS_EVENT_STREAM_EVENT_FLAG_ROOT_CHANGED != 0;
            change.topology |= change.root_changed;
        }
        if change.gaps.stream.is_some() {
            change.dirs = DirtyDirs::default();
            break;
        }
    }
    if !change.gaps.is_empty() || change.topology || !change.dirs.is_empty() {
        (ctx.on_batch)(change);
    }
}

pub struct FsEventsWatcher {
    stream: FSEventStreamRef,
    queue: DispatchQueueRef,
    context: Arc<CallbackBox>,
}
impl FsEventsWatcher {
    pub fn monitors(&self, roots: &[PathBuf], excluded: &[PathBuf]) -> bool {
        self.context.roots == roots && self.context.excluded == excluded
    }

    pub fn start(
        watch_roots: &[PathBuf],
        excluded: &[PathBuf],
        since_event_id: Option<u64>,
        on_batch: impl Fn(Changes) + Send + Sync + 'static,
    ) -> Option<Self> {
        if watch_roots.is_empty() {
            return None;
        }
        let ns_strings: Vec<Retained<NSString>> = watch_roots
            .iter()
            .map(|p| NSString::from_str(&p.to_string_lossy()))
            .collect();
        let paths_array = NSArray::from_retained_slice(&ns_strings);

        let cb = Arc::new(CallbackBox {
            roots: watch_roots.to_owned(),
            excluded: excluded.to_owned(),
            on_batch: Box::new(on_batch),
        });
        let mut context = FSEventStreamContext {
            version: 0,
            info: Arc::as_ptr(&cb).cast_mut().cast(),
            retain: Some(retain_context),
            release: Some(release_context),
            copy_description: None,
        };
        let since = since_event_id
            .filter(|&id| id > 0)
            .unwrap_or(K_FS_EVENT_STREAM_EVENT_ID_SINCE_NOW);
        // Omit `NO_DEFER` and set 1.2s kernel latency so macOS coalesces background bursts in the
        // kernel without waking Sifto on every single write.
        let flags = K_FS_EVENT_STREAM_CREATE_FLAG_WATCH_ROOT
            | K_FS_EVENT_STREAM_CREATE_FLAG_IGNORE_SELF
            | K_FS_EVENT_STREAM_CREATE_FLAG_FILE_EVENTS;

        let stream = unsafe {
            FSEventStreamCreate(
                std::ptr::null(),
                fs_callback,
                &mut context,
                Retained::as_ptr(&paths_array).cast::<c_void>(),
                since,
                1.2,
                flags,
            )
        };
        if stream.is_null() {
            return None;
        }
        // This is a wakeup optimization. The callback enforces the entire
        // policy even on replay, including paths the kernel cannot exclude.
        let quiet: Vec<_> = frequent_exclusions()
            .into_iter()
            .filter(|dir| {
                excluded.contains(dir)
                    && watch_roots
                        .iter()
                        .any(|root| dir != root && dir.starts_with(root))
            })
            .filter_map(|dir| dir.to_str().map(NSString::from_str))
            .take(8)
            .collect();
        if !quiet.is_empty() {
            let array = NSArray::from_retained_slice(&quiet);
            unsafe {
                FSEventStreamSetExclusionPaths(stream, Retained::as_ptr(&array).cast());
            }
        }
        let label = std::ffi::CString::new("dev.sifto.app.fsevents").unwrap();
        let queue = unsafe { dispatch_queue_create(label.as_ptr(), std::ptr::null()) };
        unsafe {
            FSEventStreamSetDispatchQueue(stream, queue);
            if !FSEventStreamStart(stream) {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                dispatch_release(queue);
                return None;
            }
        }

        Some(Self {
            stream,
            queue,
            context: cb,
        })
    }
}

impl Drop for FsEventsWatcher {
    fn drop(&mut self) {
        unsafe {
            if !self.stream.is_null() {
                FSEventStreamStop(self.stream);
                FSEventStreamInvalidate(self.stream);
                FSEventStreamRelease(self.stream);
                self.stream = std::ptr::null_mut();
            }
            if !self.queue.is_null() {
                dispatch_release(self.queue);
                self.queue = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn excluded_event_storm_does_not_consume_the_recovery_budget() {
        let ctx = CallbackBox {
            roots: vec!["/".into()],
            excluded: vec!["/hot".into()],
            on_batch: Box::new(|_| unreachable!()),
        };
        let mut change = Changes::default();
        let file = K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_MODIFIED;
        let dir = K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_IS_DIR | file;
        for i in 0..=MAX_PENDING {
            ctx.collect(&mut change, Path::new(&format!("/hot/d{i}/log")), file);
        }
        ctx.collect(&mut change, Path::new("/hot"), dir);
        ctx.collect(
            &mut change,
            Path::new("/hot/d1"),
            K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUBDIRS,
        );
        ctx.collect(
            &mut change,
            Path::new("/hot/d1"),
            K_FS_EVENT_STREAM_EVENT_FLAG_MOUNT,
        );
        ctx.collect(&mut change, Path::new("/Users/me/.git/objects/log"), file);
        ctx.collect(
            &mut change,
            Path::new("/Applications/Sample.app/Contents/Info.plist"),
            file,
        );
        assert!(change.gaps.is_empty() && !change.topology && change.dirs.is_empty());
        ctx.collect(&mut change, Path::new("/Applications/Sample.app"), dir);
        ctx.collect(&mut change, Path::new("/hotter/real"), file);
        assert_eq!(
            change.dirs.paths().cloned().collect::<Vec<_>>(),
            vec![PathBuf::from("/Applications"), PathBuf::from("/hotter")]
        );
        ctx.collect(
            &mut change,
            Path::new("/Volumes/External"),
            K_FS_EVENT_STREAM_EVENT_FLAG_UNMOUNT,
        );
        assert!(change.topology);
        ctx.collect(&mut change, Path::new("/hot"), KERNEL_DROPPED);
        assert_eq!(change.gaps.stream, Some(Gap::KernelDropped));
        assert_eq!(stream_gap(USER_DROPPED), Some(Gap::UserDropped));
        assert_eq!(stream_gap(IDS_WRAPPED), Some(Gap::IdsWrapped));
    }

    #[test]
    fn local_coalescing_does_not_invalidate_an_entire_volume() {
        let ctx = CallbackBox {
            roots: vec!["/".into()],
            excluded: Vec::new(),
            on_batch: Box::new(|_| unreachable!()),
        };
        let mut change = Changes::default();
        ctx.collect(
            &mut change,
            Path::new("/Users/me"),
            K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUBDIRS,
        );
        assert!(change.gaps.is_empty());
        assert_eq!(
            change.dirs.by_dir[Path::new("/Users/me")],
            crate::core::changes::Scope::Subtree
        );
        ctx.collect(
            &mut change,
            Path::new("/"),
            K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUBDIRS,
        );
        assert_eq!(change.gaps.for_mount(Path::new("/")), Some(Gap::Root));
        assert_eq!(change.gaps.for_mount(Path::new("/Volumes/other")), None);
    }

    #[test]
    fn a_lost_external_root_preserves_unrelated_changes_in_the_same_callback() {
        let ctx = CallbackBox {
            roots: vec!["/".into(), "/Volumes/usb".into()],
            excluded: Vec::new(),
            on_batch: Box::new(|_| unreachable!()),
        };
        let mut change = Changes::default();
        ctx.collect(
            &mut change,
            Path::new("/Volumes/usb"),
            K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUBDIRS,
        );
        ctx.collect(
            &mut change,
            Path::new("/docs/new"),
            K_FS_EVENT_STREAM_EVENT_FLAG_ITEM_CREATED,
        );
        assert_eq!(change.gaps.for_mount(Path::new("/")), None);
        assert_eq!(
            change.gaps.for_mount(Path::new("/Volumes/usb")),
            Some(Gap::Root)
        );
        assert!(change.dirs.by_dir.contains_key(Path::new("/docs")));
    }
}
