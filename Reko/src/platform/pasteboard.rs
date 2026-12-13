#[path = "pasteboard/source.rs"]
mod source;

pub use source::CaptureBoundary;
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSAttributedStringAppKitDocumentFormats, NSImage, NSPasteboard, NSPasteboardItem,
    NSPasteboardTypeFileURL, NSPasteboardTypeRTF, NSPasteboardTypeString, NSPasteboardTypeTIFF,
    NSPasteboardWriting, NSRunningApplication, NSWorkspace,
};
use objc2_foundation::{NSArray, NSAttributedString, NSData, NSString, NSURL};

use crate::core::blob_store::{BlobStore, BlobWriteGuard};
use crate::core::db::NewClipInput;
use crate::core::model::{
    AppSettings, ClipItem, ClipKind, OcrStatus, classify_text_kind, compute_content_hash,
};
use crate::platform::image_io::normalize_clipboard_image;
use crate::platform::pinyin::build_combined_pinyin;

/// Retain the actual process instance at the user's paste gesture.
pub fn frontmost_paste_target() -> Option<Retained<NSRunningApplication>> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .filter(|app| {
            app.processIdentifier() > 0
                && app.processIdentifier() as u32 != std::process::id()
                && !app.isTerminated()
        })
}

static LAST_SELF_WRITE: AtomicIsize = AtomicIsize::new(-1);

pub fn is_self_write(generation: isize) -> bool {
    generation == LAST_SELF_WRITE.load(Ordering::Relaxed)
}

fn remember_self_write(result: Result<isize, String>) -> Result<isize, String> {
    if let Ok(generation) = result {
        LAST_SELF_WRITE.store(generation, Ordering::Relaxed);
    }
    result
}

pub fn current_change_count() -> isize {
    NSPasteboard::generalPasteboard().changeCount()
}

pub fn clear_system_pasteboard() -> isize {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents()
}

/// Captures the current system pasteboard into a `NewClipInput` (persisting image/RTF blobs via `blobs`).
/// Returns `Ok(None)` if the pasteboard is empty, concealed, or from an ignored app.
pub fn capture_current_pasteboard(
    blobs: &BlobWriteGuard<'_>,
    settings: &AppSettings,
    expected_count: isize,
    boundary: &CaptureBoundary,
) -> Result<Option<NewClipInput>, String> {
    capture_pasteboard(
        &NSPasteboard::generalPasteboard(),
        blobs,
        settings,
        expected_count,
        boundary,
    )
}

fn capture_pasteboard(
    pb: &NSPasteboard,
    blobs: &BlobWriteGuard<'_>,
    settings: &AppSettings,
    expected_count: isize,
    boundary: &CaptureBoundary,
) -> Result<Option<NewClipInput>, String> {
    if pb.changeCount() != expected_count {
        return Ok(None);
    }
    if !source::types_permitted(pb, settings) {
        boundary.workspace_changed(expected_count);
        return Ok(None);
    }
    let Some(source) = source::capture_source(pb, expected_count, boundary, settings) else {
        return Ok(None);
    };
    let stable = || source::still_permitted(pb, expected_count, boundary, settings, &source);

    // 1. File URLs (single or multiple Finder files)
    let file_paths = read_file_urls(pb);
    if !file_paths.is_empty() {
        if !stable() {
            return Ok(None);
        }
        let joined = file_paths.join("\n");
        let hash = compute_content_hash(ClipKind::File, joined.as_bytes());
        let (py_full, py_init) = build_combined_pinyin("", &joined, "");
        return Ok(Some(NewClipInput {
            content_hash: hash,
            kind: ClipKind::File,
            plain_text: joined.clone(),
            note: String::new(),
            ocr_text: String::new(),
            ocr_status: OcrStatus::NotApplicable,
            pinyin_full: py_full,
            pinyin_initials: py_init,
            blob_hash: None,
            blob_ext: None,
            thumb_hash: None,
            rtf_blob_hash: None,
            file_paths,
            byte_size: joined.len() as i64,
            width: 0,
            height: 0,
            source_bundle_id: source.bundle_id,
            source_app_name: source.app_name,
            is_pinned: false,
            created_at: None,
            last_used_at: None,
        }));
    }

    // 2. Images (PNG, JPEG, GIF, WebP, HEIC, TIFF) when there is no rich/plain text priority
    // or when the clipboard explicitly holds an image without plain text.
    let rtf = unsafe { pb.dataForType(NSPasteboardTypeRTF) }
        .filter(|d| (1..=1024 * 1024).contains(&d.len()));
    let plain_text = unsafe { pb.stringForType(NSPasteboardTypeString) }
        .filter(|text| !text.is_empty())
        .or_else(|| {
            let data = rtf.as_deref()?;
            // Explicit RTF reader, including boards that provide no plain-text representation.
            unsafe {
                NSAttributedString::initWithRTF_documentAttributes(
                    NSAttributedString::alloc(),
                    data,
                    None,
                )
            }
            .map(|text| text.string())
        })
        .map(|s| s.to_string());
    let has_non_empty_text = plain_text.as_deref().is_some_and(|t| !t.is_empty());

    if !has_non_empty_text
        && let Some((raw_img, pref_ext)) = read_image_bytes(pb, settings.max_image_bytes)
    {
        if !stable() {
            return Ok(None);
        }
        let norm = normalize_clipboard_image(&raw_img, pref_ext)?;
        let (blob_hash, _) = blobs
            .put_blob(&norm.primary_bytes, &norm.ext)
            .map_err(|e| format!("保存剪贴板图片失败: {e}"))?;
        let thumb_hash = if let Some(ref thumb) = norm.thumb_jpeg {
            if blobs.put_thumb(&blob_hash, thumb).is_ok() {
                Some(blob_hash.clone())
            } else {
                None
            }
        } else {
            None
        };
        let content_hash = compute_content_hash(ClipKind::Image, blob_hash.as_bytes());
        return Ok(Some(NewClipInput {
            content_hash,
            kind: ClipKind::Image,
            plain_text: String::new(),
            note: String::new(),
            ocr_text: String::new(),
            ocr_status: if settings.ocr_enabled {
                OcrStatus::Pending
            } else {
                OcrStatus::NotApplicable
            },
            pinyin_full: String::new(),
            pinyin_initials: String::new(),
            blob_hash: Some(blob_hash),
            blob_ext: Some(norm.ext),
            thumb_hash,
            rtf_blob_hash: None,
            file_paths: Vec::new(),
            byte_size: norm.primary_bytes.len() as i64,
            width: norm.width,
            height: norm.height,
            source_bundle_id: source.bundle_id,
            source_app_name: source.app_name,
            is_pinned: false,
            created_at: None,
            last_used_at: None,
        }));
    }

    // 3. Text / Link / Color / RTF
    if let Some(text) = plain_text {
        if text.is_empty() || text.len() > settings.max_text_bytes {
            return Ok(None);
        }
        if !stable() {
            return Ok(None);
        }
        let rtf_blob_hash = rtf
            .map(|data| blobs.put_blob(&data.to_vec(), "rtf").map(|(hash, _)| hash))
            .transpose()
            .map_err(|e| e.to_string())?;

        let kind = classify_text_kind(&text, rtf_blob_hash.is_some());
        // Deduplicate text/link/color/rtf by normalized UTF-8 text so copying the same
        // snippet from different apps stays cleanly deduplicated.
        let content_hash = compute_content_hash(ClipKind::Text, text.as_bytes());
        let (py_full, py_init) = build_combined_pinyin("", &text, "");
        return Ok(Some(NewClipInput {
            content_hash,
            kind,
            plain_text: text.clone(),
            note: String::new(),
            ocr_text: String::new(),
            ocr_status: OcrStatus::NotApplicable,
            pinyin_full: py_full,
            pinyin_initials: py_init,
            blob_hash: None,
            blob_ext: None,
            thumb_hash: None,
            rtf_blob_hash,
            file_paths: Vec::new(),
            byte_size: text.len() as i64,
            width: 0,
            height: 0,
            source_bundle_id: source.bundle_id,
            source_app_name: source.app_name,
            is_pinned: false,
            created_at: None,
            last_used_at: None,
        }));
    }

    Ok(None)
}

/// Writes a historical `ClipItem` back to the macOS general pasteboard.
/// Returns the new `changeCount` so the poller suppresses self-reingestion.
pub fn write_item_to_pasteboard(
    item: &ClipItem,
    blobs: &BlobStore,
    prefer_plain_text: bool,
) -> Result<isize, String> {
    remember_self_write(write_item(
        &NSPasteboard::generalPasteboard(),
        item,
        blobs,
        prefer_plain_text,
    ))
}

fn write_item(
    pb: &NSPasteboard,
    item: &ClipItem,
    blobs: &BlobStore,
    prefer_plain_text: bool,
) -> Result<isize, String> {
    let mut objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = Vec::new();
    match item.kind {
        ClipKind::File => {
            for path in item.file_paths.iter().filter(|p| !p.is_empty()) {
                let url = NSURL::fileURLWithPath(&NSString::from_str(path));
                objects.push(ProtocolObject::from_retained(url));
            }
            if objects.is_empty() {
                return Err("无可写回的文件路径".into());
            }
        }
        ClipKind::Image => {
            let hash = item.blob_hash.as_deref().ok_or("图片缺少存储哈希")?;
            let ext = item.blob_ext.as_deref().unwrap_or("png");
            let bytes = blobs
                .read_blob(hash, ext)
                .map_err(|e| format!("读取本地图片失败: {e}"))?;
            let data = NSData::with_bytes(&bytes);
            let tiff = NSImage::initWithData(NSImage::alloc(), &data)
                .and_then(|image| image.TIFFRepresentation())
                .filter(|data| !data.is_empty())
                .ok_or("无法解码要复制的图片")?;
            let staged = NSPasteboardItem::new();
            if !staged.setData_forType(&tiff, unsafe { NSPasteboardTypeTIFF }) {
                return Err("准备剪贴板图片失败".into());
            }
            let uti = match ext {
                "png" => Some("public.png"),
                "jpg" | "jpeg" => Some("public.jpeg"),
                "webp" => Some("org.webmproject.webp"),
                "gif" => Some("com.compuserve.gif"),
                "heic" => Some("public.heic"),
                _ => None,
            };
            if let Some(uti) = uti
                && !staged.setData_forType(&data, &NSString::from_str(uti))
            {
                return Err("准备剪贴板图片失败".into());
            }
            objects.push(ProtocolObject::from_retained(staged));
        }
        ClipKind::Text | ClipKind::Rtf | ClipKind::Link | ClipKind::Color => {
            let staged = NSPasteboardItem::new();
            if !staged.setString_forType(&NSString::from_str(&item.plain_text), unsafe {
                NSPasteboardTypeString
            }) {
                return Err("准备剪贴板文字失败".into());
            }
            if !prefer_plain_text && let Some(hash) = item.rtf_blob_hash.as_deref() {
                let bytes = blobs
                    .read_blob(hash, "rtf")
                    .map_err(|e| format!("读取本地富文本失败: {e}"))?;
                if bytes.is_empty()
                    || !staged.setData_forType(&NSData::with_bytes(&bytes), unsafe {
                        NSPasteboardTypeRTF
                    })
                {
                    return Err("准备剪贴板富文本失败".into());
                }
            }
            objects.push(ProtocolObject::from_retained(staged));
        }
    }
    replace_contents(pb, &NSArray::from_retained_slice(&objects))
}

fn replace_contents(
    pb: &NSPasteboard,
    objects: &NSArray<ProtocolObject<dyn NSPasteboardWriting>>,
) -> Result<isize, String> {
    // AppKit requires taking ownership before writeObjects:. Finish every fallible local
    // operation first. Never suppress someone else's write if ownership changes underneath us.
    let generation = pb.clearContents();
    if pb.writeObjects(objects) && pb.changeCount() == generation {
        Ok(generation)
    } else {
        Err("写入剪贴板失败，请重试".into())
    }
}

/// Writes arbitrary UTF-8 text (e.g., extracted OCR text or a Quick Action result).
pub fn write_plain_text_to_pasteboard(text: &str) -> Result<isize, String> {
    let text = ProtocolObject::from_retained(NSString::from_str(text));
    remember_self_write(replace_contents(
        &NSPasteboard::generalPasteboard(),
        &NSArray::from_retained_slice(&[text]),
    ))
}

/// Returns the app icon for a bundle identifier (or generic icon fallback).
pub fn icon_for_bundle_id(bundle_id: &str) -> Option<Retained<NSImage>> {
    if bundle_id.is_empty() {
        return None;
    }
    let ws = NSWorkspace::sharedWorkspace();
    let bid = NSString::from_str(bundle_id);
    let url = ws.URLForApplicationWithBundleIdentifier(&bid)?;
    let path = url.path()?;
    Some(ws.iconForFile(&path))
}

/// Reveals a file in Finder.
pub fn reveal_in_finder(path: &str) {
    let ns = NSString::from_str(path);
    let url = NSURL::fileURLWithPath(&ns);
    let urls = NSArray::from_retained_slice(&[url]);
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
}

/// Opens an external HTTP(S) URL in the default browser.
pub fn open_external_url(url_str: &str) -> bool {
    if !crate::core::model::is_single_url(url_str) {
        return false;
    }
    let ns = NSString::from_str(url_str.trim());
    NSURL::URLWithString(&ns).is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
}

/// Returns the Finder icon for a given file path (or generic document icon if missing).
pub fn icon_for_file_path(path: &str) -> Retained<NSImage> {
    let ws = NSWorkspace::sharedWorkspace();
    if Path::new(path).exists() {
        let ns = NSString::from_str(path);
        ws.iconForFile(&ns)
    } else {
        let ns = NSString::from_str("/System/Library/CoreServices/CoreTypes.bundle");
        ws.iconForFile(&ns)
    }
}

fn read_file_urls(pb: &NSPasteboard) -> Vec<String> {
    let Some(items) = pb.pasteboardItems() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for item in items.iter() {
        let raw_url = unsafe { item.stringForType(NSPasteboardTypeFileURL) };
        if let Some(url_ns) = raw_url
            && let Some(url) = NSURL::URLWithString(&url_ns)
            && url.isFileURL()
            && let Some(path_ns) = url.path()
        {
            let p = path_ns.to_string();
            if !p.is_empty() {
                paths.push(p);
            }
        }
    }
    paths
}

fn read_image_bytes(pb: &NSPasteboard, limit: usize) -> Option<(Vec<u8>, &'static str)> {
    // Inspect the native buffer length before making a Rust copy. Another representation
    // of the same image can still be within the configured size limit.
    for (uti, ext) in [
        ("public.png", "png"),
        ("public.jpeg", "jpg"),
        ("com.compuserve.gif", "gif"),
        ("org.webmproject.webp", "webp"),
        ("public.heic", "heic"),
        ("public.tiff", "tiff"),
    ] {
        if let Some(data) = pb.dataForType(&NSString::from_str(uti))
            && (1..=limit).contains(&data.len())
        {
            return Some((data.to_vec(), ext));
        }
    }
    None
}
