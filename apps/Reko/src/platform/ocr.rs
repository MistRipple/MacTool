use std::ffi::{c_int, c_uint};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use objc2::rc::autoreleasepool;
#[cfg(test)]
use objc2_core_graphics::CGImage;

use crate::core::blob_store::BlobStore;
use crate::core::db::HistoryDb;
use crate::core::model::OcrStatus;
use crate::platform::image_io::OCR_MAX_PX;

const QOS_CLASS_UTILITY: c_uint = 0x11;

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos_class: c_uint, relative_priority: c_int) -> c_int;
}

use mistkit::recognition::{self, Input};
use std::io::Write;
use std::process::Command;

/// Inherit the already-open, validated attachment. Neither its name nor the recognized
/// text is disclosed to process listings. ImageIO reads directly from the file descriptor.
pub fn run_if_requested() -> Option<i32> {
    recognition::requested().then(worker)
}

fn worker() -> i32 {
    let result = autoreleasepool(|_| {
        let image = mistkit::thumbnail::from_file(std::path::Path::new("/dev/fd/0"), OCR_MAX_PX)
            .ok_or("ImageIO 无法解码 OCR 图像")?;
        let mut text = String::new();
        for line in recognition::recognize(&image)? {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&line.text);
        }
        Ok::<_, String>(text)
    });
    let mut out = std::io::stdout().lock();
    if writeln!(out).is_ok()
        && serde_json::to_writer(&mut out, &result).is_ok()
        && out.flush().is_ok()
    {
        0
    } else {
        1
    }
}

fn recognize_attachment(
    path: &std::path::Path,
    cancelled: impl Fn() -> bool,
) -> Result<String, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| err.to_string())?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err("Invalid image file".into());
    }
    let mut command = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    #[cfg(not(test))]
    command.arg(recognition::FLAG);
    #[cfg(test)]
    command
        .args([
            "--exact",
            "platform::ocr::tests::recognition_process",
            "--nocapture",
        ])
        .env("REKO_OCR_TEST", "1");
    let bytes = recognition::run(command, Input::Attachment(file), 4 * 1024 * 1024, cancelled)
        .map_err(|err| err.to_string())?;
    let record = bytes.rsplit(|b| *b == b'\n').next().unwrap_or_default();
    serde_json::from_slice(record).map_err(|e| e.to_string())?
}

struct WorkerState {
    enabled: AtomicBool,
    manual_scan: AtomicBool,
    stopping: AtomicBool,
    completed_seq: AtomicU64,
}

impl WorkerState {
    fn should_scan(&self, manual: bool) -> bool {
        !self.stopping.load(Ordering::Acquire) && (manual || self.enabled.load(Ordering::Acquire))
    }
}

/// Low-priority serial background worker that OCRs newly captured images and updates SQLite FTS5.
pub struct OcrWorker {
    wake: mpsc::SyncSender<()>,
    state: Arc<WorkerState>,
}

impl OcrWorker {
    pub fn spawn(db: Arc<HistoryDb>, blobs: BlobStore, initial_enabled: bool) -> Self {
        // A wake covers every committed pending row, including rows inserted during a scan.
        let (wake, rx) = mpsc::sync_channel(1);
        let state = Arc::new(WorkerState {
            enabled: AtomicBool::new(initial_enabled),
            manual_scan: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            completed_seq: AtomicU64::new(0),
        });
        let worker = Arc::clone(&state);
        let spawned = thread::Builder::new()
            .name("reko-ocr".to_string())
            .spawn(move || {
                unsafe { pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) };
                let mut retry_delay = Duration::from_secs(1);
                let mut pending_write = None;
                loop {
                    let manual = worker.manual_scan.swap(false, Ordering::AcqRel);
                    if let Err(error) =
                        process_pending(&db, &blobs, &worker, manual, &mut pending_write)
                    {
                        eprintln!("Reko OCR index: {error}");
                        // Keep recognized text across transient write failures and give SQLite time to recover.
                        if manual {
                            worker.manual_scan.store(true, Ordering::Release);
                        }
                        if rx.recv_timeout(retry_delay) == Err(mpsc::RecvTimeoutError::Disconnected)
                        {
                            break;
                        }
                        retry_delay = (retry_delay * 2).min(Duration::from_secs(60));
                    } else {
                        retry_delay = Duration::from_secs(1);
                        if rx.recv().is_err() {
                            break;
                        }
                    }
                }
            });
        if let Err(error) = spawned {
            eprintln!("Reko OCR worker: {error}");
        }
        Self { wake, state }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.state.enabled.store(enabled, Ordering::Release);
        if enabled {
            self.nudge();
        }
    }

    pub fn nudge(&self) {
        let _ = self.wake.try_send(());
    }

    /// Drains explicitly queued images once, including when automatic OCR is off.
    pub fn rescan_once(&self) {
        self.state.manual_scan.store(true, Ordering::Release);
        self.nudge();
    }

    pub fn completed_seq(&self) -> u64 {
        self.state.completed_seq.load(Ordering::Acquire)
    }
}

impl Drop for OcrWorker {
    fn drop(&mut self) {
        self.state.stopping.store(true, Ordering::Release);
        // Dropping the last sender wakes an idle or retrying worker.
    }
}

struct OcrResult {
    id: i64,
    status: OcrStatus,
    text: String,
}

fn process_pending(
    db: &HistoryDb,
    blobs: &BlobStore,
    state: &WorkerState,
    manual: bool,
    pending_write: &mut Option<OcrResult>,
) -> Result<(), String> {
    while state.should_scan(manual) {
        let result = match pending_write {
            Some(result) => result,
            None => {
                let Some((id, hash, ext)) = db.pending_ocr_items(1)?.pop() else {
                    break;
                };
                let mut recognized = None;
                if let Ok(path) = blobs.blob_path(&hash, &ext) {
                    for attempt in 1..=3 {
                        if !state.should_scan(manual) {
                            return Ok(());
                        }
                        match recognize_attachment(&path, || !state.should_scan(manual)) {
                            Ok(text) => {
                                recognized = Some(text);
                                break;
                            }
                            Err(_) => {
                                eprintln!("Reko OCR: Vision request failed (attempt {attempt}/3)");
                                if attempt < 3 {
                                    thread::sleep(Duration::from_millis(200 * attempt))
                                }
                            }
                        }
                    }
                    if !state.should_scan(manual) {
                        return Ok(());
                    }
                } else {
                    eprintln!("Reko OCR: invalid attachment");
                }
                let (status, text) = match recognized {
                    Some(text) => (OcrStatus::Done, text),
                    None => (OcrStatus::Failed, String::new()),
                };
                pending_write.insert(OcrResult { id, status, text })
            }
        };
        if db.finish_pending_ocr(result.id, result.status, &result.text)? {
            state.completed_seq.fetch_add(1, Ordering::Release);
        }
        *pending_write = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::db::NewClipInput;
    use crate::core::model::{ClipKind, FilterTab, compute_content_hash, sha256_hex};
    use crate::platform::image_io::normalize_clipboard_image;
    use std::time::Instant;

    #[test]
    fn recognition_process() {
        if std::env::var_os("REKO_OCR_TEST").is_some() {
            std::process::exit(super::worker())
        }
        let fixture = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
        let path = fixture.path().join("invalid");
        std::fs::write(&path, b"invalid").unwrap();
        assert!(recognize_attachment(&path, || false).is_err());
    }

    fn await_commit(worker: &OcrWorker, seq: u64) {
        let start = Instant::now();
        while worker.completed_seq() < seq {
            assert!(
                // The system may compile and load Neural Engine models on the first request.
                start.elapsed() < Duration::from_secs(300),
                "OCR commit {seq} timed out"
            );
            thread::sleep(Duration::from_millis(30));
        }
    }

    #[test]
    fn startup_failure_and_manual_retry_index_real_bilingual_pixels() {
        // Rasterize system fonts locally so this also exercises the typed CGImage Vision ABI.
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="320">
            <rect width="1200" height="320" fill="white"/>
            <g font-family="Helvetica, sans-serif" font-size="80">
              <text x="45" y="126">公司发票抬头</text><text x="45" y="252">ORCHARD INVOICE</text>
            </g></svg>"#;
        let fixture = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
        let root = fixture.path().to_path_buf();
        let svg_path = root.join("receipt.svg");
        let tiff_path = root.join("receipt.tiff");
        std::fs::write(&svg_path, svg).unwrap();
        let rendered = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "tiff"])
            .arg(&svg_path)
            .arg("--out")
            .arg(&tiff_path)
            .output()
            .unwrap();
        assert!(
            rendered.status.success(),
            "{}",
            String::from_utf8_lossy(&rendered.stderr)
        );
        let image = normalize_clipboard_image(&std::fs::read(tiff_path).unwrap(), "tiff").unwrap();
        let hash = sha256_hex(&image.primary_bytes);
        let store = BlobStore::new(&root).unwrap();
        let db = Arc::new(HistoryDb::open(&root.join("history.db")).unwrap());
        let input = NewClipInput {
            kind: ClipKind::Image,
            content_hash: compute_content_hash(ClipKind::Image, hash.as_bytes()),
            blob_hash: Some(hash.clone()),
            blob_ext: Some(image.ext.clone()),
            width: image.width,
            height: image.height,
            byte_size: image.primary_bytes.len() as i64,
            ocr_status: OcrStatus::Pending,
            note: "测试".into(),
            plain_text: String::new(),
            ocr_text: String::new(),
            pinyin_full: String::new(),
            pinyin_initials: String::new(),
            thumb_hash: None,
            rtf_blob_hash: None,
            file_paths: vec![],
            source_bundle_id: String::new(),
            source_app_name: String::new(),
            is_pinned: false,
            created_at: None,
            last_used_at: None,
        };
        let id = db.upsert_item(&input).unwrap().0;
        // Simulate startup with a queued row whose attachment is temporarily missing.
        let worker = OcrWorker::spawn(Arc::clone(&db), store.clone(), true);
        await_commit(&worker, 1);
        assert_eq!(
            db.get_item(id).unwrap().unwrap().ocr_status,
            OcrStatus::Failed
        );
        assert_eq!(
            db.query_items(FilterTab::Image, "ceshi", 1).unwrap()[0]
                .summary
                .id,
            id
        );

        worker.set_enabled(false);
        let (restored_hash, path) = store.put_blob(&image.primary_bytes, &image.ext).unwrap();
        assert_eq!(restored_hash, hash);
        assert!(mistkit::thumbnail::from_file(&path, 0).is_none());
        let limited = mistkit::thumbnail::from_file(&path, 640).unwrap();
        assert_eq!(CGImage::width(Some(&limited)), 640);
        db.queue_unindexed_images_for_ocr().unwrap();
        worker.rescan_once();
        await_commit(&worker, 2);
        let item = db.get_item(id).unwrap().unwrap();
        assert_eq!(item.ocr_status, OcrStatus::Done);
        for term in ["ORCHARD", "公司", "发票", "fapiao", "gsfp", "ceshi"] {
            assert_eq!(
                db.query_items(FilterTab::Image, term, 2)
                    .unwrap()
                    .into_iter()
                    .map(|r| db.get_item(r.summary.id).unwrap().unwrap())
                    .collect::<Vec<_>>(),
                std::slice::from_ref(&item),
                "search {term:?} in OCR text {:?}",
                item.ocr_text
            );
        }
        drop(worker);
        drop(db);
    }
}
