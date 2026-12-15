//! Zero-Accessibility-permission global hotkeys using Carbon HIToolbox `RegisterEventHotKey`.
//! Works cleanly across macOS 13–26+ without requesting Accessibility or Input Monitoring TCC permissions.

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use crate::core::settings::{HotkeySpec, current_lang};

type OSStatus = i32;
type EventTargetRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHotKeyRef = *mut c_void;

const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const CAPO_HOTKEY_SIGNATURE: u32 = u32::from_be_bytes(*b"CAPO");

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        in_target: EventTargetRef,
        in_handler: extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus,
        in_num_types: u32,
        in_list: *const EventTypeSpec,
        in_user_data: *mut c_void,
        out_ref: *mut EventHandlerRef,
    ) -> OSStatus;
    fn RemoveEventHandler(in_handler_ref: EventHandlerRef) -> OSStatus;
    fn RegisterEventHotKey(
        in_hot_key_code: u32,
        in_hot_key_modifiers: u32,
        in_hot_key_id: EventHotKeyID,
        in_target: EventTargetRef,
        in_options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> OSStatus;
    fn UnregisterEventHotKey(in_hot_key: EventHotKeyRef) -> OSStatus;
    fn GetEventParameter(
        in_event: EventRef,
        in_name: u32,
        in_desired_type: u32,
        out_actual_type: *mut u32,
        in_buffer_size: u32,
        out_actual_size: *mut u32,
        out_data: *mut c_void,
    ) -> OSStatus;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum HotkeyAction {
    Capture = 1,
    PinClipboard = 2,
    ScrollCapture = 3,
    Record = 4,
    Ocr = 5,
}

impl HotkeyAction {
    fn from_u32(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::Capture),
            2 => Some(Self::PinClipboard),
            3 => Some(Self::ScrollCapture),
            4 => Some(Self::Record),
            5 => Some(Self::Ocr),
            _ => None,
        }
    }
}

type HotkeyCallback = Rc<dyn Fn(HotkeyAction)>;

thread_local! {
    static HOTKEY_CALLBACK: RefCell<Option<HotkeyCallback>> = RefCell::new(None);
}

extern "C" fn hotkey_handler(
    _next_handler: EventHandlerCallRef,
    event: EventRef,
    _user_data: *mut c_void,
) -> OSStatus {
    let mut hk_id = EventHotKeyID {
        signature: 0,
        id: 0,
    };
    let status = unsafe {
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
    if status == 0
        && hk_id.signature == CAPO_HOTKEY_SIGNATURE
        && let Some(action) = HotkeyAction::from_u32(hk_id.id)
        && let Some(cb) = HOTKEY_CALLBACK.with(|slot| slot.borrow().clone())
    {
        cb(action);
        return 0;
    }
    -9874 // eventNotHandledErr: allow the next Carbon handler to inspect it.
}

pub struct GlobalHotkeyManager {
    handler_ref: EventHandlerRef,
    registered: Vec<(HotkeyAction, HotkeySpec, EventHotKeyRef)>,
    handler_status: OSStatus,
    requested: Option<Vec<(HotkeyAction, HotkeySpec)>>,
}

impl GlobalHotkeyManager {
    pub fn new<F: Fn(HotkeyAction) + 'static>(on_trigger: F) -> Self {
        HOTKEY_CALLBACK.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(on_trigger));
        });

        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let mut handler_ref: EventHandlerRef = std::ptr::null_mut();
        let handler_status = unsafe {
            let target = GetApplicationEventTarget();
            InstallEventHandler(
                target,
                hotkey_handler,
                1,
                &spec,
                std::ptr::null_mut(),
                &mut handler_ref,
            )
        };
        Self {
            handler_ref,
            handler_status,
            requested: None,
            registered: Vec::new(),
        }
    }

    pub fn unregister_all(&mut self) {
        self.requested = None;
        for (_, _, hk) in self.registered.drain(..) {
            if !hk.is_null() {
                unsafe {
                    let _ = UnregisterEventHotKey(hk);
                }
            }
        }
    }

    fn register(&mut self, action: HotkeyAction, spec: HotkeySpec) -> Result<(), String> {
        if self.registered.iter().any(|&(_, other, _)| other == spec) {
            return Err(format!(
                "{} {}",
                current_lang().pick("Capo 已使用此快捷键", "Shortcut already used by Capo"),
                spec.display_string()
            ));
        }
        let id = EventHotKeyID {
            signature: CAPO_HOTKEY_SIGNATURE,
            id: action as u32,
        };
        let mut handle = std::ptr::null_mut();
        let status = unsafe {
            RegisterEventHotKey(
                spec.key_code,
                spec.carbon_modifiers(),
                id,
                GetApplicationEventTarget(),
                1, /* kEventHotKeyExclusive */
                &mut handle,
            )
        };
        if status != 0 || handle.is_null() {
            return Err(format!(
                "{} {} (Carbon {status})",
                current_lang().pick("无法注册快捷键", "Could not register shortcut"),
                spec.display_string()
            ));
        }
        self.registered.push((action, spec, handle));
        Ok(())
    }

    pub fn register_all(&mut self, bindings: &[(HotkeyAction, HotkeySpec)]) -> Result<(), String> {
        if self.handler_status != 0 || self.handler_ref.is_null() {
            return Err(format!(
                "{} (Carbon {})",
                current_lang().pick("无法安装快捷键处理器", "Could not install hotkey handler"),
                self.handler_status
            ));
        }
        self.replace_bindings(bindings, Self::register, |handle| {
            unsafe { UnregisterEventHotKey(handle) };
        })
    }

    fn replace_bindings(
        &mut self,
        bindings: &[(HotkeyAction, HotkeySpec)],
        register: fn(&mut Self, HotkeyAction, HotkeySpec) -> Result<(), String>,
        unregister: fn(EventHotKeyRef),
    ) -> Result<(), String> {
        let previous: Vec<_> = self.registered.iter().map(|&(a, s, _)| (a, s)).collect();
        let mut changed = Vec::new();
        // Keep all unmodified shortcuts active, including while another combination is tested.
        self.registered.retain(|&(a, s, handle)| {
            if bindings.contains(&(a, s)) {
                return true;
            }
            unregister(handle);
            changed.push((a, s));
            false
        });
        let mut errors = Vec::new();
        for &(action, spec) in bindings {
            // An unchanged, previously unavailable shortcut must not block edits to other slots.
            if self
                .requested
                .as_ref()
                .is_some_and(|old| old.contains(&(action, spec)))
            {
                continue;
            }
            if let Err(e) = register(self, action, spec) {
                errors.push(e);
            }
        }
        if errors.is_empty() {
            self.requested = Some(bindings.to_vec());
            return Ok(());
        }
        // On startup keep the shortcuts that succeeded. During an edit restore the previous map.
        if self.requested.is_some() {
            self.registered.retain(|&(a, s, handle)| {
                if previous.contains(&(a, s)) {
                    return true;
                }
                unregister(handle);
                false
            });
            for (a, s) in changed {
                if let Err(e) = register(self, a, s) {
                    errors.push(e);
                }
            }
        } else {
            self.requested = Some(bindings.to_vec());
        }
        Err(errors.join("\n"))
    }
}

impl Drop for GlobalHotkeyManager {
    fn drop(&mut self) {
        self.unregister_all();
        if !self.handler_ref.is_null() {
            unsafe {
                let _ = RemoveEventHandler(self.handler_ref);
            }
            self.handler_ref = std::ptr::null_mut();
        }
        HOTKEY_CALLBACK.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retains_available_startup_hotkeys_and_restores_a_rejected_edit() {
        fn register(
            manager: &mut GlobalHotkeyManager,
            action: HotkeyAction,
            spec: HotkeySpec,
        ) -> Result<(), String> {
            if spec.key_code == 42 {
                return Err("occupied".into());
            }
            manager
                .registered
                .push((action, spec, std::ptr::null_mut()));
            Ok(())
        }
        let spec = |code| HotkeySpec::new(code, false, true, false, false);
        let mut manager = GlobalHotkeyManager {
            handler_ref: std::ptr::null_mut(),
            registered: vec![],
            handler_status: 0,
            requested: None,
        };
        let mut bindings = [
            (HotkeyAction::Capture, spec(0)),
            (HotkeyAction::Record, spec(42)),
        ];
        assert!(
            manager
                .replace_bindings(&bindings, register, |_| {})
                .is_err()
        );
        assert_eq!(manager.registered.len(), 1);
        bindings[0].1 = spec(1);
        manager
            .replace_bindings(&bindings, register, |_| {})
            .unwrap();
        bindings[1].1 = spec(3);
        manager
            .replace_bindings(&bindings, register, |_| {})
            .unwrap();
        bindings[0].1 = spec(42);
        assert!(
            manager
                .replace_bindings(&bindings, register, |_| {})
                .is_err()
        );
        assert_eq!(manager.registered.len(), 2);
        assert!(
            manager
                .registered
                .iter()
                .any(|row| row.0 == HotkeyAction::Capture && row.1 == spec(1))
        );
    }
}
