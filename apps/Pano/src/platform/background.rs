use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use objc2::rc::Retained;
use objc2_core_foundation::{CFData, CFNumber, CFString, CFType};
use objc2_core_graphics::CGImage;
use objc2_image_io::{
    CGImageSource, CGImageSourceStatus, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
};

use crate::core::storage;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PIXELS: i64 = 100_000_000;

pub(crate) struct DecodedImage(Retained<CGImage>);

unsafe impl Send for DecodedImage {}

impl DecodedImage {
    pub(crate) fn image(&self) -> &Retained<CGImage> {
        &self.0
    }
}

#[derive(Debug)]
pub(crate) enum ImageError {
    File(io::Error),
    TooLarge,
    Invalid,
}

pub(crate) fn load(selection: Option<&Path>, max_edge: i32) -> Result<DecodedImage, ImageError> {
    let stored = storage::app_support_dir().join("background.image");
    load_from(selection, &stored, max_edge)
}

fn load_from(
    selection: Option<&Path>,
    stored: &Path,
    max_edge: i32,
) -> Result<DecodedImage, ImageError> {
    let file = File::open(selection.unwrap_or(stored)).map_err(ImageError::File)?;
    let metadata = file.metadata().map_err(ImageError::File)?;
    if !metadata.is_file() {
        return Err(ImageError::Invalid);
    }
    if metadata.len() > MAX_BYTES {
        return Err(ImageError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(ImageError::File)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(ImageError::TooLarge);
    }
    let image = decode(&bytes, max_edge)?;
    if selection.is_some() {
        storage::write_atomic(stored, &bytes).map_err(ImageError::File)?;
    }
    Ok(image)
}

fn decode(bytes: &[u8], max_edge: i32) -> Result<DecodedImage, ImageError> {
    let data = CFData::from_bytes(bytes);
    let source = unsafe { CGImageSource::with_data(&data, None) }.ok_or(ImageError::Invalid)?;
    if unsafe { source.count() } == 0 {
        return Err(ImageError::Invalid);
    }
    let index = unsafe { source.primary_image_index() };
    let properties =
        unsafe { source.properties_at_index(index, None) }.ok_or(ImageError::Invalid)?;
    let properties = unsafe { properties.cast_unchecked::<CFString, CFType>() };
    let dimension = |key: &CFString| {
        properties
            .get(key)
            .and_then(|value| value.downcast_ref::<CFNumber>()?.as_i64())
            .filter(|size| *size > 0)
            .ok_or(ImageError::Invalid)
    };
    let width = dimension(unsafe { kCGImagePropertyPixelWidth })?;
    let height = dimension(unsafe { kCGImagePropertyPixelHeight })?;
    if width.max(height) > 32768 || width * height > MAX_PIXELS {
        return Err(ImageError::TooLarge);
    }
    let image = mistkit::thumbnail::from_source(&source, index, max_edge.clamp(1, 6144))
        .ok_or(ImageError::Invalid)?;
    if unsafe { source.status_at_index(index) } != CGImageSourceStatus::StatusComplete {
        return Err(ImageError::Invalid);
    }
    Ok(DecodedImage(image.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn import_keeps_a_valid_copy_and_rejects_bad_replacements() {
        let dir = std::env::temp_dir().join(format!("pano-image-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let original = dir.join("photo.png");
        let stored = dir.join("background.image");
        fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/assets/AppIcon.png"),
            &original,
        )
        .unwrap();
        let imported = load_from(Some(&original), &stored, 256).unwrap();
        assert_eq!(CGImage::width(Some(imported.image())), 256);
        let valid = fs::read(&original).unwrap();
        fs::write(&original, b"not an image").unwrap();
        assert!(matches!(
            load_from(Some(&original), &stored, 256),
            Err(ImageError::Invalid)
        ));
        File::create(&original)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(matches!(
            load_from(Some(&original), &stored, 256),
            Err(ImageError::TooLarge)
        ));
        fs::remove_file(original).unwrap();
        assert_eq!(fs::read(&stored).unwrap(), valid);
        assert!(load_from(None, &stored, 128).is_ok());
        fs::remove_dir_all(dir).unwrap();
    }
}
