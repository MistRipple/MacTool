pub mod app_delegate;
pub mod archive_window;
pub mod settings_window;
pub mod sheets;
pub mod updater_ui;
pub mod widgets;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use dispatch2::{DispatchQueue, DispatchTime};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSArray, NSBundle, NSDistributedNotificationCenter, NSString, NSURL};

use zipo::core::config::cache_dir;

pub const CONFIG_CHANGED_NOTIFICATION: &str = "dev.zipo.app.configChanged";
pub const EXTENSION_BUNDLE_ID: &str = "dev.zipo.app.finder-sync";

static ACTIVE_TASK_COUNT: AtomicUsize = AtomicUsize::new(0);

static AWAITING_EXIT: AtomicBool = AtomicBool::new(false);

/// A task owns its lifetime through delivery of its final main-queue callback.
struct BackgroundTask;
impl BackgroundTask {
    fn begin() -> Self {
        ACTIVE_TASK_COUNT.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

fn has_active_tasks() -> bool {
    ACTIVE_TASK_COUNT.load(Ordering::Acquire) != 0
}

fn last_window_closed() -> bool {
    let busy = has_active_tasks();
    AWAITING_EXIT.store(busy, Ordering::Release);
    !busy
}

impl Drop for BackgroundTask {
    fn drop(&mut self) {
        if ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::AcqRel) != 1
            || !AWAITING_EXIT.load(Ordering::Acquire)
        {
            return;
        }
        // Recheck after the delegate stack unwinds. Another file, password dialog
        // or minimized window can now own the process.
        DispatchQueue::main().exec_async(|| {
            if has_active_tasks() || !AWAITING_EXIT.swap(false, Ordering::AcqRel) {
                return;
            }
            let mtm = objc2::MainThreadMarker::new().unwrap();
            let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
            if !app
                .windows()
                .iter()
                .any(|w| w.isVisible() || w.isMiniaturized())
            {
                app.terminate(None);
            }
        });
    }
}

pub fn dispatch_main_after(delay_ms: u64, f: impl FnOnce() + Send + 'static) {
    let delta_ns = (delay_ms as i64).saturating_mul(1_000_000);
    let when = DispatchTime::NOW.time(delta_ns);
    let _ = DispatchQueue::main().after(when, f);
}

pub fn ensure_min_loading_ms(started: std::time::Instant, min_ms: u64) {
    let elapsed = started.elapsed().as_millis() as u64;
    if elapsed < min_ms {
        std::thread::sleep(std::time::Duration::from_millis(min_ms - elapsed));
    }
}

pub fn post_config_changed_notification() {
    let center = NSDistributedNotificationCenter::defaultCenter();
    let name = NSString::from_str(CONFIG_CHANGED_NOTIFICATION);
    unsafe {
        center.postNotificationName_object_userInfo_deliverImmediately(&name, None, None, true);
    }
}

pub fn reveal_in_finder(path: &Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let arr = NSArray::from_retained_slice(&[url]);
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&arr);
}

pub fn open_with_default_app(path: &Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().openURL(&url);
}

pub fn open_url_external(url_str: &str) {
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url_str)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

pub fn open_system_extensions_settings() {
    // Deep link to macOS System Settings -> Login Items & Extensions -> Finder Extensions
    open_url_external("x-apple.systempreferences:com.apple.ExtensionsPreferences");
}

pub fn copy_text_to_pasteboard(text: &str) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let _ = pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
}

pub fn preview_cache_root() -> PathBuf {
    cache_dir().join("preview")
}

pub fn cleanup_preview_cache() {
    let root = preview_cache_root();
    if root.exists() {
        let _ = fs::remove_dir_all(&root);
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ExtensionStatus {
    Enabled,
    Disabled,
    NotRegistered,
    Unavailable,
}

fn current_bundled_appex_path() -> Option<PathBuf> {
    let bundle = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
    let appex = bundle.join("Contents/PlugIns/ZipoFinderSync.appex");
    appex.is_dir().then_some(appex)
}

pub fn query_extension_status() -> ExtensionStatus {
    let Ok(out) = Command::new("/usr/bin/pluginkit")
        .args(["-m", "-D", "-v", "-i", EXTENSION_BUNDLE_ID])
        .output()
    else {
        return ExtensionStatus::Unavailable;
    };
    if !out.status.success() {
        return ExtensionStatus::Unavailable;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut found_any = false;
    for line in stdout.lines() {
        if !line.contains(EXTENSION_BUNDLE_ID) {
            continue;
        }
        found_any = true;
        if line.trim_start().starts_with('+') {
            return ExtensionStatus::Enabled;
        }
    }
    if found_any {
        ExtensionStatus::Disabled
    } else {
        ExtensionStatus::NotRegistered
    }
}

pub fn register_and_enable_extension() -> Result<ExtensionStatus, String> {
    let Some(appex) = current_bundled_appex_path() else {
        return Err(
            "未在当前应用包中找到 ZipoFinderSync.appex，请先安装 Zipo.app 到 /Applications"
                .to_string(),
        );
    };
    let appex_str = appex.to_string_lossy().to_string();
    let _ = Command::new("/usr/bin/pluginkit")
        .args(["-a", &appex_str])
        .output();
    let out = Command::new("/usr/bin/pluginkit")
        .args(["-e", "use", "-i", EXTENSION_BUNDLE_ID])
        .output()
        .map_err(|e| format!("调用 pluginkit 失败: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(query_extension_status())
}
