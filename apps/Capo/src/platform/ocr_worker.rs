//! Retry a failed Vision text engine in a fresh instance of this executable. The
//! already-rendered crop and the recognition result travel only through anonymous pipes.

use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use objc2_core_graphics::CGImage;

use crate::core::geometry::Rect;
use crate::core::settings::ExportImageFormat;
use crate::platform::ocr::{OcrLine, OcrResult, recognize_in_worker};
use crate::platform::pasteboard::{decode_cgimage_from_bytes, encode_cgimage};

const WORKER_FLAG: &str = "--recognize-capo-crop";
const MAX_IMAGE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_RESULT_BYTES: u64 = 64 * 1024 * 1024;
type WireLine = (String, f32, [f64; 4], Vec<[f64; 4]>);

fn bounds(r: Rect) -> [f64; 4] {
    [r.x, r.y, r.width, r.height]
}
fn rect([x, y, w, h]: [f64; 4]) -> Rect {
    Rect::new(x, y, w, h)
}

fn read_bounded(input: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    input.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "OCR data exceeds the supported size",
        ));
    }
    Ok(data)
}

fn worker() -> i32 {
    let result = objc2::rc::autoreleasepool(|_| -> Result<Vec<WireLine>, String> {
        let bytes = read_bounded(io::stdin().lock(), MAX_IMAGE_BYTES).map_err(|e| e.to_string())?;
        let image =
            decode_cgimage_from_bytes(&bytes).ok_or("Could not decode the selected image")?;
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
    (std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(WORKER_FLAG))).then(worker)
}

fn worker_command() -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    #[cfg(not(test))]
    command.arg(WORKER_FLAG);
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

pub(super) fn recover(image: &CGImage, cancelled: impl Fn() -> bool) -> Result<OcrResult, String> {
    if cancelled() {
        return Err("OCR cancelled".into());
    }
    let png = encode_cgimage(image, ExportImageFormat::Png, 1.0)
        .ok_or("Could not encode the selected image")?;
    if cancelled() {
        return Err("OCR cancelled".into());
    }
    let mut child = worker_command()
        .map_err(|e| e.to_string())?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().expect("piped worker stdin");
    let output = child.stdout.take().expect("piped worker stdout");
    let bytes = std::thread::scope(|scope| -> Result<Vec<u8>, String> {
        let io = scope.spawn(move || -> io::Result<Vec<u8>> {
            input.write_all(&png)?;
            drop(input);
            read_bounded(output, MAX_RESULT_BYTES)
        });
        loop {
            if cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err("OCR cancelled".into());
            }
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(status)) => return Err(format!("OCR worker exited with {status}")),
                Ok(None) => std::thread::sleep(Duration::from_millis(40)),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err.to_string());
                }
            }
        }
        io.join()
            .map_err(|_| "OCR pipe closed")?
            .map_err(|e| e.to_string())
    })?;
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
