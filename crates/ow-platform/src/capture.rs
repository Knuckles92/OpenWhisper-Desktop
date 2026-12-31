//! Screen capture, monitor/window enumeration, and capture-exclusion abstractions for Snap
//! and Walkthroughs (`D:\coding\fiorivoce_cpp\src\ui_snap\`).
//!
//! Windows native calls live inside the isolated `#[cfg(windows)]` submodule with explicit
//! `// SAFETY:` invariants. Linux (`grim` + `hyprctl`/`swaymsg`, `import`/`scrot` + `xrandr`/`wmctrl`)
//! and macOS (`screencapture` + `osascript`/AppKit) backends run through [`CommandRunner`].
//! Deterministic unit tests use [`FakeScreenCapture`] and [`MockCommandRunner`], and live
//! desktop capture tests are marked `#[ignore = "interactive"]` per `AGENTS.md` Rule 5.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::command::{
    CommandOptions, CommandRunner, LinuxSessionKind, SystemCommandRunner, detect_linux_session,
    has_x11_display,
};
use crate::error::{PlatformError, PlatformResult};

/// Minimum compositor settle time (two frames at 60 Hz).
pub const MIN_SETTLE_MS: u32 = 34;
/// Hyprland/grim close-animation settle time.
pub const HYPRLAND_SETTLE_MS: u32 = 200;
/// macOS Cocoa translucent window settle time.
pub const MACOS_SETTLE_MS: u32 = 300;

/// Win32 `WDA_NONE` display affinity flag.
pub const WDA_NONE: u32 = 0x0;
/// Win32 `WDA_EXCLUDEFROMCAPTURE` display affinity flag (Windows 10 2004+).
pub const WDA_EXCLUDEFROMCAPTURE: u32 = 0x11;

/// Screen-space rectangle in virtual desktop pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CaptureRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl CaptureRect {
    #[must_use]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    #[must_use]
    pub const fn contains_point(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    /// Compute the overlapping rectangle, or `None` if disjoint.
    #[must_use]
    pub fn intersect(self, other: Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return None;
        }
        Some(Self {
            x: left,
            y: top,
            width: (right - left) as u32,
            height: (bottom - top) as u32,
        })
    }
}

/// Physical/logical monitor descriptor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    pub bounds: CaptureRect,
    pub work_area: CaptureRect,
    pub scale_factor: f64,
    pub refresh_hz: f64,
    pub is_primary: bool,
}

/// Top-level desktop window descriptor used for Snap window hit-testing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub handle: usize,
    pub title: String,
    pub bounds: CaptureRect,
    pub is_visible: bool,
    pub is_minimized: bool,
    pub is_cloaked: bool,
}

impl WindowInfo {
    /// Returns `true` if this window is visible on screen and eligible for Snap picking.
    #[must_use]
    pub const fn is_pickable(&self) -> bool {
        self.is_visible && !self.is_minimized && !self.is_cloaked && !self.bounds.is_empty()
    }
}

/// Captured RGBA8888 frame buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    /// Tightly packed RGBA8888 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

impl CapturedFrame {
    /// Expected byte length for `width * height * 4`.
    #[must_use]
    pub const fn expected_byte_len(&self) -> usize {
        (self.width as usize) * (self.height as usize) * 4
    }

    /// Read the `[R, G, B, A]` pixel at `(x, y)` in frame coordinates.
    #[must_use]
    pub fn pixel_at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let slice = self.rgba.get(idx..idx + 4)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }
}

/// Compute compositor settle delay after hiding overlay windows (`ui_snap/capture.h:settleMs`).
#[must_use]
pub fn settle_delay_ms(refresh_hz: f64, is_grim: bool, is_cocoa: bool) -> u32 {
    if is_grim {
        return HYPRLAND_SETTLE_MS;
    }
    if is_cocoa {
        return MACOS_SETTLE_MS;
    }
    if refresh_hz >= 24.0 && refresh_hz.is_finite() {
        let two_frames = (2000.0 / refresh_hz).ceil() as u32;
        two_frames.max(MIN_SETTLE_MS)
    } else {
        MIN_SETTLE_MS
    }
}

/// Optional-screen variant of [`settle_delay_ms`] matching `ui_qt/snap/capture.py::settle_ms`.
#[must_use]
pub fn settle_ms(refresh_hz: Option<f64>, is_grim: bool, is_cocoa: bool) -> u32 {
    settle_delay_ms(refresh_hz.unwrap_or(0.0), is_grim, is_cocoa)
}

/// Desktop capability snapshot consumed by [`uses_grim`] and [`snap_support`]
/// (`ui_qt/snap/support.py`, `A22-58`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapDesktopEnv {
    /// Python `sys.platform` style tag: `"win32"`, `"darwin"`, `"linux"`, etc.
    pub platform: String,
    pub hyprland: bool,
    pub has_grim: bool,
    pub wayland: bool,
    pub macos_capture_granted: bool,
}

/// Returns `true` when screen capture will go through `grim` (`Linux + Hyprland + grim on PATH`).
#[must_use]
pub fn uses_grim(env: &SnapDesktopEnv) -> bool {
    env.platform == "linux" && env.hyprland && env.has_grim
}

pub(crate) const MACOS_SCREEN_ACCESS: &str = "Screen capture requires Screen Recording permission for RustyWhisper. Enable it in System Settings → Privacy & Security → Screen & System Audio Recording, then reopen RustyWhisper.";

/// Evaluates whether screen capture is supported on `env` and returns `(supported, reason)`
/// (`ui_qt/snap/support.py::snap_support`, `A22-58`).
#[must_use]
pub fn snap_support(env: &SnapDesktopEnv) -> (bool, String) {
    match env.platform.as_str() {
        "win32" => (true, String::new()),
        "darwin" => {
            if env.macos_capture_granted {
                (true, String::new())
            } else {
                (false, MACOS_SCREEN_ACCESS.to_owned())
            }
        }
        "linux" => {
            if env.hyprland {
                if env.has_grim {
                    (true, String::new())
                } else {
                    (
                        false,
                        "Screen capture on Hyprland requires grim. Install grim and make sure it is on PATH."
                            .to_owned(),
                    )
                }
            } else if env.wayland {
                (
                    false,
                    "Screen capture is not supported on this Wayland compositor yet. Use X11 or Hyprland with grim."
                        .to_owned(),
                )
            } else {
                (true, String::new())
            }
        }
        _ => (
            false,
            "Screen capture is not supported on this platform.".to_owned(),
        ),
    }
}

/// Platform screen-capture and window-exclusion port.
pub trait ScreenCapturePort: Send + Sync {
    /// Enumerate connected monitors in virtual desktop coordinates.
    fn list_monitors(&self) -> PlatformResult<Vec<MonitorInfo>>;

    /// Enumerate top-level windows in Z-order (front-most first).
    fn list_windows(&self) -> PlatformResult<Vec<WindowInfo>>;

    /// Grab a rectangular region in virtual desktop coordinates as RGBA8888 pixels.
    fn grab_region(&self, rect: CaptureRect) -> PlatformResult<CapturedFrame>;

    /// Exclude or include a native window handle from desktop captures
    /// (`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` on Windows).
    /// Returns `Ok(true)` if the OS applied the exclusion, `Ok(false)` if unsupported.
    fn exclude_window_from_capture(
        &self,
        window_handle: usize,
        exclude: bool,
    ) -> PlatformResult<bool>;
}

// ---------------------------------------------------------------------------
// Deterministic Fake Screen Capture
// ---------------------------------------------------------------------------

/// Deterministic [`ScreenCapturePort`] fake returning synthetic multi-monitor layouts,
/// window lists, and coordinate-keyed RGBA frames for Snap and Walkthrough tests.
#[derive(Debug)]
pub struct FakeScreenCapture {
    monitors: Mutex<Vec<MonitorInfo>>,
    windows: Mutex<Vec<WindowInfo>>,
    excluded: Mutex<BTreeSet<usize>>,
    grab_history: Mutex<Vec<CaptureRect>>,
    next_grab_error: Mutex<Option<String>>,
    affinity_supported: bool,
}

impl Default for FakeScreenCapture {
    fn default() -> Self {
        Self::dual_monitor_default()
    }
}

impl FakeScreenCapture {
    /// Build a deterministic dual-monitor desktop layout (1920x1080 primary + 2560x1440 @ 1.5x).
    #[must_use]
    pub fn dual_monitor_default() -> Self {
        let monitors = vec![
            MonitorInfo {
                id: "display-1".to_owned(),
                name: r"\\.\DISPLAY1".to_owned(),
                bounds: CaptureRect::new(0, 0, 1920, 1080),
                work_area: CaptureRect::new(0, 0, 1920, 1040),
                scale_factor: 1.0,
                refresh_hz: 60.0,
                is_primary: true,
            },
            MonitorInfo {
                id: "display-2".to_owned(),
                name: r"\\.\DISPLAY2".to_owned(),
                bounds: CaptureRect::new(1920, 0, 2560, 1440),
                work_area: CaptureRect::new(1920, 0, 2560, 1400),
                scale_factor: 1.5,
                refresh_hz: 144.0,
                is_primary: false,
            },
        ];

        let windows = vec![
            WindowInfo {
                handle: 0x1001,
                title: "Visual Studio Code".to_owned(),
                bounds: CaptureRect::new(100, 80, 1280, 800),
                is_visible: true,
                is_minimized: false,
                is_cloaked: false,
            },
            WindowInfo {
                handle: 0x1002,
                title: "RustyWhisper Walkthrough Column".to_owned(),
                bounds: CaptureRect::new(1624, 0, 296, 1040),
                is_visible: true,
                is_minimized: false,
                is_cloaked: false,
            },
            WindowInfo {
                handle: 0x1003,
                title: "Minimized Notes".to_owned(),
                bounds: CaptureRect::new(200, 200, 640, 480),
                is_visible: true,
                is_minimized: true,
                is_cloaked: false,
            },
            WindowInfo {
                handle: 0x1004,
                title: "Cloaked Virtual Desktop App".to_owned(),
                bounds: CaptureRect::new(2000, 100, 1000, 700),
                is_visible: true,
                is_minimized: false,
                is_cloaked: true,
            },
        ];

        Self::with_layout(monitors, windows)
    }

    /// Construct with custom monitors and windows.
    #[must_use]
    pub fn with_layout(monitors: Vec<MonitorInfo>, windows: Vec<WindowInfo>) -> Self {
        Self {
            monitors: Mutex::new(monitors),
            windows: Mutex::new(windows),
            excluded: Mutex::new(BTreeSet::new()),
            grab_history: Mutex::new(Vec::new()),
            next_grab_error: Mutex::new(None),
            affinity_supported: true,
        }
    }

    /// Simulate a display change without touching the host desktop.
    pub fn set_monitors(&self, monitors: Vec<MonitorInfo>) {
        *self.monitors.lock().expect("fake monitor list") = monitors;
    }

    /// Toggle whether `exclude_window_from_capture` reports OS support.
    #[must_use]
    pub fn with_affinity_supported(mut self, supported: bool) -> Self {
        self.affinity_supported = supported;
        self
    }

    /// Inject a one-shot error for the next [`Self::grab_region`] call.
    pub fn fail_next_grab(&self, message: impl Into<String>) {
        *self
            .next_grab_error
            .lock()
            .expect("fake capture error lock") = Some(message.into());
    }

    /// Check whether `window_handle` is currently excluded from capture.
    #[must_use]
    pub fn is_excluded(&self, window_handle: usize) -> bool {
        self.excluded
            .lock()
            .expect("fake capture excluded lock")
            .contains(&window_handle)
    }

    /// Inspect all captured regions requested so far.
    #[must_use]
    pub fn grab_history(&self) -> Vec<CaptureRect> {
        self.grab_history
            .lock()
            .expect("fake capture history lock")
            .clone()
    }

    /// Deterministic RGBA pixel for virtual desktop coordinate `(px, py)` and monitor index.
    #[must_use]
    pub fn synthetic_pixel(px: i32, py: i32, monitor_idx: u8) -> [u8; 4] {
        let r = (px.rem_euclid(256)) as u8;
        let g = (py.rem_euclid(256)) as u8;
        let b = monitor_idx.wrapping_mul(53).wrapping_add(31);
        [r, g, b, 255]
    }
}

impl ScreenCapturePort for FakeScreenCapture {
    fn list_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
        Ok(self
            .monitors
            .lock()
            .expect("fake capture monitors lock")
            .clone())
    }

    fn list_windows(&self) -> PlatformResult<Vec<WindowInfo>> {
        Ok(self
            .windows
            .lock()
            .expect("fake capture windows lock")
            .clone())
    }

    fn grab_region(&self, rect: CaptureRect) -> PlatformResult<CapturedFrame> {
        if let Some(err) = self
            .next_grab_error
            .lock()
            .expect("fake capture error lock")
            .take()
        {
            return Err(PlatformError::Capture(err));
        }
        if rect.is_empty() {
            return Err(PlatformError::InvalidInput(
                "capture region width and height must be non-zero".to_owned(),
            ));
        }

        self.grab_history
            .lock()
            .expect("fake capture history lock")
            .push(rect);

        let monitors = self.monitors.lock().expect("fake capture monitors lock");
        let (monitor_idx, scale_factor) = monitors
            .iter()
            .enumerate()
            .find(|(_, m)| m.bounds.contains_point(rect.x, rect.y))
            .map(|(i, m)| ((i + 1) as u8, m.scale_factor))
            .unwrap_or((0, 1.0));
        drop(monitors);

        let total = (rect.width as usize)
            .checked_mul(rect.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| {
                PlatformError::Capture("capture region dimensions overflow".to_owned())
            })?;

        let mut rgba = Vec::with_capacity(total);
        for dy in 0..rect.height {
            let py = rect.y.saturating_add(dy as i32);
            for dx in 0..rect.width {
                let px = rect.x.saturating_add(dx as i32);
                rgba.extend_from_slice(&Self::synthetic_pixel(px, py, monitor_idx));
            }
        }

        Ok(CapturedFrame {
            width: rect.width,
            height: rect.height,
            scale_factor,
            rgba,
        })
    }

    fn exclude_window_from_capture(
        &self,
        window_handle: usize,
        exclude: bool,
    ) -> PlatformResult<bool> {
        if window_handle == 0 {
            return Err(PlatformError::InvalidInput(
                "window handle cannot be zero".to_owned(),
            ));
        }
        if !self.affinity_supported {
            return Ok(false);
        }
        let mut set = self.excluded.lock().expect("fake capture excluded lock");
        if exclude {
            set.insert(window_handle);
        } else {
            set.remove(&window_handle);
        }
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// Production Windows Screen Capture Backend
// ---------------------------------------------------------------------------

/// Windows screen capture backend backed by GDI (`BitBlt` + `GetDIBits`), DWM window
/// bounds/cloaking queries, and `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`.
#[derive(Debug, Default)]
pub struct WindowsScreenCapture {
    excluded_handles: Mutex<BTreeSet<usize>>,
}

impl WindowsScreenCapture {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `window_handle` was successfully excluded via this instance.
    #[must_use]
    pub fn is_handle_excluded(&self, window_handle: usize) -> bool {
        self.excluded_handles
            .lock()
            .expect("excluded handles lock")
            .contains(&window_handle)
    }
}

impl ScreenCapturePort for WindowsScreenCapture {
    fn list_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
        #[cfg(windows)]
        {
            win32::list_monitors()
        }
        #[cfg(not(windows))]
        {
            Err(PlatformError::Unavailable(
                "WindowsScreenCapture is only available on Windows".to_owned(),
            ))
        }
    }

    fn list_windows(&self) -> PlatformResult<Vec<WindowInfo>> {
        #[cfg(windows)]
        {
            win32::list_windows()
        }
        #[cfg(not(windows))]
        {
            Err(PlatformError::Unavailable(
                "WindowsScreenCapture is only available on Windows".to_owned(),
            ))
        }
    }

    fn grab_region(&self, rect: CaptureRect) -> PlatformResult<CapturedFrame> {
        if rect.is_empty() {
            return Err(PlatformError::InvalidInput(
                "capture region width and height must be non-zero".to_owned(),
            ));
        }
        #[cfg(windows)]
        {
            win32::grab_region(rect)
        }
        #[cfg(not(windows))]
        {
            let _ = rect;
            Err(PlatformError::Unavailable(
                "WindowsScreenCapture is only available on Windows".to_owned(),
            ))
        }
    }

    fn exclude_window_from_capture(
        &self,
        window_handle: usize,
        exclude: bool,
    ) -> PlatformResult<bool> {
        if window_handle == 0 {
            return Err(PlatformError::InvalidInput(
                "window handle cannot be zero".to_owned(),
            ));
        }
        #[cfg(windows)]
        {
            let applied = win32::set_window_display_affinity(window_handle, exclude)?;
            if applied {
                let mut set = self.excluded_handles.lock().expect("excluded handles lock");
                if exclude {
                    set.insert(window_handle);
                } else {
                    set.remove(&window_handle);
                }
            }
            Ok(applied)
        }
        #[cfg(not(windows))]
        {
            let _ = exclude;
            Ok(false)
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32 {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
        DEVMODEW, DIB_RGB_COLORS, DeleteDC, DeleteObject, ENUM_CURRENT_SETTINGS,
        EnumDisplayMonitors, EnumDisplaySettingsW, GetDC, GetDIBits, GetDeviceCaps,
        GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, LOGPIXELSX, MONITORINFOEXW, ReleaseDC, SRCCOPY,
        SelectObject,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowTextW, IsIconic, IsWindowVisible,
        SetWindowDisplayAffinity,
    };
    use windows_sys::core::BOOL;

    use super::{
        CaptureRect, CapturedFrame, MonitorInfo, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WindowInfo,
    };
    use crate::error::{PlatformError, PlatformResult};

    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    const DWMWA_CLOAKED: u32 = 14;
    const MONITORINFOF_PRIMARY: u32 = 1;

    pub fn set_window_display_affinity(
        window_handle: usize,
        exclude: bool,
    ) -> PlatformResult<bool> {
        let hwnd = window_handle as HWND;
        let affinity = if exclude {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        // SAFETY: `hwnd` is a caller-supplied top-level window handle; Windows validates it and
        // returns FALSE (0) without UB if invalid or unsupported on older OS versions.
        let ok = unsafe { SetWindowDisplayAffinity(hwnd, affinity) };
        Ok(ok != 0)
    }

    pub fn list_monitors() -> PlatformResult<Vec<MonitorInfo>> {
        let mut monitors: Vec<MonitorInfo> = Vec::new();
        // SAFETY: Passing a valid pointer to `monitors` as `LPARAM` for the synchronous
        // `EnumDisplayMonitors` callback; the pointer stays valid for the duration of the call.
        unsafe extern "system" fn enum_proc(
            hmon: HMONITOR,
            _hdc: HDC,
            _rect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            // SAFETY: `lparam` was constructed from `&mut monitors` in `list_monitors`.
            let out = unsafe { &mut *(lparam as *mut Vec<MonitorInfo>) };
            // SAFETY: Zeroing `MONITORINFOEXW` and setting `cbSize` is required by Win32.
            let mut info: MONITORINFOEXW = unsafe { zeroed() };
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            // SAFETY: `hmon` is provided by `EnumDisplayMonitors` and `info` has valid `cbSize`.
            if unsafe { GetMonitorInfoW(hmon, (&raw mut info.monitorInfo)) } != 0 {
                let raw_name = &info.szDevice;
                let nul_pos = raw_name
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(raw_name.len());
                let name = String::from_utf16_lossy(&raw_name[..nul_pos]);
                let rc = info.monitorInfo.rcMonitor;
                let wk = info.monitorInfo.rcWork;
                let bounds = CaptureRect::new(
                    rc.left,
                    rc.top,
                    (rc.right - rc.left).max(0) as u32,
                    (rc.bottom - rc.top).max(0) as u32,
                );
                let work_area = CaptureRect::new(
                    wk.left,
                    wk.top,
                    (wk.right - wk.left).max(0) as u32,
                    (wk.bottom - wk.top).max(0) as u32,
                );

                // Query refresh rate and physical pixel mode via `EnumDisplaySettingsW`.
                // SAFETY: Zeroing `DEVMODEW` and setting `dmSize` is required by Win32.
                let mut dev_mode: DEVMODEW = unsafe { zeroed() };
                dev_mode.dmSize = size_of::<DEVMODEW>() as u16;
                let mut refresh_hz = 60.0_f64;
                let mut scale_factor = 1.0_f64;
                // SAFETY: `info.szDevice` is a NUL-terminated UTF-16 device name populated by
                // `GetMonitorInfoW`, and `dev_mode` has valid `dmSize`.
                if unsafe {
                    EnumDisplaySettingsW(
                        info.szDevice.as_ptr(),
                        ENUM_CURRENT_SETTINGS,
                        &raw mut dev_mode,
                    )
                } != 0
                {
                    if dev_mode.dmDisplayFrequency >= 24 {
                        refresh_hz = f64::from(dev_mode.dmDisplayFrequency);
                    }
                    if bounds.width > 0 && dev_mode.dmPelsWidth > 0 {
                        let ratio = f64::from(dev_mode.dmPelsWidth) / f64::from(bounds.width);
                        if (0.5..=8.0).contains(&ratio) {
                            scale_factor = ratio;
                        }
                    }
                }
                // The virtual desktop uses physical coordinates in Tauri. The
                // system GDI DPI can differ from this monitor's effective DPI.
                let (mut dpi_x, mut dpi_y) = (0, 0);
                // SAFETY: EnumDisplayMonitors supplied hmon for this callback.
                // Both output pointers refer to writable local variables.
                let dpi_result =
                    unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
                if dpi_result >= 0 && (48..=768).contains(&dpi_x) {
                    scale_factor = f64::from(dpi_x) / 96.;
                } else if (scale_factor - 1.0).abs() < f64::EPSILON {
                    // SAFETY: `GetDC(NULL)` returns the screen DC, released via `ReleaseDC`.
                    let screen_dc = unsafe { GetDC(ptr::null_mut()) };
                    if !screen_dc.is_null() {
                        // SAFETY: `screen_dc` is a valid screen DC.
                        let dpi_x = unsafe { GetDeviceCaps(screen_dc, LOGPIXELSX as i32) };
                        // SAFETY: Balancing `GetDC(NULL)`.
                        unsafe { ReleaseDC(ptr::null_mut(), screen_dc) };
                        if dpi_x >= 48 {
                            scale_factor = f64::from(dpi_x) / 96.0;
                        }
                    }
                }

                let id = format!("monitor-{}", out.len() + 1);
                out.push(MonitorInfo {
                    id,
                    name,
                    bounds,
                    work_area,
                    scale_factor,
                    refresh_hz,
                    is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                });
            }
            1
        }

        // SAFETY: `EnumDisplayMonitors` invokes `enum_proc` synchronously on this thread.
        let ok = unsafe {
            EnumDisplayMonitors(
                ptr::null_mut(),
                ptr::null(),
                Some(enum_proc),
                (&raw mut monitors) as LPARAM,
            )
        };
        if ok == 0 {
            return Err(PlatformError::Capture(
                "EnumDisplayMonitors failed".to_owned(),
            ));
        }
        Ok(monitors)
    }

    pub fn list_windows() -> PlatformResult<Vec<WindowInfo>> {
        let mut windows: Vec<WindowInfo> = Vec::new();
        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` was constructed from `&mut windows` in `list_windows`.
            let out = unsafe { &mut *(lparam as *mut Vec<WindowInfo>) };
            // SAFETY: Win32 window state queries on a handle supplied by `EnumWindows`.
            let is_visible = unsafe { IsWindowVisible(hwnd) } != 0;
            // SAFETY: Same as above.
            let is_minimized = unsafe { IsIconic(hwnd) } != 0;

            let mut cloaked: u32 = 0;
            // SAFETY: `cloaked` has size `sizeof::<u32>()` matching `DWMWA_CLOAKED`.
            let hr_cloak = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED,
                    (&raw mut cloaked).cast::<c_void>(),
                    size_of::<u32>() as u32,
                )
            };
            let is_cloaked = hr_cloak == 0 && cloaked != 0;

            let mut rect: RECT = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: `rect` has size `sizeof::<RECT>()` matching `DWMWA_EXTENDED_FRAME_BOUNDS`.
            let hr_frame = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_EXTENDED_FRAME_BOUNDS,
                    (&raw mut rect).cast::<c_void>(),
                    size_of::<RECT>() as u32,
                )
            };
            if hr_frame != 0 {
                // SAFETY: Fallback to `GetWindowRect` when DWM extended bounds are unavailable.
                let _ = unsafe { GetWindowRect(hwnd, &raw mut rect) };
            }

            let mut title_buf = [0u16; 256];
            // SAFETY: `title_buf` has capacity 256 UTF-16 code units.
            let len =
                unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32) };
            let title = if len > 0 {
                String::from_utf16_lossy(&title_buf[..len as usize])
            } else {
                String::new()
            };

            let bounds = CaptureRect::new(
                rect.left,
                rect.top,
                (rect.right - rect.left).max(0) as u32,
                (rect.bottom - rect.top).max(0) as u32,
            );

            out.push(WindowInfo {
                handle: hwnd as usize,
                title,
                bounds,
                is_visible,
                is_minimized,
                is_cloaked,
            });
            1
        }

        // SAFETY: `EnumWindows` invokes `enum_proc` synchronously on this thread.
        let ok = unsafe { EnumWindows(Some(enum_proc), (&raw mut windows) as LPARAM) };
        if ok == 0 {
            return Err(PlatformError::Capture("EnumWindows failed".to_owned()));
        }
        Ok(windows)
    }

    pub fn grab_region(rect: CaptureRect) -> PlatformResult<CapturedFrame> {
        let width = i32::try_from(rect.width)
            .map_err(|_| PlatformError::InvalidInput("capture width too large".to_owned()))?;
        let height = i32::try_from(rect.height)
            .map_err(|_| PlatformError::InvalidInput("capture height too large".to_owned()))?;

        // SAFETY: `GetDC(null)` acquires the virtual desktop screen device context.
        let screen_dc = unsafe { GetDC(ptr::null_mut()) };
        if screen_dc.is_null() {
            return Err(PlatformError::Capture(
                "GetDC(NULL) returned null screen DC".to_owned(),
            ));
        }

        // SAFETY: `screen_dc` is a valid device context.
        let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
        if mem_dc.is_null() {
            // SAFETY: Releasing `screen_dc` acquired above.
            unsafe { ReleaseDC(ptr::null_mut(), screen_dc) };
            return Err(PlatformError::Capture(
                "CreateCompatibleDC failed".to_owned(),
            ));
        }

        // SAFETY: Creating a bitmap compatible with `screen_dc` of positive dimensions.
        let bitmap = unsafe { CreateCompatibleBitmap(screen_dc, width, height) };
        if bitmap.is_null() {
            // SAFETY: Cleaning up GDI resources allocated above.
            unsafe {
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
            }
            return Err(PlatformError::Capture(
                "CreateCompatibleBitmap failed".to_owned(),
            ));
        }

        // SAFETY: Selecting `bitmap` into `mem_dc` for `BitBlt`.
        let old_obj: HGDIOBJ = unsafe { SelectObject(mem_dc, bitmap) };

        // SAFETY: Copying `(rect.x, rect.y, width, height)` from virtual screen DC into `mem_dc`.
        let blt_ok = unsafe {
            BitBlt(
                mem_dc, 0, 0, width, height, screen_dc, rect.x, rect.y, SRCCOPY,
            )
        };

        let mut rgba = vec![0u8; (rect.width as usize) * (rect.height as usize) * 4];
        let mut dib_ok = 0i32;

        if blt_ok != 0 {
            let mut bmi: BITMAPINFO = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Negative height requests a top-down DIB.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                // SAFETY: Zero-initialized `RGBQUAD` placeholder entry for 32-bit `BI_RGB`.
                bmiColors: [unsafe { zeroed() }],
            };

            // SAFETY: `rgba` has exact capacity `width * height * 4` bytes matching 32-bit BI_RGB.
            dib_ok = unsafe {
                GetDIBits(
                    mem_dc,
                    bitmap,
                    0,
                    rect.height,
                    rgba.as_mut_ptr().cast::<c_void>(),
                    &raw mut bmi,
                    DIB_RGB_COLORS,
                )
            };
        }

        // SAFETY: Restoring previous GDI object and releasing all handles unconditionally.
        unsafe {
            SelectObject(mem_dc, old_obj);
            DeleteObject(bitmap);
            DeleteDC(mem_dc);
            ReleaseDC(ptr::null_mut(), screen_dc);
        }

        if blt_ok == 0 || dib_ok == 0 {
            return Err(PlatformError::Capture(
                "GDI BitBlt/GetDIBits failed to capture region".to_owned(),
            ));
        }

        // Convert BGRA (Windows DIB order) to RGBA with opaque alpha.
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }

        Ok(CapturedFrame {
            width: rect.width,
            height: rect.height,
            scale_factor: 1.0,
            rgba,
        })
    }
}

// ---------------------------------------------------------------------------
// Portable Image Decoders (PPM P6 & Uncompressed 24/32-bit BMP)
// ---------------------------------------------------------------------------

/// Timeout for `grim` captures on Wayland/Hyprland (matches A22-57: 2 s).
pub const GRIM_CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);

static TEMP_CAPTURE_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempCaptureFile {
    path: PathBuf,
}

impl TempCaptureFile {
    fn new(prefix: &str, ext: &str) -> Self {
        let seq = TEMP_CAPTURE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("{prefix}-{pid}-{seq}.{ext}"));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempCaptureFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Decodes a binary PPM (`P6`) image buffer (as emitted by `grim -t ppm` or ImageMagick
/// `import ... ppm:-`) into tightly packed RGBA8888 pixels.
pub fn decode_ppm_p6(bytes: &[u8], scale_factor: f64) -> PlatformResult<CapturedFrame> {
    let mut idx = 0usize;
    let next_token = |pos: &mut usize| -> Option<&[u8]> {
        while *pos < bytes.len() {
            let b = bytes[*pos];
            if b == b'#' {
                while *pos < bytes.len() && bytes[*pos] != b'\n' {
                    *pos += 1;
                }
            } else if b.is_ascii_whitespace() {
                *pos += 1;
            } else {
                break;
            }
        }
        let start = *pos;
        while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() && bytes[*pos] != b'#' {
            *pos += 1;
        }
        if *pos > start {
            Some(&bytes[start..*pos])
        } else {
            None
        }
    };

    let magic = next_token(&mut idx)
        .ok_or_else(|| PlatformError::Capture("empty PPM image stream".to_owned()))?;
    if magic != b"P6" {
        return Err(PlatformError::Capture(format!(
            "unsupported PPM magic (expected P6, got '{}')",
            String::from_utf8_lossy(magic)
        )));
    }

    let parse_u32 = |tok: Option<&[u8]>, label: &str| -> PlatformResult<u32> {
        let raw = tok.ok_or_else(|| PlatformError::Capture(format!("missing PPM {label}")))?;
        std::str::from_utf8(raw)
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| PlatformError::Capture(format!("invalid PPM {label}")))
    };

    let width = parse_u32(next_token(&mut idx), "width")?;
    let height = parse_u32(next_token(&mut idx), "height")?;
    let maxval = parse_u32(next_token(&mut idx), "maxval")?;
    if width == 0 || height == 0 {
        return Err(PlatformError::Capture(
            "PPM image has zero width or height".to_owned(),
        ));
    }
    if maxval != 255 {
        return Err(PlatformError::Capture(format!(
            "unsupported PPM maxval {maxval} (expected 255)"
        )));
    }
    // Exactly one whitespace byte separates the header from raw RGB pixel bytes.
    if idx >= bytes.len() || !bytes[idx].is_ascii_whitespace() {
        return Err(PlatformError::Capture(
            "malformed PPM header terminator".to_owned(),
        ));
    }
    idx += 1;

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| PlatformError::Capture("PPM dimensions overflow".to_owned()))?;
    let expected_rgb = pixel_count
        .checked_mul(3)
        .ok_or_else(|| PlatformError::Capture("PPM byte size overflow".to_owned()))?;
    let rgb = bytes
        .get(idx..idx + expected_rgb)
        .ok_or_else(|| PlatformError::Capture("truncated PPM pixel payload".to_owned()))?;

    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for px in rgb.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    Ok(CapturedFrame {
        width,
        height,
        scale_factor,
        rgba,
    })
}

/// Decodes an uncompressed 24-bit BGR or 32-bit BGRA BMP image (as emitted by macOS
/// `screencapture -t bmp` or Linux `scrot ... .bmp`) into tightly packed RGBA8888 pixels.
pub fn decode_bmp(bytes: &[u8], scale_factor: f64) -> PlatformResult<CapturedFrame> {
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return Err(PlatformError::Capture(
            "invalid BMP header (expected 'BM')".to_owned(),
        ));
    }
    let pixel_offset = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    if dib_size < 40 {
        return Err(PlatformError::Capture(format!(
            "unsupported BMP DIB header size {dib_size}"
        )));
    }
    let raw_width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let raw_height = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
    let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);

    if raw_width <= 0 || raw_height == 0 {
        return Err(PlatformError::Capture(
            "BMP image has invalid dimensions".to_owned(),
        ));
    }
    // BI_RGB (0) and BI_BITFIELDS (3, common for 32-bit BGRA macOS BMPs) are supported.
    if compression != 0 && !(compression == 3 && bpp == 32) {
        return Err(PlatformError::Capture(format!(
            "unsupported BMP compression {compression} (bpp={bpp})"
        )));
    }
    if bpp != 24 && bpp != 32 {
        return Err(PlatformError::Capture(format!(
            "unsupported BMP bit depth {bpp} (expected 24 or 32)"
        )));
    }

    let width = raw_width as u32;
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs();
    let bytes_per_pixel = usize::from(bpp / 8);
    let unpadded_row = (width as usize)
        .checked_mul(bytes_per_pixel)
        .ok_or_else(|| PlatformError::Capture("BMP row stride overflow".to_owned()))?;
    let row_stride = (unpadded_row + 3) & !3;
    let total_src = row_stride
        .checked_mul(height as usize)
        .ok_or_else(|| PlatformError::Capture("BMP payload size overflow".to_owned()))?;
    let src = bytes
        .get(pixel_offset..pixel_offset + total_src)
        .ok_or_else(|| PlatformError::Capture("truncated BMP pixel payload".to_owned()))?;

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| PlatformError::Capture("BMP pixel count overflow".to_owned()))?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for y in 0..(height as usize) {
        let src_y = if top_down {
            y
        } else {
            (height as usize) - 1 - y
        };
        let row = &src[src_y * row_stride..src_y * row_stride + unpadded_row];
        for px in row.chunks_exact(bytes_per_pixel) {
            let b = px[0];
            let g = px[1];
            let r = px[2];
            let a = if bytes_per_pixel == 4 && px[3] != 0 {
                px[3]
            } else {
                255
            };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }

    Ok(CapturedFrame {
        width,
        height,
        scale_factor,
        rgba,
    })
}

// ---------------------------------------------------------------------------
// Linux Monitor / Window Parsers & ScreenCapturePort Implementation
// ---------------------------------------------------------------------------

/// Parses `hyprctl monitors -j` JSON output into [`MonitorInfo`] descriptors.
pub fn parse_hyprland_monitors(json_text: &str) -> PlatformResult<Vec<MonitorInfo>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(json_text.trim())
        .map_err(|err| PlatformError::Capture(format!("invalid hyprctl monitors JSON: {err}")))?;
    let mut monitors = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let id = item
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .map_or_else(|| format!("hypr-{}", idx + 1), |n| format!("hypr-{n}"));
        let x = item
            .get("x")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let y = item
            .get("y")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let width = item
            .get("width")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let height = item
            .get("height")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let scale = item
            .get("scale")
            .and_then(serde_json::Value::as_f64)
            .filter(|v| *v > 0.0 && v.is_finite())
            .unwrap_or(1.0);
        let refresh = item
            .get("refreshRate")
            .and_then(serde_json::Value::as_f64)
            .filter(|v| *v > 0.0 && v.is_finite())
            .unwrap_or(60.0);
        let focused = item
            .get("focused")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let bounds = CaptureRect::new(x, y, width, height);
        let work_area = if let Some(res) =
            item.get("reserved").and_then(serde_json::Value::as_array)
            && res.len() == 4
        {
            let left = res[0].as_u64().unwrap_or(0) as u32;
            let top = res[1].as_u64().unwrap_or(0) as u32;
            let right = res[2].as_u64().unwrap_or(0) as u32;
            let bottom = res[3].as_u64().unwrap_or(0) as u32;
            CaptureRect::new(
                x.saturating_add(left as i32),
                y.saturating_add(top as i32),
                width.saturating_sub(left.saturating_add(right)),
                height.saturating_sub(top.saturating_add(bottom)),
            )
        } else {
            bounds
        };

        monitors.push(MonitorInfo {
            id,
            name,
            bounds,
            work_area,
            scale_factor: scale,
            refresh_hz: refresh,
            is_primary: focused,
        });
    }
    if !monitors.is_empty() && !monitors.iter().any(|m| m.is_primary) {
        monitors[0].is_primary = true;
    }
    Ok(monitors)
}

/// Parses `hyprctl clients -j` JSON output into [`WindowInfo`] descriptors.
pub fn parse_hyprland_clients(json_text: &str) -> PlatformResult<Vec<WindowInfo>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(json_text.trim())
        .map_err(|err| PlatformError::Capture(format!("invalid hyprctl clients JSON: {err}")))?;
    let mut windows = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let handle = item
            .get("address")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok())
            .unwrap_or(idx + 1);
        let title = item
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        let at = item.get("at").and_then(serde_json::Value::as_array);
        let size = item.get("size").and_then(serde_json::Value::as_array);
        let x = at
            .and_then(|a| a.first())
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let y = at
            .and_then(|a| a.get(1))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let w = size
            .and_then(|a| a.first())
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let h = size
            .and_then(|a| a.get(1))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let mapped = item
            .get("mapped")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let hidden = item
            .get("hidden")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        windows.push(WindowInfo {
            handle,
            title,
            bounds: CaptureRect::new(x, y, w, h),
            is_visible: mapped && !hidden,
            is_minimized: hidden,
            is_cloaked: !mapped,
        });
    }
    Ok(windows)
}

/// Parses `swaymsg -t get_outputs` JSON output into [`MonitorInfo`] descriptors.
pub fn parse_sway_outputs(json_text: &str) -> PlatformResult<Vec<MonitorInfo>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(json_text.trim())
        .map_err(|err| PlatformError::Capture(format!("invalid swaymsg outputs JSON: {err}")))?;
    let mut monitors = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        if item.get("active").and_then(serde_json::Value::as_bool) == Some(false) {
            continue;
        }
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let rect = item.get("rect");
        let x = rect
            .and_then(|r| r.get("x"))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let y = rect
            .and_then(|r| r.get("y"))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let w = rect
            .and_then(|r| r.get("width"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let h = rect
            .and_then(|r| r.get("height"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let scale = item
            .get("scale")
            .and_then(serde_json::Value::as_f64)
            .filter(|v| *v > 0.0 && v.is_finite())
            .unwrap_or(1.0);
        // Sway reports `current_mode.refresh` in millihertz (e.g. 60000 = 60.0 Hz).
        let refresh = item
            .get("current_mode")
            .and_then(|m| m.get("refresh"))
            .and_then(serde_json::Value::as_f64)
            .map(|mhz| if mhz > 1000.0 { mhz / 1000.0 } else { mhz })
            .filter(|v| *v > 0.0 && v.is_finite())
            .unwrap_or(60.0);
        let focused = item
            .get("focused")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let bounds = CaptureRect::new(x, y, w, h);
        monitors.push(MonitorInfo {
            id: format!("sway-{}", idx + 1),
            name,
            bounds,
            work_area: bounds,
            scale_factor: scale,
            refresh_hz: refresh,
            is_primary: focused,
        });
    }
    if !monitors.is_empty() && !monitors.iter().any(|m| m.is_primary) {
        monitors[0].is_primary = true;
    }
    Ok(monitors)
}

fn collect_sway_windows(node: &serde_json::Value, out: &mut Vec<WindowInfo>) {
    let is_window = node
        .get("pid")
        .and_then(serde_json::Value::as_i64)
        .is_some()
        || node
            .get("app_id")
            .and_then(serde_json::Value::as_str)
            .is_some()
        || node
            .get("window")
            .and_then(serde_json::Value::as_i64)
            .is_some();
    if is_window {
        let handle = node
            .get("id")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as usize;
        let title = node
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        let rect = node.get("rect");
        let x = rect
            .and_then(|r| r.get("x"))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let y = rect
            .and_then(|r| r.get("y"))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let w = rect
            .and_then(|r| r.get("width"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let h = rect
            .and_then(|r| r.get("height"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let visible = node
            .get("visible")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        out.push(WindowInfo {
            handle,
            title,
            bounds: CaptureRect::new(x, y, w, h),
            is_visible: visible,
            is_minimized: !visible,
            is_cloaked: false,
        });
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(serde_json::Value::as_array) {
            for child in children {
                collect_sway_windows(child, out);
            }
        }
    }
}

/// Parses `swaymsg -t get_tree` JSON output into [`WindowInfo`] descriptors.
pub fn parse_sway_tree_windows(json_text: &str) -> PlatformResult<Vec<WindowInfo>> {
    let root: serde_json::Value = serde_json::from_str(json_text.trim())
        .map_err(|err| PlatformError::Capture(format!("invalid swaymsg tree JSON: {err}")))?;
    let mut windows = Vec::new();
    collect_sway_windows(&root, &mut windows);
    Ok(windows)
}

/// Parses an X11 geometry token like `2560x1440+0+0` or `1920x1080-1920+0`.
fn parse_xrandr_geometry(token: &str) -> Option<CaptureRect> {
    let (w_str, rest) = token.split_once('x')?;
    let width = w_str.parse::<u32>().ok()?;
    let x_sign_idx = rest.find(['+', '-'])?;
    let height = rest[..x_sign_idx].parse::<u32>().ok()?;
    let coords = &rest[x_sign_idx..];
    let y_sign_rel = coords[1..].find(['+', '-'])?;
    let y_sign_idx = 1 + y_sign_rel;
    let x = coords[..y_sign_idx].parse::<i32>().ok()?;
    let y = coords[y_sign_idx..].parse::<i32>().ok()?;
    Some(CaptureRect::new(x, y, width, height))
}

/// Parses `xrandr --query` stdout into [`MonitorInfo`] descriptors (including refresh rates).
#[must_use]
pub fn parse_xrandr_monitors(stdout: &str) -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    for line in stdout.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            let mut parts = line.split_whitespace();
            let Some(name) = parts.next() else {
                continue;
            };
            let Some(status) = parts.next() else {
                continue;
            };
            if status != "connected" {
                continue;
            }
            let mut is_primary = false;
            let mut geometry = None;
            for tok in parts {
                if tok == "primary" {
                    is_primary = true;
                } else if geometry.is_none()
                    && let Some(rect) = parse_xrandr_geometry(tok)
                {
                    geometry = Some(rect);
                }
            }
            if let Some(bounds) = geometry {
                let id = format!("xrandr-{}", monitors.len() + 1);
                monitors.push(MonitorInfo {
                    id,
                    name: name.to_owned(),
                    bounds,
                    work_area: bounds,
                    scale_factor: 1.0,
                    refresh_hz: 60.0,
                    is_primary,
                });
            }
        } else if let Some(current) = monitors.last_mut() {
            // Mode line: `   2560x1440    143.91*+  60.00`
            for tok in line.split_whitespace().skip(1) {
                if tok.contains('*') {
                    let numeric = tok.trim_end_matches(['*', '+']);
                    if let Ok(hz) = numeric.parse::<f64>()
                        && hz > 0.0
                        && hz.is_finite()
                    {
                        current.refresh_hz = hz;
                    }
                    break;
                }
            }
        }
    }
    if !monitors.is_empty() && !monitors.iter().any(|m| m.is_primary) {
        monitors[0].is_primary = true;
    }
    monitors
}

/// Parses `wmctrl -lG` stdout into [`WindowInfo`] descriptors.
#[must_use]
pub fn parse_wmctrl_windows(stdout: &str) -> Vec<WindowInfo> {
    let mut windows = Vec::new();
    for line in stdout.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 7 {
            continue;
        }
        let Ok(handle) = usize::from_str_radix(tokens[0].trim_start_matches("0x"), 16) else {
            continue;
        };
        let desktop = tokens[1].parse::<i32>().unwrap_or(0);
        let Ok(x) = tokens[2].parse::<i32>() else {
            continue;
        };
        let Ok(y) = tokens[3].parse::<i32>() else {
            continue;
        };
        let Ok(width) = tokens[4].parse::<u32>() else {
            continue;
        };
        let Ok(height) = tokens[5].parse::<u32>() else {
            continue;
        };
        // Skip `tokens[6]` (hostname); remaining text is window title.
        let title = if tokens.len() > 7 {
            tokens[7..].join(" ")
        } else {
            String::new()
        };
        windows.push(WindowInfo {
            handle,
            title,
            bounds: CaptureRect::new(x, y, width, height),
            is_visible: desktop >= -1,
            is_minimized: false,
            is_cloaked: false,
        });
    }
    windows
}

/// Linux screen capture implementation supporting Wayland/Hyprland (`grim` + `hyprctl`/`swaymsg`)
/// and X11 (`import`/`scrot` + `xrandr`/`wmctrl`) through an injectable [`CommandRunner`].
#[derive(Debug)]
pub struct LinuxScreenCapture<R: CommandRunner> {
    runner: R,
}

impl LinuxScreenCapture<SystemCommandRunner> {
    /// Creates a production Linux screen capture backend using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        Self::new(SystemCommandRunner::new())
    }
}

impl<R: CommandRunner> LinuxScreenCapture<R> {
    /// Creates a Linux screen capture backend backed by an injectable [`CommandRunner`].
    #[must_use]
    pub fn new(runner: R) -> Self {
        Self { runner }
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }

    fn grab_with_grim(&self, rect: CaptureRect) -> PlatformResult<CapturedFrame> {
        let geom = format!("{},{} {}x{}", rect.x, rect.y, rect.width, rect.height);
        let out = self
            .runner
            .run_with_options(
                "grim",
                &["-t", "ppm", "-g", &geom, "-"],
                None,
                CommandOptions::with_timeout(GRIM_CAPTURE_TIMEOUT),
            )
            .map_err(|err| err.into_platform_error("grim"))?;
        if !out.success() {
            return Err(PlatformError::Capture(format!(
                "grim failed (code={:?}): {}",
                out.status_code,
                out.stderr_lossy().trim()
            )));
        }
        decode_ppm_p6(&out.stdout, 1.0)
    }

    fn grab_with_x11(&self, rect: CaptureRect) -> PlatformResult<CapturedFrame> {
        if self.runner.which("import") {
            let crop = format!("{}x{}{:+}{:+}", rect.width, rect.height, rect.x, rect.y);
            let out = self
                .runner
                .run(
                    "import",
                    &["-window", "root", "-crop", &crop, "+repage", "ppm:-"],
                    None,
                )
                .map_err(|err| err.into_platform_error("import"))?;
            if !out.success() {
                return Err(PlatformError::Capture(format!(
                    "import failed (code={:?}): {}",
                    out.status_code,
                    out.stderr_lossy().trim()
                )));
            }
            return decode_ppm_p6(&out.stdout, 1.0);
        }

        if self.runner.which("scrot") {
            let tmp = TempCaptureFile::new("ow-scrot", "bmp");
            let path_str = tmp.path().to_string_lossy().into_owned();
            let area = format!("{},{},{},{}", rect.x, rect.y, rect.width, rect.height);
            let out = self
                .runner
                .run("scrot", &["-o", "-a", &area, &path_str], None)
                .map_err(|err| err.into_platform_error("scrot"))?;
            if !out.success() {
                return Err(PlatformError::Capture(format!(
                    "scrot failed (code={:?}): {}",
                    out.status_code,
                    out.stderr_lossy().trim()
                )));
            }
            let bytes = std::fs::read(tmp.path()).map_err(|err| {
                PlatformError::Capture(format!("failed to read scrot capture file: {err}"))
            })?;
            return decode_bmp(&bytes, 1.0);
        }

        Err(PlatformError::Unavailable(
            "X11 screen capture requires ImageMagick `import` or `scrot`.".to_owned(),
        ))
    }
}

impl<R: CommandRunner> ScreenCapturePort for LinuxScreenCapture<R> {
    fn list_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
        match detect_linux_session(&self.runner) {
            LinuxSessionKind::Hyprland => {
                if self.runner.which("hyprctl") {
                    let out = self
                        .runner
                        .run("hyprctl", &["monitors", "-j"], None)
                        .map_err(|err| err.into_platform_error("hyprctl monitors"))?;
                    if !out.success() {
                        return Err(PlatformError::Capture(format!(
                            "hyprctl monitors failed: {}",
                            out.stderr_lossy().trim()
                        )));
                    }
                    return parse_hyprland_monitors(&out.stdout_lossy());
                }
                if has_x11_display(&self.runner) && self.runner.which("xrandr") {
                    let out = self
                        .runner
                        .run("xrandr", &["--query"], None)
                        .map_err(|err| err.into_platform_error("xrandr"))?;
                    if out.success() {
                        return Ok(parse_xrandr_monitors(&out.stdout_lossy()));
                    }
                }
                Err(PlatformError::Unavailable(
                    "Hyprland monitor enumeration requires hyprctl.".to_owned(),
                ))
            }
            LinuxSessionKind::Wayland => {
                if self.runner.which("swaymsg")
                    && self
                        .runner
                        .env_var("SWAYSOCK")
                        .is_some_and(|v| !v.trim().is_empty())
                {
                    let out = self
                        .runner
                        .run("swaymsg", &["-t", "get_outputs"], None)
                        .map_err(|err| err.into_platform_error("swaymsg get_outputs"))?;
                    if !out.success() {
                        return Err(PlatformError::Capture(format!(
                            "swaymsg get_outputs failed: {}",
                            out.stderr_lossy().trim()
                        )));
                    }
                    return parse_sway_outputs(&out.stdout_lossy());
                }
                if has_x11_display(&self.runner) && self.runner.which("xrandr") {
                    let out = self
                        .runner
                        .run("xrandr", &["--query"], None)
                        .map_err(|err| err.into_platform_error("xrandr"))?;
                    if out.success() {
                        return Ok(parse_xrandr_monitors(&out.stdout_lossy()));
                    }
                }
                Err(PlatformError::Unavailable(
                    "Wayland monitor enumeration requires hyprctl, swaymsg, or XWayland xrandr."
                        .to_owned(),
                ))
            }
            LinuxSessionKind::X11 => {
                if !self.runner.which("xrandr") {
                    return Err(PlatformError::Unavailable(
                        "X11 monitor enumeration requires xrandr.".to_owned(),
                    ));
                }
                let out = self
                    .runner
                    .run("xrandr", &["--query"], None)
                    .map_err(|err| err.into_platform_error("xrandr"))?;
                if !out.success() {
                    return Err(PlatformError::Capture(format!(
                        "xrandr failed: {}",
                        out.stderr_lossy().trim()
                    )));
                }
                Ok(parse_xrandr_monitors(&out.stdout_lossy()))
            }
            LinuxSessionKind::Headless => Err(PlatformError::Unavailable(
                "No Wayland or X11 display session detected for monitor enumeration.".to_owned(),
            )),
        }
    }

    fn list_windows(&self) -> PlatformResult<Vec<WindowInfo>> {
        match detect_linux_session(&self.runner) {
            LinuxSessionKind::Hyprland => {
                if self.runner.which("hyprctl") {
                    let out = self
                        .runner
                        .run("hyprctl", &["clients", "-j"], None)
                        .map_err(|err| err.into_platform_error("hyprctl clients"))?;
                    if !out.success() {
                        return Err(PlatformError::Capture(format!(
                            "hyprctl clients failed: {}",
                            out.stderr_lossy().trim()
                        )));
                    }
                    return parse_hyprland_clients(&out.stdout_lossy());
                }
                Ok(Vec::new())
            }
            LinuxSessionKind::Wayland => {
                if self.runner.which("swaymsg")
                    && self
                        .runner
                        .env_var("SWAYSOCK")
                        .is_some_and(|v| !v.trim().is_empty())
                {
                    let out = self
                        .runner
                        .run("swaymsg", &["-t", "get_tree"], None)
                        .map_err(|err| err.into_platform_error("swaymsg get_tree"))?;
                    if !out.success() {
                        return Err(PlatformError::Capture(format!(
                            "swaymsg get_tree failed: {}",
                            out.stderr_lossy().trim()
                        )));
                    }
                    return parse_sway_tree_windows(&out.stdout_lossy());
                }
                if has_x11_display(&self.runner) && self.runner.which("wmctrl") {
                    let out = self
                        .runner
                        .run("wmctrl", &["-lG"], None)
                        .map_err(|err| err.into_platform_error("wmctrl"))?;
                    if out.success() {
                        return Ok(parse_wmctrl_windows(&out.stdout_lossy()));
                    }
                }
                Ok(Vec::new())
            }
            LinuxSessionKind::X11 => {
                if self.runner.which("wmctrl") {
                    let out = self
                        .runner
                        .run("wmctrl", &["-lG"], None)
                        .map_err(|err| err.into_platform_error("wmctrl"))?;
                    if !out.success() {
                        return Err(PlatformError::Capture(format!(
                            "wmctrl failed: {}",
                            out.stderr_lossy().trim()
                        )));
                    }
                    return Ok(parse_wmctrl_windows(&out.stdout_lossy()));
                }
                Ok(Vec::new())
            }
            LinuxSessionKind::Headless => Err(PlatformError::Unavailable(
                "No Wayland or X11 display session detected for window enumeration.".to_owned(),
            )),
        }
    }

    fn grab_region(&self, rect: CaptureRect) -> PlatformResult<CapturedFrame> {
        if rect.is_empty() {
            return Err(PlatformError::InvalidInput(
                "capture region width and height must be non-zero".to_owned(),
            ));
        }
        match detect_linux_session(&self.runner) {
            LinuxSessionKind::Hyprland | LinuxSessionKind::Wayland => {
                if self.runner.which("grim") {
                    return self.grab_with_grim(rect);
                }
                if has_x11_display(&self.runner) {
                    return self.grab_with_x11(rect);
                }
                Err(PlatformError::Unavailable(
                    "Wayland screen capture requires grim.".to_owned(),
                ))
            }
            LinuxSessionKind::X11 => self.grab_with_x11(rect),
            LinuxSessionKind::Headless => Err(PlatformError::Unavailable(
                "No Wayland or X11 display session detected for screen capture.".to_owned(),
            )),
        }
    }

    fn exclude_window_from_capture(
        &self,
        window_handle: usize,
        _exclude: bool,
    ) -> PlatformResult<bool> {
        if window_handle == 0 {
            return Err(PlatformError::InvalidInput(
                "window handle cannot be zero".to_owned(),
            ));
        }
        // Linux compositors do not expose a universal per-window capture-exclusion affinity bit.
        Ok(false)
    }
}

// ---------------------------------------------------------------------------
// macOS Screen Capture (`screencapture` + `osascript`/AppKit Display Enum)
// ---------------------------------------------------------------------------

/// JXA script enumerating connected macOS displays via `NSScreen.screens`.
pub const MACOS_SCREENS_JXA_SCRIPT: &str = r#"ObjC.import('AppKit');
var screens = $.NSScreen.screens;
var count = screens.count;
var out = [];
for (var i = 0; i < count; i++) {
  var s = screens.objectAtIndex(i);
  var f = s.frame;
  var vf = s.visibleFrame;
  var name = s.localizedName ? ObjC.unwrap(s.localizedName) : ("Display " + (i + 1));
  out.push({
    id: "display-" + (i + 1),
    name: name,
    x: Math.round(f.origin.x),
    y: Math.round(f.origin.y),
    width: Math.round(f.size.width),
    height: Math.round(f.size.height),
    visibleX: Math.round(vf.origin.x),
    visibleY: Math.round(vf.origin.y),
    visibleWidth: Math.round(vf.size.width),
    visibleHeight: Math.round(vf.size.height),
    scale: Number(s.backingScaleFactor || 1.0),
    isPrimary: i === 0
  });
}
JSON.stringify(out);"#;

/// JXA script enumerating visible macOS application windows via System Events.
pub const MACOS_WINDOWS_JXA_SCRIPT: &str = r#"var se = Application("System Events");
var out = [];
var procs = se.applicationProcesses.whose({ visible: true });
var handleId = 1;
for (var i = 0; i < procs.length; i++) {
  try {
    var wins = procs[i].windows();
    for (var j = 0; j < wins.length; j++) {
      var pos = wins[j].position();
      var sz = wins[j].size();
      out.push({
        handle: handleId++,
        title: String(wins[j].name() || ""),
        x: Number(pos[0]),
        y: Number(pos[1]),
        width: Number(sz[0]),
        height: Number(sz[1]),
        visible: true
      });
    }
  } catch (e) {}
}
JSON.stringify(out);"#;

/// Parses JSON emitted by [`MACOS_SCREENS_JXA_SCRIPT`] into [`MonitorInfo`] descriptors.
pub fn parse_macos_screens_json(json_text: &str) -> PlatformResult<Vec<MonitorInfo>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(json_text.trim()).map_err(|err| {
        PlatformError::Capture(format!("invalid macOS NSScreen display JSON: {err}"))
    })?;
    let mut monitors = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let id = item
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map_or_else(|| format!("display-{}", idx + 1), str::to_owned);
        let name = item
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Built-in Display")
            .to_owned();
        let x = item
            .get("x")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let y = item
            .get("y")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let width = item
            .get("width")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let height = item
            .get("height")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let vx = item
            .get("visibleX")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(i64::from(x)) as i32;
        let vy = item
            .get("visibleY")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(i64::from(y)) as i32;
        let vw = item
            .get("visibleWidth")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(u64::from(width)) as u32;
        let vh = item
            .get("visibleHeight")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(u64::from(height)) as u32;
        let scale = item
            .get("scale")
            .and_then(serde_json::Value::as_f64)
            .filter(|v| *v > 0.0 && v.is_finite())
            .unwrap_or(1.0);
        let is_primary = item
            .get("isPrimary")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(idx == 0);
        monitors.push(MonitorInfo {
            id,
            name,
            bounds: CaptureRect::new(x, y, width, height),
            work_area: CaptureRect::new(vx, vy, vw, vh),
            scale_factor: scale,
            refresh_hz: 60.0,
            is_primary,
        });
    }
    // NSScreen is bottom-left based. The click observer and screencapture
    // both use Quartz points measured from the primary screen's top left.
    if let Some(primary) = monitors.iter().find(|m| m.is_primary).or(monitors.first()) {
        let top = primary.bounds.bottom();
        for monitor in &mut monitors {
            for rect in [&mut monitor.bounds, &mut monitor.work_area] {
                rect.y = top.saturating_sub(rect.bottom());
            }
        }
    }
    Ok(monitors)
}

/// Parses JSON emitted by [`MACOS_WINDOWS_JXA_SCRIPT`] into [`WindowInfo`] descriptors.
pub fn parse_macos_windows_json(json_text: &str) -> PlatformResult<Vec<WindowInfo>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(json_text.trim())
        .map_err(|err| PlatformError::Capture(format!("invalid macOS window list JSON: {err}")))?;
    let mut windows = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let handle = item
            .get("handle")
            .and_then(serde_json::Value::as_u64)
            .map_or(idx + 1, |v| v as usize);
        let title = item
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        let x = item
            .get("x")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let y = item
            .get("y")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let width = item
            .get("width")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let height = item
            .get("height")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let visible = item
            .get("visible")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        windows.push(WindowInfo {
            handle,
            title,
            bounds: CaptureRect::new(x, y, width, height),
            is_visible: visible,
            is_minimized: false,
            is_cloaked: false,
        });
    }
    Ok(windows)
}

/// macOS screen capture implementation backed by `screencapture` and `osascript` (`NSScreen`).
#[derive(Debug)]
pub struct MacOsScreenCapture<R: CommandRunner> {
    runner: R,
}

impl MacOsScreenCapture<SystemCommandRunner> {
    /// Creates a production macOS screen capture backend using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        Self::new(SystemCommandRunner::new())
    }
}

impl<R: CommandRunner> MacOsScreenCapture<R> {
    /// Creates a macOS screen capture backend backed by an injectable [`CommandRunner`].
    #[must_use]
    pub fn new(runner: R) -> Self {
        Self { runner }
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }
}

impl<R: CommandRunner> ScreenCapturePort for MacOsScreenCapture<R> {
    fn list_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
        let out = self
            .runner
            .run(
                "osascript",
                &["-l", "JavaScript", "-e", MACOS_SCREENS_JXA_SCRIPT],
                None,
            )
            .map_err(|err| err.into_platform_error("osascript NSScreen"))?;
        if !out.success() {
            return Err(PlatformError::Capture(format!(
                "macOS display enumeration failed: {}",
                out.stderr_lossy().trim()
            )));
        }
        parse_macos_screens_json(&out.stdout_lossy())
    }

    fn list_windows(&self) -> PlatformResult<Vec<WindowInfo>> {
        let out = self
            .runner
            .run(
                "osascript",
                &["-l", "JavaScript", "-e", MACOS_WINDOWS_JXA_SCRIPT],
                None,
            )
            .map_err(|err| err.into_platform_error("osascript windows"))?;
        if !out.success() {
            return Err(PlatformError::Capture(format!(
                "macOS window enumeration failed: {}",
                out.stderr_lossy().trim()
            )));
        }
        parse_macos_windows_json(&out.stdout_lossy())
    }

    fn grab_region(&self, rect: CaptureRect) -> PlatformResult<CapturedFrame> {
        if rect.is_empty() {
            return Err(PlatformError::InvalidInput(
                "capture region width and height must be non-zero".to_owned(),
            ));
        }
        let tmp = TempCaptureFile::new("ow-macos-cap", "bmp");
        let path_str = tmp.path().to_string_lossy().into_owned();
        let region_arg = format!("{},{},{},{}", rect.x, rect.y, rect.width, rect.height);
        let out = self
            .runner
            .run(
                "screencapture",
                &["-x", "-t", "bmp", "-R", &region_arg, &path_str],
                None,
            )
            .map_err(|err| err.into_platform_error("screencapture"))?;
        if !out.success() {
            let stderr = out.stderr_lossy();
            let lower = stderr.to_ascii_lowercase();
            if lower.contains("could not create image from rect")
                || lower.contains("screen recording")
                || lower.contains("permission")
            {
                return Err(PlatformError::Capture(
                    "macOS screen capture requires Screen Recording permission in System Settings -> Privacy & Security -> Screen Recording."
                        .to_owned(),
                ));
            }
            return Err(PlatformError::Capture(format!(
                "screencapture failed (code={:?}): {}",
                out.status_code,
                stderr.trim()
            )));
        }
        let bytes = std::fs::read(tmp.path()).map_err(|err| {
            PlatformError::Capture(format!("failed to read screencapture output: {err}"))
        })?;
        decode_bmp(&bytes, 1.0)
    }

    fn exclude_window_from_capture(
        &self,
        window_handle: usize,
        _exclude: bool,
    ) -> PlatformResult<bool> {
        if window_handle == 0 {
            return Err(PlatformError::InvalidInput(
                "window handle cannot be zero".to_owned(),
            ));
        }
        Ok(false)
    }
}

/// Returns the default OS screen capture backend.
#[must_use]
pub fn default_screen_capture() -> Box<dyn ScreenCapturePort> {
    #[cfg(windows)]
    {
        Box::new(WindowsScreenCapture::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsScreenCapture::system())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxScreenCapture::system())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Box::new(WindowsScreenCapture::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_screen_capture_exposes_multi_monitor_and_window_layouts() {
        let cap = FakeScreenCapture::dual_monitor_default();
        let monitors = cap.list_monitors().expect("list monitors");
        assert_eq!(monitors.len(), 2);
        assert!(monitors[0].is_primary);
        assert_eq!(monitors[1].bounds.x, 1920);
        assert_eq!(monitors[1].scale_factor, 1.5);

        let windows = cap.list_windows().expect("list windows");
        let pickable: Vec<&WindowInfo> = windows.iter().filter(|w| w.is_pickable()).collect();
        assert_eq!(pickable.len(), 2);
        assert_eq!(pickable[0].title, "Visual Studio Code");
        assert_eq!(pickable[1].title, "RustyWhisper Walkthrough Column");
    }

    #[test]
    fn fake_screen_capture_grabs_deterministic_rgba_frames_and_tracks_exclusions() {
        let cap = FakeScreenCapture::dual_monitor_default();

        // Grab a small region on monitor 2
        let region = CaptureRect::new(1930, 20, 4, 3);
        let frame = cap.grab_region(region).expect("grab region");
        assert_eq!(frame.width, 4);
        assert_eq!(frame.height, 3);
        assert_eq!(frame.scale_factor, 1.5);
        assert_eq!(frame.rgba.len(), frame.expected_byte_len());
        assert_eq!(
            frame.pixel_at(0, 0),
            Some(FakeScreenCapture::synthetic_pixel(1930, 20, 2))
        );
        assert_eq!(
            frame.pixel_at(3, 2),
            Some(FakeScreenCapture::synthetic_pixel(1933, 22, 2))
        );
        assert_eq!(cap.grab_history(), vec![region]);

        // Exclusion tracking
        assert!(
            cap.exclude_window_from_capture(0x1002, true)
                .expect("exclude")
        );
        assert!(cap.is_excluded(0x1002));
        assert!(
            cap.exclude_window_from_capture(0x1002, false)
                .expect("include")
        );
        assert!(!cap.is_excluded(0x1002));

        // Empty region rejected
        assert!(cap.grab_region(CaptureRect::new(0, 0, 0, 10)).is_err());

        // Fault injection works once
        cap.fail_next_grab("simulated compositor failure");
        assert!(cap.grab_region(region).is_err());
        assert!(cap.grab_region(region).is_ok());
    }

    #[test]
    fn settle_delay_matches_platform_and_refresh_rules() {
        assert_eq!(settle_delay_ms(60.0, false, false), 34);
        assert_eq!(settle_delay_ms(144.0, false, false), 34);
        assert_eq!(settle_delay_ms(30.0, false, false), 67);
        assert_eq!(settle_delay_ms(15.0, false, false), 34);
        assert_eq!(settle_delay_ms(60.0, true, false), HYPRLAND_SETTLE_MS);
        assert_eq!(settle_delay_ms(60.0, false, true), MACOS_SETTLE_MS);
    }

    #[test]
    fn capture_rect_intersection_and_containment() {
        let a = CaptureRect::new(0, 0, 100, 100);
        let b = CaptureRect::new(50, 25, 100, 50);
        assert_eq!(a.intersect(b), Some(CaptureRect::new(50, 25, 50, 50)));
        assert_eq!(a.intersect(CaptureRect::new(100, 0, 10, 10)), None);
        assert!(a.contains_point(99, 99));
        assert!(!a.contains_point(100, 99));
    }

    fn make_ppm_p6(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
        let mut out = format!("P6\n# synthetic\n{width} {height}\n255\n").into_bytes();
        out.extend_from_slice(rgb);
        out
    }

    fn make_bmp_24(width: u32, height: u32, rgb_top_down: &[u8]) -> Vec<u8> {
        let unpadded_row = (width as usize) * 3;
        let row_stride = (unpadded_row + 3) & !3;
        let pixel_bytes = row_stride * (height as usize);
        let file_size = 54 + pixel_bytes;

        let mut buf = vec![0u8; file_size];
        buf[0..2].copy_from_slice(b"BM");
        buf[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
        buf[10..14].copy_from_slice(&54u32.to_le_bytes());
        buf[14..18].copy_from_slice(&40u32.to_le_bytes());
        buf[18..22].copy_from_slice(&(width as i32).to_le_bytes());
        // Positive height -> standard bottom-up BMP row storage.
        buf[22..26].copy_from_slice(&(height as i32).to_le_bytes());
        buf[26..28].copy_from_slice(&1u16.to_le_bytes());
        buf[28..30].copy_from_slice(&24u16.to_le_bytes());

        for y in 0..(height as usize) {
            let dst_y = (height as usize) - 1 - y;
            let dst_off = 54 + dst_y * row_stride;
            for x in 0..(width as usize) {
                let src_idx = (y * (width as usize) + x) * 3;
                buf[dst_off + x * 3] = rgb_top_down[src_idx + 2]; // B
                buf[dst_off + x * 3 + 1] = rgb_top_down[src_idx + 1]; // G
                buf[dst_off + x * 3 + 2] = rgb_top_down[src_idx]; // R
            }
        }
        buf
    }

    #[test]
    fn ppm_and_bmp_decoders_convert_pixels_to_rgba_and_reject_malformed_inputs() {
        // 2x1 PPM: red pixel + blue pixel
        let ppm = make_ppm_p6(2, 1, &[255, 0, 0, 0, 0, 255]);
        let frame = decode_ppm_p6(&ppm, 1.5).expect("decode ppm");
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 1);
        assert_eq!(frame.scale_factor, 1.5);
        assert_eq!(frame.pixel_at(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(frame.pixel_at(1, 0), Some([0, 0, 255, 255]));
        assert!(decode_ppm_p6(b"P5\n1 1\n255\n\x00", 1.0).is_err());

        // 1x2 bottom-up 24-bit BMP (tests row stride padding AND vertical flip)
        let bmp = make_bmp_24(1, 2, &[10, 20, 30, 40, 50, 60]);
        let frame_bmp = decode_bmp(&bmp, 2.0).expect("decode bmp");
        assert_eq!(frame_bmp.width, 1);
        assert_eq!(frame_bmp.height, 2);
        assert_eq!(frame_bmp.pixel_at(0, 0), Some([10, 20, 30, 255]));
        assert_eq!(frame_bmp.pixel_at(0, 1), Some([40, 50, 60, 255]));
        assert!(decode_bmp(b"not a bmp", 1.0).is_err());
    }

    #[test]
    fn linux_hyprland_and_sway_capture_enumerate_monitors_windows_and_grab_via_grim() {
        use crate::command::{CommandOutput, MockCommandRunner};

        let mock = MockCommandRunner::new()
            .with_env("HYPRLAND_INSTANCE_SIGNATURE", "sig-hypr")
            .with_tools(["hyprctl", "grim"]);
        let cap = LinuxScreenCapture::new(mock.clone());

        mock.push_ok(
            r#"[{
              "id": 0,
              "name": "DP-1",
              "width": 2560,
              "height": 1440,
              "refreshRate": 143.91,
              "x": 0,
              "y": 0,
              "scale": 1.25,
              "focused": true,
              "reserved": [0, 32, 0, 0]
            }]"#,
        );
        let monitors = cap.list_monitors().expect("hypr monitors");
        assert_eq!(monitors.len(), 1);
        assert_eq!(monitors[0].name, "DP-1");
        assert_eq!(monitors[0].work_area, CaptureRect::new(0, 32, 2560, 1408));
        assert!(monitors[0].is_primary);
        assert!((monitors[0].scale_factor - 1.25).abs() < 1e-6);

        mock.push_ok(
            r#"[{
              "address": "0x55a0",
              "mapped": true,
              "hidden": false,
              "at": [10, 20],
              "size": [800, 600],
              "title": "Terminal"
            }]"#,
        );
        let windows = cap.list_windows().expect("hypr clients");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].handle, 0x55a0);
        assert!(windows[0].is_pickable());

        // Grab 2x1 region via `grim -t ppm -g "10,20 2x1" -`
        mock.push_result(Ok(CommandOutput::ok(make_ppm_p6(
            2,
            1,
            &[1, 2, 3, 4, 5, 6],
        ))));
        let frame = cap
            .grab_region(CaptureRect::new(10, 20, 2, 1))
            .expect("grim grab");
        assert_eq!(frame.pixel_at(0, 0), Some([1, 2, 3, 255]));
        assert_eq!(frame.pixel_at(1, 0), Some([4, 5, 6, 255]));
        let calls = mock.recorded();
        let grim_call = calls.last().unwrap();
        assert_eq!(grim_call.program, "grim");
        assert_eq!(grim_call.args, vec!["-t", "ppm", "-g", "10,20 2x1", "-"]);
        assert_eq!(grim_call.timeout, Some(GRIM_CAPTURE_TIMEOUT));

        // Sway outputs + tree parsing
        let sway = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-1")
            .with_env("SWAYSOCK", "/run/user/1000/sway.sock")
            .with_tool("swaymsg");
        sway.push_ok(
            r#"[{"name":"eDP-1","active":true,"focused":true,"scale":2.0,"rect":{"x":0,"y":0,"width":1920,"height":1080},"current_mode":{"refresh":60000}}]"#,
        );
        let sway_cap = LinuxScreenCapture::new(sway);
        let sway_mons = sway_cap.list_monitors().expect("sway outputs");
        assert_eq!(sway_mons[0].name, "eDP-1");
        assert!((sway_mons[0].refresh_hz - 60.0).abs() < 0.01);
        assert!(!sway_cap.exclude_window_from_capture(0x1, true).unwrap());
        assert!(sway_cap.exclude_window_from_capture(0, true).is_err());
    }

    #[test]
    fn linux_x11_capture_parses_xrandr_wmctrl_and_grabs_via_import_or_scrot() {
        use crate::command::{CommandOutput, MockCommandRunner};

        let mock = MockCommandRunner::new()
            .with_env("DISPLAY", ":0")
            .with_tools(["xrandr", "wmctrl", "import"]);
        let cap = LinuxScreenCapture::new(mock.clone());

        mock.push_ok(concat!(
            "Screen 0: minimum 320 x 200, current 4480 x 1440, maximum 16384 x 16384\n",
            "DP-1 connected primary 2560x1440+0+0 (normal left inverted right x axis y axis) 597mm x 336mm\n",
            "   2560x1440    143.91*+  60.00\n",
            "HDMI-1 connected 1920x1080+2560+0 (normal)\n",
            "   1920x1080     60.00*\n",
            "VGA-1 disconnected\n",
        ));
        let mons = cap.list_monitors().expect("xrandr monitors");
        assert_eq!(mons.len(), 2);
        assert!(mons[0].is_primary);
        assert_eq!(mons[0].bounds, CaptureRect::new(0, 0, 2560, 1440));
        assert!((mons[0].refresh_hz - 143.91).abs() < 0.01);
        assert_eq!(mons[1].bounds, CaptureRect::new(2560, 0, 1920, 1080));

        mock.push_ok("0x03400003  0 100  80  1280 800 devbox Visual Studio Code\n");
        let wins = cap.list_windows().expect("wmctrl windows");
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].handle, 0x0340_0003);
        assert_eq!(wins[0].title, "Visual Studio Code");

        // Grab via `import`
        mock.push_result(Ok(CommandOutput::ok(make_ppm_p6(1, 1, &[9, 8, 7]))));
        let frame = cap
            .grab_region(CaptureRect::new(50, 60, 1, 1))
            .expect("import grab");
        assert_eq!(frame.pixel_at(0, 0), Some([9, 8, 7, 255]));
        assert_eq!(
            mock.recorded().last().unwrap().args,
            vec!["-window", "root", "-crop", "1x1+50+60", "+repage", "ppm:-"]
        );

        // Fallback to `scrot` writing a BMP temp file when `import` is absent.
        let scrot_mock = MockCommandRunner::new()
            .with_env("DISPLAY", ":0")
            .with_tool("scrot");
        let bmp_bytes = make_bmp_24(2, 1, &[11, 22, 33, 44, 55, 66]);
        scrot_mock.set_handler(move |prog, args, _, _| {
            assert_eq!(prog, "scrot");
            assert_eq!(args[0], "-o");
            assert_eq!(args[1], "-a");
            assert_eq!(args[2], "5,6,2,1");
            std::fs::write(args[3], &bmp_bytes).expect("write fake scrot bmp");
            Ok(CommandOutput::ok(""))
        });
        let scrot_cap = LinuxScreenCapture::new(scrot_mock);
        let f = scrot_cap
            .grab_region(CaptureRect::new(5, 6, 2, 1))
            .expect("scrot grab");
        assert_eq!(f.pixel_at(0, 0), Some([11, 22, 33, 255]));
        assert_eq!(f.pixel_at(1, 0), Some([44, 55, 66, 255]));
    }

    #[test]
    fn macos_bounds_match_quartz_clicks_above_and_below_retina_primary() {
        let monitors = parse_macos_screens_json(r#"[
            {"width":1512,"height":982,"scale":2.0,"isPrimary":true,"visibleY":20,"visibleHeight":940},
            {"x":-640,"y":982,"width":1280,"height":720,"scale":1.0},
            {"y":-1080,"width":1920,"height":1080,"scale":2.0}
        ]"#).unwrap();
        assert_eq!(monitors[0].bounds, CaptureRect::new(0, 0, 1512, 982));
        assert_eq!(monitors[0].work_area, CaptureRect::new(0, 22, 1512, 940));
        assert_eq!(monitors[1].bounds, CaptureRect::new(-640, -720, 1280, 720));
        assert!(monitors[1].bounds.contains_point(-121, -21));
        assert!(monitors[2].bounds.contains_point(120, 982));
    }

    #[test]
    fn macos_screen_capture_enumerates_displays_grabs_bmp_and_cleans_up_temp_file() {
        use crate::command::{CommandOutput, MockCommandRunner};
        use std::sync::Arc;

        let mock = MockCommandRunner::new().with_tools(["osascript", "screencapture"]);
        let cap = MacOsScreenCapture::new(mock.clone());

        mock.push_ok(
            r#"[{"id":"display-1","name":"Built-in Retina Display","x":0,"y":0,"width":1512,"height":982,"visibleX":0,"visibleY":0,"visibleWidth":1512,"visibleHeight":944,"scale":2.0,"isPrimary":true}]"#,
        );
        let mons = cap.list_monitors().expect("macos displays");
        assert_eq!(mons.len(), 1);
        assert_eq!(mons[0].name, "Built-in Retina Display");
        assert_eq!(mons[0].scale_factor, 2.0);
        assert_eq!(mons[0].work_area.height, 944);

        mock.push_ok(
            r#"[{"handle":1,"title":"Safari","x":100,"y":50,"width":1200,"height":800,"visible":true}]"#,
        );
        let wins = cap.list_windows().expect("macos windows");
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].title, "Safari");

        let created_path = Arc::new(Mutex::new(None::<PathBuf>));
        let created_path_cb = Arc::clone(&created_path);
        let bmp = make_bmp_24(1, 1, &[123, 45, 67]);
        mock.set_handler(move |prog, args, _, _| {
            assert_eq!(prog, "screencapture");
            assert_eq!(&args[0..5], &["-x", "-t", "bmp", "-R", "10,20,1,1"]);
            let out_path = PathBuf::from(args[5]);
            std::fs::write(&out_path, &bmp).expect("write fake screencapture bmp");
            *created_path_cb.lock().unwrap() = Some(out_path);
            Ok(CommandOutput::ok(""))
        });
        let frame = cap
            .grab_region(CaptureRect::new(10, 20, 1, 1))
            .expect("macos screencapture");
        assert_eq!(frame.pixel_at(0, 0), Some([123, 45, 67, 255]));
        let tmp_used = created_path.lock().unwrap().clone().unwrap();
        assert!(
            !tmp_used.exists(),
            "TempCaptureFile guard must clean up temporary BMP after grab_region"
        );

        // Permission error produces clear Screen Recording guidance.
        mock.push_err(1, "could not create image from rect");
        let err = cap
            .grab_region(CaptureRect::new(0, 0, 10, 10))
            .expect_err("permission denied");
        assert!(err.to_string().contains("Screen Recording"));
    }

    #[test]
    #[ignore = "interactive"]
    fn windows_live_screen_capture_interactive() {
        let cap = WindowsScreenCapture::new();
        let monitors = cap.list_monitors().expect("enumerate live monitors");
        assert!(!monitors.is_empty());
        let primary = monitors
            .iter()
            .find(|m| m.is_primary)
            .unwrap_or(&monitors[0]);
        let patch = CaptureRect::new(primary.bounds.x, primary.bounds.y, 16, 16);
        let frame = cap.grab_region(patch).expect("grab 16x16 desktop patch");
        assert_eq!(frame.rgba.len(), 16 * 16 * 4);
    }

    #[test]
    #[ignore = "interactive"]
    fn linux_live_screen_capture_interactive() {
        let cap = LinuxScreenCapture::system();
        let monitors = cap.list_monitors().expect("enumerate live linux monitors");
        assert!(!monitors.is_empty());
    }
}
