use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use objc2::rc::Retained;
use objc2_core_foundation::{CFData, CFNumber, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGInterpolationQuality, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageSource, CGImageSourceStatus, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
};

use crate::core::storage;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PIXELS: i64 = 100_000_000;

pub(crate) struct DecodedImage(Vec<Retained<CGImage>>);

unsafe impl Send for DecodedImage {}

impl DecodedImage {
    pub(crate) fn levels(&self) -> &[Retained<CGImage>] {
        &self.0
    }

    fn with_blur_levels(original: Retained<CGImage>) -> Option<Self> {
        let width = CGImage::width(Some(&original));
        let height = CGImage::height(Some(&original));
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
        let mut levels = vec![original];
        for edge in [1280, 905, 640, 453, 320, 226, 160, 113, 80, 57] {
            let scale = f64::from(edge) / width.max(height) as f64;
            let cols = (width as f64 * scale).round().max(1.0) as usize;
            let rows = (height as f64 * scale).round().max(1.0) as usize;
            let mut pixels = vec![[0u8; 4]; rows * cols];
            let context = unsafe {
                CGBitmapContextCreate(
                    pixels.as_mut_ptr().cast(),
                    cols,
                    rows,
                    8,
                    cols * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0,
                )
            }?;
            CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
            CGContext::draw_image(
                Some(&context),
                CGRect::new(CGPoint::ZERO, CGSize::new(cols as f64, rows as f64)),
                Some(levels.last()?),
            );
            smooth(&mut pixels, cols);
            levels.push(CGBitmapContextCreateImage(Some(&context))?.into());
        }
        Some(Self(levels))
    }
}

fn smooth(pixels: &mut [[u8; 4]], width: usize) {
    let mut scratch = vec![[0; 4]; pixels.len()];
    let filter = |left: &[u8; 4], center: &[u8; 4], right: &[u8; 4]| {
        std::array::from_fn(|channel| {
            let sum = u16::from(left[channel])
                + 2 * u16::from(center[channel])
                + u16::from(right[channel]);
            ((sum + 2) / 4) as u8
        })
    };
    for _ in 0..2 {
        for (row, output) in pixels
            .chunks_exact(width)
            .zip(scratch.chunks_exact_mut(width))
        {
            for (col, pixel) in output.iter_mut().enumerate() {
                *pixel = filter(
                    &row[col.saturating_sub(1)],
                    &row[col],
                    &row[(col + 1).min(width - 1)],
                );
            }
        }
        let last_row = pixels.len() - width;
        for (index, pixel) in pixels.iter_mut().enumerate() {
            let above = if index < width { index } else { index - width };
            let below = if index >= last_row {
                index
            } else {
                index + width
            };
            *pixel = filter(&scratch[above], &scratch[index], &scratch[below]);
        }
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
    DecodedImage::with_blur_levels(image.into()).ok_or(ImageError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn smoothing_preserves_uniform_edges_and_reduces_contrast() {
        let mut single_column = vec![[72, 83, 95, 128]; 12];
        smooth(&mut single_column, 1);
        assert_eq!(single_column, vec![[72, 83, 95, 128]; 12]);
        let mut pixels = vec![[0, 0, 0, 255]; 81];
        pixels[40] = [240, 128, 64, 255];
        smooth(&mut pixels, 9);
        let peak = pixels[40][0];
        assert!(peak < 240 && peak > pixels[39][0] && pixels[39][0] > 0);
        assert_eq!(pixels[39], pixels[31]);
        assert!(pixels.iter().all(|pixel| pixel[3] == 255));
        smooth(&mut pixels, 9);
        assert!(pixels[40][0] < peak);
    }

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
        assert_eq!(CGImage::width(Some(&imported.levels()[0])), 256);
        assert_eq!(CGImage::width(Some(imported.levels().last().unwrap())), 57);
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
