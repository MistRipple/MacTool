//! Native macOS file actions: open, reveal in Finder, copy path/file, auto-detected terminal
//! launcher (iTerm2 / Ghostty / Warp / Terminal), verified Trash via `NSFileManager`, and native
//! `QLPreviewPanel` Quick Look integration.

use std::cell::RefCell;
use std::path::Path;

use mistkit::filesystem::Identity;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSArray, NSFileManager, NSObject, NSObjectProtocol, NSString, NSURL};

#[link(name = "QuickLookUI", kind = "framework")]
unsafe extern "C" {}

/// Opens a file or folder with macOS's default application.
pub fn open_default(path: &Path) -> bool {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().openURL(&url)
}

/// Reveals and selects `path` in Finder.
pub fn reveal_in_finder(path: &Path) -> bool {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let arr = NSArray::from_retained_slice(&[url]);
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&arr);
    true
}

/// Copies the POSIX path string to the general pasteboard.
pub fn copy_path(path: &Path) -> bool {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let s = NSString::from_str(&path.to_string_lossy());
    pb.setString_forType(&s, unsafe { NSPasteboardTypeString })
}

/// Copies the native file URL object to the general pasteboard (pasteable into Finder, WeChat,
/// Mail, etc.).
pub fn copy_file_url(path: &Path) -> bool {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let Some(abs) = url.absoluteString() else {
        return false;
    };
    let ok_url = pb.setString_forType(&abs, unsafe { NSPasteboardTypeFileURL });
    let _ = pb.setString_forType(&NSString::from_str(&path.to_string_lossy()), unsafe {
        NSPasteboardTypeString
    });
    ok_url
}

#[derive(Debug, Clone, Copy)]
pub struct DetectedTerminal {
    pub name: &'static str,
    pub bundle_id: &'static str,
}

const TERMINAL_CANDIDATES: [DetectedTerminal; 4] = [
    DetectedTerminal {
        name: "iTerm2",
        bundle_id: "com.googlecode.iterm2",
    },
    DetectedTerminal {
        name: "Ghostty",
        bundle_id: "com.mitchellh.ghostty",
    },
    DetectedTerminal {
        name: "Warp",
        bundle_id: "dev.warp.Warp-Stable",
    },
    DetectedTerminal {
        name: "Terminal",
        bundle_id: "com.apple.Terminal",
    },
];

/// Detects the preferred installed macOS terminal (iTerm2 -> Ghostty -> Warp -> Terminal).
pub fn detect_preferred_terminal() -> DetectedTerminal {
    let ws = NSWorkspace::sharedWorkspace();
    for cand in TERMINAL_CANDIDATES {
        let bid = NSString::from_str(cand.bundle_id);
        if ws.URLForApplicationWithBundleIdentifier(&bid).is_some() {
            return cand;
        }
    }
    TERMINAL_CANDIDATES[3]
}

/// Opens the directory containing `path` (or `path` itself if it is a directory) in the preferred
/// installed terminal application.
pub fn open_in_terminal(path: &Path, is_dir: bool) -> bool {
    let dir = if is_dir {
        path
    } else {
        match path.parent() {
            Some(p) => p,
            _ => return false,
        }
    };
    let term = detect_preferred_terminal();
    let ws = NSWorkspace::sharedWorkspace();
    let bid = NSString::from_str(term.bundle_id);
    let Some(app_url) = ws.URLForApplicationWithBundleIdentifier(&bid) else {
        return false;
    };
    let dir_url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    let urls = NSArray::from_retained_slice(&[dir_url]);
    let cfg = objc2_app_kit::NSWorkspaceOpenConfiguration::configuration();
    ws.openURLs_withApplicationAtURL_configuration_completionHandler(&urls, &app_url, &cfg, None);
    true
}

use crate::core::model::FileTarget;

impl FileTarget {
    /// Check the indexed identity through a metadata-only descriptor. Do not follow
    /// aliases in ancestor components or fetch cloud-only content for a preview.
    pub fn verify(&self) -> std::io::Result<Identity> {
        use crate::platform::scanner::SF_DATALESS;
        use std::os::{
            macos::fs::MetadataExt as _,
            unix::fs::{MetadataExt as _, OpenOptionsExt},
        };
        let stale = || std::io::Error::other("file identity changed or unavailable");
        if !self.path.is_absolute()
            || self.path.to_str().is_none()
            || self.path.file_name().is_none()
            || self.symlink
            || self.dataless
            || self.id.ino == 0
            || self.id.dev == 0
        {
            return Err(stale());
        }
        let before = Identity::read(&self.path)?;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_EVTONLY | libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .open(&self.path)?;
        let m = f.metadata()?;
        if m.dev() != self.id.dev
            || m.ino() != self.id.ino
            || m.st_flags() & SF_DATALESS != 0
            || !before.matches(&self.path)
        {
            return Err(stale());
        }
        Ok(before)
    }
}

fn checked_move(
    target: &FileTarget,
    expected: Identity,
    perform: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if !target.verify().is_ok_and(|current| current == expected) {
        return Err("file changed since confirmation".into());
    }
    perform()
}

/// NSFileManager accepts a URL, so recheck immediately before handing off.
pub fn trash_verified(target: &FileTarget, expected: Identity) -> Result<(), String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&target.path.to_string_lossy()));
    let fm = NSFileManager::defaultManager();
    checked_move(target, expected, || {
        fm.trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|err| err.localizedDescription().to_string())
    })
}

// ---------------------------------------------------------------------------
// Native macOS Quick Look (`QLPreviewPanel`) Data Source Bridge
// ---------------------------------------------------------------------------

pub struct QuickLookSourceIvars {
    current_url: RefCell<Option<Retained<NSURL>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = QuickLookSourceIvars]
    pub struct SiftoQuickLookSource;

    unsafe impl NSObjectProtocol for SiftoQuickLookSource {}

    impl SiftoQuickLookSource {
        #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
        fn number_of_items(&self, _panel: *mut AnyObject) -> isize {
            isize::from(self.ivars().current_url.borrow().is_some())
        }

        #[unsafe(method(previewPanel:previewItemAtIndex:))]
        fn preview_item_at_index(&self, _panel: *mut AnyObject, index: isize) -> *const AnyObject {
            if index != 0 {
                return std::ptr::null();
            }
            match self.ivars().current_url.borrow().as_ref() {
                Some(url) => Retained::as_ptr(url).cast::<AnyObject>(),
                None => std::ptr::null(),
            }
        }
    }
);

impl SiftoQuickLookSource {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(QuickLookSourceIvars {
            current_url: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    pub fn set_path(&self, path: Option<&Path>) {
        let url = path.map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy())));
        *self.ivars().current_url.borrow_mut() = url;
    }

    /// Toggles the native macOS `QLPreviewPanel` (`Space` key), or updates its active item if
    /// already open.
    pub fn toggle_panel(&self, path: Option<&Path>) {
        let Some(cls) = AnyClass::get(c"QLPreviewPanel") else {
            return;
        };
        let panel: *mut AnyObject = unsafe { msg_send![cls, sharedPreviewPanel] };
        if panel.is_null() {
            return;
        }
        if self.is_visible() {
            self.close_if_visible();
            return;
        }
        self.set_path(path);
        if self.ivars().current_url.borrow().is_none() {
            return;
        }
        let source_ptr: *const AnyObject = (self as *const Self).cast::<AnyObject>();
        let _: () = unsafe { msg_send![panel, setDataSource: source_ptr] };
        let _: () = unsafe { msg_send![panel, reloadData] };
        let _: () =
            unsafe { msg_send![panel, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()] };
    }

    /// Refreshes the open `QLPreviewPanel` when arrow-key selection moves to a different row.
    fn visible_panel(&self) -> Option<*mut AnyObject> {
        self.ivars().current_url.borrow().as_ref()?;
        let cls = AnyClass::get(c"QLPreviewPanel")?;
        let exists: bool = unsafe { msg_send![cls, sharedPreviewPanelExists] };
        if !exists {
            return None;
        }
        let panel: *mut AnyObject = unsafe { msg_send![cls, sharedPreviewPanel] };
        (!panel.is_null() && unsafe { msg_send![panel, isVisible] }).then_some(panel)
    }
    pub fn is_visible(&self) -> bool {
        self.visible_panel().is_some()
    }
    pub fn refresh_if_visible(&self, path: Option<&Path>) {
        let Some(panel) = self.visible_panel() else {
            return;
        };
        if path.is_none() {
            self.close_if_visible();
            return;
        }
        self.set_path(path);
        let source_ptr: *const AnyObject = (self as *const Self).cast::<AnyObject>();
        let _: () = unsafe { msg_send![panel, setDataSource: source_ptr] };
        let _: () = unsafe { msg_send![panel, reloadData] };
    }

    pub fn close_if_visible(&self) {
        if self.ivars().current_url.borrow_mut().take().is_none() {
            return;
        }
        let Some(cls) = AnyClass::get(c"QLPreviewPanel") else {
            return;
        };
        let exists: bool = unsafe { msg_send![cls, sharedPreviewPanelExists] };
        if !exists {
            return;
        }
        let panel: *mut AnyObject = unsafe { msg_send![cls, sharedPreviewPanel] };
        if !panel.is_null() {
            let visible: bool = unsafe { msg_send![panel, isVisible] };
            if visible {
                let _: () = unsafe { msg_send![panel, orderOut: std::ptr::null::<AnyObject>()] };
            }
            let _: () = unsafe { msg_send![panel, setDataSource: std::ptr::null::<AnyObject>()] };
        }
    }
}

/// Returns current process physical footprint (`ri_phys_footprint`) in bytes via Darwin
/// `proc_pid_rusage`—used in the sidebar health readout and benchmark telemetry.
pub fn current_phys_footprint_bytes() -> u64 {
    const RUSAGE_INFO_V4: libc::c_int = 4;
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as libc::c_int,
            RUSAGE_INFO_V4,
            (&mut info as *mut libc::rusage_info_v4).cast::<libc::rusage_info_t>(),
        )
    };
    if rc == 0 { info.ri_phys_footprint } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::FileId;
    use std::path::PathBuf;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, symlink},
    };
    fn target(path: PathBuf) -> FileTarget {
        let m = path.symlink_metadata().unwrap();
        FileTarget {
            volume: "test".into(),
            id: FileId {
                dev: m.dev(),
                ino: m.ino(),
            },
            path,
            symlink: false,
            dataless: false,
        }
    }
    #[test]
    fn confirmed_move_rejects_replacement_and_modified_contents() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path().canonicalize().unwrap().join("report.md");
        fs::write(&p, "v1").unwrap();
        let row = target(p.clone());
        let first = row.verify().unwrap();
        checked_move(&row, first, || Ok(())).unwrap();
        fs::write(&p, "another version").unwrap();
        assert!(checked_move(&row, first, || panic!()).is_err());
        let second = row.verify().unwrap();
        fs::rename(&p, p.with_extension("old")).unwrap();
        fs::write(&p, "v1").unwrap();
        assert!(checked_move(&row, second, || panic!()).is_err());
        assert!(row.verify().is_err());
    }
    #[test]
    fn refuse_cloud_and_redirected_parents_even_with_identical_inode() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let dir = root.join("a");
        fs::create_dir(&dir).unwrap();
        let p = dir.join("file.txt");
        fs::write(&p, "v1").unwrap();
        let row = target(p.clone());
        let stamp = row.verify().unwrap();
        assert!(
            FileTarget {
                dataless: true,
                ..row.clone()
            }
            .verify()
            .is_err()
        );
        fs::rename(&dir, root.join("b")).unwrap();
        symlink(root.join("b"), dir).unwrap();
        assert_eq!(row.id.ino, p.metadata().unwrap().ino());
        assert!(checked_move(&row, stamp, || panic!()).is_err());
    }
}
