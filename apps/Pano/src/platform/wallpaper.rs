use std::ffi::c_void;
use std::path::{Path, PathBuf};

use objc2::Message;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_core_foundation::{CFDictionary, CFURL, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCache,
    kCGImageSourceShouldCacheImmediately, kCGImageSourceThumbnailMaxPixelSize,
};

/// Only immutable, fully rendered Quartz bitmaps cross back to the main queue.
pub(crate) struct Backdrop(pub Retained<CGImage>, pub f64);
unsafe impl Send for Backdrop {}

pub(crate) struct Render {
    path: String,
    hour: u32,
    revision: u64,
}
impl Render {
    pub(crate) fn run(self) -> (u64, Option<Backdrop>) {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&self.path));
        (
            self.revision,
            render_pure_rust_blur(&url, self.hour).map(|(image, light)| Backdrop(image, light)),
        )
    }
}

/// One in-flight render and at most one waiting request, even when the user
/// changes displays or repeatedly opens and closes the grid during decoding.
#[derive(Default)]
pub struct WallpaperCache {
    revision: u64,
    key: Option<String>,
    image: Option<Backdrop>,
    next: Option<Render>,
    running: bool,
}

impl WallpaperCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn prepare(&mut self, screen: &NSScreen) -> (Option<Retained<CGImage>>, f64) {
        let resolved = NSWorkspace::sharedWorkspace()
            .desktopImageURLForScreen(screen)
            .and_then(|url| {
                let path = url.path()?.to_string();
                resolve_wallpaper_image_url(&url, Path::new(&path))?
                    .path()
                    .map(|p| p.to_string())
            });
        if let Some(path) = resolved {
            let hour = current_local_hour();
            let stamp = file_mtime_sig(Path::new(&path));
            let key = format!("{path}@{stamp}@{hour}");
            if self.key.as_ref() != Some(&key) {
                self.invalidate();
                self.key = Some(key);
                self.next = Some(Render {
                    path,
                    hour,
                    revision: self.revision,
                });
            }
        } else {
            self.invalidate();
        }
        self.current()
    }

    pub(crate) fn begin(&mut self) -> Option<Render> {
        if self.running {
            return None;
        }
        let request = self.next.take()?;
        self.running = true;
        Some(request)
    }

    pub(crate) fn finish(&mut self, (revision, image): (u64, Option<Backdrop>)) -> bool {
        self.running = false;
        if revision != self.revision {
            return false;
        }
        self.image = image;
        self.image.is_some()
    }

    pub(crate) fn current(&self) -> (Option<Retained<CGImage>>, f64) {
        self.image
            .as_ref()
            .map_or((None, 0.35), |image| (Some(image.0.clone()), image.1))
    }

    pub fn invalidate(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.key = None;
        self.image = None;
        self.next = None;
    }
}

fn file_mtime_sig(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(m) => {
            let secs = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{secs}:{}", m.len())
        }
        Err(_) => "missing".to_string(),
    }
}

/// Resolves macOS wallpaper URLs that aren't directly decodable by `ImageIO`:
/// - Built-in `.madesktop` plist descriptors -> reads `thumbnailPath` (or `.thumbnails/<stem>.heic`)
/// - Wallpaper shuffle folders -> picks the first decodable image file inside the directory
/// - Standard image files -> returned directly (skipping `.mov`/`.mp4` video aerials cleanly).
fn resolve_wallpaper_image_url(url: &NSURL, path: &Path) -> Option<Retained<NSURL>> {
    if path.is_dir() {
        return first_image_in_dir(path).map(|p| {
            let ns = NSString::from_str(&p.to_string_lossy());
            NSURL::fileURLWithPath(&ns)
        });
    }
    if !path.is_file() {
        return None;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "madesktop" {
        if let Some(thumb) = resolve_madesktop_thumbnail(url, path) {
            let ns = NSString::from_str(&thumb.to_string_lossy());
            return Some(NSURL::fileURLWithPath(&ns));
        }
        return None;
    }

    // Video aerials (.mov/.mp4) cannot be decoded by ImageIO; fall through to native FullScreenUI blur.
    if matches!(ext.as_str(), "mov" | "mp4" | "m4v") {
        return None;
    }

    Some(url.retain())
}

fn resolve_madesktop_thumbnail(url: &NSURL, path: &Path) -> Option<PathBuf> {
    #[allow(deprecated)]
    let dict = unsafe { NSDictionary::<NSString, AnyObject>::dictionaryWithContentsOfURL(url) };
    if let Some(d) = dict {
        let key = NSString::from_str("thumbnailPath");
        if let Some(val) = d.objectForKey(&key)
            && let Ok(s) = val.downcast::<NSString>()
        {
            let p = PathBuf::from(s.to_string());
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let stem = path.file_stem()?.to_str()?;
    let parent = path.parent()?;
    for ext in ["heic", "jpg", "png"] {
        let candidate = parent.join(".thumbnails").join(format!("{stem}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn first_image_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let hidden = p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'));
            let is_img = p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "heic" | "jpg" | "jpeg" | "png" | "webp" | "tiff" | "tif"
                )
            });
            !hidden && is_img && p.is_file()
        })
        .collect();
    entries.sort();
    entries.into_iter().next()
}

/// Decodes a ~512px thumbnail of the active wallpaper solar frame and blurs it in pure Rust (< 1 ms).
fn render_pure_rust_blur(url: &NSURL, local_hour: u32) -> Option<(Retained<CGImage>, f64)> {
    let thumb = unsafe { load_downsampled_wallpaper_cgimage(url, local_hour, 512) }?;
    let w = CGImage::width(Some(&thumb));
    let h = CGImage::height(Some(&thumb));
    if w < 8 || h < 8 {
        return None;
    }

    let bytes_per_row = w * 4;
    let mut pixels = vec![0u8; bytes_per_row * h];
    let cs = CGColorSpace::new_device_rgb()?;
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0;

    let ctx = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr() as *mut c_void,
            w,
            h,
            8,
            bytes_per_row,
            Some(&cs),
            bitmap_info,
        )
    }?;

    CGContext::draw_image(
        Some(&ctx),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64)),
        Some(&thumb),
    );

    // 3-pass separable box blur with radius proportional to width (~11px at 512px ≈ Gaussian σ ≈ 22 at 1024px).
    let radius = ((w as f64 * 0.022).round() as usize).clamp(4, 18);
    let mut scratch = vec![0u8; pixels.len()];
    for _ in 0..3 {
        box_blur_h(&pixels, &mut scratch, w, h, radius);
        box_blur_v(&scratch, &mut pixels, w, h, radius);
    }

    // Subtle Apple vibrancy lift (saturation 1.10, contrast 1.02) + exact average perceived luminance.
    let lum = apply_vibrancy_and_luminance(&mut pixels);

    // CGBitmapContextCreateImage snapshots our in-place mutated RGBA8 buffer (~576 KB).
    let blurred_cg = CGBitmapContextCreateImage(Some(&ctx))?;
    Some((blurred_cg.into(), lum))
}

/// O(1)-per-pixel edge-clamped horizontal box blur on opaque RGBA8 pixels.
fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let div = (2 * r + 1) as u32;
    let half = div / 2;
    for y in 0..h {
        let row = y * w * 4;
        let first_r = src[row] as u32;
        let first_g = src[row + 1] as u32;
        let first_b = src[row + 2] as u32;

        let mut sr = first_r * (r as u32 + 1);
        let mut sg = first_g * (r as u32 + 1);
        let mut sb = first_b * (r as u32 + 1);

        for x in 1..=r {
            let cx = x.min(w - 1);
            let idx = row + cx * 4;
            sr += src[idx] as u32;
            sg += src[idx + 1] as u32;
            sb += src[idx + 2] as u32;
        }

        for x in 0..w {
            let out = row + x * 4;
            dst[out] = ((sr + half) / div) as u8;
            dst[out + 1] = ((sg + half) / div) as u8;
            dst[out + 2] = ((sb + half) / div) as u8;
            dst[out + 3] = 255;

            let rem_x = x.saturating_sub(r);
            let add_x = (x + r + 1).min(w - 1);
            let ri = row + rem_x * 4;
            let ai = row + add_x * 4;
            sr = sr + src[ai] as u32 - src[ri] as u32;
            sg = sg + src[ai + 1] as u32 - src[ri + 1] as u32;
            sb = sb + src[ai + 2] as u32 - src[ri + 2] as u32;
        }
    }
}

/// O(1)-per-pixel edge-clamped vertical box blur on opaque RGBA8 pixels.
fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let div = (2 * r + 1) as u32;
    let half = div / 2;
    let stride = w * 4;
    for x in 0..w {
        let col = x * 4;
        let first_r = src[col] as u32;
        let first_g = src[col + 1] as u32;
        let first_b = src[col + 2] as u32;

        let mut sr = first_r * (r as u32 + 1);
        let mut sg = first_g * (r as u32 + 1);
        let mut sb = first_b * (r as u32 + 1);

        for y in 1..=r {
            let cy = y.min(h - 1);
            let idx = cy * stride + col;
            sr += src[idx] as u32;
            sg += src[idx + 1] as u32;
            sb += src[idx + 2] as u32;
        }

        for y in 0..h {
            let out = y * stride + col;
            dst[out] = ((sr + half) / div) as u8;
            dst[out + 1] = ((sg + half) / div) as u8;
            dst[out + 2] = ((sb + half) / div) as u8;
            dst[out + 3] = 255;

            let rem_y = y.saturating_sub(r);
            let add_y = (y + r + 1).min(h - 1);
            let ri = rem_y * stride + col;
            let ai = add_y * stride + col;
            sr = sr + src[ai] as u32 - src[ri] as u32;
            sg = sg + src[ai + 1] as u32 - src[ri + 1] as u32;
            sb = sb + src[ai + 2] as u32 - src[ri + 2] as u32;
        }
    }
}

/// Applies subtle macOS Launchpad saturation/contrast lift and returns average luminance (0.0..1.0).
fn apply_vibrancy_and_luminance(pixels: &mut [u8]) -> f64 {
    let sat = 1.10_f32;
    let contrast = 1.02_f32;
    let mut lum_sum = 0.0_f64;
    let count = (pixels.len() / 4).max(1);

    for px in pixels.chunks_exact_mut(4) {
        let r = px[0] as f32 / 255.0;
        let g = px[1] as f32 / 255.0;
        let b = px[2] as f32 / 255.0;
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;

        let r2 = ((luma + (r - luma) * sat - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
        let g2 = ((luma + (g - luma) * sat - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
        let b2 = ((luma + (b - luma) * sat - 0.5) * contrast + 0.5).clamp(0.0, 1.0);

        px[0] = (r2 * 255.0 + 0.5) as u8;
        px[1] = (g2 * 255.0 + 0.5) as u8;
        px[2] = (b2 * 255.0 + 0.5) as u8;
        px[3] = 255;

        lum_sum += (0.2126 * r2 + 0.7152 * g2 + 0.0722 * b2) as f64;
    }

    (lum_sum / count as f64).clamp(0.0, 1.0)
}

/// Uses ImageIO's hardware thumbnail decoder (`CGImageSourceCreateThumbnailAtIndex`) to decode
/// directly at `max_px` (512px) instead of decoding a 6016×6016 full-res HEIC frame.
unsafe fn load_downsampled_wallpaper_cgimage(
    url: &NSURL,
    local_hour: u32,
    max_px: i32,
) -> Option<Retained<CGImage>> {
    let cf_url: &CFURL = unsafe { &*(url as *const NSURL as *const CFURL) };
    let src = unsafe { CGImageSource::with_url(cf_url, None) }?;
    let count = unsafe { src.count() };
    if count == 0 {
        return None;
    }

    let idx = if count == 1 {
        0
    } else if count == 8 {
        match local_hour {
            0..=4 | 22..=23 => 1,
            5..=7 => 2,
            8..=10 => 3,
            11..=14 => 4,
            15..=17 => 5,
            18..=19 => 6,
            _ => 7,
        }
    } else {
        ((local_hour as usize * count) / 24).min(count - 1)
    };

    let k_always: &NSString =
        unsafe { &*(kCGImageSourceCreateThumbnailFromImageAlways as *const _ as *const NSString) };
    let k_transform: &NSString =
        unsafe { &*(kCGImageSourceCreateThumbnailWithTransform as *const _ as *const NSString) };
    let k_max_px: &NSString =
        unsafe { &*(kCGImageSourceThumbnailMaxPixelSize as *const _ as *const NSString) };
    let k_cache: &NSString =
        unsafe { &*(kCGImageSourceShouldCache as *const _ as *const NSString) };
    let k_cache_imm: &NSString =
        unsafe { &*(kCGImageSourceShouldCacheImmediately as *const _ as *const NSString) };

    let v_true = NSNumber::new_bool(true);
    let v_false = NSNumber::new_bool(false);
    let v_max = NSNumber::new_i32(max_px);

    let keys: [&NSString; 5] = [k_always, k_transform, k_max_px, k_cache, k_cache_imm];
    let vals: [&AnyObject; 5] = [
        v_true.as_ref(),
        v_true.as_ref(),
        v_max.as_ref(),
        v_false.as_ref(),
        v_false.as_ref(),
    ];
    let ns_opts = NSDictionary::from_slices(&keys, &vals);
    let cf_opts: &CFDictionary = unsafe { &*(&*ns_opts as *const _ as *const CFDictionary) };

    unsafe { src.thumbnail_at_index(idx, Some(cf_opts)) }
        .or_else(|| unsafe { src.image_at_index(idx, None) })
        .map(Into::into)
}

fn current_local_hour() -> u32 {
    #[repr(C)]
    struct Tm {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
        tm_gmtoff: isize,
        tm_zone: *const std::ffi::c_char,
    }
    unsafe extern "C" {
        fn time(t: *mut isize) -> isize;
        fn localtime_r(timep: *const isize, result: *mut Tm) -> *mut Tm;
    }
    unsafe {
        let now = time(std::ptr::null_mut());
        let mut tm = std::mem::zeroed::<Tm>();
        if !localtime_r(&now, &mut tm).is_null() {
            return tm.tm_hour.clamp(0, 23) as u32;
        }
    }
    14
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_wallpaper_is_replaced_and_a_stale_render_cannot_win() {
        let mut cache = WallpaperCache::new();
        let job = |revision| Render {
            path: String::new(),
            hour: 1,
            revision,
        };
        cache.next = Some(job(0));
        let busy = cache.begin().unwrap();
        cache.invalidate();
        cache.next = Some(job(cache.revision));
        assert!(cache.begin().is_none());
        assert!(!cache.finish((busy.revision, None)));
        assert_eq!(cache.begin().unwrap().revision, 1);
        cache.invalidate();
        assert!(!cache.finish((1, None)));
        assert!(cache.begin().is_none());
    }

    #[test]
    fn resolves_builtin_madesktop_wallpaper_thumbnail_when_present() {
        let sample = Path::new("/System/Library/Desktop Pictures/Big Sur.madesktop");
        if sample.is_file() {
            let ns = NSString::from_str(&sample.to_string_lossy());
            let url = NSURL::fileURLWithPath(&ns);
            let resolved = resolve_wallpaper_image_url(&url, sample);
            assert!(
                resolved.is_some(),
                "built-in .madesktop wallpaper must resolve to its thumbnail image"
            );
        }
    }

    #[test]
    fn resolves_first_image_from_wallpaper_shuffle_folder() {
        let root =
            std::env::temp_dir().join(format!("pano-wallpaper-dir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".hidden.png"), b"x").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        std::fs::write(root.join("01-sunset.heic"), b"x").unwrap();

        let found = first_image_in_dir(&root).expect("should pick visible image");
        assert_eq!(found.file_name().unwrap(), "01-sunset.heic");

        let _ = std::fs::remove_dir_all(&root);
    }
}
