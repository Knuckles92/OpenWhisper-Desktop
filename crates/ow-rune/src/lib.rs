//! OpenWhisper desktop UI built with Rune (native GPU renderer + direct `ow-app` backend).

#![forbid(unsafe_code)]

pub mod bridge;
pub mod icons;
pub mod looks;
pub mod overlay;
pub mod pages;
pub mod shell;
pub mod state;
pub mod theme;
pub mod tray;
pub mod voice;
pub mod widgets;

use crate::bridge::BackendBridge;
use crate::state::{AppState, OverlayPhase, Page, SettingsGroup};
use crate::theme::theme;
use ow_core::RecordingOverlayLook;
use rune::{App, AppSpec, CloseResponse, Cx, El, Key, KeyEvent, QuitResponse, Tx};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info};

#[derive(Clone, Debug, Default)]
pub struct LaunchConfig {
    pub data_dir: Option<PathBuf>,
    pub demo_mode: bool,
    pub headless_snap: bool,
}

fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    s.painted_dark.set(dark);
    let t = theme(dark);
    shell::window(s, &t, cx.window_size().into())
}

pub(crate) fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let dt = if s.clock == 0.0 {
        1.0 / 60.0
    } else {
        (now - s.clock) as f32
    };
    s.clock = now;

    // Trigger live history search whenever the search text edits.
    if s.history_query.text != s.history_last_query {
        s.history_last_query = s.history_query.text.clone();
        if let Some(bridge) = s.backend.clone() {
            bridge.query_history(
                s.history_last_query.clone(),
                s.history_starred_only,
                s.history_source_filter.clone(),
            );
        }
    }

    let changed = s.step(dt);
    overlay::close_overlay_when_idle(s);
    if s.needs_animation_frame() {
        tx.wake_after(Duration::from_millis(16));
    }
    changed
}

fn on_key_capture(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        if s.menu.is_some() {
            s.menu = None;
            return true;
        }
        if s.quit_confirm.is_some() {
            s.quit_confirm = None;
            return true;
        }
        if s.consent_prompt.is_some() {
            return false;
        }
        if s.viewing_entry.is_some() {
            s.viewing_entry = None;
            return true;
        }
        if s.settings_open {
            s.settings_open = false;
            return true;
        }
        if s.stats_open {
            s.stats_open = false;
            return true;
        }
        if s.scratchpad_open {
            s.scratchpad_open = false;
            return true;
        }
        if s.logs_open {
            s.logs_open = false;
            return true;
        }
        if s.is_busy_dictating() {
            s.dispatch_cancel_dictation(tx);
            return true;
        }
    }
    false
}

fn on_close_request(s: &mut AppState, tx: &mut Tx) -> CloseResponse {
    if s.tray_available
        && s.settings.minimize_to_tray
        && let Some(bridge) = &s.backend
        && !bridge.controller().is_shutting_down()
    {
        return CloseResponse::Close;
    }
    if let Some(bridge) = &s.backend {
        let reasons = bridge.controller().busy_reasons();
        if !reasons.is_empty() {
            let reasons: Vec<String> = reasons.into_iter().map(str::to_string).collect();
            s.quit_confirm = Some(state::QuitConfirmState { reasons });
            tx.wake_after(Duration::ZERO);
            return CloseResponse::Defer;
        }
        bridge.shutdown();
    }
    CloseResponse::Close
}

fn on_quit_request(s: &mut AppState, tx: &mut Tx) -> QuitResponse {
    if let Some(bridge) = &s.backend {
        let reasons = bridge.controller().busy_reasons();
        if !reasons.is_empty() {
            let reasons: Vec<String> = reasons.into_iter().map(str::to_string).collect();
            s.quit_confirm = Some(state::QuitConfirmState { reasons });
            tx.wake_after(Duration::ZERO);
            return QuitResponse::Defer;
        }
        bridge.shutdown();
    }
    QuitResponse::Quit
}

fn on_quit(s: &mut AppState, _tx: &mut Tx) {
    if let Some(bridge) = &s.backend {
        bridge.shutdown();
    }
}

fn scene_recording(s: &mut AppState, look: RecordingOverlayLook, phase: OverlayPhase) {
    s.look = look;
    s.overlay_phase = OverlayPhase::Recording;
    s.live_preview_text =
        "Moving OpenWhisper to a native Rune GPU UI drops launch time from 643 ms to 77 ms.".into();
    for _ in 0..180 {
        s.step(1.0 / 60.0);
    }
    if phase != OverlayPhase::Recording {
        s.overlay_phase = phase;
        s.overlay_age = 0.65;
    }
    s.repaint_live_shapes(s.painted_dark.get());
}

fn default_offline_state() -> AppState {
    AppState::new_with_backend(None, true)
}

fn make_spec() -> AppSpec<AppState> {
    let mut spec = AppSpec::new("OpenWhisper", (1220.0, 760.0), default_offline_state, view);
    spec.min_size = Some((420.0, 520.0));
    spec.poll = Some(poll);
    spec.scenes = &[
        ("quick", |_| {}),
        ("recording", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Recording);
        }),
        ("aurora", |s| {
            scene_recording(s, RecordingOverlayLook::Aurora, OverlayPhase::Recording);
        }),
        ("fish", |s| {
            scene_recording(s, RecordingOverlayLook::Fish, OverlayPhase::Recording);
        }),
        ("cleaning", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Cleaning);
        }),
        ("history", |s| {
            s.history_open = true;
        }),
        ("meeting", |s| {
            s.page = Page::Meeting;
        }),
        ("walkthrough", |s| {
            s.page = Page::Walkthrough;
        }),
        ("settings", |s| {
            s.settings_open = true;
            s.settings_group = SettingsGroup::Appearance;
            s.step(0.05);
        }),
        ("stats", |s| {
            s.stats_open = true;
        }),
        ("light", |s| {
            s.dark_override = Some(false);
            s.painted_dark.set(false);
        }),
    ];
    spec
}

/// Launch the OpenWhisper Rune desktop application.
pub fn run(config: LaunchConfig) {
    let backend = if config.demo_mode || config.headless_snap {
        None
    } else {
        match BackendBridge::boot(config.data_dir) {
            Ok(bridge) => Some(bridge),
            Err(err) => {
                error!("{err}");
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
    };

    let spec = make_spec();
    let init_backend = backend.clone();
    let demo_mode = config.demo_mode;
    let mut app = App::new_with(spec, move || {
        AppState::new_with_backend(init_backend.clone(), demo_mode)
    })
    .on_key_capture(on_key_capture)
    .on_close_request(on_close_request)
    .on_quit_request(on_quit_request)
    .on_quit(on_quit);

    let handle = app.handle();
    let _tray_guard = if let Some(bridge) = backend.clone() {
        bridge.attach_and_start_services(handle.clone());
        let tray = tray::install_tray(handle.clone(), Arc::clone(&bridge));
        if tray.is_some() {
            app = app.keep_running();
            handle.update(|s, _| s.tray_available = true);
        }
        info!("OpenWhisper Rune desktop UI ready");
        tray
    } else {
        None
    };

    app.run();
}
