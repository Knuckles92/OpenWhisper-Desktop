//! Last-resort feedback from the installed updater when no desktop is running.
#![allow(unsafe_code)]

use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
};

fn error_text(message: &str) -> Vec<u16> {
    message
        .chars()
        .take(4096)
        .map(|c| if c == '\0' { '\u{fffd}' } else { c })
        .collect::<String>()
        .encode_utf16()
        .chain([0])
        .collect()
}

/// Report a failure once the installer gates have been released. Only the
/// standalone Windows helper calls this, never the headless CLI.
pub fn show_update_error(message: &str) {
    let text = error_text(message);
    // SAFETY: both strings are NUL-terminated UTF-16 and remain live during
    // the synchronous call. This standalone process has no owner window.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            windows_sys::w!("RustyWhisper update"),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_error_text_is_bounded_and_terminated_without_cutting_surrogates() {
        let text = error_text(&format!("A\0B{}ignored", "🎙".repeat(4093)));
        let (&terminator, body) = text.split_last().unwrap();
        assert_eq!(terminator, 0);
        assert_eq!(
            String::from_utf16(body).unwrap(),
            format!("A\u{fffd}B{}", "🎙".repeat(4093))
        );
    }
}
