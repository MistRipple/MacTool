pub mod app_delegate;
pub mod canvas_view;
pub mod hud;
pub mod prefs_store;
pub mod updater;

use std::path::{Path, PathBuf};

use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSImage, NSModalResponseOK, NSOpenPanel, NSPasteboard, NSPasteboardTypeString,
    NSPasteboardWriting, NSWorkspace,
};
use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};

use crate::core::i18n::tr;

/// Opens an `https://` URL in the user's default web browser.
pub fn open_external_url(url_str: &str) {
    let ns = NSString::from_str(url_str);
    if let Some(url) = NSURL::URLWithString(&ns) {
        let ws = NSWorkspace::sharedWorkspace();
        ws.openURL(&url);
    }
}

/// Copies arbitrary plain text to the macOS clipboard.
pub fn copy_text_to_pasteboard(text: &str) -> bool {
    let s = NSString::from_str(text);
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    unsafe { pb.setString_forType(&s, NSPasteboardTypeString) }
}

/// Moves `path` to the macOS Trash (reversible via Finder Undo).
pub fn trash_file(path: &Path) -> Result<(), String> {
    let url = path_to_nsurl(path)?;
    let fm = NSFileManager::defaultManager();
    fm.trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|err| err.localizedDescription().to_string())
}

/// Reveals `path` in Finder and selects it.
pub fn reveal_in_finder(path: &Path) {
    if let Ok(url) = path_to_nsurl(path) {
        let urls = NSArray::from_retained_slice(&[url]);
        let ws = NSWorkspace::sharedWorkspace();
        ws.activateFileViewerSelectingURLs(&urls);
    }
}

/// Opens `path` using the system's default application (useful for non-native video codecs).
pub fn open_with_default_app(path: &Path) {
    if let Ok(url) = path_to_nsurl(path) {
        let ws = NSWorkspace::sharedWorkspace();
        ws.openURL(&url);
    }
}

/// Copies the image file content to the system clipboard so it can be pasted directly into apps.
pub fn copy_image_to_pasteboard(path: &Path) -> bool {
    let Ok(url) = path_to_nsurl(path) else {
        return false;
    };
    let Some(image) = NSImage::initWithContentsOfURL(NSImage::alloc(), &url) else {
        return false;
    };
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let obj: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*image);
    let arr = NSArray::from_slice(&[obj]);
    pb.writeObjects(&arr)
}

/// Copies the POSIX file path string to the system clipboard.
pub fn copy_path_to_pasteboard(path: &Path) -> bool {
    let s = NSString::from_str(&path.to_string_lossy());
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    unsafe { pb.setString_forType(&s, NSPasteboardTypeString) }
}

/// Opens a native macOS file/folder picker to choose an image, video, or directory.
pub fn open_image_panel(mtm: MainThreadMarker) -> Option<PathBuf> {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    panel.setResolvesAliases(true);
    let title = NSString::from_str(tr("选择图片、视频或文件夹", "Open Image, Video, or Folder"));
    panel.setTitle(Some(&title));

    let resp = panel.runModal();
    if resp != NSModalResponseOK {
        return None;
    }
    let url = panel.URL()?;
    nsurl_to_path(&url)
}

pub fn path_to_nsurl(path: &Path) -> Result<objc2::rc::Retained<NSURL>, String> {
    let s = NSString::from_str(&path.to_string_lossy());
    Ok(NSURL::fileURLWithPath(&s))
}

pub fn nsurl_to_path(url: &NSURL) -> Option<PathBuf> {
    if !url.isFileURL() {
        return None;
    }
    url.path().map(|p| PathBuf::from(p.to_string()))
}
