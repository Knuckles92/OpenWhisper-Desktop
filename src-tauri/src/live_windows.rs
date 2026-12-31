//! Native windows for live walkthrough drawing. The toolbar and canvases
//! use vectors. Only a canvas previewing blur or pixelation requests a
//! reduced backdrop. The recording owns the entire surface set.
pub mod flight;
use crate::{
    controller::{AppController, ControllerError},
    snap_windows::{countdown, geometry, window_list},
    windows::{apply_overlay_non_activating, set_overlay_visible},
};
use ow_core::WalkthroughSnapMode as Mode;
use ow_walkthrough::{
    live::{Action, Board, Display, Tool, View},
    snap::{Point, Rect, window_targets},
    snap_session::{Request, Source},
};
use serde::Serialize;
use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

#[derive(Default)]
pub struct DrawingWindows {
    session: Mutex<Option<Session>>,
    capture: Mutex<()>,
}

struct Session {
    id: String,
    prefix: String,
    board: Board,
    flight: Option<flight::Flight>,
    started: Instant,
    paused: bool,
    suspended: bool,
    revision: u64,
    deadline: Option<u64>,
    counting_until: Option<u64>,
    loaded: HashSet<String>,
    shortcuts: [bool; 2],
    #[cfg(windows)]
    previous: Option<isize>,
}

impl Session {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
    fn active(&self) -> bool {
        !self.paused && !self.suspended
    }
    fn view(&self, label: &str) -> Option<Snapshot> {
        let suffix = label.strip_prefix(&self.prefix)?;
        let screen = match suffix {
            "bar" | "close" => None,
            _ => Some(
                suffix
                    .parse::<usize>()
                    .ok()
                    .filter(|&s| s < self.board.displays.len())?,
            ),
        };
        Some(Snapshot {
            revision: self.revision,
            flight: screen.and_then(|i| {
                self.flight
                    .as_ref()?
                    .animation(self.board.displays[i].bounds)
            }),
            close: suffix == "close",
            shortcuts: self.shortcuts,
            state: self.board.view(screen, self.now()),
        })
    }
}

#[derive(Clone, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Snapshot {
    revision: u64,
    close: bool,
    flight: Option<flight::Animation>,
    shortcuts: [bool; 2],
    #[serde(flatten)]
    state: View,
}

fn state<T>(app: &AppHandle, f: impl FnOnce(&mut Option<Session>) -> T) -> T {
    let windows = app.state::<DrawingWindows>();
    let mut guard = windows
        .session
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard)
}

fn pointer(app: &AppHandle) -> Option<Point> {
    let p = app.cursor_position().ok()?;
    // Tao converts the desktop pointer to pixels using the primary screen.
    // NSScreen, Quartz clicks and screencapture all address the desktop in points.
    #[cfg(target_os = "macos")]
    let p = {
        let primary = app.primary_monitor().ok().flatten()?;
        let point = p.to_logical::<f64>(primary.scale_factor());
        tauri::LogicalPosition::new(point.x.floor(), point.y.floor())
    };
    Some(Point::new(p.x as i32, p.y as i32))
}

fn displays(app: &AppHandle) -> Vec<Display> {
    let ctrl = app.state::<Arc<AppController>>();
    let pos = pointer(app);
    let mut monitors = ctrl.screen_capture.list_monitors().unwrap_or_default();
    monitors.retain(|m| !m.bounds.is_empty());
    monitors.sort_by_key(|m| {
        if pos.is_some_and(|p| m.bounds.contains_point(p.x, p.y)) {
            0
        } else if m.is_primary {
            1
        } else {
            2
        }
    });
    monitors
        .into_iter()
        .map(|m| Display {
            name: m.name,
            bounds: geometry(m.bounds),
            scale: if cfg!(target_os = "macos") {
                1.0
            } else {
                m.scale_factor.clamp(0.5, 8.)
            },
            targets: vec![],
        })
        .collect()
}

fn report(app: &AppHandle, message: String) {
    tracing::warn!("Live drawing: {message}");
    let _ = app.emit("snap:error", serde_json::json!({"message":message}));
}

fn next_prefix() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("ink-{}-", NEXT.fetch_add(1, Ordering::Relaxed))
}

pub fn open(app: &AppHandle, id: &str, auto: bool) {
    let screens = displays(app);
    if screens.is_empty() {
        return;
    }
    let prefs = app
        .state::<Arc<AppController>>()
        .core_settings_snapshot()
        .walkthroughs;
    let prefix = next_prefix();
    let session = Session {
        id: id.into(),
        prefix: prefix.clone(),
        board: Board::new(screens, auto, prefs),
        flight: None,
        started: Instant::now(),
        paused: false,
        suspended: false,
        revision: 0,
        deadline: None,
        counting_until: None,
        loaded: HashSet::new(),
        shortcuts: [false; 2],
        #[cfg(windows)]
        previous: None,
    };
    if let Some(old) = state(app, |s| s.replace(session)) {
        destroy(app, Retired::from(&old));
    }
    refresh(app);
    watch_displays(app.clone(), prefix);
}

// Rebuild only after a topology or DPI change. Windows can read the
// monitor list directly. Elsewhere avoid launching a platform screenshot
// helper on every check by comparing the window system topology first.
fn watch_displays(app: AppHandle, mut prefix: String) {
    tauri::async_runtime::spawn(async move {
        #[cfg(not(windows))]
        let topology = || {
            app.available_monitors().ok().map(|monitors| {
                monitors
                    .into_iter()
                    .map(|m| (*m.position(), *m.size(), m.scale_factor()))
                    .collect::<Vec<_>>()
            })
        };
        #[cfg(not(windows))]
        let mut previous = topology();
        loop {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let Some(busy) = state(&app, |s| {
                s.as_ref()
                    .filter(|s| s.prefix == prefix)
                    .map(|s| s.board.busy)
            }) else {
                break;
            };
            if busy {
                continue;
            }
            #[cfg(not(windows))]
            let changed = topology();
            #[cfg(not(windows))]
            if changed == previous {
                continue;
            }
            let handle = app.clone();
            let Ok(next) = tauri::async_runtime::spawn_blocking(move || displays(&handle)).await
            else {
                break;
            };
            if next.is_empty() {
                continue;
            }
            let retired = state(&app, |s| {
                let s = s.as_mut().filter(|s| s.prefix == prefix && !s.board.busy)?;
                #[cfg(not(windows))]
                {
                    previous = changed;
                }
                if !s.board.update_displays(next, s.now()) {
                    return None;
                }
                let old = Retired::from(&*s);
                prefix = next_prefix();
                s.prefix = prefix.clone();
                s.deadline = None;
                s.counting_until = None;
                s.loaded.clear();
                s.flight = None;
                #[cfg(windows)]
                {
                    s.previous = None;
                }
                Some(old)
            });
            if let Some(old) = retired {
                destroy(&app, old);
                refresh(&app);
            }
        }
    });
}

fn sync_shortcuts(app: &AppHandle) -> [bool; 2] {
    let owner = state(app, |s| {
        s.as_ref().filter(|s| s.active()).map(|s| s.prefix.clone())
    });
    let ctrl = app.state::<Arc<AppController>>();
    ctrl.hotkey_runtime()
        .drawing_shortcuts(&ctrl, owner.as_deref())
}

pub fn shortcuts_changed(app: &AppHandle) {
    let current = sync_shortcuts(app);
    let changed = state(app, |s| {
        let Some(s) = s.as_mut().filter(|s| s.shortcuts != current) else {
            return false;
        };
        s.shortcuts = current;
        true
    });
    if changed {
        refresh(app);
    }
}

pub fn shortcut(app: &AppHandle, owner: &str, action: &str) {
    let request = state(app, |s| {
        let s = s
            .as_ref()
            .filter(|s| s.prefix == owner && s.active() && !s.board.busy)?;
        let action = match action {
            "keep_marks" if s.shortcuts[0] => Action::Keep {
                enabled: !s.board.keep_marks(),
            },
            "clear" if s.shortcuts[1] => Action::Clear,
            _ => return None,
        };
        Some((format!("{}bar", s.prefix), action))
    });
    if let Some((label, action)) = request
        && let Err(err) = apply(app, &label, action)
    {
        report(app, err);
    }
}

struct Retired {
    prefix: String,
    id: String,
    #[cfg(windows)]
    previous: Option<isize>,
}

impl From<&Session> for Retired {
    fn from(s: &Session) -> Self {
        Self {
            prefix: s.prefix.clone(),
            id: s.id.clone(),
            #[cfg(windows)]
            previous: s.previous,
        }
    }
}

fn destroy(app: &AppHandle, session: Retired) {
    sync_shortcuts(app);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        #[cfg(windows)]
        restore(&handle, &session.prefix, session.previous);
        for (name, window) in handle.webview_windows() {
            if name.starts_with(&session.prefix) {
                let _ = window.destroy();
            }
        }
        let _ = handle.emit(
            "snap:countdown",
            serde_json::json!({"id":session.id,"seconds":0}),
        );
    });
}

pub fn lifecycle(app: &AppHandle, id: &str, status: &str) {
    if matches!(status, "interrupted" | "ready") {
        if let Some(old) = state(app, |s| s.take_if(|s| s.id == id)) {
            destroy(app, Retired::from(&old));
        }
    } else if matches!(status, "paused" | "capturing") {
        let paused = status == "paused";
        if state(app, |s| {
            let Some(s) = s.as_mut().filter(|s| s.id == id && s.paused != paused) else {
                return false;
            };
            s.paused = paused;
            if paused {
                s.board.cancel(s.now());
            }
            true
        }) {
            refresh(app);
        }
    }
}

pub fn suspend(app: &AppHandle, id: &str, hidden: bool) {
    let style = (!hidden).then(|| {
        app.state::<Arc<AppController>>()
            .core_settings_snapshot()
            .walkthroughs
            .snap_redact_style
    });
    if state(app, |s| {
        let Some(s) = s.as_mut().filter(|s| s.id == id && s.suspended != hidden) else {
            return false;
        };
        if let Some(style) = style {
            s.board.set_redact_style(style);
        }
        s.suspended = hidden;
        if hidden {
            s.board.cancel(s.now());
        }
        true
    }) {
        refresh(app);
    }
}

pub fn click(app: &AppHandle, id: &str, point: Point) -> bool {
    let changed = state(app, |s| {
        let s = s.as_mut().filter(|s| s.id == id && s.board.auto)?;
        Some(s.active() && s.board.click(point, s.now()))
    });
    if changed == Some(true) {
        refresh(app);
    }
    changed.is_some()
}

pub fn cancel_countdown(app: &AppHandle, id: &str) {
    if state(app, |s| {
        let Some(s) = s
            .as_mut()
            .filter(|s| s.id == id && s.counting_until.is_some())
        else {
            return false;
        };
        s.board.cancel(s.now());
        true
    }) {
        refresh(app);
    }
}

pub fn route(app: &AppHandle, id: &str, req: &Request) -> bool {
    let pos = pointer(app);
    let result = state(app, |s| {
        let s = s.as_mut().filter(|s| s.id == id && s.active())?;
        if s.board.busy {
            return Some(false);
        }
        if s.board.auto {
            if req.source != Source::Panel || req.chosen {
                return None;
            }
            return Some(true);
        }
        if req.chosen && matches!(req.mode, Mode::Window | Mode::Region) {
            return None;
        }
        let delay = if req.source == Source::Tray {
            160
        } else if req.chosen && req.mode == Mode::Delayed {
            3000
        } else {
            0
        };
        let target = pos
            .filter(|_| req.source == Source::Shortcut || !s.board.has_marks())
            .and_then(|p| s.board.pointed(p));
        let at = s.now() + delay;
        s.board
            .manual(target, req.chosen && req.mode == Mode::Screen, at);
        if delay == 3000 {
            s.counting_until = Some(at);
        }
        Some(false)
    });
    match result {
        None => false,
        Some(pen) => {
            if pen {
                let label = state(app, |s| {
                    s.as_ref()
                        .filter(|s| s.id == id)
                        .map(|s| format!("{}bar", s.prefix))
                });
                if let Some(label) = label
                    && let Err(e) = apply(app, &label, Action::Tool { tool: Tool::Pen })
                {
                    report(app, e);
                }
            } else {
                refresh(app);
            }
            true
        }
    }
}

pub fn finish(app: &AppHandle, id: &str) {
    let windows = app.state::<DrawingWindows>();
    let _gate = windows
        .capture
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        let shot = state(app, |s| {
            let s = s.as_mut().filter(|s| s.id == id && s.active())?;
            s.board.flush(s.now());
            s.board.due(s.now())
        });
        let Some(shot) = shot else { break };
        capture(app, id, shot);
    }
    lifecycle(app, id, "ready");
}

fn capture(app: &AppHandle, id: &str, shot: ow_walkthrough::live::Shot) {
    let screen = shot.screen;
    let source = shot.bounds;
    let result = app.state::<Arc<AppController>>().capture_drawing(id, shot);
    state(app, |s| {
        if let Some(s) = s.as_mut().filter(|s| s.id == id && s.board.busy) {
            s.board.complete(screen, result.is_ok(), s.now());
        }
    });
    match result {
        Ok(detail) => flight::offer(app, source, detail),
        Err(err) => report(app, err.to_string()),
    }
}

// Only pending screenshots and expiring ink have a wakeup. Obsolete timers
// cannot fire in a new recording, even if it resumes the same draft.
fn refresh(app: &AppHandle) {
    let shortcuts = sync_shortcuts(app);
    let (timer, notice) = state(app, |s| {
        let Some(s) = s.as_mut() else {
            return (None, None);
        };
        flight::update(app, s);
        s.shortcuts = shortcuts;
        s.revision += 1;
        let now = s.now();
        let mut next = s.active().then(|| s.board.deadline()).flatten();
        // Wake at second boundaries only during a manual countdown. The
        // toolbar and panel share the same deadline and cancellation path.
        let notice = s.counting_until.map(|end| {
            let seconds = if s.active() && s.board.manual_deadline() == Some(end) {
                end.saturating_sub(now).div_ceil(1000)
            } else {
                0
            };
            if seconds == 0 {
                s.counting_until = None;
            } else if next.is_some() {
                next = Some(end - (seconds - 1) * 1000);
            }
            (s.id.clone(), seconds as u8)
        });
        let timer = if s.deadline == next {
            None
        } else {
            s.deadline = next;
            next.map(|at| (s.prefix.clone(), at, at.saturating_sub(now)))
        };
        (timer, notice)
    });
    if let Some((id, seconds)) = notice {
        countdown(app, Some(&id), seconds);
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Err(err) = present(&handle) {
            if let Some(session) = state(&handle, Option::take) {
                destroy(&handle, Retired::from(&session));
            }
            report(&handle, format!("Desktop drawing unavailable. {err}"));
        }
    });
    if let Some((prefix, at, delay)) = timer {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            tauri::async_runtime::spawn_blocking(move || {
                let windows = app.state::<DrawingWindows>();
                let _gate = windows
                    .capture
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let tick = state(&app, |s| {
                    let s = s
                        .as_mut()
                        .filter(|s| s.prefix == prefix && s.active() && s.deadline == Some(at))?;
                    s.deadline = None;
                    Some((s.id.clone(), s.board.due(s.now())))
                });
                if let Some((id, shot)) = tick {
                    refresh(&app);
                    if let Some(shot) = shot {
                        capture(&app, &id, shot);
                        refresh(&app);
                    }
                }
            });
        });
    }
}

fn apply(app: &AppHandle, label: &str, action: Action) -> Result<(), String> {
    let ctrl = app.state::<Arc<AppController>>();
    let is_tool = matches!(action, Action::Tool { .. });
    let (screen, first) = state(app, |s| {
        let session = s.as_ref().filter(|s| s.active() && !s.board.busy)?;
        let suffix = label.strip_prefix(&session.prefix)?;
        let screen = match suffix {
            "bar" | "close" => None,
            _ => Some(
                suffix
                    .parse::<usize>()
                    .ok()
                    .filter(|&i| i < session.board.displays.len())?,
            ),
        };
        Some((screen, is_tool && session.board.tool.is_none()))
    })
    .ok_or("Drawing is unavailable.")?;
    let windows = first.then(|| window_list(app, &ctrl));
    if matches!(
        action,
        Action::RedactStyle { .. }
            | Action::Keep { .. }
            | Action::Infill { .. }
            | Action::SnapEdges { .. }
            | Action::Delay { .. }
    ) {
        ctrl.commit_core_settings(|current| {
            let mut next = current.clone();
            action
                .change_setting(&mut next.walkthroughs)
                .map_err(|e| ControllerError::InvalidInput(e.into()))?;
            Ok(next)
        })
        .map_err(|e| e.to_string())?;
    }
    let result = state(app, |s| {
        let s = s
            .as_mut()
            .filter(|s| s.active() && label.starts_with(&s.prefix))
            .ok_or("This recording has ended.")?;
        if let Some(windows) = windows {
            #[cfg(windows)]
            {
                s.previous = ow_platform::windows_ext::foreground_handle();
            }
            for display in &mut s.board.displays {
                let b = display.bounds;
                display.targets = window_targets(b, &windows)
                    .into_iter()
                    .map(|r| {
                        let r = r.intersect(b);
                        Rect::new(r.x - b.x, r.y - b.y, r.width, r.height)
                    })
                    .collect();
            }
        }
        s.board.apply(screen, action, s.now())
    });
    refresh(app);
    result.map_err(String::from)
}

#[tauri::command]
pub async fn live_drawing_action(window: WebviewWindow, action: Action) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || apply(window.app_handle(), window.label(), action))
        .await
        .map_err(|e| e.to_string())?
}

/// Derive the display from the invoking canvas. A toolbar or stale webview
/// must not be able to choose another screen or request a saved screenshot.
#[tauri::command]
pub async fn live_redaction_backdrop(window: WebviewWindow) -> Result<String, String> {
    use ow_core::settings::SnapRedactStyle::Blackout;
    tauri::async_runtime::spawn_blocking(move || {
        let app = window.app_handle();
        let bounds = state(app, |s| {
            let session = s.as_ref().filter(|s| s.active())?;
            let i = window
                .label()
                .strip_prefix(&session.prefix)?
                .parse::<usize>()
                .ok()?;
            let display = session.board.displays.get(i)?;
            let view = session.board.view(Some(i), session.now());
            let armed = view.tool == Some(Tool::Redact) && view.redact_style != Blackout;
            let marked = view
                .canvas?
                .marks
                .iter()
                .any(|m| m.tool == Tool::Redact && m.redact_style != Blackout);
            (armed || marked).then_some(display.bounds)
        })
        .ok_or("Redaction preview is unavailable.")?;
        let ctrl = app.state::<Arc<AppController>>();
        let frame = ctrl
            .capture_frame(Some(crate::snap_windows::region(bounds)))
            .map_err(|e| e.to_string())?;
        let png = frame.redaction_preview_png().map_err(|e| e.to_string())?;
        Ok(format!(
            "data:image/png;base64,{}",
            crate::adapters::encode_base64(&png)
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn get_live_drawing(window: WebviewWindow) -> Result<Snapshot, String> {
    let app = window.app_handle();
    let (view, first) = state(app, |s| {
        let s = s.as_mut()?;
        let view = s.view(window.label())?;
        Some((view, s.loaded.insert(window.label().into())))
    })
    .ok_or("The drawing session ended.")?;
    if first {
        refresh(app);
    }
    Ok(view)
}

fn create(app: &AppHandle, label: &str, rect: Rect, canvas: bool) -> Result<WebviewWindow, String> {
    let window =
        WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html?window=ink".into()))
            .title("RustyWhisper Drawing")
            .visible(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .decorations(false)
            .resizable(false)
            .skip_taskbar(true)
            .content_protected(true)
            .focusable(canvas)
            .focused(false)
            .build()
            .map_err(|e| e.to_string())?;
    if !canvas {
        apply_overlay_non_activating(&window);
    }
    place(&window, rect)?;
    let handle = app.clone();
    let name = label.to_owned();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if state(&handle, |s| {
                let Some(s) = s.as_mut().filter(|s| name.starts_with(&s.prefix)) else {
                    return false;
                };
                s.board.cancel(s.now());
                true
            }) {
                refresh(&handle);
            }
        }
        if canvas && matches!(event, tauri::WindowEvent::Focused(false)) {
            let app = handle.clone();
            let name = name.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(160)).await;
                if app
                    .webview_windows()
                    .iter()
                    .any(|(key, w)| key.starts_with("ink-") && w.is_focused().unwrap_or(false))
                {
                    return;
                }
                if state(&app, |s| {
                    let Some(s) = s
                        .as_mut()
                        .filter(|s| name.starts_with(&s.prefix) && s.board.tool.is_some())
                    else {
                        return false;
                    };
                    s.board.cancel(s.now());
                    true
                }) {
                    refresh(&app);
                }
            });
        }
    });
    Ok(window)
}

fn place(window: &WebviewWindow, rect: Rect) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    use tauri::{LogicalPosition as Position, LogicalSize as Size};
    #[cfg(not(target_os = "macos"))]
    use tauri::{PhysicalPosition as Position, PhysicalSize as Size};
    window
        .set_position(Position::new(rect.x, rect.y))
        .map_err(|e| e.to_string())?;
    window
        .set_size(Size::new(rect.width as u32, rect.height as u32))
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
fn restore(app: &AppHandle, prefix: &str, previous: Option<isize>) {
    if let Some(hwnd) = previous
        && let Some(active) = ow_platform::windows_ext::foreground_handle()
        && app.webview_windows().iter().any(|(key, w)| {
            key.starts_with(prefix) && w.hwnd().ok().is_some_and(|h| h.0 as isize == active)
        })
    {
        ow_platform::windows_ext::restore_drawing_focus(active, hwnd);
    }
}

struct Surface {
    label: String,
    bounds: Rect,
    show: bool,
    input: bool,
    focus: bool,
    canvas: bool,
    view: Option<Snapshot>,
}

fn surfaces(s: &Session, pos: Option<Point>) -> Vec<Surface> {
    let mut out = Vec::new();
    let armed = s.active() && s.board.tool.is_some();
    let focus = pos.and_then(|p| s.board.pointed(p)).unwrap_or(0);
    let mut add = |suffix: &str, bounds: Rect, visible: bool, canvas: bool, focus: bool| {
        let label = format!("{}{suffix}", s.prefix);
        let show = s.active() && visible;
        let view = if (show || canvas) && s.loaded.contains(&label) {
            s.view(&label)
        } else {
            None
        };
        out.push(Surface {
            label,
            bounds,
            show,
            input: canvas && armed,
            focus,
            canvas,
            view,
        });
    };
    for (i, display) in s.board.displays.iter().enumerate() {
        let show = armed
            || s.flight.as_ref().is_some_and(|f| f.crosses(display.bounds))
            || s.board.has_ink(i)
            || s.board.region.is_some_and(|(screen, _)| screen == i);
        add(
            &i.to_string(),
            display.bounds,
            show,
            true,
            armed && i == focus,
        );
    }
    let mut close = Rect::default();
    if let Some((i, r)) = s.board.region {
        let d = &s.board.displays[i];
        let size = (26. * d.scale).ceil() as i32;
        close = Rect::new(
            d.bounds.x + (r.right() - size).max(0),
            d.bounds.y + (r.y - size).max(0),
            size,
            size,
        );
    }
    add("close", close, s.board.region.is_some(), false, false);
    let first = &s.board.displays[0];
    let d = first.bounds;
    let width = (d.width - 16).max(1).min((955. * first.scale) as i32);
    let height = if f64::from(width) / first.scale < 850. {
        96.
    } else {
        50.
    };
    add(
        "bar",
        Rect::new(
            d.x + (d.width - width) / 2,
            d.y + (8. * first.scale) as i32,
            width,
            (height * first.scale).ceil() as i32,
        ),
        true,
        false,
        false,
    );
    out
}

fn present(app: &AppHandle) -> Result<(), String> {
    let pos = pointer(app);
    #[cfg(windows)]
    if let Some((prefix, previous)) = state(app, |s| {
        let s = s
            .as_mut()
            .filter(|s| !s.active() || s.board.tool.is_none())?;
        Some((s.prefix.clone(), s.previous.take()))
    }) {
        restore(app, &prefix, previous);
    }
    let items = state(app, |s| {
        s.as_ref().map(|s| surfaces(s, pos)).unwrap_or_default()
    });
    let has_focus = app
        .webview_windows()
        .iter()
        .any(|(key, w)| key.starts_with("ink-") && w.is_focused().unwrap_or(false));
    let mut focus = None;
    let mut changed = false;
    for surface in items {
        let existing = app.get_webview_window(&surface.label);
        if !surface.show {
            if let Some(w) = existing
                && w.is_visible().unwrap_or(false)
            {
                // Drop unfinished edits even when the same tool is rearmed.
                if let Some(view) = surface.view {
                    let _ = w.emit_to(&surface.label, "live:changed", view);
                }
                set_overlay_visible(&w, false)?;
            }
            continue;
        }
        let w = if let Some(win) = existing {
            win
        } else {
            create(app, &surface.label, surface.bounds, surface.canvas)?
        };
        let Some(view) = surface.view else {
            continue;
        };
        if surface.label.ends_with("-close") {
            place(&w, surface.bounds)?;
        }
        let _ = w.emit_to(&surface.label, "live:changed", view);
        if surface.canvas {
            w.set_ignore_cursor_events(!surface.input)
                .map_err(|e| e.to_string())?;
            w.set_focusable(surface.input).map_err(|e| e.to_string())?;
            if surface.focus && !has_focus {
                focus = Some(w.clone());
            }
        }
        if !w.is_visible().unwrap_or(false) || !surface.canvas && changed {
            set_overlay_visible(&w, true)?;
            changed = true;
        }
    }
    if let Some(w) = focus {
        let _ = w.set_focus();
        changed = true;
    }
    if changed {
        for (name, w) in app.webview_windows() {
            if (name == "walkthrough" || name.ends_with("-bar") || name.ends_with("-close"))
                && w.is_visible().unwrap_or(false)
            {
                let _ = set_overlay_visible(&w, true);
            }
        }
    }
    Ok(())
}
