use std::collections::{HashMap, HashSet};

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};

/// Ultra-lean main-thread icon cache storing ONLY bucketed `CGImage` textures (`64 / 192 / 256px`).
/// Temporary `NSWorkspace::iconForFile` `NSImage` wrappers (and their ~20 `NSISIconImageRep`s per app)
/// are dropped immediately after extracting the exact needed `CGImage`, keeping heap minimal.
pub struct IconCache {
    cg_cache: HashMap<(String, u32), Retained<CGImage>>,
}

impl Default for IconCache {
    fn default() -> Self {
        Self::new()
    }
}

impl IconCache {
    pub fn new() -> Self {
        Self {
            cg_cache: HashMap::new(),
        }
    }

    /// Returns a cached Retina `CGImage` bucketed to standard icon sizes (`64`, `192`, `256` px),
    /// with O(1) `CFRetain` cache hits and zero retained `NSImage` wrapper bloat.
    pub fn cgimage_for_app(&mut self, path: &str, target_px: f64) -> Option<Retained<CGImage>> {
        let bucket: u32 = if target_px <= 72.0 {
            64
        } else if target_px <= 210.0 {
            192
        } else {
            256
        };
        let key = (path.to_string(), bucket);
        if let Some(cg) = self.cg_cache.get(&key) {
            return Some(cg.clone());
        }

        let ws = NSWorkspace::sharedWorkspace();
        let ns_path = NSString::from_str(path);
        let img = ws.iconForFile(&ns_path);
        let mut proposed = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(bucket as f64, bucket as f64),
        );
        let cg_ptr: *mut CGImage = unsafe {
            msg_send![
                &*img,
                CGImageForProposedRect: &mut proposed as *mut CGRect,
                context: std::ptr::null::<AnyObject>(),
                hints: std::ptr::null::<AnyObject>()
            ]
        };
        if cg_ptr.is_null() {
            return None;
        }
        let retained = unsafe { Retained::retain(cg_ptr) }?;
        self.cg_cache.insert(key, retained.clone());
        Some(retained)
    }

    /// Evicts cached `CGImage` textures for apps that are no longer installed.
    pub fn retain_paths(&mut self, valid_paths: &HashSet<&str>) {
        self.cg_cache.retain(|(p, _), _| valid_paths.contains(p.as_str()));
    }

    pub fn clear(&mut self) {
        self.cg_cache.clear();
    }
}

/// Launches a macOS `.app` bundle natively via `NSWorkspace`.
pub fn launch_app(path: &str) -> bool {
    let ws = NSWorkspace::sharedWorkspace();
    let ns_path = NSString::from_str(path);
    let url = NSURL::fileURLWithPath(&ns_path);
    ws.openURL(&url)
}

/// Reveals the `.app` bundle in Finder.
pub fn reveal_in_finder(path: &str) {
    let ws = NSWorkspace::sharedWorkspace();
    let ns_path = NSString::from_str(path);
    let url = NSURL::fileURLWithPath(&ns_path);
    let urls = NSArray::from_retained_slice(&[url]);
    ws.activateFileViewerSelectingURLs(&urls);
}

/// Moves an application bundle to the macOS Trash safely via `NSFileManager`.
pub fn move_app_to_trash(path: &str) -> Result<(), String> {
    let fm = NSFileManager::defaultManager();
    let ns_path = NSString::from_str(path);
    let url = NSURL::fileURLWithPath(&ns_path);
    fm.trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| e.localizedDescription().to_string())
}
