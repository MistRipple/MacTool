use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use dispatch2::DispatchQueue;

use crate::decode::image_io::{DecodedImage, decode_image_file};

const MAX_CACHE_ENTRIES: usize = 7;
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024; // Decoded pixels retained by the shared LRU.
const WORKER_COUNT: usize = 2;

type ReadyCallback = Box<dyn FnOnce(PathBuf, Result<Arc<DecodedImage>, String>) + Send + 'static>;

struct CacheEntry {
    image: Arc<DecodedImage>,
    last_used: u64,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<PathBuf, CacheEntry>,
    total_bytes: usize,
    access_clock: u64,
}

impl CacheState {
    fn get(&mut self, path: &Path) -> Option<Arc<DecodedImage>> {
        self.access_clock += 1;
        let tick = self.access_clock;
        if let Some(entry) = self.entries.get_mut(path) {
            entry.last_used = tick;
            return Some(Arc::clone(&entry.image));
        }
        None
    }

    fn admit(
        &mut self,
        image: Arc<DecodedImage>,
        current_request: bool,
        pinned_by_requester: &HashMap<u64, PathBuf>,
    ) -> Arc<DecodedImage> {
        // Two workers can finish the same path. Share the resident pixels with the window.
        if let Some(resident) = self.get(&image.path) {
            return resident;
        }
        // A window receives its own Arc even when the image alone exceeds the LRU budget.
        let Some(remaining_budget) = MAX_CACHE_BYTES.checked_sub(image.estimated_bytes) else {
            return image;
        };

        let is_pinned = |path: &Path| pinned_by_requester.values().any(|p| p == path);
        let fits = |count, bytes| count < MAX_CACHE_ENTRIES && bytes <= remaining_budget;
        if !current_request && !fits(self.entries.len(), self.total_bytes) {
            // Reject an uncacheable neighbor before evicting any useful smaller neighbors.
            let (count, bytes) = self
                .entries
                .iter()
                .filter(|(path, _)| is_pinned(path))
                .fold((0, 0), |(count, bytes), (_, entry)| {
                    (count + 1, bytes + entry.image.estimated_bytes)
                });
            if !fits(count, bytes) {
                return image;
            }
        }

        while !fits(self.entries.len(), self.total_bytes) {
            // Only a current request can reach a pinned victim, and its window keeps its Arc.
            let victim = self
                .entries
                .iter()
                .min_by_key(|(path, entry)| (is_pinned(path), entry.last_used))
                .expect("a cache with no entries has room for this image")
                .0
                .clone();
            self.remove(&victim);
        }
        self.access_clock += 1;
        self.total_bytes += image.estimated_bytes;
        self.entries.insert(
            image.path.clone(),
            CacheEntry {
                image: Arc::clone(&image),
                last_used: self.access_clock,
            },
        );
        image
    }

    fn remove(&mut self, path: &Path) {
        if let Some(prev) = self.entries.remove(path) {
            self.total_bytes -= prev.image.estimated_bytes;
        }
    }
}

struct DecodeJob {
    requester_id: u64,
    path: PathBuf,
    generation: u64,
    callback: Option<ReadyCallback>,
}

#[derive(Default)]
struct QueueState {
    // Update pins, test job validity, and admit decoded pixels under the same lock.
    cache: CacheState,
    jobs: VecDeque<DecodeJob>,
    in_flight: HashSet<PathBuf>,
    pinned_by_requester: HashMap<u64, PathBuf>,
    neighbors: HashMap<u64, HashSet<PathBuf>>,
    latest_gen_by_requester: HashMap<u64, u64>,
    shutdown: bool,
}

impl QueueState {
    fn discard_unused(&mut self) -> Vec<CacheEntry> {
        let unused: Vec<_> = self
            .cache
            .entries
            .keys()
            .filter(|p| {
                !self.pinned_by_requester.values().any(|v| v == *p)
                    && !self.neighbors.values().any(|paths| paths.contains(*p))
            })
            .cloned()
            .collect();
        unused
            .into_iter()
            .filter_map(|path| {
                let entry = self.cache.entries.remove(&path)?;
                self.cache.total_bytes -= entry.image.estimated_bytes;
                Some(entry)
            })
            .collect()
    }

    fn is_stale(&self, requester_id: u64, job_gen: u64) -> bool {
        self.latest_gen_by_requester.get(&requester_id) != Some(&job_gen)
    }
}

type SharedQueue = Arc<(Mutex<QueueState>, Condvar)>;

/// Process-wide shared multi-threaded image decoder & bounded LRU preloader.
///
/// Resource guarantees across any number of open windows:
/// - Always runs a fixed pool of 2 background decode threads.
/// - The shared LRU holds up to 256 MiB of decoded pixels across at most 7 entries.
///   Windows and pending callbacks independently own their displayed or requested images.
/// - Per-window `requester_id` generation tracking ensures rapid flipping in one window
///   cancels only its own stale jobs without disrupting concurrent loads in other windows.
pub struct ImageLoader {
    queue: SharedQueue,
    next_requester_id: AtomicU64,
    next_generation: AtomicU64,
}

impl Default for ImageLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageLoader {
    pub fn new() -> Self {
        let queue = Arc::new((Mutex::new(QueueState::default()), Condvar::new()));

        for worker_idx in 0..WORKER_COUNT {
            let queue_clone = Arc::clone(&queue);
            let _ = thread::Builder::new()
                .name(format!("velo-decode-{worker_idx}"))
                .spawn(move || worker_loop(queue_clone));
        }

        Self {
            queue,
            next_requester_id: AtomicU64::new(1),
            next_generation: AtomicU64::new(1),
        }
    }

    /// Allocates a unique requester ID for a canvas window.
    pub fn allocate_requester_id(&self) -> u64 {
        self.next_requester_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Releases this window's image request and pin. The requester ID can be used again.
    pub fn unregister_requester(&self, requester_id: u64) {
        if let Ok(mut q) = self.queue.0.lock() {
            q.pinned_by_requester.remove(&requester_id);
            q.latest_gen_by_requester.remove(&requester_id);
            q.neighbors.remove(&requester_id);
            q.jobs.retain(|job| job.requester_id != requester_id);
            let unused = q.discard_unused();
            drop(q);
            drop(unused);
            mistkit::memory::release_unused_pages();
        }
    }

    pub fn trim_memory(&self) {
        if let Ok(mut q) = self.queue.0.lock() {
            q.neighbors.clear();
            q.jobs.retain(|job| job.callback.is_some());
            let unused = q.discard_unused();
            drop(q);
            drop(unused);
            mistkit::memory::release_unused_pages();
        }
    }

    /// Requests the current image for `requester_id` plus optional background prefetch neighbors.
    ///
    /// - If `path` is already decoded in the shared LRU cache, returns `Some(Arc<DecodedImage>)`
    ///   immediately on the calling thread and still schedules background prefetching.
    /// - Otherwise returns `None` and invokes `on_ready` on `DispatchQueue::main()` once
    ///   decoded (unless superseded by a newer request from the same `requester_id`).
    pub fn request_current<F>(
        &self,
        requester_id: u64,
        path: PathBuf,
        prefetch: Vec<PathBuf>,
        on_ready: F,
    ) -> Option<Arc<DecodedImage>>
    where
        F: FnOnce(PathBuf, Result<Arc<DecodedImage>, String>) + Send + 'static,
    {
        let mut q = self.queue.0.lock().ok()?;
        let gen_id = self.next_generation.fetch_add(1, Ordering::SeqCst);
        let cached = q.cache.get(&path);
        q.pinned_by_requester.insert(requester_id, path.clone());
        q.latest_gen_by_requester.insert(requester_id, gen_id);
        // Drop stale queued jobs only for THIS window so other windows keep loading cleanly
        q.jobs.retain(|job| job.requester_id != requester_id);

        if cached.is_none() {
            q.jobs.push_front(DecodeJob {
                requester_id,
                path: path.clone(),
                generation: gen_id,
                callback: Some(Box::new(on_ready)),
            });
        }

        Self::queue_neighbors(&mut q, requester_id, &path, gen_id, prefetch);
        self.queue.1.notify_all();
        cached
    }

    pub(crate) fn prefetch(&self, requester_id: u64, path: &Path, paths: Vec<PathBuf>) {
        if let Ok(mut q) = self.queue.0.lock()
            && q.pinned_by_requester
                .get(&requester_id)
                .map(PathBuf::as_path)
                == Some(path)
            && let Some(&seq) = q.latest_gen_by_requester.get(&requester_id)
        {
            Self::queue_neighbors(&mut q, requester_id, path, seq, paths);
            self.queue.1.notify_all();
        }
    }
    fn queue_neighbors(
        q: &mut QueueState,
        requester_id: u64,
        path: &Path,
        gen_id: u64,
        prefetch: Vec<PathBuf>,
    ) {
        q.neighbors
            .insert(requester_id, prefetch.iter().cloned().collect());
        q.jobs
            .retain(|job| job.requester_id != requester_id || job.callback.is_some());
        for neighbor in prefetch {
            if neighbor == path
                || q.cache.entries.contains_key(&neighbor)
                || q.in_flight.contains(&neighbor)
            {
                continue;
            }
            q.jobs.push_back(DecodeJob {
                requester_id,
                path: neighbor,
                generation: gen_id,
                callback: None,
            });
        }
    }
    pub fn invalidate(&self, path: &Path) {
        if let Ok(mut q) = self.queue.0.lock() {
            q.cache.remove(path);
        }
    }
}

impl Drop for ImageLoader {
    fn drop(&mut self) {
        if let Ok(mut q) = self.queue.0.lock() {
            q.shutdown = true;
            q.jobs.clear();
            self.queue.1.notify_all();
        }
    }
}

fn worker_loop(queue: SharedQueue) {
    let (lock, cvar) = &*queue;
    loop {
        let (job, existing) = {
            let mut q = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while q.jobs.is_empty() && !q.shutdown {
                q = match cvar.wait(q) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if q.shutdown {
                return;
            }
            let Some(job) = q.jobs.pop_front() else {
                continue;
            };
            if q.is_stale(job.requester_id, job.generation) {
                continue;
            }
            q.in_flight.insert(job.path.clone());
            let existing = q.cache.get(&job.path);
            (job, existing)
        };

        let result = match existing {
            Some(img) => Ok(img),
            None => decode_image_file(&job.path).map(Arc::new),
        };

        if let Some(deliver) = finish_decode(&queue, job, result) {
            DispatchQueue::main().exec_async(deliver);
        }
    }
}

fn finish_decode(
    queue: &SharedQueue,
    job: DecodeJob,
    result: Result<Arc<DecodedImage>, String>,
) -> Option<impl FnOnce() + Send + 'static> {
    let mut state = queue.0.lock().ok()?;
    state.in_flight.remove(&job.path);
    if state.is_stale(job.requester_id, job.generation)
        || (job.callback.is_none()
            && !state
                .neighbors
                .get(&job.requester_id)
                .is_some_and(|n| n.contains(&job.path)))
    {
        return None;
    }
    let q = &mut *state;
    let result = result.map(|image| {
        q.cache
            .admit(image, job.callback.is_some(), &q.pinned_by_requester)
    });
    let callback = job.callback?;
    let queue = Arc::clone(queue);
    Some(move || {
        let valid = queue
            .0
            .lock()
            .is_ok_and(|q| !q.is_stale(job.requester_id, job.generation));
        if valid {
            callback(job.path, result);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    // Synthetic decoded sizes exercise the real cache limits without allocating pixel buffers.
    fn image(path: impl Into<PathBuf>, bytes: usize) -> Arc<DecodedImage> {
        Arc::new(DecodedImage {
            path: path.into(),
            frames: Vec::new(),
            raw_width: 0,
            raw_height: 0,
            exif: crate::core::viewport::ExifOrientation::Up,
            file_size: 0,
            estimated_bytes: bytes,
        })
    }

    #[test]
    fn current_48mp_photo_wins_in_either_worker_completion_order() {
        let photo_bytes = 48_000_000 * 4;
        let current = image("current", photo_bytes);
        let neighbor = image("neighbor", photo_bytes);
        let small = image("small", MAX_CACHE_BYTES - photo_bytes);
        let pins = HashMap::from([(1, current.path.clone())]);

        for prefetch_first in [true, false] {
            let mut cache = CacheState::default();
            if prefetch_first {
                cache.admit(Arc::clone(&neighbor), false, &pins);
            }
            cache.admit(Arc::clone(&current), true, &pins);
            if !prefetch_first {
                cache.admit(Arc::clone(&neighbor), false, &pins);
            }
            assert_eq!(cache.total_bytes, photo_bytes);
            assert_eq!(cache.entries.len(), 1);
            cache.admit(Arc::clone(&small), false, &pins);
            cache.admit(Arc::clone(&neighbor), false, &pins);
            assert_eq!(cache.total_bytes, MAX_CACHE_BYTES);
            assert!(cache.get(&current.path).is_some());
            assert!(cache.get(&small.path).is_some());
            assert!(cache.get(&neighbor.path).is_none());
        }
    }

    #[test]
    fn overlapping_prefetch_and_current_decode_share_the_same_pixel_buffer() {
        let mut cache = CacheState::default();
        let neighbor = image("overlap", 48_000_000 * 4);
        let duplicate = image("overlap", neighbor.estimated_bytes);
        let weak_duplicate = Arc::downgrade(&duplicate);
        let pins = HashMap::from([(1, neighbor.path.clone())]);
        cache.admit(Arc::clone(&neighbor), false, &pins);
        let display = cache.admit(duplicate, true, &pins);
        assert!(Arc::ptr_eq(&display, &neighbor));
        assert!(weak_duplicate.upgrade().is_none());
        assert_eq!(cache.total_bytes, neighbor.estimated_bytes);
    }

    #[test]
    fn eight_current_windows_share_seven_entries_and_keep_their_own_images() {
        let mut cache = CacheState::default();
        let windows: Vec<_> = (0..8).map(|i| image(i.to_string(), 1)).collect();
        let pins = windows
            .iter()
            .enumerate()
            .map(|(i, img)| (i as u64, img.path.clone()))
            .collect();
        for img in &windows[..7] {
            cache.admit(Arc::clone(img), true, &pins);
        }
        let neighbor = image("neighbor", 1);
        cache.admit(Arc::clone(&neighbor), false, &pins);
        assert!(cache.get(&neighbor.path).is_none());
        assert!(cache.get(&windows[0].path).is_some()); // Refresh window 0's LRU position.
        cache.admit(Arc::clone(&windows[7]), true, &pins);
        assert_eq!(cache.entries.len(), 7);
        assert_eq!(cache.total_bytes, 7);
        assert!(cache.get(&windows[1].path).is_none());
        assert_eq!(Arc::strong_count(&windows[1]), 1);
        assert!(Arc::ptr_eq(
            &cache.get(&windows[7].path).unwrap(),
            &windows[7]
        ));
    }

    // Drive the same queue and completion path as the workers with deterministic ordering.
    fn loader_without_workers() -> ImageLoader {
        ImageLoader {
            queue: Arc::new((Mutex::new(QueueState::default()), Condvar::new())),
            next_requester_id: AtomicU64::new(1),
            next_generation: AtomicU64::new(1),
        }
    }

    fn start_next_job(loader: &ImageLoader) -> DecodeJob {
        let mut q = loader.queue.0.lock().unwrap();
        let job = q.jobs.pop_front().unwrap();
        q.in_flight.insert(job.path.clone());
        job
    }

    #[test]
    fn oversized_current_image_is_delivered_without_displacing_cached_pixels() {
        let loader = loader_without_workers();
        let requester = loader.allocate_requester_id();
        let resident = image("resident", MAX_CACHE_BYTES);
        let huge = image("huge", usize::MAX);
        loader
            .queue
            .0
            .lock()
            .unwrap()
            .cache
            .admit(Arc::clone(&resident), false, &HashMap::new());
        let (sender, receiver) = std::sync::mpsc::channel();
        loader.request_current(requester, huge.path.clone(), vec![], move |_, result| {
            sender.send(result.unwrap()).unwrap();
        });
        let job = start_next_job(&loader);
        let deliver = finish_decode(&loader.queue, job, Ok(Arc::clone(&huge))).unwrap();
        deliver();
        assert!(Arc::ptr_eq(&receiver.try_recv().unwrap(), &huge));
        let q = loader.queue.0.lock().unwrap();
        assert_eq!(q.cache.total_bytes, MAX_CACHE_BYTES);
        assert!(q.cache.entries.contains_key(&resident.path));
        assert!(!q.cache.entries.contains_key(&huge.path));
    }

    #[test]
    fn unregister_invalidates_in_flight_and_queued_callbacks_across_requester_reuse() {
        for reuse in [false, true] {
            let loader = loader_without_workers();
            let first = loader.allocate_requester_id();
            let second = loader.allocate_requester_id();
            let decoding = image("in-flight", MAX_CACHE_BYTES);
            let ready = image("ready", MAX_CACHE_BYTES);
            let new = image("new", MAX_CACHE_BYTES);
            let unexpected = |_, _| panic!("canceled image reached the window");
            loader.request_current(first, decoding.path.clone(), vec![], unexpected);
            let in_flight_job = start_next_job(&loader);
            loader.request_current(second, ready.path.clone(), vec![], unexpected);
            let ready_job = start_next_job(&loader);
            let queued_callback = finish_decode(&loader.queue, ready_job, Ok(ready)).unwrap();

            loader.unregister_requester(first);
            loader.unregister_requester(second);
            if reuse {
                loader.request_current(first, new.path.clone(), vec![], |_, _| {});
                let new_job = start_next_job(&loader);
                let deliver_new =
                    finish_decode(&loader.queue, new_job, Ok(Arc::clone(&new))).unwrap();
                deliver_new();
                assert!(
                    loader
                        .request_current(second, new.path.clone(), vec![], |_, _| {})
                        .is_some()
                );
            }
            assert!(
                finish_decode(&loader.queue, in_flight_job, Ok(Arc::clone(&decoding))).is_none()
            );
            queued_callback();
            let q = loader.queue.0.lock().unwrap();
            assert!(!q.cache.entries.contains_key(&decoding.path));
            assert_eq!(q.cache.entries.contains_key(&new.path), reuse);
        }
    }

    #[test]
    fn cache_follows_remaining_windows_and_never_repopulates_after_pressure() {
        let loader = loader_without_workers();
        let path = PathBuf::from("shared");
        loader.request_current(1, path.clone(), vec![PathBuf::from("a")], |_, _| {});
        let job = start_next_job(&loader);
        finish_decode(&loader.queue, job, Ok(image(&path, 64))).unwrap()();
        assert!(
            loader
                .request_current(2, path.clone(), vec![PathBuf::from("b")], |_, _| {})
                .is_some()
        );
        loader.unregister_requester(1);
        let job = start_next_job(&loader);
        loader.trim_memory();
        assert!(finish_decode(&loader.queue, job, Ok(image("b", 32))).is_none());
        assert_eq!(loader.queue.0.lock().unwrap().cache.total_bytes, 64);
        loader.unregister_requester(2);
        let q = loader.queue.0.lock().unwrap();
        assert_eq!(q.cache.total_bytes, 0);
        assert!(q.cache.entries.is_empty());
    }

    #[test]
    fn shared_loader_serves_multiple_windows_without_cross_canceling() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("velo_cache_multi_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join("win1.png");
        let p2 = dir.join("win2.png");
        fs::write(&p1, TINY_PNG).unwrap();
        fs::write(&p2, TINY_PNG).unwrap();

        let loader = ImageLoader::new();
        let r1 = loader.allocate_requester_id();
        let r2 = loader.allocate_requester_id();

        // Both windows enqueue concurrently (as happens on multi-select open)
        assert!(
            loader
                .request_current(r1, p1.clone(), vec![], |_, _| {})
                .is_none()
        );
        assert!(
            loader
                .request_current(r2, p2.clone(), vec![], |_, _| {})
                .is_none()
        );

        // Wait up to 2s for worker threads to populate both into the shared cache
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let hit1 = loader.queue.0.lock().unwrap().cache.get(&p1).is_some();
            let hit2 = loader.queue.0.lock().unwrap().cache.get(&p2).is_some();
            if hit1 && hit2 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert!(loader.queue.0.lock().unwrap().cache.get(&p1).is_some());
        assert!(loader.queue.0.lock().unwrap().cache.get(&p2).is_some());

        loader.unregister_requester(r1);
        loader.unregister_requester(r2);
        assert!(
            loader
                .queue
                .0
                .lock()
                .unwrap()
                .pinned_by_requester
                .is_empty()
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
