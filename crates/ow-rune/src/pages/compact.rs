//! Compact Mode view (`CompactRecordView.tsx` parity): focused Record / Stop / Cancel strip
//! with hotkey hints, live 36-bar GPU mic meter, and one-click return to full Studio mode.

use crate::app_models::WindowMode;
use crate::icons;
use crate::looks::meter;
use crate::state::{AppState, OverlayPhase};
use crate::theme::{Theme, font};
use crate::widgets::{badge, fmt_clock, icon_button};
use ow_core::DictationState;
use rune::{Color, El, Shape, Tx, canvas_with_live, col, icon, row, text};
use std::sync::Arc;

#[must_use]
pub fn view(s: &AppState, t: &Theme) -> El {
    let recording = s.overlay_phase == OverlayPhase::Recording
        || s.dictation_state == DictationState::Recording;
    let processing = matches!(
        s.overlay_phase,
        OverlayPhase::Transcribing | OverlayPhase::Cleaning
    );

    let status_text = if recording {
        format!("Recording · {}", fmt_clock(s.recording_secs))
    } else if s.overlay_phase == OverlayPhase::Transcribing {
        "Transcribing…".into()
    } else if s.overlay_phase == OverlayPhase::Cleaning {
        "Cleaning up…".into()
    } else {
        "Ready to record".into()
    };

    let voice_ref = Arc::clone(&s.meter_voice);
    let meter_palette = [t.accent_soft, t.green, t.amber, t.border];
    let meter_el = canvas_with_live(&s.meter_rev, move |_, _, _| {
        let v = voice_ref
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone());
        meter(Shape::new(), &v, 360.0, 22.0, meter_palette).view_box(360.0, 22.0)
    })
    .key("compact-meter")
    .w_full()
    .h(22.0)
    .a11y_hidden();

    let hotkey = if s.settings.global_hotkeys_enabled && !s.settings.record_toggle_hotkey.is_empty()
    {
        s.settings.record_toggle_hotkey.clone()
    } else {
        String::new()
    };

    let record_btn = row()
        .key("compact-record-btn")
        .role("button")
        .label("Record")
        .focusable(true)
        .grow(1.0)
        .h(46.0)
        .gap(7.0)
        .center()
        .radius(11.0)
        .fill(if recording || processing {
            t.green_wash
        } else {
            t.green
        })
        .hover_brightness(1.08)
        .press_scale(0.98)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if !recording && !processing {
                s.dispatch_toggle_dictation(tx);
            }
        })
        .child(icon(&icons::MIC, 16.0).color(if recording || processing {
            t.green_text
        } else {
            Color::WHITE
        }))
        .child(
            text(if recording { "Listening" } else { "Record" })
                .font(font(13.5, 650.0))
                .color(if recording || processing {
                    t.green_text
                } else {
                    Color::WHITE
                }),
        );

    let stop_btn = row()
        .key("compact-stop-btn")
        .role("button")
        .label("Stop")
        .focusable(true)
        .grow(1.0)
        .h(46.0)
        .gap(7.0)
        .center()
        .radius(11.0)
        .fill(if recording { t.red } else { t.field })
        .border(1.0, if recording { t.red } else { t.border })
        .hover_brightness(1.08)
        .press_scale(0.98)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if recording {
                s.dispatch_toggle_dictation(tx);
            }
        })
        .child(icon(&icons::SQUARE, 13.0).color(if recording { Color::WHITE } else { t.faint }))
        .child(text("Stop").font(font(13.5, 650.0)).color(if recording {
            Color::WHITE
        } else {
            t.faint
        }));

    let cancel_btn = row()
        .key("compact-cancel-btn")
        .role("button")
        .label("Cancel")
        .focusable(true)
        .grow(1.0)
        .h(46.0)
        .gap(7.0)
        .center()
        .radius(11.0)
        .fill(if recording { t.amber_wash } else { t.field })
        .border(
            1.0,
            if recording {
                t.amber.alpha(0.6)
            } else {
                t.border
            },
        )
        .hover_brightness(1.08)
        .press_scale(0.98)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if recording {
                s.dispatch_cancel_dictation(tx);
            }
        })
        .child(icon(&icons::X, 14.0).color(if recording { t.amber_text } else { t.faint }))
        .child(text("Cancel").font(font(13.5, 650.0)).color(if recording {
            t.amber_text
        } else {
            t.faint
        }));

    col()
        .key("compact-view-root")
        .w_full()
        .h_full()
        .center()
        .padding(18.0)
        .fill(t.bg)
        .child(
            col()
                .w_full()
                .max_w(460.0)
                .padding(18.0)
                .gap(14.0)
                .radius(16.0)
                .continuous_corners()
                .fill(t.surface)
                .border(1.0, t.border_strong)
                .shadow(12.0, 30.0, t.shadow)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(icon(&icons::AUDIO_LINES, 16.0).color(t.accent_soft))
                                .child(text(status_text).font(font(14.0, 650.0)).color(t.text)),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(if hotkey.is_empty() {
                                    rune::el()
                                } else {
                                    badge(hotkey, t.muted, t.field)
                                })
                                .child(
                                    icon_button(
                                        t,
                                        "compact-expand",
                                        "Return to Full Studio",
                                        &icons::MAXIMIZE,
                                        t.accent_soft,
                                        28.0,
                                    )
                                    .on_press(
                                        |s: &mut AppState| {
                                            s.window_mode = WindowMode::Normal;
                                        },
                                    ),
                                ),
                        ),
                )
                .child(
                    rune::el()
                        .w_full()
                        .px(10.0)
                        .py(6.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(meter_el),
                )
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .child(record_btn)
                        .child(stop_btn)
                        .child(cancel_btn),
                ),
        )
}
