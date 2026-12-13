use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

use objc2::runtime::AnyObject;
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL,
};
use objc2_core_graphics::CGImage;
use objc2_image_io::{
    CGImageSource, kCGImagePropertyGIFDelayTime, kCGImagePropertyGIFDictionary,
    kCGImagePropertyGIFUnclampedDelayTime, kCGImagePropertyOrientation,
    kCGImagePropertyPNGDictionary, kCGImagePropertyWebPDelayTime, kCGImagePropertyWebPDictionary,
    kCGImagePropertyWebPUnclampedDelayTime, kCGImageSourceShouldCache,
    kCGImageSourceShouldCacheImmediately,
};

use crate::core::viewport::ExifOrientation;

const MAX_ANIMATION_FRAMES: usize = 300;
const MAX_ANIMATION_BYTES: usize = 128 * 1024 * 1024; // Budget for decoded animation frames.

#[derive(Debug)]
pub struct DecodedFrame {
    pub image: CFRetained<CGImage>,
    pub delay_secs: f64,
}

#[derive(Debug)]
pub struct DecodedImage {
    pub path: PathBuf,
    pub frames: Vec<DecodedFrame>,
    pub raw_width: usize,
    pub raw_height: usize,
    pub exif: ExifOrientation,
    pub file_size: u64,
    pub estimated_bytes: usize,
}

impl DecodedImage {
    pub fn first_image(&self) -> &CGImage {
        &self.frames[0].image
    }

    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// Casts a `CGImage` reference to `&AnyObject` for `CALayer::setContents`.
    ///
    /// Safety: CoreGraphics `CGImageRef` is a CoreFoundation type accepted directly
    /// as an Objective-C object by `CALayer.contents`.
    pub fn cg_image_as_any_object(img: &CGImage) -> &AnyObject {
        unsafe { &*(img as *const CGImage as *const AnyObject) }
    }
}

/// Decodes an image file via native macOS `ImageIO` with eager decompression,
/// Display P3/wide-gamut preservation, EXIF orientation metadata, and animated GIF/WebP/APNG support.
pub fn decode_image_file(path: &Path) -> Result<DecodedImage, String> {
    let file_size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let url = CFURL::from_file_path(path)
        .ok_or_else(|| format!("Invalid file path: {}", path.display()))?;

    let source = unsafe { CGImageSource::with_url(&url, None) }
        .ok_or_else(|| format!("Unable to open image source: {}", path.display()))?;

    let count = unsafe { source.count() };
    if count == 0 {
        return Err(format!(
            "Image contains no readable frames: {}",
            path.display()
        ));
    }

    // Eagerly decode pixel buffers off the main thread so layer swap is 0ms with no stutter.
    let options = build_decode_options();

    // Check if this is an animated image (GIF / Animated WebP / APNG) vs multi-image container (HEIC / RAW / ICO).
    let primary_idx = unsafe { source.primary_image_index() }.min(count - 1);
    let primary_props = unsafe { source.properties_at_index(primary_idx, None) };
    let exif = primary_props
        .as_deref()
        .map(extract_exif_orientation)
        .unwrap_or(ExifOrientation::Up);

    let is_animated = count > 1
        && primary_props
            .as_deref()
            .map(has_animation_dictionary)
            .unwrap_or(false);

    let mut frames = Vec::new();
    let mut estimated_bytes: usize = 0;

    if is_animated {
        let frame_limit = count.min(MAX_ANIMATION_FRAMES);
        for idx in 0..frame_limit {
            if let Some(cg_img) = unsafe { source.image_at_index(idx, Some(options.as_opaque())) } {
                let delay = unsafe { source.properties_at_index(idx, None) }
                    .as_deref()
                    .and_then(extract_frame_delay)
                    .unwrap_or(0.1);
                let frame_bytes = decoded_frame_bytes(&cg_img);
                if !frames.is_empty()
                    && estimated_bytes.saturating_add(frame_bytes) > MAX_ANIMATION_BYTES
                {
                    break;
                }
                estimated_bytes = estimated_bytes.saturating_add(frame_bytes);
                frames.push(DecodedFrame {
                    image: cg_img,
                    delay_secs: normalize_frame_delay(delay),
                });
            }
        }
    } else if let Some(cg_img) =
        unsafe { source.image_at_index(primary_idx, Some(options.as_opaque())) }
    {
        estimated_bytes = decoded_frame_bytes(&cg_img);
        frames.push(DecodedFrame {
            image: cg_img,
            delay_secs: 0.0,
        });
    }

    if frames.is_empty() {
        return Err(format!("Failed to decode image pixels: {}", path.display()));
    }

    let raw_width = CGImage::width(Some(&frames[0].image));
    let raw_height = CGImage::height(Some(&frames[0].image));

    Ok(DecodedImage {
        path: path.to_path_buf(),
        frames,
        raw_width,
        raw_height,
        exif,
        file_size,
        estimated_bytes,
    })
}

fn decoded_frame_bytes(image: &CGImage) -> usize {
    CGImage::bytes_per_row(Some(image)).saturating_mul(CGImage::height(Some(image)))
}

fn build_decode_options() -> CFRetained<CFDictionary<CFString, CFBoolean>> {
    unsafe {
        let keys = [
            kCGImageSourceShouldCache,
            kCGImageSourceShouldCacheImmediately,
        ];
        let yes = CFBoolean::new(true);
        let values = [yes, yes];
        CFDictionary::from_slices(&keys, &values)
    }
}

fn dict_get_raw(dict: &CFDictionary, key: &CFString) -> Option<*const c_void> {
    let val = unsafe { dict.value(key as *const CFString as *const c_void) };
    if val.is_null() { None } else { Some(val) }
}

fn extract_exif_orientation(props: &CFDictionary) -> ExifOrientation {
    let key = unsafe { kCGImagePropertyOrientation };
    let Some(raw_val) = dict_get_raw(props, key) else {
        return ExifOrientation::Up;
    };
    let cf_type = unsafe { &*(raw_val as *const CFType) };
    let Some(num) = cf_type.downcast_ref::<CFNumber>() else {
        return ExifOrientation::Up;
    };
    num.as_i32()
        .map(|v| ExifOrientation::from_u32(v as u32))
        .unwrap_or(ExifOrientation::Up)
}

fn has_animation_dictionary(props: &CFDictionary) -> bool {
    unsafe {
        if dict_get_raw(props, kCGImagePropertyGIFDictionary).is_some() {
            return true;
        }
        if dict_get_raw(props, kCGImagePropertyWebPDictionary).is_some() {
            return true;
        }
        if let Some(png_raw) = dict_get_raw(props, kCGImagePropertyPNGDictionary) {
            let cf_type = &*(png_raw as *const CFType);
            if let Some(png_dict) = cf_type.downcast_ref::<CFDictionary>() {
                let k1 = CFString::from_str("UnclampedDelayTime");
                let k2 = CFString::from_str("DelayTime");
                if dict_get_raw(png_dict, &k1).is_some() || dict_get_raw(png_dict, &k2).is_some() {
                    return true;
                }
            }
        }
        false
    }
}

fn extract_frame_delay(props: &CFDictionary) -> Option<f64> {
    unsafe {
        // GIF
        if let Some(sub) = dict_get_subdict(props, kCGImagePropertyGIFDictionary)
            && let Some(d) = dict_get_f64(sub, kCGImagePropertyGIFUnclampedDelayTime)
                .filter(|&v| v > 0.0)
                .or_else(|| dict_get_f64(sub, kCGImagePropertyGIFDelayTime))
        {
            return Some(d);
        }
        // WebP
        if let Some(sub) = dict_get_subdict(props, kCGImagePropertyWebPDictionary)
            && let Some(d) = dict_get_f64(sub, kCGImagePropertyWebPUnclampedDelayTime)
                .filter(|&v| v > 0.0)
                .or_else(|| dict_get_f64(sub, kCGImagePropertyWebPDelayTime))
        {
            return Some(d);
        }
        // APNG
        if let Some(sub) = dict_get_subdict(props, kCGImagePropertyPNGDictionary) {
            let k1 = CFString::from_str("UnclampedDelayTime");
            let k2 = CFString::from_str("DelayTime");
            if let Some(d) = dict_get_f64(sub, &k1)
                .filter(|&v| v > 0.0)
                .or_else(|| dict_get_f64(sub, &k2))
            {
                return Some(d);
            }
        }
        None
    }
}

unsafe fn dict_get_subdict<'a>(dict: &'a CFDictionary, key: &CFString) -> Option<&'a CFDictionary> {
    let raw = dict_get_raw(dict, key)?;
    let cf_type = unsafe { &*(raw as *const CFType) };
    cf_type.downcast_ref::<CFDictionary>()
}

unsafe fn dict_get_f64(dict: &CFDictionary, key: &CFString) -> Option<f64> {
    let raw = dict_get_raw(dict, key)?;
    let cf_type = unsafe { &*(raw as *const CFType) };
    cf_type.downcast_ref::<CFNumber>()?.as_f64()
}

/// Standard browser/ImageIO GIF frame delay clamping: delays <= 10ms default to 100ms,
/// otherwise minimum 20ms (50fps) to prevent runaway CPU timers.
fn normalize_frame_delay(delay: f64) -> f64 {
    if !delay.is_finite() || delay <= 0.011 {
        0.1
    } else {
        delay.max(0.02)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    // Valid minimal 1x1 red RGBA PNG
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn decodes_real_png_via_macos_imageio() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("velo_imageio_test_{nanos}.png"));
        fs::write(&path, TINY_PNG).unwrap();

        let decoded = decode_image_file(&path).expect("ImageIO should decode PNG");
        assert_eq!(decoded.raw_width, 1);
        assert_eq!(decoded.raw_height, 1);
        assert_eq!(decoded.frames.len(), 1);
        let row_bytes = CGImage::bytes_per_row(Some(decoded.first_image()));
        assert!(row_bytes > 0);
        assert_eq!(decoded.estimated_bytes, row_bytes * decoded.raw_height);
        assert!(!decoded.is_animated());
        assert_eq!(decoded.exif, ExifOrientation::Up);

        let _ = fs::remove_file(&path);
    }
}
