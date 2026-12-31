//! Installation gates shared with Inno Setup. Existence, not thread
//! ownership, is the protocol. Closing the last handle removes a gate.
#![allow(unsafe_code)]
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError};
use windows_sys::Win32::System::Threading::{CreateMutexW, MUTEX_MODIFY_STATE, OpenMutexW};

use super::DEFAULT_APP_ID;
use crate::{PlatformError, PlatformResult};

fn exists(name: &str) -> PlatformResult<bool> {
    let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
    // SAFETY: wide is NUL-terminated and remains alive for the call. We only
    // open an existing object, never publish a marker during the check.
    let raw = unsafe { OpenMutexW(MUTEX_MODIFY_STATE, 0, wide.as_ptr()) };
    if raw.is_null() {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
            return Ok(false);
        }
        return Err(error.into());
    }
    // SAFETY: successful OpenMutexW returns a new handle owned by this call.
    drop(unsafe { OwnedHandle::from_raw_handle(raw) });
    Ok(true)
}

/// A second desktop must forward to the existing one. A live updater or
/// Setup already owns recovery, even if a journal is visible on disk.
pub(super) fn recovery_allowed(id: &str) -> PlatformResult<bool> {
    let id = id.trim_matches(['{', '}']);
    for name in [
        format!(r"Global\OpenWhisper-Setup-{id}"),
        format!(r"Global\OpenWhisper-App-{id}"),
        format!("OpenWhisper-App-{id}"),
    ] {
        if exists(&name)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn enter(name: &str, shared: bool) -> PlatformResult<Option<OwnedHandle>> {
    let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
    // SAFETY: wide is NUL terminated and valid throughout the call. Null
    // security attributes request a non-inheritable handle with default ACLs.
    let raw = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
    if raw.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: read this thread's last error immediately after CreateMutexW.
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: success returns a fresh handle, including when opened by name.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    Ok((shared || !exists).then_some(handle))
}

fn acquire(id: &str, updater: bool, timeout: Duration) -> PlatformResult<Vec<OwnedHandle>> {
    let deadline = Instant::now() + timeout;
    let id = id.trim_matches(['{', '}']);
    let setup = format!(r"Global\OpenWhisper-Setup-{id}");
    // Take the Setup gate before testing for conflicting processes. A helper
    // can be launched before its parent has finished shutting down.
    let setup_guard = loop {
        if let Some(handle) = enter(&setup, false)? {
            break handle;
        }
        if updater || Instant::now() >= deadline {
            return Err(PlatformError::Updater(
                "Setup or another update is running.".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut handles = vec![];
    if updater {
        handles.push(setup_guard);
        for prefix in ["", "Global\\"] {
            let name = format!("{prefix}OpenWhisper-Update-{id}");
            handles.push(
                enter(&name, false)?
                    .ok_or_else(|| PlatformError::Updater("Another update is running.".into()))?,
            );
        }
    }
    for prefix in ["", "Global\\"] {
        let name = format!("{prefix}OpenWhisper-App-{id}");
        // Multiple launches must still be able to forward invitations to the
        // original instance. Only the update helper requires exclusive access.
        loop {
            if let Some(handle) = enter(&name, !updater)? {
                handles.push(handle);
                break;
            }
            if Instant::now() >= deadline {
                return Err(PlatformError::Updater(
                    "Close RustyWhisper before installing this update.".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(handles)
}

/// The installer and updater may still be exiting when they launch the app.
pub fn desktop() -> PlatformResult<Vec<OwnedHandle>> {
    acquire(DEFAULT_APP_ID, false, Duration::from_secs(10))
}

pub fn updater() -> PlatformResult<Vec<OwnedHandle>> {
    acquire(DEFAULT_APP_ID, true, Duration::from_secs(30))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_app_and_updater_use_one_install_id() {
        let id = format!("isolated-test-{}", std::process::id());
        let desktop = || acquire(&id, false, Duration::ZERO);
        let update = || acquire(&id, true, Duration::ZERO);
        assert!(recovery_allowed(&id).unwrap());
        let first = desktop().unwrap();
        assert!(!recovery_allowed(&id).unwrap());
        let second = desktop().unwrap();
        drop(first);
        assert!(update().is_err());
        drop(second);
        let helper = update().unwrap();
        assert!(!recovery_allowed(&id).unwrap());
        assert!(update().is_err());
        assert!(desktop().is_err());
        drop(helper);
        let setup = enter(&format!(r"Global\OpenWhisper-Setup-{id}"), false)
            .unwrap()
            .unwrap();
        assert!(desktop().is_err());
        assert!(update().is_err());
        drop(setup);
        assert!(recovery_allowed(&id).unwrap());
        assert!(desktop().is_ok());
        let script = include_str!("../../../../packaging/windows/OpenWhisper.iss");
        assert!(script.contains(DEFAULT_APP_ID.trim_matches(['{', '}'])));
        for key in [
            "OpenWhisper-Setup-",
            "OpenWhisper-Update-",
            "OpenWhisper-App-",
        ] {
            assert!(script.contains(key));
        }
    }
}
