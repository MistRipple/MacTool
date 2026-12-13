use std::path::Path;

use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CFURL,
};
use objc2_core_graphics::CGImage;
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceShouldCacheImmediately, kCGImageSourceThumbnailMaxPixelSize,
};

pub const THUMBNAIL_MAX_PX: i32 = 320;
pub const OCR_MAX_PX: i32 = 2048;

#[derive(Debug, Clone)]
pub struct NormalizedImage {
    pub primary_bytes: Vec<u8>,
    pub ext: String,
    pub thumb_jpeg: Option<Vec<u8>>,
    pub width: i32,
    pub height: i32,
}

/// Decodes raw clipboard image bytes via native macOS `ImageIO`, transcodes uncompressed TIFF
/// into lossless PNG so disk usage stays lean, and produces a 320px JPEG thumbnail.
pub fn normalize_clipboard_image(
    raw_bytes: &[u8],
    preferred_ext: &str,
) -> Result<NormalizedImage, String> {
    let cf_data = CFData::from_bytes(raw_bytes);
    let source = unsafe { CGImageSource::with_data(&cf_data, None) }
        .ok_or_else(|| "ImageIO 无法识别剪贴板图像数据".to_string())?;
    if unsafe { source.count() } == 0 {
        return Err("剪贴板图像不包含有效帧".to_string());
    }

    let primary_idx = unsafe { source.primary_image_index() };
    let full_img = unsafe { source.image_at_index(primary_idx, None) }
        .ok_or_else(|| "ImageIO 解码剪贴板图像失败".to_string())?;

    let width = CGImage::width(Some(&full_img)) as i32;
    let height = CGImage::height(Some(&full_img)) as i32;
    if width <= 0 || height <= 0 {
        return Err("图像尺寸无效".to_string());
    }

    // Keep compact formats (png/jpg/gif/webp/heic) as-is; convert uncompressed TIFF to PNG.
    let (primary_bytes, ext) = if matches!(
        preferred_ext,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic"
    ) {
        (raw_bytes.to_vec(), preferred_ext.to_string())
    } else {
        let png = encode_cg_image(&full_img, "public.png", None)?;
        (png, "png".to_string())
    };

    let thumb_jpeg = create_thumbnail_cg_image(&source, primary_idx, THUMBNAIL_MAX_PX)
        .and_then(|thumb| encode_cg_image(&thumb, "public.jpeg", Some(0.82)).ok());

    Ok(NormalizedImage {
        primary_bytes,
        ext,
        thumb_jpeg,
        width,
        height,
    })
}

/// Decodes an image file on disk as a `CGImage`, optionally downsampled to `max_px`
/// (used by the background Vision OCR worker to cap memory on 5K screenshots).
pub fn decode_file_cg_image(
    path: &Path,
    max_px: Option<i32>,
) -> Result<CFRetained<CGImage>, String> {
    let url =
        CFURL::from_file_path(path).ok_or_else(|| format!("无效图像路径: {}", path.display()))?;
    let source = unsafe { CGImageSource::with_url(&url, None) }
        .ok_or_else(|| format!("ImageIO 无法打开图像: {}", path.display()))?;
    if unsafe { source.count() } == 0 {
        return Err("图像文件无有效帧".to_string());
    }
    let idx = unsafe { source.primary_image_index() };
    if let Some(limit) = max_px {
        if limit <= 0 {
            return Err("图像尺寸上限无效".into());
        }
        return create_thumbnail_cg_image(&source, idx, limit)
            .ok_or_else(|| "ImageIO 无法生成指定尺寸的图像".to_string());
    }
    unsafe { source.image_at_index(idx, None) }.ok_or_else(|| "ImageIO 解码图像失败".to_string())
}

fn create_thumbnail_cg_image(
    source: &CGImageSource,
    index: usize,
    max_px: i32,
) -> Option<CFRetained<CGImage>> {
    unsafe {
        let yes = CFBoolean::new(true);
        let max_num = CFNumber::new_i32(max_px);
        let keys = [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceShouldCacheImmediately,
            kCGImageSourceThumbnailMaxPixelSize,
        ];
        let v_yes: &CFType = yes.as_ref();
        let v_num: &CFType = max_num.as_ref();
        let vals = [v_yes, v_yes, v_yes, v_num];
        let opts = CFDictionary::from_slices(&keys, &vals);
        source.thumbnail_at_index(index, Some(opts.as_opaque()))
    }
}

/// Encodes a `CGImage` to a given UTI (`public.png`, `public.jpeg`, etc.).
pub fn encode_cg_image(
    image: &CGImage,
    uti: &str,
    quality: Option<f64>,
) -> Result<Vec<u8>, String> {
    let mut_data =
        CFMutableData::new(None, 0).ok_or_else(|| "创建 CFMutableData 失败".to_string())?;
    let uti_cf = CFString::from_str(uti);
    let dest = unsafe { CGImageDestination::with_data(&mut_data, &uti_cf, 1, None) }
        .ok_or_else(|| format!("创建 ImageIO 编码器失败: {uti}"))?;

    unsafe {
        if let Some(q) = quality {
            let q_num = CFNumber::new_f64(q);
            let keys = [kCGImageDestinationLossyCompressionQuality];
            let vals = [&*q_num];
            let props = CFDictionary::from_slices(&keys, &vals);
            dest.add_image(image, Some(props.as_opaque()));
        } else {
            dest.add_image(image, None);
        }
        if !dest.finalize() {
            return Err("ImageIO 写入图像失败".to_string());
        }
    }

    Ok(mut_data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_normalizes_real_png_image() {
        // Minimal valid 1x1 red PNG
        let png_1x1: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let norm = normalize_clipboard_image(png_1x1, "tiff").unwrap();
        assert_eq!(norm.ext, "png");
        assert_eq!(norm.width, 1);
        assert_eq!(norm.height, 1);
        assert!(norm.primary_bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        assert!(norm.thumb_jpeg.is_some());
    }
}
