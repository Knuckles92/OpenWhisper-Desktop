//! Cross-platform non-activating floating overlay window helpers and contracts
//! (`docs/port/map/a07-overlays.md`).
//!
//! Overlay windows (recording pill, notification toast, command bar) must appear above other
//! applications without stealing keyboard focus from the user's active editor or showing a
//! duplicate taskbar/Alt-Tab entry:
//! - **Windows (`#[cfg(windows)]`)**: Applies `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` to
//!   `GWL_EXSTYLE` and flushes the frame via `SetWindowPos(..., SWP_NOACTIVATE | SWP_FRAMECHANGED)`
//!   inside [`set_window_non_activating`].
//! - **macOS**: Floating overlays require an `NSPanel` non-activating style mask
//!   (`NSWindowStyleMaskNonactivatingPanel`), window level `26` (snap cover) / `27` (parked),
//!   and all-Spaces collection behavior configured at window creation time by the desktop shell.
//! - **Linux X11**: Uses `_NET_WM_WINDOW_TYPE_UTILITY`, `_NET_WM_STATE_ABOVE`,
//!   `_NET_WM_STATE_SKIP_TASKBAR`, and `_NET_WM_STATE_SKIP_PAGER` (helper
//!   [`apply_x11_non_activating_hints`]) alongside non-focusable shell flags.
//! - **Linux Wayland / Hyprland**: Compositors control window placement and focus; standalone
//!   floating overlays degrade to an embedded non-focusable panel or layer-shell surface.
//!
//! All Win32 FFI calls remain strictly isolated in the `#[cfg(windows)]` module below with
//! explicit `// SAFETY:` comments. On non-Windows platforms [`set_window_non_activating`] is a
//! clean no-op returning `Ok(())` because Tauri/OS window creation flags and
//! [`overlay_window_contract_for`] govern focus safety without raw HWND mutation.

use serde::{Deserialize, Serialize};

use crate::command::{CommandRunner, LinuxSessionKind, SystemCommandRunner, detect_linux_session};
use crate::error::{PlatformError, PlatformResult};

/// macOS `NSWindow` level used for Snap fullscreen cover overlays (`a07-overlays.md` / A22-55).
pub const MACOS_SNAP_COVER_LEVEL: i32 = 26;

/// macOS `NSWindow` level used for parked floating overlays above the Snap cover (`a07-overlays.md`).
pub const MACOS_PARKED_OVERLAY_LEVEL: i32 = 27;

/// Platform mechanism used to prevent floating overlays from stealing focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayPlatformStrategy {
    /// Win32 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` applied to HWND.
    Win32NoActivate,
    /// macOS AppKit `NSPanel` non-activating mask with floating/parked window levels.
    MacOsNonActivatingPanel,
    /// Linux X11 `_NET_WM_WINDOW_TYPE_UTILITY` + `SKIP_TASKBAR` / `ABOVE` hints.
    LinuxX11UtilityNoFocus,
    /// Linux Wayland / Hyprland: compositor-managed placement; embedded fallback recommended.
    LinuxWaylandEmbeddedOrLayerShell,
    /// Headless or unsupported desktop target.
    Unsupported,
}

/// Declarative cross-platform contract describing how floating overlays maintain focus safety.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NonActivatingWindowContract {
    pub strategy: OverlayPlatformStrategy,
    /// Whether standalone overlay controls (language chip, Snap/Done pills) safely accept clicks
    /// without stealing foreground focus (`a07-overlays.md` A07-37).
    pub accepts_overlay_clicks: bool,
    /// Whether the shell should embed the overlay inside the main window instead of floating it
    /// (true on Wayland/Hyprland per A07-02).
    pub embedded_fallback_recommended: bool,
    /// macOS Snap cover window level, if applicable.
    pub macos_cover_level: Option<i32>,
    /// macOS parked overlay window level, if applicable.
    pub macos_parked_level: Option<i32>,
    /// X11 `_NET_WM_WINDOW_TYPE` atom name, if applicable.
    pub x11_window_type: Option<&'static str>,
    /// Human-readable rationale for diagnostics.
    pub notes: &'static str,
}

/// Returns the non-activating overlay window contract for an explicit target OS and optional
/// Linux session kind.
#[must_use]
pub fn overlay_window_contract_for(
    os: &str,
    linux_session: Option<LinuxSessionKind>,
) -> NonActivatingWindowContract {
    if os.eq_ignore_ascii_case("windows") {
        return NonActivatingWindowContract {
            strategy: OverlayPlatformStrategy::Win32NoActivate,
            accepts_overlay_clicks: true,
            embedded_fallback_recommended: false,
            macos_cover_level: None,
            macos_parked_level: None,
            x11_window_type: None,
            notes: "Apply WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW via set_window_non_activating(hwnd).",
        };
    }
    if os.eq_ignore_ascii_case("macos") || os.eq_ignore_ascii_case("darwin") {
        return NonActivatingWindowContract {
            strategy: OverlayPlatformStrategy::MacOsNonActivatingPanel,
            accepts_overlay_clicks: true,
            embedded_fallback_recommended: false,
            macos_cover_level: Some(MACOS_SNAP_COVER_LEVEL),
            macos_parked_level: Some(MACOS_PARKED_OVERLAY_LEVEL),
            x11_window_type: None,
            notes: "Configure NSPanel non-activating mask and floating/parked levels (26/27) on Cocoa.",
        };
    }
    if os.eq_ignore_ascii_case("linux") {
        return match linux_session.unwrap_or(LinuxSessionKind::Headless) {
            LinuxSessionKind::X11 => NonActivatingWindowContract {
                strategy: OverlayPlatformStrategy::LinuxX11UtilityNoFocus,
                accepts_overlay_clicks: true,
                embedded_fallback_recommended: false,
                macos_cover_level: None,
                macos_parked_level: None,
                x11_window_type: Some("_NET_WM_WINDOW_TYPE_UTILITY"),
                notes: "Apply X11 _NET_WM_WINDOW_TYPE_UTILITY and SKIP_TASKBAR/ABOVE hints with non-focusable shell flags.",
            },
            LinuxSessionKind::Wayland | LinuxSessionKind::Hyprland => NonActivatingWindowContract {
                strategy: OverlayPlatformStrategy::LinuxWaylandEmbeddedOrLayerShell,
                accepts_overlay_clicks: false,
                embedded_fallback_recommended: true,
                macos_cover_level: None,
                macos_parked_level: None,
                x11_window_type: None,
                notes: "Wayland compositors manage window placement and focus; prefer embedded overlay mode.",
            },
            LinuxSessionKind::Headless => NonActivatingWindowContract {
                strategy: OverlayPlatformStrategy::Unsupported,
                accepts_overlay_clicks: false,
                embedded_fallback_recommended: true,
                macos_cover_level: None,
                macos_parked_level: None,
                x11_window_type: None,
                notes: "Headless Linux session; overlay windows are disabled.",
            },
        };
    }
    NonActivatingWindowContract {
        strategy: OverlayPlatformStrategy::Unsupported,
        accepts_overlay_clicks: false,
        embedded_fallback_recommended: true,
        macos_cover_level: None,
        macos_parked_level: None,
        x11_window_type: None,
        notes: "No platform-specific non-activating overlay hook is required on this target.",
    }
}

/// Returns the non-activating overlay window contract for the current host OS and desktop session.
#[must_use]
pub fn current_overlay_window_contract() -> NonActivatingWindowContract {
    let linux_session = if std::env::consts::OS == "linux" {
        let runner = SystemCommandRunner::new();
        Some(detect_linux_session(&runner))
    } else {
        None
    };
    overlay_window_contract_for(std::env::consts::OS, linux_session)
}

/// Applies X11 EWMH non-activating utility overlay hints (`_NET_WM_WINDOW_TYPE_UTILITY`,
/// `_NET_WM_STATE_ABOVE`, `_NET_WM_STATE_SKIP_TASKBAR`, `_NET_WM_STATE_SKIP_PAGER`) to `window_id`
/// via `xprop` when running in an X11 session.
///
/// Returns `Ok(true)` if X11 hints were applied, `Ok(false)` on Wayland/Hyprland/headless or if
/// `xprop` is unavailable, and `Err(PlatformError::InvalidInput)` if `window_id == 0`.
pub fn apply_x11_non_activating_hints<R: CommandRunner>(
    runner: &R,
    window_id: u64,
) -> PlatformResult<bool> {
    if window_id == 0 {
        return Err(PlatformError::InvalidInput(
            "X11 window ID must be non-zero".to_owned(),
        ));
    }
    if detect_linux_session(runner) != LinuxSessionKind::X11 || !runner.which("xprop") {
        return Ok(false);
    }

    let wid = format!("{window_id:#x}");
    let type_out = runner
        .run(
            "xprop",
            &[
                "-id",
                &wid,
                "-f",
                "_NET_WM_WINDOW_TYPE",
                "32a",
                "-set",
                "_NET_WM_WINDOW_TYPE",
                "_NET_WM_WINDOW_TYPE_UTILITY",
            ],
            None,
        )
        .map_err(|err| err.into_platform_error("xprop _NET_WM_WINDOW_TYPE"))?;
    if !type_out.success() {
        return Err(PlatformError::OsError {
            operation: "xprop _NET_WM_WINDOW_TYPE",
            code: type_out.status_code,
            message: type_out.stderr_lossy().trim().to_owned(),
        });
    }

    let state_out = runner
        .run(
            "xprop",
            &[
                "-id",
                &wid,
                "-f",
                "_NET_WM_STATE",
                "32a",
                "-set",
                "_NET_WM_STATE",
                "_NET_WM_STATE_ABOVE,_NET_WM_STATE_SKIP_TASKBAR,_NET_WM_STATE_SKIP_PAGER",
            ],
            None,
        )
        .map_err(|err| err.into_platform_error("xprop _NET_WM_STATE"))?;
    if !state_out.success() {
        return Err(PlatformError::OsError {
            operation: "xprop _NET_WM_STATE",
            code: state_out.status_code,
            message: state_out.stderr_lossy().trim().to_owned(),
        });
    }

    Ok(true)
}

/// Pick a coordinate on one axis in physical pixels, flipping before clamping at
/// the far edge. Monitor origins can be negative on a multi-display desktop.
#[must_use]
pub fn overlay_axis(anchor: i32, origin: i32, extent: i32, size: i32, scale: f64) -> i32 {
    let gap = (10.0 * scale).round() as i32;
    let margin = (8.0 * scale).round() as i32;
    let first = origin + margin;
    let last = (origin + extent - size - margin).max(first);
    let after = anchor + gap;
    let preferred = if after > last {
        anchor - gap - size
    } else {
        after
    };
    preferred.clamp(first, last)
}

/// Windows panels that open over every ordinary window, always-on-top ones included.
/// Only a signed program with UI Access, installed for all users, can draw above them.
#[cfg(any(windows, test))]
fn is_shell_panel(exe: &str) -> bool {
    [
        "searchhost.exe",
        "searchapp.exe",
        "startmenuexperiencehost.exe",
        "shellexperiencehost.exe",
        "shellhost.exe",
    ]
    .iter()
    .any(|panel| exe.eq_ignore_ascii_case(panel))
}

/// `[left, top, right, bottom]` in desktop pixels of the Windows panel being used, such as
/// Search or Start. `None` when another window has the keyboard, and on other systems.
#[must_use]
pub fn open_shell_panel() -> Option<[i32; 4]> {
    #[cfg(windows)]
    {
        use crate::focus::{RealWin32Desktop, Win32Desktop};
        let hwnd = win32::foreground_handle()?;
        let desktop = RealWin32Desktop;
        let exe = desktop.image_name(desktop.window_pid(hwnd as usize));
        if is_shell_panel(&exe) {
            win32::visible_rect(hwnd)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    None
}

#[cfg(windows)]
pub use win32::{
    foreground_handle, pointer_position, restore_drawing_focus, restore_window_without_focus,
};

/// Toggle an already configured overlay without activating its owner thread.
/// Tao's normal show path uses SW_SHOW after initial creation, even for an
/// initially unfocused window. Pair native show and hide to keep them symmetric.
#[cfg(windows)]
pub fn set_overlay_visible(raw_hwnd: isize, visible: bool) -> PlatformResult<()> {
    if raw_hwnd == 0 {
        return Err(PlatformError::InvalidInput(
            "window handle (HWND) must be non-zero".to_owned(),
        ));
    }
    win32::set_visible(raw_hwnd, visible, true)
}

/// Reveal a normal window without activating it or changing its pinned state.
#[cfg(windows)]
pub fn reveal_without_focus(raw_hwnd: isize) -> PlatformResult<()> {
    if raw_hwnd == 0 {
        return Err(PlatformError::InvalidInput(
            "window handle must be non-zero".to_owned(),
        ));
    }
    win32::set_visible(raw_hwnd, true, false)
}

/// Applies `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` to a native window handle so floating
/// overlays never steal foreground focus or appear in the Windows taskbar / Alt-Tab switcher.
///
/// - On Windows, validates that `raw_hwnd != 0`, updates `GWL_EXSTYLE` via
///   `GetWindowLongPtrW` / `SetWindowLongPtrW`, and notifies the window manager via
///   `SetWindowPos(..., SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED)`.
/// - On non-Windows targets, this is a clean no-op returning `Ok(())`; see
///   [`overlay_window_contract_for`] and [`apply_x11_non_activating_hints`] for the Linux/macOS
///   non-activating overlay contract.
///
/// # Errors
///
/// On Windows, returns:
/// - [`PlatformError::InvalidInput`] if `raw_hwnd == 0`.
/// - [`PlatformError::OsError`] if any underlying Win32 API call fails.
#[cfg(windows)]
pub fn set_window_non_activating(raw_hwnd: isize) -> PlatformResult<()> {
    if raw_hwnd == 0 {
        return Err(PlatformError::InvalidInput(
            "window handle (HWND) must be non-zero".to_owned(),
        ));
    }
    win32::apply_non_activating_style(raw_hwnd)
}

/// Applies non-activating overlay window hints on Linux X11 using an injectable [`CommandRunner`].
///
/// Returns `Ok(false)` if `raw_hwnd <= 0`, if the session is not X11, or if `xprop` is unavailable.
pub fn set_window_non_activating_linux_with<R: CommandRunner>(
    runner: &R,
    raw_hwnd: isize,
) -> PlatformResult<bool> {
    if raw_hwnd <= 0 {
        return Ok(false);
    }
    apply_x11_non_activating_hints(runner, raw_hwnd as u64)
}

/// Linux implementation of [`set_window_non_activating`]: applies X11 EWMH non-activating utility
/// hints via `xprop` when running under X11 with a positive window ID, and cleanly no-ops on
/// Wayland/Hyprland/headless sessions.
#[cfg(target_os = "linux")]
pub fn set_window_non_activating(raw_hwnd: isize) -> PlatformResult<()> {
    let runner = SystemCommandRunner::new();
    let _ = set_window_non_activating_linux_with(&runner, raw_hwnd)?;
    Ok(())
}

/// Cross-platform no-op implementation of [`set_window_non_activating`] for macOS and other
/// non-Windows/non-Linux targets.
///
/// On macOS, non-activating behavior is governed by [`overlay_window_contract_for`]
/// (Cocoa `NSPanel` flags configured at window creation time).
#[cfg(not(any(windows, target_os = "linux")))]
pub fn set_window_non_activating(_raw_hwnd: isize) -> PlatformResult<()> {
    Ok(())
}

/// Computes the updated extended window style bitmask with non-activating overlay flags added.
#[cfg(any(windows, test))]
#[must_use]
const fn with_non_activating_flags(existing_ex_style: isize, flags: u32) -> isize {
    existing_ex_style | (flags as isize)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32 {
    use std::ptr;

    use windows_sys::Win32::Foundation::{GetLastError, HWND, SetLastError};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    #[cfg(target_pointer_width = "64")]
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, SetWindowLongPtrW};

    #[cfg(target_pointer_width = "32")]
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongW, SetWindowLongW};

    use super::with_non_activating_flags;
    use crate::error::{PlatformError, PlatformResult};

    pub const OVERLAY_EX_STYLE_FLAGS: u32 = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;

    // SAFETY: Caller must supply a non-null `HWND` and clear thread-local Win32 error state.
    #[cfg(target_pointer_width = "64")]
    unsafe fn get_ex_style(hwnd: HWND) -> isize {
        // SAFETY: Caller verified `hwnd` is non-null and cleared last-error state beforehand.
        unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) }
    }

    // SAFETY: Caller must supply a non-null `HWND` and clear thread-local Win32 error state.
    #[cfg(target_pointer_width = "32")]
    unsafe fn get_ex_style(hwnd: HWND) -> isize {
        // SAFETY: Caller verified `hwnd` is non-null and cleared last-error state beforehand.
        unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as isize }
    }

    // SAFETY: Caller must supply a non-null `HWND` and clear thread-local Win32 error state.
    #[cfg(target_pointer_width = "64")]
    unsafe fn set_ex_style(hwnd: HWND, style: isize) -> isize {
        // SAFETY: Caller verified `hwnd` is non-null and cleared last-error state beforehand.
        unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style) }
    }

    // SAFETY: Caller must supply a non-null `HWND` and clear thread-local Win32 error state.
    #[cfg(target_pointer_width = "32")]
    unsafe fn set_ex_style(hwnd: HWND, style: isize) -> isize {
        // SAFETY: Caller verified `hwnd` is non-null and cleared last-error state beforehand.
        unsafe { SetWindowLongW(hwnd, GWL_EXSTYLE, style as i32) as isize }
    }

    /// Save the foreground window before a walkthrough drawing tool is armed.
    pub fn foreground_handle() -> Option<isize> {
        // SAFETY: GetForegroundWindow returns an opaque, borrowed handle.
        let hwnd = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        (!hwnd.is_null()).then_some(hwnd as isize)
    }

    /// The window's `[left, top, right, bottom]`, unless it is hidden. Windows keeps a closed
    /// Search panel around as a "cloaked" window that still counts as visible.
    pub fn visible_rect(raw_hwnd: isize) -> Option<[i32; 4]> {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible};
        let hwnd = raw_hwnd as HWND;
        let mut cloaked = 0u32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: Windows validates the borrowed handle. Both out pointers are valid for the
        // length of their calls, and the attribute's size matches `cloaked`.
        let found = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            );
            IsWindowVisible(hwnd) != 0 && GetWindowRect(hwnd, &raw mut rect) != 0
        };
        (found && cloaked == 0).then_some([rect.left, rect.top, rect.right, rect.bottom])
    }

    /// The pointer in desktop pixels.
    pub fn pointer_position() -> Option<(i32, i32)> {
        let mut at = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        // SAFETY: `at` is a valid out pointer for the length of the call.
        let found =
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&raw mut at) };
        (found != 0).then_some((at.x, at.y))
    }

    /// Never take focus back if the user has already switched applications.
    pub fn restore_drawing_focus(canvas: isize, previous: isize) {
        if previous != 0 && foreground_handle() == Some(canvas) {
            // SAFETY: User32 validates this borrowed window handle, which may
            // have been closed since arming. We never dereference it.
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(previous as _);
            }
        }
    }

    /// Reveal a temporarily hidden or minimized normal window without making
    /// it topmost or taking focus away from the application's paste target.
    pub fn restore_window_without_focus(raw_hwnd: isize) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsIconic, IsWindowVisible, SW_SHOWNA, SW_SHOWNOACTIVATE, ShowWindow,
        };
        let hwnd = raw_hwnd as HWND;
        if hwnd.is_null() {
            return;
        }
        // SAFETY: User32 validates this borrowed handle. ShowWindow returns
        // previous visibility, not success. Neither command activates the HWND.
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else if IsWindowVisible(hwnd) == 0 {
                // Preserve maximized placement when merely hidden in the tray.
                ShowWindow(hwnd, SW_SHOWNA);
            }
        }
    }

    pub fn set_visible(raw_hwnd: isize, visible: bool, pin: bool) -> PlatformResult<()> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            HWND_TOP, HWND_TOPMOST, SWP_HIDEWINDOW, SWP_SHOWWINDOW,
        };
        let flags = SWP_NOMOVE
            | SWP_NOSIZE
            | SWP_NOACTIVATE
            | if visible {
                SWP_SHOWWINDOW
            } else {
                SWP_HIDEWINDOW | SWP_NOZORDER
            };
        // SAFETY: Windows validates the opaque HWND. No pointers are dereferenced
        // by us and position/size parameters are explicitly ignored.
        if unsafe {
            SetWindowPos(
                raw_hwnd as HWND,
                if pin { HWND_TOPMOST } else { HWND_TOP },
                0,
                0,
                0,
                0,
                flags,
            )
        } == 0
        {
            // SAFETY: Capture this thread's error immediately after SetWindowPos.
            let code = unsafe { GetLastError() };
            return Err(PlatformError::OsError {
                operation: "SetWindowPos",
                code: Some(code as i32),
                message: "Could not change floating overlay visibility".to_owned(),
            });
        }
        Ok(())
    }

    pub fn apply_non_activating_style(raw_hwnd: isize) -> PlatformResult<()> {
        let hwnd = raw_hwnd as HWND;

        // SAFETY: `SetLastError(0)` clears thread-local Win32 error state so a `0` return from
        // `GetWindowLongPtrW` can be disambiguated between an empty style bitmask and an error.
        // Windows validates `hwnd` inside the kernel without causing UB for invalid handles.
        let current_style = unsafe {
            SetLastError(0);
            get_ex_style(hwnd)
        };
        if current_style == 0 {
            // SAFETY: Reading the thread-local Win32 error code immediately after the call above.
            let err = unsafe { GetLastError() };
            if err != 0 {
                return Err(PlatformError::OsError {
                    operation: "GetWindowLongPtrW",
                    code: Some(err as i32),
                    message: format!(
                        "failed to read GWL_EXSTYLE for HWND 0x{raw_hwnd:x} (err={err})"
                    ),
                });
            }
        }

        let updated_style = with_non_activating_flags(current_style, OVERLAY_EX_STYLE_FLAGS);

        // SAFETY: `SetLastError(0)` disambiguates a legitimate previous value of `0` from failure
        // when updating `GWL_EXSTYLE` on `hwnd` via `SetWindowLongPtrW`.
        let prev_style = unsafe {
            SetLastError(0);
            set_ex_style(hwnd, updated_style)
        };
        if prev_style == 0 {
            // SAFETY: Reading the thread-local Win32 error code immediately after the call above.
            let err = unsafe { GetLastError() };
            if err != 0 {
                return Err(PlatformError::OsError {
                    operation: "SetWindowLongPtrW",
                    code: Some(err as i32),
                    message: format!(
                        "failed to apply WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW to HWND 0x{raw_hwnd:x} (err={err})"
                    ),
                });
            }
        }

        let swp_flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        // SAFETY: `SetWindowPos` with `SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE |
        // SWP_FRAMECHANGED` and a null `hWndInsertAfter` flushes the cached extended style on
        // `hwnd` without moving, resizing, reordering, or activating the window.
        let ok = unsafe { SetWindowPos(hwnd, ptr::null_mut(), 0, 0, 0, 0, swp_flags) };
        if ok == 0 {
            // SAFETY: Reading the thread-local Win32 error code immediately after `SetWindowPos`.
            let err = unsafe { GetLastError() };
            return Err(PlatformError::OsError {
                operation: "SetWindowPos",
                code: Some(err as i32),
                message: format!(
                    "failed to apply SWP_FRAMECHANGED to HWND 0x{raw_hwnd:x} (err={err})"
                ),
            });
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pointer_placement_flips_on_each_screen_and_respects_dpi_and_insets() {
        use super::overlay_axis;
        assert_eq!(overlay_axis(400, 0, 1920, 300, 1.0), 410);
        assert_eq!(overlay_axis(1919, 0, 1920, 300, 1.0), 1609);
        assert_eq!(overlay_axis(-2, -1920, 1920, 450, 1.5), -467);
        assert_eq!(overlay_axis(1079, 0, 1040, 80, 1.0), 952);
        assert_eq!(overlay_axis(10, 0, 200, 300, 1.0), 8);
    }

    #[cfg(windows)]
    #[test]
    fn overlay_visibility_rejects_null_windows() {
        assert!(super::set_overlay_visible(0, true).is_err());
        assert!(super::set_overlay_visible(0, false).is_err());
    }

    use super::*;

    #[test]
    fn only_windows_own_panels_count_as_shell_panels() {
        assert!(is_shell_panel("SearchHost.exe"));
        assert!(is_shell_panel("startmenuexperiencehost.exe"));
        assert!(!is_shell_panel("explorer.exe"));
        assert!(!is_shell_panel(""));
    }

    #[test]
    fn with_non_activating_flags_preserves_existing_bits() {
        const WS_EX_TOPMOST_BIT: isize = 0x0000_0008;
        const WS_EX_TOOLWINDOW_BIT: u32 = 0x0000_0080;
        const WS_EX_NOACTIVATE_BIT: u32 = 0x0800_0000;

        let combined = with_non_activating_flags(
            WS_EX_TOPMOST_BIT,
            WS_EX_NOACTIVATE_BIT | WS_EX_TOOLWINDOW_BIT,
        );
        assert_ne!(combined & WS_EX_TOPMOST_BIT, 0);
        assert_ne!(combined & (WS_EX_NOACTIVATE_BIT as isize), 0);
        assert_ne!(combined & (WS_EX_TOOLWINDOW_BIT as isize), 0);
    }

    #[cfg(windows)]
    #[test]
    fn zero_hwnd_returns_invalid_input_error() {
        let err = set_window_non_activating(0).expect_err("zero HWND must fail");
        match err {
            PlatformError::InvalidInput(msg) => {
                assert!(msg.contains("non-zero"), "unexpected error message: {msg}");
            }
            other => panic!("expected PlatformError::InvalidInput, got {other:?}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn invalid_nonzero_hwnd_returns_os_error() {
        // A fabricated non-zero handle cannot correspond to a live Win32 window.
        let err = set_window_non_activating(0x0000_0000_DEAD_BEEF_isize)
            .expect_err("invalid HWND must return OS error");
        assert!(
            matches!(err, PlatformError::OsError { .. }),
            "expected PlatformError::OsError, got {err:?}"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_is_clean_noop() {
        assert!(set_window_non_activating(0).is_ok());
        assert!(set_window_non_activating(0x1234).is_ok());
    }

    #[test]
    fn overlay_window_contract_matches_a07_platform_matrix() {
        let win = overlay_window_contract_for("windows", None);
        assert_eq!(win.strategy, OverlayPlatformStrategy::Win32NoActivate);
        assert!(win.accepts_overlay_clicks);
        assert!(!win.embedded_fallback_recommended);

        let mac = overlay_window_contract_for("macos", None);
        assert_eq!(
            mac.strategy,
            OverlayPlatformStrategy::MacOsNonActivatingPanel
        );
        assert!(mac.accepts_overlay_clicks);
        assert_eq!(mac.macos_cover_level, Some(MACOS_SNAP_COVER_LEVEL));
        assert_eq!(mac.macos_parked_level, Some(MACOS_PARKED_OVERLAY_LEVEL));

        let x11 = overlay_window_contract_for("linux", Some(LinuxSessionKind::X11));
        assert_eq!(
            x11.strategy,
            OverlayPlatformStrategy::LinuxX11UtilityNoFocus
        );
        assert!(x11.accepts_overlay_clicks);
        assert_eq!(x11.x11_window_type, Some("_NET_WM_WINDOW_TYPE_UTILITY"));

        let wayland = overlay_window_contract_for("linux", Some(LinuxSessionKind::Wayland));
        assert_eq!(
            wayland.strategy,
            OverlayPlatformStrategy::LinuxWaylandEmbeddedOrLayerShell
        );
        assert!(!wayland.accepts_overlay_clicks);
        assert!(wayland.embedded_fallback_recommended);

        let hypr = overlay_window_contract_for("linux", Some(LinuxSessionKind::Hyprland));
        assert_eq!(
            hypr.strategy,
            OverlayPlatformStrategy::LinuxWaylandEmbeddedOrLayerShell
        );
        assert!(hypr.embedded_fallback_recommended);
    }

    #[test]
    fn apply_x11_non_activating_hints_sets_ewmh_properties_on_x11_and_skips_wayland() {
        use crate::command::MockCommandRunner;

        // Zero window ID rejected.
        let mock = MockCommandRunner::new()
            .with_env("DISPLAY", ":0")
            .with_tool("xprop");
        assert!(matches!(
            apply_x11_non_activating_hints(&mock, 0),
            Err(PlatformError::InvalidInput(_))
        ));

        // On X11 with xprop: sets _NET_WM_WINDOW_TYPE and _NET_WM_STATE.
        mock.push_ok("");
        mock.push_ok("");
        assert!(apply_x11_non_activating_hints(&mock, 0x3400003).unwrap());
        let calls = mock.recorded();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].program, "xprop");
        assert!(calls[0].args.contains(&"0x3400003".to_owned()));
        assert!(
            calls[0]
                .args
                .contains(&"_NET_WM_WINDOW_TYPE_UTILITY".to_owned())
        );
        assert!(calls[1].args.contains(&"_NET_WM_STATE".to_owned()));

        // On Wayland: cleanly returns Ok(false) without running xprop.
        let wl = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-0")
            .with_tool("xprop");
        assert!(!apply_x11_non_activating_hints(&wl, 0x1234).unwrap());
        assert!(wl.recorded().is_empty());

        // `set_window_non_activating_linux_with` handles zero/negative handles cleanly and dispatches on X11.
        assert!(!set_window_non_activating_linux_with(&mock, 0).unwrap());
        assert!(!set_window_non_activating_linux_with(&mock, -1).unwrap());
        mock.push_ok("");
        mock.push_ok("");
        assert!(set_window_non_activating_linux_with(&mock, 0x3400003).unwrap());
    }
}
