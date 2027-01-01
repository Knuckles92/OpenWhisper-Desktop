//! OpenWhisper desktop UI built with Rune (native GPU renderer + direct `ow-app` backend).

#![forbid(unsafe_code)]

pub mod app_models;
pub mod bridge;
pub mod bridge_meeting;
pub mod bridge_remote;
pub mod bridge_settings;
pub mod bridge_walkthrough;
mod history_archive;
pub mod icons;
pub mod live_ink;
pub mod looks;
pub mod media;
mod menus;
pub mod overlay;
pub mod pages;
mod preview_scenes;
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

#[cfg(test)]
mod workflow_tests;

use crate::app_models::{
    CallCardUiState, HistoryCalendarState, SnapDestination, SnapMark, SnapSessionState, SnapTool,
    WalkthroughReadyUiState, WindowMode,
};
use crate::bridge::BackendBridge;
use crate::live_ink::InkSession;
use crate::media::make_demo_screenshot;
use crate::pages::history::ViewerPart;
use crate::state::{AppState, OverlayPhase, Page, SettingsPage};
use crate::state_remote::{HostActivityTone, HostViewMode};
use crate::theme::theme_for_state;
use ow_app::call_watch::CallCard;
use ow_app::controller::WalkthroughReady;
use ow_core::RecordingOverlayLook;
use ow_walkthrough::live::Tool;
use rune::{
    App, AppSpec, CloseResponse, Color, ColorScheme, Cx, El, Key, KeyEvent, QuitResponse, Titlebar,
    Tx, WindowOptions,
};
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
    let t = theme_for_state(s, cx.system_dark());
    s.painted_dark.set(t.dark);
    cx.caption_color(if t.dark { Color::WHITE } else { Color::BLACK });
    let zoom = f32::from(s.settings.font_scale.clamp(90, 130)) / 100.0;
    cx.zoom(zoom);
    cx.titlebar_height(shell::TITLEBAR_HEIGHT * zoom);
    let insets = cx.chrome_insets();
    shell::window(s, &t, cx.window_size().into(), insets)
}

/// The smallest window for `mode`; Compact Mode is made to be small.
const fn min_window_size(mode: WindowMode) -> (f32, f32) {
    match mode {
        WindowMode::Compact => (420.0, 250.0),
        WindowMode::Normal | WindowMode::Host => (420.0, 520.0),
    }
}

/// The main display's usable size in points.
fn primary_work_area() -> Option<(f32, f32)> {
    let displays = rune::displays();
    displays
        .iter()
        .find(|d| d.primary)
        .or(displays.first())
        .map(|d| {
            let (_, (width, height)) = d.work_area();
            let scale = d.scale.max(0.5);
            (
                (f64::from(width) / scale) as f32,
                (f64::from(height) / scale) as f32,
            )
        })
}

fn scaled_min_size(mode: WindowMode, font_scale: u16, work_area: Option<(f32, f32)>) -> (f32, f32) {
    let scale = f32::from(font_scale.clamp(100, 130)) / 100.0;
    let (w, h) = min_window_size(mode);
    let (aw, ah) = work_area.unwrap_or((f32::INFINITY, f32::INFINITY));
    (
        (w * scale).round().min((aw - 32.0).max(w)),
        (h * scale).round().min((ah - 32.0).max(h)),
    )
}

fn fit_window_size(mode: WindowMode, font_scale: u16, work_area: Option<(f32, f32)>) -> (f32, f32) {
    let scale = f32::from(font_scale.clamp(90, 130)) / 100.0;
    let (base_w, base_h) = match mode {
        WindowMode::Normal => (1167.0_f32, 710.0_f32),
        WindowMode::Compact => (420.0_f32, 250.0_f32),
        WindowMode::Host => (1120.0_f32, 760.0_f32),
    };
    let (min_w, min_h) = scaled_min_size(mode, font_scale, work_area);
    let (width, height) = work_area.unwrap_or((f32::INFINITY, f32::INFINITY));
    (
        (base_w * scale).round().min(width - 32.0).max(min_w),
        (base_h * scale).round().min(height - 32.0).max(min_h),
    )
}

fn panel_growth(width: f32, font_scale: u16, work_area: Option<(f32, f32)>) -> f32 {
    let panel = shell::HISTORY_WIDTH * f32::from(font_scale.clamp(90, 130)) / 100.0;
    work_area.map_or(panel, |(w, _)| (w - 32.0 - width).clamp(0.0, panel))
}

/// Give back only the space the panel could actually use, even if text size changed.
fn widen_for_panel(s: &mut AppState, tx: &mut Tx) {
    if s.window_mode != WindowMode::Normal {
        s.panel_growth = None;
        return;
    }
    if s.history_open == s.panel_growth.is_some() || tx.window_maximized() {
        return;
    }
    let Some((width, height)) = s.window_size else {
        return;
    };
    let target = if s.history_open {
        let growth = panel_growth(width, s.settings.font_scale, primary_work_area());
        s.panel_growth = Some(growth);
        width + growth
    } else {
        (width - s.panel_growth.take().unwrap_or_default()).max(
            scaled_min_size(
                WindowMode::Normal,
                s.settings.font_scale,
                primary_work_area(),
            )
            .0,
        )
    };
    if (target - width).abs() >= 0.5 {
        tx.resize_window((target, height));
    }
}

/// Whether opening or closing the panel next leaves the window's width alone.
fn panel_slides(open: bool, growth: Option<f32>, maximized: bool, room: f32) -> bool {
    maximized
        || if open {
            growth.unwrap_or_default()
        } else {
            room
        } < 0.5
}

/// Keep `panel_slides` ready for the next press, asking about displays only after a change.
fn refresh_panel_slides(s: &mut AppState, tx: &mut Tx) {
    let Some(size) = s.window_size else {
        return;
    };
    let now = (
        size,
        s.history_open,
        tx.window_maximized(),
        s.settings.font_scale,
    );
    if s.panel_slides_for.replace(now) != Some(now) {
        let room = panel_growth(size.0, now.3, primary_work_area());
        s.panel_slides = panel_slides(now.1, s.panel_growth, now.2, room);
    }
}

/// Shared windows (including Snap) also poll the app. Only the main window should resize.
fn poll_main(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let layout = (s.window_mode, s.settings.font_scale);
    if !rune::is_headless() && !s.booting && s.last_window_layout != Some(layout) {
        let previous = s.last_window_layout.replace(layout);
        let area = primary_work_area();
        let minimum = scaled_min_size(layout.0, layout.1, area);
        tx.set_window_size_limits(Some(minimum), None);
        if previous.is_none() {
            tx.resize_window_instant(fit_window_size(layout.0, layout.1, area));
            tx.center_window();
        } else if previous.is_some_and(|(mode, _)| mode != s.window_mode) {
            tx.resize_window(fit_window_size(layout.0, layout.1, area));
            s.panel_growth = None;
        } else if let Some((w, h)) = s.window_size
            && !tx.window_maximized()
            && (w < minimum.0 || h < minimum.1)
        {
            // Keep a user's custom window size when it already accommodates larger text.
            tx.resize_window((w.max(minimum.0), h.max(minimum.1)));
        }
    } else if !s.booting {
        widen_for_panel(s, tx);
        refresh_panel_slides(s, tx);
    }
    poll(s, now, tx)
}

pub(crate) fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    // The live backend shares one clock across all windows. Offscreen preview scenes
    // alone follow the scripted timeline, which can restart for each new window.
    let dt = if rune::is_headless() && s.backend.is_none() {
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
                elapsed
            }
            None => 1.0 / 60.0,
        };
        s.last_poll_instant = Some(instant);
        delta
    };

    // Debounce live FTS5 history search (200 ms quiet window).
    if s.history_query.text != s.history_pending_query {
        s.history_pending_query = s.history_query.text.clone();
        s.history_search_debounce_secs = 0.20;
    }

    // Sync native OS color scheme (dark/light titlebar & menus) whenever theme preference changes.
    let scheme_code = match s.settings.theme_mode.as_str() {
        "dark" => 1u8,
        "light" => 2u8,
        _ => 0u8,
    };
    if s.last_color_scheme_applied != Some(scheme_code) {
        s.last_color_scheme_applied = Some(scheme_code);
        tx.set_color_scheme(match scheme_code {
            1 => ColorScheme::Dark,
            2 => ColorScheme::Light,
            _ => ColorScheme::System,
        });
    }

    pages::settings::reveal_open_page(s, tx);

    let changed = s.step(dt) | windows::ink::step(s, tx);
    if !s.needs_archive() {
        s.archive = None;
    }
    if s.page == Page::Walkthrough || s.wt_deep.library_open {
        pages::walkthrough_review::refresh_documents(s);
    }
    let dirty_wt = s.has_unsaved_walkthrough_edits();
    if dirty_wt != s.wt_deep.last_dirty_synced {
        s.wt_deep.last_dirty_synced = dirty_wt;
        if let Some(b) = s.backend.clone() {
            b.set_walkthrough_review_dirty(dirty_wt);
        }
    }
    overlay::close_overlay_when_idle(s);
    overlay::keep_overlay_clear(s);
    windows::sync_secondary_windows(s);
    windows::ink::sync(s, tx);
    tray::sync_tray(s);
    let wakes = [s.next_wake_interval(), windows::ink::next_wake(s)];
    if let Some(interval) = wakes.into_iter().flatten().min() {
        tx.wake_after(interval);
    } else {
        s.last_poll_instant = None;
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
        Key::Command(' ') => "Space".into(),
        Key::Command(c) => c.to_ascii_uppercase().to_string(),
        Key::Function(number) => format!("F{number}"),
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

fn collect_quit_reasons(s: &AppState) -> Vec<String> {
    let mut reasons: Vec<String> = s
        .backend
        .as_ref()
        .map(|b| {
            b.controller()
                .busy_reasons()
                .into_iter()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if s.retry_batch.is_some() {
        reasons.push("Retrying saved recordings".into());
    }
    if s.has_unsaved_walkthrough_edits() {
        reasons.push("Unsaved Walkthrough review edits".into());
    }
    reasons
}

fn on_key_capture(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(hk) = &mut s.hotkey_capture {
        if ev.key == Key::Escape {
            if (ev.mods.ctrl || ev.mods.cmd) && ev.mods.alt {
                let chord = if cfg!(target_os = "macos") {
                    "Cmd+Alt+Escape".to_string()
                } else {
                    "Ctrl+Alt+Escape".to_string()
                };
                hk.candidate = chord.clone();
                let fk = hk.field_key.clone();
                if let Some(b) = s.backend.as_ref() {
                    hk.conflict = Some(b.controller().detect_hotkey_conflicts(&chord, Some(&fk)));
                }
                return true;
            }
            s.close_hotkey_capture();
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

    if s.set_deep.binding_hotkey_modal.is_some() && ev.key == Key::Escape {
        s.close_hotkey_capture();
        return true;
    }

    // Standard desktop window-local shortcuts (`Ctrl`/`Cmd` chords).
    let primary_mod = ev.mods.ctrl || ev.mods.cmd;
    if primary_mod && !ev.mods.alt {
        let key_ch = match &ev.key {
            Key::Command(c) => Some(c.to_ascii_lowercase()),
            Key::Text(t) if t.len() == 1 => t.chars().next().map(|c| c.to_ascii_lowercase()),
            _ => None,
        };
        if let Some(ch) = key_ch {
            if ev.mods.shift {
                match ch {
                    'd' => {
                        s.open_history_calendar();
                        return true;
                    }
                    'c' => {
                        let next = if s.window_mode == WindowMode::Compact {
                            WindowMode::Normal
                        } else {
                            WindowMode::Compact
                        };
                        s.switch_window_mode(next);
                        return true;
                    }
                    'h' if !s.client_only => {
                        s.toggle_host_view();
                        return true;
                    }
                    _ => {}
                }
            } else {
                match ch {
                    ',' => {
                        if s.settings_open {
                            pages::settings_window::close(s);
                        } else {
                            menus::open_settings(s);
                        }
                        return true;
                    }
                    'q' => {
                        request_quit(s, tx);
                        return true;
                    }
                    'h' if !tx.text_focused() => {
                        s.toggle_history();
                        return true;
                    }
                    'f' if s.viewing_entry.is_some() => {
                        s.viewer_part = ViewerPart::Reading;
                        s.viewer_find_open = true;
                        tx.focus_when_shown_and_reveal("viewer-find-input", true);
                        return true;
                    }
                    'k' | 'f' if ch == 'k' || s.settings_open => {
                        menus::open_settings(s);
                        tx.focus_when_shown_and_reveal("settings-search", true);
                        return true;
                    }
                    _ => {}
                }
            }
        }
    }

    if ev.key == Key::Escape {
        if windows::snap::escape(s) {
            return true;
        }
        // Esc puts a drawing tool down. The bar stays up until the recording ends.
        if windows::ink::escape(s, tx) {
            return true;
        }
        if s.menu.is_some() {
            s.menu = None;
            return true;
        }
        if s.about_open {
            s.about_open = false;
            return true;
        }
        if s.quit_confirm.is_some() {
            s.quit_confirm = None;
            return true;
        }
        if let Some(front) = s.consent_queue.front().cloned() {
            if let Some(b) = s.backend.clone() {
                b.respond_consent(front.request_id, false);
            } else {
                s.consent_queue.pop_front();
            }
            return true;
        }
        if s.confirm_dialog.is_some() {
            s.confirm_dialog = None;
            return true;
        }
        // Close nested overlay modals in strict top-down z-order BEFORE Settings underneath!
        if pages::remote_panels::dismiss_top_overlay(s) {
            return true;
        }
        if pages::settings_automate::dismiss_top_overlay(s) {
            return true;
        }
        if pages::meeting_setup::dismiss_top_overlay(s, tx) {
            return true;
        }
        if pages::walkthrough::dismiss_top_overlay(s) {
            return true;
        }
        if s.setup_wizard_open {
            pages::modals::close_setup(s);
            return true;
        }
        if let Some(lr) = s.log_review.take() {
            if let Some(b) = s.backend.clone() {
                b.close_log_review(lr.review_id);
            }
            return true;
        }
        if s.logs_open {
            s.logs_open = false;
            return true;
        }
        if s.scratchpad_open {
            s.scratchpad_open = false;
            return true;
        }
        if s.update_modal.open {
            s.update_modal.open = false;
            return true;
        }
        if s.profile_editor.is_some() {
            s.profile_editor = None;
            return true;
        }
        if s.stats_open {
            pages::stats::close(s, tx);
            return true;
        }
        if s.history_export.is_some() {
            s.history_export = None;
            return true;
        }
        if let Some(cal) = &mut s.history_calendar {
            if cal.picking_month {
                cal.picking_month = false;
            } else {
                s.history_calendar = None;
            }
            return true;
        }
        if s.viewing_entry.is_some() {
            if s.viewer_find_open {
                s.viewer_find_open = false;
            } else if s.viewer_part != ViewerPart::Entry {
                s.viewer_part = ViewerPart::Entry;
            } else {
                s.viewing_entry = None;
            }
            return true;
        }
        if s.settings_open {
            if !s.settings_query.text.is_empty() {
                s.settings_query = rune::TextEdit::new("");
            } else {
                pages::settings_window::close(s);
            }
            return true;
        }
        if s.history_open {
            s.history_open = false;
            return true;
        }
        if s.is_busy_dictating() {
            s.dispatch_cancel_dictation(tx);
            return true;
        }
    }
    false
}

fn request_quit(s: &mut AppState, tx: &mut Tx) {
    let reasons = collect_quit_reasons(s);
    if reasons.is_empty() {
        s.shutdown();
        tx.quit();
    } else {
        s.quit_confirm = Some(state::QuitConfirmState { reasons });
        tx.focus_when_shown("quit-keep-open", true);
        tx.wake_after(Duration::ZERO);
    }
}

fn on_close_request(s: &mut AppState, tx: &mut Tx) -> CloseResponse {
    if s.tray_available
        && s.settings.minimize_to_tray
        && let Some(bridge) = &s.backend
        && !bridge.controller().is_shutting_down()
    {
        return CloseResponse::Close;
    }
    let reasons = collect_quit_reasons(s);
    if !reasons.is_empty() {
        s.quit_confirm = Some(state::QuitConfirmState { reasons });
        tx.wake_after(Duration::ZERO);
        return CloseResponse::Defer;
    }
    s.shutdown();
    // Always terminate the process when not minimizing to tray; otherwise `keep_running()`
    // would leave a dead background tray zombie with a shut-down backend.
    tx.quit();
    CloseResponse::Close
}

fn on_quit_request(s: &mut AppState, tx: &mut Tx) -> QuitResponse {
    let reasons = collect_quit_reasons(s);
    if !reasons.is_empty() {
        s.quit_confirm = Some(state::QuitConfirmState { reasons });
        tx.wake_after(Duration::ZERO);
        return QuitResponse::Defer;
    }
    s.shutdown();
    QuitResponse::Quit
}

fn on_quit(s: &mut AppState, _tx: &mut Tx) {
    s.shutdown();
}

/// Host Mode with four paired computers, one of them away.
fn sample_host(s: &mut AppState, look: HostViewMode) {
    s.window_mode = WindowMode::Host;
    s.rem_deep.host_view = look;
    if let Some(remote) = &mut s.remote_status {
        remote.active_pairing_code = None;
        remote.connected_clients = [
            ("dana", "Dana's MacBook Air", "100.64.0.12", true),
            ("desk", "Front-desk PC", "192.168.1.41", true),
            ("travel", "Travel ThinkPad", "100.64.0.31", true),
            ("kitchen", "Kitchen iMac", "192.168.1.77", false),
        ]
        .map(
            |(id, name, address, online)| ow_app::phase8_dtos::RemoteConnectedClient {
                id: id.into(),
                name: name.into(),
                address: address.into(),
                connected_since: "2026-12-04T18:20:00+00:00".into(),
                online,
            },
        )
        .into();
    }
    s.rem_deep.host_telemetry = Some(ow_app::controller_host::HostTelemetry {
        session: ow_remote::host::HostSession {
            busy_count: 1,
            ..Default::default()
        },
        sharing_error: false,
        paired_count: 4,
        host_quota_bytes: 0,
        usable_free_bytes: None,
        storage: None,
    });
    s.rem_deep.link_pulse_phase = 0.6;
    s.rem_deep
        .push_host_event(HostActivityTone::Accent, "Travel ThinkPad connected");
}

fn scene_recording(s: &mut AppState, look: RecordingOverlayLook, phase: OverlayPhase) {
    s.look = look;
    s.overlay_phase = OverlayPhase::Recording;
    s.live_preview_text =
        "Please send the updated walkthrough to the team before our review on Thursday.".into();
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

/// Verify that the packaged desktop can lay out Quick Record without a
/// display, a running app, or access to the user's settings and devices.
pub fn verify_bundled_ui() -> bool {
    let mut rt = rune::Runtime::new(
        default_offline_state(),
        view,
        (1220.0, 760.0),
        rune::Env::new(true, 1.0),
    );
    rt.frame(0.0);
    rt.find("qr-record-btn")
        .is_some_and(|(x, y)| (0.0..1220.0).contains(&x) && (0.0..760.0).contains(&y))
}

fn make_spec() -> AppSpec<AppState> {
    let mut spec = AppSpec::new("RustyWhisper", (1220.0, 760.0), default_offline_state, view);
    spec.min_size = Some(min_window_size(WindowMode::Compact));
    spec.poll = Some(poll_main);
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
        ("overlay-transcribing", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Transcribing);
        }),
        ("overlay-done", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Done);
        }),
        ("overlay-error", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Error);
            s.overlay_error_text = Some(
                "The microphone stopped sending sound. Check that it is still plugged in.".into(),
            );
        }),
        ("overlay-header", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Recording);
            s.settings.preview_layout = "floating_card".into();
            s.hands_free_active = true;
        }),
        ("overlay-hover", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Recording);
            s.pill_hover = true;
        }),
        ("overlay-quiet", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Recording);
            s.live_preview_text.clear();
        }),
        ("cleaning", |s| {
            scene_recording(s, RecordingOverlayLook::Bars, OverlayPhase::Cleaning);
        }),
        ("history", |s| {
            s.history_open = true;
        }),
        ("history-walkthroughs", |s| {
            s.page = Page::Walkthrough;
            s.history_open = true;
        }),
        ("history-meetings", |s| {
            s.page = Page::Meeting;
            s.history_open = true;
        }),
        ("history-entry-menu", |s| {
            s.history_open = true;
            if let Some(id) = s.history.first().map(|entry| entry.id.clone()) {
                s.open_entry_menu(id, [900.0, 200.0]);
            }
        }),
        ("history-menu", |s| {
            s.history_open = true;
            s.open_menu(crate::state::DropdownMenu::History, "hist-menu-btn");
        }),
        ("result", |s| {
            if let Some(entry) = s.history.first().cloned() {
                s.show_dictation_result(entry);
            }
        }),
        ("reader", |s| {
            if let Some(entry) = s.history.first().cloned() {
                s.open_history_entry(entry);
            }
        }),
        ("reader-reading", |s| {
            if let Some(entry) = s.history.first().cloned() {
                s.open_history_entry(entry);
                s.viewer_part = ViewerPart::Reading;
            }
        }),
        ("reader-notes", |s| {
            if let Some(entry) = s.history.first().cloned() {
                s.open_history_entry(entry);
                s.viewer_part = ViewerPart::Notes;
            }
        }),
        ("export", AppState::open_history_export),
        ("meeting", |s| {
            s.page = Page::Meeting;
        }),
        ("walkthrough", |s| {
            s.page = Page::Walkthrough;
        }),
        ("walkthrough-empty", |s| {
            s.page = Page::Walkthrough;
            s.selected_walkthrough = None;
        }),
        ("walkthrough-recording", |s| {
            s.page = Page::Walkthrough;
            s.walkthrough_recording = true;
            s.walkthrough_ui.elapsed_secs = 42.0;
            s.active_walkthrough = s.selected_walkthrough.clone();
        }),
        ("meeting-live", |s| {
            s.page = Page::Meeting;
            s.meeting_recording = true;
            s.meeting_elapsed_secs = 754;
            if let Some(meeting) = &s.selected_meeting {
                s.active_meeting_id = Some(meeting.id.clone());
                s.mtg_deep.live_title_input = rune::TextEdit::new(&meeting.title);
            }
        }),
        ("meeting-empty", |s| {
            s.page = Page::Meeting;
            s.selected_meeting = None;
        }),
        ("settings", |s| {
            s.settings_open = true;
            s.settings_page = SettingsPage::Appearance;
            s.step(0.05);
        }),
        ("settings-home", |s| {
            s.settings_open = true;
            s.settings_page = SettingsPage::Home;
            s.step(0.05);
        }),
        ("settings-recording", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Recording);
        }),
        ("settings-voice-model", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::VoiceModel);
        }),
        ("settings-cleanup", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Cleanup);
        }),
        ("settings-remote-engine", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::RemoteEngine);
        }),
        ("settings-walkthroughs", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Walkthroughs);
        }),
        ("settings-dictionary", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Dictionary);
        }),
        ("settings-snippets", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Snippets);
        }),
        ("settings-styles", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Styles);
        }),
        ("settings-rules", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Rules);
        }),
        ("settings-profiles", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Profiles);
        }),
        ("settings-commands", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Commands);
        }),
        ("settings-hooks", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Hooks);
        }),
        ("settings-plugins", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Plugins);
        }),
        ("settings-mcp", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Mcp);
        }),
        ("settings-meeting-voice", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::MeetingVoice);
        }),
        ("settings-meeting-calls", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::MeetingCalls);
        }),
        ("settings-meeting-insights", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::MeetingInsights);
        }),
        ("settings-meeting-judge", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::MeetingJudge);
        }),
        ("settings-meeting-after", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::MeetingAfter);
        }),
        ("settings-meeting-dashboard", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::MeetingDashboard);
        }),
        ("settings-models", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Models);
        }),
        ("settings-folders", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Folders);
        }),
        ("settings-host-mode", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::HostMode);
        }),
        ("settings-backup", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Backup);
        }),
        ("settings-general", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::General);
        }),
        ("settings-hotkeys", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::Hotkeys);
        }),
        ("settings-api-keys", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::ApiKeys);
        }),
        ("settings-about", |s| {
            s.settings_open = true;
            pages::settings::open_page(s, SettingsPage::About);
        }),
        ("settings-developer", |s| {
            s.settings_open = true;
            s.settings_page = SettingsPage::Developer;
            s.settings.developer_mode = true;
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
        ("ink", |s| ink_scene(s, "ink", true, None)),
        ("ink-bar", |s| ink_scene(s, "ink-bar", true, None)),
        ("ink-bar-arrow", |s| {
            ink_scene(s, "ink-bar", true, Some(Tool::Arrow))
        }),
        ("ink-bar-redact", |s| {
            ink_scene(s, "ink-bar", true, Some(Tool::Redact))
        }),
        ("ink-bar-text", |s| {
            ink_scene(s, "ink-bar", true, Some(Tool::Text))
        }),
        ("ink-bar-manual", |s| ink_scene(s, "ink-bar", false, None)),
        ("ink-bar-picker", |s| {
            ink_scene(s, "ink-bar", true, None);
            if let Some(ink) = &mut s.ink_session {
                ink.delay_open = true;
            }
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
        ("host-flow", |s| sample_host(s, HostViewMode::Flow)),
        ("host-deck", |s| sample_host(s, HostViewMode::Deck)),
        ("host-map", |s| sample_host(s, HostViewMode::Map)),
        ("calendar", |s| {
            s.history_open = true;
            s.history_calendar = Some(HistoryCalendarState {
                year: 2026,
                month: 12,
                selected_day: Some((2026, 12, 29)),
                ..Default::default()
            });
            s.load_archive();
        }),
        ("consent", |s| {
            s.push_consent(crate::state::ConsentDialogState {
                request_id: "sample".into(),
                kind: "meeting_insights".into(),
                title: "Turn on AI insights for meetings?".into(),
                destination: "OpenRouter (openrouter.ai)".into(),
                detail: "AI insights keep the meeting's topic, key points, decisions, action items, and questions updated on the dashboard while you talk.\n\nThat destination is remote, so transcript text leaves this computer.".into(),
                allow_label: "Turn on AI insights".into(),
                deny_label: "Not now".into(),
            });
        }),
        ("confirm", |s| {
            s.confirm_dialog = Some(crate::state::ConfirmDialogState {
                title: "Clear history?".into(),
                message: "This removes every recording on this computer from History.".into(),
                confirm_label: "Clear History".into(),
                danger: true,
                action: crate::state::ConfirmAction::ClearLocalHistory {
                    delete_audio: false,
                },
            });
        }),
        ("quit", |s| {
            s.quit_confirm = Some(crate::state::QuitConfirmState {
                reasons: vec!["A meeting is recording".into()],
            });
        }),
        ("update", |s| s.update_modal.open = true),
        ("setup", |s| s.setup_wizard_open = true),
        ("scratchpad", |s| s.scratchpad_open = true),
        ("logs", |s| {
            pages::extra_modals::sample_logs(s);
            s.logs_open = true;
        }),
        ("about", |s| s.about_open = true),
        ("profile-editor", |s| {
            if let Some(profile) = s.profiles.first() {
                s.profile_editor = Some(pages::extra_modals::edit_profile_state(profile));
            }
        }),
        ("hotkey-capture", |s| {
            s.hotkey_capture = Some(crate::app_models::HotkeyCaptureState {
                field_key: "dictation".into(),
                field_label: "Start or stop recording".into(),
                candidate: "Ctrl+Shift+R".into(),
                conflict: None,
            });
        }),
        ("log-review", |s| {
            s.log_review = Some(pages::extra_modals::sample_log_review());
        }),
        ("actions", |s| {
            s.settings_open = true;
            s.settings_page = SettingsPage::Actions;
        }),
    ];
    // The tooling needs one list that lives as long as the app.
    spec.scenes = Vec::leak([spec.scenes, preview_scenes::SCENES].concat());
    spec
}

/// Show the main window anyway if startup takes this long, so a slow or stuck launch is never
/// an app with no window.
const SLOW_STARTUP: Duration = Duration::from_secs(10);

/// Launch the OpenWhisper Rune desktop application.
pub fn run(config: LaunchConfig) {
    let headless_snap = config.headless_snap;
    let offline = config.demo_mode || headless_snap;
    let spec = make_spec();
    let mut app = App::new_with(spec, move || {
        if offline {
            let mut s = AppState::new_with_backend(None, true);
            if headless_snap {
                preview_scenes::seed_from_environment(&mut s);
            }
            s
        } else {
            AppState::new_booting()
        }
    })
    .centered()
    .titlebar(Titlebar::new(shell::TITLEBAR_HEIGHT))
    .recover_panics(true)
    .on_key_capture(on_key_capture)
    .on_window_geometry(|s, now, _| {
        let (w, h) = now.physical_size;
        if w > 0 && h > 0 {
            let scale = now.scale_factor.max(0.5);
            s.window_size = Some(((f64::from(w) / scale) as f32, (f64::from(h) / scale) as f32));
        }
        false
    })
    .on_close_request(on_close_request)
    .on_quit_request(on_quit_request)
    .on_quit(on_quit);

    let handle = app.handle();
    let main_handle_for_state = handle.clone();
    handle.update(move |s, _| s.main_handle = Some(main_handle_for_state));
    let _tray_guard = if !offline {
        let tray = tray::install_tray(handle.clone());
        if let Some(tray_arc) = &tray {
            app = app.keep_running();
            let tray_state = std::sync::Arc::clone(tray_arc);
            handle.update(move |s, _| {
                s.tray_available = true;
                s.tray = Some(tray_state);
            });
        }
        tray
    } else {
        None
    };

    if !offline {
        // Keep the window off screen until the saved settings and first page are loaded. Load
        // them while Rune creates the hidden window; updates wait until its event loop runs.
        app = app.window_options(WindowOptions::default().defer_first_present(true));
        let data_dir = config.data_dir;
        let boot_handle = handle.clone();
        let error_handle = handle.clone();
        let slow_handle = handle.clone();
        // Does nothing once the window has been shown.
        if let Err(err) = std::thread::Builder::new()
            .name("ow-rune-slow-boot".into())
            .spawn(move || {
                std::thread::sleep(SLOW_STARTUP);
                slow_handle.release_first_present();
            })
        {
            error!("failed to watch for a slow startup: {err}");
            handle.release_first_present();
        }
        if let Err(err) = std::thread::Builder::new()
            .name("ow-rune-boot".into())
            .spawn(move || match BackendBridge::boot(data_dir) {
                Ok(bridge) => {
                    let snap = bridge.collect_initial_snapshot();
                    bridge.attach(boot_handle.clone());
                    let ready = bridge.clone();
                    let reveal = boot_handle.clone();
                    boot_handle.update(move |s, tx| {
                        s.apply_initial_snapshot(ready, snap, tx);
                        reveal.release_first_present();
                    });
                    bridge.start_services(boot_handle);
                    info!("RustyWhisper Rune desktop UI ready");
                }
                Err(err) => {
                    error!("{err}");
                    if err.to_ascii_lowercase().contains("already running") {
                        boot_handle.quit();
                    } else {
                        let msg = err.clone();
                        let reveal = boot_handle.clone();
                        boot_handle.update(move |s, tx| {
                            s.booting = false;
                            s.boot_error = Some(msg.clone());
                            s.toast(msg, state::ToastTone::Danger, tx);
                            reveal.release_first_present();
                        });
                    }
                }
            })
        {
            error!("failed to spawn RustyWhisper boot thread: {err}");
            let reveal = error_handle.clone();
            error_handle.update(move |s, _| {
                s.booting = false;
                s.boot_error = Some(format!("Could not start RustyWhisper: {err}"));
                reveal.release_first_present();
            });
        }
    }

    app.run();
}

/// Live drawing for the headless pictures: a few marks inside a picked region.
fn ink_scene(s: &mut AppState, surface: &'static str, auto: bool, tool: Option<Tool>) {
    use ow_walkthrough::live::Action;
    use ow_walkthrough::snap::PointF;
    let ink = InkSession::demo("wt-sample-1", auto, u16::from(surface == "ink") * 3);
    let act = |action| {
        let _ = crate::live_ink::act(&ink, Some(0), action);
    };
    if surface == "ink" {
        act(Action::Keep { enabled: true });
        type Drawn = (Tool, usize, &'static [(f64, f64)], &'static str);
        let marks: [Drawn; 7] = [
            (Tool::Region, 0, &[(160.0, 120.0), (1280.0, 780.0)], ""),
            (Tool::Arrow, 0, &[(660.0, 560.0), (1060.0, 280.0)], ""),
            (Tool::Box, 3, &[(200.0, 330.0), (560.0, 450.0)], ""),
            (Tool::Ellipse, 2, &[(1040.0, 200.0), (1230.0, 310.0)], ""),
            (Tool::Highlight, 1, &[(230.0, 520.0), (520.0, 522.0)], ""),
            (Tool::Step, 3, &[(640.0, 580.0)], ""),
            (Tool::Text, 0, &[(700.0, 600.0)], "Click here"),
        ];
        for (tool, index, points, text) in marks {
            act(Action::Tool { tool });
            act(Action::Color { index });
            act(Action::Draw {
                tool,
                points: points.iter().map(|&(x, y)| PointF::new(x, y)).collect(),
                text: text.into(),
                pinned: false,
            });
        }
        act(Action::RedactStyle {
            style: ow_core::settings::SnapRedactStyle::Pixelate,
        });
        act(Action::Tool { tool: Tool::Redact });
        act(Action::Draw {
            tool: Tool::Redact,
            points: vec![PointF::new(460.0, 150.0), PointF::new(900.0, 220.0)],
            text: String::new(),
            pinned: false,
        });
        act(Action::Drop);
    }
    if let Some(tool) = tool {
        act(Action::Tool { tool });
    }
    if surface == "ink" {
        // What the app photographs to show under a Pixelate mark.
        let style = ow_core::settings::SnapRedactStyle::Pixelate;
        let mut cover = crate::media::RgbaSurface::from_cached(&make_demo_screenshot(0, 1280, 800));
        cover.apply_redaction(0, 0, 1280, 800, "pixelate");
        let key = crate::live_ink::cover_key(0, style);
        s.media.insert(key, cover.into_cached());
    }
    s.ink_session = Some(ink);
    s.headless_surface_preview = Some(surface);
}
