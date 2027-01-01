//! Native floating transparent always-on-top Recording Overlay window rendered by Rune.
//!
//! Matches `ui/src/overlays/WaveformOverlay.tsx`, `overlayPosition.ts`, and `stateMachine.ts`:
//! - All 11 GPU-accelerated voice looks + transcribing morph + AI cleanup tidy lines + verdicts
//! - Live streaming preview bubble respecting `preview_layout` (`above` | `below` | `hidden`)
//! - Respects `overlay_show_labels` and granular `overlay_label_parts` (`dot`, `status`, `timer`)
//! - Profile, hands-free and destination badges, and a language chip to click
//! - Stop, Copy and Cancel under the pointer while recording; a cancel strip while working
//! - Multi-monitor & taskbar-aware bottom-center positioning with generous shadow margins

use crate::icons;
use crate::looks::BAND_H;
use crate::state::{AppState, CANCEL_STRIP, OVERLAY_PILL_W, OverlayPhase};
use crate::theme::{MOTION_SNAP, Theme, font};
use crate::widgets::fmt_clock;
use ow_app::controller::UiAppSettingsPatch;
use rune::{
    Color, Cx, Cycle, El, SharedWindowSpec, Transition, Tx, WindowOptions, canvas_live, col, el,
    icon, row, text,
};
use std::time::{Duration, Instant};

/// Generous transparent window size so pill shadows (28px blur) and live preview bubbles never clip.
const OVERLAY_SIZE: (f32, f32) = (420.0, 268.0);
const WORK_AREA_MARGIN_LOGICAL: f64 = 10.0;

/// How often an open overlay looks for a Windows panel over it.
const PANEL_CHECK: Duration = Duration::from_millis(200);

const BREATHE: Cycle = Cycle {
    period: 1.5,
    phase: 0.0,
    stops: &[(0.0, 0.2), (0.5, 1.0), (1.0, 0.2)],
    still: 0.65,
    fps: Cycle::DISPLAY_RATE,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PreviewPlacement {
    Above,
    Below,
    Hidden,
}

fn resolve_preview_placement(layout: &str) -> PreviewPlacement {
    match layout.trim().to_ascii_lowercase().as_str() {
        "hidden" | "none" | "off" => PreviewPlacement::Hidden,
        "below" | "header" | "floating_card" => PreviewPlacement::Below,
        _ => PreviewPlacement::Above,
    }
}

/// Compute a taskbar-aware bottom-center physical screen position clamped to the display work area.
#[must_use]
pub(crate) fn compute_overlay_position(
    work_origin: (i32, i32),
    work_size: (u32, u32),
    scale: f64,
    logical_size: (f32, f32),
) -> (i32, i32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let win_w = (f64::from(logical_size.0) * scale).round() as i32;
    let win_h = (f64::from(logical_size.1) * scale).round() as i32;
    let margin = (WORK_AREA_MARGIN_LOGICAL * scale).round() as i32;

    let work_w = i32::try_from(work_size.0).unwrap_or(i32::MAX);
    let work_h = i32::try_from(work_size.1).unwrap_or(i32::MAX);

    let min_x = work_origin.0.saturating_add(margin);
    let max_x = work_origin
        .0
        .saturating_add(work_w)
        .saturating_sub(win_w)
        .saturating_sub(margin)
        .max(min_x);
    let centered_x = work_origin.0.saturating_add((work_w - win_w) / 2);
    let x = centered_x.clamp(min_x, max_x);

    let min_y = work_origin.1.saturating_add(margin);
    let max_y = work_origin
        .1
        .saturating_add(work_h)
        .saturating_sub(win_h)
        .saturating_sub(margin)
        .max(min_y);
    let bottom_y = work_origin
        .1
        .saturating_add(work_h)
        .saturating_sub(win_h)
        .saturating_sub(margin);
    let y = bottom_y.clamp(min_y, max_y);

    (x, y)
}

/// The nearest spot to `usual` that a panel covers least: beside it, or above it.
///
/// Windows Search and Start draw over always-on-top windows, so the overlay has to move aside.
fn spot_clear_of(
    panel: [i32; 4],
    usual: (i32, i32),
    size: (i32, i32),
    work: [i32; 4],
) -> (i32, i32) {
    let [left, top, right, bottom] = panel;
    let covered = |(x, y): (i32, i32)| {
        let w = ((x + size.0).min(right) - x.max(left)).max(0);
        let h = ((y + size.1).min(bottom) - y.max(top)).max(0);
        i64::from(w) * i64::from(h)
    };
    let moved = |(x, y): (i32, i32)| (x - usual.0).abs() + (y - usual.1).abs();
    [
        usual,
        (left - size.0, usual.1),
        (right, usual.1),
        (usual.0, top - size.1),
    ]
    .into_iter()
    .map(|(x, y)| {
        (
            x.clamp(work[0], (work[2] - size.0).max(work[0])),
            y.clamp(work[1], (work[3] - size.1).max(work[1])),
        )
    })
    .min_by_key(|spot| (covered(*spot), moved(*spot)))
    .unwrap_or(usual)
}

/// Where the overlay belongs now: bottom center, or clear of an open Windows panel.
fn overlay_spot() -> Option<(i32, i32)> {
    let displays = rune::displays();
    let d = displays.iter().find(|d| d.primary).or(displays.first())?;
    let (origin, area) = d.work_area();
    let usual = compute_overlay_position(origin, area, d.scale, OVERLAY_SIZE);
    let Some(panel) = ow_platform::windows_ext::open_shell_panel() else {
        return Some(usual);
    };
    let scale = if d.scale > 0.0 { d.scale } else { 1.0 };
    let size = (
        (f64::from(OVERLAY_SIZE.0) * scale).round() as i32,
        (f64::from(OVERLAY_SIZE.1) * scale).round() as i32,
    );
    let work = [
        origin.0,
        origin.1,
        origin.0.saturating_add_unsigned(area.0),
        origin.1.saturating_add_unsigned(area.1),
    ];
    Some(spot_clear_of(panel, usual, size, work))
}

/// Move the open overlay when Windows Search or Start opens over it, and back afterwards.
pub fn keep_overlay_clear(s: &mut AppState) {
    if !cfg!(windows) || rune::is_headless() || s.overlay_visibility != Visibility::Visible {
        return;
    }
    let (Some(window), Some((at, checked))) = (&s.overlay_window, s.overlay_spot) else {
        return;
    };
    if checked.elapsed() < PANEL_CHECK {
        return;
    }
    let spot = overlay_spot().unwrap_or(at);
    if spot != at {
        window.set_position(spot);
    }
    s.overlay_spot = Some((spot, Instant::now()));
}

// The native window outlives the pill. Prepare its renderer once, then
// keep it hidden and unscheduled between recordings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Visibility {
    Prepared,
    Visible,
    Fading(Instant),
    Hidden,
}

impl Visibility {
    pub(crate) fn needs_frame(self) -> bool {
        matches!(self, Self::Visible | Self::Fading(_))
    }
}

pub(crate) fn prepare_overlay(s: &mut AppState, tx: &mut Tx) {
    if !rune::is_headless() && s.settings.overlay_look != "hidden" && s.overlay_window.is_none() {
        create_overlay(s, tx, true);
    }
}

pub fn open_overlay(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() || s.settings.overlay_look == "hidden" {
        return;
    }
    let Some(window) = s.overlay_window.as_ref().filter(|w| !w.is_closed()) else {
        create_overlay(s, tx, false);
        return;
    };
    if !s.overlay_visibility.needs_frame() {
        if let Some(spot) = overlay_spot() {
            window.set_position(spot);
            s.overlay_spot = Some((spot, Instant::now()));
        }
        window.set_exclude_from_capture(!s.captures_own_windows());
        if s.overlay_visibility == Visibility::Prepared {
            window.release_first_present();
        } else {
            window.show();
        }
    }
    // A new take during the exit animation cancels the pending hide.
    s.overlay_visibility = Visibility::Visible;
}

fn create_overlay(s: &mut AppState, tx: &mut Tx, deferred: bool) {
    let mut options = WindowOptions::default()
        .defer_first_present(deferred)
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .min_size((0.0, 0.0))
        .linux(|l| l.skip_taskbar(true))
        .macos(|m| m.shadow(false))
        .windows(|w| {
            w.tool_window(true)
                .skip_taskbar(true)
                .no_activate(true)
                .undecorated_shadow(false)
        });

    let spot = overlay_spot();
    if let Some(spot) = spot {
        options = options.position(spot);
    }
    s.overlay_spot = spot.map(|spot| (spot, Instant::now()));

    let handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "overlay",
            "RustyWhisper overlay",
            OVERLAY_SIZE,
            overlay_window_view,
        )
        .options(options)
        .poll(crate::poll)
        .on_close(|s, _| {
            s.overlay_window = None;
        })
        .open_inactive(),
    );
    handle.set_exclude_from_capture(!s.captures_own_windows());
    s.overlay_window = Some(handle);
    s.overlay_visibility = if deferred {
        Visibility::Prepared
    } else {
        Visibility::Visible
    };
}

pub(crate) fn hide_overlay_when_idle(s: &mut AppState) {
    let Some(window) = &s.overlay_window else {
        s.overlay_visibility = Visibility::Hidden;
        return;
    };
    if s.overlay_phase != OverlayPhase::Idle && s.settings.overlay_look != "hidden" {
        return;
    }
    // The view has already removed the pill. Let Rune finish its exit
    // transition before hiding the native surface.
    match s.overlay_visibility {
        Visibility::Visible => s.overlay_visibility = Visibility::Fading(Instant::now()),
        Visibility::Fading(since) if since.elapsed() >= Duration::from_millis(120) => {
            window.hide();
            s.overlay_visibility = Visibility::Hidden;
            s.pill_hover = false;
        }
        _ => {}
    }
}

fn overlay_window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    col()
        .key("overlay-window-root")
        .w_full()
        .h_full()
        .items_center()
        .justify_end()
        .px(24.0)
        .pt(14.0)
        .pb(24.0)
        .child(overlay_pill(s, &t))
}

/// Resolve the active profile name to show as a badge during recording/cleanup.
fn active_profile_badge(s: &AppState) -> Option<(String, bool)> {
    if let Some(rp) = &s.quick_extra.recording_profile {
        let name = rp.name.trim();
        if !name.is_empty() {
            let is_ai = rp.id != "plain-dictation" && rp.id != "plain";
            return Some((name.to_string(), is_ai));
        }
    }
    match s.start_profile_id() {
        "" => None,
        "standard-cleanup" => Some(("Standard cleanup".into(), true)),
        id => s
            .profiles
            .iter()
            .find(|p| p.id == id)
            .map(|p| (p.name.clone(), true)),
    }
}

/// Resolve effective label visibility from `overlay_show_labels` and `overlay_label_parts`.
fn resolve_label_parts(s: &AppState) -> (bool, bool, bool) {
    if !s.settings.overlay_show_labels {
        return (false, false, false);
    }
    if let Some(parts) = &s.settings.overlay_label_parts {
        (parts.dot, parts.status, parts.timer)
    } else {
        (true, true, true)
    }
}

/// The badges along the top.
const BADGE_H: f32 = 18.0;
const BADGE_MARGIN: f32 = 9.0;
/// The label under the look.
const LABEL_H: f32 = 24.0;
/// The look at the size it has beside the clock, above the live words.
const SMALL_LOOK_H: f32 = 24.0;

/// Reusable floating pill rendered in the native overlay window (and in headless preview scenes).
#[must_use]
pub fn overlay_pill(s: &AppState, t: &Theme) -> El {
    if s.overlay_phase == OverlayPhase::Idle {
        return if s.walkthrough_recording {
            walkthrough_overlay_pill(s, t)
        } else {
            el().key("overlay-empty")
        };
    }
    let placement = resolve_preview_placement(&s.settings.preview_layout);
    let working = matches!(
        s.overlay_phase,
        OverlayPhase::Transcribing | OverlayPhase::Cleaning
    );
    let words = (placement != PreviewPlacement::Hidden
        && s.overlay_phase == OverlayPhase::Recording
        && s.settings.streaming_enabled
        && !s.live_preview_text.trim().is_empty())
    .then(|| live_words(s, t));
    let top = top_row(s, t);
    let accented = s.overlay_phase == OverlayPhase::Recording
        && (is_command(s) || s.overlay_destination.is_some());
    let card = col()
        .key("overlay-pill")
        .w(OVERLAY_PILL_W)
        .radius(12.0)
        .fill(t.pill)
        .border(1.0, if accented { t.accent } else { t.pill_border })
        .shadow(12.0, 28.0, t.shadow)
        .motion(MOTION_SNAP)
        .transition(Transition::offset(0.0, 6.0).springs(rune::tok::motion::pair::INSTANT))
        .on_hover_change(|s: &mut AppState, over, _| s.pill_hover = over);
    let divider = || el().h(1.0).mx(12.0).fill(t.pill_border);

    match (words, placement) {
        _ if s.overlay_phase == OverlayPhase::Error => card.child(problem(s, t)),
        (Some(words), PreviewPlacement::Below) => card
            .children(top)
            .child(live_header(s, t))
            .child(divider())
            .child(words),
        (Some(words), _) => card
            .children(top)
            .child(words)
            .child(divider())
            .child(look_band(s))
            .child(label_row(s, t)),
        (None, _) => card
            .children(top)
            .child(look_band(s))
            .child(label_row(s, t)),
    }
    .children(working.then(|| cancel_strip(t)))
}

fn is_command(s: &AppState) -> bool {
    s.overlay_notice.as_deref() == Some("Command Mode")
}

fn look_band(s: &AppState) -> El {
    canvas_live(&s.band)
        .key("overlay-live-band")
        .size(OVERLAY_PILL_W, BAND_H)
        .a11y_hidden()
}

/// Destination, hands-free and profile badges, and the language to switch.
fn top_row(s: &AppState, t: &Theme) -> Option<El> {
    let listening = s.overlay_phase == OverlayPhase::Recording;
    let mut badges = Vec::new();
    if listening && is_command(s) {
        badges.push((None, "Command Mode".to_owned()));
    }
    if let Some(destination) = &s.overlay_destination {
        badges.push((None, destination.clone()));
    }
    if listening && s.hands_free_active {
        badges.push((Some(&icons::LOCK), "Hands-free".to_owned()));
    }
    if (listening
        || matches!(
            s.overlay_phase,
            OverlayPhase::Transcribing | OverlayPhase::Cleaning
        ))
        && let Some((name, _)) = active_profile_badge(s)
    {
        badges.push((None, name));
    }
    let language = listening.then(|| language_chip(s, t)).flatten();
    if badges.is_empty() && language.is_none() {
        return None;
    }
    Some(
        row()
            .key("overlay-top-row")
            .w_full()
            .px(BADGE_MARGIN)
            .pt(BADGE_MARGIN)
            .gap(5.0)
            .center_y()
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(5.0)
                    .children(badges.into_iter().map(|(mark, words)| {
                        row()
                            .h(BADGE_H)
                            .min_w(0.0)
                            .px(9.0)
                            .gap(5.0)
                            .center_y()
                            .radius(BADGE_H / 2.0)
                            .fill(t.accent.alpha(0.18))
                            .children(mark.map(|mark| icon(mark, 9.0).color(t.accent_soft)))
                            .child(
                                text(words)
                                    .font(font(11.0, 620.0))
                                    .color(t.accent_soft)
                                    .truncate(),
                            )
                    })),
            )
            .children(language),
    )
}

/// The language being dictated in, which a click changes. Shown with two or more to pick from.
fn language_chip(s: &AppState, t: &Theme) -> Option<El> {
    let choices = s.settings.dictation_languages.clone();
    let current = if s.settings.active_language.is_empty() {
        s.settings.language.clone()
    } else {
        s.settings.active_language.clone()
    };
    if choices.len() < 2 || current.is_empty() {
        return None;
    }
    let name = ow_core::catalog::language_label(&current);
    Some(
        row()
            .key("ov-lang-chip")
            .role("button")
            .label(format!("Switch dictation language ({name})"))
            .focusable(true)
            .h(BADGE_H)
            .min_w(30.0)
            .shrink_by(0.0)
            .px(9.0)
            .center()
            .radius(BADGE_H / 2.0)
            .fill(t.hover.alpha(0.85))
            .border(1.0, t.pill_border)
            .hover_border(t.accent)
            .child(
                text(current.to_ascii_uppercase())
                    .font(font(11.0, 700.0))
                    .color(t.text),
            )
            .on_press(move |s: &mut AppState| {
                if let Some(at) = choices
                    .iter()
                    .position(|c| c.eq_ignore_ascii_case(&current))
                {
                    let next = choices[(at + 1) % choices.len()].clone();
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        active_language: Some(next.clone()),
                        language: Some(next),
                        ..Default::default()
                    });
                }
            }),
    )
}

/// The words heard so far. The newest stay in view once they fill the room.
fn live_words(s: &AppState, t: &Theme) -> El {
    let size = f32::from(s.settings.preview_font_size_pt.clamp(11, 22));
    col()
        .key("overlay-preview")
        .w_full()
        .max_h(128.0)
        .px(12.0)
        .py(10.0)
        .child(
            col()
                .w_full()
                .min_h(0.0)
                .clip_rounded(1.0)
                .justify_end()
                .child(
                    text(s.live_preview_text.trim().to_owned())
                        .font(font(size, 450.0).lh((size * 1.35).max(17.0)))
                        .color(t.text)
                        .wrap()
                        .w_full()
                        .shrink_by(0.0),
                ),
        )
}

fn live_dot(s: &AppState, t: &Theme) -> El {
    let accented = is_command(s) || s.overlay_destination.is_some();
    let tone = if accented { t.accent } else { t.red };
    el().size(17.0, 17.0)
        .shrink_by(0.0)
        .center()
        .radius(8.5)
        .fill(tone.alpha(0.22))
        .child(el().size(8.0, 8.0).radius(4.0).fill(tone))
        .cycle(BREATHE)
}

/// The clock and a small copy of the look, above the live words.
fn live_header(s: &AppState, t: &Theme) -> El {
    let (dot, _, clock) = resolve_label_parts(s);
    let scale = SMALL_LOOK_H / BAND_H;
    let small_w = OVERLAY_PILL_W * scale;
    row()
        .key("overlay-header")
        .w_full()
        .h(36.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .children(dot.then(|| live_dot(s, t)))
        .children(clock.then(|| {
            text(fmt_clock(s.recording_secs))
                .font(font(13.0, 440.0))
                .color(t.muted)
        }))
        .child(if s.pill_hover {
            row()
                .grow(1.0)
                .justify_end()
                .child(recording_controls(s, t))
        } else {
            row().grow(1.0).justify_center().child(
                el().size(small_w, SMALL_LOOK_H).clip_rounded(1.0).child(
                    look_band(s)
                        .absolute(
                            (small_w - OVERLAY_PILL_W) / 2.0,
                            (SMALL_LOOK_H - BAND_H) / 2.0,
                        )
                        .scale(scale),
                ),
            )
        })
}

/// What is happening, centered under the look. While the pointer is over the card, its buttons.
fn label_row(s: &AppState, t: &Theme) -> El {
    let phase = s.overlay_phase;
    let working = matches!(phase, OverlayPhase::Transcribing | OverlayPhase::Cleaning);
    let holder = row()
        .key("overlay-footer")
        .w(OVERLAY_PILL_W - if working { CANCEL_STRIP } else { 0.0 })
        .h(LABEL_H)
        .px(12.0)
        .pb(6.0)
        .gap(6.0)
        .center();
    if s.pill_hover {
        if phase == OverlayPhase::Recording {
            return holder.child(recording_controls(s, t));
        }
        let finished = s.last_result.as_ref().map(|e| e.text.clone());
        if phase == OverlayPhase::Done
            && let Some(words) = finished.filter(|words| !words.trim().is_empty())
        {
            return holder.child(copy_chip(s, t, words));
        }
    }
    let command = is_command(s);
    let notice = if phase == OverlayPhase::Transcribing {
        Some(s.transcription_label())
    } else {
        s.overlay_notice.clone().filter(|_| !command)
    };
    let (words, tone) = match phase {
        OverlayPhase::Recording if command => ("Listening for an edit", t.accent_soft),
        OverlayPhase::Recording if s.settings.streaming_enabled => ("Listening", t.text),
        OverlayPhase::Recording => ("Recording", t.text),
        OverlayPhase::Transcribing => ("Transcribing…", t.text),
        OverlayPhase::Cleaning => ("Cleaning up…", t.text),
        OverlayPhase::Done => ("Done", t.text),
        OverlayPhase::Canceled => ("Canceled", t.text),
        OverlayPhase::Error | OverlayPhase::Idle => ("", t.text),
    };
    let (dot, status, clock) = resolve_label_parts(s);
    let live = phase == OverlayPhase::Recording;
    holder
        .children((live && dot).then(|| live_dot(s, t)))
        .children((!live || status).then(|| {
            text(notice.unwrap_or_else(|| words.to_owned()))
                .font(font(13.0, 700.0))
                .color(tone)
                .truncate()
        }))
        .children((live && clock).then(|| {
            text(fmt_clock(s.recording_secs))
                .font(font(13.0, 440.0))
                .color(t.muted)
                .pl(2.0)
        }))
}

fn copy_chip(s: &AppState, t: &Theme, words: String) -> El {
    let copied = s
        .copied_key
        .as_ref()
        .is_some_and(|(key, _)| key == "overlay-copy");
    control(
        t,
        "overlay-copy",
        if copied { "Copied" } else { "Copy" },
        if copied { &icons::CHECK } else { &icons::COPY },
        t.text,
    )
    .on_press(move |s: &mut AppState, tx: &mut Tx| {
        s.copy_text("overlay-copy", words.clone(), tx);
    })
}

/// A button the size of a badge.
fn control(t: &Theme, key: &'static str, words: &str, mark: &'static rune::Icon, ink: Color) -> El {
    row()
        .key(key)
        .role("button")
        .label(words.to_owned())
        .focusable(true)
        .h(BADGE_H)
        .px(8.0)
        .gap(4.0)
        .center()
        .radius(BADGE_H / 2.0)
        .fill(t.hover.alpha(0.85))
        .border(1.0, t.pill_border)
        .hover_border(t.accent)
        .child(icon(mark, 10.0).color(ink))
        .child(text(words.to_owned()).font(font(11.0, 620.0)).color(ink))
}

fn recording_controls(s: &AppState, t: &Theme) -> El {
    let words = s.live_preview_text.trim();
    row()
        .gap(5.0)
        .center_y()
        .child(
            control(t, "overlay-stop", "Stop", &icons::SQUARE, t.red_text)
                .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_toggle_dictation(tx)),
        )
        .children((!words.is_empty()).then(|| copy_chip(s, t, words.to_owned())))
        .child(
            control(t, "overlay-cancel", "Cancel", &icons::X, t.text)
                .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_cancel_dictation(tx)),
        )
}

/// All of the right end cancels the dictation being worked on.
fn cancel_strip(t: &Theme) -> El {
    row()
        .key("overlay-cancel")
        .role("button")
        .label("Cancel")
        .focusable(true)
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .w(CANCEL_STRIP)
        .center_y()
        .radius(11.0)
        .hover_fill(t.red.alpha(0.24))
        .transition(Transition::offset(CANCEL_STRIP, 0.0))
        .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_cancel_dictation(tx))
        .child(el().w(1.0).h_full().fill(t.pill_border))
        .child(
            row()
                .grow(1.0)
                .justify_center()
                .child(icon(&icons::X, 20.0).color(t.text)),
        )
}

/// What went wrong, in full.
fn problem(s: &AppState, t: &Theme) -> El {
    row()
        .key("overlay-problem")
        .w_full()
        .min_h(BAND_H + LABEL_H)
        .px(16.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .child(
            el().size(28.0, 28.0)
                .shrink_by(0.0)
                .center()
                .radius(14.0)
                .fill(t.amber.alpha(0.22))
                .child(
                    el().size(22.0, 22.0)
                        .center()
                        .radius(11.0)
                        .fill(t.amber)
                        .child(text("!").font(font(15.0, 800.0)).color(Color::BLACK)),
                ),
        )
        .child(
            text(
                s.overlay_error_text
                    .clone()
                    .unwrap_or_else(|| "Something went wrong.".into()),
            )
            .font(font(13.0, 620.0).lh(17.0))
            .color(t.text)
            .wrap()
            .max_lines(4)
            .grow(1.0)
            .min_w(0.0),
        )
}

fn walkthrough_overlay_pill(s: &AppState, t: &Theme) -> El {
    let wt_id = s
        .active_walkthrough
        .as_ref()
        .map(|w| w.id.clone())
        .unwrap_or_default();
    let paused = s.walkthrough_paused;
    let snap_id = wt_id.clone();
    let pause_id = wt_id.clone();
    let finish_id = wt_id;

    row()
        .key("overlay-walkthrough-pill")
        .px(14.0)
        .h(46.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .fill(t.pill)
        .border(
            1.0,
            if paused {
                t.amber.alpha(0.6)
            } else {
                t.pill_border
            },
        )
        .shadow(12.0, 28.0, t.shadow)
        .child(
            el().size(9.0, 9.0)
                .radius(4.5)
                .fill(if paused { t.amber } else { t.green })
                .cycle(BREATHE),
        )
        .child(
            text(format!(
                "{}  {}",
                if paused { "Paused" } else { "Walkthrough" },
                fmt_clock(s.walkthrough_ui.elapsed_secs as u64)
            ))
            .font(font(12.5, 620.0))
            .color(t.text),
        )
        .child(
            row()
                .key("ov-wt-snap")
                .role("button")
                .label("Snap step")
                .focusable(true)
                .px(10.0)
                .h(28.0)
                .gap(5.0)
                .center()
                .radius(14.0)
                .fill(t.accent)
                .hover_brightness(1.1)
                .press_scale(0.95)
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.snap_walkthrough(snap_id.clone());
                    }
                })
                .child(icon(&icons::CAMERA, 12.0).color(Color::WHITE))
                .child(text("Snap").font(font(11.5, 650.0)).color(Color::WHITE)),
        )
        .child(
            el().key("ov-wt-pause")
                .role("button")
                .label(if paused { "Resume" } else { "Pause" })
                .focusable(true)
                .size(28.0, 28.0)
                .radius(14.0)
                .center()
                .fill(t.hover)
                .hover_fill(t.border_strong)
                .press_scale(0.94)
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.pause_walkthrough(pause_id.clone(), !paused);
                    } else {
                        s.walkthrough_paused = !paused;
                    }
                })
                .child(icon(if paused { &icons::PLAY } else { &icons::PAUSE }, 12.0).color(t.text)),
        )
        .child(
            el().key("ov-wt-finish")
                .role("button")
                .label("Finish walkthrough")
                .focusable(true)
                .size(28.0, 28.0)
                .radius(14.0)
                .center()
                .fill(t.green.alpha(0.24))
                .hover_fill(t.green.alpha(0.4))
                .press_scale(0.94)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    crate::pages::walkthrough::finish_walkthrough(s, finish_id.clone(), tx);
                })
                .child(icon(&icons::CHECK, 12.0).color(t.green_text)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_position_centers_above_taskbar_and_handles_negative_monitors() {
        // Primary 1920x1080 monitor with 48px bottom taskbar -> work_area height 1032
        let (x, y) = compute_overlay_position((0, 0), (1920, 1032), 1.0, OVERLAY_SIZE);
        assert_eq!(x, (1920 - 420) / 2);
        assert_eq!(y, 1032 - 268 - 10);

        // Secondary monitor to the left with negative X origin and 1.5x DPI scaling
        let (lx, ly) = compute_overlay_position((-1920, -100), (1920, 1040), 1.5, OVERLAY_SIZE);
        assert!(lx >= -1920 + 15);
        assert!(lx + (420.0 * 1.5) as i32 <= -15);
        assert!(ly >= -100 + 15);
        assert!(ly + (268.0 * 1.5) as i32 <= 940 - 15);
    }

    #[test]
    fn overlay_moves_clear_of_windows_search_by_the_shortest_way() {
        let size = (420, 268);
        let work = [0, 0, 1920, 1032];
        let usual = compute_overlay_position((0, 0), (1920, 1032), 1.0, OVERLAY_SIZE);
        // Search and Start as measured on Windows at 1920x1080.
        let search = [751, 282, 1551, 1080];
        assert_eq!(spot_clear_of(search, usual, size, work), (331, usual.1));
        let start = [560, 282, 1360, 1032];
        assert_eq!(spot_clear_of(start, usual, size, work), (140, usual.1));
        // No room beside it, so above.
        let wide = [200, 400, 1700, 1032];
        assert_eq!(spot_clear_of(wide, usual, size, work), (usual.0, 132));
        // Open on another display, or over everything: stay.
        let elsewhere = [-1200, 282, -400, 1080];
        assert_eq!(spot_clear_of(elsewhere, usual, size, work), usual);
        assert_eq!(spot_clear_of([0, 0, 1920, 1080], usual, size, work), usual);
    }

    #[test]
    fn preview_layout_aliases_resolve_cleanly() {
        assert_eq!(resolve_preview_placement("above"), PreviewPlacement::Above);
        assert_eq!(resolve_preview_placement("footer"), PreviewPlacement::Above);
        assert_eq!(
            resolve_preview_placement("bottom_bar"),
            PreviewPlacement::Above
        );
        assert_eq!(resolve_preview_placement("below"), PreviewPlacement::Below);
        assert_eq!(resolve_preview_placement("header"), PreviewPlacement::Below);
        assert_eq!(
            resolve_preview_placement("floating_card"),
            PreviewPlacement::Below
        );
        assert_eq!(
            resolve_preview_placement("hidden"),
            PreviewPlacement::Hidden
        );
        assert_eq!(resolve_preview_placement("off"), PreviewPlacement::Hidden);
    }
}
