//! Zero-permission global hotkey manager via macOS Carbon `RegisterEventHotKey`.

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use crate::core::model::{HotKeySpec, MOD_CMD, MOD_CTRL, MOD_OPT, MOD_SHIFT};

const HOTKEY_ID_SUMMON: u32 = 1;
const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const SIFTO_SIGNATURE: u32 = u32::from_be_bytes(*b"SFTO");

const CMD_KEY: u32 = 1 << 8;
const SHIFT_KEY: u32 = 1 << 9;
const OPTION_KEY: u32 = 1 << 11;
const CONTROL_KEY: u32 = 1 << 12;

#[repr(C)]
#[derive(Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;
type EventTargetRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHotKeyRef = *mut c_void;
type OSStatus = i32;
type EventHandlerUPP = unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        target: EventTargetRef,
        handler: EventHandlerUPP,
        num_types: u32,
        list: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut EventHandlerRef,
    ) -> OSStatus;
    fn RemoveEventHandler(handler_ref: EventHandlerRef) -> OSStatus;
    fn RegisterEventHotKey(
        hot_key_code: u32,
        hot_key_modifiers: u32,
        hot_key_id: EventHotKeyID,
        target: EventTargetRef,
        options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> OSStatus;
    fn UnregisterEventHotKey(hot_key: EventHotKeyRef) -> OSStatus;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: u32,
        actual_size: *mut u32,
        data: *mut c_void,
    ) -> OSStatus;
}

type HotKeyCallback = Rc<dyn Fn()>;

thread_local! {
    static HOTKEY_CALLBACK: RefCell<Option<HotKeyCallback>> = const { RefCell::new(None) };
}

unsafe extern "C" fn carbon_hotkey_handler(
    _next: EventHandlerCallRef,
    event: EventRef,
    _user_data: *mut c_void,
) -> OSStatus {
    let mut hk_id = EventHotKeyID {
        signature: 0,
        id: 0,
    };
    let rc = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            std::ptr::null_mut(),
            std::mem::size_of::<EventHotKeyID>() as u32,
            std::ptr::null_mut(),
            (&mut hk_id as *mut EventHotKeyID).cast::<c_void>(),
        )
    };
    if rc == 0 && hk_id.signature == SIFTO_SIGNATURE && hk_id.id == HOTKEY_ID_SUMMON {
        HOTKEY_CALLBACK.with(|cell| {
            let cb = cell.borrow().clone();
            if let Some(f) = cb {
                f();
            }
        });
        return 0;
    }
    -9874 // eventNotHandledErr
}

fn to_carbon_modifiers(mods: u32) -> u32 {
    let mut out = 0u32;
    if mods & MOD_CMD != 0 {
        out |= CMD_KEY;
    }
    if mods & MOD_OPT != 0 {
        out |= OPTION_KEY;
    }
    if mods & MOD_SHIFT != 0 {
        out |= SHIFT_KEY;
    }
    if mods & MOD_CTRL != 0 {
        out |= CONTROL_KEY;
    }
    out
}

pub struct HotKeyManager {
    handler_ref: EventHandlerRef,
    spec: HotKeySpec,
    key_ref: EventHotKeyRef,
}

impl HotKeyManager {
    pub fn new<F: Fn() + 'static>(spec: HotKeySpec, callback: F) -> Result<Self, String> {
        let mut handler_ref = std::ptr::null_mut();
        let event_spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let status = unsafe {
            InstallEventHandler(
                GetApplicationEventTarget(),
                carbon_hotkey_handler,
                1,
                &event_spec,
                std::ptr::null_mut(),
                &mut handler_ref,
            )
        };
        if status != 0 {
            return Err(format!("Carbon hotkey handler ({status})"));
        }
        HOTKEY_CALLBACK.with(|c| *c.borrow_mut() = Some(Rc::new(callback)));
        let mut mgr = Self {
            handler_ref,
            spec,
            key_ref: std::ptr::null_mut(),
        };
        mgr.register(spec)?;
        Ok(mgr)
    }

    pub fn rebind(&mut self, new_spec: HotKeySpec) -> Result<(), String> {
        if self.spec == new_spec && !self.key_ref.is_null() {
            return Ok(());
        }
        let prev = self.spec;
        self.unregister();
        if let Err(err) = self.register(new_spec) {
            let _ = self.register(prev);
            return Err(err);
        }
        self.spec = new_spec;
        Ok(())
    }

    pub fn reregister_after_wake(&mut self) -> Result<(), String> {
        self.unregister();
        self.register(self.spec)
    }

    fn register(&mut self, spec: HotKeySpec) -> Result<(), String> {
        let mut out_ref: EventHotKeyRef = std::ptr::null_mut();
        let hk_id = EventHotKeyID {
            signature: SIFTO_SIGNATURE,
            id: HOTKEY_ID_SUMMON,
        };
        let rc = unsafe {
            RegisterEventHotKey(
                spec.key_code,
                to_carbon_modifiers(spec.modifiers),
                hk_id,
                GetApplicationEventTarget(),
                0,
                &mut out_ref,
            )
        };
        if rc == 0 {
            self.key_ref = out_ref;
            Ok(())
        } else {
            Err(format!("{} (Carbon {rc})", spec.display_string()))
        }
    }

    fn unregister(&mut self) {
        let handle = std::mem::replace(&mut self.key_ref, std::ptr::null_mut());
        if !handle.is_null() {
            unsafe {
                UnregisterEventHotKey(handle);
            }
        }
    }
}

impl Drop for HotKeyManager {
    fn drop(&mut self) {
        self.unregister();
        unsafe {
            if !self.handler_ref.is_null() {
                let _ = RemoveEventHandler(self.handler_ref);
                self.handler_ref = std::ptr::null_mut();
            }
        }
        HOTKEY_CALLBACK.with(|c| {
            *c.borrow_mut() = None;
        });
    }
}
