//! Bridge for the independent recording window. All visibility changes and
//! Win32 resources stay on the UI thread, including timer completion.
use crate::windows::sync_overlay_visibility;
use ow_core::overlay::{Feedback, OverlayLifetime, Transition};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Default)]
pub struct OverlaySnapshot {
    view: Mutex<View>,
    pending: AtomicBool,
}

#[derive(Default)]
struct View {
    current: Option<Value>,
    life: OverlayLifetime,
    startup: Option<Startup>,
    caption: Option<(Instant, String)>,
}

impl View {
    // A badge or caption can be the first event a loading overlay sees.
    // It must carry the same pending recording as the initial state query.
    fn snapshot(&mut self) -> Option<Value> {
        let mut state = self.current.clone()?;
        if let Some(text) = self.active_caption() {
            state["caption"] = json!(text);
        }
        if let Some(startup) = &mut self.startup {
            startup.advance();
            state["startup"] = json!({
                "elapsedMs":startup.started.elapsed().as_millis() as u64,
                "level":startup.ribbon.loudness(),
                "history":startup.ribbon.history(),
                "preview":startup.preview,
            });
            if let Some(feedback) = &startup.feedback {
                state["startup"]["feedback"] = json!(feedback.as_ref());
            }
            #[cfg(windows)]
            if let Some(motion) = native::motion() {
                state["startup"]["motion"] = motion;
            }
        }
        Some(state)
    }

    fn active_caption(&self) -> Option<&str> {
        self.caption
            .as_ref()
            .filter(|(started, _)| started.elapsed() < Duration::from_millis(2500))
            .map(|(_, text)| text.as_str())
    }
}

struct Startup {
    started: Instant,
    last_frame: Instant,
    ribbon: ow_audio::VoiceRibbonMeter,
    preview: Option<Value>,
    // The main thread paints outside the view lock without copying message text.
    feedback: Option<Arc<Feedback>>,
    #[cfg(windows)]
    fade: Option<(Instant, Duration)>,
    #[cfg(windows)]
    destination: Option<Arc<str>>,
    #[cfg(windows)]
    preview_changed: bool,
}

impl Startup {
    fn new() -> Self {
        let started = Instant::now();
        Self {
            started,
            last_frame: started,
            ribbon: Default::default(),
            preview: None,
            feedback: None,
            #[cfg(windows)]
            fade: None,
            #[cfg(windows)]
            destination: None,
            #[cfg(windows)]
            preview_changed: false,
        }
    }

    fn advance(&mut self) {
        let now = Instant::now();
        if let Some(f) = &mut self.feedback {
            Arc::make_mut(f).advance(now - self.last_frame);
        } else {
            self.ribbon
                .advance((now - self.last_frame).as_secs_f64().min(0.1));
        }
        self.last_frame = now;
    }
}

impl OverlaySnapshot {
    fn view(&self) -> std::sync::MutexGuard<'_, View> {
        self.view
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn read(&self) -> Option<Value> {
        self.view().snapshot()
    }

    /// Remember only the current partial text and mapped levels until the
    /// overlay subscribes. No PCM, disk storage or per-frame IPC round trips.
    pub(crate) fn observe(&self, name: &str, payload: &Value) {
        if !self.pending.load(Ordering::Relaxed) {
            return;
        }
        if let Some(startup) = &mut self.view().startup
            && startup.feedback.is_none()
        {
            if name == "dictation:preview" {
                startup.preview = Some(payload.clone());
                #[cfg(windows)]
                {
                    startup.preview_changed = true;
                }
            } else if payload["source"] == "mic"
                && let Some(level) = payload["level"].as_f64()
            {
                startup.ribbon.hear_normalized(level);
            }
        }
    }

    fn clear(&self, view: &mut View) {
        self.pending.store(false, Ordering::Relaxed);
        view.startup = None;
        #[cfg(windows)]
        native::close();
    }

    pub(crate) fn painted(&self, generation: u32) {
        let mut view = self.view();
        if view.life.generation() == generation {
            self.clear(&mut view);
        }
    }

    pub(crate) fn present(&self, app: &AppHandle, mut payload: Value) {
        let mut view = self.view();
        // Hold-to-record latching only changes a badge. It must not reset
        // the clock, reopen a disabled overlay, or replace the session.
        if payload["state"] == "Recording"
            && payload.get("handsFree").is_some()
            && payload.get("look").is_none()
        {
            let Some(current) = &mut view.current else {
                return;
            };
            if current["state"] != "Recording" {
                return;
            }
            current["handsFree"] = payload["handsFree"].clone();
            if let Some(update) = view.snapshot() {
                drop(view);
                let _ = app.emit("overlay:state", update);
            }
            return;
        }
        let state = payload["state"].as_str().unwrap_or("Hidden");
        let text = payload["noticeText"]
            .as_str()
            .or_else(|| payload["errorMessage"].as_str())
            .unwrap_or_default();
        let transition = view.life.change(state, payload["look"] == "hidden", text);
        let generation = view.life.generation();
        match transition {
            Transition::Keep => return,
            Transition::Caption => {
                view.caption = Some((Instant::now(), text.to_owned()));
                if let Some(update) = view.snapshot() {
                    drop(view);
                    let _ = app.emit("overlay:state", update);
                }
                return;
            }
            Transition::Fade(delay) => {
                // Keep the last animation running and fade the entire pill,
                // including its background and badge. Never block delivery.
                #[cfg(windows)]
                if let Some(startup) = &mut view.startup {
                    startup.fade = Some((Instant::now(), delay));
                    if native::visible() {
                        native::schedule(app.clone(), generation);
                    }
                }
                if let Some(current) = &mut view.current {
                    current["fadeOutMs"] = json!(delay.as_millis() as u64);
                    let update = current.clone();
                    drop(view);
                    let _ = app.emit("overlay:state", update);
                }
                schedule_expiry(app, generation, delay);
                return;
            }
            _ => {}
        }
        // Keep the same surface from recording through the last feedback
        // frame. Each stage must get its own paint acknowledgement.
        let feedback = match transition {
            Transition::Show {
                recording: false,
                expires,
            } if cfg!(windows) => Feedback::start(
                &payload,
                view.startup.as_ref().and_then(|s| s.feedback.as_deref()),
                expires,
            ),
            _ => None,
        };
        if let Some(feedback) = feedback {
            self.pending.store(false, Ordering::Relaxed);
            let startup = view.startup.get_or_insert_with(Startup::new);
            startup.preview = None;
            startup.feedback = Some(Arc::new(feedback));
            startup.last_frame = Instant::now();
            #[cfg(windows)]
            {
                startup.fade = None;
            }
            payload["paintGeneration"] = json!(generation);
        } else {
            self.clear(&mut view);
        }
        view.caption = None;
        let show = transition != Transition::Hide;
        if let Transition::Show { recording, expires } = transition {
            if recording {
                view.startup = Some(Startup {
                    #[cfg(windows)]
                    destination: payload["recordingDestination"].as_str().map(Arc::from),
                    ..Startup::new()
                });
                self.pending.store(true, Ordering::Relaxed);
                payload["recordingGeneration"] = json!(generation);
            }
            #[cfg(windows)]
            if view.startup.is_some() {
                native::schedule(app.clone(), generation);
            }
            if let Some(delay) = expires {
                payload["momentId"] = json!(generation);
                schedule_expiry(app, generation, delay);
            }
        }
        view.current = show.then(|| payload.clone());
        drop(view);
        sync_overlay_visibility(app, show);
        let _ = app.emit("overlay:state", payload);
    }
}

fn schedule_expiry(app: &AppHandle, generation: u32, delay: Duration) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let snapshot = handle.state::<Arc<OverlaySnapshot>>();
            let mut view = snapshot.view();
            if view.life.expire(generation) {
                snapshot.clear(&mut view);
                view.current = None;
                drop(view);
                sync_overlay_visibility(&handle, false);
                let _ = handle.emit("overlay:state", json!({"state":"Hidden"}));
            }
        });
    });
}

#[cfg(windows)]
mod native {
    use super::*;
    use crate::{
        controller::{AppController, parse_recording_overlay_look},
        windows::OVERLAY_WINDOW_LABEL,
    };
    use ow_core::settings::{AppearanceSettings, StreamingOverlayLayout, UiTheme};
    use ow_platform::startup_waveform::{StartupWaveform, preview_words};
    use std::{cell::RefCell, fmt::Write};

    struct Band {
        surface: StartupWaveform,
        label: String,
        settings: AppearanceSettings,
    }

    thread_local! {
        static BAND:RefCell<Option<Band>>=const { RefCell::new(None) };
    }

    pub(super) fn close() {
        BAND.with(|band| {
            band.take();
        });
    }

    /// A warm webview normally paints within the grace period. An unusually
    /// slow first navigation gets the selected look until the canvas paints.
    pub(super) fn schedule(app: AppHandle, generation: u32) {
        let already_showing = visible();
        tauri::async_runtime::spawn(async move {
            if !already_showing {
                // Give the warm canvas two 30 fps frames to acknowledge paint.
                tokio::time::sleep(Duration::from_millis(66)).await;
            }
            loop {
                let (tx, rx) = tokio::sync::oneshot::channel();
                let handle = app.clone();
                if app
                    .run_on_main_thread(move || {
                        let _ = tx.send(paint(&handle, generation));
                    })
                    .is_err()
                    || rx.await != Ok(true)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(33)).await;
            }
        });
    }

    fn paint(app: &AppHandle, generation: u32) -> bool {
        let snapshot = app.state::<Arc<OverlaySnapshot>>();
        let mut view = snapshot.view();
        if view.life.generation() != generation {
            return false;
        }
        let command = view
            .current
            .as_ref()
            .is_some_and(|v| v["state"] == "CommandMode");
        let look = view
            .current
            .as_ref()
            .and_then(|v| v["look"].as_str())
            .map(parse_recording_overlay_look);
        let Some(startup) = view.startup.as_mut() else {
            return false;
        };
        startup.advance();
        let elapsed = startup.started.elapsed().as_secs_f64();
        let history = startup.ribbon.history_samples();
        let level = startup.ribbon.shown();
        // Multiple partials between frames collapse into one layout pass.
        // Keep the full snapshot intact for WebView2.
        let words = if std::mem::take(&mut startup.preview_changed) {
            startup.preview.as_ref().map(preview_words)
        } else {
            None
        };
        let feedback = startup.feedback.clone();
        let destination = startup.destination.clone();
        let opacity = startup.fade.map_or(1., |(start, duration)| {
            1. - start.elapsed().as_secs_f64() / duration.as_secs_f64()
        });
        let caption = view.active_caption().map(str::to_owned);
        drop(view);
        let result = BAND.with(|cell| -> Result<(), String> {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                let window = app
                    .get_webview_window(OVERLAY_WINDOW_LABEL)
                    .ok_or("Overlay closed")?;
                let owner = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
                let core = app.state::<Arc<AppController>>().core_settings_snapshot();
                let accent = core
                    .extra
                    .get("ui_accent_color")
                    .and_then(Value::as_str)
                    .unwrap_or("blue");
                let settings = core.appearance;
                let preference = ow_platform::desktop_theme::effective(&settings);
                let mode = ow_platform::desktop_theme::palette(preference).mode;
                let light = match mode.unwrap_or(preference) {
                    UiTheme::Light => true,
                    UiTheme::System => window.theme().ok() == Some(tauri::Theme::Light),
                    _ => false,
                };
                *slot = Some(Band {
                    label: String::with_capacity(32),
                    surface: StartupWaveform::new(
                        owner,
                        light,
                        look.unwrap_or(settings.recording_overlay_look),
                        accent,
                    )
                    .map_err(|e| e.to_string())?,
                    settings,
                });
            }
            let band = slot.as_mut().unwrap();
            if let Some(feedback) = feedback {
                return band
                    .surface
                    .paint_feedback(&history, elapsed, &feedback, caption.as_deref(), opacity)
                    .map_err(|e| e.to_string());
            }
            let settings = &band.settings;
            if let Some(words) = words {
                band.surface.set_preview(
                    &words,
                    settings.streaming_overlay_layout,
                    settings.streaming_overlay_font_size,
                );
            }
            if let Some(caption) = caption {
                return band
                    .surface
                    .paint(&history, level, &caption, false, elapsed)
                    .map_err(|e| e.to_string());
            }
            let label = &mut band.label;
            label.clear();
            let compact = matches!(
                band.surface.preview_frame(),
                Some((StreamingOverlayLayout::Header, _, _))
            );
            if !command && let Some(destination) = destination {
                label.push_str(&destination);
            } else if settings.recording_overlay_text && !compact {
                label.push_str(if command { "Command Mode" } else { "Recording" });
            }
            if settings.recording_overlay_clock {
                if !label.is_empty() {
                    label.push(' ');
                }
                let secs = elapsed as u64;
                let _ = write!(label, "{}:{:02}", secs / 60, secs % 60);
            }
            band.surface
                .paint(
                    &history,
                    level,
                    label,
                    settings.recording_overlay_dot,
                    elapsed,
                )
                .map_err(|e| e.to_string())
        });
        if let Err(err) = result {
            tracing::warn!("Could not paint startup waveform: {err}");
            close();
            return false;
        }
        true
    }

    pub(super) fn motion() -> Option<Value> {
        BAND.with(|cell| cell.try_borrow().ok()?.as_ref().map(|b| b.surface.motion()))
    }

    pub(super) fn frame_signature() -> Option<(ow_core::settings::RecordingOverlayLook, u64)> {
        BAND.with(|cell| {
            cell.borrow()
                .as_ref()
                .filter(|b| b.surface.visible())
                .map(|b| b.surface.frame_signature())
        })
    }

    pub(super) fn preview_frame() -> Option<(StreamingOverlayLayout, i32, usize)> {
        BAND.with(|cell| {
            cell.borrow()
                .as_ref()
                .filter(|b| b.surface.visible())
                .and_then(|b| b.surface.preview_frame())
        })
    }

    pub(super) fn visible() -> bool {
        BAND.with(|cell| cell.borrow().as_ref().is_some_and(|b| b.surface.visible()))
    }
}

/// Inspect the app's own animation buffer without capturing the desktop.
#[cfg(windows)]
pub fn startup_frame() -> Option<(ow_core::settings::RecordingOverlayLook, u64)> {
    native::frame_signature()
}

/// The native overlay reports geometry without returning any transcript text.
#[cfg(windows)]
pub fn startup_preview() -> Option<(ow_core::settings::StreamingOverlayLayout, i32, usize)> {
    native::preview_frame()
}

/// Query on the UI thread for the Windows desktop integration check.
#[cfg(windows)]
pub fn startup_visible() -> bool {
    native::visible()
}
