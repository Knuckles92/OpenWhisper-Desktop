//! OpenWhisper desktop UI built with Rune (native GPU renderer + direct `ow-app` backend).

#![forbid(unsafe_code)]

pub mod app_models;
pub mod bridge;
pub mod bridge_meeting;
pub mod bridge_remote;
pub mod bridge_settings;
pub mod bridge_walkthrough;
pub mod icons;
pub mod looks;
pub mod media;
pub mod overlay;
pub mod pages;
pub mod shell;
pub mod state;
pub mod state_meeting;
pub mod state_remote;
pub mod state_settings;
pub mod state_walkthrough;
pub mod theme;
pub mod tray;
pub mod voice;
pub mod widgets;
pub mod windows;

use crate::app_models::{
    CallCardUiState, HistoryCalendarState, InkSessionState, SnapDestination, SnapMark,
    SnapSessionState, SnapTool, WalkthroughReadyUiState, WindowMode,
};
use crate::bridge::BackendBridge;
use crate::media::make_demo_screenshot;
use crate::state::{AppState, OverlayPhase, Page, SettingsGroup};
use crate::theme::theme;
use ow_app::call_watch::CallCard;
use ow_app::controller::WalkthroughReady;
use ow_core::RecordingOverlayLook;
use rune::{App, AppSpec, CloseResponse, Cx, El, Key, KeyEvent, QuitResponse, Tx};
use std::path::PathBuf;
use std::time::{Duration, Instant};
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
    let dt = if rune::is_headless() {
        let delta = if s.clock == 0.0 {
            1.0 / 60.0
        } else {
            ((now - s.clock) as f32).clamp(0.0, 0.1)
        };
        s.clock = now;
        delta
    } else {
        let instant = Instant::now();
        let delta = match s.last_poll_instant {
            Some(prev) => {
                let elapsed = instant.duration_since(prev).as_secs_f32();
                if elapsed < 0.008 {
                    if let Some(interval) = s.next_wake_interval() {
                        tx.wake_after(interval);
                    }
                    return false;
                }
                elapsed.min(0.1)
            }
            None => 1.0 / 60.0,
        };
        s.last_poll_instant = Some(instant);
        delta
    };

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
    windows::sync_secondary_windows(s);
    if let Some(interval) = s.next_wake_interval() {
        tx.wake_after(interval);
    }
    changed
}

fn format_captured_key(ev: &KeyEvent) -> Option<String> {
    let base = match &ev.key {
        Key::Text(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                "Space".to_string()
            } else {
                trimmed.to_uppercase()
            }
        }
        Key::Command(c) => c.to_ascii_uppercase().to_string(),
        Key::Enter => "Enter".into(),
        Key::Tab => "Tab".into(),
        Key::Backspace => "Backspace".into(),
        Key::Delete => "Delete".into(),
        Key::Up => "Up".into(),
        Key::Down => "Down".into(),
        Key::Left => "Left".into(),
        Key::Right => "Right".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "PageUp".into(),
        Key::PageDown => "PageDown".into(),
        Key::Escape => return None,
        other => format!("{other:?}"),
    };
    let mut parts = Vec::new();
    if ev.mods.ctrl || ev.mods.cmd {
        parts.push(if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        });
    }
    if ev.mods.alt {
        parts.push("Alt");
    }
    if ev.mods.shift {
        parts.push("Shift");
    }
    parts.push(&base);
    Some(parts.join("+"))
}

fn on_key_capture(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(hk) = &mut s.hotkey_capture {
        if ev.key == Key::Escape {
            s.hotkey_capture = None;
            return true;
        }
        if let Some(chord) = format_captured_key(ev) {
            hk.candidate = chord.clone();
            let fk = hk.field_key.clone();
            if let Some(b) = s.backend.as_ref() {
                hk.conflict = Some(b.controller().detect_hotkey_conflicts(&chord, Some(&fk)));
            }
            return true;
        }
    }

    if ev.key == Key::Escape {
        if s.snap_session.is_some() {
            if let Some(sn) = &mut s.snap_session
                && sn.editing_markup
            {
                sn.editing_markup = false;
                return true;
            }
            s.snap_session = None;
            windows::snap::close(s);
            return true;
        }
        if s.ink_session.is_some() {
            s.ink_session = None;
            windows::ink::close(s);
            return true;
        }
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
        if s.action_editor.is_some() {
            s.action_editor = None;
            return true;
        }
        if s.profile_editor.is_some() {
            s.profile_editor = None;
            return true;
        }
        if s.log_review.is_some() {
            s.log_review = None;
            return true;
        }
        if s.meeting_extra.setup_open {
            s.meeting_extra.setup_open = false;
            return true;
        }
        if s.update_modal.open {
            s.update_modal.open = false;
            return true;
        }
        if s.history_calendar.is_some() {
            s.history_calendar = None;
            return true;
        }
        if s.history_export.is_some() {
            s.history_export = None;
            return true;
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
        ("walkthrough-column", |s| {
            s.page = Page::Walkthrough;
            s.walkthrough_recording = true;
            s.walkthrough_ui.elapsed_secs = 42.0;
            s.walkthrough_ui.writing_label = Some("Streaming live narration…".into());
            s.headless_surface_preview = Some("walkthrough-column");
            for _ in 0..40 {
                s.step(1.0 / 60.0);
            }
        }),
        ("walkthrough-ready", |s| {
            s.page = Page::Walkthrough;
            s.walkthrough_ready = Some(WalkthroughReadyUiState::from_card(
                WalkthroughReady::preview_sample(
                    "wt-sample-1".into(),
                    "Configure Parakeet GPU Acceleration".into(),
                    Some("W-007".into()),
                    3,
                    95,
                ),
            ));
            s.headless_surface_preview = Some("walkthrough-ready");
        }),
        ("snap", |s| {
            let mut sn = SnapSessionState::new(
                SnapDestination::Standalone,
                make_demo_screenshot(0, 1280, 800),
                false,
            );
            sn.has_selection = true;
            sn.selection = [0.14, 0.14, 0.72, 0.68];
            s.snap_session = Some(sn);
            s.headless_surface_preview = Some("snap");
        }),
        ("snap-markup", |s| {
            let mut sn = SnapSessionState::new(
                SnapDestination::WalkthroughShot {
                    walkthrough_id: "wt-sample-1".into(),
                    shot_id: Some("shot-1".into()),
                },
                make_demo_screenshot(0, 1280, 800),
                true,
            );
            sn.marks = vec![
                SnapMark {
                    id: 1,
                    tool: SnapTool::Box,
                    color_idx: 1,
                    stroke_width: 3.5,
                    start: [0.34, 0.21],
                    end: [0.85, 0.43],
                    points: Vec::new(),
                    step_num: 0,
                    text: String::new(),
                    infill: true,
                    redact_style: "blackout".into(),
                },
                SnapMark {
                    id: 2,
                    tool: SnapTool::Arrow,
                    color_idx: 0,
                    stroke_width: 4.0,
                    start: [0.58, 0.56],
                    end: [0.76, 0.34],
                    points: Vec::new(),
                    step_num: 0,
                    text: String::new(),
                    infill: false,
                    redact_style: "blackout".into(),
                },
                SnapMark {
                    id: 3,
                    tool: SnapTool::Step,
                    color_idx: 3,
                    stroke_width: 3.5,
                    start: [0.34, 0.21],
                    end: [0.34, 0.21],
                    points: Vec::new(),
                    step_num: 1,
                    text: String::new(),
                    infill: false,
                    redact_style: "blackout".into(),
                },
                SnapMark {
                    id: 4,
                    tool: SnapTool::Redact,
                    color_idx: 7,
                    stroke_width: 3.5,
                    start: [0.37, 0.55],
                    end: [0.62, 0.62],
                    points: Vec::new(),
                    step_num: 0,
                    text: String::new(),
                    infill: false,
                    redact_style: "pixelate".into(),
                },
            ];
            s.snap_session = Some(sn);
            s.headless_surface_preview = Some("snap");
        }),
        ("ink", |s| {
            let mut ink = InkSessionState::new("wt-sample-1".into(), true, 3);
            ink.region_rect = Some([0.11, 0.12, 0.78, 0.74]);
            ink.marks = vec![
                SnapMark {
                    id: 1,
                    tool: SnapTool::Arrow,
                    color_idx: 0,
                    stroke_width: 4.5,
                    start: [0.46, 0.64],
                    end: [0.74, 0.30],
                    points: Vec::new(),
                    step_num: 0,
                    text: String::new(),
                    infill: false,
                    redact_style: "blackout".into(),
                },
                SnapMark {
                    id: 2,
                    tool: SnapTool::Ellipse,
                    color_idx: 2,
                    stroke_width: 3.5,
                    start: [0.72, 0.22],
                    end: [0.85, 0.35],
                    points: Vec::new(),
                    step_num: 0,
                    text: String::new(),
                    infill: true,
                    redact_style: "blackout".into(),
                },
                SnapMark {
                    id: 3,
                    tool: SnapTool::Step,
                    color_idx: 3,
                    stroke_width: 3.5,
                    start: [0.44, 0.65],
                    end: [0.44, 0.65],
                    points: Vec::new(),
                    step_num: 1,
                    text: String::new(),
                    infill: false,
                    redact_style: "blackout".into(),
                },
            ];
            s.ink_session = Some(ink);
            s.headless_surface_preview = Some("ink");
        }),
        ("call-card", |s| {
            s.call_card = Some(CallCardUiState::new(CallCard::Offer {
                id: 1,
                headline: "Zoom call detected".into(),
                meeting: Some("Weekly Architecture Sync — Start Meeting Mode?".into()),
                app: "Zoom".into(),
                can_always_record: true,
                seconds: 15,
            }));
            s.headless_surface_preview = Some("call-card");
        }),
        ("compact", |s| {
            s.window_mode = WindowMode::Compact;
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Recording);
        }),
        ("host", |s| {
            s.window_mode = WindowMode::Host;
        }),
        ("calendar", |s| {
            s.history_open = true;
            s.history_calendar = Some(HistoryCalendarState {
                year: 2026,
                month: 12,
                selected_day: Some((2026, 12, 29)),
            });
        }),
        ("log-review", |s| {
            s.log_review = Some(pages::extra_modals::sample_log_review());
        }),
        ("actions", |s| {
            s.settings_open = true;
            s.settings_group = SettingsGroup::Automation;
        }),
    ];
    spec
}

/// Launch the OpenWhisper Rune desktop application.
pub fn run(config: LaunchConfig) {
    let offline = config.demo_mode || config.headless_snap;
    let spec = make_spec();
    let mut app = App::new_with(spec, move || {
        if offline {
            AppState::new_with_backend(None, true)
        } else {
            AppState::new_booting()
        }
    })
    .on_key_capture(on_key_capture)
    .on_close_request(on_close_request)
    .on_quit_request(on_quit_request)
    .on_quit(on_quit);

    let handle = app.handle();
    let _tray_guard = if !offline {
        let tray = tray::install_tray(handle.clone());
        if tray.is_some() {
            app = app.keep_running();
            handle.update(|s, _| s.tray_available = true);
        }
        tray
    } else {
        None
    };

    if !offline {
        let data_dir = config.data_dir;
        let boot_handle = handle.clone();
        let mut started = false;
        app = app.on_ready(move |_| {
            if started {
                return;
            }
            started = true;
            let data_dir = data_dir.clone();
            let boot_handle = boot_handle.clone();
            if let Err(err) = std::thread::Builder::new()
                .name("ow-rune-boot".into())
                .spawn(move || match BackendBridge::boot(data_dir) {
                    Ok(bridge) => {
                        let snap = bridge.collect_initial_snapshot();
                        bridge.attach_and_start_services(boot_handle.clone());
                        boot_handle.update(move |s, tx| {
                            s.apply_initial_snapshot(bridge, snap, tx);
                        });
                        info!("OpenWhisper Rune desktop UI ready");
                    }
                    Err(err) => {
                        error!("{err}");
                        if err.to_ascii_lowercase().contains("already running") {
                            boot_handle.quit();
                        } else {
                            let msg = err.clone();
                            boot_handle.update(move |s, tx| {
                                s.booting = false;
                                s.boot_error = Some(msg.clone());
                                s.toast(msg, state::ToastTone::Danger, tx);
                            });
                        }
                    }
                })
            {
                error!("failed to spawn OpenWhisper boot thread: {err}");
            }
        });
    }

    app.run();
}
