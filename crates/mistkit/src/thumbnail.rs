//! Native ImageIO downsampling. Never fall back to full-resolution image decoding.
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFType, CFURL};
use objc2_core_graphics::CGImage;
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCacheImmediately,
    kCGImageSourceThumbnailMaxPixelSize,
};
use std::path::Path;

pub fn from_file(path: &Path, max_px: i32) -> Option<CFRetained<CGImage>> {
    let url = CFURL::from_file_path(path)?;
    let source = unsafe { CGImageSource::with_url(&url, None) }?;
    if unsafe { source.count() } == 0 {
        return None;
    }
    from_source(&source, unsafe { source.primary_image_index() }, max_px)
}

pub fn from_source(
    source: &CGImageSource,
    index: usize,
    max_px: i32,
) -> Option<CFRetained<CGImage>> {
    if max_px <= 0 || index >= unsafe { source.count() } {
        return None;
    }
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
