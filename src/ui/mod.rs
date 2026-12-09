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

use dispatch2::{DispatchQueue, DispatchTime};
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
use meno::core::i18n::current_lang;

/// Schedules a one-shot callback on the macOS main queue via GCD (`dispatch_after`)
/// without spawning an ephemeral OS thread just to sleep.
pub fn dispatch_main_after(delay_ms: u64, f: impl FnOnce() + Send + 'static) {
    let delta_ns = (delay_ms as i64).saturating_mul(1_000_000);
    let when = DispatchTime::NOW.time(delta_ns);
    let _ = DispatchQueue::main().after(when, f);
}

pub const EXTENSION_BUNDLE_ID: &str = "dev.meno.app.finder-sync";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionStatus {
    Enabled,
    Disabled,
    NotRegistered,
    Unavailable,
}

/// Broadcasts a macOS distributed notification so the running FinderSync extension reloads immediately.
pub fn post_config_changed_notification() {
    let center = NSDistributedNotificationCenter::defaultCenter();
    let name = NSString::from_str(CONFIG_CHANGED_NOTIFICATION);
    unsafe {
        center.postNotificationName_object_userInfo_deliverImmediately(&name, None, None, true);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PluginElection {
    Enabled,
    Disabled,
    Unset,
}

#[derive(Debug, Clone)]
struct PluginRegistration {
    election: PluginElection,
    uuid: String,
    path: String,
}

fn pluginkit(args: &[&str]) -> Result<String, String> {
    let out = Command::new("/usr/bin/pluginkit")
        .args(args)
        .output()
        .map_err(|e| format!("调用 pluginkit 失败：{e}"))?;
    if !out.status.success() {
        let reason = String::from_utf8_lossy(&out.stderr);
        return Err(format!("pluginkit {}：{}", out.status, reason.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn list_extension_registrations() -> Result<Vec<PluginRegistration>, String> {
    let stdout = pluginkit(&["-m", "-D", "-v", "-i", EXTENSION_BUNDLE_ID])?;
    let mut regs = Vec::new();
    for line in stdout.lines() {
        if !line.contains(EXTENSION_BUNDLE_ID) {
            continue;
        }
        let trimmed = line.trim_start();
        let election = if trimmed.starts_with('+') {
            PluginElection::Enabled
        } else if trimmed.starts_with('-') {
            PluginElection::Disabled
        } else {
            PluginElection::Unset
        };
        let cols: Vec<&str> = line.splitn(4, '\t').collect();
        if cols.len() != 4 || cols[1].trim().is_empty() || !cols[3].trim().starts_with('/') {
            return Err("无法解析 pluginkit 返回的扩展注册信息".to_string());
        }
        regs.push(PluginRegistration {
            election,
            uuid: cols[1].trim().to_string(),
            path: cols[3].trim().to_string(),
        });
    }
    Ok(regs)
}

fn current_bundle_path() -> PathBuf {
    PathBuf::from(NSBundle::mainBundle().bundlePath().to_string())
}

fn current_bundled_appex_path() -> Option<PathBuf> {
    let appex_path = current_bundle_path().join("Contents/PlugIns/MenoFinderSync.appex");
    appex_path.is_dir().then_some(appex_path)
}

fn lsregister_current_bundle() {
    let bundle_path = current_bundle_path();
    if bundle_path.extension().and_then(|s| s.to_str()) == Some("app") {
        let _ = Command::new(
            "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
        )
        .args(["-f"])
        .arg(&bundle_path)
        .output();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RegistrationAction<'a> {
    Remove(&'a str),
    Register(&'a str),
    SetEnabled(bool),
}

// Finder and Open/Save panels may each host their own process. Only PlugInKit
// registrations identify stale copies of an extension.
fn registration_actions<'a>(
    regs: &'a [PluginRegistration],
    target: &'a str,
    request_enable: bool,
) -> Vec<RegistrationAction<'a>> {
    use RegistrationAction::{Register, Remove, SetEnabled};
    let mut actions = Vec::new();
    let mut matching = regs.iter().filter(|reg| reg.path == target);
    let current = matching.next();
    let multiple_ids = current.is_some_and(|first| matching.any(|reg| reg.uuid != first.uuid));
    if multiple_ids {
        actions.push(Remove(target));
    }
    if current.is_none() || multiple_ids {
        actions.push(Register(target));
    }
    for reg in regs.iter().filter(|reg| reg.path != target) {
        if !actions.contains(&Remove(&reg.path)) {
            actions.push(Remove(&reg.path));
        }
    }

    let election = current.map_or(PluginElection::Unset, |reg| reg.election);
    if current.is_none() || multiple_ids || election == PluginElection::Unset {
        // Preserve a user's opt-out when replacing the registration it belongs to.
        let opted_out = regs.iter().any(|reg| {
            reg.election == PluginElection::Disabled
                && (reg.path == target || election == PluginElection::Unset)
        });
        actions.push(SetEnabled(request_enable || !opted_out));
    } else if request_enable && election == PluginElection::Disabled {
        actions.push(SetEnabled(true));
    }
    actions
}

fn detach_removed_registrations(
    regs: &[PluginRegistration],
    actions: &[RegistrationAction<'_>],
) -> bool {
    let mut detached = false;
    for action in actions {
        if let RegistrationAction::Remove(path) = action {
            for reg in regs.iter().filter(|r| r.path == *path) {
                let _ = Command::new("/usr/bin/pluginkit")
                    .args(["-e", "ignore", "-u", &reg.uuid])
                    .output();
                detached = true;
            }
        }
    }
    if detached {
        let _ = Command::new("/usr/bin/pkill")
            .args(["-x", "MenoFinderSync"])
            .output();
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    detached
}

fn configure_extension_registration(request_enable: bool) -> Result<(), String> {
    let regs = list_extension_registrations()?;
    let bundled = current_bundled_appex_path();
    let target = if let Some(path) = bundled.as_deref().and_then(|path| path.to_str()) {
        path
    } else if !request_enable {
        // A development binary has no bundled extension to register.
        return Ok(());
    } else {
        regs.iter()
            .find(|reg| reg.path.starts_with("/Applications/"))
            .or_else(|| regs.first())
            .map(|reg| reg.path.as_str())
            .ok_or_else(|| {
                current_lang()
                    .pick(
                        "未检测到访达扩展，请从打包后的 Meno.app 启动。",
                        "Finder Sync extension not found. Please launch Meno from the bundled Meno.app.",
                    )
                    .to_string()
            })?
    };

    let actions = registration_actions(&regs, target, request_enable);
    // Detach only the specific stale UUIDs being removed, preserving the active current
    // registration's election and never disturbing healthy Open/Save panel hosts.
    let detached_stale_session = detach_removed_registrations(&regs, &actions);

    for action in actions {
        match action {
            RegistrationAction::Remove(path) => {
                pluginkit(&["-r", path])?;
            }
            RegistrationAction::Register(path) => {
                // Avoid calling `lsregister -f` unconditionally right before `pluginkit -a`,
                // which can register duplicate UUIDs for the same `.appex` path on macOS 27+.
                pluginkit(&["-a", path])?;
                let registered = list_extension_registrations()
                    .map(|curr| curr.iter().any(|reg| reg.path == path))
                    .unwrap_or(false);
                if !registered {
                    lsregister_current_bundle();
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let _ = pluginkit(&["-a", path]);
                }
            }
            RegistrationAction::SetEnabled(enable) => {
                if enable && detached_stale_session {
                    let _ = Command::new("/usr/bin/pkill")
                        .args(["-x", "MenoFinderSync"])
                        .output();
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
                let election = if enable { "use" } else { "ignore" };
                pluginkit(&["-e", election, "-i", EXTENSION_BUNDLE_ID])?;
            }
        }
    }
    Ok(())
}

pub fn deduplicate_extension_registrations() {
    if let Err(err) = configure_extension_registration(false) {
        eprintln!("读取或修复访达扩展注册失败：{err}");
    }
}

pub fn check_extension_status() -> ExtensionStatus {
    let Ok(regs) = list_extension_registrations() else {
        return ExtensionStatus::Unavailable;
    };
    let bundled = current_bundled_appex_path();
    let mut matches = regs
        .iter()
        .filter(|reg| {
            bundled
                .as_deref()
                .is_none_or(|path| path == std::path::Path::new(&reg.path))
        })
        .peekable();
    if matches.peek().is_none() {
        ExtensionStatus::NotRegistered
    } else if matches.any(|reg| reg.election == PluginElection::Enabled) {
        ExtensionStatus::Enabled
    } else {
        ExtensionStatus::Disabled
    }
}

pub fn enable_finder_extension() -> Result<ExtensionStatus, String> {
    configure_extension_registration(true)?;
    let status = check_extension_status();
    if status == ExtensionStatus::Enabled {
        Ok(status)
    } else {
        Err(current_lang()
            .pick(
                "无法确认访达扩展已启用。请打开系统设置中的「访达扩展」，确认已勾选「Meno 新建文件」，再刷新状态。",
                "Could not confirm that the Finder extension is enabled. Open System Settings -> Finder Extensions, ensure Meno is checked, then refresh.",
            )
            .to_string())
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use PluginElection::{Disabled, Enabled, Unset};
    use RegistrationAction::{Register, Remove, SetEnabled};

    const CURRENT: &str = "/Applications/Meno.app/Contents/PlugIns/MenoFinderSync.appex";
    const OLD: &str = "/older/Meno.app/Contents/PlugIns/MenoFinderSync.appex";

    fn registration(path: &str, uuid: &str, election: PluginElection) -> PluginRegistration {
        PluginRegistration {
            path: path.into(),
            uuid: uuid.into(),
            election,
        }
    }

    #[test]
    fn opening_settings_leaves_the_current_registration_alone() {
        for election in [Enabled, Disabled] {
            let reg = registration(CURRENT, "current-id", election);
            assert!(registration_actions(std::slice::from_ref(&reg), CURRENT, false).is_empty());
            assert!(registration_actions(&[reg.clone(), reg], CURRENT, false).is_empty());
        }
    }

    #[test]
    fn repairs_only_stale_registrations_and_preserves_the_users_choice() {
        let old = registration(OLD, "old-id", Enabled);
        let current = registration(CURRENT, "current-id", Disabled);
        assert_eq!(
            registration_actions(&[old, current.clone()], CURRENT, false),
            [Remove(OLD)]
        );
        let stale = registration(CURRENT, "older-id", Enabled);
        assert_eq!(
            registration_actions(&[stale, current], CURRENT, false),
            [Remove(CURRENT), Register(CURRENT), SetEnabled(false)]
        );
        let stale_unset = registration(CURRENT, "unset-id", Unset);
        let enabled_current = registration(CURRENT, "enabled-id", Enabled);
        assert_eq!(
            registration_actions(&[enabled_current, stale_unset], CURRENT, false),
            [Remove(CURRENT), Register(CURRENT), SetEnabled(true)]
        );
        let disabled_old = registration(OLD, "old-id", Disabled);
        assert_eq!(
            registration_actions(&[disabled_old], CURRENT, false),
            [Register(CURRENT), Remove(OLD), SetEnabled(false)]
        );
    }

    #[test]
    fn enables_new_and_explicitly_requested_registrations() {
        assert_eq!(
            registration_actions(&[], CURRENT, false),
            [Register(CURRENT), SetEnabled(true)]
        );
        assert_eq!(
            registration_actions(&[registration(CURRENT, "id", Unset)], CURRENT, false),
            [SetEnabled(true)]
        );
        assert_eq!(
            registration_actions(&[registration(CURRENT, "id", Disabled)], CURRENT, true),
            [SetEnabled(true)]
        );
    }
}
