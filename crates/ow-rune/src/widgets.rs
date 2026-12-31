//! Reusable OpenWhisper Rune UI components (panels, cards, buttons, switches,
//! segmented controls, search bars, badges, modal containers, markdown renderer, and formatters)
//! crafted with Rune's `kit-gallery` & `rune-kit` elevation, focus-ring, and motion patterns.

use crate::icons;
use crate::state::AppState;
use crate::theme::{MOTION_INSTANT, MOTION_POP, MOTION_SNAP, Theme, blend, font, mono};
use chrono::Datelike as _;
use rune::{
    Color, Cursor, Drag, El, Icon, Phase, ScrollSpec, Span, TextEdit, Transition, Tx, col, el,
    icon, rich, row, text, text_input,
};

#[must_use]
pub fn panel(t: &Theme) -> El {
    col()
        .radius(14.0)
        .fill(t.sunken)
        .border(t.hairline(), t.border_subtle())
}

#[must_use]
pub fn card(t: &Theme) -> El {
    col()
        .w_full()
        .padding(16.0)
        .radius(12.0)
        .fill(t.surface)
        .border(t.hairline(), t.border)
}

#[must_use]
pub fn heading(t: &Theme, label: impl Into<String>) -> El {
    text(label.into())
        .font(font(18.0, 700.0).lh(24.0))
        .color(t.text)
}

#[must_use]
pub fn subheading(t: &Theme, label: impl Into<String>) -> El {
    text(label.into())
        .font(font(15.0, 600.0).lh(20.0))
        .color(t.text)
}

#[must_use]
pub fn section_label(t: &Theme, label: impl Into<String>) -> El {
    text(label.into())
        .font(font(13.0, 600.0).lh(17.0))
        .color(t.muted)
}

#[must_use]
pub fn divider(t: &Theme) -> El {
    el().w_full()
        .h(t.hairline())
        .fill(t.border_subtle())
        .a11y_hidden()
}

#[must_use]
pub fn badge(label: impl Into<String>, fg: Color, bg: Color) -> El {
    row()
        .px(8.0)
        .h(22.0)
        .center()
        .radius(11.0)
        .continuous_corners()
        .fill(bg)
        .child(
            text(label.into())
                .font(font(11.0, 600.0).lh(14.0))
                .color(fg),
        )
}

/// Interactive reference chip (`R-042`, `M-014`, `W-007`) that copies the reference on click.
#[must_use]
pub fn ref_chip(s: &AppState, t: &Theme, key_prefix: &str, reference: &str) -> El {
    let copy_key = format!("{key_prefix}-ref-{reference}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let ref_owned = reference.to_string();
    let label = if copied {
        format!("{reference} ✓")
    } else {
        reference.to_string()
    };
    row()
        .key(copy_key.clone())
        .role("button")
        .label(format!("Copy reference {reference}"))
        .help(if copied {
            format!("Copied {reference}")
        } else {
            format!("Copy reference {reference}")
        })
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(8.0)
        .h(22.0)
        .gap(4.0)
        .center()
        .radius(7.0)
        .continuous_corners()
        .fill(if copied { t.green_wash } else { t.field })
        .border(
            t.hairline(),
            if copied { t.green.alpha(0.5) } else { t.border },
        )
        .hover_fill(if copied { t.green_wash } else { t.hover })
        .hover_border(if copied {
            t.green.alpha(0.7)
        } else {
            t.border_strong
        })
        .press_scale(0.95)
        .focus_ring(2.0, 1.5, t.focus_ring_color())
        .motion(MOTION_SNAP)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.copy_text(copy_key.clone(), ref_owned.clone(), tx);
        })
        .child(
            text(label)
                .font(mono(10.8, 600.0).lh(14.0))
                .color(if copied { t.green_text } else { t.muted })
                .a11y_hidden(),
        )
}

/// Reusable inline audio playback bar with Play/Pause, Stop, smooth continuous pointer/drag
/// scrubber, recording-conflict guard, and position / duration readout (mirrors `AudioPlayerBar.tsx`).
#[must_use]
pub fn audio_player_bar(
    s: &AppState,
    t: &Theme,
    key_prefix: &str,
    audio_path: String,
    fallback_duration_ms: i64,
    label: Option<String>,
) -> El {
    let is_this_path = s.playback.path.as_deref() == Some(audio_path.as_str());
    let playing_this = s.playback.playing && is_this_path;
    let recording_blocked = s.is_busy_dictating() || s.meeting_recording || s.walkthrough_recording;
    let pos_ms = if is_this_path {
        s.playback.position_ms
    } else {
        0
    };
    let dur_ms = if is_this_path && s.playback.duration_ms > 0 {
        s.playback.duration_ms
    } else {
        fallback_duration_ms.max(1000) as u64
    };
    let pct = (pos_ms as f32 / dur_ms.max(1) as f32).clamp(0.0, 1.0);
    let play_path = audio_path.clone();
    let scrub_path = audio_path.clone();
    let display_label = label.unwrap_or_else(|| {
        std::path::Path::new(&audio_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Recording audio")
            .to_string()
    });

    // Smooth continuous drag/click scrubber track using Rune's native `on_drag`.
    let fill_frac = pct.max(0.002);
    let rem_frac = (1.0 - pct).max(0.002);
    let track = row()
        .key(format!("{key_prefix}-track"))
        .role("slider")
        .label(format!(
            "Playback position {} of {}",
            fmt_duration_ms(pos_ms as i64),
            fmt_duration_ms(dur_ms as i64)
        ))
        .help(if recording_blocked {
            "Pause active recording before scrubbing playback".to_string()
        } else {
            "Click or drag to seek audio".to_string()
        })
        .focusable(!recording_blocked)
        .cursor(if recording_blocked {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .w_full()
        .h(20.0)
        .center_y()
        .opacity(if recording_blocked { 0.5 } else { 1.0 })
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            if s.is_busy_dictating() || s.meeting_recording || s.walkthrough_recording {
                s.scrubbing = false;
                return;
            }
            let frac = (d.x / d.w.max(1.0)).clamp(0.0, 1.0);
            let target_ms = (dur_ms as f64 * f64::from(frac)).round() as u64;
            s.playback.position_ms = target_ms;
            s.playback.duration_ms = dur_ms;
            if s.playback.path.as_ref() != Some(&scrub_path) {
                s.playback.playing = false;
                s.playback.path = Some(scrub_path.clone());
            }
            s.scrubbing = !matches!(d.phase, Phase::Up);
            if !s.scrubbing
                && let Some(b) = s.backend.clone()
            {
                if playing_this {
                    b.seek_audio(target_ms);
                } else {
                    b.play_audio_at(scrub_path.clone(), target_ms);
                }
            }
            tx.wake_after(std::time::Duration::ZERO);
        })
        .child(
            row()
                .w_full()
                .h(6.0)
                .center_y()
                .radius(3.0)
                .fill(t.border_strong.alpha(0.55))
                .child(
                    el().grow(fill_frac)
                        .h_full()
                        .radius(3.0)
                        .fill(if playing_this {
                            t.accent
                        } else {
                            t.accent_soft
                        }),
                )
                .child(
                    el().size(12.0, 12.0)
                        .radius(6.0)
                        .fill(Color::WHITE)
                        .border(2.0, t.accent)
                        .a11y_hidden(),
                )
                .child(el().grow(rem_frac).h_full()),
        );

    row()
        .key(format!("{key_prefix}-player"))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .continuous_corners()
        .fill(t.surface)
        .border(
            t.hairline(),
            if playing_this {
                t.accent.alpha(0.4)
            } else {
                t.border
            },
        )
        .child(
            icon_button(
                t,
                format!("{key_prefix}-play"),
                if recording_blocked {
                    "Playback unavailable while recording"
                } else if playing_this {
                    "Pause playback"
                } else {
                    "Play audio"
                },
                if playing_this {
                    &icons::PAUSE
                } else {
                    &icons::PLAY
                },
                if recording_blocked {
                    t.faint
                } else if playing_this {
                    t.accent_soft
                } else {
                    t.text
                },
                32.0,
            )
            .opacity(if recording_blocked { 0.5 } else { 1.0 })
            .fill(if playing_this { t.tint } else { t.field })
            .border(
                t.hairline(),
                if playing_this {
                    t.accent.alpha(0.48)
                } else {
                    t.border
                },
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.is_busy_dictating() || s.meeting_recording || s.walkthrough_recording {
                    s.toast(
                        "Finish or pause active recording before playing audio",
                        crate::state::ToastTone::Warning,
                        tx,
                    );
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    if playing_this {
                        b.toggle_pause_audio();
                    } else if is_this_path && pos_ms > 0 && pos_ms + 250 < dur_ms {
                        b.play_audio_at(play_path.clone(), pos_ms);
                    } else {
                        b.play_audio_file(play_path.clone());
                    }
                }
            }),
        )
        .child(
            icon_button(
                t,
                format!("{key_prefix}-stop"),
                "Stop playback",
                &icons::SQUARE,
                t.muted,
                30.0,
            )
            .on_press(|s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.stop_audio_playback();
                } else {
                    s.playback.playing = false;
                    s.playback.position_ms = 0;
                }
            }),
        )
        .child(
            col()
                .key(format!("{key_prefix}-meta"))
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .min_w(0.0)
                                .child(
                                    icon(&icons::VOLUME, 13.0)
                                        .color(if playing_this { t.accent_soft } else { t.muted })
                                        .a11y_hidden(),
                                )
                                .child(
                                    text(display_label)
                                        .font(font(12.0, 560.0).lh(16.0))
                                        .color(t.text)
                                        .truncate(),
                                ),
                        )
                        .child(
                            text(format!(
                                "{} / {}",
                                fmt_duration_ms(pos_ms as i64),
                                fmt_duration_ms(dur_ms as i64)
                            ))
                            .font(mono(11.0, 520.0).lh(15.0))
                            .color(t.muted),
                        ),
                )
                .child(track),
        )
}

#[must_use]
pub fn pill_button(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    mark: Option<&'static Icon>,
    accent: bool,
) -> El {
    let fg = if accent { Color::WHITE } else { t.text };
    let tone = mark.map(|ic| if accent { fg } else { icons::tint(t, ic, fg) });
    let button = button_base(t, key.into(), label.into(), mark.zip(tone), fg);
    if accent {
        button
            .fill(t.accent)
            .hover_brightness(1.08)
            .press_brightness(0.9)
    } else {
        button
            .border(1.0, t.border_strong)
            .hover_fill(t.hover)
            .hover_border(t.off)
            .press_fill(t.pressed_surface())
    }
}

/// The app's one button shape: icon, then its words.
fn button_base(
    t: &Theme,
    key: String,
    label: String,
    mark: Option<(&'static Icon, Color)>,
    fg: Color,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(32.0)
        .px(14.0)
        .gap(7.0)
        .center()
        .radius(8.0)
        .focus_ring(2.0, 1.5, t.focus_ring_color())
        .motion(MOTION_SNAP);
    if let Some((mark, tone)) = mark {
        button = button.child(icon(mark, 15.0).key("icon").color(tone).a11y_hidden());
    }
    button.child(
        text(label)
            .key("label")
            .font(font(13.0, 600.0).lh(17.0))
            .color(fg)
            .a11y_hidden(),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DialogButton {
    Primary,
    Plain,
    /// Costs time or money, such as transcribing again.
    Warning,
    Delete,
    Close,
}

/// The large buttons along the bottom of a pop-up.
pub fn dialog_button(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    kind: DialogButton,
) -> El {
    let label = label.into();
    let (fill, ink) = match kind {
        DialogButton::Primary => (t.accent, Color::WHITE),
        DialogButton::Plain => (Color::TRANSPARENT, t.text),
        DialogButton::Warning => (t.amber.alpha(0.16), t.amber_text),
        DialogButton::Delete => (t.red, Color::WHITE),
        DialogButton::Close => (t.surface, t.accent_soft),
    };
    let button = row()
        .key(key.into())
        .role("button")
        .label(label.clone())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(40.0)
        .min_w(96.0)
        .px(20.0)
        .center()
        .shrink_by(0.0)
        .radius(8.0)
        .fill(fill)
        .press_brightness(0.9)
        .focus_ring(2.0, 1.5, t.focus_ring_color())
        .motion(MOTION_SNAP)
        .child(
            text(label)
                .font(font(14.0, 650.0).lh(19.0))
                .color(ink)
                .a11y_hidden(),
        );
    match kind {
        DialogButton::Plain => button.border(1.0, t.border_strong).hover_fill(t.hover),
        DialogButton::Close => button.hover_fill(t.hover),
        _ => button.hover_brightness(1.08),
    }
}

fn choice_row(t: &Theme, key: String, label: String, on: bool, role: &'static str) -> El {
    let round = role == "radio";
    let mark = el()
        .size(18.0, 18.0)
        .center()
        .shrink_by(0.0)
        .radius(if round { 9.0 } else { 4.0 })
        .fill(if on { t.accent } else { t.sunken })
        .border(1.0, if on { t.accent } else { t.border_strong })
        .children(on.then(|| {
            if round {
                el().size(8.0, 8.0).radius(4.0).fill(Color::WHITE)
            } else {
                icon(&icons::CHECK, 12.0).color(Color::WHITE)
            }
        }));
    row()
        .key(key)
        .role(role)
        .label(label.clone())
        .checked(on)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .min_h(22.0)
        .gap(8.0)
        .center_y()
        .radius(4.0)
        .focus_ring(2.0, 2.0, t.focus_ring_color())
        .child(mark)
        .child(
            text(label)
                .font(font(13.0, 440.0).lh(18.0))
                .color(t.text)
                .wrap()
                .min_w(0.0)
                .a11y_hidden(),
        )
}

/// A tick box and its words.
pub fn check_row(t: &Theme, key: impl Into<String>, label: impl Into<String>, on: bool) -> El {
    choice_row(t, key.into(), label.into(), on, "checkbox")
}

/// One of a few choices, as a round button and its words.
pub fn radio_row(t: &Theme, key: impl Into<String>, label: impl Into<String>, on: bool) -> El {
    choice_row(t, key.into(), label.into(), on, "radio")
}

/// Blue words that act, such as "Change" beside a card's title.
#[must_use]
pub fn link_button(t: &Theme, key: impl Into<String>, label: impl Into<String>) -> El {
    let label = label.into();
    el().key(key.into())
        .role("button")
        .label(label.clone())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .px(4.0)
        .py(2.0)
        .radius(4.0)
        .hover_fill(t.accent.alpha(0.14))
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .child(
            text(label)
                .font(font(12.0, 600.0).lh(16.0))
                .color(t.accent_soft)
                .a11y_hidden(),
        )
}

/// The width of the column of controls beside each mode's stage.
pub const COLUMN_WIDTH: f32 = 320.0;

/// The wide coloured button at the top of a mode's column.
pub fn big_button(t: &Theme, key: impl Into<String>, label: impl Into<String>, fill: Color) -> El {
    let label = label.into();
    row()
        .key(key.into())
        .role("button")
        .label(label.clone())
        .focusable(true)
        .h(52.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .hover_brightness(1.08)
        .press_brightness(0.9)
        .focus_ring(2.0, 1.5, t.focus_ring_color())
        .child(
            text(label)
                .font(font(15.0, 700.0).lh(20.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        )
}

/// A line between two parts of a card. `divider` is the fainter one between panels.
pub fn rule(t: &Theme) -> El {
    el().w_full().h(1.0).fill(t.border).a11y_hidden()
}

/// One choice of a segmented bar. The bar is a bordered row the choices share.
pub fn segment(t: &Theme, key: impl Into<String>, label: &str, on: bool) -> El {
    row()
        .key(key.into())
        .role("radio")
        .label(label)
        .checked(on)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .h(24.0)
        .gap(5.0)
        .center()
        .radius(7.0)
        .fill(if on { t.tint } else { Color::TRANSPARENT })
        .border(1.0, if on { t.accent } else { Color::TRANSPARENT })
        .hover_fill(if on { t.tint } else { t.hover })
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .child(
            text(label)
                .font(font(12.0, 600.0).lh(16.0))
                .color(if on { t.accent_soft } else { t.body })
                .a11y_hidden(),
        )
}

/// A column's small capital section name.
pub fn overline(t: &Theme, label: &str) -> El {
    text(label.to_uppercase())
        .label(label)
        .font(font(11.0, 700.0).lh(14.0))
        .color(t.muted)
}

/// A form row: what it is on the left, its control at the right edge.
pub fn form_row(t: &Theme, name: &str, enabled: bool, control: El) -> El {
    row()
        .w_full()
        .min_h(36.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(
            text(name)
                .font(font(13.0, 420.0).lh(18.0))
                .color(if enabled { t.text } else { t.faint }),
        )
        .child(control)
}

/// A value that opens a list of others: its name, then a chevron.
pub fn field_button(
    t: &Theme,
    key: impl Into<String>,
    name: &str,
    value: impl Into<String>,
    enabled: bool,
) -> El {
    let value = value.into();
    let field = row()
        .key(key.into())
        .role("button")
        .label(format!("{name}: {value}"))
        .w(164.0)
        .h(34.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(10.0)
        .border(1.0, if enabled { t.border } else { t.border_subtle() })
        .child(
            text(value)
                .font(font(12.0, 500.0).lh(16.0))
                .color(if enabled { t.text } else { t.faint })
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(
            icon(&icons::CHEVRON_DOWN, 13.0)
                .color(if enabled { t.muted } else { t.faint })
                .a11y_hidden(),
        );
    if enabled {
        field
            .focusable(true)
            .hover_fill(t.hover)
            .focus_ring(1.5, -1.0, t.focus_ring_color())
    } else {
        field
    }
}

/// The numbered steps an empty stage explains itself with.
pub fn numbered_steps(t: &Theme, steps: &[(&str, &str)]) -> El {
    let badge_fill = blend(t.sunken, t.accent, 0.16);
    steps
        .iter()
        .enumerate()
        .fold(col().w_full().gap(14.0), |list, (at, (title, detail))| {
            list.child(
                row()
                    .w_full()
                    .gap(12.0)
                    .child(
                        el().size(22.0, 22.0)
                            .center()
                            .radius(11.0)
                            .fill(badge_fill)
                            .child(
                                text((at + 1).to_string())
                                    .font(font(12.0, 700.0).lh(16.0))
                                    .color(t.accent_soft),
                            ),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(text(*title).font(font(14.0, 700.0).lh(18.0)).color(t.text))
                            .child(
                                text(*detail)
                                    .font(font(12.0, 420.0).lh(15.0))
                                    .color(t.muted)
                                    .wrap()
                                    .w_full(),
                            ),
                    ),
            )
        })
}

#[must_use]
pub fn danger_button(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    mark: Option<&'static Icon>,
) -> El {
    button_base(
        t,
        key.into(),
        label.into(),
        mark.map(|ic| (ic, t.red_text)),
        t.red_text,
    )
    .border(1.0, t.red.alpha(0.55))
    .hover_fill(t.red_wash)
    .hover_border(t.red.alpha(0.8))
    .focus_ring(2.0, 1.5, t.danger_focus_ring())
}

/// A borderless icon button. Pass `t.muted` as the tone for the icon's own colour.
#[must_use]
pub fn icon_button(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    mark: &'static Icon,
    tone: Color,
    size: f32,
) -> El {
    let label_str = label.into();
    let tone = if tone == t.muted {
        icons::tint(t, mark, tone)
    } else {
        tone
    };
    el().key(key.into())
        .role("button")
        .label(label_str.clone())
        .help(label_str)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .size(size, size)
        .center()
        .radius(8.0)
        .continuous_corners()
        .hover_fill(t.hover)
        .press_fill(t.pressed_surface())
        .press_scale(0.93)
        .focus_ring(2.0, 1.5, t.focus_ring_color())
        .motion(MOTION_SNAP)
        .child(icon(mark, size * 0.5).key("icon").color(tone).a11y_hidden())
}

#[must_use]
pub fn switch(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    on: bool,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    switch_sized(t, key.into(), label.into(), on, [42.0, 24.0], on_toggle)
}

/// The smaller switch beside a one-line option.
#[must_use]
pub fn small_switch(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    on: bool,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    switch_sized(t, key.into(), label.into(), on, [36.0, 20.0], on_toggle)
}

fn switch_sized(
    t: &Theme,
    key: String,
    label: String,
    on: bool,
    [w, h]: [f32; 2],
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    const INSET: f32 = 3.0;
    let knob = h - 2.0 * INSET;
    let knob_key = format!("{key}-knob");
    el().key(key)
        .role("switch")
        .label(label)
        .checked(on)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .size(w, h)
        .radius(h / 2.0)
        .fill(if on { t.accent } else { t.off })
        .hover_brightness(1.08)
        .focus_ring(2.0, 2.0, t.focus_ring_color())
        .motion(MOTION_SNAP)
        .on_press(on_toggle)
        .child(
            el().key(knob_key)
                .size(knob, knob)
                .absolute(if on { w - knob - INSET } else { INSET }, INSET)
                .radius(knob / 2.0)
                .fill(Color::WHITE)
                .motion(MOTION_SNAP)
                .a11y_hidden(),
        )
}

#[must_use]
pub fn search_field(
    t: &Theme,
    key: &'static str,
    hint: &'static str,
    edit: &TextEdit,
    lens: fn(&mut AppState) -> &mut TextEdit,
    on_clear: Option<fn(&mut AppState, &mut Tx)>,
) -> El {
    let clear_key = format!("{key}-clear");
    let mut bar = row()
        .key(format!("{key}-box"))
        .w_full()
        .h(36.0)
        .px(11.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .fill(t.field)
        .border(t.hairline(), t.border)
        .hover_border(t.border_strong)
        .focus_within_ring(2.0, -1.0, t.focus_ring_color())
        .focus_within_ring_except(clear_key.clone())
        .focus_within_flat()
        .motion(MOTION_INSTANT)
        .child(
            icon(&icons::SEARCH, 15.0)
                .key(format!("{key}-icon"))
                .color(t.muted)
                .a11y_hidden(),
        )
        .child(
            text_input(edit, font(13.0, 440.0).lh(20.0))
                .key(key)
                .label(hint)
                .single_line()
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .color(t.text)
                .placeholder(hint, t.faint)
                .on_edit(lens),
        );
    if !edit.text.is_empty()
        && let Some(clear_fn) = on_clear
    {
        bar = bar.child(
            icon_button(t, clear_key, "Clear search", &icons::X, t.muted, 24.0).on_press(clear_fn),
        );
    }
    bar
}

#[must_use]
pub fn single_line_input(
    t: &Theme,
    key: impl Into<String>,
    hint: &'static str,
    edit: &TextEdit,
    lens: fn(&mut AppState) -> &mut TextEdit,
) -> El {
    let key_str = key.into();
    row()
        .key(format!("{key_str}-box"))
        .w_full()
        .h(36.0)
        .px(11.0)
        .center_y()
        .radius(8.0)
        .fill(t.field)
        .border(t.hairline(), t.border)
        .hover_border(t.border_strong)
        .focus_within_ring(2.0, -1.0, t.focus_ring_color())
        .focus_within_flat()
        .motion(MOTION_INSTANT)
        .child(
            text_input(edit, font(13.0, 440.0).lh(20.0))
                .key(key_str)
                .label(hint)
                .single_line()
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .color(t.text)
                .placeholder(hint, t.faint)
                .on_edit(lens),
        )
}

#[must_use]
pub fn single_line_input_submit(
    t: &Theme,
    key: impl Into<String>,
    hint: &'static str,
    edit: &TextEdit,
    lens: fn(&mut AppState) -> &mut TextEdit,
    on_submit: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let key_str = key.into();
    row()
        .key(format!("{key_str}-box"))
        .w_full()
        .h(36.0)
        .px(11.0)
        .center_y()
        .radius(8.0)
        .fill(t.field)
        .border(t.hairline(), t.border)
        .hover_border(t.border_strong)
        .focus_within_ring(2.0, -1.0, t.focus_ring_color())
        .focus_within_flat()
        .motion(MOTION_INSTANT)
        .child(
            text_input(edit, font(13.0, 440.0).lh(20.0))
                .key(key_str)
                .label(hint)
                .single_line()
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .color(t.text)
                .placeholder(hint, t.faint)
                .on_edit(lens)
                .on_submit(on_submit),
        )
}

#[must_use]
pub fn modal_shell(
    t: &Theme,
    key: &'static str,
    title: impl Into<String>,
    size: (f32, f32),
    on_close: fn(&mut AppState, &mut Tx),
    body: El,
) -> El {
    let size = DialogSize::Fixed(size.0, size.1);
    modal_shell_inner(t, key, title, size, Some(on_close), true, body)
}

/// [`modal_shell`] that is only as tall as what it holds. `size` is the width and the most height
/// it may take; past that, whatever scrolls inside it gives way.
#[must_use]
pub fn modal_shell_fit(
    t: &Theme,
    key: &'static str,
    title: impl Into<String>,
    size: (f32, f32),
    on_close: fn(&mut AppState, &mut Tx),
    body: El,
) -> El {
    let size = DialogSize::Fit(size.0, size.1);
    modal_shell_inner(t, key, title, size, Some(on_close), true, body)
}

/// Modal shell with full focus trapping and inert background, without click-outside/Esc dismiss
/// (used for Consent prompts, Confirmations, and Safe Quit guards that must answer explicitly).
#[must_use]
pub fn modal_shell_trapped(
    t: &Theme,
    key: &'static str,
    title: impl Into<String>,
    size: (f32, f32),
    on_close: Option<fn(&mut AppState, &mut Tx)>,
    body: El,
) -> El {
    let size = DialogSize::Fit(size.0, size.1);
    modal_shell_inner(t, key, title, size, on_close, false, body)
}

/// How big a dialog is: always this size, or this wide and up to this tall.
#[derive(Clone, Copy)]
enum DialogSize {
    Fixed(f32, f32),
    Fit(f32, f32),
}

fn modal_shell_inner(
    t: &Theme,
    key: &'static str,
    title: impl Into<String>,
    size: DialogSize,
    on_close: Option<fn(&mut AppState, &mut Tx)>,
    click_outside_dismiss: bool,
    body: El,
) -> El {
    let title_str = title.into();
    let mut header = row()
        .key(format!("{key}-header"))
        .w_full()
        .pt(16.0)
        .px(20.0)
        .shrink_by(0.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(
            text(title_str.clone())
                .key(format!("{key}-title"))
                .font(font(18.0, 700.0).lh(30.0))
                .color(t.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if let Some(close_fn) = on_close {
        header = header.child(
            icon_button(t, format!("{key}-close"), "Close", &icons::X, t.muted, 30.0)
                .help("Close (Esc)")
                .on_press(close_fn),
        );
    }

    let body = body.min_h(0.0).w_full();
    let whole = match size {
        DialogSize::Fixed(..) => col().w_full().h_full().child(header).child(body.grow(1.0)),
        DialogSize::Fit(..) => col()
            .w_full()
            .min_h(0.0)
            .shrink_by(1.0)
            .child(header)
            .child(body.shrink_by(1.0)),
    };
    let dismiss = on_close.filter(|_| click_outside_dismiss);
    dialog_frame(t, key, title_str, size, dismiss, whole)
}

/// A window of its own over the app, without a title row: Escape or a click outside closes it.
#[must_use]
pub fn window_dialog(
    t: &Theme,
    key: &'static str,
    title: impl Into<String>,
    size: (f32, f32),
    on_close: fn(&mut AppState, &mut Tx),
    body: El,
) -> El {
    let size = DialogSize::Fixed(size.0, size.1);
    dialog_frame(t, key, title.into(), size, Some(on_close), body)
}

/// [`window_dialog`] that is only as tall as what it holds, up to the height in `size`.
#[must_use]
pub fn window_dialog_fit(
    t: &Theme,
    key: &'static str,
    title: impl Into<String>,
    size: (f32, f32),
    on_close: fn(&mut AppState, &mut Tx),
    body: El,
) -> El {
    let size = DialogSize::Fit(size.0, size.1);
    let body = body.min_h(0.0).shrink_by(1.0);
    dialog_frame(t, key, title.into(), size, Some(on_close), body)
}

fn dialog_frame(
    t: &Theme,
    key: &'static str,
    title: String,
    size: DialogSize,
    dismiss: Option<fn(&mut AppState, &mut Tx)>,
    body: El,
) -> El {
    let mut dialog = col()
        .key(key)
        .role("dialog")
        .label(title)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(t.bg)
        .border(t.hairline(), t.border_strong)
        .shadow(20.0, 56.0, t.shadow)
        .transition(Transition::scale(0.96).combined(Transition::opacity()))
        .transition_motion(MOTION_POP, MOTION_SNAP)
        .child(body);

    dialog = match size {
        DialogSize::Fixed(w, h) => dialog.size(w, h),
        DialogSize::Fit(w, h) => dialog.w(w).max_h(h),
    };

    if let Some(close_fn) = dismiss {
        dialog = dialog.modal_tx(true, close_fn);
    } else {
        dialog = dialog.modal_trap();
    }

    col()
        .key(format!("{key}-scrim"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(Color::BLACK.alpha(if t.dark { 0.58 } else { 0.32 }))
        .transition(Transition::opacity())
        .transition_motion(MOTION_SNAP, MOTION_INSTANT)
        .child(dialog)
}

/// Solid red, for the button that confirms something that can't be undone.
#[must_use]
pub fn solid_danger_button(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    mark: Option<&'static Icon>,
) -> El {
    button_base(
        t,
        key.into(),
        label.into(),
        mark.map(|ic| (ic, Color::WHITE)),
        Color::WHITE,
    )
    .fill(t.red)
    .hover_brightness(1.08)
    .press_brightness(0.9)
    .focus_ring(2.0, 1.5, t.danger_focus_ring())
}

#[must_use]
pub fn scroll_area(key: impl Into<String>, child: El) -> El {
    col()
        .key(key.into())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(child)
}

/// [`scroll_area`] for a dialog from [`modal_shell_fit`]: as tall as what it holds, and scrolling
/// only once the dialog can't grow any more.
#[must_use]
pub fn scroll_fit(key: impl Into<String>, child: El) -> El {
    // No `grow`: that would size it by the space left over, and a fitted dialog has none.
    col()
        .key(key.into())
        .w_full()
        .shrink_by(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(child)
}

/// A dialog's scrolling part with its buttons kept in view under it.
#[must_use]
pub fn with_footer(t: &Theme, content: El, footer: Option<El>) -> El {
    let Some(footer) = footer else {
        return content;
    };
    col()
        .w_full()
        .child(content)
        .child(divider(t))
        .child(footer.px(20.0).py(12.0).shrink_by(0.0))
}

/// A scrolling list of a fixed width beside other content in a row. A bare `scroll_area` grows,
/// so in a row it would take an equal share of the width whatever `.w(..)` says.
#[must_use]
pub fn side_scroll(key: impl Into<String>, width: f32, child: El) -> El {
    col().w(width).h_full().child(scroll_area(key, child))
}

#[must_use]
pub fn empty_state(t: &Theme, mark: &'static Icon, title: &str, detail: &str) -> El {
    col()
        .w_full()
        .py(44.0)
        .px(24.0)
        .items_center()
        .gap(10.0)
        .child(
            el().size(48.0, 48.0)
                .radius(24.0)
                .center()
                .fill(t.surface)
                .child(
                    icon(mark, 22.0)
                        .color(icons::tint(t, mark, t.muted))
                        .a11y_hidden(),
                ),
        )
        .child(
            text(title.to_string())
                .font(font(14.5, 620.0).lh(20.0))
                .color(t.text),
        )
        .child(
            text(detail.to_string())
                .font(font(12.5, 420.0).lh(19.0))
                .color(t.muted)
                .align(rune::Align::Center)
                .wrap()
                .w_full()
                .max_w(340.0),
        )
}

#[must_use]
pub fn stat_card(t: &Theme, label: &str, value: String, sub: String, accent: Color) -> El {
    card(t)
        .gap(6.0)
        .child(
            el().w(28.0)
                .h(3.0)
                .radius(1.5)
                .fill(accent.alpha(0.9))
                .a11y_hidden(),
        )
        .child(
            text(label.to_string())
                .font(font(12.0, 520.0).lh(16.0))
                .color(t.muted),
        )
        .child(
            text(value)
                .font(font(25.0, 700.0).tracking(-0.4).lh(30.0))
                .color(accent),
        )
        .child(text(sub).font(font(11.5, 420.0).lh(16.0)).color(t.faint))
}

/// Clean reusable Markdown renderer for Meeting Notes, AI Summaries, and Walkthrough write-ups.
///
/// Supports `#`/`##`/`###`/`####` headings, bullet & task lists, numbered lists, inline formatting
/// (`**bold**`, `*italic*`, `` `inline code` ``), fenced code blocks (```` ``` ```` / `~~~`),
/// blockquotes (`>`), horizontal rules (`---`), and wrapped selectable paragraphs. Every block
/// carries a deterministic key derived from `key` so dynamic updates never cause unkeyed shifts.
#[must_use]
pub fn markdown_view(t: &Theme, key: impl Into<String>, md: &str) -> El {
    let root_key = key.into();
    let blocks = parse_markdown_blocks(md);
    let mut stack = col().key(root_key.clone()).w_full().gap(9.0);

    for (idx, block) in blocks.into_iter().enumerate() {
        let bk = format!("{root_key}-b-{idx}");
        let node = match block {
            MdBlock::Heading { level, text: raw } => {
                let (size, weight, lh, color) = match level {
                    1 => (17.5, 680.0, 24.0, t.text),
                    2 => (15.2, 640.0, 21.0, t.text),
                    3 => (13.6, 620.0, 19.0, t.text),
                    _ => (12.8, 600.0, 18.0, t.muted),
                };
                let style =
                    font(size, weight)
                        .lh(lh)
                        .tracking(if level <= 2 { -0.18 } else { 0.0 });
                let heading_el = render_inline_text(t, &raw, style, color);
                if level == 1 {
                    col()
                        .key(bk)
                        .w_full()
                        .pt(if idx == 0 { 0.0 } else { 4.0 })
                        .gap(6.0)
                        .child(heading_el.key("h"))
                        .child(divider(t).key("rule"))
                } else {
                    col()
                        .key(bk)
                        .w_full()
                        .pt(if idx == 0 { 0.0 } else { 4.0 })
                        .child(heading_el.key("h"))
                }
            }
            MdBlock::Rule => el()
                .key(bk)
                .w_full()
                .my(4.0)
                .h(t.hairline())
                .fill(t.border)
                .a11y_hidden(),
            MdBlock::Code { lang, body } => {
                let mut box_el = col()
                    .key(bk)
                    .w_full()
                    .radius(10.0)
                    .continuous_corners()
                    .fill(t.code_bg())
                    .border(t.hairline(), t.border)
                    .clip_rounded(10.0);
                if !lang.is_empty() {
                    box_el = box_el
                        .child(
                            row()
                                .key("code-hdr")
                                .w_full()
                                .px(12.0)
                                .py(5.0)
                                .fill(t.rail.alpha(0.65))
                                .child(text(lang).font(mono(10.5, 600.0).lh(14.0)).color(t.muted)),
                        )
                        .child(divider(t).key("code-rule"));
                }
                box_el.child(
                    text(body)
                        .key("code-body")
                        .w_full()
                        .px(12.0)
                        .py(10.0)
                        .font(mono(12.0, 420.0).lh(18.0))
                        .color(t.body)
                        .wrap()
                        .selectable(true),
                )
            }
            MdBlock::Quote(lines) => {
                let joined = lines.join("\n");
                row()
                    .key(bk)
                    .w_full()
                    .radius(9.0)
                    .continuous_corners()
                    .fill(t.quote_bg())
                    .border(t.hairline(), t.accent.alpha(0.22))
                    .clip_rounded(9.0)
                    .child(
                        el().key("q-bar")
                            .w(3.0)
                            .h_full()
                            .fill(t.accent.alpha(0.85))
                            .a11y_hidden(),
                    )
                    .child(
                        col()
                            .key("q-body")
                            .grow(1.0)
                            .min_w(0.0)
                            .px(12.0)
                            .py(8.0)
                            .child(render_inline_text(
                                t,
                                &joined,
                                font(13.0, 430.0).lh(20.0).italic(),
                                t.muted,
                            )),
                    )
            }
            MdBlock::BulletList(items) => {
                let mut list = col().key(bk.clone()).w_full().gap(5.0);
                for (item_idx, item) in items.into_iter().enumerate() {
                    let marker = match item.checked {
                        Some(done) => el()
                            .key("chk")
                            .mt(3.0)
                            .size(14.0, 14.0)
                            .radius(4.0)
                            .continuous_corners()
                            .center()
                            .fill(if done { t.green_wash } else { t.field })
                            .border(
                                t.hairline(),
                                if done {
                                    t.green.alpha(0.6)
                                } else {
                                    t.border_strong
                                },
                            )
                            .child(
                                icon(&icons::CHECK, 10.0)
                                    .color(t.green_text)
                                    .opacity(if done { 1.0 } else { 0.0 })
                                    .a11y_hidden(),
                            ),
                        None => el()
                            .key("dot")
                            .mt(7.5)
                            .size(5.0, 5.0)
                            .radius(2.5)
                            .fill(t.accent_soft)
                            .a11y_hidden(),
                    };
                    list = list.child(
                        row()
                            .key(format!("{bk}-i-{item_idx}"))
                            .w_full()
                            .gap(9.0)
                            .items_start()
                            .pl(4.0)
                            .child(marker)
                            .child(
                                render_inline_text(
                                    t,
                                    &item.text,
                                    font(13.0, 430.0).lh(20.0),
                                    if item.checked == Some(true) {
                                        t.muted
                                    } else {
                                        t.body
                                    },
                                )
                                .key("txt")
                                .grow(1.0)
                                .min_w(0.0),
                            ),
                    );
                }
                list
            }
            MdBlock::OrderedList(items) => {
                let mut list = col().key(bk.clone()).w_full().gap(5.0);
                for (item_idx, (num, item_text)) in items.into_iter().enumerate() {
                    list = list.child(
                        row()
                            .key(format!("{bk}-o-{item_idx}"))
                            .w_full()
                            .gap(6.0)
                            .items_start()
                            .pl(2.0)
                            .child(
                                text(format!("{num}."))
                                    .key("num")
                                    .min_w(22.0)
                                    .font(mono(12.0, 600.0).lh(20.0))
                                    .color(t.accent_soft),
                            )
                            .child(
                                render_inline_text(
                                    t,
                                    &item_text,
                                    font(13.0, 430.0).lh(20.0),
                                    t.body,
                                )
                                .key("txt")
                                .grow(1.0)
                                .min_w(0.0),
                            ),
                    );
                }
                list
            }
            MdBlock::Paragraph(body) => {
                render_inline_text(t, &body, font(13.0, 430.0).lh(20.0), t.body).key(bk)
            }
        };
        stack = stack.child(node);
    }

    stack
}

#[derive(Debug, PartialEq, Eq)]
struct MdListItem {
    checked: Option<bool>,
    text: String,
}

#[derive(Debug, PartialEq, Eq)]
enum MdBlock {
    Heading { level: u8, text: String },
    Rule,
    Code { lang: String, body: String },
    Quote(Vec<String>),
    BulletList(Vec<MdListItem>),
    OrderedList(Vec<(String, String)>),
    Paragraph(String),
}

fn parse_heading(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if rest.starts_with(' ') || rest.starts_with('\t') {
            return Some((hashes as u8, rest.trim()));
        }
    }
    None
}

fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < 3 {
        return false;
    }
    let first = trimmed.as_bytes()[0];
    if !matches!(first, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for &b in trimmed.as_bytes() {
        if b == first {
            count += 1;
        } else if b != b' ' && b != b'\t' {
            return false;
        }
    }
    count >= 3
}

fn parse_fence_start(line: &str) -> Option<(u8, usize, &str)> {
    let trimmed = line.trim_start();
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == first).count();
    if len >= 3 {
        Some((first, len, trimmed[len..].trim()))
    } else {
        None
    }
}

fn is_fence_end(line: &str, ch: u8, min_len: usize) -> bool {
    let trimmed = line.trim();
    let len = trimmed.bytes().take_while(|&b| b == ch).count();
    len >= min_len && trimmed[len..].trim().is_empty()
}

fn parse_bullet_item(line: &str) -> Option<MdListItem> {
    let trimmed = line.trim_start();
    let rest = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))?;
    if let Some(task) = rest.strip_prefix("[ ] ") {
        Some(MdListItem {
            checked: Some(false),
            text: task.trim().to_string(),
        })
    } else if let Some(task) = rest
        .strip_prefix("[x] ")
        .or_else(|| rest.strip_prefix("[X] "))
    {
        Some(MdListItem {
            checked: Some(true),
            text: task.trim().to_string(),
        })
    } else {
        Some(MdListItem {
            checked: None,
            text: rest.trim().to_string(),
        })
    }
}

fn parse_ordered_item(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim_start();
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 6 {
        return None;
    }
    let after = &trimmed[digits..];
    let rest = after
        .strip_prefix(". ")
        .or_else(|| after.strip_prefix(") "))?;
    Some((trimmed[..digits].to_string(), rest.trim().to_string()))
}

fn parse_markdown_blocks(md: &str) -> Vec<MdBlock> {
    let lines: Vec<&str> = md.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        if let Some((fence_ch, fence_len, lang)) = parse_fence_start(line) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() && !is_fence_end(lines[i], fence_ch, fence_len) {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(MdBlock::Code {
                lang: lang.to_string(),
                body: code_lines.join("\n"),
            });
            continue;
        }
        if let Some((level, heading_text)) = parse_heading(line) {
            blocks.push(MdBlock::Heading {
                level,
                text: heading_text.to_string(),
            });
            i += 1;
            continue;
        }
        if is_horizontal_rule(line) {
            blocks.push(MdBlock::Rule);
            i += 1;
            continue;
        }
        if line.trim_start().starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let tline = lines[i].trim_start();
                if let Some(rest) = tline.strip_prefix('>') {
                    quote_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::Quote(quote_lines));
            continue;
        }
        if parse_bullet_item(line).is_some() {
            let mut items = Vec::new();
            while i < lines.len() {
                if let Some(item) = parse_bullet_item(lines[i]) {
                    items.push(item);
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::BulletList(items));
            continue;
        }
        if parse_ordered_item(line).is_some() {
            let mut items = Vec::new();
            while i < lines.len() {
                if let Some(item) = parse_ordered_item(lines[i]) {
                    items.push(item);
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::OrderedList(items));
            continue;
        }

        let mut para = Vec::new();
        while i < lines.len() {
            let cur = lines[i];
            if cur.trim().is_empty()
                || parse_fence_start(cur).is_some()
                || parse_heading(cur).is_some()
                || is_horizontal_rule(cur)
                || cur.trim_start().starts_with('>')
                || parse_bullet_item(cur).is_some()
                || parse_ordered_item(cur).is_some()
            {
                break;
            }
            para.push(cur.trim());
            i += 1;
        }
        if !para.is_empty() {
            blocks.push(MdBlock::Paragraph(para.join(" ")));
        }
    }

    blocks
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InlineKind {
    Code,
    Bold,
    Italic,
}

fn parse_inline_spans(input: &str) -> (String, Vec<(usize, usize, InlineKind)>) {
    let mut out = String::with_capacity(input.len());
    let mut spans = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let rest = &input[i..];

        // Inline code: `...`
        if bytes[i] == b'`'
            && let Some(end_rel) = rest[1..].find('`')
            && end_rel > 0
        {
            let content = &rest[1..1 + end_rel];
            let start = out.len();
            out.push_str(content);
            let end = out.len();
            spans.push((start, end, InlineKind::Code));
            i += end_rel + 2;
            continue;
        }

        // Bold: **...** or __...__
        if (rest.starts_with("**") || rest.starts_with("__")) && rest.len() > 4 {
            let delim = &rest[..2];
            if let Some(end_rel) = rest[2..].find(delim)
                && end_rel > 0
            {
                let content = &rest[2..2 + end_rel];
                let start = out.len();
                out.push_str(content);
                let end = out.len();
                spans.push((start, end, InlineKind::Bold));
                i += end_rel + 4;
                continue;
            }
        }

        // Italic: *...* or _..._ (avoid breaking snake_case mid-word underscores)
        let prev_alnum = i > 0 && bytes[i - 1].is_ascii_alphanumeric();
        if (bytes[i] == b'*' || (bytes[i] == b'_' && !prev_alnum)) && rest.len() > 2 {
            let delim = bytes[i] as char;
            if let Some(end_rel) = rest[1..].find(delim)
                && end_rel > 0
                && !rest[1..1 + end_rel].starts_with(' ')
                && !rest[1..1 + end_rel].ends_with(' ')
            {
                let content = &rest[1..1 + end_rel];
                let start = out.len();
                out.push_str(content);
                let end = out.len();
                spans.push((start, end, InlineKind::Italic));
                i += end_rel + 2;
                continue;
            }
        }

        let ch = rest.chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, spans)
}

fn render_inline_text(t: &Theme, raw: &str, style: rune::TextStyle, color: Color) -> El {
    let (plain, raw_spans) = parse_inline_spans(raw);
    if raw_spans.is_empty() {
        return text(plain)
            .w_full()
            .font(style)
            .color(color)
            .wrap()
            .selectable(true);
    }

    let code_size = (style.size - 0.8).max(10.5);
    let spans: Vec<Span> = raw_spans
        .into_iter()
        .map(|(start, end, kind)| match kind {
            InlineKind::Code => {
                let mut sp = Span::new(start, end)
                    .mono()
                    .size(code_size)
                    .color(t.accent_soft);
                sp.bg = Some(t.code_bg());
                sp.bg_pad = 3.0;
                sp
            }
            InlineKind::Bold => Span::new(start, end).bold().color(t.text),
            InlineKind::Italic => Span::new(start, end).italic(),
        })
        .collect();

    rich(plain, spans)
        .w_full()
        .font(style)
        .color(color)
        .selectable(true)
}

#[must_use]
pub fn fmt_clock(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    if mins >= 60 {
        format!("{}:{:02}:{:02}", mins / 60, mins % 60, rem)
    } else {
        format!("{mins}:{rem:02}")
    }
}

#[must_use]
pub fn fmt_duration_ms(ms: i64) -> String {
    let secs = (ms.max(0) / 1000) as u64;
    if secs < 60 {
        format!("{secs}s")
    } else {
        fmt_clock(secs)
    }
}

#[must_use]
pub fn fmt_thousands(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    if neg {
        format!("-{formatted}")
    } else {
        formatted
    }
}

#[must_use]
pub fn local_day(iso: &str) -> Option<chrono::NaiveDate> {
    if let Ok(stamp) = chrono::DateTime::parse_from_rfc3339(iso) {
        return Some(stamp.with_timezone(&chrono::Local).date_naive());
    }
    chrono::NaiveDate::parse_from_str(iso.get(..10)?, "%Y-%m-%d").ok()
}

/// "Today", "Yesterday", or the date.
#[must_use]
pub fn day_words(iso: &str) -> String {
    let today = chrono::Local::now().date_naive();
    match local_day(iso) {
        Some(day) if day == today => "Today".to_owned(),
        Some(day) if Some(day) == today.pred_opt() => "Yesterday".to_owned(),
        Some(day) if day.year() == today.year() => day.format("%b %-d").to_string(),
        Some(day) => day.format("%b %-d, %Y").to_string(),
        None => String::new(),
    }
}

/// `Yesterday · 9:42 AM`, or the date in place of the day.
#[must_use]
pub fn short_timestamp(iso: &str) -> String {
    if let Ok(stamp) = chrono::DateTime::parse_from_rfc3339(iso) {
        return stamp
            .with_timezone(&chrono::Local)
            .format(&format!("{} · %-I:%M %p", day_words(iso)))
            .to_string();
    }
    if local_day(iso).is_some() {
        if let Some(time) = iso.get(11..16) {
            return format!("{} · {time}", day_words(iso));
        }
        return day_words(iso);
    }
    iso.chars().take(16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::theme;

    #[test]
    fn markdown_parser_handles_headings_lists_quotes_code_and_paragraphs() {
        let sample = "\
# Meeting Summary
## Decisions
- Ship **Rune GPU** UI
- [x] Verify `cargo clippy`
- [ ] Run *benchmarks*

1. Open Settings
2. Pick `Parakeet V3`

> Keep the main thread non-blocking at all times.
> Dispatch disk and network work to background workers.

```rust
let ok = true;
```

---

Final paragraph with `inline_code`, **bold**, and *italic* plus snake_case_name.";

        let blocks = parse_markdown_blocks(sample);
        assert_eq!(blocks.len(), 8);
        assert_eq!(
            blocks[0],
            MdBlock::Heading {
                level: 1,
                text: "Meeting Summary".into()
            }
        );
        assert_eq!(
            blocks[1],
            MdBlock::Heading {
                level: 2,
                text: "Decisions".into()
            }
        );
        assert!(
            matches!(blocks[2], MdBlock::BulletList(ref items) if items.len() == 3 && items[1].checked == Some(true) && items[2].checked == Some(false))
        );
        assert!(
            matches!(blocks[3], MdBlock::OrderedList(ref items) if items.len() == 2 && items[0].0 == "1")
        );
        assert!(matches!(blocks[4], MdBlock::Quote(ref lines) if lines.len() == 2));
        assert_eq!(
            blocks[5],
            MdBlock::Code {
                lang: "rust".into(),
                body: "let ok = true;".into()
            }
        );
        assert_eq!(blocks[6], MdBlock::Rule);
        assert!(matches!(blocks[7], MdBlock::Paragraph(_)));

        let (plain, spans) =
            parse_inline_spans("Run `cargo test` with **bold** and *italic* and snake_case_id");
        assert_eq!(
            plain,
            "Run cargo test with bold and italic and snake_case_id"
        );
        assert_eq!(spans.len(), 3);
        assert_eq!(&plain[spans[0].0..spans[0].1], "cargo test");
        assert_eq!(spans[0].2, InlineKind::Code);
        assert_eq!(&plain[spans[1].0..spans[1].1], "bold");
        assert_eq!(spans[1].2, InlineKind::Bold);
        assert_eq!(&plain[spans[2].0..spans[2].1], "italic");
        assert_eq!(spans[2].2, InlineKind::Italic);

        for dark in [true, false] {
            let t = theme(dark);
            let _ = markdown_view(&t, "md-sample", sample);
            let _ = markdown_view(&t, "md-unclosed", "Unclosed **bold and `code — 日本語");
        }
    }
}
