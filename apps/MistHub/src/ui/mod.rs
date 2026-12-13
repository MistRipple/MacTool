pub mod app_delegate;
pub mod hub_window;
pub mod widgets;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::{NSImage, NSWorkspace};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSData, NSString};

use crate::platform::github_auth::avatar_cache_path;
use crate::platform::{remote_icon_cache_path, remote_screenshot_cache_path};

const MAX_CACHED_ICONS: usize = 64;
const MAX_CACHED_SCREENSHOTS: usize = 10;

/// Minimal zero-dependency bounded LRU cache for decoded `NSImage` assets so memory stays flat
/// regardless of how many apps or high-DPI screenshots the user browses.
struct BoundedImageCache {
    cap: usize,
    order: VecDeque<String>,
    map: HashMap<String, Retained<NSImage>>,
}

impl BoundedImageCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            order: VecDeque::with_capacity(cap),
            map: HashMap::with_capacity(cap),
        }
    }

    fn get(&mut self, key: &str) -> Option<Retained<NSImage>> {
        let img = self.map.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.to_string());
        }
        Some(img)
    }

    fn insert(&mut self, key: String, img: Retained<NSImage>) {
        if self.map.contains_key(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        } else if self.map.len() >= self.cap
            && let Some(oldest) = self.order.pop_front()
        {
            self.map.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.map.insert(key, img);
    }

    fn retain_prefix(&mut self, prefix: &str) {
        self.map.retain(|k, _| k.starts_with(prefix));
        self.order.retain(|k| k.starts_with(prefix));
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

thread_local! {
    static APP_ICON_CACHE: RefCell<BoundedImageCache> =
        RefCell::new(BoundedImageCache::new(MAX_CACHED_ICONS));
    static AVATAR_CACHE: RefCell<HashMap<String, Retained<NSImage>>> =
        RefCell::new(HashMap::new());
    static SCREENSHOT_CACHE: RefCell<BoundedImageCache> =
        RefCell::new(BoundedImageCache::new(MAX_CACHED_SCREENSHOTS));
}

/// Evicts decoded screenshots belonging to apps other than `active_app_id` (or all screenshots
/// when leaving app detail views) so decoded bitmap memory returns to macOS immediately.
pub fn evict_screenshots_except(active_app_id: Option<&str>) {
    SCREENSHOT_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        match active_app_id {
            Some(id) => cache.retain_prefix(&format!("{id}:")),
            None => cache.clear(),
        }
    });
}

/// Clears the in-memory avatar cache entry so newly fetched GitHub avatars render immediately.
pub fn invalidate_github_avatar_cache(login: &str) {
    let key = login.trim().to_ascii_lowercase();
    AVATAR_CACHE.with(|c| {
        if key.is_empty() {
            c.borrow_mut().clear();
        } else {
            c.borrow_mut().remove(&key);
        }
    });
}

/// Clears all in-memory resolved app icons so updated local `.app` icons or refreshed remote
/// icons render immediately without restarting MistHub.
pub fn clear_app_icon_cache() {
    APP_ICON_CACHE.with(|c| c.borrow_mut().clear());
    SCREENSHOT_CACHE.with(|c| c.borrow_mut().clear());
}

/// Returns a cached README screenshot `NSImage` for an app's Detail view if already downloaded.
pub fn cached_screenshot_image(app_id: &str, idx: usize, url: &str) -> Option<Retained<NSImage>> {
    let key = format!("{app_id}:{idx}");
    if let Some(cached) = SCREENSHOT_CACHE.with(|c| c.borrow_mut().get(&key)) {
        return Some(cached);
    }
    let path = remote_screenshot_cache_path(app_id, idx, url)?;
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let data = NSData::with_bytes(&bytes);
    let img = NSImage::initWithData(NSImage::alloc(), &data)?;
    SCREENSHOT_CACHE.with(|c| {
        c.borrow_mut().insert(key, img.clone());
    });
    Some(img)
}

/// Returns the cached circular-ready GitHub avatar image if already downloaded.
pub fn cached_github_avatar_image(login: &str) -> Option<Retained<NSImage>> {
    let key = login.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    if let Some(cached) = AVATAR_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(cached);
    }
    let path = avatar_cache_path(&key)?;
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let data = NSData::with_bytes(&bytes);
    let img = NSImage::initWithData(NSImage::alloc(), &data)?;
    AVATAR_CACHE.with(|c| {
        c.borrow_mut().insert(key, img.clone());
    });
    Some(img)
}

/// Dynamically resolves a Retina `NSImage` for any listed app (zero embedded per-app assets):
/// 1. If installed locally, reads the real `.app` bundle icon via `NSWorkspace::iconForFile`.
/// 2. Otherwise loads the cached remote icon fetched from `registry.json` (`iconUrl`).
pub fn resolve_app_icon(app_id: &str, local_app_path: Option<&Path>) -> Option<Retained<NSImage>> {
    if let Some(path) = local_app_path
        && path.is_dir()
    {
        let cache_key = format!("local:{app_id}:{}", path.display());
        if let Some(cached) = APP_ICON_CACHE.with(|c| c.borrow_mut().get(&cache_key)) {
            return Some(cached);
        }
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let img = NSWorkspace::sharedWorkspace().iconForFile(&ns_path);
        img.setSize(CGSize::new(128.0, 128.0));
        APP_ICON_CACHE.with(|c| {
            c.borrow_mut().insert(cache_key, img.clone());
        });
        return Some(img);
    }

    let cache_key = format!("remote:{app_id}");
    if let Some(cached) = APP_ICON_CACHE.with(|c| c.borrow_mut().get(&cache_key)) {
        return Some(cached);
    }

    let cache_path = remote_icon_cache_path(app_id)?;
    let bytes = fs::read(cache_path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let data = NSData::with_bytes(&bytes);
    let img = NSImage::initWithData(NSImage::alloc(), &data)?;
    APP_ICON_CACHE.with(|c| {
        c.borrow_mut().insert(cache_key, img.clone());
    });
    Some(img)
}
