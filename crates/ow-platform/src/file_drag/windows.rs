//! Outbound Windows file drags. The WebView's drop handler only receives files.
#![allow(unsafe_code)]

use std::path::Path;

use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{DROPEFFECT_COPY, OleInitialize, OleUninitialize};
use windows::Win32::UI::Shell::{
    BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop,
};
use windows::core::HSTRING;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

use crate::{PlatformError, PlatformResult};

/// Drag one saved file after a primary mouse gesture crosses the drag threshold.
/// Supply an application-resolved path and call on the UI thread without holding
/// locks. Windows runs a nested message loop until the drop or cancellation.
/// Canceling is a normal outcome. The clipboard and the source file are untouched.
pub fn drag_file(path: &Path) -> PlatformResult<()> {
    with_file_data(path, |data| {
        // The button can be released while the request is crossing IPC. The
        // async state tracks physical buttons, including on left-handed setups.
        // SAFETY: both calls are read-only queries using documented constants.
        let held = unsafe {
            let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
                VK_RBUTTON
            } else {
                VK_LBUTTON
            };
            GetAsyncKeyState(i32::from(button)) < 0
        };
        if held {
            // SAFETY: the Shell supplies the drag source and image. The data
            // object stays alive in this OLE apartment for the entire drag.
            unsafe { SHDoDragDrop(None, data, None, DROPEFFECT_COPY)? };
        }
        Ok(())
    })
}

fn with_file_data(
    path: &Path,
    use_data: impl FnOnce(&IDataObject) -> windows::core::Result<()>,
) -> PlatformResult<()> {
    super::validate_file(path)?;

    struct OleGuard;
    impl Drop for OleGuard {
        fn drop(&mut self) {
            // SAFETY: balances our successful initialization on this thread,
            // including S_FALSE if the host already initialized OLE.
            unsafe { OleUninitialize() };
        }
    }

    let shell_error = |err: windows::core::Error| PlatformError::OsError {
        operation: "Drag file",
        code: Some(err.code().0),
        message: err.to_string(),
    };
    // SAFETY: the reserved argument must be null. Drop the two interfaces
    // before the guard whenever we leave this scope.
    unsafe { OleInitialize(None) }.map_err(shell_error)?;
    let _ole = OleGuard;
    let name = HSTRING::from(path);
    // SAFETY: the checked file name is a live, null-terminated UTF-16 string.
    // The Shell binds the one item to its own file transfer data object.
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(&name, None) }.map_err(shell_error)?;
    // SAFETY: the Shell item and requested handler are valid in this apartment.
    let data: IDataObject =
        unsafe { item.BindToHandler(None, &BHID_DataObject) }.map_err(shell_error)?;
    use_data(&data).map_err(shell_error)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
    use windows::Win32::System::Ole::{CF_HDROP, ReleaseStgMedium};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    use super::*;

    #[test]
    fn shell_payload_contains_only_the_selected_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Résumé 版本 2.pdf");
        std::fs::write(&file, b"selected").unwrap();
        std::fs::write(dir.path().join("other.pdf"), b"other").unwrap();

        // Read the same format a drop target requests, without starting a
        // drag, checking mouse state, or accessing the system clipboard.
        with_file_data(&file, |data| {
            let format = FORMATETC {
                cfFormat: CF_HDROP.0,
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
                ..Default::default()
            };
            // SAFETY: only HGLOBAL is requested. The CF_HDROP handle is valid
            // until ReleaseStgMedium and DragQueryFileW receives a sized slice.
            let (count, name) = unsafe {
                let mut medium = data.GetData(&format)?;
                let handle = HDROP(medium.u.hGlobal.0);
                let count = DragQueryFileW(handle, u32::MAX, None);
                let mut name = vec![0; DragQueryFileW(handle, 0, None) as usize + 1];
                let len = DragQueryFileW(handle, 0, Some(&mut name)) as usize;
                ReleaseStgMedium(&mut medium);
                (count, OsString::from_wide(&name[..len]))
            };
            assert_eq!(count, 1);
            assert!(same_file::is_same_file(&file, name).unwrap());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn invalid_sources_do_not_reach_the_shell() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.pdf");
        for path in [Path::new("relative.pdf"), dir.path(), &missing] {
            assert!(with_file_data(path, |_| panic!("unexpected drag")).is_err());
        }
    }
}
