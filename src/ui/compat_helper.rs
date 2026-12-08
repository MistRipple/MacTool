use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSEvent, NSMenu, NSMenuItem};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString,
};

use meno::core::config::{
    FileTypeEntry, NamingStyle, custom_templates_dir, load_config, real_home_dir,
};
use meno::core::templates::create_file_in_dir;

use crate::ui::icon_for_extension;

// ---------------------------------------------------------------------------
// CoreGraphics / CoreFoundation / Dynamic Accessibility FFI (zero extra linked frameworks)
// ---------------------------------------------------------------------------

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;

const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

const RTLD_LAZY: c_int = 0x1;

type CGEventTapCallBack = unsafe extern "C" fn(
    proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;

    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventGetFlags(event: *mut c_void) -> u64;
    fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;

    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: *mut c_void,
        order: isize,
    ) -> *mut c_void;
    fn CFMachPortInvalidate(port: *mut c_void);
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRelease(cf: *const c_void);
    static kCFRunLoopCommonModes: *const c_void;
    static kCFBooleanTrue: *const c_void;

    fn NSBeep();
}

static COMPAT_ENABLED_STATE: AtomicBool = AtomicBool::new(false);
static SWALLOW_NEXT_RIGHT_UP: AtomicBool = AtomicBool::new(false);

struct ActiveTap {
    mach_port: *mut c_void,
    run_loop_source: *mut c_void,
}

thread_local! {
    static ACTIVE_TAP: RefCell<Option<ActiveTap>> = const { RefCell::new(None) };
    static ACTIVE_MENU_HANDLER: RefCell<Option<Retained<MenoCompatMenuHandler>>> =
        const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Accessibility permission helpers (dynamically resolved; keeps otool -L minimal)
// ---------------------------------------------------------------------------

fn app_services_handle() -> *mut c_void {
    const PATH: &[u8] =
        b"/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices\0";
    unsafe { dlopen(PATH.as_ptr().cast(), RTLD_LAZY) }
}

pub fn is_accessibility_trusted() -> bool {
    let handle = app_services_handle();
    if handle.is_null() {
        return false;
    }
    unsafe {
        let sym = dlsym(handle, c"AXIsProcessTrusted".as_ptr());
        if sym.is_null() {
            return false;
        }
        let func: unsafe extern "C" fn() -> bool = std::mem::transmute(sym);
        func()
    }
}

pub fn request_accessibility_prompt() -> bool {
    let handle = app_services_handle();
    if handle.is_null() {
        return false;
    }
    unsafe {
        let fn_sym = dlsym(handle, c"AXIsProcessTrustedWithOptions".as_ptr());
        let key_sym = dlsym(handle, c"kAXTrustedCheckOptionPrompt".as_ptr());
        if fn_sym.is_null() || key_sym.is_null() {
            return is_accessibility_trusted();
        }
        let key_ptr = *(key_sym as *const *const NSString);
        if key_ptr.is_null() {
            return is_accessibility_trusted();
        }
        let key_ref: &NSString = &*key_ptr;
        let val_ref: &AnyObject = &*(kCFBooleanTrue as *const AnyObject);
        let opts: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_slices(&[key_ref], &[val_ref]);
        let func: unsafe extern "C" fn(*const c_void) -> bool = std::mem::transmute(fn_sym);
        func((&*opts as *const NSDictionary<NSString, AnyObject>).cast())
    }
}

pub fn open_accessibility_settings() {
    crate::ui::open_external_url(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    );
}

// ---------------------------------------------------------------------------
// LaunchAgent management (created ONLY when iCloud compat mode is enabled)
// ---------------------------------------------------------------------------

const LAUNCH_AGENT_LABEL: &str = "dev.meno.app.helper";

fn launch_agent_plist_path() -> Option<PathBuf> {
    Some(
        real_home_dir()?
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCH_AGENT_LABEL}.plist")),
    )
}

fn current_app_executable_path() -> Option<PathBuf> {
    let apps_bin = PathBuf::from("/Applications/Meno.app/Contents/MacOS/meno");
    if apps_bin.is_file() {
        return Some(apps_bin);
    }
    let bundle_path = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
    if bundle_path.extension().and_then(|s| s.to_str()) == Some("app") {
        let bin = bundle_path.join("Contents/MacOS/meno");
        if bin.is_file() {
            return Some(bin);
        }
    }
    None
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn sync_launch_agent(enabled: bool) {
    let Some(plist_path) = launch_agent_plist_path() else {
        return;
    };
    if !enabled {
        let _ = fs::remove_file(&plist_path);
        return;
    }
    let Some(bin_path) = current_app_executable_path() else {
        return;
    };
    if let Some(parent) = plist_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let escaped_bin = xml_escape(&bin_path.to_string_lossy());
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LAUNCH_AGENT_LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{escaped_bin}</string>
		<string>--background</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<false/>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#
    );
    let _ = fs::write(&plist_path, plist);
}

// ---------------------------------------------------------------------------
// Lifecycle control
// ---------------------------------------------------------------------------

pub fn is_compat_mode_enabled() -> bool {
    COMPAT_ENABLED_STATE.load(Ordering::SeqCst)
}

pub fn is_event_tap_running() -> bool {
    ACTIVE_TAP.with(|cell| cell.borrow().is_some())
}

pub fn set_compat_mode(enabled: bool) -> bool {
    COMPAT_ENABLED_STATE.store(enabled, Ordering::SeqCst);
    sync_launch_agent(enabled);
    if enabled {
        start_event_tap_if_trusted()
    } else {
        stop_event_tap();
        false
    }
}

pub fn start_event_tap_if_trusted() -> bool {
    if !COMPAT_ENABLED_STATE.load(Ordering::SeqCst) {
        return false;
    }
    if is_event_tap_running() {
        return true;
    }
    if !is_accessibility_trusted() {
        return false;
    }

    let mask: u64 = (1u64 << K_CG_EVENT_RIGHT_MOUSE_DOWN) | (1u64 << K_CG_EVENT_RIGHT_MOUSE_UP);
    let port = unsafe {
        CGEventTapCreate(
            K_CG_HID_EVENT_TAP,
            K_CG_HEAD_INSERT_EVENT_TAP,
            K_CG_EVENT_TAP_OPTION_DEFAULT,
            mask,
            event_tap_callback,
            std::ptr::null_mut(),
        )
    };
    if port.is_null() {
        return false;
    }

    let source = unsafe { CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0) };
    if source.is_null() {
        unsafe {
            CFMachPortInvalidate(port);
            CFRelease(port);
        }
        return false;
    }

    unsafe {
        CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
        CGEventTapEnable(port, true);
    }

    ACTIVE_TAP.with(|cell| {
        *cell.borrow_mut() = Some(ActiveTap {
            mach_port: port,
            run_loop_source: source,
        });
    });
    true
}

pub fn stop_event_tap() {
    SWALLOW_NEXT_RIGHT_UP.store(false, Ordering::SeqCst);
    ACTIVE_TAP.with(|cell| {
        if let Some(tap) = cell.borrow_mut().take() {
            unsafe {
                CGEventTapEnable(tap.mach_port, false);
                CFRunLoopRemoveSource(
                    CFRunLoopGetMain(),
                    tap.run_loop_source,
                    kCFRunLoopCommonModes,
                );
                CFMachPortInvalidate(tap.mach_port);
                CFRelease(tap.run_loop_source);
                CFRelease(tap.mach_port);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Cursor hit-testing: Desktop vs Finder window vs other app
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorTarget {
    Desktop,
    FinderWindow,
    OtherApp,
}

fn hit_test_cursor_target(pt: CGPoint) -> CursorTarget {
    let raw = unsafe {
        CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            0,
        )
    };
    if raw.is_null() {
        return CursorTarget::OtherApp;
    }

    let Some(arr) = (unsafe {
        Retained::<NSArray<NSDictionary<NSString, AnyObject>>>::from_raw(raw as *mut _)
    }) else {
        return CursorTarget::OtherApp;
    };

    let key_layer = NSString::from_str("kCGWindowLayer");
    let key_alpha = NSString::from_str("kCGWindowAlpha");
    let key_owner = NSString::from_str("kCGWindowOwnerName");
    let key_bounds = NSString::from_str("kCGWindowBounds");
    let key_x = NSString::from_str("X");
    let key_y = NSString::from_str("Y");
    let key_w = NSString::from_str("Width");
    let key_h = NSString::from_str("Height");

    for i in 0..arr.count() {
        let dict = arr.objectAtIndex(i);

        let layer = dict
            .objectForKey(&key_layer)
            .and_then(|v| v.downcast::<NSNumber>().ok())
            .map(|n| n.intValue())
            .unwrap_or(-1);
        if layer != 0 {
            continue;
        }

        let alpha = dict
            .objectForKey(&key_alpha)
            .and_then(|v| v.downcast::<NSNumber>().ok())
            .map(|n| n.doubleValue())
            .unwrap_or(1.0);
        if alpha <= 0.01 {
            continue;
        }

        let Some(bounds_obj) = dict.objectForKey(&key_bounds) else {
            continue;
        };
        let Ok(bounds) = bounds_obj.downcast::<NSDictionary>() else {
            continue;
        };

        let x = bounds
            .objectForKey(&*key_x as &AnyObject)
            .and_then(|v| v.downcast::<NSNumber>().ok())
            .map(|n| n.doubleValue())
            .unwrap_or(0.0);
        let y = bounds
            .objectForKey(&*key_y as &AnyObject)
            .and_then(|v| v.downcast::<NSNumber>().ok())
            .map(|n| n.doubleValue())
            .unwrap_or(0.0);
        let w = bounds
            .objectForKey(&*key_w as &AnyObject)
            .and_then(|v| v.downcast::<NSNumber>().ok())
            .map(|n| n.doubleValue())
            .unwrap_or(0.0);
        let h = bounds
            .objectForKey(&*key_h as &AnyObject)
            .and_then(|v| v.downcast::<NSNumber>().ok())
            .map(|n| n.doubleValue())
            .unwrap_or(0.0);

        if w <= 1.0 || h <= 1.0 {
            continue;
        }
        if pt.x >= x && pt.x <= x + w && pt.y >= y && pt.y <= y + h {
            let owner = dict
                .objectForKey(&key_owner)
                .and_then(|v| v.downcast::<NSString>().ok())
                .map(|s| s.to_string())
                .unwrap_or_default();
            return if owner == "Finder" || owner == "访达" {
                CursorTarget::FinderWindow
            } else {
                CursorTarget::OtherApp
            };
        }
    }

    // No normal layer-0 app window covers this screen point -> cursor is on the Desktop canvas.
    CursorTarget::Desktop
}

unsafe extern "C" fn event_tap_callback(
    _proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    _user_info: *mut c_void,
) -> *mut c_void {
    if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
        || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
    {
        ACTIVE_TAP.with(|cell| {
            if let Some(ref tap) = *cell.borrow() {
                unsafe { CGEventTapEnable(tap.mach_port, true) };
            }
        });
        return event;
    }

    if event_type == K_CG_EVENT_RIGHT_MOUSE_UP {
        if SWALLOW_NEXT_RIGHT_UP.swap(false, Ordering::SeqCst) {
            return std::ptr::null_mut();
        }
        return event;
    }

    if event_type == K_CG_EVENT_RIGHT_MOUSE_DOWN && COMPAT_ENABLED_STATE.load(Ordering::SeqCst) {
        let flags = unsafe { CGEventGetFlags(event) };
        let has_option = (flags & K_CG_EVENT_FLAG_MASK_ALTERNATE) != 0;
        let has_other_cmd =
            (flags & (K_CG_EVENT_FLAG_MASK_COMMAND | K_CG_EVENT_FLAG_MASK_CONTROL)) != 0;

        if has_option && !has_other_cmd {
            let loc = unsafe { CGEventGetLocation(event) };
            let target = hit_test_cursor_target(loc);
            if target != CursorTarget::OtherApp {
                SWALLOW_NEXT_RIGHT_UP.store(true, Ordering::SeqCst);
                DispatchQueue::main().exec_async(move || {
                    show_compat_context_menu(target);
                });
                return std::ptr::null_mut();
            }
        }
    }

    event
}

// ---------------------------------------------------------------------------
// Native NSMenu popup & silent in-place file creation
// ---------------------------------------------------------------------------

struct CompatMenuHandlerIvars {
    target_dir: RefCell<PathBuf>,
    naming_style: RefCell<NamingStyle>,
    entries: RefCell<Vec<FileTypeEntry>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CompatMenuHandlerIvars]
    struct MenoCompatMenuHandler;

    unsafe impl NSObjectProtocol for MenoCompatMenuHandler {}

    impl MenoCompatMenuHandler {
        #[unsafe(method(menoCompatCreateFile:))]
        fn act_create_file(&self, sender: &NSMenuItem) {
            let idx = sender.tag();
            if idx < 0 {
                return;
            }
            let entry = {
                let list = self.ivars().entries.borrow();
                list.get(idx as usize).cloned()
            };
            let Some(entry) = entry else {
                return;
            };
            let target_dir = self.ivars().target_dir.borrow().clone();
            let naming_style = *self.ivars().naming_style.borrow();
            if create_file_in_dir(&target_dir, &entry, naming_style, &custom_templates_dir())
                .is_err()
            {
                unsafe { NSBeep() };
            }
        }
    }
);

impl MenoCompatMenuHandler {
    fn new(
        target_dir: PathBuf,
        naming_style: NamingStyle,
        entries: Vec<FileTypeEntry>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(CompatMenuHandlerIvars {
            target_dir: RefCell::new(target_dir),
            naming_style: RefCell::new(naming_style),
            entries: RefCell::new(entries),
        });
        unsafe { msg_send![super(this), init] }
    }
}

fn resolve_front_finder_window_dir() -> Option<PathBuf> {
    let out = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "tell application \"Finder\" to if (count of Finder windows) > 0 then POSIX path of (target of front Finder window as alias)",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() {
        return None;
    }
    let p = PathBuf::from(raw);
    p.is_dir().then_some(p)
}

fn resolve_target_dir_for_cursor(target: CursorTarget) -> Option<(PathBuf, String)> {
    let desktop = real_home_dir().map(|h| h.join("Desktop"));
    match target {
        CursorTarget::Desktop => {
            let d = desktop?;
            d.is_dir().then_some((d, "桌面".to_string()))
        }
        CursorTarget::FinderWindow => {
            if let Some(dir) = resolve_front_finder_window_dir() {
                let label = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|name| match name {
                        "Desktop" => "桌面".to_string(),
                        "Documents" => "文稿".to_string(),
                        "Downloads" => "下载".to_string(),
                        "com~apple~CloudDocs" => "iCloud 云盘".to_string(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| "当前目录".to_string());
                Some((dir, label))
            } else {
                let d = desktop?;
                d.is_dir().then_some((d, "桌面".to_string()))
            }
        }
        CursorTarget::OtherApp => None,
    }
}

fn show_compat_context_menu(target: CursorTarget) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((target_dir, folder_label)) = resolve_target_dir_for_cursor(target) else {
        return;
    };
    let Some(cfg) = load_config() else {
        return;
    };
    let entries: Vec<FileTypeEntry> = cfg.enabled_file_types().into_iter().cloned().collect();
    if entries.is_empty() {
        return;
    }

    let handler = MenoCompatMenuHandler::new(target_dir, cfg.naming_style, entries.clone(), mtm);
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("新建文件"));
    menu.setAutoenablesItems(false);

    let header = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&format!("新建文件 · {folder_label}")),
            None,
            &NSString::from_str(""),
        )
    };
    header.setEnabled(false);
    menu.addItem(&header);
    menu.addItem(&NSMenuItem::separatorItem(mtm));

    let target_obj: &AnyObject = &handler;
    for (idx, entry) in entries.iter().enumerate() {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&entry.display_name),
                Some(objc2::sel!(menoCompatCreateFile:)),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(target_obj)) };
        item.setTag(idx as isize);
        item.setEnabled(true);
        let icon = icon_for_extension(&entry.extension, 16.0);
        icon.setSize(CGSize::new(16.0, 16.0));
        item.setImage(Some(&icon));
        menu.addItem(&item);
    }

    ACTIVE_MENU_HANDLER.with(|cell| {
        *cell.borrow_mut() = Some(handler);
    });

    let mouse_loc = NSEvent::mouseLocation();
    let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, mouse_loc, None);
}

#[allow(dead_code)]
fn _assert_cstr_unused(_: &CStr) {}
