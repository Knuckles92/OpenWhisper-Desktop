//! Native floating transparent always-on-top Recording Overlay window rendered by Rune.
//!
//! Matches `ui/src/overlays/WaveformOverlay.tsx`, `overlayPosition.ts`, and `stateMachine.ts`:
//! - All 11 GPU-accelerated voice looks + transcribing morph + AI cleanup tidy lines + verdicts
//! - Live streaming preview bubble respecting `preview_layout` (`above` | `below` | `hidden`)
//! - Respects `overlay_show_labels` and granular `overlay_label_parts` (`dot`, `status`, `timer`)
//! - Active AI cleanup / recording profile badge, hands-free chip, and clickable language cycler
//! - Smooth hover Stop / Cancel / Copy pill controls
//! - Multi-monitor & taskbar-aware bottom-center positioning with generous shadow margins

use crate::icons;
use crate::looks::BAND_H;
use crate::state::{AppState, OVERLAY_PILL_W, OverlayPhase};
use crate::theme::{MORPH, Theme, font};
use crate::widgets::fmt_clock;
use ow_app::controller::UiAppSettingsPatch;
use rune::{
    Color, Cx, Cycle, El, ScrollSpec, SharedWindowSpec, Transition, Tx, WindowOptions, canvas_live,
    col, el, icon, row, text,
};

/// Generous transparent window size so pill shadows (28px blur) and live preview bubbles never clip.
const OVERLAY_SIZE: (f32, f32) = (420.0, 268.0);
const WORK_AREA_MARGIN_LOGICAL: f64 = 10.0;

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

pub fn open_overlay(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() || s.settings.overlay_look == "hidden" {
        return;
    }
    if s.overlay_window.as_ref().is_some_and(|w| !w.is_closed()) {
        return;
    }
    s.overlay_window = None;
    let mut options = WindowOptions::default()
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

    let displays = rune::displays();
    if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
        let (work_origin, work_size) = d.work_area();
        let pos = compute_overlay_position(work_origin, work_size, d.scale, OVERLAY_SIZE);
        options = options.position(pos);
    }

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
}

pub fn close_overlay_when_idle(s: &mut AppState) {
    if s.overlay_phase == OverlayPhase::Idle
        && let Some(window) = s.overlay_window.take()
    {
        window.close();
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

/// Reusable floating pill rendered in the native overlay window (and in headless preview scenes).
#[must_use]
pub fn overlay_pill(s: &AppState, t: &Theme) -> El {
    if s.overlay_phase == OverlayPhase::Idle && !s.walkthrough_recording {
        return el().key("overlay-empty");
    }

    if s.overlay_phase == OverlayPhase::Idle && s.walkthrough_recording {
        return walkthrough_overlay_pill(s, t);
    }

    let placement = resolve_preview_placement(&s.settings.preview_layout);
    let show_preview = placement != PreviewPlacement::Hidden
        && s.settings.streaming_enabled
        && !s.live_preview_text.trim().is_empty()
        && matches!(
            s.overlay_phase,
            OverlayPhase::Recording | OverlayPhase::Transcribing | OverlayPhase::Cleaning
        );

    let preview_bubble = if show_preview {
        Some(live_preview_card(s, t))
    } else {
        None
    };

    let pill = recording_pill_card(s, t);

    let mut stack = col()
        .key("overlay-stack")
        .items_center()
        .gap(8.0)
        .transition(Transition::offset(0.0, 14.0));

    match placement {
        PreviewPlacement::Above => {
            if let Some(card) = preview_bubble {
                stack = stack.child(card);
            }
            stack = stack.child(pill);
        }
        PreviewPlacement::Below => {
            stack = stack.child(pill);
            if let Some(card) = preview_bubble {
                stack = stack.child(card);
            }
        }
        PreviewPlacement::Hidden => {
            stack = stack.child(pill);
        }
    }

    stack
}

fn live_preview_card(s: &AppState, t: &Theme) -> El {
    let font_pt = f32::from(s.settings.preview_font_size_pt.clamp(11, 22));
    let lh = (font_pt * 1.42).max(17.0);
    let preview_copy = s.live_preview_text.clone();
    let copied = s
        .copied_key
        .as_ref()
        .is_some_and(|(k, _)| k == "overlay-preview-copy");

    col()
        .key("overlay-preview")
        .w(348.0)
        .px(14.0)
        .py(10.0)
        .gap(6.0)
        .radius(14.0)
        .continuous_corners()
        .fill(t.pill)
        .border(1.0, t.pill_border)
        .shadow(10.0, 26.0, t.shadow)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(el().size(6.0, 6.0).radius(3.0).fill(t.accent_soft))
                        .child(text("LIVE PREVIEW").font(font(9.5, 680.0)).color(t.muted)),
                )
                .child(
                    row()
                        .key("ov-preview-copy-btn")
                        .role("button")
                        .label("Copy live preview")
                        .focusable(true)
                        .px(7.0)
                        .h(20.0)
                        .gap(4.0)
                        .center()
                        .radius(10.0)
                        .fill(if copied {
                            t.green_wash
                        } else {
                            t.hover.alpha(0.7)
                        })
                        .hover_fill(t.border_strong)
                        .press_scale(0.94)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.copy_text("overlay-preview-copy", preview_copy.clone(), tx);
                        })
                        .child(
                            icon(if copied { &icons::CHECK } else { &icons::COPY }, 10.0)
                                .color(if copied { t.green_text } else { t.muted }),
                        )
                        .child(
                            text(if copied { "Copied" } else { "Copy" })
                                .font(font(10.0, 600.0))
                                .color(if copied { t.green_text } else { t.muted }),
                        ),
                ),
        )
        .child(
            col()
                .key("overlay-preview-scroll")
                .w_full()
                .max_h(108.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(s.live_preview_text.clone())
                        .font(font(font_pt, 450.0).lh(lh))
                        .color(t.text)
                        .wrap()
                        .w_full(),
                ),
        )
}

fn recording_pill_card(s: &AppState, t: &Theme) -> El {
    let profile_badge = if matches!(
        s.overlay_phase,
        OverlayPhase::Recording | OverlayPhase::Transcribing | OverlayPhase::Cleaning
    ) {
        active_profile_badge(s)
    } else {
        None
    };

    let lang_choices: Vec<String> = if s.settings.dictation_languages.len() >= 2 {
        s.settings.dictation_languages.clone()
    } else {
        Vec::new()
    };
    let active_lang = if s.settings.active_language.is_empty() {
        s.settings.language.as_str()
    } else {
        s.settings.active_language.as_str()
    };
    let show_lang_chip = s.overlay_phase == OverlayPhase::Recording
        && lang_choices.len() >= 2
        && !active_lang.is_empty();
    let show_hands_free = s.overlay_phase == OverlayPhase::Recording && s.hands_free_active;
    let destination_badge = s.overlay_destination.clone();
    let has_top_row =
        profile_badge.is_some() || show_lang_chip || show_hands_free || destination_badge.is_some();

    let top_row = if has_top_row {
        let mut left = row().gap(5.0).center_y().grow(1.0).min_w(0.0);
        if let Some((pname, is_ai)) = profile_badge {
            let fg = if is_ai { t.purple_text } else { t.accent_soft };
            let bg = if is_ai { t.purple_wash } else { t.tint };
            left = left.child(
                row()
                    .key("ov-profile-badge")
                    .px(8.0)
                    .h(20.0)
                    .gap(4.0)
                    .center_y()
                    .radius(10.0)
                    .fill(bg)
                    .border(1.0, fg.alpha(0.32))
                    .child(
                        icon(
                            if is_ai {
                                &icons::WAND_SPARKLES
                            } else {
                                &icons::AUDIO_LINES
                            },
                            10.0,
                        )
                        .color(fg),
                    )
                    .child(text(pname).font(font(10.5, 640.0)).color(fg).truncate()),
            );
        }
        if let Some(dest) = destination_badge {
            left = left.child(
                row()
                    .key("ov-dest-badge")
                    .px(7.0)
                    .h(20.0)
                    .center()
                    .radius(10.0)
                    .fill(t.purple_wash)
                    .child(
                        text(dest)
                            .font(font(10.0, 620.0))
                            .color(t.purple_text)
                            .truncate(),
                    ),
            );
        }
        if show_hands_free {
            left = left.child(
                row()
                    .key("ov-handsfree-badge")
                    .px(7.0)
                    .h(20.0)
                    .center()
                    .radius(10.0)
                    .fill(t.tint)
                    .child(
                        text("Hands-free")
                            .font(font(10.0, 620.0))
                            .color(t.accent_soft),
                    ),
            );
        }

        let mut bar = row()
            .key("overlay-top-row")
            .w_full()
            .px(11.0)
            .pt(8.0)
            .gap(6.0)
            .center_y()
            .justify_between()
            .child(left);

        if show_lang_chip {
            let current = active_lang.to_string();
            let choices = lang_choices.clone();
            bar = bar.child(
                row()
                    .key("ov-lang-chip")
                    .role("button")
                    .label(format!(
                        "Switch dictation language ({})",
                        ow_core::catalog::language_label(&current)
                    ))
                    .focusable(true)
                    .px(8.0)
                    .h(20.0)
                    .gap(4.0)
                    .center()
                    .radius(10.0)
                    .fill(t.hover.alpha(0.85))
                    .border(1.0, t.border_strong)
                    .hover_fill(t.tint)
                    .press_scale(0.94)
                    .on_press(move |s: &mut AppState| {
                        if let Some(pos) = choices
                            .iter()
                            .position(|c| c.eq_ignore_ascii_case(&current))
                        {
                            let next = choices[(pos + 1) % choices.len()].clone();
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                active_language: Some(next.clone()),
                                language: Some(next),
                                ..Default::default()
                            });
                        }
                    })
                    .child(icon(&icons::GLOBE, 10.0).color(t.accent_soft))
                    .child(
                        text(active_lang.to_ascii_uppercase())
                            .font(font(10.0, 700.0))
                            .color(t.text),
                    ),
            );
        }
        Some(bar)
    } else {
        None
    };

    let (show_dot, show_status, show_timer) = resolve_label_parts(s);
    let any_label = show_dot || show_status || show_timer;

    let status_dot = match s.overlay_phase {
        OverlayPhase::Recording => el().size(9.0, 9.0).radius(4.5).fill(t.red).cycle(BREATHE),
        OverlayPhase::Transcribing => el().size(8.0, 8.0).radius(4.0).fill(t.accent),
        OverlayPhase::Cleaning => el()
            .size(8.0, 8.0)
            .radius(4.0)
            .fill(t.purple)
            .cycle(BREATHE),
        OverlayPhase::Done => el().size(8.0, 8.0).radius(4.0).fill(t.green),
        OverlayPhase::Canceled | OverlayPhase::Error => el().size(8.0, 8.0).radius(4.0).fill(t.red),
        OverlayPhase::Idle => el(),
    };

    let phase_label: String = match s.overlay_phase {
        OverlayPhase::Recording => s
            .overlay_notice
            .clone()
            .unwrap_or_else(|| "Recording".into()),
        OverlayPhase::Transcribing => s
            .overlay_notice
            .clone()
            .or_else(|| {
                s.transcription_percent
                    .filter(|_| s.set_deep.core_bool("show_transcription_progress", true))
                    .map(|percent| format!("Transcribing ({percent}%)"))
            })
            .unwrap_or_else(|| "Transcribing…".into()),
        OverlayPhase::Cleaning => s
            .overlay_notice
            .clone()
            .unwrap_or_else(|| "Cleaning up…".into()),
        OverlayPhase::Done => s.overlay_notice.clone().unwrap_or_else(|| "Done".into()),
        OverlayPhase::Canceled => s
            .overlay_notice
            .clone()
            .unwrap_or_else(|| "Canceled".into()),
        OverlayPhase::Error => s
            .overlay_error_text
            .clone()
            .unwrap_or_else(|| "Error".into()),
        OverlayPhase::Idle => String::new(),
    };

    let mut label_cluster = row().gap(7.0).center_y();
    if show_dot {
        label_cluster = label_cluster.child(status_dot);
    }
    if show_status && !phase_label.is_empty() {
        label_cluster = label_cluster.child(
            text(phase_label)
                .font(font(12.0, 640.0))
                .color(match s.overlay_phase {
                    OverlayPhase::Cleaning => t.purple_text,
                    OverlayPhase::Done => t.green_text,
                    OverlayPhase::Canceled | OverlayPhase::Error => t.red_text,
                    _ => t.text,
                })
                .truncate(),
        );
    }
    if show_timer && s.overlay_phase == OverlayPhase::Recording {
        label_cluster = label_cluster.child(
            text(fmt_clock(s.recording_secs))
                .font(font(12.0, 520.0))
                .color(if show_status { t.muted } else { t.text }),
        );
    }

    // Hover & quick controls: Stop / Cancel while dictating, Copy when text is ready
    let control_alpha = if s.pill_hover { 1.0 } else { 0.78 };
    let mut controls = row().gap(6.0).center_y().opacity(control_alpha);
    let mut has_controls = false;

    if s.is_busy_dictating() {
        has_controls = true;
        if !s.live_preview_text.trim().is_empty() {
            let live_copy = s.live_preview_text.clone();
            let copied = s
                .copied_key
                .as_ref()
                .is_some_and(|(k, _)| k == "overlay-pill-copy");
            controls = controls.child(
                el().key("overlay-copy")
                    .role("button")
                    .label("Copy transcript")
                    .focusable(true)
                    .size(23.0, 23.0)
                    .radius(11.5)
                    .center()
                    .fill(if copied { t.green_wash } else { t.hover })
                    .hover_fill(t.border_strong)
                    .press_scale(0.92)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text("overlay-pill-copy", live_copy.clone(), tx);
                    })
                    .child(
                        icon(if copied { &icons::CHECK } else { &icons::COPY }, 11.0)
                            .color(if copied { t.green_text } else { t.muted }),
                    ),
            );
        }
        controls = controls
            .child(
                el().key("overlay-stop")
                    .role("button")
                    .label("Stop recording")
                    .focusable(true)
                    .size(23.0, 23.0)
                    .radius(11.5)
                    .center()
                    .fill(t.red.alpha(0.24))
                    .hover_fill(t.red.alpha(0.45))
                    .press_scale(0.92)
                    .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_toggle_dictation(tx))
                    .child(icon(&icons::SQUARE, 10.0).color(t.red_text)),
            )
            .child(
                el().key("overlay-cancel")
                    .role("button")
                    .label("Cancel recording")
                    .focusable(true)
                    .size(23.0, 23.0)
                    .radius(11.5)
                    .center()
                    .fill(t.hover)
                    .hover_fill(t.border_strong)
                    .press_scale(0.92)
                    .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_cancel_dictation(tx))
                    .child(icon(&icons::X, 11.0).color(t.muted)),
            );
    } else if s.overlay_phase == OverlayPhase::Done {
        let latest_text = s
            .last_result
            .as_ref()
            .map(|e| e.text.clone())
            .filter(|txt| !txt.trim().is_empty());
        if let Some(txt) = latest_text {
            has_controls = true;
            let copied = s
                .copied_key
                .as_ref()
                .is_some_and(|(k, _)| k == "overlay-done-copy");
            controls = controls.child(
                row()
                    .key("overlay-done-copy")
                    .role("button")
                    .label("Copy completed transcript")
                    .focusable(true)
                    .px(8.0)
                    .h(22.0)
                    .gap(4.0)
                    .center()
                    .radius(11.0)
                    .fill(if copied { t.green_wash } else { t.hover })
                    .hover_fill(t.border_strong)
                    .press_scale(0.94)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text("overlay-done-copy", txt.clone(), tx);
                    })
                    .child(
                        icon(if copied { &icons::CHECK } else { &icons::COPY }, 10.5)
                            .color(if copied { t.green_text } else { t.text }),
                    )
                    .child(
                        text(if copied { "Copied" } else { "Copy" })
                            .font(font(10.5, 620.0))
                            .color(if copied { t.green_text } else { t.text }),
                    ),
            );
        }
    }

    let show_footer = any_label || (has_controls && s.pill_hover);
    let footer = if show_footer {
        let mut r = row()
            .key("overlay-footer")
            .h(28.0)
            .w_full()
            .px(14.0)
            .mb(4.0)
            .center_y()
            .justify_between();
        if any_label {
            r = r.child(label_cluster);
        } else {
            r = r.child(el());
        }
        if has_controls {
            r = r.child(controls);
        }
        r
    } else {
        el().h(4.0)
    };

    let border_color = match s.overlay_phase {
        OverlayPhase::Cleaning => t.purple.alpha(0.65),
        OverlayPhase::Done => t.green.alpha(0.65),
        OverlayPhase::Canceled | OverlayPhase::Error => t.red.alpha(0.68),
        OverlayPhase::Recording if s.quick_extra.recording_profile.is_some() => {
            t.accent.alpha(0.55)
        }
        _ => t.pill_border,
    };

    let mut pill = col()
        .key("overlay-pill")
        .w(OVERLAY_PILL_W)
        .radius(18.0)
        .continuous_corners()
        .fill(t.pill)
        .border(1.0, border_color)
        .shadow(12.0, 28.0, t.shadow)
        .motion(MORPH)
        .on_hover_change(|s: &mut AppState, over, _| s.pill_hover = over);

    if let Some(top) = top_row {
        pill = pill.child(top);
    }

    pill.child(
        canvas_live(&s.band)
            .key("overlay-live-band")
            .size(OVERLAY_PILL_W, BAND_H)
            .a11y_hidden(),
    )
    .child(footer)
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
        .radius(23.0)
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
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.stop_walkthrough(finish_id.clone());
                    } else {
                        s.walkthrough_recording = false;
                    }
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
