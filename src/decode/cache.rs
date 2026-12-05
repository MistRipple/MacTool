use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use dispatch2::DispatchQueue;

use crate::decode::image_io::{decode_image_file, DecodedImage};

const MAX_CACHE_ENTRIES: usize = 7;
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024; // ~256 MB global memory cap shared across all windows
const WORKER_COUNT: usize = 2;

type ReadyCallback = Box<dyn FnOnce(PathBuf, Result<Arc<DecodedImage>, String>) + Send + 'static>;

struct CacheEntry {
    image: Arc<DecodedImage>,
    last_used: u64,
}

struct CacheState {
    entries: HashMap<PathBuf, CacheEntry>,
    total_bytes: usize,
    access_clock: u64,
}

impl CacheState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            access_clock: 0,
        }
    }

    fn get(&mut self, path: &Path) -> Option<Arc<DecodedImage>> {
        self.access_clock += 1;
        let tick = self.access_clock;
        if let Some(entry) = self.entries.get_mut(path) {
            entry.last_used = tick;
            return Some(Arc::clone(&entry.image));
        }
        None
    }

    fn insert(
        &mut self,
        path: PathBuf,
        image: Arc<DecodedImage>,
        pinned_paths: &HashSet<PathBuf>,
    ) {
        self.access_clock += 1;
        let tick = self.access_clock;
        let bytes = image.estimated_bytes;
        if let Some(prev) = self.entries.insert(
            path.clone(),
            CacheEntry {
                image,
                last_used: tick,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.image.estimated_bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.evict_if_needed(pinned_paths, &path);
    }

    fn remove(&mut self, path: &Path) {
        if let Some(prev) = self.entries.remove(path) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.image.estimated_bytes);
        }
    }

    fn evict_if_needed(&mut self, pinned_paths: &HashSet<PathBuf>, just_inserted: &Path) {
        while self.entries.len() > MAX_CACHE_ENTRIES
            || (self.total_bytes > MAX_CACHE_BYTES && self.entries.len() > 2)
        {
            // Prefer evicting unpinned entries first; if all remaining are pinned and over byte cap,
            // evict the oldest entry other than the one just inserted.
            let victim = self
                .entries
                .iter()
                .filter(|(k, _)| k.as_path() != just_inserted && !pinned_paths.contains(*k))
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
                .or_else(|| {
                    if self.total_bytes > MAX_CACHE_BYTES {
                        self.entries
                            .iter()
                            .filter(|(k, _)| k.as_path() != just_inserted)
                            .min_by_key(|(_, v)| v.last_used)
                            .map(|(k, _)| k.clone())
                    } else {
                        None
                    }
                });

            let Some(victim_path) = victim else {
                break;
            };
            self.remove(&victim_path);
        }
    }
}

struct DecodeJob {
    requester_id: u64,
    path: PathBuf,
    generation: u64,
    callback: Option<ReadyCallback>,
}

struct QueueState {
    jobs: VecDeque<DecodeJob>,
    in_flight: HashSet<PathBuf>,
    pinned_by_requester: HashMap<u64, PathBuf>,
    latest_gen_by_requester: HashMap<u64, u64>,
    shutdown: bool,
}

impl QueueState {
    fn is_stale(&self, requester_id: u64, job_gen: u64) -> bool {
        self.latest_gen_by_requester
            .get(&requester_id)
            .map_or(true, |&latest| job_gen < latest)
    }

    fn pinned_set(&self) -> HashSet<PathBuf> {
        self.pinned_by_requester.values().cloned().collect()
    }
}

/// Process-wide shared multi-threaded image decoder & bounded LRU preloader.
///
/// Resource guarantees across any number of open windows:
/// - Always runs a fixed pool of 2 background decode threads.
/// - Enforces a single global 256 MB / 7-entry LRU cache shared by all windows.
/// - Per-window `requester_id` generation tracking ensures rapid flipping in one window
///   cancels only its own stale jobs without disrupting concurrent loads in other windows.
pub struct ImageLoader {
    cache: Arc<Mutex<CacheState>>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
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
        let cache = Arc::new(Mutex::new(CacheState::new()));
        let queue = Arc::new((
            Mutex::new(QueueState {
                jobs: VecDeque::new(),
                in_flight: HashSet::new(),
                pinned_by_requester: HashMap::new(),
                latest_gen_by_requester: HashMap::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));

        for worker_idx in 0..WORKER_COUNT {
            let cache_clone = Arc::clone(&cache);
            let queue_clone = Arc::clone(&queue);
            let _ = thread::Builder::new()
                .name(format!("velo-decode-{worker_idx}"))
                .spawn(move || worker_loop(cache_clone, queue_clone));
        }

        Self {
            cache,
            queue,
            next_requester_id: AtomicU64::new(1),
            next_generation: AtomicU64::new(1),
        }
    }

    /// Allocates a unique requester ID for a canvas window.
    pub fn allocate_requester_id(&self) -> u64 {
        self.next_requester_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Releases a closed window's pinned path and cancels any queued jobs owned by it.
    pub fn unregister_requester(&self, requester_id: u64) {
        if let Ok(mut q) = self.queue.0.lock() {
            q.pinned_by_requester.remove(&requester_id);
            q.latest_gen_by_requester.remove(&requester_id);
            q.jobs.retain(|job| job.requester_id != requester_id);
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
        let gen_id = self.next_generation.fetch_add(1, Ordering::SeqCst);
        let cached = self.cache.lock().ok().and_then(|mut c| c.get(&path));

        if let Ok(mut q) = self.queue.0.lock() {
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

            let cached_paths: HashSet<PathBuf> = self
                .cache
                .lock()
                .map(|c| c.entries.keys().cloned().collect())
                .unwrap_or_default();

            for neighbor in prefetch {
                if neighbor == path
                    || cached_paths.contains(&neighbor)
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

            self.queue.1.notify_all();
        }

        cached
    }

    pub fn invalidate(&self, path: &Path) {
        if let Ok(mut c) = self.cache.lock() {
            c.remove(path);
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

fn worker_loop(
    cache: Arc<Mutex<CacheState>>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
) {
    let (lock, cvar) = &*queue;
    loop {
        let job = {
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
            job
        };

        let existing = cache.lock().ok().and_then(|mut c| c.get(&job.path));
        let result = match existing {
            Some(img) => Ok(img),
            None => decode_image_file(&job.path).map(Arc::new),
        };

        let (pinned_set, still_current) = lock
            .lock()
            .map(|mut q| {
                q.in_flight.remove(&job.path);
                let current = !q.is_stale(job.requester_id, job.generation);
                (q.pinned_set(), current)
            })
            .unwrap_or_else(|_| (HashSet::new(), false));

        if let Ok(ref img) = result {
            if let Ok(mut c) = cache.lock() {
                c.insert(job.path.clone(), Arc::clone(img), &pinned_set);
            }
        }

        if let Some(callback) = job.callback {
            if still_current {
                let path = job.path;
                let queue_check = Arc::clone(&queue);
                let req_id = job.requester_id;
                let job_gen = job.generation;
                DispatchQueue::main().exec_async(move || {
                    let valid = queue_check
                        .0
                        .lock()
                        .map(|q| !q.is_stale(req_id, job_gen))
                        .unwrap_or(false);
                    if valid {
                        callback(path, result);
                    }
                });
            }
        }
    }
}
