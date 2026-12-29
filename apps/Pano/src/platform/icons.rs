use crate::core::model::AppEntry;
use mistkit::memory::ImageCache;
use std::collections::HashMap;

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSBitmapImageRep, NSCalibratedRGBColorSpace, NSCompositingOperation, NSGraphicsContext,
    NSImageInterpolation, NSWorkspace, NSWorkspaceOpenConfiguration,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};

/// Ultra-lean main-thread icon cache storing exact pixel-matched Retina `CGImage` textures
/// rasterized via Apple's native `NSImageInterpolation::High` resampler (1:1 physical pixels on
/// screen — zero `CALayer` bilinear downsampling softness, zero retained `NSImage` wrapper bloat).
pub struct IconCache {
    cg_cache: ImageCache<Retained<CGImage>>,
    resolved_paths: HashMap<String, String>,
}

impl Default for IconCache {
    fn default() -> Self {
        Self::new()
    }
}

impl IconCache {
    pub fn new() -> Self {
        Self {
            cg_cache: ImageCache::new(12 * 1024 * 1024),
            resolved_paths: HashMap::new(),
        }
    }

    /// Returns a cached Retina `CGImage` rendered at the exact target physical pixel dimension
    /// (snapped to even integers `32..=512`), eliminating both `512->220` bilinear softness and
    /// oversized uncompressed texture waste.
    pub fn cgimage_for_app(&mut self, path: &str, target_px: f64) -> Option<Retained<CGImage>> {
        let px: u32 = (((target_px.ceil() as u32).clamp(32, 512) + 1) & !1).min(512);
        if let Some(cg) = self.cg_cache.get(path, px) {
            return Some(cg.clone());
        }

        let retained = autoreleasepool(|_| {
            let lookup_path = self.resolved_paths.get(path).map_or(path, String::as_str);
            let ws = NSWorkspace::sharedWorkspace();
            let ns_path = NSString::from_str(lookup_path);
            let img = ws.iconForFile(&ns_path);

            render_icon_exact_px(&img, px)
        })?;
        let cost = CGImage::bytes_per_row(Some(&retained))
            .saturating_mul(CGImage::height(Some(&retained)));
        self.cg_cache.insert(path, px, retained.clone(), cost);
        Some(retained)
    }

    pub fn sync_apps(&mut self, apps: &HashMap<String, AppEntry>) {
        self.cg_cache.retain_keys(|path| {
            apps.get(path)
                .is_some_and(|app| app.resolved_icon_path.as_ref() == self.resolved_paths.get(path))
        });
        self.resolved_paths = apps
            .values()
            .filter_map(|app| {
                let resolved = app.resolved_icon_path.as_ref()?;
                Some((app.path.clone(), resolved.clone()))
            })
            .collect();
    }

    pub fn clear(&mut self) {
        self.cg_cache.clear();
    }
}

/// Renders an `NSImage` app icon into an exact `px × px` 8-bit sRGB `CGImage` using macOS's
/// native high-quality `NSImageInterpolation::High` resampler for razor-sharp 1:1 Retina output.
fn render_icon_exact_px(img: &objc2_app_kit::NSImage, px: u32) -> Option<Retained<CGImage>> {
    let dim = px as isize;
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            dim,
            dim,
            8,
            4,
            true,
            false,
            NSCalibratedRGBColorSpace,
            0,
            0,
        )
    }?;
    let sz = CGSize::new(px as f64, px as f64);
    rep.setSize(sz);
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    let prev = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    ctx.setShouldAntialias(true);
    ctx.setImageInterpolation(NSImageInterpolation::High);
    img.drawInRect_fromRect_operation_fraction(
        CGRect::new(CGPoint::new(0.0, 0.0), sz),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0)),
        NSCompositingOperation::SourceOver,
        1.0,
    );
    ctx.flushGraphics();
    NSGraphicsContext::setCurrentContext(prev.as_deref());
    rep.CGImage()
}

/// Launches a macOS `.app` bundle asynchronously via `NSWorkspace` so Gatekeeper / quarantine /
/// Rosetta system alerts shown by `CoreServicesUIAgent` NEVER block Pano's main thread or deadlock
/// behind Pano's level-19 fullscreen window.
pub fn launch_app(path: &str) {
    let ws = NSWorkspace::sharedWorkspace();
    let ns_path = NSString::from_str(path);
    let url = NSURL::fileURLWithPath(&ns_path);
    let config = NSWorkspaceOpenConfiguration::configuration();
    ws.openApplicationAtURL_configuration_completionHandler(&url, &config, None);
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
