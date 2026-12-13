use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use crate::core::model::{HotKeySpec, MOD_CMD, MOD_CTRL, MOD_OPT, MOD_SHIFT};

/// Carbon HotKey IDs owned by Reko.
pub const HOTKEY_ID_SUMMON: u32 = 1;
pub const HOTKEY_ID_PASTE_STACK: u32 = 2;

// Carbon four-char constants and event identifiers.
const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const REKO_SIGNATURE: u32 = u32::from_be_bytes(*b"REKO");

// Carbon modifier bit masks (<Carbon/Events.h>).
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

type HotKeyCallback = Rc<dyn Fn(u32)>;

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
            &mut hk_id as *mut EventHotKeyID as *mut c_void,
        )
    };
    if rc == 0 && hk_id.signature == REKO_SIGNATURE {
        let id = hk_id.id;
        HOTKEY_CALLBACK.with(|cb_cell| {
            let callback = cb_cell.borrow().clone();
            if let Some(cb) = callback {
                cb(id);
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

/// Manages zero-permission global hotkeys via macOS Carbon `RegisterEventHotKey`.
pub struct HotKeyManager {
    handler_ref: EventHandlerRef,
    specs: [HotKeySpec; 2],
    refs: [EventHotKeyRef; 2],
    suspended: bool,
}

impl HotKeyManager {
    pub fn new<F: Fn(u32) + 'static>(
        summon: HotKeySpec,
        stack: HotKeySpec,
        callback: F,
    ) -> Result<Self, String> {
        let mut handler_ref = std::ptr::null_mut();
        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let status = unsafe {
            InstallEventHandler(
                GetApplicationEventTarget(),
                carbon_hotkey_handler,
                1,
                &spec,
                std::ptr::null_mut(),
                &mut handler_ref,
            )
        };
        if status != 0 {
            return Err(format!("Carbon hotkey handler ({status})"));
        }
        HOTKEY_CALLBACK.with(|c| *c.borrow_mut() = Some(Rc::new(callback)));
        Ok(Self {
            handler_ref,
            specs: [summon, stack],
            refs: [std::ptr::null_mut(); 2],
            suspended: false,
        })
    }

    /// Preserve unchanged registrations. Restore the previous pair if a replacement conflicts.
    pub fn rebind(&mut self, summon: HotKeySpec, stack: HotKeySpec) -> Result<(), String> {
        if summon == stack {
            return Err(format!("{} × 2", summon.display_string()));
        }
        let old = self.specs;
        self.switch_specs([summon, stack]);
        if self.suspended {
            return Ok(());
        }
        if let Err(mut error) = self.register_missing() {
            self.switch_specs(old);
            if let Err(restore) = self.register_missing() {
                error.push_str(&format!(" ({restore})"));
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn summon_available(&self) -> bool {
        self.suspended || !self.refs[0].is_null()
    }

    fn switch_specs(&mut self, specs: [HotKeySpec; 2]) {
        for (index, spec) in specs.into_iter().enumerate() {
            if self.specs[index] != spec {
                self.unregister(index);
                self.specs[index] = spec;
            }
        }
    }

    fn register_missing(&mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        for (index, id) in [HOTKEY_ID_SUMMON, HOTKEY_ID_PASTE_STACK]
            .into_iter()
            .enumerate()
        {
            if index == 1 && self.specs[0] == self.specs[1] {
                errors.push(format!("{} × 2", self.specs[1].display_string()));
                continue;
            }
            if self.refs[index].is_null() {
                match register_one(id, self.specs[index]) {
                    Ok(handle) => self.refs[index] = handle,
                    Err(error) => errors.push(error),
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(", "))
        }
    }

    pub fn suspend(&mut self) {
        self.suspended = true;
        self.unregister_all();
    }

    pub fn resume(&mut self) -> Result<(), String> {
        self.suspended = false;
        self.register_missing()
    }

    pub fn reregister_after_wake(&mut self) -> Result<(), String> {
        if self.suspended {
            return Ok(());
        }
        self.unregister_all();
        self.register_missing()
    }

    fn unregister(&mut self, index: usize) {
        let handle = std::mem::replace(&mut self.refs[index], std::ptr::null_mut());
        if !handle.is_null() {
            unsafe {
                UnregisterEventHotKey(handle);
            }
        }
    }

    fn unregister_all(&mut self) {
        self.unregister(0);
        self.unregister(1);
    }
}

impl Drop for HotKeyManager {
    fn drop(&mut self) {
        self.unregister_all();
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

fn register_one(id: u32, spec: HotKeySpec) -> Result<EventHotKeyRef, String> {
    let mut out_ref: EventHotKeyRef = std::ptr::null_mut();
    let hk_id = EventHotKeyID {
        signature: REKO_SIGNATURE,
        id,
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
        Ok(out_ref)
    } else {
        Err(format!("{} (Carbon {rc})", spec.display_string()))
    }
}
