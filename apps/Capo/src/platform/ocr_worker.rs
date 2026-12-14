//! Recognize the selected crop in a disposable Vision process.

use mistkit::recognition::{self, Input};
use std::io::{self, Read, Write};
use std::process::Command;

use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapContextGetData, CGColorSpace,
    CGContext, CGImage,
};

use crate::core::geometry::Rect;
use crate::platform::ocr::{OcrLine, OcrResult, recognize_in_worker};

// One grayscale sample per original pixel. Keep coordinate mapping exact even
// for small glyphs. No PNG compression, full-color duplicate, or temp file.
const MAX_PIXELS: usize = 64 * 1024 * 1024;
const HEADER: usize = 8;

fn dimensions(width: usize, height: usize) -> Option<usize> {
    let size = width.checked_mul(height)?;
    (size > 0 && size <= MAX_PIXELS && width <= 65535 && height <= 65535).then_some(size)
}

fn pixels(image: &CGImage) -> Option<memmap2::MmapMut> {
    let w = CGImage::width(Some(image));
    let h = CGImage::height(Some(image));
    let size = dimensions(w, h)?;
    // Anonymous storage is unmapped immediately after the pipe write instead of
    // sitting in the process allocator after a large screenshot.
    let mut data = memmap2::MmapMut::map_anon(size + HEADER).ok()?;
    data[HEADER..].fill(255);
    data[..4].copy_from_slice(&(w as u32).to_le_bytes());
    data[4..HEADER].copy_from_slice(&(h as u32).to_le_bytes());
    let gray = CGColorSpace::new_device_gray()?;
    // SAFETY: the context is dropped before moving the owned, exact-size backing
    // storage. White background keeps transparent text crops readable.
    let context = unsafe {
        CGBitmapContextCreate(
            data[HEADER..].as_mut_ptr().cast(),
            w,
            h,
            8,
            w,
            Some(&gray),
            0,
        )
    }?;
    CGContext::draw_image(
        Some(&context),
        CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
        Some(image),
    );
    drop(context);
    Some(data)
}

fn read_crop(mut input: impl Read) -> Option<CFRetained<CGImage>> {
    let mut header = [0; HEADER];
    input.read_exact(&mut header).ok()?;
    let w = u32::from_le_bytes(header[..4].try_into().ok()?) as usize;
    let h = u32::from_le_bytes(header[4..].try_into().ok()?) as usize;
    let size = dimensions(w, h)?;
    let gray = CGColorSpace::new_device_gray()?;
    let context =
        unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w, Some(&gray), 0) }?;
    // SAFETY: Quartz owns w*h bytes with the requested row stride. Finish
    // writing before making the immutable image and do not alias the context.
    let data = CGBitmapContextGetData(Some(&context)).cast::<u8>();
    if data.is_null() {
        return None;
    }
    input
        .read_exact(unsafe { std::slice::from_raw_parts_mut(data, size) })
        .ok()?;
    if input.read(&mut [0]).ok()? != 0 {
        return None;
    }
    CGBitmapContextCreateImage(Some(&context))
}
const MAX_RESULT_BYTES: u64 = 64 * 1024 * 1024;
type WireLine = (String, f32, [f64; 4], Vec<[f64; 4]>);

fn bounds(r: Rect) -> [f64; 4] {
    [r.x, r.y, r.width, r.height]
}
fn rect([x, y, w, h]: [f64; 4]) -> Rect {
    Rect::new(x, y, w, h)
}

fn worker() -> i32 {
    let result = objc2::rc::autoreleasepool(|_| -> Result<Vec<WireLine>, String> {
        let image = read_crop(io::stdin().lock()).ok_or("Could not decode the selected image")?;
        Ok(recognize_in_worker(&image)?
            .lines
            .into_iter()
            .map(|line| {
                (
                    line.text,
                    line.confidence,
                    bounds(line.norm_rect),
                    line.char_norm_rects.into_iter().map(bounds).collect(),
                )
            })
            .collect())
    });
    let reply = match result {
        Ok(lines) => (None, lines),
        Err(error) => (Some(error), Vec::new()),
    };
    let mut output = io::stdout().lock();
    // Emit one compact record. Separate it from any preceding test-runner output.
    if writeln!(output).is_ok()
        && serde_json::to_writer(&mut output, &reply).is_ok()
        && output.flush().is_ok()
    {
        0
    } else {
        1
    }
}

/// Dispatch before AppKit startup and the single-instance check.
pub fn run_if_requested() -> Option<i32> {
    recognition::requested().then(worker)
}

fn worker_command() -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    #[cfg(not(test))]
    command.arg(recognition::FLAG);
    #[cfg(test)]
    command
        .args([
            "--exact",
            "platform::ocr_worker::tests::worker_rejects_invalid_image",
            "--nocapture",
        ])
        .env("CAPO_TEST_OCR_WORKER", "1");
    Ok(command)
}

pub(super) fn recognize(
    image: &CGImage,
    cancelled: impl Fn() -> bool,
) -> Result<OcrResult, String> {
    if cancelled() {
        return Err("OCR cancelled".into());
    }
    let data = pixels(image).ok_or("Could not prepare OCR pixels")?;
    let bytes = recognition::run(
        worker_command().map_err(|e| e.to_string())?,
        Input::Pixels(Box::new(data)),
        MAX_RESULT_BYTES,
        cancelled,
    )
    .map_err(|e| e.to_string())?;
    let record = bytes.rsplit(|b| *b == b'\n').next().unwrap_or_default();
    let (error, lines): (Option<String>, Vec<WireLine>) =
        serde_json::from_slice(record).map_err(|e| e.to_string())?;
    if let Some(error) = error {
        return Err(error);
    }
    let lines: Vec<_> = lines
        .into_iter()
        .map(|(text, confidence, bbox, chars)| OcrLine {
            text,
            confidence,
            norm_rect: rect(bbox),
            char_norm_rects: chars.into_iter().map(rect).collect(),
        })
        .collect();
    let full_text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(OcrResult { full_text, lines })
}

#[cfg(test)]
mod tests {
    #[test]
    fn pixel_frame_is_bounded_and_exact() {
        use super::*;
        assert_eq!(dimensions(3840, 2160), Some(8294400));
        assert!(dimensions(usize::MAX, 5).is_none());
        assert!(dimensions(0, 1).is_none());
        assert!(dimensions(23000, 23000).is_none());
        let mut sample = vec![3, 0, 0, 0, 2, 0, 0, 0, 0, 60, 120, 160, 200, 240];
        let image = read_crop(sample.as_slice()).unwrap();
        assert_eq!(&pixels(&image).unwrap()[..], sample);
        assert!(read_crop(&sample[..sample.len() - 1]).is_none());
        sample.push(1);
        assert!(read_crop(sample.as_slice()).is_none());
    }

    #[test]
    fn worker_rejects_invalid_image() {
        if std::env::var_os("CAPO_TEST_OCR_WORKER").is_some() {
            std::process::exit(super::worker());
        }
        let output = super::worker_command().unwrap().output().unwrap();
        assert!(output.status.success());
        let record = output.stdout.rsplit(|b| *b == b'\n').next().unwrap();
        let (error, lines): (Option<String>, Vec<super::WireLine>) =
            serde_json::from_slice(record).unwrap();
        assert!(error.unwrap().contains("decode"));
        assert!(lines.is_empty());
    }
}
