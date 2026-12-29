//! Native Carbon hotkeys (`RegisterEventHotKey`) for [`super::macos::MacOsHotkeyBackend`].
//!
//! Carbon needs no Accessibility or Input Monitoring permission, because the app only ever
//! hears about the shortcuts that it registered. Everything here runs on the main thread,
//! whose run loop delivers both the hotkey events and the main dispatch queue.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::macos::{NativeHotkeyCallback, NativeHotkeys};
use crate::error::{PlatformError, PlatformResult};

const NO_ERR: i32 = 0;
const EVENT_HOTKEY_EXISTS_ERR: i32 = -9878;
const EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const EVENT_HOTKEY_PRESSED: u32 = 5;
const EVENT_HOTKEY_RELEASED: u32 = 6;
const PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOTKEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const SIGNATURE: u32 = u32::from_be_bytes(*b"OWHK");

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

type EventRef = *mut c_void;
type EventHandler = extern "C" fn(*mut c_void, EventRef, *mut c_void) -> i32;
type DispatchFunction = extern "C" fn(*mut c_void);

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: EventHandler,
        num_types: usize,
        types: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn GetEventKind(event: EventRef) -> u32;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        keycode: u32,
        modifiers: u32,
        id: EventHotKeyId,
        target: *mut c_void,
        options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey: *mut c_void) -> i32;
}

// libSystem is always linked.
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_time(when: u64, delta_ns: i64) -> u64;
    fn dispatch_after_f(when: u64, queue: *const c_void, context: *mut c_void, f: DispatchFunction);
    fn pthread_main_np() -> i32;
}

/// Receives every hotkey event of this process. Carbon has one application event target,
/// so there is one handler and one callback.
static CALLBACK: Mutex<Option<NativeHotkeyCallback>> = Mutex::new(None);
/// Whether the Carbon handler is installed. It stays for the life of the process.
static HANDLER_INSTALLED: Mutex<bool> = Mutex::new(false);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_main_thread() -> bool {
    // SAFETY: `pthread_main_np` takes no arguments and only reads thread state.
    unsafe { pthread_main_np() != 0 }
}

extern "C" fn on_hotkey_event(_next: *mut c_void, event: EventRef, _data: *mut c_void) -> i32 {
    let mut hotkey = EventHotKeyId::default();
    // SAFETY: Carbon passes a live event. The buffer is an `EventHotKeyID` of the stated size,
    // and Carbon permits null for the two outputs that are not needed.
    let (status, kind) = unsafe {
        (
            GetEventParameter(
                event,
                PARAM_DIRECT_OBJECT,
                TYPE_EVENT_HOTKEY_ID,
                ptr::null_mut(),
                size_of::<EventHotKeyId>(),
                ptr::null_mut(),
                ptr::from_mut(&mut hotkey).cast(),
            ),
            GetEventKind(event),
        )
    };
    if status == NO_ERR && hotkey.signature == SIGNATURE {
        let callback = lock(&CALLBACK).clone();
        if let Some(callback) = callback {
            callback(hotkey.id, kind == EVENT_HOTKEY_RELEASED);
        }
    }
    NO_ERR
}

extern "C" fn run_job(context: *mut c_void) {
    // SAFETY: `context` is the box leaked by `run_on_main`, and libdispatch calls this once.
    let job = unsafe { Box::from_raw(context.cast::<Box<dyn FnOnce() + Send>>()) };
    job();
}

/// Carbon implementation of [`NativeHotkeys`].
#[derive(Default)]
pub struct CarbonHotkeys {
    /// Registered `EventHotKeyRef`s by hotkey id, stored as addresses so the map is `Send`.
    refs: Mutex<HashMap<u32, usize>>,
}

impl NativeHotkeys for CarbonHotkeys {
    fn observe_clicks(
        &self,
        callback: std::sync::Weak<super::WalkthroughClick>,
    ) -> Result<super::WalkthroughObservation, &'static str> {
        super::macos_clicks::observe(callback)
    }

    fn install(&self, callback: NativeHotkeyCallback) -> PlatformResult<()> {
        if !is_main_thread() {
            return Err(PlatformError::Unavailable(
                "macOS global hotkeys must be started on the main thread.".to_owned(),
            ));
        }
        let mut installed = lock(&HANDLER_INSTALLED);
        if !*installed {
            let types =
                [EVENT_HOTKEY_PRESSED, EVENT_HOTKEY_RELEASED].map(|event_kind| EventTypeSpec {
                    event_class: EVENT_CLASS_KEYBOARD,
                    event_kind,
                });
            // SAFETY: called on the main thread. Carbon copies `types` before returning, the
            // handler is a static function, and null is allowed for user data and the ref.
            let status = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    on_hotkey_event,
                    types.len(),
                    types.as_ptr(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if status != NO_ERR {
                return Err(PlatformError::Hotkey(format!(
                    "macOS refused the global hotkey handler (error {status})."
                )));
            }
            *installed = true;
        }
        *lock(&CALLBACK) = Some(callback);
        Ok(())
    }

    fn run_on_main(&self, delay: Duration, job: Box<dyn FnOnce() + Send>) {
        let context = Box::into_raw(Box::new(job)).cast::<c_void>();
        let delay_ns = i64::try_from(delay.as_nanos()).unwrap_or(i64::MAX);
        // SAFETY: the main queue is a static object of libdispatch, and `run_job` takes back
        // ownership of `context` exactly once.
        unsafe {
            dispatch_after_f(
                dispatch_time(0, delay_ns),
                &raw const _dispatch_main_q,
                context,
                run_job,
            );
        }
    }

    fn register(&self, id: u32, keycode: u32, modifiers: u32) -> PlatformResult<()> {
        let hotkey = EventHotKeyId {
            signature: SIGNATURE,
            id,
        };
        let mut reference = ptr::null_mut();
        // SAFETY: the caller runs on the main thread, and `reference` is a valid out pointer.
        let status = unsafe {
            RegisterEventHotKey(
                keycode,
                modifiers,
                hotkey,
                GetApplicationEventTarget(),
                0,
                &raw mut reference,
            )
        };
        match status {
            NO_ERR => {
                lock(&self.refs).insert(id, reference as usize);
                Ok(())
            }
            EVENT_HOTKEY_EXISTS_ERR => Err(PlatformError::Hotkey(
                "Another app already uses this shortcut.".to_owned(),
            )),
            _ => Err(PlatformError::Hotkey(format!(
                "macOS refused this shortcut (error {status})."
            ))),
        }
    }

    fn unregister(&self, id: u32) {
        let Some(reference) = lock(&self.refs).remove(&id) else {
            return;
        };
        // SAFETY: the reference came from `RegisterEventHotKey` and leaves the map only once.
        let status = unsafe { UnregisterEventHotKey(reference as *mut c_void) };
        if status != NO_ERR {
            tracing::warn!("Could not release a global hotkey (error {status})");
        }
    }
}
