//! Windows protocol lookup and the Explorer desktop's ShellExecute dispatch.
#![allow(unsafe_code)]

use ow_core::error::LinkOpenError;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoUninitialize, IDispatch, IServiceProvider,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows,
    SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::core::{BSTR, Interface};
use windows_sys::Win32::UI::Shell::{
    ASSOCF_INIT_IGNOREUNKNOWN, ASSOCF_IS_PROTOCOL, ASSOCF_NOTRUNCATE, ASSOCSTR, ASSOCSTR_COMMAND,
    ASSOCSTR_DELEGATEEXECUTE, ASSOCSTR_EXECUTABLE, AssocQueryStringW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetWindowThreadProcessId,
};

fn with_com<T>(call: impl FnOnce() -> T) -> T {
    // SAFETY: The initialization and matching uninitialization run on this thread.
    // A caller already in another apartment keeps its own initialization.
    let initialized =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok() };
    let result = call();
    if initialized {
        // SAFETY: No COM interface escapes the lookup or dispatch callbacks.
        unsafe { CoUninitialize() };
    }
    result
}

pub(super) fn lookup(scheme: &str) -> Option<bool> {
    let wide: Vec<_> = scheme.encode_utf16().chain([0]).collect();
    with_com(|| {
        association(|what| {
            let mut buffer = [0u16; 2048];
            let mut size = buffer.len() as u32;
            // SAFETY: The scheme is NUL-terminated and both output pointers refer to
            // live buffers of the stated lengths for the duration of the query.
            let hr = unsafe {
                AssocQueryStringW(
                    ASSOCF_IS_PROTOCOL | ASSOCF_INIT_IGNOREUNKNOWN | ASSOCF_NOTRUNCATE,
                    what,
                    wide.as_ptr(),
                    std::ptr::null(),
                    buffer.as_mut_ptr(),
                    &mut size,
                )
            };
            (hr as u32, buffer[0] != 0)
        })
    })
}

fn association(query: impl Fn(ASSOCSTR) -> (u32, bool)) -> Option<bool> {
    const APP_NOT_FOUND: u32 = 0x800401f5;
    let missing = |hr| matches!(hr, 0x80070483 | 0x80070490);
    let delegate = query(ASSOCSTR_DELEGATEEXECUTE);
    if delegate == (0, true) {
        return Some(true);
    }
    let command = query(ASSOCSTR_COMMAND);
    if command != (0, true) {
        return (missing(delegate.0) && missing(command.0)).then_some(false);
    }
    Some(query(ASSOCSTR_EXECUTABLE).0 != APP_NOT_FOUND)
}

pub(super) fn dispatch(uri: &str) -> Result<(), LinkOpenError> {
    with_com(|| {
        let Ok((application, hwnd)) = desktop_application() else {
            // Explorer may be restarting, or another shell may own this session.
            return super::open_target(
                std::ffi::OsStr::new(uri),
                "No app on this computer opens that link.",
            )
            .map_err(LinkOpenError::Failed);
        };
        let empty = VARIANT::from("");
        let mut pid = 0;
        // SAFETY: hwnd is the desktop handle returned by FindWindowSW. The shell
        // receives only the validated URI and borrowed variants valid until return.
        unsafe {
            if GetWindowThreadProcessId(hwnd as isize as _, &mut pid) != 0 {
                AllowSetForegroundWindow(pid);
            }
            application.ShellExecute(
                &BSTR::from(uri),
                &empty,
                &empty,
                &empty,
                &VARIANT::from(1i32),
            )
        }
        .map_err(|_| LinkOpenError::NoAnswer("Windows didn't answer. Try again.".into()))
    })
}

fn desktop_application() -> windows::core::Result<(IShellDispatch2, i32)> {
    // SAFETY: These typed COM calls run in the worker apartment. All in/out
    // parameters are live stack values, and each interface owns its reference.
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let mut hwnd = 0;
        let desktop = windows.FindWindowSW(
            &VARIANT::from(CSIDL_DESKTOP as i32),
            &VARIANT::default(),
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
        )?;
        let services: IServiceProvider = desktop.cast()?;
        let browser: IShellBrowser = services.QueryService(&SID_STopLevelBrowser)?;
        let background: IDispatch = browser
            .QueryActiveShellView()?
            .GetItemObject(SVGIO_BACKGROUND)?;
        let view: IShellFolderViewDual = background.cast()?;
        Ok((view.Application()?.cast()?, hwnd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_probe_handles_packaged_missing_stale_and_unknown_apps() {
        assert_eq!(
            association(|what| {
                assert_eq!(what, ASSOCSTR_DELEGATEEXECUTE);
                (0, true)
            }),
            Some(true)
        );
        assert_eq!(association(|_| (0x80070483, false)), Some(false));
        assert_eq!(association(|_| (0x80004005, false)), None);
        assert_eq!(
            association(|what| match what {
                ASSOCSTR_COMMAND => (0, true),
                ASSOCSTR_EXECUTABLE => (0x800401f5, false),
                _ => (0x80070490, false),
            }),
            Some(false)
        );
    }
}
