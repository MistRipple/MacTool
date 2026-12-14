//! Main-queue memory pressure notifications and cost-bounded decoded image storage.
use block2::RcBlock;
use dispatch2::{
    _dispatch_source_type_memorypressure, DispatchObject, DispatchQueue, DispatchRetained,
    DispatchSource, dispatch_source_memorypressure_flags_t as Flags,
};
use objc2::MainThreadMarker;
use std::collections::HashMap;

pub struct PressureWatch(DispatchRetained<DispatchSource>, MainThreadMarker);

/// ImageIO and the window backing stores can leave freed pages in the allocator.
/// Coalesce bursts and wait for the current AppKit autorelease pool to drain.
/// No periodic timer and no synchronous allocator walk on the UI thread.
pub fn release_unused_pages() {
    use dispatch2::{DispatchQoS, DispatchTime, GlobalQueueIdentifier};
    use std::sync::atomic::{AtomicBool, Ordering};
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
        DispatchQoS::Utility,
    ));
    let deadline =
        DispatchTime::try_from(std::time::Duration::from_millis(500)).expect("bounded delay");
    if queue
        .after(deadline, || {
            unsafe extern "C" {
                fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
            }
            // SAFETY: null means all zones, zero requests the available unused pages.
            unsafe {
                malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
            }
            PENDING.store(false, Ordering::Release);
        })
        .is_err()
    {
        PENDING.store(false, Ordering::Release);
    }
}

impl PressureWatch {
    /// Capture only weak owners. The queue, installation and destruction are main-thread only.
    pub fn new(mtm: MainThreadMarker, release: impl Fn() + 'static) -> Self {
        let mask =
            Flags::DISPATCH_MEMORYPRESSURE_WARN.0 | Flags::DISPATCH_MEMORYPRESSURE_CRITICAL.0;
        let owner = dispatch2::MainThreadBound::new(release, mtm);
        let handler = RcBlock::new(move || {
            let mtm = MainThreadMarker::new().expect("main dispatch queue");
            objc2::rc::autoreleasepool(|_| owner.get(mtm)());
            release_unused_pages();
        });
        // SAFETY: the static source type takes no handle. Dispatch copies the block and
        // executes it only on the main queue, where its captured UI references are valid.
        unsafe {
            let source = DispatchSource::new(
                std::ptr::addr_of!(_dispatch_source_type_memorypressure).cast_mut(),
                0,
                mask as usize,
                Some(DispatchQueue::main()),
            );
            source.set_event_handler_with_block(RcBlock::as_ptr(&handler));
            source.activate();
            Self(source, mtm)
        }
    }
}
impl Drop for PressureWatch {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct Image<V> {
    value: V,
    bytes: usize,
    used: u64,
}

/// Per-size buckets keep string lookups allocation-free. The budget is global across sizes.
/// Only misses at capacity need an eviction scan. Dropping a cache never invalidates views.
pub struct ImageCache<V> {
    sizes: HashMap<u32, HashMap<Box<str>, Image<V>>>,
    budget: usize,
    cost: usize,
    clock: u64,
}
impl<V> ImageCache<V> {
    pub fn new(budget: usize) -> Self {
        Self {
            sizes: HashMap::new(),
            budget,
            cost: 0,
            clock: 0,
        }
    }
    pub fn get(&mut self, key: &str, px: u32) -> Option<&V> {
        let entry = self.sizes.get_mut(&px)?.get_mut(key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.used = self.clock;
        Some(&entry.value)
    }
    pub fn insert(&mut self, key: &str, px: u32, value: V, bytes: usize) {
        if let Some(old) = self
            .sizes
            .get_mut(&px)
            .and_then(|bucket| bucket.remove(key))
        {
            self.cost -= old.bytes;
        }
        if bytes == 0 || bytes > self.budget {
            return;
        }
        while self.cost > self.budget - bytes {
            let oldest = self
                .sizes
                .values()
                .flat_map(|b| b.values())
                .map(|i| i.used)
                .min()
                .expect("positive cache cost");
            self.retain_entries(|_, entry| entry.used != oldest);
        }
        self.clock = self.clock.wrapping_add(1);
        self.cost += bytes;
        self.sizes.entry(px).or_default().insert(
            key.into(),
            Image {
                value,
                bytes,
                used: self.clock,
            },
        );
    }
    fn retain_entries(&mut self, mut keep: impl FnMut(&str, &Image<V>) -> bool) {
        self.sizes.retain(|_, bucket| {
            bucket.retain(|key, image| {
                let retain = keep(key, image);
                if !retain {
                    self.cost -= image.bytes;
                }
                retain
            });
            !bucket.is_empty()
        })
    }
    pub fn retain_keys(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.retain_entries(|key, _| keep(key));
    }
    pub fn clear(&mut self) {
        self.sizes = HashMap::new();
        self.cost = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evicts_across_sizes_and_never_charges_rejected_or_replaced_images() {
        let mut cache = ImageCache::new(100);
        cache.insert("a", 1, 1, 30);
        cache.insert("a", 2, 2, 50);
        assert_eq!(cache.get("a", 1), Some(&1));
        cache.insert("b", 3, 3, 70);
        assert_eq!(cache.get("a", 2), None);
        assert_eq!(cache.cost, 100);
        cache.insert("a", 1, 4, 10);
        assert_eq!(cache.cost, 80);
        cache.insert("b", 3, 5, usize::MAX);
        assert_eq!(cache.cost, 10);
        cache.retain_keys(|_| false);
        assert_eq!(cache.cost, 0);
        assert!(cache.sizes.is_empty());
    }
}
