//! Primary and secondary desktop window management helpers for OpenWhisper (Tauri v2).
//!
//! Manages the frameless primary window (`main` — Normal, Compact, and Host Mode geometry +
//! custom title-bar window controls matching upstream OpenWhisper `main`) and secondary surfaces:
//! - Floating Waveform Overlay (`overlay`): borderless, always-on-top, skip-taskbar, non-activating
//!   (`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` applied via `ow_platform::set_window_non_activating`)
//! - Scratchpad (`scratchpad`): lightweight floating notes window
//! - Snap / Walkthrough Column (`walkthrough`): narrow edge-docked capture sidebar (296 px wide)
//! - Walkthrough result (`walkthrough-ready`): non-activating card on the pointer's display

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ow_core::window_layout::{DesktopMode, Geometry, WindowKind};
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalRect, Size, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tracing::warn;

use crate::controller::AppController;
use crate::tray::TRAY_ID;

/// Primary desktop window label configured in `tauri.conf.json`.
pub const MAIN_WINDOW_LABEL: &str = "main";
/// Floating waveform / live-preview overlay window label.
pub const OVERLAY_WINDOW_LABEL: &str = "overlay";
#[cfg(target_os = "linux")]
pub(crate) fn connect_focused_shortcuts(window: &WebviewWindow, controller: &AppController) {
    let backend = Arc::clone(controller.hotkey_backend());
    let webview = window.clone();
    if let Err(error) = window.run_on_main_thread(move || match webview.gtk_window() {
        Ok(native) => backend.listen_in_window(&native),
        Err(error) => warn!(%error, "Could not connect focused shortcuts"),
    }) {
        warn!(%error, "Could not schedule focused shortcuts");
    }
}

/// Floating scratchpad window label.
pub const SCRATCHPAD_WINDOW_LABEL: &str = "scratchpad";
/// Snap screenshot annotation window label.
pub const SNAP_WINDOW_LABEL: &str = "snap";
/// Snap / Walkthrough live capture column window label.
pub const WALKTHROUGH_WINDOW_LABEL: &str = "walkthrough";
/// Completed walkthrough file card.
pub const WALKTHROUGH_READY_WINDOW_LABEL: &str = "walkthrough-ready";

/// Qt's studio page (320 + 16 + 704) plus rail, margins, history edge and frame.
/// The page height includes enough room for Walkthrough, the tallest column.
pub const MAIN_WINDOW_DEFAULT_WIDTH: f64 = 1216.0;
pub const MAIN_WINDOW_DEFAULT_HEIGHT: f64 = 740.0;
pub const MAIN_WINDOW_MIN_WIDTH: f64 = 650.0;
pub const MAIN_WINDOW_MIN_HEIGHT: f64 = 660.0;

/// Compact Mode fixed geometry (logical pixels, non-resizable).
pub const COMPACT_WINDOW_WIDTH: f64 = 420.0;
pub const COMPACT_WINDOW_HEIGHT: f64 = 250.0;

/// Host Mode default & minimum geometry (logical pixels).
pub const HOST_WINDOW_WIDTH: f64 = 1180.0;
pub const HOST_WINDOW_HEIGHT: f64 = 900.0;
pub const HOST_WINDOW_MIN_WIDTH: f64 = 900.0;
pub const HOST_WINDOW_MIN_HEIGHT: f64 = 660.0;

/// Supported primary window layout modes matching upstream OpenWhisper `main`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MainWindowLayoutMode {
    Normal,
    Meeting,
    Walkthrough,
    Compact,
    Host,
}

impl MainWindowLayoutMode {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "normal" | "default" | "standard" => Some(Self::Normal),
            "meeting" => Some(Self::Meeting),
            "walkthrough" => Some(Self::Walkthrough),
            "compact" => Some(Self::Compact),
            "host" => Some(Self::Host),
            _ => None,
        }
    }
}

/// How much larger than 100% the user's text size is. Windows that zoom their page
/// open this much larger.
pub(crate) fn text_scale<R: tauri::Runtime>(app: &AppHandle<R>) -> f64 {
    app.try_state::<Arc<AppController>>().map_or(1.0, |ctrl| {
        f64::from(ctrl.core_settings_snapshot().appearance.ui_font_scale) / 100.0
    })
}

fn scaled_size(size: f64, percent: u16, from: u16) -> f64 {
    (size * f64::from(percent) / f64::from(from)).round()
}

/// Target geometry and constraints for a primary window layout mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MainWindowLayoutSpec {
    pub mode: MainWindowLayoutMode,
    pub width: f64,
    pub height: f64,
    pub min_width: f64,
    pub min_height: f64,
    pub resizable: bool,
    pub title: &'static str,
}

impl MainWindowLayoutSpec {
    /// Default logical geometry for a mode at 100% text size.
    #[must_use]
    pub const fn for_mode(mode: MainWindowLayoutMode) -> Self {
        match mode {
            MainWindowLayoutMode::Normal
            | MainWindowLayoutMode::Meeting
            | MainWindowLayoutMode::Walkthrough => Self {
                mode,
                width: MAIN_WINDOW_DEFAULT_WIDTH,
                height: MAIN_WINDOW_DEFAULT_HEIGHT,
                min_width: MAIN_WINDOW_MIN_WIDTH,
                min_height: MAIN_WINDOW_MIN_HEIGHT,
                resizable: true,
                title: "RustyWhisper",
            },
            MainWindowLayoutMode::Compact => Self {
                mode,
                width: COMPACT_WINDOW_WIDTH,
                height: COMPACT_WINDOW_HEIGHT,
                min_width: COMPACT_WINDOW_WIDTH,
                min_height: COMPACT_WINDOW_HEIGHT,
                resizable: false,
                title: "RustyWhisper",
            },
            MainWindowLayoutMode::Host => Self {
                mode,
                width: HOST_WINDOW_WIDTH,
                height: HOST_WINDOW_HEIGHT,
                min_width: HOST_WINDOW_MIN_WIDTH,
                min_height: HOST_WINDOW_MIN_HEIGHT,
                resizable: true,
                title: "RustyWhisper Host",
            },
        }
    }

    /// The page is zoomed by the text size, so the window grows by the same amount.
    #[must_use]
    pub fn scaled(self, percent: u16) -> Self {
        let scale = |size: f64| scaled_size(size, percent, 100);
        Self {
            width: scale(self.width),
            height: scale(self.height),
            min_width: scale(self.min_width),
            min_height: scale(self.min_height),
            ..self
        }
    }

    /// Clamp target and minimum dimensions against the current monitor's logical bounds
    /// so large layouts (e.g. Host Mode `1180x900`) stay comfortably on smaller screens.
    #[must_use]
    pub fn clamped_to_monitor(self, monitor_width: f64, monitor_height: f64) -> Self {
        if monitor_width <= 0.0 || monitor_height <= 0.0 {
            return self;
        }
        let avail_w = (monitor_width - 24.0).max(monitor_width.min(COMPACT_WINDOW_WIDTH));
        let avail_h = (monitor_height - 48.0).max(monitor_height.min(COMPACT_WINDOW_HEIGHT));

        let width = self.width.min(avail_w);
        let height = self.height.min(avail_h);
        let min_width = self.min_width.min(width);
        let min_height = self.min_height.min(height);

        Self {
            width,
            height,
            min_width,
            min_height,
            ..self
        }
    }
}

/// Supported secondary desktop window kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecondaryWindowKind {
    Overlay,
    Scratchpad,
    Snap,
    Walkthrough,
    WalkthroughReady,
    CallCard,
}

impl SecondaryWindowKind {
    /// Only expose standalone surfaces to generic show/hide IPC. Call and
    /// ready cards require a matching payload from their controller.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "overlay" | "waveform" => Some(Self::Overlay),
            "scratchpad" => Some(Self::Scratchpad),
            "snap" => Some(Self::Snap),
            "walkthrough" | "walkthrough_column" | "walkthrough-column" => Some(Self::Walkthrough),
            _ => None,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overlay => OVERLAY_WINDOW_LABEL,
            Self::Scratchpad => SCRATCHPAD_WINDOW_LABEL,
            Self::Snap => SNAP_WINDOW_LABEL,
            Self::Walkthrough => WALKTHROUGH_WINDOW_LABEL,
            Self::WalkthroughReady => WALKTHROUGH_READY_WINDOW_LABEL,
            Self::CallCard => "call-card",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Overlay => "RustyWhisper Overlay",
            Self::Scratchpad => "RustyWhisper Scratchpad",
            Self::Snap => "RustyWhisper Snap",
            Self::Walkthrough => "RustyWhisper Walkthrough",
            Self::WalkthroughReady => "RustyWhisper Walkthrough Ready",
            Self::CallCard => "RustyWhisper Call",
        }
    }

    #[must_use]
    pub const fn route_url(self) -> &'static str {
        match self {
            Self::Overlay => "index.html?window=overlay",
            Self::Scratchpad => "index.html?window=scratchpad",
            Self::Snap => "index.html?window=snap",
            Self::Walkthrough => "index.html?window=walkthrough-column",
            Self::WalkthroughReady => "index.html?window=walkthrough-ready",
            Self::CallCard => "index.html?window=call-card",
        }
    }

    #[must_use]
    pub const fn default_size(self) -> (f64, f64) {
        match self {
            Self::Overlay => (300.0, 80.0),
            Self::Scratchpad => (420.0, 520.0),
            Self::Snap => (960.0, 640.0),
            Self::Walkthrough => (324.0, 640.0),
            Self::WalkthroughReady => (420.0, 200.0),
            Self::CallCard => (400.0, 150.0),
        }
    }
}

/// Apply Win32 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` (via `ow_platform::set_window_non_activating`)
/// so the floating overlay never steals keyboard focus from the user's active paste target.
pub fn apply_overlay_non_activating(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        match window.hwnd() {
            Ok(hwnd) => {
                let raw = hwnd.0 as isize;
                if let Err(err) = ow_platform::set_window_non_activating(raw) {
                    warn!("Failed to apply WS_EX_NOACTIVATE to overlay window: {err}");
                }
            }
            Err(err) => {
                warn!("Could not obtain HWND for overlay window: {err}");
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = window;
    }
}

/// Place the initial 300x80 band by the pointer on its own monitor (A07-05).
pub fn position_overlay_for_cursor(app: &AppHandle, window: &WebviewWindow) {
    use ow_platform::windows_ext::overlay_axis;
    let cursor = app.cursor_position().ok();
    let monitor = cursor
        .and_then(|pt| window.monitor_from_point(pt.x, pt.y).ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return;
    };
    let scale = monitor.scale_factor();
    let (width, height) = SecondaryWindowKind::Overlay.default_size();
    let w = (width * scale).round() as i32;
    let h = (height * scale).round() as i32;
    let work = monitor.work_area();
    let pos = work.position;
    let anchor = cursor.unwrap_or_else(|| {
        tauri::PhysicalPosition::new(
            f64::from(pos.x) + f64::from(work.size.width) / 2.0,
            f64::from(pos.y) + f64::from(work.size.height) / 2.0,
        )
    });
    let x = overlay_axis(anchor.x as i32, pos.x, work.size.width as i32, w, scale);
    let y = overlay_axis(anchor.y as i32, pos.y, work.size.height as i32, h, scale);
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    let _ = window.set_size(tauri::PhysicalSize::new(w as u32, h as u32));
}

/// Grow with live words while respecting the taskbar and a manually dragged position.
pub fn resize_overlay(window: &WebviewWindow, height: u32) -> tauri::Result<()> {
    if window.label() != OVERLAY_WINDOW_LABEL || !window.is_visible()? {
        return Ok(());
    }
    let Some(monitor) = window.current_monitor()? else {
        return Ok(());
    };
    let work = monitor.work_area();
    let scale = monitor.scale_factor();
    let margin = (8.0 * scale).round() as i32;
    let height = (f64::from(height.clamp(80, 400)) * scale).round() as u32;
    let mut size = window.inner_size()?;
    let mut pos = window.outer_position()?;
    let top = work.position.y + margin;
    let bottom = work.position.y + work.size.height as i32 - margin;
    let y = pos.y.clamp(top, (bottom - height as i32).max(top));
    if y != pos.y {
        pos.y = y;
        window.set_position(pos)?;
    }
    if size.height != height {
        size.height = height;
        window.set_size(size)?;
    }
    Ok(())
}

pub(crate) fn set_overlay_visible(window: &WebviewWindow, visible: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        let hwnd = window.hwnd().map_err(|err| err.to_string())?;
        ow_platform::windows_ext::set_overlay_visible(hwnd.0 as isize, visible)
            .map_err(|err| err.to_string())
    }
    #[cfg(not(windows))]
    {
        (if visible {
            window.show()
        } else {
            window.hide()
        })
        .map_err(|err| err.to_string())
    }
}

/// Only count a real, visible native window. Background helpers must not
/// supply a startup sample just because their event loop ran.
pub fn measure_main_window(
    app: &AppHandle,
    startup: &mut ow_platform::diagnostics::StartupProfiler,
    diagnostics: &ow_platform::diagnostics::Diagnostics,
) {
    if app
        .get_webview_window(MAIN_WINDOW_LABEL)
        .is_some_and(|window| window.is_visible().unwrap_or(false))
    {
        startup.window_shown(diagnostics);
    }
}

/// Prepare the webview early so the first short recording doesn't finish while
/// the webview is still loading the frontend. The hidden view runs no animation.
pub fn prepare_overlay(app: &AppHandle) -> Result<WebviewWindow, String> {
    let kind = SecondaryWindowKind::Overlay;
    if let Some(window) = app.get_webview_window(kind.label()) {
        return Ok(window);
    }
    let (width, height) = kind.default_size();
    let window =
        WebviewWindowBuilder::new(app, kind.label(), WebviewUrl::App(kind.route_url().into()))
            .title(kind.title())
            .inner_size(width, height)
            .always_on_top(true)
            .content_protected(true)
            .decorations(false)
            .transparent(true)
            // Windows 11 gives a borderless window with a shadow its own thin
            // border and rounding, which don't match the card's corners.
            .shadow(false)
            .resizable(false)
            .skip_taskbar(true)
            .visible(false)
            .focusable(false)
            .focused(false)
            .build()
            .map_err(|err| err.to_string())?;
    apply_overlay_non_activating(&window);
    Ok(window)
}

/// Show and focus the main desktop window.
pub fn show_main_window(app: &AppHandle) -> bool {
    crate::startup::user_visibility(app);
    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = win.unminimize();
        let _ = win.show();
        // During a walkthrough the HWND can be hidden while Tao still
        // considers it visible. Honor an explicit user request to reopen it.
        #[cfg(windows)]
        if let Ok(hwnd) = win.hwnd() {
            ow_platform::windows_ext::restore_window_without_focus(hwnd.0 as isize);
        }
        let _ = win.set_focus();
        true
    } else {
        false
    }
}

/// Pair native hide and restore on Windows. A regular Tao hide would leave
/// its cached visibility flag cleared after a native non-activating show.
pub(crate) fn hide_main_window_for_walkthrough(app: &AppHandle) -> Result<(), String> {
    crate::startup::user_visibility(app);
    let window = main_window(app)?;
    let tray = app.tray_by_id(TRAY_ID).is_some();
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::{GtkWindowExt, WidgetExt};
        let native = window.gtk_window().map_err(|err| err.to_string())?;
        if tray {
            native.hide();
        } else {
            native.iconify();
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    if tray {
        set_overlay_visible(&window, false)
    } else {
        window.minimize().map_err(|err| err.to_string())
    }
}

/// Only called for a main window hidden or minimized by the capture panel.
/// Keep the destination application focused for automatic paste.
pub(crate) fn restore_main_window_without_focus(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return;
    };
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        ow_platform::windows_ext::restore_window_without_focus(hwnd.0 as isize);
    }
    #[cfg(not(windows))]
    if window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false) {
        return;
    }
    #[cfg(target_os = "linux")]
    if let Ok(native) = window.gtk_window() {
        use gtk::prelude::{GtkWindowExt, WidgetExt};
        // Tao queues show and deiconify on GTK. Map synchronously on the
        // main thread so the focus hints remain in effect until then.
        let accept_focus = native.accepts_focus();
        let focus_on_map = native.gets_focus_on_map();
        native.set_focus_on_map(false);
        native.set_accept_focus(false);
        native.deiconify();
        native.show_all();
        native.set_accept_focus(accept_focus);
        native.set_focus_on_map(focus_on_map);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = window.set_focusable(false);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focusable(true);
    }
}

/// Hide the main desktop window (e.g. when minimizing to tray).
pub fn hide_main_window(app: &AppHandle) -> bool {
    crate::startup::user_visibility(app);
    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = win.hide();
        true
    } else {
        false
    }
}

/// Toggle main window visibility (used by tray Show/Hide and tray click).
pub fn toggle_main_window(app: &AppHandle) -> bool {
    crate::startup::user_visibility(app);
    let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return false;
    };
    let visible = win.is_visible().unwrap_or(false) && !win.is_minimized().unwrap_or(false);
    if visible {
        let _ = win.hide();
        false
    } else {
        show_main_window(app)
    }
}

/// Show the main window and emit a navigation event for the React router.
pub fn navigate_main_window(app: &AppHandle, destination: &str) {
    let _ = show_main_window(app);
    let _ = app.emit(
        "openwhisper://navigate",
        serde_json::json!({ "destination": destination }),
    );
}

fn pointer_monitor(app: &AppHandle, window: &WebviewWindow) -> Option<tauri::Monitor> {
    app.cursor_position()
        .ok()
        .and_then(|p| window.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten())
}

/// Keep the capture controls on the pointer's display without moving focus
/// away from the application being demonstrated. The outer 14px are shadow.
fn show_walkthrough_panel(app: &AppHandle, window: &WebviewWindow) -> Result<(), String> {
    if window.is_visible().unwrap_or(false) {
        return Ok(());
    }
    apply_overlay_non_activating(window);
    if let Some(monitor) = pointer_monitor(app, window) {
        let scale = monitor.scale_factor();
        let work = monitor.work_area();
        let w = (SecondaryWindowKind::Walkthrough.default_size().0 * scale).round() as u32;
        let h =
            ((0.74 * f64::from(work.size.height)).min(820.0 * scale) + 28.0 * scale).round() as u32;
        let x = work.position.x + work.size.width.saturating_sub(w + (22.0 * scale) as u32) as i32;
        let y = work.position.y + (work.size.height.saturating_sub(h) / 2) as i32;
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
        let _ = window.set_size(tauri::PhysicalSize::new(w, h));
    }
    set_overlay_visible(window, true)
}

/// Match the card's native hit area to the content, including any open menus.
/// Grow upward from the bottom of the usable desktop, clear of the taskbar.
fn walkthrough_ready_bounds(
    work: &PhysicalRect<i32, u32>,
    scale: f64,
    height: f64,
) -> PhysicalRect<i32, u32> {
    let margin = (18.0 * scale).round() as u32;
    let axis = |origin: i32, extent: u32, requested: f64| {
        let inset = margin.min(extent.saturating_sub(1) / 2);
        let size = ((requested * scale).ceil() as u32).min(extent - 2 * inset);
        (origin + (extent - inset - size) as i32, size)
    };
    let width = SecondaryWindowKind::WalkthroughReady.default_size().0;
    let (x, w) = axis(work.position.x, work.size.width, width);
    let (y, h) = axis(work.position.y, work.size.height, height);
    PhysicalRect {
        position: (x, y).into(),
        size: (w, h).into(),
    }
}

fn place_walkthrough_ready(
    window: &WebviewWindow,
    monitor: &tauri::Monitor,
    height: f64,
) -> tauri::Result<()> {
    let bounds = walkthrough_ready_bounds(monitor.work_area(), monitor.scale_factor(), height);
    if window.outer_position()? != bounds.position {
        window.set_position(bounds.position)?;
    }
    if window.inner_size()? != bounds.size {
        window.set_size(bounds.size)?;
    }
    Ok(())
}

fn show_walkthrough_ready(app: &AppHandle, window: &WebviewWindow) -> Result<(), String> {
    apply_overlay_non_activating(window);
    if let Some(monitor) = pointer_monitor(app, window) {
        let height = SecondaryWindowKind::WalkthroughReady.default_size().1;
        place_walkthrough_ready(window, &monitor, height).map_err(|err| err.to_string())?;
    }
    set_overlay_visible(window, true)
}

/// The webview reports its measured height in CSS pixels. Keep the same monitor
/// even if the pointer has moved, and ignore late measurements after dismissal.
pub(crate) fn resize_walkthrough_ready(app: &AppHandle, height: f64) -> Result<(), String> {
    if !height.is_finite() || height <= 0.0 {
        return Err("Invalid walkthrough card height".into());
    }
    if let Some(window) = app.get_webview_window(WALKTHROUGH_READY_WINDOW_LABEL)
        && window.is_visible().unwrap_or(false)
        && let Some(monitor) = window.current_monitor().map_err(|err| err.to_string())?
    {
        place_walkthrough_ready(&window, &monitor, height).map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// Ensure the requested secondary window exists and is visible.
pub fn show_secondary_window(
    app: &AppHandle,
    kind: SecondaryWindowKind,
) -> Result<WebviewWindow, String> {
    show_secondary_window_with_focus(app, kind, true)
}

/// An action reply may arrive long after the user has returned to another app.
pub(crate) fn reveal_scratchpad(app: &AppHandle) -> Result<WebviewWindow, String> {
    show_secondary_window_with_focus(app, SecondaryWindowKind::Scratchpad, false)
}

fn reveal_without_focus(window: &WebviewWindow) -> Result<(), String> {
    #[cfg(windows)]
    {
        let hwnd = window.hwnd().map_err(|err| err.to_string())?;
        ow_platform::windows_ext::reveal_without_focus(hwnd.0 as isize).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        if window.is_visible().unwrap_or(false) {
            return Ok(());
        }
        window.set_focusable(false).map_err(|e| e.to_string())?;
        let shown = window.show();
        window.set_focusable(true).map_err(|e| e.to_string())?;
        shown.map_err(|e| e.to_string())
    }
}

fn show_secondary_window_with_focus(
    app: &AppHandle,
    kind: SecondaryWindowKind,
    focus: bool,
) -> Result<WebviewWindow, String> {
    if kind == SecondaryWindowKind::Overlay {
        let window = prepare_overlay(app)?;
        if !window.is_visible().unwrap_or(false) {
            position_overlay_for_cursor(app, &window);
            set_overlay_visible(&window, true)?;
        }
        return Ok(window);
    }
    if let Some(existing) = app.get_webview_window(kind.label()) {
        if kind == SecondaryWindowKind::Walkthrough {
            show_walkthrough_panel(app, &existing)?;
        } else if kind == SecondaryWindowKind::WalkthroughReady {
            show_walkthrough_ready(app, &existing)?;
        } else if kind == SecondaryWindowKind::CallCard {
            place_call_card(&existing);
            let _ = existing.show();
        } else if !focus {
            reveal_without_focus(&existing)?;
        } else {
            let _ = existing.show();
            let _ = existing.set_focus();
        }
        return Ok(existing);
    }

    let window = build_secondary_window(app, kind, focus)?;
    reveal_new_window(app, &window, kind, focus)?;
    Ok(window)
}

/// Create the walkthrough panel without showing it.
pub fn prepare_walkthrough_panel(app: &AppHandle) -> Result<WebviewWindow, String> {
    let kind = SecondaryWindowKind::Walkthrough;
    if let Some(window) = app.get_webview_window(kind.label()) {
        return Ok(window);
    }
    build_secondary_window(app, kind, false)
}

fn build_secondary_window(
    app: &AppHandle,
    kind: SecondaryWindowKind,
    focus: bool,
) -> Result<WebviewWindow, String> {
    let (width, height) = kind.default_size();
    let mut builder =
        WebviewWindowBuilder::new(app, kind.label(), WebviewUrl::App(kind.route_url().into()))
            .title(kind.title())
            .inner_size(width, height)
            .always_on_top(true);

    match kind {
        SecondaryWindowKind::Overlay => unreachable!("handled above"),
        SecondaryWindowKind::Scratchpad => {
            let scale = text_scale(app);
            builder = builder
                .inner_size(width * scale, height * scale)
                .resizable(true)
                .skip_taskbar(false)
                .visible(false)
                .focused(focus);
            if let Some(ctrl) = app.try_state::<Arc<AppController>>() {
                builder = builder.always_on_top(
                    ctrl.core_settings_snapshot()
                        .general
                        .scratchpad_always_on_top,
                );
            }
        }
        SecondaryWindowKind::Snap => {
            return Err("Start Snap through the screenshot controller.".into());
        }
        SecondaryWindowKind::Walkthrough | SecondaryWindowKind::WalkthroughReady => {
            builder = builder
                .decorations(false)
                .transparent(true)
                // Each card draws its own edge. A native shadow also makes
                // Windows frame and fill the clear space around the card.
                .shadow(false)
                .resizable(false)
                .skip_taskbar(true)
                .visible(false)
                .focusable(false)
                .focused(false)
                .content_protected(true);
            if kind == SecondaryWindowKind::WalkthroughReady {
                builder = builder.visible_on_all_workspaces(cfg!(target_os = "macos"));
            }
        }
        SecondaryWindowKind::CallCard => {
            builder = builder
                .decorations(false)
                .resizable(false)
                .skip_taskbar(true)
                .visible(false)
                .focused(false);
        }
    }

    builder.build().map_err(|err| {
        warn!(
            window = kind.label(),
            "Failed to create secondary window: {err}"
        );
        format!("failed to create window `{}`: {err}", kind.label())
    })
}

fn reveal_new_window(
    app: &AppHandle,
    window: &WebviewWindow,
    kind: SecondaryWindowKind,
    focus: bool,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if kind == SecondaryWindowKind::Scratchpad
        && let Some(controller) = app.try_state::<Arc<AppController>>()
    {
        connect_focused_shortcuts(window, &controller);
    }
    if kind == SecondaryWindowKind::Scratchpad {
        if let Some((rect, screen)) = saved_window(window, WindowKind::Scratchpad) {
            let work = screen
                .work_area()
                .size
                .to_logical::<f64>(screen.scale_factor());
            let size = LogicalSize::new(
                f64::from(rect.width).max(300.).min(work.width),
                f64::from(rect.height).max(250.).min(work.height),
            );
            let _ = window.set_size(Size::Logical(size));
            let _ = place_in_work_area(window, &screen, size, Some(rect));
        }
        if focus {
            window.show().map_err(|err| err.to_string())?;
            let _ = window.set_focus();
        } else {
            reveal_without_focus(window)?;
        }
    } else if kind == SecondaryWindowKind::Walkthrough {
        show_walkthrough_panel(app, window)?;
    } else if kind == SecondaryWindowKind::WalkthroughReady {
        show_walkthrough_ready(app, window)?;
    } else if kind == SecondaryWindowKind::CallCard {
        place_call_card(window);
        window.show().map_err(|err| err.to_string())?;
    }

    Ok(())
}

/// Put the call card in the bottom right corner without taking focus from the call.
fn place_call_card(window: &WebviewWindow) {
    apply_overlay_non_activating(window);
    if let (Ok(Some(monitor)), Ok(size)) = (window.primary_monitor(), window.outer_size()) {
        let area = monitor.work_area();
        let margin = (16.0 * monitor.scale_factor()) as i32;
        let x = area.position.x + area.size.width as i32 - size.width as i32 - margin;
        let y = area.position.y + area.size.height as i32 - size.height as i32 - margin;
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

/// Hide a secondary window if it currently exists.
pub fn hide_secondary_window(app: &AppHandle, kind: SecondaryWindowKind) -> bool {
    if kind == SecondaryWindowKind::Snap {
        return crate::snap_windows::dismiss(app);
    }
    if let Some(existing) = app.get_webview_window(kind.label()) {
        if kind == SecondaryWindowKind::Scratchpad {
            save_window_geometry(app, kind.label());
            if let Some(ctrl) = app.try_state::<Arc<AppController>>()
                && let Err(error) = ctrl.scratchpad.flush(None)
            {
                let _ = app.emit_to(kind.label(), "scratchpad:error", error.to_string());
                return false;
            }
        }
        if matches!(
            kind,
            SecondaryWindowKind::Overlay
                | SecondaryWindowKind::Walkthrough
                | SecondaryWindowKind::WalkthroughReady
        ) {
            return set_overlay_visible(&existing, false).is_ok();
        }
        let _ = existing.hide();
        true
    } else {
        false
    }
}

/// Automatically show (non-activating) or hide the floating overlay window in response to
/// dictation/overlay lifecycle events.
pub fn sync_overlay_visibility(app: &AppHandle, should_show: bool) {
    if should_show {
        if let Err(err) = show_secondary_window(app, SecondaryWindowKind::Overlay) {
            warn!("Could not show non-activating overlay window: {err}");
        }
    } else {
        let _ = hide_secondary_window(app, SecondaryWindowKind::Overlay);
    }
}

fn main_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    app.get_webview_window(MAIN_WINDOW_LABEL)
        .ok_or_else(|| format!("main window `{MAIN_WINDOW_LABEL}` is not available"))
}

/// Minimize the main window to the taskbar.
pub fn minimize_main_window(app: &AppHandle) -> Result<(), String> {
    crate::startup::user_visibility(app);
    let win = main_window(app)?;
    win.minimize()
        .map_err(|err| format!("failed to minimize main window: {err}"))
}

/// Toggle maximized/restored state of the main window and return the new maximized state.
///
/// In non-resizable modes (e.g. Compact Mode), returns `Ok(false)` without maximizing.
pub fn toggle_maximize_main_window(app: &AppHandle) -> Result<bool, String> {
    let win = main_window(app)?;
    if !win.is_resizable().unwrap_or(true) {
        return Ok(false);
    }
    let currently_maximized = win
        .is_maximized()
        .map_err(|err| format!("failed to query main window maximized state: {err}"))?;
    if currently_maximized {
        win.unmaximize()
            .map_err(|err| format!("failed to unmaximize main window: {err}"))?;
        Ok(false)
    } else {
        win.maximize()
            .map_err(|err| format!("failed to maximize main window: {err}"))?;
        Ok(true)
    }
}

/// Return whether the main window is currently maximized.
pub fn is_main_window_maximized(app: &AppHandle) -> Result<bool, String> {
    let win = main_window(app)?;
    win.is_maximized()
        .map_err(|err| format!("failed to query main window maximized state: {err}"))
}

/// Explicit Quit skips close-to-tray, but always reviews interruptible work.
pub async fn close_main_window(app: &AppHandle, quit: bool) -> Result<(), String> {
    if quit {
        let ctrl = app
            .try_state::<Arc<AppController>>()
            .map(|state| Arc::clone(state.inner()))
            .ok_or("RustyWhisper is still starting. Try quitting again shortly.")?;
        if ctrl.reserve_user_quit().await? {
            save_window_geometry(app, MAIN_WINDOW_LABEL);
            save_window_geometry(app, SCRATCHPAD_WINDOW_LABEL);
            let _ = ctrl.shutdown();
            app.exit(0);
        }
        return Ok(());
    }
    let win = main_window(app)?;
    win.close()
        .map_err(|err| format!("failed to close main window: {err}"))
}

/// Native menu and window events must leave the event loop free for the dialog.
pub(crate) fn request_native_quit(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(message) = close_main_window(&app, true).await {
            warn!(%message, "Could not quit");
            let _ = app.emit_to(
                MAIN_WINDOW_LABEL,
                "toast",
                serde_json::json!({
                    "message": message, "tone": "warning"
                }),
            );
        }
    });
}

/// Hide the main window to the system tray (falling back to OS minimize if no tray icon exists).
pub fn hide_main_window_to_tray(app: &AppHandle) -> Result<(), String> {
    crate::startup::user_visibility(app);
    let win = main_window(app)?;
    if app.tray_by_id(TRAY_ID).is_some() {
        win.hide()
            .map_err(|err| format!("failed to hide main window to tray: {err}"))
    } else {
        win.minimize()
            .map_err(|err| format!("failed to minimize main window: {err}"))
    }
}

/// Begin dragging the frameless main window from the custom title bar.
pub fn start_dragging_main_window(app: &AppHandle) -> Result<(), String> {
    let win = main_window(app)?;
    win.start_dragging()
        .map_err(|err| format!("failed to start dragging main window: {err}"))
}

/// The current mode and text size, and the size the user left each resizable mode at.
#[derive(Default)]
pub struct MainWindowLayout {
    mode: Option<DesktopMode>,
    scale: u16,
    /// What was last asked for, to tell a small screen's limit from the user's own resize.
    applied: Option<LogicalSize<f64>>,
    normal: Option<SizedAt>,
    host: Option<SizedAt>,
}

#[derive(Clone, Copy)]
struct SizedAt {
    size: LogicalSize<f64>,
    scale: u16,
}

fn allows_geometry() -> bool {
    !cfg!(target_os = "linux") || std::env::var_os("WAYLAND_DISPLAY").is_none()
}

/// Position in the display's logical coordinate system, retaining its desktop
/// origin (which may be negative). This also accepts original Qt positions.
fn physical_position(g: Geometry, origin: (i32, i32), scale: f64) -> (i32, i32) {
    let pixel = |v: i32, base: i32| {
        ((f64::from(v) - f64::from(base)) * scale + f64::from(base)).round() as i32
    };
    (pixel(g.x, origin.0), pixel(g.y, origin.1))
}

fn saved_window(win: &WebviewWindow, kind: WindowKind) -> Option<(Geometry, tauri::Monitor)> {
    if !allows_geometry() {
        return None;
    }
    let settings = win
        .try_state::<Arc<AppController>>()?
        .core_settings_snapshot();
    let g = kind.restore(&settings.general)?;
    let screen = win
        .available_monitors()
        .ok()?
        .into_iter()
        .filter_map(|screen| {
            let origin = screen.position();
            let scale = screen.scale_factor();
            let (x, y) = physical_position(g, (origin.x, origin.y), scale);
            let area = screen.work_area();
            let overlaps = |pos: i32, len: u32, base: i32, size: u32| {
                let offset = f64::from(pos) - f64::from(base);
                offset < f64::from(size) && offset + f64::from(len.max(1)) * scale > 0.
            };
            if !overlaps(x, g.width, area.position.x, area.size.width)
                || !overlaps(y, g.height, area.position.y, area.size.height)
            {
                return None;
            }
            // Prefer the monitor containing the top-left corner for a window
            // straddling a display boundary, even if another screen is enumerated first.
            let contains_origin = x >= area.position.x && y >= area.position.y;
            Some((contains_origin, screen))
        })
        .max_by_key(|(contains, _)| *contains)?
        .1;
    Some((g, screen))
}

fn place_in_work_area(
    win: &WebviewWindow,
    monitor: &tauri::Monitor,
    target: LogicalSize<f64>,
    restore: Option<Geometry>,
) -> Result<(), String> {
    if !allows_geometry() {
        return Ok(());
    }
    let (Ok(pos), Ok(outer), Ok(inner)) =
        (win.outer_position(), win.outer_size(), win.inner_size())
    else {
        return Ok(());
    };
    // Linux applies a resize later, so add the frame to the size that was asked for.
    let mut size = target.to_physical::<u32>(monitor.scale_factor());
    size.width += outer.width.saturating_sub(inner.width);
    size.height += outer.height.saturating_sub(inner.height);
    let area = monitor.work_area();
    let origin = monitor.position();
    let (x, y) = restore.map_or((pos.x, pos.y), |g| {
        physical_position(g, (origin.x, origin.y), monitor.scale_factor())
    });
    let x = x.clamp(
        area.position.x,
        area.position.x + area.size.width.saturating_sub(size.width) as i32,
    );
    let y = y.clamp(
        area.position.y,
        area.position.y + area.size.height.saturating_sub(size.height) as i32,
    );
    if (x, y) != (pos.x, pos.y) {
        win.set_position(tauri::PhysicalPosition::new(x, y))
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

fn current_geometry(win: &WebviewWindow) -> Option<Geometry> {
    if !allows_geometry() || win.is_maximized().ok()? || win.is_minimized().ok()? {
        return None;
    }
    let pos = win.outer_position().ok()?;
    let screen = win.current_monitor().ok()??;
    let origin = screen.position();
    let scale = screen.scale_factor();
    let logical = |v: i32, base: i32| {
        ((f64::from(v) - f64::from(base)) / scale + f64::from(base)).round() as i32
    };
    let size = win.inner_size().ok()?.to_logical::<u32>(scale);
    Some(Geometry {
        x: logical(pos.x, origin.x),
        y: logical(pos.y, origin.y),
        width: size.width,
        height: size.height,
    })
}

pub(crate) fn save_window_geometry(app: &AppHandle, label: &str) {
    let Some(ctrl) = app.try_state::<Arc<AppController>>() else {
        return;
    };
    let Some(rect) = app
        .get_webview_window(label)
        .as_ref()
        .and_then(current_geometry)
    else {
        return;
    };
    let kind = match label {
        MAIN_WINDOW_LABEL => {
            let Some(state) = app.try_state::<std::sync::Mutex<MainWindowLayout>>() else {
                return;
            };
            let layout = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(mode) = layout.mode else { return };
            WindowKind::Main(mode)
        }
        SCRATCHPAD_WINDOW_LABEL => WindowKind::Scratchpad,
        _ => return,
    };
    if let Err(error) = ctrl.remember_geometry(kind, rect) {
        warn!(%error, "Could not remember window position");
    }
}

pub(crate) fn schedule_geometry_save(app: &AppHandle, label: &str) {
    static MAIN: AtomicU64 = AtomicU64::new(0);
    static PAD: AtomicU64 = AtomicU64::new(0);
    let (revision, label) = match label {
        MAIN_WINDOW_LABEL => (&MAIN, MAIN_WINDOW_LABEL),
        SCRATCHPAD_WINDOW_LABEL => (&PAD, SCRATCHPAD_WINDOW_LABEL),
        _ => return,
    };
    let this = revision.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if revision.load(Ordering::Relaxed) == this {
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if revision.load(Ordering::Relaxed) == this {
                    save_window_geometry(&handle, label);
                }
            });
        }
    });
}

impl MainWindowLayout {
    fn size_of(&mut self, mode: DesktopMode) -> Option<&mut Option<SizedAt>> {
        match mode {
            DesktopMode::Normal => Some(&mut self.normal),
            DesktopMode::Host => Some(&mut self.host),
            DesktopMode::Compact => None,
        }
    }

    /// Move to `spec`'s mode at `scale` percent text size. `current` is the window's size
    /// now, `saved` is the size from the last run, and `screen` is the room available.
    fn target(
        &mut self,
        spec: MainWindowLayoutSpec,
        mode: DesktopMode,
        scale: u16,
        current: Option<LogicalSize<f64>>,
        saved: Option<LogicalSize<f64>>,
        screen: Option<LogicalSize<f64>>,
    ) -> MainWindowLayoutSpec {
        let previous_scale = self.scale;
        let untouched = |size: &LogicalSize<f64>| {
            self.applied.is_some_and(|applied| {
                (size.width - applied.width).abs() < 2. && (size.height - applied.height).abs() < 2.
            })
        };
        if let Some(size) = current.filter(|size| !untouched(size))
            && let Some(slot) = self.mode.and_then(|mode| self.size_of(mode))
        {
            *slot = Some(SizedAt {
                size,
                scale: previous_scale,
            });
        }
        self.mode = Some(mode);
        self.scale = scale;
        let mut spec = spec.scaled(scale);
        if let Some(slot) = self.size_of(mode)
            && let Some(SizedAt { size, scale: from }) =
                (*slot).or(saved.map(|size| SizedAt { size, scale }))
        {
            spec.width = scaled_size(size.width, scale, from).max(spec.min_width);
            spec.height = scaled_size(size.height, scale, from).max(spec.min_height);
            *slot = Some(SizedAt {
                size: LogicalSize::new(spec.width, spec.height),
                scale,
            });
        }
        if let Some(screen) = screen {
            spec = spec.clamped_to_monitor(screen.width, screen.height);
        }
        self.applied = Some(LogicalSize::new(spec.width, spec.height));
        spec
    }
}

/// Apply a layout mode (`normal`, `compact`, `host`) and text size to the primary window,
/// updating resizability, minimum size, target size, and window title.
pub fn set_main_window_layout_mode(
    app: &AppHandle,
    mode: MainWindowLayoutMode,
    font_scale: u16,
) -> Result<(), String> {
    let win = main_window(app)?;
    let is_maximized = win.is_maximized().unwrap_or(false);
    let current = if is_maximized {
        None
    } else {
        win.inner_size()
            .ok()
            .zip(win.scale_factor().ok())
            .map(|(size, scale)| size.to_logical(scale))
    };
    let desktop = match mode {
        MainWindowLayoutMode::Compact => DesktopMode::Compact,
        MainWindowLayoutMode::Host => DesktopMode::Host,
        _ => DesktopMode::Normal,
    };
    let state = app.state::<std::sync::Mutex<MainWindowLayout>>();
    let previous = state.lock().map_err(|e| e.to_string())?.mode;
    let switching = previous != Some(desktop);
    if switching && previous.is_some() {
        save_window_geometry(app, MAIN_WINDOW_LABEL);
    }
    let stored = switching
        .then(|| saved_window(&win, WindowKind::Main(desktop)))
        .flatten();
    let (rect, monitor) = match stored {
        Some((rect, monitor)) => (Some(rect), Some(monitor)),
        None => (None, win.current_monitor().ok().flatten()),
    };
    let screen = monitor.as_ref().map(|monitor| {
        let scale = monitor.scale_factor().max(1.0);
        monitor.work_area().size.to_logical::<f64>(scale)
    });
    let spec = state.lock().map_err(|e| e.to_string())?.target(
        MainWindowLayoutSpec::for_mode(mode),
        desktop,
        font_scale.clamp(90, 130),
        current,
        rect.map(|rect| LogicalSize::new(f64::from(rect.width), f64::from(rect.height))),
        screen,
    );

    let tabbed = matches!(
        mode,
        MainWindowLayoutMode::Normal
            | MainWindowLayoutMode::Meeting
            | MainWindowLayoutMode::Walkthrough
    );
    if is_maximized && !tabbed {
        let _ = win.unmaximize();
    }

    // Temporarily ensure resizability before applying new size/min-size constraints so
    // transitioning out of non-resizable Compact Mode never blocks resizing.
    win.set_resizable(true)
        .map_err(|err| format!("failed to update window resizability: {err}"))?;
    win.set_min_size(Some(Size::Logical(LogicalSize::new(
        spec.min_width,
        spec.min_height,
    ))))
    .map_err(|err| format!("failed to set window min size: {err}"))?;

    if !(is_maximized && tabbed) {
        win.set_size(Size::Logical(LogicalSize::new(spec.width, spec.height)))
            .map_err(|err| format!("failed to resize main window: {err}"))?;
        // Keep the title bar and right edge reachable when expanding the window.
        if let Some(monitor) = monitor {
            place_in_work_area(
                &win,
                &monitor,
                LogicalSize::new(spec.width, spec.height),
                rect,
            )?;
        }
    }

    if !spec.resizable {
        win.set_resizable(false)
            .map_err(|err| format!("failed to lock window resizability: {err}"))?;
    }

    let _ = win.set_title(spec.title);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walkthrough_ready_uses_its_own_route_and_the_bottom_right_work_area() {
        let kind = SecondaryWindowKind::WalkthroughReady;
        assert_eq!(kind.label(), "walkthrough-ready");
        assert_eq!(SecondaryWindowKind::parse(kind.label()), None);
        assert_eq!(kind.route_url(), "index.html?window=walkthrough-ready");
        assert_eq!(kind.default_size(), (420.0, 200.0));
        let work = PhysicalRect {
            position: (0, 0).into(),
            size: (1920, 1040).into(),
        };
        let card = walkthrough_ready_bounds(&work, 1.0, kind.default_size().1);
        assert_eq!(card.position, (1482, 822).into());
        assert_eq!(card.size, (420, 200).into());
    }

    #[test]
    fn walkthrough_ready_menu_grows_up_and_shrinks_back_to_measured_content() {
        let work = PhysicalRect {
            position: (-1920, -100).into(),
            size: (1920, 1040).into(),
        };
        let menu = walkthrough_ready_bounds(&work, 1.5, 400.5);
        assert_eq!(menu.position, (-657, 312).into());
        assert_eq!(menu.size, (630, 601).into());
        let card = walkthrough_ready_bounds(&work, 1.5, 150.0);
        assert_eq!(card.position, (-657, 688).into());
        assert_eq!(card.size, (630, 225).into());
    }

    #[test]
    fn walkthrough_ready_large_menu_fits_small_work_area() {
        let work = PhysicalRect {
            position: (80, 40).into(),
            size: (360, 480).into(),
        };
        let card = walkthrough_ready_bounds(&work, 1.25, 1024.0);
        assert_eq!(card.position, (103, 63).into());
        assert_eq!(card.size, (314, 434).into());
    }

    #[test]
    fn saved_positions_scale_around_the_monitor_origin() {
        let rect = Geometry {
            x: -1200,
            y: -300,
            width: 650,
            height: 620,
        };
        assert_eq!(physical_position(rect, (-1600, -400), 1.5), (-1000, -250));
        assert_eq!(physical_position(rect, (-1600, -400), 1.), (-1200, -300));
    }

    #[test]
    fn layout_mode_parses_expected_aliases_and_rejects_unknown() {
        assert_eq!(
            MainWindowLayoutMode::parse("normal"),
            Some(MainWindowLayoutMode::Normal)
        );
        assert_eq!(
            MainWindowLayoutMode::parse(" Normal "),
            Some(MainWindowLayoutMode::Normal)
        );
        assert_eq!(
            MainWindowLayoutMode::parse("compact"),
            Some(MainWindowLayoutMode::Compact)
        );
        assert_eq!(
            MainWindowLayoutMode::parse("HOST"),
            Some(MainWindowLayoutMode::Host)
        );
        assert_eq!(MainWindowLayoutMode::parse("unknown"), None);
    }

    #[test]
    fn workspace_tabs_share_one_size_and_fit_small_screens() {
        for tab in ["normal", "walkthrough", "meeting"] {
            let spec = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::parse(tab).unwrap());
            assert_eq!((spec.width, spec.height), (1216., 740.));
            let small = spec.clamped_to_monitor(800., 600.);
            assert!(small.width <= 800. && small.height <= 600.);
        }
    }

    #[test]
    fn text_size_scales_the_window_the_user_chose() {
        use DesktopMode::{Compact, Normal};
        let normal = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::Normal);
        let compact = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::Compact);
        let size = |spec: MainWindowLayoutSpec| (spec.width, spec.height);
        let window = |w, h| Some(LogicalSize::new(w, h));
        let mut state = MainWindowLayout::default();

        // The configured size on screen at launch is not a choice; the saved one is.
        let start = window(1216., 740.);
        let spec = state.target(normal, Normal, 100, start, window(1000., 700.), None);
        assert_eq!(size(spec), (1000., 700.));
        let spec = state.target(normal, Normal, 130, window(1100., 800.), None, None);
        assert_eq!(size(spec), (1430., 1040.));
        assert_eq!((spec.min_width, spec.min_height), (845., 858.));

        // Compact Mode grows with its text, and its size never becomes the studio's.
        let spec = state.target(compact, Compact, 130, window(1430., 1040.), None, None);
        assert_eq!(size(spec), (546., 325.));
        assert_eq!((spec.min_width, spec.min_height), size(spec));
        let saved = window(1430., 1040.);
        let spec = state.target(normal, Normal, 100, window(546., 325.), saved, None);
        assert_eq!(size(spec), (1100., 800.));
    }

    #[test]
    fn a_small_screen_does_not_shrink_the_size_to_return_to() {
        let normal = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::Normal);
        let screen = Some(LogicalSize::new(1366., 768.));
        let mut state = MainWindowLayout::default();
        state.target(normal, DesktopMode::Normal, 100, None, None, screen);
        let current = Some(LogicalSize::new(1216., 700.));
        let large = state.target(normal, DesktopMode::Normal, 130, current, None, screen);
        assert_eq!((large.width, large.height), (1342., 720.));
        let current = Some(LogicalSize::new(1342., 720.));
        let back = state.target(normal, DesktopMode::Normal, 100, current, None, screen);
        assert_eq!((back.width, back.height), (1216., 700.));
    }

    #[test]
    fn layout_spec_matches_upstream_openwhisper_geometry() {
        let normal = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::Normal);
        assert_eq!(normal.width, 1216.0);
        assert_eq!(normal.height, 740.0);
        assert_eq!(normal.min_width, 650.0);
        assert_eq!(normal.min_height, 660.0);
        assert!(normal.resizable);
        assert_eq!(normal.title, "RustyWhisper");

        let compact = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::Compact);
        assert_eq!(compact.width, 420.0);
        assert_eq!(compact.height, 250.0);
        assert_eq!(compact.min_width, 420.0);
        assert_eq!(compact.min_height, 250.0);
        assert!(!compact.resizable);

        let host = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::Host);
        assert_eq!(host.width, 1180.0);
        assert_eq!(host.height, 900.0);
        assert_eq!(host.min_width, 900.0);
        assert_eq!(host.min_height, 660.0);
        assert!(host.resizable);
        assert_eq!(host.title, "RustyWhisper Host");
    }

    #[test]
    fn monitor_clamping_preserves_dimensions_on_1080p_and_clamps_on_small_laptop() {
        let host = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::Host);
        let full_hd = host.clamped_to_monitor(1920.0, 1080.0);
        assert_eq!(full_hd.width, 1180.0);
        assert_eq!(full_hd.height, 900.0);
        assert_eq!(full_hd.min_width, 900.0);
        assert_eq!(full_hd.min_height, 660.0);

        let laptop = host.clamped_to_monitor(1366.0, 768.0);
        assert_eq!(laptop.width, 1180.0);
        assert_eq!(laptop.height, 720.0);
        assert!(laptop.min_width <= laptop.width);
        assert!(laptop.min_height <= laptop.height);

        let compact = MainWindowLayoutSpec::for_mode(MainWindowLayoutMode::Compact)
            .clamped_to_monitor(1366.0, 768.0);
        assert_eq!(compact.width, 420.0);
        assert_eq!(compact.height, 250.0);
    }

    #[test]
    fn tauri_conf_matches_frameless_upstream_main_window_geometry() {
        let raw = include_str!("../tauri.conf.json");
        let parsed: serde_json::Value =
            serde_json::from_str(raw).expect("valid tauri.conf.json JSON");
        let main = parsed["app"]["windows"]
            .as_array()
            .and_then(|wins| wins.iter().find(|w| w["label"] == MAIN_WINDOW_LABEL))
            .expect("main window config present");

        assert_eq!(main["decorations"], serde_json::json!(false));
        assert_eq!(main["width"], serde_json::json!(1216));
        assert_eq!(main["height"], serde_json::json!(740));
        assert_eq!(main["minWidth"], serde_json::json!(650));
        assert_eq!(main["minHeight"], serde_json::json!(660));
        assert_eq!(main["resizable"], serde_json::json!(true));
        assert_eq!(main["center"], serde_json::json!(true));
    }

    #[test]
    fn default_capability_allows_frameless_window_controls() {
        let raw = include_str!("../capabilities/default.json");
        let parsed: serde_json::Value =
            serde_json::from_str(raw).expect("valid capabilities/default.json JSON");
        let perms: Vec<&str> = parsed["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();

        for required in [
            "core:default",
            "core:window:allow-start-dragging",
            "core:window:allow-minimize",
            "core:window:allow-toggle-maximize",
            "core:window:allow-close",
            "core:window:allow-set-size",
            "core:window:allow-set-resizable",
            "core:window:allow-set-min-size",
        ] {
            assert!(
                perms.contains(&required),
                "missing required capability permission `{required}`"
            );
        }
    }
}
