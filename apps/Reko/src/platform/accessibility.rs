use std::ffi::c_void;

use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFString};
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID};
use objc2_foundation::{NSString, NSURL};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    static kAXTrustedCheckOptionPrompt: *const c_void;
}

/// Virtual keycode for ANSI `V` (`kVK_ANSI_V`).
const KVK_ANSI_V: u16 = 0x09;

/// Microsecond-fast non-blocking check of current macOS Accessibility trust.
pub fn is_accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Triggers the native macOS Accessibility prompt ONLY when explicitly requested by the user.
pub fn prompt_accessibility_permission() -> bool {
    unsafe {
        if kAXTrustedCheckOptionPrompt.is_null() {
            return AXIsProcessTrusted() != 0;
        }
        let key = &*(kAXTrustedCheckOptionPrompt as *const CFString);
        let yes = CFBoolean::new(true);
        let keys = [key];
        let vals = [yes];
        let dict = CFDictionary::from_slices(&keys, &vals);
        AXIsProcessTrustedWithOptions(
            (&*dict) as *const CFDictionary<CFString, CFBoolean> as *const c_void,
        ) != 0
    }
}

/// Opens System Settings directly to Privacy & Security -> Accessibility.
pub fn open_accessibility_settings() {
    let url_str = NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    );
    if let Some(url) = NSURL::URLWithString(&url_str) {
        let ws = NSWorkspace::sharedWorkspace();
        ws.openURL(&url);
    }
}

/// Synthesizes a clean `⌘V` keystroke into the active application using an isolated
/// `CGEventSourceStateID::Private` event source so held hotkey modifiers (e.g. Option/Shift)
/// never leak into the pasted shortcut.
///
/// Always checks `is_accessibility_trusted()` first and returns `false` without blocking
/// if permission is missing or invalidated after an ad-hoc rebuild.
pub fn synthesize_cmd_v(target: &NSRunningApplication) -> bool {
    if !is_accessibility_trusted() {
        return false;
    }

    let Some(source) = CGEventSource::new(CGEventSourceStateID::Private) else {
        return false;
    };
    let Some(key_down) = CGEvent::new_keyboard_event(Some(&source), KVK_ANSI_V, true) else {
        return false;
    };
    let Some(key_up) = CGEvent::new_keyboard_event(Some(&source), KVK_ANSI_V, false) else {
        return false;
    };

    CGEvent::set_flags(Some(&key_down), CGEventFlags::MaskCommand);
    CGEvent::set_flags(Some(&key_up), CGEventFlags::MaskCommand);

    let pid = target.processIdentifier();
    let front = NSWorkspace::sharedWorkspace().frontmostApplication();
    post_to_focused_target(
        pid,
        target.isTerminated(),
        front.as_deref() == Some(target),
        |pid| {
            // An intervening application switch cannot redirect either event to the new app.
            CGEvent::post_to_pid(pid, Some(&key_down));
            CGEvent::post_to_pid(pid, Some(&key_up));
        },
    )
}

fn post_to_focused_target(
    pid: i32,
    terminated: bool,
    focused: bool,
    post: impl FnOnce(i32),
) -> bool {
    if pid <= 0 || pid as u32 == std::process::id() || terminated || !focused {
        return false;
    }
    post(pid);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_captured_live_foreground_process_receives_the_event_pair() {
        let pid = if std::process::id() == 101 { 102 } else { 101 };
        for (target, terminated, focused) in [
            (pid, false, false),
            (pid, true, true),
            (0, false, true),
            (-1, false, true),
            (std::process::id() as i32, false, true),
        ] {
            assert!(!post_to_focused_target(
                target,
                terminated,
                focused,
                |_| panic!("unexpected paste")
            ));
        }
        let mut delivered_to = None;
        assert!(post_to_focused_target(pid, false, true, |captured| {
            delivered_to = Some(captured)
        }));
        assert_eq!(delivered_to, Some(pid));
    }
}
