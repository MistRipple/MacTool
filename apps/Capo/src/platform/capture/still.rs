//! Display descriptors can outlive a window switch. Frames, window lists, and
//! transparent-window probes belong to exactly one user-initiated request.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;
use std::thread;

use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType};
use objc2_core_graphics::{
    CGDisplayChangeSummaryFlags, CGDisplayRegisterReconfigurationCallback, CGError,
    CGGetActiveDisplayList, CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID,
    kCGStatusWindowLevel, kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID,
};

use super::*;

#[derive(Clone)]
struct DisplaySource {
    display: Retained<SCDisplay>,
    excluded_app: Option<Retained<SCRunningApplication>>,
}
// These are immutable descriptions, read on capture workers. Each still creates
// its own filter and configuration, even on a descriptor-cache hit.
unsafe impl Send for DisplaySource {}

struct DescriptorCache<T> {
    generation: AtomicU64,
    entry: Mutex<Option<(u64, T)>>,
}

impl<T: Clone> DescriptorCache<T> {
    const fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            entry: Mutex::new(None),
        }
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn get(&self, generation: u64) -> Option<T> {
        let entry = self.entry.lock().ok()?;
        let (epoch, value) = entry.as_ref()?;
        (*epoch == generation).then(|| value.clone())
    }

    fn store(&self, generation: u64, value: T) {
        if let Ok(mut entry) = self.entry.lock()
            && self.generation() == generation
        {
            *entry = Some((generation, value));
        }
    }

    fn store_if_missing(&self, generation: u64, value: T) {
        if let Ok(mut entry) = self.entry.lock()
            && self.generation() == generation
            && entry.as_ref().is_none_or(|(epoch, _)| *epoch != generation)
        {
            *entry = Some((generation, value));
        }
    }

    fn invalidate(&self, generation: u64) {
        let _ = self.generation.compare_exchange(
            generation,
            generation.wrapping_add(1),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

static DESCRIPTORS: DescriptorCache<Vec<DisplaySource>> = DescriptorCache::new();

unsafe extern "C-unwind" fn displays_changed(
    _: CGDirectDisplayID,
    _: CGDisplayChangeSummaryFlags,
    _: *mut c_void,
) {
    // CoreGraphics calls this on display attach, mode, origin and mirroring changes.
    // Never wait for a screenshot or touch Objective-C objects inside the callback.
    DESCRIPTORS.generation.fetch_add(1, Ordering::AcqRel);
}

fn can_cache_descriptors() -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| unsafe {
        CGDisplayRegisterReconfigurationCallback(Some(displays_changed), std::ptr::null_mut())
            == CGError::Success
    })
}

/// Optionally prepare only Apple's permission-free, redacted display descriptors.
/// No call here enumerates other apps, reads pixels, or falls back to a full query.
/// A simultaneous hotkey always proceeds independently of this worker.
pub fn prewarm_still_display_descriptors() {
    if !objc2::available!(macos = 14.4) {
        return;
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        thread::spawn(|| {
            autoreleasepool(|_| {
                if !can_cache_descriptors() {
                    return;
                }
                let generation = DESCRIPTORS.generation();
                if DESCRIPTORS.get(generation).is_some() {
                    return;
                }
                if let Ok(content) = shareable_content(true) {
                    let sources = display_sources(&content.0);
                    if !sources.is_empty() {
                        DESCRIPTORS.store_if_missing(generation, sources);
                    }
                }
            })
        });
    });
}

fn shareable_content(current_process_only: bool) -> StillResult<SendShareableContent> {
    let (tx, rx) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = if let Some(error) = unsafe { error.as_ref() } {
                Err(StillError::native(error))
            } else {
                unsafe { Retained::retain(content) }
                    .map(SendShareableContent)
                    .ok_or_else(|| "未能获取可捕获的屏幕内容".into())
            };
            let _ = tx.send(result);
        },
    );
    unsafe {
        if current_process_only {
            SCShareableContent::getCurrentProcessShareableContentWithCompletionHandler(&handler);
        } else {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false, true, &handler,
            );
        }
    }
    // A redacted, current-process lookup cannot ask for TCC. Fall back promptly
    // if that optimization stalls. The full lookup may show the monthly prompt.
    let timeout = if current_process_only {
        Duration::from_millis(250)
    } else {
        STILL_CAPTURE_TIMEOUT
    };
    rx.recv_timeout(timeout).map_err(|_| StillError::Timeout)?
}

fn display_sources(content: &SCShareableContent) -> Vec<DisplaySource> {
    let owner = capo_application(content);
    unsafe { content.displays() }
        .iter()
        .map(|display| DisplaySource {
            display,
            excluded_app: owner.clone(),
        })
        .collect()
}

fn contains_all_active_displays(sources: &[DisplaySource]) -> bool {
    // One extra slot makes truncation distinguishable from an exact match.
    let mut active = vec![0; sources.len() + 1];
    let mut count = 0;
    let status =
        unsafe { CGGetActiveDisplayList(active.len() as u32, active.as_mut_ptr(), &mut count) };
    status == CGError::Success
        && count as usize == sources.len()
        && active[..count as usize].iter().all(|id| {
            sources
                .iter()
                .any(|s| unsafe { s.display.displayID() } == *id)
        })
}

struct OwnWindow {
    id: u32,
    status_item: bool,
    /// Normal user-facing Capo windows (`layer == 0`, e.g. Settings / About) remain visible
    /// in still screenshots instead of vanishing when the capture hotkey is pressed.
    capturable: bool,
}

fn is_capturable_own_layer(layer: i32) -> bool {
    layer == 0
}

fn window_number(dict: &CFDictionary, key: &CFString) -> Option<i32> {
    let raw = unsafe { dict.value((key as *const CFString).cast()) };
    let value = unsafe { (raw as *const CFType).as_ref() }?;
    value.downcast_ref::<CFNumber>()?.as_i32()
}

fn visible_capo_windows() -> Option<Vec<OwnWindow>> {
    let windows =
        CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, kCGNullWindowID)?;
    let mut own = Vec::new();
    let pid = std::process::id() as i32;
    for idx in 0..windows.count() {
        let window = unsafe { (windows.value_at_index(idx) as *const CFType).as_ref() }?;
        let dict = window.downcast_ref::<CFDictionary>()?;
        if window_number(dict, unsafe { kCGWindowOwnerPID })? == pid {
            let layer = window_number(dict, unsafe { kCGWindowLayer })?;
            own.push(OwnWindow {
                id: window_number(dict, unsafe { kCGWindowNumber })? as u32,
                status_item: layer == kCGStatusWindowLevel,
                capturable: is_capturable_own_layer(layer),
            });
        }
    }
    Some(own)
}

fn controls_excluded(visible: &[OwnWindow], excluded: &[u32]) -> bool {
    // Status bar extras and normal capturable Capo windows (e.g. Settings) do not need exclusion.
    // All Capo overlays, HUDs, tooltips, toasts, and floating pin panels must remain excluded.
    visible
        .iter()
        .all(|w| w.status_item || w.capturable || excluded.contains(&w.id))
}

fn has_no_visible_capo_windows() -> bool {
    visible_capo_windows().is_some_and(|w| controls_excluded(&w, &[]))
}

fn has_capturable_own_windows() -> bool {
    visible_capo_windows().is_some_and(|w| w.iter().any(|item| item.capturable))
}

fn current_process_sources() -> Option<Vec<DisplaySource>> {
    if !objc2::available!(macos = 14.4) {
        return None;
    }
    let content = shareable_content(true).ok()?;
    let sources = display_sources(&content.0);
    if !contains_all_active_displays(&sources) {
        return None;
    }
    if sources.first()?.excluded_app.is_none()
        && (!unsafe { content.0.windows() }.is_empty() || !has_no_visible_capo_windows())
    {
        return None;
    }
    Some(sources)
}

struct FilteredDisplay {
    id: CGDirectDisplayID,
    filter: Retained<SCContentFilter>,
}
// Each filter is transferred to a single capture worker and never mutated.
unsafe impl Send for FilteredDisplay {}

fn capture_display(display: FilteredDisplay, preserve_hdr: bool) -> StillResult<DisplayCapture> {
    let display_id = display.id;
    let raw = CGDisplayBounds(display_id);
    let bounds = Rect::new(raw.origin.x, raw.origin.y, raw.size.width, raw.size.height);
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return Err("显示器配置已更改，请重新截图".into());
    }
    let scale = display_backing_scale(display_id, bounds.width);
    let px_w = (bounds.width * scale).round().max(1.0) as usize;
    let px_h = (bounds.height * scale).round().max(1.0) as usize;
    let image = capture_single_display(&display.filter, px_w, px_h, preserve_hdr)?;
    let pixel_width = CGImage::width(Some(&image));
    let pixel_height = CGImage::height(Some(&image));
    Ok(DisplayCapture {
        display_id,
        cg_bounds: bounds,
        pixel_width,
        pixel_height,
        backing_scale: (pixel_width as f64 / bounds.width).max(1.0),
        image,
    })
}

/// Each display has its own asynchronous native request. Preserve discovery
/// order when joining and keep the common one-monitor case on the caller.
fn capture_displays<S: Send, T: Send>(
    mut sources: Vec<S>,
    capture: impl Fn(S) -> StillResult<T> + Sync,
) -> StillResult<Vec<T>> {
    match sources.len() {
        0 => Err("未检测到可用显示器".into()),
        1 => Ok(vec![capture(sources.pop().unwrap())?]),
        _ => thread::scope(|scope| {
            let workers: Vec<_> = sources
                .into_iter()
                .map(|source| scope.spawn(|| autoreleasepool(|_| capture(source))))
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().map_err(|_| "屏幕捕获任务中断".to_owned())?)
                .collect()
        }),
    }
}

fn extract_overlays(content: Option<SendShareableContent>) -> Vec<SnappableWindow> {
    if !objc2::available!(macos = 14.0) {
        return Vec::new();
    }
    let Some(content) = content.or_else(|| shareable_content(false).ok()) else {
        return Vec::new();
    };
    let targets = collect_transparent_canvas_targets(&content.0);
    thread::scope(|scope| {
        let probes: Vec<_> = targets
            .into_iter()
            .map(|target| {
                scope.spawn(|| autoreleasepool(|_| extract_windows_from_canvas_target(target)))
            })
            .collect();
        probes
            .into_iter()
            .filter_map(|probe| probe.join().ok())
            .flatten()
            .collect()
    })
}

fn batch_with_probes(
    displays: Vec<DisplayCapture>,
    snapshot: WindowSnapSnapshot,
    probe: impl FnOnce() -> Vec<SnappableWindow> + Send + 'static,
) -> CaptureBatch {
    let (tx, overlay_windows) = mpsc::channel();
    thread::spawn(move || {
        autoreleasepool(|_| {
            let _ = tx.send(probe());
        })
    });
    CaptureBatch {
        displays,
        snapshot,
        overlay_windows,
    }
}

fn capture_with_snapshot<T, W: Send>(
    capture: impl FnOnce() -> StillResult<T>,
    snapshot: impl FnOnce() -> W + Send,
) -> StillResult<(T, W)> {
    thread::scope(|scope| {
        let windows = scope.spawn(|| autoreleasepool(|_| snapshot()));
        let frames = capture()?;
        Ok((
            frames,
            windows.join().map_err(|_| "窗口快照任务中断".to_owned())?,
        ))
    })
}

fn exclusion_is_current(excludes_app: bool, no_visible_own_windows: impl FnOnce() -> bool) -> bool {
    excludes_app || no_visible_own_windows()
}

struct StillSources {
    generation: u64,
    displays: Vec<DisplaySource>,
    // Full discovery already contains this request's transparent-window records.
    content: Option<SendShareableContent>,
}

impl StillSources {
    fn fast() -> Option<Self> {
        // When Capo's own Settings/dialog window is open on screen, skip the cached app-exclusion
        // shortcut so fresh discovery can explicitly except that window from exclusion.
        if has_capturable_own_windows() {
            return None;
        }
        let generation = DESCRIPTORS.generation();
        let cached = DESCRIPTORS.get(generation).filter(|s| {
            let excludes_app = s.first().is_some_and(|s| s.excluded_app.is_some());
            contains_all_active_displays(s)
                && exclusion_is_current(excludes_app, has_no_visible_capo_windows)
        });
        let displays = cached.or_else(current_process_sources)?;
        Some(Self {
            generation,
            displays,
            content: None,
        })
    }

    fn fresh() -> StillResult<Self> {
        let generation = DESCRIPTORS.generation();
        let content = shareable_content(false)?;
        Ok(Self {
            generation,
            displays: display_sources(&content.0),
            content: Some(content),
        })
    }

    fn capture(
        self,
        hdr_displays: &[CGDirectDisplayID],
        cache_enabled: bool,
    ) -> StillResult<CaptureBatch> {
        let visible_own = visible_capo_windows();
        let has_capturable_own = visible_own
            .as_deref()
            .is_some_and(|ws| ws.iter().any(|w| w.capturable));

        // When Capo's own normal window (e.g. Settings) is visible, use window-level exclusion
        // (`initWithDisplay_excludingWindows`) instead of application-level exclusion with
        // `exceptingWindows`. Excluding the app strips the WindowServer drop shadow and outer
        // border from excepted windows, making light-mode Settings blend invisibly into white apps.
        let use_app_exclusion = !has_capturable_own
            && self
                .displays
                .first()
                .is_some_and(|s| s.excluded_app.is_some());

        let mut excluded_windows = Vec::new();
        let mut excluded_ids = Vec::new();
        if !use_app_exclusion {
            let visible = visible_own.ok_or("无法读取窗口信息，请重试")?;
            let needs_window_exclusions = visible.iter().any(|w| !w.status_item && !w.capturable);
            if needs_window_exclusions {
                let Some(content) = &self.content else {
                    return Err("Capo 窗口列表需要刷新".into());
                };
                for window in unsafe { content.0.windows() }.iter() {
                    let id = unsafe { window.windowID() };
                    if visible
                        .iter()
                        .any(|w| w.id == id && !w.status_item && !w.capturable)
                    {
                        excluded_ids.push(id);
                        excluded_windows.push(window);
                    }
                }
            }
            if !controls_excluded(&visible, &excluded_ids) {
                return Err("无法排除 Capo 的窗口，请重新截图".into());
            }
        }
        let exclusions = NSArray::from_retained_slice(&excluded_windows);
        let filtered = self
            .displays
            .iter()
            .map(|source| {
                let filter = if use_app_exclusion {
                    display_filter(&source.display, source.excluded_app.as_deref())
                } else {
                    unsafe {
                        SCContentFilter::initWithDisplay_excludingWindows(
                            SCContentFilter::alloc(),
                            &source.display,
                            &exclusions,
                        )
                    }
                };
                FilteredDisplay {
                    id: unsafe { source.display.displayID() },
                    filter,
                }
            })
            .collect();
        let (displays, snapshot) = capture_with_snapshot(
            || {
                capture_displays(filtered, |s| {
                    let display_hdr = hdr_displays.contains(&s.id);
                    capture_display(s, display_hdr)
                })
            },
            WindowSnapSnapshot::capture_now,
        )?;
        if self.generation != DESCRIPTORS.generation() {
            return Err("显示器配置已更改，请重新截图".into());
        }
        if !exclusion_is_current(use_app_exclusion, || {
            visible_capo_windows().is_some_and(|visible| controls_excluded(&visible, &excluded_ids))
        }) {
            return Err("Capo 窗口在捕获期间发生变化".into());
        }
        if cache_enabled && !has_capturable_own {
            DESCRIPTORS.store(self.generation, self.displays);
        }
        Ok(batch_with_probes(displays, snapshot, move || {
            extract_overlays(self.content)
        }))
    }
}

/// Retry a failed fast source once with fresh discovery, including a new scene
/// snapshot. A denied permission is terminal regardless of descriptor age.
fn capture_with_fallback<S, T>(
    fast: Option<S>,
    fresh: impl FnOnce() -> StillResult<S>,
    mut capture: impl FnMut(S) -> StillResult<T>,
) -> StillResult<T> {
    if let Some(sources) = fast {
        match capture(sources) {
            Ok(result) => return Ok(result),
            Err(err @ (StillError::Denied(_) | StillError::Timeout)) => return Err(err),
            Err(_) => (),
        }
    }
    capture(fresh()?)
}

/// Waits for the requested fresh frames and their ordinary window order. The
/// caller can present them even if WindowServer is slow to deliver an alpha probe.
/// Only displays listed in `hdr_displays` (where macOS reports active EDR headroom > 1.0)
/// request HDR capture; SDR displays always capture crisp 8-bit Display P3 directly.
pub fn capture_all_displays_blocking(
    hdr_displays: &[CGDirectDisplayID],
) -> Result<CaptureBatch, String> {
    autoreleasepool(|_| {
        let cache_enabled = can_cache_descriptors();
        capture_with_fallback(StillSources::fast(), StillSources::fresh, |sources| {
            let generation = sources.generation;
            sources
                .capture(hdr_displays, cache_enabled)
                .inspect_err(|_| DESCRIPTORS.invalidate(generation))
        })
        .map_err(StillError::message)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_TIMEOUT: Duration = Duration::from_secs(2);

    fn island(id: u32) -> SnappableWindow {
        SnappableWindow {
            window_id: id,
            owner_pid: 1,
            owner_name: "Dock".into(),
            title: String::new(),
            layer: 20,
            cg_bounds: Rect::default(),
            is_extracted_chrome: true,
        }
    }

    #[test]
    fn stalled_probe_does_not_delay_frames_or_deliver_to_the_next_picker() {
        let (release, stalled) = mpsc::channel();
        let (frames, first) = mpsc::channel();
        let picker = thread::spawn(move || {
            frames
                .send(batch_with_probes(
                    Vec::new(),
                    WindowSnapSnapshot::default(),
                    move || {
                        stalled.recv_timeout(TEST_TIMEOUT).unwrap();
                        vec![island(1)]
                    },
                ))
                .unwrap();
        });
        let first = first
            .recv_timeout(TEST_TIMEOUT)
            .expect("frames waited for the probe");
        let second = batch_with_probes(Vec::new(), WindowSnapSnapshot::default(), || {
            vec![island(2)]
        });
        assert_eq!(
            second.overlay_windows.recv_timeout(TEST_TIMEOUT).unwrap()[0].window_id,
            2
        );
        assert!(matches!(
            first.overlay_windows.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        release.send(()).unwrap();
        assert_eq!(
            first.overlay_windows.recv_timeout(TEST_TIMEOUT).unwrap()[0].window_id,
            1
        );
        picker.join().unwrap();
    }

    #[test]
    fn displays_start_together_and_keep_display_order_when_callbacks_finish_in_reverse() {
        let (started, starts) = mpsc::channel();
        let (release_first, first) = mpsc::channel();
        let (release_second, second) = mpsc::channel();
        let (finished, finishes) = mpsc::channel();
        let worker = thread::spawn(move || {
            capture_displays(vec![(1, first), (2, second)], |(id, release)| {
                started.send(id).unwrap();
                release
                    .recv_timeout(TEST_TIMEOUT)
                    .map_err(|e| e.to_string())?;
                finished.send(id).unwrap();
                Ok(id)
            })
        });
        let mut ids = [
            starts.recv_timeout(TEST_TIMEOUT).unwrap(),
            starts.recv_timeout(TEST_TIMEOUT).unwrap(),
        ];
        ids.sort_unstable();
        assert_eq!(ids, [1, 2]);
        release_second.send(()).unwrap();
        assert_eq!(finishes.recv_timeout(TEST_TIMEOUT).unwrap(), 2);
        release_first.send(()).unwrap();
        assert_eq!(worker.join().unwrap().unwrap(), [1, 2]);
    }

    #[test]
    fn a_late_descriptor_lookup_or_failure_cannot_overwrite_a_new_display_configuration() {
        let cache = DescriptorCache::new();
        let previous = cache.generation();
        cache.store(previous, "internal");
        cache.invalidate(previous);
        let current = cache.generation();
        assert!(cache.get(current).is_none());
        cache.store(current, "external");
        cache.store(previous, "internal");
        cache.invalidate(previous);
        cache.store_if_missing(current, "late launch lookup");
        assert_eq!(cache.get(cache.generation()), Some("external"));
    }

    #[test]
    fn ordinary_window_order_and_frames_can_finish_in_either_order() {
        for frame_first in [true, false] {
            let (released, gate) = mpsc::channel();
            let (frames, windows) = if frame_first {
                capture_with_snapshot(
                    || {
                        released.send(()).unwrap();
                        Ok(1)
                    },
                    move || {
                        gate.recv_timeout(TEST_TIMEOUT).unwrap();
                        2
                    },
                )
            } else {
                capture_with_snapshot(
                    || {
                        gate.recv_timeout(TEST_TIMEOUT).unwrap();
                        Ok(1)
                    },
                    || {
                        released.send(()).unwrap();
                        2
                    },
                )
            }
            .unwrap();
            assert_eq!((frames, windows), (1, 2));
        }
    }

    #[test]
    fn stale_display_retry_resamples_the_window_stack_for_its_new_frame() {
        let sampled = Mutex::new(Vec::new());
        let (frame, window) = capture_with_fallback(
            Some(1),
            || Ok(2),
            |attempt| {
                capture_with_snapshot(
                    || {
                        if attempt == 1 {
                            Err("display disconnected".into())
                        } else {
                            Ok(attempt)
                        }
                    },
                    || {
                        sampled.lock().unwrap().push(attempt);
                        attempt
                    },
                )
            },
        )
        .unwrap();
        assert_eq!(*sampled.lock().unwrap(), [1, 2]);
        assert_eq!((frame, window), (2, 2));
    }

    #[test]
    fn timeout_and_native_permission_denial_do_not_retry_discovery() {
        for error in [StillError::Timeout, StillError::Denied("test".into())] {
            let result = capture_with_fallback(
                Some(error),
                || panic!("unexpected second discovery"),
                Err::<(), _>,
            );
            assert!(result.is_err());
        }
        let timeout = StillError::Timeout.message();
        assert!(!timeout.contains("权限") && !timeout.contains("denied"));
    }

    #[test]
    fn a_new_pin_requires_rediscovery_for_cached_ownerless_display_descriptors() {
        let cache = DescriptorCache::new();
        cache.store(0, false); // The menu-bar app initially has no shareable window.
        let sources = |pin_visible: bool| {
            cache
                .get(0)
                .filter(|has_owner| exclusion_is_current(*has_owner, || !pin_visible))
        };
        assert_eq!(sources(false), Some(false));
        assert_eq!(sources(true), None);
        cache.store(0, true); // Rediscovery obtained Capo's application exclusion.
        assert_eq!(sources(true), Some(true));

        let mut visible = vec![OwnWindow {
            id: 10,
            status_item: true,
            capturable: false,
        }];
        assert!(controls_excluded(&visible, &[]));
        // Normal Capo Settings window (layer == 0) is capturable and does not require exclusion.
        visible.push(OwnWindow {
            id: 100,
            status_item: false,
            capturable: true,
        });
        assert!(controls_excluded(&visible, &[]));
        visible.push(OwnWindow {
            id: 11,
            status_item: false,
            capturable: false,
        });
        assert!(!controls_excluded(&visible, &[]));
        assert!(controls_excluded(&visible, &[11]));
        visible.push(OwnWindow {
            id: 12,
            status_item: false,
            capturable: false,
        });
        assert!(!controls_excluded(&visible, &[11]));
    }
}
