//! Native floating transparent always-on-top Recording Overlay window rendered by Rune.
//!
//! Displays all 11 GPU-accelerated voice looks, live streaming transcript preview, breathing
//! recording indicator, elapsed timer, and hover Stop / Cancel controls.

use crate::icons;
use crate::looks::BAND_H;
use crate::state::{AppState, OVERLAY_PILL_W, OverlayPhase};
use crate::theme::{MORPH, Theme, font, theme};
use crate::widgets::fmt_clock;
use rune::{
    Cx, Cycle, El, SharedWindowSpec, Transition, Tx, WindowOptions, canvas_live, col, el, icon,
    row, text,
};

const OVERLAY_SIZE: (f32, f32) = (396.0, 210.0);

const BREATHE: Cycle = Cycle {
    period: 1.6,
    phase: 0.0,
    stops: &[(0.0, 0.15), (0.5, 1.0), (1.0, 0.15)],
    still: 0.6,
    fps: Cycle::DISPLAY_RATE,
};

pub fn open_overlay(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() || s.overlay_window.is_some() || s.settings.overlay_look == "hidden" {
        return;
    }
    let mut options = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .min_size((0.0, 0.0))
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| w.tool_window(true));

    let displays = rune::displays();
    if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
        let (w, h) = (
            (f64::from(OVERLAY_SIZE.0) * d.scale) as i32,
            (f64::from(OVERLAY_SIZE.1) * d.scale) as i32,
        );
        options = options.position((
            d.position.0 + (d.size.0 as i32 - w) / 2,
            d.position.1 + d.size.1 as i32 - h - (56.0 * d.scale) as i32,
        ));
    }

    let handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "overlay",
            "OpenWhisper overlay",
            OVERLAY_SIZE,
            overlay_window_view,
        )
        .options(options)
        .poll(crate::poll)
        .open_inactive(),
    );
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
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    let t = theme(dark);
    col()
        .key("overlay-window-root")
        .w_full()
        .h_full()
        .items_center()
        .justify_end()
        .pb(16.0)
        .child(overlay_pill(s, &t))
}

/// Reusable floating pill rendered in the native overlay window (and in headless preview scenes).
#[must_use]
pub fn overlay_pill(s: &AppState, t: &Theme) -> El {
    if s.overlay_phase == OverlayPhase::Idle && !s.walkthrough_recording {
        return el().key("overlay-empty");
    }

    if s.overlay_phase == OverlayPhase::Idle && s.walkthrough_recording {
        let wt_id = s
            .active_walkthrough
            .as_ref()
            .map(|w| w.id.clone())
            .unwrap_or_default();
        let paused = s.walkthrough_paused;
        let snap_id = wt_id.clone();
        let pause_id = wt_id.clone();
        let finish_id = wt_id;
        return row()
            .key("overlay-walkthrough-pill")
            .px(14.0)
            .h(46.0)
            .gap(10.0)
            .center_y()
            .radius(23.0)
            .fill(t.pill)
            .border(1.0, t.pill_border)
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
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.snap_walkthrough(snap_id.clone());
                        }
                    })
                    .child(icon(&icons::CAMERA, 12.0).color(rune::Color::WHITE))
                    .child(
                        text("Snap")
                            .font(font(11.5, 650.0))
                            .color(rune::Color::WHITE),
                    ),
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
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.pause_walkthrough(pause_id.clone(), !paused);
                        } else {
                            s.walkthrough_paused = !paused;
                        }
                    })
                    .child(
                        icon(if paused { &icons::PLAY } else { &icons::PAUSE }, 12.0).color(t.text),
                    ),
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
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.stop_walkthrough(finish_id.clone());
                        } else {
                            s.walkthrough_recording = false;
                        }
                    })
                    .child(icon(&icons::CHECK, 12.0).color(t.green_text)),
            );
    }

    let mut stack = col()
        .key("overlay-stack")
        .items_center()
        .gap(8.0)
        .transition(Transition::offset(0.0, 14.0));

    // Live streaming preview bubble above the pill
    if s.settings.streaming_enabled
        && !s.live_preview_text.trim().is_empty()
        && matches!(
            s.overlay_phase,
            OverlayPhase::Recording | OverlayPhase::Transcribing | OverlayPhase::Cleaning
        )
    {
        stack = stack.child(
            el().key("overlay-preview")
                .w(348.0)
                .px(14.0)
                .py(10.0)
                .radius(13.0)
                .continuous_corners()
                .fill(t.pill)
                .border(1.0, t.pill_border)
                .shadow(10.0, 26.0, t.shadow)
                .child(
                    text(s.live_preview_text.clone())
                        .font(
                            font(
                                f32::from(s.settings.preview_font_size_pt.clamp(11, 20)),
                                450.0,
                            )
                            .lh(19.0),
                        )
                        .color(t.text)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    let status_dot = match s.overlay_phase {
        OverlayPhase::Recording => el().size(9.0, 9.0).radius(5.0).fill(t.red).cycle(BREATHE),
        OverlayPhase::Transcribing => el().size(8.0, 8.0).radius(4.0).fill(t.accent),
        OverlayPhase::Cleaning => el().size(8.0, 8.0).radius(4.0).fill(t.purple),
        OverlayPhase::Done => el().size(8.0, 8.0).radius(4.0).fill(t.green),
        OverlayPhase::Canceled | OverlayPhase::Error => el().size(8.0, 8.0).radius(4.0).fill(t.red),
        OverlayPhase::Idle => el(),
    };

    let status_text = match s.overlay_phase {
        OverlayPhase::Recording => format!("Recording  {}", fmt_clock(s.recording_secs)),
        OverlayPhase::Transcribing => "Transcribing…".into(),
        OverlayPhase::Cleaning => "Cleaning up…".into(),
        OverlayPhase::Done => "Done".into(),
        OverlayPhase::Canceled => "Canceled".into(),
        OverlayPhase::Error => "Error".into(),
        OverlayPhase::Idle => String::new(),
    };

    let mut footer = row().h(28.0).w_full().px(14.0).center_y().justify_between();
    footer = footer.child(
        row()
            .gap(7.0)
            .center_y()
            .child(status_dot)
            .child(text(status_text).font(font(12.0, 620.0)).color(t.text)),
    );

    if s.is_busy_dictating() {
        footer = footer.child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    el().key("overlay-stop")
                        .role("button")
                        .label("Stop recording")
                        .focusable(true)
                        .size(22.0, 22.0)
                        .radius(11.0)
                        .center()
                        .fill(t.red.alpha(0.22))
                        .hover_fill(t.red.alpha(0.4))
                        .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_toggle_dictation(tx))
                        .child(icon(&icons::SQUARE, 10.0).color(t.red_text)),
                )
                .child(
                    el().key("overlay-cancel")
                        .role("button")
                        .label("Cancel recording")
                        .focusable(true)
                        .size(22.0, 22.0)
                        .radius(11.0)
                        .center()
                        .fill(t.hover)
                        .hover_fill(t.border_strong)
                        .on_press(|s: &mut AppState, tx: &mut Tx| s.dispatch_cancel_dictation(tx))
                        .child(icon(&icons::X, 11.0).color(t.muted)),
                ),
        );
    }

    let pill = col()
        .key("overlay-pill")
        .w(OVERLAY_PILL_W)
        .radius(18.0)
        .continuous_corners()
        .fill(t.pill)
        .border(1.0, t.pill_border)
        .shadow(12.0, 28.0, t.shadow)
        .motion(MORPH)
        .on_hover_change(|s: &mut AppState, over, _| s.pill_hover = over)
        .child(
            canvas_live(&s.band)
                .key("overlay-live-band")
                .size(OVERLAY_PILL_W, BAND_H)
                .a11y_hidden(),
        )
        .child(if s.settings.overlay_show_labels {
            footer.mb(4.0)
        } else {
            el().h(4.0)
        });

    stack.child(pill)
}
