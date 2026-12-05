use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use dispatch2::DispatchQueue;

use crate::decode::image_io::{decode_image_file, DecodedImage};

const MAX_CACHE_ENTRIES: usize = 7;
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024; // ~256 MB memory cap (holds current +/-2 4K photos easily)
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

    fn insert(&mut self, path: PathBuf, image: Arc<DecodedImage>, pinned: Option<&Path>) {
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
        self.evict_if_needed(pinned, &path);
    }

    fn remove(&mut self, path: &Path) {
        if let Some(prev) = self.entries.remove(path) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.image.estimated_bytes);
        }
    }

    fn evict_if_needed(&mut self, pinned: Option<&Path>, just_inserted: &Path) {
        while self.entries.len() > MAX_CACHE_ENTRIES
            || (self.total_bytes > MAX_CACHE_BYTES && self.entries.len() > 2)
        {
            let victim = self
                .entries
                .iter()
                .filter(|(k, _)| {
                    k.as_path() != just_inserted && pinned.map_or(true, |p| k.as_path() != p)
                })
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());

            let Some(victim_path) = victim else {
                break;
            };
            self.remove(&victim_path);
        }
    }
}

struct DecodeJob {
    path: PathBuf,
    generation: u64,
    callback: Option<ReadyCallback>,
}

struct QueueState {
    jobs: VecDeque<DecodeJob>,
    in_flight: HashSet<PathBuf>,
    current_path: Option<PathBuf>,
    shutdown: bool,
}

/// Multi-threaded asynchronous image decoder & LRU preloader.
///
/// Design for zero-stutter rapid flipping:
/// - Cache hit returns synchronously in O(1) on the main thread (0ms swap).
/// - Cache miss jumps to the front of the queue and delivers via `DispatchQueue::main()`.
/// - Stale rapid-fire requests are cancelled immediately via atomic `generation` checks.
pub struct ImageLoader {
    cache: Arc<Mutex<CacheState>>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    generation: Arc<AtomicU64>,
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
                current_path: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let generation = Arc::new(AtomicU64::new(1));

        for worker_idx in 0..WORKER_COUNT {
            let cache_clone = Arc::clone(&cache);
            let queue_clone = Arc::clone(&queue);
            let gen_clone = Arc::clone(&generation);
            let _ = thread::Builder::new()
                .name(format!("velo-decode-{worker_idx}"))
                .spawn(move || worker_loop(cache_clone, queue_clone, gen_clone));
        }

        Self {
            cache,
            queue,
            generation,
        }
    }

    /// Requests the current image plus background prefetch neighbors (`+1, -1, +2, -2`).
    ///
    /// - If `path` is already decoded in the LRU cache, returns `Some(Arc<DecodedImage>)`
    ///   immediately on the calling thread and still schedules background prefetching.
    /// - Otherwise returns `None` and invokes `on_ready` on `DispatchQueue::main()` once
    ///   decoded (unless superseded by a newer `request_current` call).
    pub fn request_current<F>(
        &self,
        path: PathBuf,
        prefetch: Vec<PathBuf>,
        on_ready: F,
    ) -> Option<Arc<DecodedImage>>
    where
        F: FnOnce(PathBuf, Result<Arc<DecodedImage>, String>) + Send + 'static,
    {
        let gen_id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;

        let cached = self.cache.lock().ok().and_then(|mut c| c.get(&path));

        if let Ok(mut q) = self.queue.0.lock() {
            q.current_path = Some(path.clone());
            // Drop stale queued jobs so rapid arrow-key flipping stays laser-focused
            q.jobs.clear();

            if cached.is_none() {
                q.jobs.push_front(DecodeJob {
                    path: path.clone(),
                    generation: gen_id,
                    callback: Some(Box::new(on_ready)),
                });
            }

            // Enqueue background prefetch neighbors if not cached and not already decoding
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
    generation: Arc<AtomicU64>,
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
            // Skip stale background prefetch jobs immediately
            let latest_gen = generation.load(Ordering::SeqCst);
            if job.generation < latest_gen {
                continue;
            }
            q.in_flight.insert(job.path.clone());
            job
        };

        // Fast check: maybe another worker just cached it
        let existing = cache.lock().ok().and_then(|mut c| c.get(&job.path));
        let result = match existing {
            Some(img) => Ok(img),
            None => decode_image_file(&job.path).map(Arc::new),
        };

        let pinned = lock.lock().ok().and_then(|mut q| {
            q.in_flight.remove(&job.path);
            q.current_path.clone()
        });

        if let Ok(ref img) = result {
            if let Ok(mut c) = cache.lock() {
                c.insert(job.path.clone(), Arc::clone(img), pinned.as_deref());
            }
        }

        if let Some(callback) = job.callback {
            let latest_gen = generation.load(Ordering::SeqCst);
            if job.generation == latest_gen {
                let path = job.path;
                let gen_check = Arc::clone(&generation);
                let job_gen = job.generation;
                DispatchQueue::main().exec_async(move || {
                    if gen_check.load(Ordering::SeqCst) == job_gen {
                        callback(path, result);
                    }
                });
            }
        }
    }
}
