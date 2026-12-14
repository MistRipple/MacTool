//! Multi-generation macOS ScreenCaptureKit pipeline (macOS 13–26+):
//! - macOS 26+: Runtime-dispatched `SCScreenshotConfiguration` + `SCScreenshotManager`
//! - macOS 14–15: Runtime-dispatched `SCScreenshotManager` (`captureImageWithFilter:configuration:completionHandler:`)
//! - macOS 13: Short-lived filtered 1-frame `SCStream` fallback
//! - Continuous `RegionStreamSession` powering both Scrolling Capture and Screen/GIF Recording.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{AnyThread, DeclaredClass, define_class, msg_send};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGDirectDisplayID, CGDisplayBounds, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGPreflightScreenCaptureAccess,
    CGRequestScreenCaptureAccess, kCGColorSpaceDisplayP3,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSURL};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCRunningApplication, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamDelegate, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use crate::core::geometry::Rect;
use crate::core::pixel_ops::RgbaBuffer;
use crate::core::settings::current_lang;
use crate::platform::ocr::SendCGImage;
use crate::platform::pasteboard::{cgimage_to_rgba, display_p3_colorspace};
use crate::platform::window_snap::{
    SnappableWindow, TRANSPARENT_CANVAS_BUNDLE_IDS, WindowSnapSnapshot, extract_alpha_islands,
};

/// FourCC `'BGRA'` (`kCVPixelFormatType_32BGRA`).
pub const PIXEL_FORMAT_BGRA32: u32 = u32::from_be_bytes(*b"BGRA");

/// Checks macOS Screen Recording TCC permission without triggering any system prompt.
pub fn has_screen_capture_permission() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Triggers macOS Screen Recording TCC prompt (only call on explicit user action, never on cold background boot).
pub fn request_screen_capture_permission() -> bool {
    CGRequestScreenCaptureAccess()
}

/// Opens System Settings directly to Privacy & Security -> Screen & System Audio Recording.
pub fn open_screen_capture_settings() -> bool {
    let url_str = objc2_foundation::NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
    );
    NSURL::URLWithString(&url_str)
        .is_some_and(|url| objc2_app_kit::NSWorkspace::sharedWorkspace().openURL(&url))
}

/// Opens System Settings directly to Privacy & Security -> Accessibility (only if user enables optional auto-scroll).
pub fn open_accessibility_settings() {
    let url_str = objc2_foundation::NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    );
    if let Some(url) = NSURL::URLWithString(&url_str) {
        let ws = objc2_app_kit::NSWorkspace::sharedWorkspace();
        ws.openURL(&url);
    }
}

pub struct DisplayCapture {
    pub display_id: CGDirectDisplayID,
    /// Global CoreGraphics bounds (origin top-left of primary display, Y down).
    pub cg_bounds: Rect,
    /// Native physical pixel width / height of captured `CGImage`.
    pub pixel_width: usize,
    pub pixel_height: usize,
    /// Derived backing scale (`pixel_width / cg_bounds.width`).
    pub backing_scale: f64,
    pub image: CFRetained<CGImage>,
}

// Captured CGImages are immutable and retained across their transfer to AppKit.
unsafe impl Send for DisplayCapture {}

/// Fresh frames are ready when the batch arrives. Optional Dock and notification
/// bounds are delivered once, on a channel private to this capture request.
pub struct CaptureBatch {
    pub displays: Vec<DisplayCapture>,
    /// The ordinary window stack sampled alongside this successful frame request.
    pub snapshot: WindowSnapSnapshot,
    pub overlay_windows: mpsc::Receiver<Vec<SnappableWindow>>,
}

mod still;
pub use still::{capture_all_displays_blocking, prewarm_still_display_descriptors};

struct SendShareableContent(Retained<SCShareableContent>);
unsafe impl Send for SendShareableContent {}

struct SendSCWindow(Retained<SCWindow>);
unsafe impl Send for SendSCWindow {}

struct CanvasProbeTarget {
    window: SendSCWindow,
    bundle_id: String,
    window_id: u32,
    owner_pid: i32,
    layer: i32,
    cg_bounds: Rect,
}

fn collect_transparent_canvas_targets(content: &SCShareableContent) -> Vec<CanvasProbeTarget> {
    let sc_windows = unsafe { content.windows() };
    let mut targets = Vec::new();
    for w in sc_windows.iter() {
        let on_screen = unsafe { w.isOnScreen() };
        if !on_screen {
            continue;
        }
        let layer = unsafe { w.windowLayer() } as i32;
        if layer < 20 {
            continue;
        }
        let Some(app) = (unsafe { w.owningApplication() }) else {
            continue;
        };
        let bundle_id = unsafe { app.bundleIdentifier() }.to_string();
        if !TRANSPARENT_CANVAS_BUNDLE_IDS.contains(&bundle_id.as_str()) {
            continue;
        }
        let f = unsafe { w.frame() };
        if f.size.width < 300.0 || f.size.height < 200.0 {
            continue;
        }
        let window_id = unsafe { w.windowID() };
        let owner_pid = unsafe { app.processID() };
        targets.push(CanvasProbeTarget {
            window: SendSCWindow(w),
            bundle_id,
            window_id,
            owner_pid,
            layer,
            cg_bounds: Rect::new(f.origin.x, f.origin.y, f.size.width, f.size.height),
        });
    }
    targets
}

fn extract_windows_from_canvas_target(target: CanvasProbeTarget) -> Vec<SnappableWindow> {
    // Capture at half logical resolution (capped to 1440px max side) for 2pt precision and <2ms scan.
    let max_side = target.cg_bounds.width.max(target.cg_bounds.height).max(1.0);
    let downscale = (max_side / 1440.0).max(2.0);
    let probe_w = (target.cg_bounds.width / downscale).round().max(1.0) as usize;
    let probe_h = (target.cg_bounds.height / downscale).round().max(1.0) as usize;

    let Some(img) = capture_single_window_alpha_probe(&target.window.0, probe_w, probe_h) else {
        return Vec::new();
    };
    let Some(rgba) = cgimage_to_rgba(&img) else {
        return Vec::new();
    };
    let islands = extract_alpha_islands(
        &rgba.data,
        rgba.width as usize,
        rgba.height as usize,
        target.cg_bounds,
    );

    let lang = current_lang();
    let label = if target.bundle_id == "com.apple.dock" {
        lang.pick("程序坞", "Dock")
    } else {
        lang.pick("通知", "Notification")
    };

    islands
        .into_iter()
        .enumerate()
        .map(|(idx, rect)| SnappableWindow {
            window_id: target
                .window_id
                .wrapping_mul(31)
                .wrapping_add(idx as u32 + 1),
            owner_pid: target.owner_pid,
            owner_name: label.to_string(),
            title: String::new(),
            layer: target.layer,
            cg_bounds: rect,
            is_extracted_chrome: true,
        })
        .collect()
}

/// Captures a single `SCWindow` on a transparent background (with shadows stripped) via
/// `SCScreenshotManager::captureImageWithFilter:configuration:completionHandler:` (macOS 14+).
/// Returns `None` cleanly on macOS 13 or timeout so capture latency is never impacted.
fn capture_single_window_alpha_probe(
    window: &SCWindow,
    px_w: usize,
    px_h: usize,
) -> Option<CFRetained<CGImage>> {
    let mgr_cls = AnyClass::get(c"SCScreenshotManager")?;
    let sel = objc2::sel!(captureImageWithFilter:configuration:completionHandler:);
    let responds: bool = unsafe { msg_send![mgr_cls, respondsToSelector: sel] };
    if !responds {
        return None;
    }

    let filter = unsafe {
        SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), window)
    };
    let cfg = unsafe { SCStreamConfiguration::new() };
    unsafe {
        cfg.setWidth(px_w);
        cfg.setHeight(px_h);
        cfg.setShowsCursor(false);
        cfg.setPixelFormat(PIXEL_FORMAT_BGRA32);
        let sel_shadow = objc2::sel!(setIgnoreShadowsSingleWindow:);
        let has_shadow: bool = msg_send![&*cfg, respondsToSelector: sel_shadow];
        if has_shadow {
            let _: () = msg_send![&*cfg, setIgnoreShadowsSingleWindow: true];
        }
    }

    let (tx, rx) = mpsc::channel::<Option<SendCGImage>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let block = {
        let tx = Arc::clone(&tx);
        RcBlock::new(move |img_ptr: *mut CGImage, err: *mut NSError| {
            let res = if !err.is_null() {
                None
            } else {
                NonNull::new(img_ptr).map(|nn| SendCGImage(unsafe { CFRetained::retain(nn) }))
            };
            if let Ok(mut g) = tx.lock()
                && let Some(sender) = g.take()
            {
                let _ = sender.send(res);
            }
        })
    };

    unsafe {
        let _: () = msg_send![
            mgr_cls,
            captureImageWithFilter: &*filter,
            configuration: &*cfg,
            completionHandler: &*block
        ];
    }

    rx.recv_timeout(Duration::from_millis(600))
        .ok()
        .flatten()
        .map(|w| w.0)
}

fn capo_application(content: &SCShareableContent) -> Option<Retained<SCRunningApplication>> {
    let pid = std::process::id() as libc::pid_t;
    unsafe { content.applications() }
        .iter()
        .find(|app| unsafe { app.processID() } == pid)
        .or_else(|| {
            unsafe { content.windows() }
                .iter()
                .filter_map(|window| unsafe { window.owningApplication() })
                .find(|app| unsafe { app.processID() } == pid)
        })
}

fn display_filter(
    display: &SCDisplay,
    owner: Option<&SCRunningApplication>,
) -> Retained<SCContentFilter> {
    if let Some(owner) = owner {
        unsafe {
            SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                display,
                &NSArray::from_slice(&[owner]),
                &NSArray::new(),
            )
        }
    } else {
        // A menu-bar app can have no shareable windows. Only a fresh still query may use this.
        unsafe {
            SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                display,
                &NSArray::<SCWindow>::new(),
            )
        }
    }
}

fn display_backing_scale(display_id: CGDirectDisplayID, logical_w: f64) -> f64 {
    if logical_w <= 1.0 {
        return 2.0;
    }
    if let Some(mode) = objc2_core_graphics::CGDisplayCopyDisplayMode(display_id) {
        let pw = objc2_core_graphics::CGDisplayMode::pixel_width(Some(&mode)) as f64;
        if pw > 1.0 {
            return (pw / logical_w).clamp(1.0, 3.0);
        }
    }
    2.0
}

// On the descriptor fast path the still request itself can be the first API to
// show the monthly permission sheet. Give it the same budget as full discovery.
const STILL_CAPTURE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
enum StillError {
    Denied(String),
    Timeout,
    Other(String),
}

type StillResult<T> = Result<T, StillError>;

impl StillError {
    fn native(error: &NSError) -> Self {
        use objc2_screen_capture_kit::{SCStreamErrorCode, SCStreamErrorDomain};
        let description = error.localizedDescription().to_string();
        if error.code() == SCStreamErrorCode::UserDeclined.0
            && &*error.domain() == unsafe { SCStreamErrorDomain }
        {
            Self::Denied(description)
        } else {
            Self::Other(description)
        }
    }

    fn message(self) -> String {
        match self {
            Self::Denied(message) => format!(
                "{}: {message}",
                current_lang().pick("屏幕录制权限被拒绝", "Screen recording permission denied")
            ),
            Self::Timeout => current_lang()
                .pick(
                    "等待系统截图超时，请重试。",
                    "The screenshot request timed out. Please try again.",
                )
                .to_owned(),
            Self::Other(message) => message,
        }
    }
}

impl From<String> for StillError {
    fn from(value: String) -> Self {
        Self::Other(value)
    }
}

impl From<&str> for StillError {
    fn from(value: &str) -> Self {
        Self::Other(value.to_owned())
    }
}

fn capture_single_display(
    filter: &SCContentFilter,
    px_w: usize,
    px_h: usize,
    preserve_hdr: bool,
) -> StillResult<CFRetained<CGImage>> {
    // Tier 1: macOS 26+ `SCScreenshotConfiguration` + `SCScreenshotManager::captureScreenshotWithFilter:configuration:completionHandler:`
    if let Some(res) = try_capture_macos26(filter, px_w, px_h, preserve_hdr) {
        match res {
            Ok(img) => return Ok(img),
            Err(e @ (StillError::Denied(_) | StillError::Timeout)) => return Err(e),
            Err(_) => {}
        }
    }

    // Tier 2: macOS 14–15+ `SCScreenshotManager::captureImageWithFilter:configuration:completionHandler:`
    if let Some(res) = try_capture_macos14(filter, px_w, px_h, preserve_hdr) {
        match res {
            Ok(img) => return Ok(img),
            Err(e @ (StillError::Denied(_) | StillError::Timeout)) => return Err(e),
            Err(StillError::Other(_)) => {}
        }
    }

    // Preserve the filter and propagate the native failure on the final compatible path.
    capture_single_frame_via_scstream(filter, px_w, px_h)
}

/// Tier 1 (macOS 26+): dynamically invokes `SCScreenshotConfiguration` without hard-linking macOS 26 symbols.
fn try_capture_macos26(
    filter: &SCContentFilter,
    px_w: usize,
    px_h: usize,
    preserve_hdr: bool,
) -> Option<StillResult<CFRetained<CGImage>>> {
    let mgr_cls = AnyClass::get(c"SCScreenshotManager")?;
    let cfg_cls = AnyClass::get(c"SCScreenshotConfiguration")?;
    let sel = objc2::sel!(captureScreenshotWithFilter:configuration:completionHandler:);
    let responds: bool = unsafe { msg_send![mgr_cls, respondsToSelector: sel] };
    if !responds {
        return None;
    }

    let cfg: *mut AnyObject = unsafe {
        let a: *mut AnyObject = msg_send![cfg_cls, alloc];
        msg_send![a, init]
    };
    if cfg.is_null() {
        return None;
    }
    let cfg = unsafe { Retained::from_raw(cfg) }?;

    unsafe {
        let _: () = msg_send![&*cfg, setWidth: px_w as isize];
        let _: () = msg_send![&*cfg, setHeight: px_h as isize];
        let _: () = msg_send![&*cfg, setShowsCursor: false];
        // macOS 26+ SCScreenshotConfiguration defaults `ignoreShadows` to `true`, which strips
        // WindowServer drop shadows from every window on screen and makes light-mode windows
        // vanish against white backgrounds. Always preserve native desktop window shadows!
        let sel_shadows = objc2::sel!(setIgnoreShadows:);
        let has_shadows: bool = msg_send![&*cfg, respondsToSelector: sel_shadows];
        if has_shadows {
            let _: () = msg_send![&*cfg, setIgnoreShadows: false];
        }
        if !preserve_hdr {
            let sel_cs = objc2::sel!(setColorSpaceName:);
            let has_cs: bool = msg_send![&*cfg, respondsToSelector: sel_cs];
            if has_cs {
                let _: () = msg_send![&*cfg, setColorSpaceName: kCGColorSpaceDisplayP3];
            }
        }
        // dynamicRange: 0 = SDR, 1 = HDR, 2 = BothSDRAndHDR
        let dyn_range: isize = if preserve_hdr { 1 } else { 0 };
        let sel_dr = objc2::sel!(setDynamicRange:);
        let has_dr: bool = msg_send![&*cfg, respondsToSelector: sel_dr];
        if has_dr {
            let _: () = msg_send![&*cfg, setDynamicRange: dyn_range];
        }
    }

    let (tx, rx) = mpsc::channel::<StillResult<SendCGImage>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let block = {
        let tx = Arc::clone(&tx);
        RcBlock::new(move |output: *mut AnyObject, err: *mut NSError| {
            let res = if !err.is_null() {
                let e = unsafe { &*err };
                Err(StillError::native(e))
            } else if output.is_null() {
                Err("SCScreenshotOutput 为空".into())
            } else {
                let raw_img: *mut CGImage = unsafe {
                    if preserve_hdr {
                        let h: *mut CGImage = msg_send![output, hdrImage];
                        if !h.is_null() {
                            h
                        } else {
                            msg_send![output, sdrImage]
                        }
                    } else {
                        let s: *mut CGImage = msg_send![output, sdrImage];
                        if !s.is_null() {
                            s
                        } else {
                            msg_send![output, hdrImage]
                        }
                    }
                };
                if let Some(nn) = NonNull::new(raw_img) {
                    Ok(SendCGImage(unsafe { CFRetained::retain(nn) }))
                } else {
                    Err("SCScreenshotOutput 未包含图像".into())
                }
            };
            if let Ok(mut g) = tx.lock()
                && let Some(sender) = g.take()
            {
                let _ = sender.send(res);
            }
        })
    };

    unsafe {
        let _: () = msg_send![
            mgr_cls,
            captureScreenshotWithFilter: filter,
            configuration: &*cfg,
            completionHandler: &*block
        ];
    }

    let res = rx
        .recv_timeout(STILL_CAPTURE_TIMEOUT)
        .map_err(|_| StillError::Timeout)
        .and_then(|r| r.map(|w| w.0));
    Some(res)
}

/// ScreenCaptureKit's HDR screenshot preset selects the pixel format and color space together.
fn screenshot_stream_configuration(preserve_hdr: bool) -> Retained<SCStreamConfiguration> {
    if preserve_hdr && objc2::available!(macos = 15.0) {
        use objc2_screen_capture_kit::SCStreamConfigurationPreset;
        return unsafe {
            SCStreamConfiguration::streamConfigurationWithPreset(
                SCStreamConfigurationPreset::CaptureHDRScreenshotLocalDisplay,
            )
        };
    }
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setPixelFormat(PIXEL_FORMAT_BGRA32);
        config.setColorSpaceName(kCGColorSpaceDisplayP3);
        config
    }
}

/// Tier 2 (macOS 14–15+): dynamically invokes `SCScreenshotManager::captureImageWithFilter:configuration:completionHandler:`.
fn try_capture_macos14(
    filter: &SCContentFilter,
    px_w: usize,
    px_h: usize,
    preserve_hdr: bool,
) -> Option<StillResult<CFRetained<CGImage>>> {
    let mgr_cls = AnyClass::get(c"SCScreenshotManager")?;
    let sel = objc2::sel!(captureImageWithFilter:configuration:completionHandler:);
    let responds: bool = unsafe { msg_send![mgr_cls, respondsToSelector: sel] };
    if !responds {
        return None;
    }

    let cfg = screenshot_stream_configuration(preserve_hdr);
    unsafe {
        cfg.setWidth(px_w);
        cfg.setHeight(px_h);
        cfg.setShowsCursor(false);
        let sel_shadows = objc2::sel!(setIgnoreShadowsDisplay:);
        let has_shadows: bool = msg_send![&*cfg, respondsToSelector: sel_shadows];
        if has_shadows {
            let _: () = msg_send![&*cfg, setIgnoreShadowsDisplay: false];
        }
    }

    let (tx, rx) = mpsc::channel::<StillResult<SendCGImage>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let block = {
        let tx = Arc::clone(&tx);
        RcBlock::new(move |img_ptr: *mut CGImage, err: *mut NSError| {
            let res = if !err.is_null() {
                let e = unsafe { &*err };
                Err(StillError::native(e))
            } else if let Some(nn) = NonNull::new(img_ptr) {
                Ok(SendCGImage(unsafe { CFRetained::retain(nn) }))
            } else {
                Err("SCScreenshotManager 返回空图像".into())
            };
            if let Ok(mut g) = tx.lock()
                && let Some(sender) = g.take()
            {
                let _ = sender.send(res);
            }
        })
    };

    unsafe {
        let _: () = msg_send![
            mgr_cls,
            captureImageWithFilter: filter,
            configuration: &*cfg,
            completionHandler: &*block
        ];
    }

    let res = rx
        .recv_timeout(STILL_CAPTURE_TIMEOUT)
        .map_err(|_| StillError::Timeout)
        .and_then(|r| r.map(|w| w.0));
    Some(res)
}

/// Converts a `CMSampleBuffer` containing a `CVPixelBuffer` (`32BGRA`) into an owned `CGImage` (Display P3).
pub fn sample_buffer_to_cgimage(sample: &CMSampleBuffer) -> Option<CFRetained<CGImage>> {
    let pb = unsafe { sample.image_buffer() }?;
    unsafe {
        let status = CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags::ReadOnly);
        if status != 0 {
            return None;
        }
        let w = CVPixelBufferGetWidth(&pb);
        let h = CVPixelBufferGetHeight(&pb);
        let bpr = CVPixelBufferGetBytesPerRow(&pb);
        let base = CVPixelBufferGetBaseAddress(&pb);
        let img = if !base.is_null() && w > 0 && h > 0 {
            let cs = display_p3_colorspace();
            let bitmap_info =
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
            CGBitmapContextCreate(base, w, h, 8, bpr, Some(&cs), bitmap_info)
                .and_then(|ctx| CGBitmapContextCreateImage(Some(&ctx)))
        } else {
            None
        };
        CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags::ReadOnly);
        img
    }
}

/// Converts a `CMSampleBuffer` (`32BGRA`) directly into a tightly-packed RGBA8 `RgbaBuffer` for fast scroll stitching.
pub fn sample_buffer_to_rgba(sample: &CMSampleBuffer) -> Option<RgbaBuffer> {
    let pb = unsafe { sample.image_buffer() }?;
    unsafe {
        let status = CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags::ReadOnly);
        if status != 0 {
            return None;
        }
        let w = CVPixelBufferGetWidth(&pb);
        let h = CVPixelBufferGetHeight(&pb);
        let bpr = CVPixelBufferGetBytesPerRow(&pb);
        let base = CVPixelBufferGetBaseAddress(&pb) as *const u8;
        let out = if !base.is_null() && w > 0 && h > 0 {
            let mut rgba = vec![0u8; w * h * 4];
            for y in 0..h {
                let src_row = std::slice::from_raw_parts(base.add(y * bpr), w * 4);
                let dst_row = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    let i = x * 4;
                    // BGRA -> RGBA
                    dst_row[i] = src_row[i + 2];
                    dst_row[i + 1] = src_row[i + 1];
                    dst_row[i + 2] = src_row[i];
                    dst_row[i + 3] = 255;
                }
            }
            RgbaBuffer::from_rgba(w as u32, h as u32, rgba)
        } else {
            None
        };
        CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags::ReadOnly);
        out
    }
}

type SampleCallback = Box<dyn Fn(&CMSampleBuffer, SCStreamOutputType) + Send>;

/// Generic `SCStreamOutput` Objective-C delegate forwarding video & audio sample buffers to a Rust closure.
pub struct StreamOutputIvars {
    on_sample: SampleCallback,
    stream_error: Mutex<Option<String>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = StreamOutputIvars]
    pub struct CapoStreamOutput;

    unsafe impl NSObjectProtocol for CapoStreamOutput {}

    unsafe impl SCStreamDelegate for CapoStreamOutput {
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn stream_did_stop_with_error(&self, _stream: &SCStream, err: &NSError) {
            if let Ok(mut error) = self.ivars().stream_error.lock() {
                *error = Some(err.localizedDescription().to_string());
            }
        }
    }

    unsafe impl SCStreamOutput for CapoStreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output_sample_buffer(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            of_type: SCStreamOutputType,
        ) {
            (self.ivars().on_sample)(sample_buffer, of_type);
        }
    }
);

impl CapoStreamOutput {
    pub fn new<F: Fn(&CMSampleBuffer, SCStreamOutputType) + Send + 'static>(
        on_sample: F,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(StreamOutputIvars {
            on_sample: Box::new(on_sample),
            stream_error: Mutex::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }
}

/// Tier 3 (macOS 13 Ventura): spins up a short-lived `SCStream`, grabs the very first frame, and stops immediately.
fn capture_single_frame_via_scstream(
    filter: &SCContentFilter,
    px_w: usize,
    px_h: usize,
) -> StillResult<CFRetained<CGImage>> {
    let cfg = unsafe { SCStreamConfiguration::new() };
    unsafe {
        cfg.setWidth(px_w);
        cfg.setHeight(px_h);
        cfg.setShowsCursor(false);
        let sel_shadows = objc2::sel!(setIgnoreShadowsDisplay:);
        let has_shadows: bool = msg_send![&*cfg, respondsToSelector: sel_shadows];
        if has_shadows {
            let _: () = msg_send![&*cfg, setIgnoreShadowsDisplay: false];
        }
        cfg.setPixelFormat(PIXEL_FORMAT_BGRA32);
        cfg.setColorSpaceName(kCGColorSpaceDisplayP3);
        cfg.setMinimumFrameInterval(CMTime::new(1, 30));
    }

    let (tx, rx) = mpsc::channel::<StillResult<SendCGImage>>();
    let frames = tx.clone();
    let got_one = AtomicBool::new(false);
    let output = CapoStreamOutput::new(move |sample, kind| {
        if kind == SCStreamOutputType::Screen
            && !got_one.load(Ordering::Relaxed)
            && let Some(img) = sample_buffer_to_cgimage(sample)
        {
            got_one.store(true, Ordering::Relaxed);
            let _ = frames.send(Ok(SendCGImage(img)));
        }
    });
    let delegate = ProtocolObject::from_ref(&*output);
    let stream = unsafe {
        SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            filter,
            &cfg,
            Some(delegate),
        )
    };
    let queue = DispatchQueue::new("dev.capo.single-frame", None);
    let output_proto: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*output);
    unsafe {
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                output_proto,
                SCStreamOutputType::Screen,
                Some(&queue),
            )
            .map_err(|e| format!("添加 SCStream 输出失败: {}", e.localizedDescription()))?;
    }

    let start_block = RcBlock::new(move |err: *mut NSError| {
        if let Some(err) = unsafe { err.as_ref() } {
            let _ = tx.send(Err(StillError::native(err)));
        }
    });
    unsafe {
        stream.startCaptureWithCompletionHandler(Some(&start_block));
    }

    let img = rx.recv_timeout(STILL_CAPTURE_TIMEOUT).unwrap_or_else(|_| {
        Err(output
            .ivars()
            .stream_error
            .lock()
            .ok()
            .and_then(|err| err.clone())
            .map(StillError::Other)
            .unwrap_or(StillError::Timeout))
    });

    let stop_block = RcBlock::new(|_err: *mut NSError| {});
    unsafe {
        stream.stopCaptureWithCompletionHandler(Some(&stop_block));
    }

    img.map(|img| img.0)
}

/// Configuration for a continuous region/display `SCStream` (used by both Scrolling Capture and Recording).
#[derive(Debug, Clone)]
pub struct RegionStreamConfig {
    pub display_id: CGDirectDisplayID,
    /// Source crop rect in display-local flipped logical points (origin top-left of that display).
    pub source_rect_points: Rect,
    /// Exact output pixels. Only the recorder owns encoder size constraints.
    pub output_px_width: usize,
    pub output_px_height: usize,
    /// Request video-range bi-planar YUV with BT.709 colorimetry for the MP4 encoder.
    pub video_yuv: bool,
    pub fps: u32,
    pub shows_cursor: bool,
    pub capture_system_audio: bool,
    pub capture_microphone: bool,
}

impl RegionStreamConfig {
    fn stream_configuration(&self) -> Result<Retained<SCStreamConfiguration>, String> {
        let sc_cfg = unsafe { SCStreamConfiguration::new() };
        let fps = self.fps.clamp(5, 60) as i32;

        unsafe {
            sc_cfg.setWidth(self.output_px_width);
            sc_cfg.setHeight(self.output_px_height);
            sc_cfg.setSourceRect(CGRect::new(
                CGPoint::new(self.source_rect_points.x, self.source_rect_points.y),
                CGSize::new(
                    self.source_rect_points.width,
                    self.source_rect_points.height,
                ),
            ));
            if self.video_yuv {
                sc_cfg.setPixelFormat(
                    objc2_core_video::kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                );
                sc_cfg.setColorSpaceName(objc2_core_graphics::kCGColorSpaceITUR_709);
                #[allow(deprecated)]
                sc_cfg.setColorMatrix(objc2_core_graphics::kCGDisplayStreamYCbCrMatrix_ITU_R_709_2);
                // Allow the writer to hold one surface briefly, with headroom for new frames.
                sc_cfg.setQueueDepth(5);
            } else {
                sc_cfg.setPixelFormat(PIXEL_FORMAT_BGRA32);
                sc_cfg.setColorSpaceName(kCGColorSpaceDisplayP3);
            }
            sc_cfg.setShowsCursor(self.shows_cursor);
            sc_cfg.setMinimumFrameInterval(CMTime::new(1, fps));
            sc_cfg.setCapturesAudio(self.capture_system_audio);

            if self.capture_microphone {
                let sel_mic = objc2::sel!(setCaptureMicrophone:);
                let has_mic: bool = msg_send![&*sc_cfg, respondsToSelector: sel_mic];
                if !has_mic {
                    return Err(crate::core::settings::current_lang()
                        .pick(
                            "麦克风录制需要 macOS 15 或更高版本",
                            "Microphone recording requires macOS 15 or later",
                        )
                        .into());
                }
                let _: () = msg_send![&*sc_cfg, setCaptureMicrophone: true];
            }
        }
        Ok(sc_cfg)
    }
}

/// Active continuous `SCStream` handle. Dropping or calling `stop()` cleanly halts capture and frees buffers.
pub struct RegionStreamSession {
    stream: Retained<SCStream>,
    output: Retained<CapoStreamOutput>,
    queue: dispatch2::DispatchRetained<DispatchQueue>,
    stopped: AtomicBool,
    accepting_samples: Arc<AtomicBool>,
}
// Safe to transfer to a dedicated finish/stop worker thread (all SCStream methods are thread-safe).
unsafe impl Send for RegionStreamSession {}

impl RegionStreamSession {
    pub fn start<F>(config: RegionStreamConfig, on_sample: F) -> Result<Self, String>
    where
        F: Fn(&CMSampleBuffer, SCStreamOutputType) + Send + 'static,
    {
        let (content_tx, content_rx) = mpsc::channel::<Result<SendShareableContent, String>>();
        let content_tx = Arc::new(Mutex::new(Some(content_tx)));
        let handler = {
            let content_tx = Arc::clone(&content_tx);
            RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
                let res = if !err.is_null() {
                    let e = unsafe { &*err };
                    Err(format!("获取流内容失败: {}", e.localizedDescription()))
                } else if content.is_null() {
                    Err("SCShareableContent 为空".to_string())
                } else {
                    unsafe { Retained::retain(content) }
                        .map(SendShareableContent)
                        .ok_or_else(|| "无法持有 SCShareableContent".to_string())
                };
                if let Ok(mut g) = content_tx.lock()
                    && let Some(tx) = g.take()
                {
                    let _ = tx.send(res);
                }
            })
        };

        unsafe {
            // Include off-screen windows: the picker is already hidden when this stream starts.
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false,
                false,
                &handler,
            );
        }

        let content = content_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| "获取屏幕流内容超时".to_string())??
            .0;

        let displays = unsafe { content.displays() };
        let target_display: Retained<SCDisplay> = displays
            .iter()
            .find(|d| unsafe { d.displayID() } == config.display_id)
            .ok_or_else(|| {
                crate::core::settings::current_lang()
                    .pick(
                        "所选显示器已不可用，请重新选择录制区域。",
                        "The selected display is unavailable. Please select the region again.",
                    )
                    .to_string()
            })?;

        let owner = capo_application(&content).ok_or_else(|| {
            current_lang()
                .pick(
                    "无法从采集中排除 Capo 的控制面板，请重试。",
                    "Could not exclude Capo’s controls from the capture. Please try again.",
                )
                .to_string()
        })?;
        let filter = display_filter(&target_display, Some(&owner));

        let sc_cfg = config.stream_configuration()?;

        let accepting_samples = Arc::new(AtomicBool::new(true));
        let accepting = Arc::clone(&accepting_samples);
        let output = CapoStreamOutput::new(move |sample, kind| {
            if accepting.load(Ordering::Acquire) {
                on_sample(sample, kind);
            }
        });
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &sc_cfg,
                Some(ProtocolObject::from_ref(&*output)),
            )
        };
        let queue = DispatchQueue::new("dev.capo.region-stream", None);
        let proto: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*output);

        unsafe {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    proto,
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| format!("添加视频流输出失败: {}", e.localizedDescription()))?;

            if config.capture_system_audio {
                stream
                    .addStreamOutput_type_sampleHandlerQueue_error(
                        proto,
                        SCStreamOutputType::Audio,
                        Some(&queue),
                    )
                    .map_err(|e| format!("添加系统音频输出失败: {}", e.localizedDescription()))?;
            }
            if config.capture_microphone {
                // SCStreamOutputTypeMicrophone = 2 on macOS 15+
                let mic_type = SCStreamOutputType(2);
                stream
                    .addStreamOutput_type_sampleHandlerQueue_error(proto, mic_type, Some(&queue))
                    .map_err(|e| format!("添加麦克风输出失败: {}", e.localizedDescription()))?;
            }
        }

        let (start_tx, start_rx) = mpsc::channel::<Result<(), String>>();
        let start_tx = Arc::new(Mutex::new(Some(start_tx)));
        let start_block = {
            let start_tx = Arc::clone(&start_tx);
            RcBlock::new(move |err: *mut NSError| {
                let res = if err.is_null() {
                    Ok(())
                } else {
                    let e = unsafe { &*err };
                    Err(format!("启动屏幕流失败: {}", e.localizedDescription()))
                };
                if let Ok(mut g) = start_tx.lock()
                    && let Some(tx) = g.take()
                {
                    let _ = tx.send(res);
                }
            })
        };

        unsafe {
            stream.startCaptureWithCompletionHandler(Some(&start_block));
        }

        let session = Self {
            stream,
            output,
            queue,
            stopped: AtomicBool::new(false),
            accepting_samples,
        };
        start_rx
            .recv_timeout(Duration::from_secs(6))
            .map_err(|_| "启动屏幕流超时".to_string())??;
        Ok(session)
    }

    pub(crate) fn interruption(&self) -> Option<String> {
        self.output
            .ivars()
            .stream_error
            .lock()
            .ok()
            .and_then(|err| err.clone())
    }

    pub fn stop(&self) {
        self.stop_capture(false);
    }

    /// On the recorder's finish worker, accept already-queued samples up to the clock's
    /// stop boundary. Discard and scrolling callers keep their immediate callback cutoff.
    pub(crate) fn stop_and_drain(&self) {
        self.stop_capture(true);
    }

    fn stop_capture(&self, drain: bool) {
        if !drain {
            self.accepting_samples.store(false, Ordering::Release);
        }
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let (tx, rx) = mpsc::channel::<()>();
        let tx = Arc::new(Mutex::new(Some(tx)));
        let block = {
            let tx = Arc::clone(&tx);
            RcBlock::new(move |_err: *mut NSError| {
                if let Ok(mut g) = tx.lock()
                    && let Some(s) = g.take()
                {
                    let _ = s.send(());
                }
            })
        };
        unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(&block));
        }
        let stopped = rx.recv_timeout(Duration::from_secs(2)).is_ok();
        if drain {
            let (tx, rx) = mpsc::channel();
            let accepting = self.accepting_samples.clone();
            self.queue.exec_async(move || {
                accepting.store(false, Ordering::Release);
                let _ = tx.send(());
            });
            let drained = rx.recv_timeout(Duration::from_secs(2)).is_ok();
            self.accepting_samples.store(false, Ordering::Release);
            if (!stopped || !drained)
                && let Ok(mut error) = self.output.ivars().stream_error.lock()
            {
                error.get_or_insert_with(|| {
                    current_lang()
                        .pick(
                            "等待录制流结束超时",
                            "Timed out draining the capture stream",
                        )
                        .into()
                });
            }
        }
    }
}

impl Drop for RegionStreamSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod screenshot_configuration_tests {
    use super::*;

    #[test]
    fn region_stream_preserves_exact_pixels_including_odd_edges() {
        for (scale, w, h) in [
            (1., 881, 241),
            (2., 881, 240),
            (2., 880, 241),
            (2., 881, 241),
            (2., 880, 240),
        ] {
            let source = Rect::new(3. / scale, 7. / scale, w as f64 / scale, h as f64 / scale);
            let cfg = RegionStreamConfig {
                display_id: 1,
                source_rect_points: source,
                output_px_width: w,
                output_px_height: h,
                fps: 12,
                video_yuv: false,
                shows_cursor: false,
                capture_system_audio: false,
                capture_microphone: false,
            }
            .stream_configuration()
            .unwrap();
            unsafe {
                assert_eq!((cfg.width(), cfg.height()), (w, h));
                let r = cfg.sourceRect();
                assert_eq!(r.origin, CGPoint::new(source.x, source.y));
                assert_eq!(r.size, CGSize::new(source.width, source.height));
                assert_eq!(cfg.pixelFormat(), PIXEL_FORMAT_BGRA32);
            }
        }
    }

    #[test]
    fn hdr_screenshot_keeps_the_system_presets_pixel_format_and_color_space() {
        use objc2_screen_capture_kit::SCStreamConfigurationPreset;
        unsafe {
            let standard = screenshot_stream_configuration(false);
            assert_eq!(standard.pixelFormat(), PIXEL_FORMAT_BGRA32);
            assert_eq!(&*standard.colorSpaceName(), kCGColorSpaceDisplayP3);
            if objc2::available!(macos = 15.0) {
                let hdr = screenshot_stream_configuration(true);
                let preset = SCStreamConfiguration::streamConfigurationWithPreset(
                    SCStreamConfigurationPreset::CaptureHDRScreenshotLocalDisplay,
                );
                assert_eq!(hdr.captureDynamicRange(), preset.captureDynamicRange());
                assert_eq!(hdr.pixelFormat(), preset.pixelFormat());
                assert_eq!(hdr.colorSpaceName(), preset.colorSpaceName());
            }
        }
    }
}
