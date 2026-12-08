pub mod app_delegate;
pub mod custom_sheet;
pub mod preview_card;
pub mod settings_window;
pub mod updater_ui;
pub mod widgets;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSBitmapFormat, NSBitmapImageRep, NSCalibratedRGBColorSpace, NSCompositingOperation,
    NSGraphicsContext, NSImage, NSImageInterpolation, NSPasteboard, NSPasteboardTypeString,
    NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSBundle, NSDistributedNotificationCenter, NSString, NSURL};

use meno::core::config::CONFIG_CHANGED_NOTIFICATION;

pub const EXTENSION_BUNDLE_ID: &str = "dev.meno.app.finder-sync";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionStatus {
    Enabled,
    Disabled,
    NotRegistered,
}

/// Broadcasts a macOS distributed notification so the running FinderSync extension reloads immediately.
pub fn post_config_changed_notification() {
    let center = NSDistributedNotificationCenter::defaultCenter();
    let name = NSString::from_str(CONFIG_CHANGED_NOTIFICATION);
    unsafe {
        center.postNotificationName_object_userInfo_deliverImmediately(&name, None, None, true);
    }
}

#[derive(Debug, Clone)]
struct PluginRegistration {
    enabled: bool,
    uuid: String,
    path: String,
}

fn list_extension_registrations() -> Vec<PluginRegistration> {
    let Ok(out) = Command::new("/usr/bin/pluginkit")
        .args(["-m", "-D", "-v", "-i", EXTENSION_BUNDLE_ID])
        .output()
    else {
        return Vec::new();
    };

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut regs = Vec::new();
    for line in stdout.lines() {
        if !line.contains(EXTENSION_BUNDLE_ID) {
            continue;
        }
        let enabled = line.trim_start().starts_with('+');
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 4 {
            regs.push(PluginRegistration {
                enabled,
                uuid: cols[1].trim().to_string(),
                path: cols[3].trim().to_string(),
            });
        }
    }
    regs
}

fn current_bundled_appex_path() -> Option<PathBuf> {
    let bundle_path = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
    let appex_path = bundle_path.join("Contents/PlugIns/MenoFinderSync.appex");
    appex_path.is_dir().then_some(appex_path)
}

fn running_finder_sync_count() -> usize {
    let Ok(out) = Command::new("/usr/bin/pgrep")
        .args(["-x", "MenoFinderSync"])
        .output()
    else {
        return 0;
    };
    if !out.status.success() {
        return 0;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count()
}

/// Removes duplicate PlugInKit UUID registrations AND self-heals duplicate live
/// `MenoFinderSync` processes (e.g. after an app bundle replacement or Homebrew upgrade)
/// so Finder never displays duplicate "新建文件" menus.
pub fn deduplicate_extension_registrations() {
    let regs = list_extension_registrations();
    let live_procs = running_finder_sync_count();
    let was_enabled = regs.iter().any(|r| r.enabled);
    if regs.len() <= 1 && live_procs <= 1 {
        // If macOS suspended/terminated the enabled extension (e.g. after sleep or reboot),
        // gently re-assert `use` so Finder reconnects immediately without spawning duplicates.
        if regs.len() == 1 && was_enabled && live_procs == 0 {
            let _ = Command::new("/usr/bin/pluginkit")
                .args(["-e", "use", "-i", EXTENSION_BUNDLE_ID])
                .output();
        }
        return;
    }

    let preferred_path = current_bundled_appex_path()
        .map(|p| p.to_string_lossy().to_string())
        .or_else(|| {
            regs.iter()
                .find(|r| r.path.starts_with("/Applications/"))
                .map(|r| r.path.clone())
        })
        .or_else(|| regs.first().map(|r| r.path.clone()));

    let _ = Command::new("/usr/bin/pluginkit")
        .args(["-e", "ignore", "-i", EXTENSION_BUNDLE_ID])
        .output();
    for reg in &regs {
        let _ = Command::new("/usr/bin/pluginkit")
            .args(["-e", "ignore", "-u", &reg.uuid])
            .output();
    }
    let _ = Command::new("/usr/bin/pkill")
        .args(["-x", "MenoFinderSync"])
        .output();
    std::thread::sleep(std::time::Duration::from_millis(250));

    if regs.len() > 1 {
        let mut unique_paths: Vec<String> = Vec::new();
        for reg in &regs {
            if !unique_paths.iter().any(|p| p == &reg.path) {
                unique_paths.push(reg.path.clone());
            }
        }
        for path in &unique_paths {
            let _ = Command::new("/usr/bin/pluginkit")
                .args(["-r", path])
                .output();
        }
        if let Some(target) = preferred_path {
            let _ = Command::new("/usr/bin/pluginkit")
                .args(["-a", &target])
                .output();
        }
    }

    if was_enabled {
        let _ = Command::new("/usr/bin/pluginkit")
            .args(["-e", "use", "-i", EXTENSION_BUNDLE_ID])
            .output();
    }
}

/// Inspects `pluginkit` to determine whether `dev.meno.app.finder-sync` is registered and enabled.
pub fn check_extension_status() -> ExtensionStatus {
    let regs = list_extension_registrations();
    if regs.is_empty() {
        return ExtensionStatus::NotRegistered;
    }
    if regs.iter().any(|r| r.enabled) {
        ExtensionStatus::Enabled
    } else {
        ExtensionStatus::Disabled
    }
}

/// Registers the bundled `.appex` cleanly (deduplicating any stale UUIDs first) and enables it.
pub fn enable_finder_extension() -> Result<ExtensionStatus, String> {
    deduplicate_extension_registrations();

    let regs = list_extension_registrations();
    let appex_path = current_bundled_appex_path();

    if let Some(ref appex) = appex_path {
        let appex_str = appex.to_string_lossy();
        let already_single_match = regs.len() == 1 && regs[0].path == appex_str;
        if !already_single_match {
            for reg in &regs {
                let _ = Command::new("/usr/bin/pluginkit")
                    .args(["-r", &reg.path])
                    .output();
            }
            let _ = Command::new("/usr/bin/pluginkit")
                .args(["-a"])
                .arg(appex)
                .output();
        }
    } else if regs.is_empty() {
        return Err(
            "当前正在开发环境直接运行二进制，未检测到打包后的 MenoFinderSync.appex。\n请运行 ./scripts/bundle_app.sh 并从 Meno.app 启动以启用访达扩展。"
                .to_string(),
        );
    }

    let out = Command::new("/usr/bin/pluginkit")
        .args(["-e", "use", "-i", EXTENSION_BUNDLE_ID])
        .output()
        .map_err(|e| format!("调用 pluginkit 失败：{e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("启用访达扩展失败：{}", stderr.trim()));
    }

    Ok(check_extension_status())
}

/// Opens macOS System Settings directly to the Extensions / Finder Extensions pane.
pub fn open_system_extensions_settings() {
    let url = "x-apple.systempreferences:com.apple.ExtensionsPreferences?extensionPointIdentifier=com.apple.FinderSync";
    if !try_open_url(url) {
        let _ = try_open_url("x-apple.systempreferences:com.apple.LoginItems-Settings.extension");
    }
}

pub fn copy_text_to_pasteboard(text: &str) -> bool {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let ns_str = NSString::from_str(text);
    unsafe { pb.setString_forType(&ns_str, NSPasteboardTypeString) }
}

pub fn open_external_url(url_str: &str) {
    let _ = try_open_url(url_str);
}

fn try_open_url(url_str: &str) -> bool {
    let ns_str = NSString::from_str(url_str);
    let Some(url) = NSURL::URLWithString(&ns_str) else {
        return false;
    };
    NSWorkspace::sharedWorkspace().openURL(&url)
}

thread_local! {
    static ICON_CACHE: RefCell<HashMap<String, Retained<NSImage>>> = RefCell::new(HashMap::new());
}

/// Returns a crisp, memory-bounded Retina bitmap document icon (e.g. 48×48px for 24pt)
/// instead of keeping multi-megabyte 1024×1024 `NSWorkspace` icon reps alive in CoreAnimation.
pub fn icon_for_extension(ext: &str, size_pt: f64) -> Retained<NSImage> {
    let key = format!("{}:{:.0}", if ext.is_empty() { "txt" } else { ext }, size_pt);
    if let Some(cached) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return cached;
    }

    let img = autoreleasepool(|_| {
        let ws = NSWorkspace::sharedWorkspace();
        let ns_ext = NSString::from_str(if ext.is_empty() { "txt" } else { ext });
        #[allow(deprecated)]
        let raw_icon = ws.iconForFileType(&ns_ext);

        let px = (size_pt * 2.0).round().max(16.0) as isize;
        let rep_opt = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                px,
                px,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                NSBitmapFormat::empty(),
                0,
                0,
            )
        };

        if let Some(rep) = rep_opt {
            rep.setSize(CGSize::new(size_pt, size_pt));
            if let Some(ctx) = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep) {
                let prev_ctx = NSGraphicsContext::currentContext();
                NSGraphicsContext::setCurrentContext(Some(&ctx));
                ctx.setImageInterpolation(NSImageInterpolation::High);
                raw_icon.drawInRect_fromRect_operation_fraction(
                    CGRect::new(CGPoint::ZERO, CGSize::new(size_pt, size_pt)),
                    CGRect::ZERO,
                    NSCompositingOperation::SourceOver,
                    1.0,
                );
                NSGraphicsContext::setCurrentContext(prev_ctx.as_deref());

                let compact = NSImage::initWithSize(
                    NSImage::alloc(),
                    CGSize::new(size_pt, size_pt),
                );
                compact.addRepresentation(&rep);
                return compact;
            }
        }

        raw_icon.setSize(CGSize::new(size_pt, size_pt));
        raw_icon
    });

    ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() > 128 {
            map.clear();
        }
        map.insert(key, img.clone());
    });
    img
}
