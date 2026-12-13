use std::ffi::{c_int, c_uint};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSString};

use crate::core::blob_store::BlobStore;
use crate::core::db::HistoryDb;
use crate::core::model::OcrStatus;
use crate::platform::image_io::{OCR_MAX_PX, decode_file_cg_image};

const QOS_CLASS_UTILITY: c_uint = 0x11;

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos_class: c_uint, relative_priority: c_int) -> c_int;
}

static VISION_LOADED: Mutex<bool> = Mutex::new(false);

/// Loads macOS `Vision.framework` strictly on demand via `dlopen` so pure-text users
/// pay zero memory/startup cost and `otool -L` never hard-links `Vision`/`CoreML`/`Metal`.
fn ensure_vision_loaded() -> bool {
    let mut loaded = VISION_LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if !*loaded {
        // Keep one successful handle for the process lifetime. A failed load can be retried.
        let path = c"/System/Library/Frameworks/Vision.framework/Vision";
        *loaded = !unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) }.is_null();
    }
    *loaded
}

/// Runs macOS native offline `VNRecognizeTextRequest` on a `CGImage` (supports Chinese + English).
pub fn recognize_text_from_cg_image(cg_image: &CGImage) -> Result<String, String> {
    if !ensure_vision_loaded() {
        return Err("无法加载 macOS Vision 框架".to_string());
    }

    autoreleasepool(|_| unsafe {
        let handler_cls = AnyClass::get(c"VNImageRequestHandler")
            .ok_or_else(|| "缺少 VNImageRequestHandler 类".to_string())?;
        let req_cls = AnyClass::get(c"VNRecognizeTextRequest")
            .ok_or_else(|| "缺少 VNRecognizeTextRequest 类".to_string())?;

        // Create VNRecognizeTextRequest with Accurate level + Chinese/English support.
        let req_alloc: *mut AnyObject = msg_send![req_cls, alloc];
        let req_raw: *mut AnyObject = msg_send![req_alloc, init];
        let Some(req) = Retained::from_raw(req_raw) else {
            return Err("初始化 VNRecognizeTextRequest 失败".to_string());
        };
        // VNRequestTextRecognitionLevelAccurate = 0
        let _: () = msg_send![&*req, setRecognitionLevel: 0isize];
        let _: () = msg_send![&*req, setUsesLanguageCorrection: true];
        let auto_sel = sel!(setAutomaticallyDetectsLanguage:);
        let supports_auto: bool = msg_send![&*req, respondsToSelector: auto_sel];
        if supports_auto {
            let _: () = msg_send![&*req, setAutomaticallyDetectsLanguage: true];
        }
        let langs = NSArray::from_retained_slice(&[
            NSString::from_str("zh-Hans"),
            NSString::from_str("zh-Hant"),
            NSString::from_str("en-US"),
        ]);
        let _: () = msg_send![&*req, setRecognitionLanguages: &*langs];

        // Create VNImageRequestHandler(cgImage:options:)
        let empty_opts: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
        let h_alloc: *mut AnyObject = msg_send![handler_cls, alloc];
        let h_raw: *mut AnyObject =
            msg_send![h_alloc, initWithCGImage: cg_image, options: &*empty_opts];
        let Some(handler) = Retained::from_raw(h_raw) else {
            return Err("初始化 VNImageRequestHandler 失败".to_string());
        };

        let requests = NSArray::from_retained_slice(std::slice::from_ref(&req));
        let mut err: *mut NSError = std::ptr::null_mut();
        let ok: bool = msg_send![&*handler, performRequests: &*requests, error: &mut err];
        if !ok {
            let msg = if !err.is_null() {
                (*err).localizedDescription().to_string()
            } else {
                "未知 Vision OCR 错误".to_string()
            };
            return Err(msg);
        }

        let results: Option<Retained<NSArray<AnyObject>>> = msg_send![&*req, results];
        let Some(observations) = results else {
            return Ok(String::new());
        };

        let mut lines = Vec::new();
        let count = observations.count();
        for i in 0..count {
            let obs = observations.objectAtIndex(i);
            let candidates: Option<Retained<NSArray<AnyObject>>> =
                msg_send![&*obs, topCandidates: 1usize];
            if let Some(cands) = candidates
                && cands.count() > 0
            {
                let top = cands.objectAtIndex(0);
                let text: Option<Retained<NSString>> = msg_send![&*top, string];
                if let Some(ns) = text {
                    let s = ns.to_string();
                    if !s.trim().is_empty() {
                        lines.push(s);
                    }
                }
            }
        }
        Ok(lines.join("\n"))
    })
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
                    if let Ok(image) = decode_file_cg_image(&path, Some(OCR_MAX_PX)) {
                        for attempt in 1..=3 {
                            if !state.should_scan(manual) {
                                return Ok(());
                            }
                            match recognize_text_from_cg_image(&image) {
                                Ok(text) => {
                                    recognized = Some(text);
                                    break;
                                }
                                Err(_) => {
                                    eprintln!(
                                        "Reko OCR: Vision request failed (attempt {attempt}/3)"
                                    );
                                    if attempt < 3 {
                                        thread::sleep(Duration::from_millis(200 * attempt))
                                    }
                                }
                            }
                        }
                    } else {
                        eprintln!("Reko OCR: image decode failed");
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
            db.query_items(FilterTab::Image, "ceshi", 1).unwrap()[0].id,
            id
        );

        worker.set_enabled(false);
        let (restored_hash, path) = store.put_blob(&image.primary_bytes, &image.ext).unwrap();
        assert_eq!(restored_hash, hash);
        assert!(decode_file_cg_image(&path, Some(0)).is_err());
        let limited = decode_file_cg_image(&path, Some(640)).unwrap();
        assert_eq!(CGImage::width(Some(&limited)), 640);
        db.queue_unindexed_images_for_ocr().unwrap();
        worker.rescan_once();
        await_commit(&worker, 2);
        let item = db.get_item(id).unwrap().unwrap();
        assert_eq!(item.ocr_status, OcrStatus::Done);
        for term in ["ORCHARD", "公司", "发票", "fapiao", "gsfp", "ceshi"] {
            assert_eq!(
                db.query_items(FilterTab::Image, term, 2).unwrap(),
                std::slice::from_ref(&item),
                "search {term:?} in OCR text {:?}",
                item.ocr_text
            );
        }
        drop(worker);
        drop(db);
    }
}
