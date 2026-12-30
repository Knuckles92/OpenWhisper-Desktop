//! Windows can skip a process's own low-level keyboard hook while that process is in front and
//! registered for raw keyboard input. The desktop must not register, or shortcuts go unheard.
//! Opens no window, installs no hook and sends no input.
#![cfg(windows)]
#![allow(unsafe_code)]

use openwhisper_app_lib::desktop_builder;
use std::{mem::size_of, ptr};
use windows_sys::Win32::UI::Input::{GetRegisteredRawInputDevices, RAWINPUTDEVICE};

fn raw_keyboard_registered() -> bool {
    let size = size_of::<RAWINPUTDEVICE>() as u32;
    let mut count = 0;
    // SAFETY: A null buffer asks only for the number of registered devices.
    unsafe { GetRegisteredRawInputDevices(ptr::null_mut(), &mut count, size) };
    let mut devices = vec![RAWINPUTDEVICE::default(); count as usize];
    if devices.is_empty() {
        return false;
    }
    // SAFETY: The buffer holds the `count` entries it is described as holding.
    let read = unsafe { GetRegisteredRawInputDevices(devices.as_mut_ptr(), &mut count, size) };
    assert_ne!(read, u32::MAX);
    // Generic desktop page, keyboard usage.
    devices.iter().any(|d| (d.usUsagePage, d.usUsage) == (1, 6))
}

#[test]
fn desktop_does_not_register_for_raw_keyboard_input() {
    let build = |builder: tauri::Builder<tauri::Wry>| {
        let mut context = tauri::generate_context!();
        context.config_mut().app.windows.clear();
        builder.any_thread().build(context).unwrap()
    };
    let default = build(tauri::Builder::default());
    assert!(
        raw_keyboard_registered(),
        "the check must see Tao's default"
    );
    drop(default);
    let _desktop = build(desktop_builder());
    assert!(!raw_keyboard_registered());
}
