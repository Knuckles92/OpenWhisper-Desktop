//! Native Snap coordination. The screen is frozen before any picker becomes visible.
//! Each display gets its own webview and only receives that display's pixels.
use crate::{controller::AppController, phase8_dtos::CaptureRegionInput};
use ow_core::WalkthroughSnapMode as Mode;
use ow_meeting::screenshots::{MeetingScreenshot, ScreenshotTarget};
use ow_platform::capture::CaptureRect;
use ow_walkthrough::snap::{Point, Rect, WindowInfo, window_targets};
use ow_walkthrough::snap_session::{Request, Sequence, Source, Start, window_crop};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SnapFrame {
    width: i32,
    height: i32,
    image_url: String,
    targets: Vec<Rect>,
    walkthrough: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    meeting_seconds: Option<u64>,
}

#[derive(Default)]
struct Active {
    sequence: Sequence,
    guide: Option<String>,
    // Only this native session knows the destination. A picker webview
    // cannot choose a meeting or turn a standalone copy into a saved image.
    meeting: Option<ScreenshotTarget>,
    frames: HashMap<String, Option<SnapFrame>>,
    selected: Option<String>,
    ready: std::collections::HashSet<String>,
    keep_requested: bool,
    positioned: bool,
    counting: bool,
}

#[derive(Default)]
pub struct SnapWindows(Mutex<Active>);

fn state<T>(app: &AppHandle, update: impl FnOnce(&mut Active) -> T) -> T {
    let windows = app.state::<SnapWindows>();
    let mut active = windows
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    update(&mut active)
}

fn report(app: &AppHandle, message: String) {
    tracing::warn!("Snap: {message}");
    let _ = app.emit("toast", json!({"tone":"warning","message":message}));
    let _ = app.emit("snap:error", json!({"message":message}));
}

pub(crate) fn countdown(app: &AppHandle, id: Option<&str>, seconds: u8) {
    let _ = app.emit("snap:countdown", json!({"id":id,"seconds":seconds}));
}

fn close(app: &AppHandle, token: u64) {
    let Some((labels, guide, finish, restore)) = state(app, |s| {
        if !s.sequence.current(token) {
            return None;
        }
        let finish = s.sequence.close(token);
        let labels = std::mem::take(&mut s.frames)
            .into_keys()
            .collect::<Vec<_>>();
        s.selected = None;
        s.ready.clear();
        s.keep_requested = false;
        s.positioned = false;
        s.counting = false;
        Some((labels, s.guide.take(), finish, s.meeting.take().is_some()))
    }) else {
        return;
    };
    countdown(app, guide.as_deref(), 0);
    if let Some(id) = guide.as_deref() {
        crate::live_windows::suspend(app, id, false);
    }
    for name in labels {
        if let Some(win) = app.get_webview_window(&name) {
            let _ = win.destroy();
        }
    }
    if restore {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            crate::windows::show_main_window(&handle);
        });
    }
    if let Some(id) = finish {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Err(err) = app
                .state::<Arc<AppController>>()
                .stop_interactive_walkthrough(&id)
            {
                report(&app, err.to_string());
            }
        });
    }
}

pub fn dismiss(app: &AppHandle) -> bool {
    let Some(token) = state(app, |s| {
        let token = s.sequence.token();
        s.sequence.current(token).then_some(token)
    }) else {
        return false;
    };
    close(app, token);
    true
}

pub fn discard_for(app: &AppHandle, id: &str) {
    if let Some(token) = state(app, |s| {
        s.sequence.for_guide(id).then(|| s.sequence.token())
    }) {
        close(app, token);
    }
}

fn keep(app: &AppHandle) {
    let selected = state(app, |s| {
        if s.ready.len() != s.frames.len() || !s.positioned {
            s.keep_requested = true;
            return None;
        }
        s.selected.clone()
    });
    if let Some(label) = selected {
        let _ = app.emit_to(&label, "snap:keep", ());
    }
}

// The browser may need several frames to decode a large PNG. Never obscure
// the desktop with a blank webview or show one monitor ahead of another.
fn reveal(app: &AppHandle, token: u64) -> Result<(), String> {
    let Some((labels, preferred, pending)) = state(app, |s| {
        if !s.sequence.current(token) || !s.positioned || s.ready.len() != s.frames.len() {
            return None;
        }
        Some((
            s.ready.iter().cloned().collect::<Vec<_>>(),
            s.selected.clone(),
            std::mem::take(&mut s.keep_requested),
        ))
    }) else {
        return Ok(());
    };
    for label in labels {
        if let Some(win) = app.get_webview_window(&label) {
            win.show().map_err(|e| e.to_string())?;
        }
    }
    if let Some(win) = preferred.and_then(|name| app.get_webview_window(&name)) {
        let _ = win.set_focus();
    }
    if pending {
        keep(app);
    }
    Ok(())
}

#[tauri::command]
pub fn snap_ready(window: WebviewWindow) -> Result<(), String> {
    let app = window.app_handle();
    let Some(token) = state(app, |s| {
        if !s.frames.contains_key(window.label()) || !s.ready.insert(window.label().to_owned()) {
            return None;
        }
        Some(s.sequence.token())
    }) else {
        return Ok(());
    };
    if let Err(message) = reveal(app, token) {
        close(app, token);
        report(app, message.clone());
        return Err(message);
    }
    Ok(())
}

pub fn finish_open_snap(app: &AppHandle, id: &str) -> bool {
    if state(app, |s| s.sequence.finish_after_selection(id)) {
        keep(app);
        true
    } else {
        discard_for(app, id);
        false
    }
}

pub fn discard_meeting(app: &AppHandle, id: &str) {
    if let Some(token) = state(app, |s| {
        s.meeting
            .as_ref()
            .filter(|m| m.meeting_id == id)
            .map(|_| s.sequence.token())
    }) {
        close(app, token);
    }
}

pub fn request(app: &AppHandle, req: Request) {
    // A generic Screenshot shortcut must never save a pending meeting region.
    if state(app, |s| s.meeting.is_some()) {
        return;
    }
    if let Some(id) = req.walkthrough_id.as_deref()
        && !state(app, |s| s.sequence.for_guide(id))
    {
        if crate::live_windows::route(app, id, &req) {
            return;
        }
        crate::live_windows::suspend(app, id, true);
    }
    let step = state(app, |s| {
        if s.meeting.is_some() {
            return Start::Busy;
        }
        let next = s.sequence.start(&req);
        if let Start::Capture { seconds, .. } = next {
            s.guide.clone_from(&req.walkthrough_id);
            s.counting = seconds > 0;
        }
        next
    });
    let (token, seconds) = match step {
        Start::Keep => return keep(app),
        Start::Busy => return,
        Start::Capture { token, seconds } => (token, seconds),
    };
    start_capture(app, token, seconds, req, false);
}

fn start_capture(app: &AppHandle, token: u64, seconds: u8, req: Request, hidden_main: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if hidden_main || req.source == Source::Tray {
            std::thread::sleep(Duration::from_millis(160));
        }
        for second in (1..=seconds).rev() {
            if !state(&app, |s| s.sequence.current(token)) {
                return;
            }
            countdown(&app, req.walkthrough_id.as_deref(), second);
            std::thread::sleep(Duration::from_secs(1));
        }
        if !state(&app, |s| {
            if !s.sequence.grab(token) {
                return false;
            }
            s.counting = false;
            true
        }) {
            return;
        }
        countdown(&app, req.walkthrough_id.as_deref(), 0);
        if let Err(message) = capture(&app, token, &req) {
            close(&app, token);
            report(&app, message);
        }
    });
}

pub(crate) fn geometry(rect: CaptureRect) -> Rect {
    Rect::new(rect.x, rect.y, rect.width as i32, rect.height as i32)
}

pub(crate) fn region(rect: Rect) -> CaptureRegionInput {
    CaptureRegionInput {
        x: rect.x,
        y: rect.y,
        width: rect.width as u32,
        height: rect.height as u32,
    }
}

pub(crate) fn window_list(app: &AppHandle, ctrl: &AppController) -> Vec<WindowInfo> {
    #[cfg(not(windows))]
    let _ = app;
    let mut windows = Vec::new();

    #[cfg(windows)]
    let own: Vec<_> = app
        .webview_windows()
        .values()
        .filter_map(|w| w.hwnd().ok().map(|h| h.0 as usize))
        .collect();
    for win in ctrl.screen_capture.list_windows().unwrap_or_default() {
        if !win.is_pickable() {
            continue;
        }
        #[cfg(windows)]
        let ours = own.contains(&win.handle);
        #[cfg(not(windows))]
        let ours = win.title == "RustyWhisper" || win.title.starts_with("RustyWhisper ");
        windows.push(WindowInfo {
            id: win.handle as u64,
            title: win.title,
            frame: geometry(win.bounds),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: ours,
        });
    }

    windows
}

fn capture(app: &AppHandle, token: u64, req: &Request) -> Result<(), String> {
    let ctrl = app.state::<Arc<AppController>>();
    if let Some(id) = req.walkthrough_id.as_deref()
        && !ctrl
            .get_walkthrough_detail(id)
            .is_some_and(|w| w.status == "capturing")
    {
        close(app, token);
        return Ok(());
    }
    let meeting = state(app, |s| s.meeting.clone());
    if let Some(target) = &meeting
        && !ctrl.meeting_screenshot_is_current(target)
    {
        close(app, token);
        return Ok(());
    }
    let pos = app.cursor_position().ok();
    let mut displays = ctrl
        .screen_capture
        .list_monitors()
        .map_err(|e| e.to_string())?;
    displays.retain(|m| !m.bounds.is_empty());
    displays.sort_by_key(|m| {
        if pos.is_some_and(|p| m.bounds.contains_point(p.x as i32, p.y as i32)) {
            0
        } else if m.is_primary {
            1
        } else {
            2
        }
    });
    let display = displays
        .first()
        .ok_or("No screen is available to capture.")?;
    let pointer = pos.map_or(Point::new(display.bounds.x, display.bounds.y), |p| {
        Point::new(p.x as i32, p.y as i32)
    });
    let windows = if req.mode == Mode::Screen {
        vec![]
    } else {
        window_list(app, &ctrl)
    };
    if let Some(id) = req.walkthrough_id.as_deref()
        && matches!(req.mode, Mode::Screen | Mode::Window)
    {
        let bounds = geometry(display.bounds);
        let rect = if req.mode == Mode::Window {
            window_crop(bounds, pointer, req.source, &windows)
                .ok_or("No window found on this screen. Choose Region to select an area.")?
        } else {
            bounds
        };
        if state(app, |s| s.sequence.current(token)) {
            let detail = ctrl
                .capture_live_shot(id, Some(region(rect)))
                .map_err(|e| e.to_string())?;
            close(app, token);
            crate::live_windows::flight::offer(app, rect, detail);
        }
        return Ok(());
    }

    let mut frozen = Vec::new();
    for (index, monitor) in displays.iter().enumerate() {
        if !state(app, |s| s.sequence.current(token)) {
            return Ok(());
        }
        let bounds = geometry(monitor.bounds);
        let image_url = match ctrl.standalone_snapshot(Some(region(bounds))) {
            Ok(image) => image,
            Err(_) if index > 0 => continue,
            Err(err) => return Err(err.to_string()),
        };
        let targets = window_targets(bounds, &windows)
            .into_iter()
            .map(|r| Rect::new(r.x - bounds.x, r.y - bounds.y, r.width, r.height))
            .collect();
        let frame = SnapFrame {
            width: bounds.width,
            height: bounds.height,
            image_url,
            targets,
            walkthrough: req.walkthrough_id.is_some(),
            meeting_seconds: meeting.as_ref().map(|m| m.seconds),
        };
        frozen.push((format!("snap-{token}-{index}"), bounds, frame));
    }
    let mut layout = Vec::new();
    if !state(app, |s| {
        if !s.sequence.select(token) {
            return false;
        }
        for (name, rect, frame) in frozen {
            if layout.is_empty() {
                s.selected = Some(name.clone());
            }
            layout.push((name.clone(), rect));
            s.frames.insert(name, Some(frame));
        }
        true
    }) {
        return Ok(());
    }

    for (name, rect) in layout {
        let win =
            WebviewWindowBuilder::new(app, &name, WebviewUrl::App("index.html?window=snap".into()))
                .title("RustyWhisper Snap")
                .skip_taskbar(true)
                .always_on_top(true)
                .visible(false)
                .decorations(false)
                .resizable(false)
                .shadow(false)
                .focused(false)
                .build()
                .map_err(|e| e.to_string())?;
        if !state(app, |s| s.sequence.current(token)) {
            let _ = win.destroy();
            return Ok(());
        }
        win.set_position(tauri::PhysicalPosition::new(rect.x, rect.y))
            .map_err(|e| e.to_string())?;
        win.set_size(tauri::PhysicalSize::new(
            rect.width as u32,
            rect.height as u32,
        ))
        .map_err(|e| e.to_string())?;
        let handle = app.clone();
        win.on_window_event(move |ev| {
            if matches!(
                ev,
                tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
            ) {
                close(&handle, token);
            }
        });
    }
    state(app, |s| {
        if s.sequence.current(token) {
            s.positioned = true;
        }
    });
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(15)).await;
        if state(&handle, |s| {
            s.sequence.current(token) && s.ready.len() != s.frames.len()
        }) {
            close(&handle, token);
            report(
                &handle,
                "The screenshot did not load. Please try again.".into(),
            );
        }
    });
    reveal(app, token)
}

/// Freeze the meeting time before the main window goes away. Only the
/// originating session can save the selection, including after a late Keep.
#[tauri::command]
pub async fn request_meeting_snap(
    window: WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
    meeting_id: String,
) -> Result<(), String> {
    if window.label() != crate::windows::MAIN_WINDOW_LABEL
        || !window.is_visible().unwrap_or(false)
        || window.is_minimized().unwrap_or(true)
    {
        return Err("Open the meeting to take a screenshot.".into());
    }
    let ctrl = Arc::clone(ctrl.inner());
    let target =
        tauri::async_runtime::spawn_blocking(move || ctrl.begin_meeting_screenshot(&meeting_id))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
    let app = window.app_handle();
    let req = Request::new(None, Source::Panel, Mode::Region, None);
    let token = state(app, |s| {
        if s.sequence.current(s.sequence.token()) {
            return None;
        }
        let Start::Capture { token, .. } = s.sequence.start(&req) else {
            return None;
        };
        s.meeting = Some(target);
        Some(token)
    })
    .ok_or("Finish the open screenshot first.")?;

    if let Err(err) = window.hide() {
        close(app, token);
        return Err(err.to_string());
    }
    // An end or pause on a different thread may have closed the picker
    // between registration and hiding the main window.
    if !state(app, |s| s.sequence.current(token)) {
        crate::windows::show_main_window(app);
        return Ok(());
    }
    start_capture(app, token, 0, req, true);
    Ok(())
}

#[tauri::command]
pub async fn list_meeting_screenshots(
    ctrl: State<'_, Arc<AppController>>,
    meeting_id: String,
) -> Result<Vec<MeetingScreenshot>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.list_meeting_screenshots(&meeting_id)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn read_meeting_screenshot(
    ctrl: State<'_, Arc<AppController>>,
    meeting_id: String,
    id: String,
) -> Result<tauri::ipc::Response, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.read_meeting_screenshot(&meeting_id, &id)
            .map(tauri::ipc::Response::new)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn save_meeting_screenshot_as(
    ctrl: State<'_, Arc<AppController>>,
    meeting_id: String,
    id: String,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let seconds = ctrl
            .list_meeting_screenshots(&meeting_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or("Screenshot is no longer available.")?
            .seconds;
        let bytes = ctrl
            .read_meeting_screenshot(&meeting_id, &id)
            .map_err(|e| e.to_string())?;
        let name = format!(
            "meeting-{:02}-{:02}-{:02}.png",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        );
        let Some(path) = ctrl.file_picker.pick_export_destination(&name, "png")? else {
            return Ok(false);
        };
        ow_platform::export::save_file(&path, &bytes)?;
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn request_walkthrough_snap(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    mode: Option<Mode>,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.request_snap(Source::Panel, Some(&id), mode)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn cancel_snap_countdown(app: AppHandle, id: String) {
    crate::live_windows::cancel_countdown(&app, &id);
    if let Some(token) = state(&app, |s| {
        (s.counting && s.sequence.for_guide(&id)).then(|| s.sequence.token())
    }) {
        close(&app, token);
    }
}

#[tauri::command]
pub fn get_snap_frame(window: WebviewWindow) -> Result<SnapFrame, String> {
    state(window.app_handle(), |s| {
        s.frames.get_mut(window.label()).and_then(Option::take)
    })
    .ok_or_else(|| "This screenshot is no longer available.".to_owned())
}

#[tauri::command]
pub fn choose_snap_screen(window: WebviewWindow) {
    let app = window.app_handle();
    let others = state(app, |s| {
        if !s.frames.contains_key(window.label()) {
            return Vec::new();
        }
        s.selected = Some(window.label().to_owned());
        s.frames
            .keys()
            .filter(|key| key.as_str() != window.label())
            .cloned()
            .collect::<Vec<_>>()
    });
    for name in others {
        let _ = app.emit_to(&name, "snap:clear", ());
    }
}

#[tauri::command]
pub async fn close_snap(
    window: WebviewWindow,
    image: Option<String>,
    selection: Option<Rect>,
) -> Result<(), String> {
    let app = window.app_handle().clone();
    let (token, id, meeting) = state(&app, |s| {
        let token = s.sequence.token();
        if !s.frames.contains_key(window.label()) || !s.sequence.save(token) {
            return None;
        }
        Some((token, s.guide.clone(), s.meeting.clone()))
    })
    .ok_or("The screenshot is no longer open.")?;
    if let Some(target) = meeting {
        let Some(data) = image else {
            close(&app, token);
            return Ok(());
        };
        let ctrl = Arc::clone(app.state::<Arc<AppController>>().inner());
        let saved = tauri::async_runtime::spawn_blocking(move || {
            let payload = data
                .strip_prefix("data:image/png;base64,")
                .ok_or("Expected a PNG selection.")?;
            if payload.len() as u64 > ow_core::meeting_screenshots::MAX_BYTES.div_ceil(3) * 4 {
                return Err("The screenshot is too large.".to_owned());
            }
            let png = crate::adapters::decode_base64(payload)?;
            let shot = ctrl
                .keep_meeting_screenshot(&target, &png)
                .map_err(|e| e.to_string())?;
            Ok::<_, String>((target.meeting_id, shot))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        close(&app, token);
        match saved {
            Ok((meeting_id, shot)) => {
                let _ = app.emit_to(
                    crate::windows::MAIN_WINDOW_LABEL,
                    "meeting:screenshot",
                    json!({"meetingId": meeting_id, "shot": shot}),
                );
                return Ok(());
            }
            Err(message) => {
                report(&app, message.clone());
                return Err(message);
            }
        }
    }
    if let (Some(image), Some(id)) = (image, id) {
        let ctrl = Arc::clone(app.state::<Arc<AppController>>().inner());
        let source = window
            .inner_position()
            .ok()
            .zip(window.inner_size().ok())
            .map(|(p, size)| {
                let display = Rect::new(0, 0, size.width as i32, size.height as i32);
                let local = selection
                    .filter(|r| {
                        r.x >= 0
                            && r.y >= 0
                            && r.width > 0
                            && r.height > 0
                            && r.width <= display.width
                            && r.height <= display.height
                            && r.x <= display.width - r.width
                            && r.y <= display.height - r.height
                    })
                    .unwrap_or(display);
                Rect::new(p.x + local.x, p.y + local.y, local.width, local.height)
            });
        let saved = tauri::async_runtime::spawn_blocking(move || {
            ctrl.keep_snap(&id, &image).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        let detail = saved.inspect_err(|_| {
            state(&app, |s| s.sequence.retry(token));
        })?;
        close(&app, token);
        if let Some(rect) = source {
            crate::live_windows::flight::offer(&app, rect, detail);
        }
        return Ok(());
    }
    close(&app, token);
    Ok(())
}
