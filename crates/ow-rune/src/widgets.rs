//! Reusable OpenWhisper Rune UI components (panels, cards, buttons, switches,
//! segmented controls, search bars, badges, modal containers, and formatters).

use crate::icons;
use crate::state::AppState;
use crate::theme::{Theme, font};
use rune::tok::motion;
use rune::{
    Color, El, Icon, ScrollSpec, TextEdit, Transition, Tx, col, el, icon, row, text, text_input,
};

#[must_use]
pub fn panel(t: &Theme) -> El {
    col()
        .radius(16.0)
        .continuous_corners()
        .fill(t.sunken)
        .border(1.0, t.border)
}

#[must_use]
pub fn card(t: &Theme) -> El {
    col()
        .w_full()
        .padding(16.0)
        .radius(14.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border)
}

#[must_use]
pub fn heading(t: &Theme, label: impl Into<String>) -> El {
    text(label.into()).font(font(20.0, 650.0)).color(t.text)
}

#[must_use]
pub fn subheading(t: &Theme, label: impl Into<String>) -> El {
    text(label.into()).font(font(15.0, 600.0)).color(t.text)
}

#[must_use]
pub fn section_label(t: &Theme, label: impl Into<String>) -> El {
    text(label.into()).font(font(12.5, 600.0)).color(t.muted)
}

#[must_use]
pub fn divider(t: &Theme) -> El {
    el().w_full().h(1.0).fill(t.border)
}

#[must_use]
pub fn badge(label: impl Into<String>, fg: Color, bg: Color) -> El {
    row()
        .px(8.0)
        .h(22.0)
        .center()
        .radius(11.0)
        .fill(bg)
        .child(text(label.into()).font(font(11.0, 600.0)).color(fg))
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
        .focusable(true)
        .px(7.0)
        .h(21.0)
        .gap(4.0)
        .center()
        .radius(7.0)
        .fill(if copied { t.green_wash } else { t.field })
        .border(
            1.0,
            if copied {
                t.green.alpha(0.45)
            } else {
                t.border
            },
        )
        .hover_fill(t.hover)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.copy_text(copy_key.clone(), ref_owned.clone(), tx);
        })
        .child(text(label).font(font(10.8, 620.0)).color(if copied {
            t.green_text
        } else {
            t.muted
        }))
}

/// Reusable inline audio playback bar with Play/Pause, Stop, interactive click-to-seek
/// scrubber segments, and position / duration readout (mirrors `AudioPlayerBar.tsx`).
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
    let display_label = label.unwrap_or_else(|| {
        std::path::Path::new(&audio_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Recording audio")
            .to_string()
    });

    // 20-segment clickable seek track for instant scrubbing without native range slider quirks.
    let mut track = row().w_full().h(16.0).gap(2.0).center_y();
    let segments = 20u64;
    for i in 0..segments {
        let frac = (i as f32 + 0.5) / segments as f32;
        let filled = frac <= pct;
        let target_ms = (dur_ms * i) / segments;
        let seek_path = audio_path.clone();
        track = track.child(
            el().key(format!("{key_prefix}-seg-{i}"))
                .role("button")
                .label(format!("Seek to {}", fmt_duration_ms(target_ms as i64)))
                .focusable(true)
                .grow(1.0)
                .h(if filled { 7.0 } else { 5.0 })
                .radius(3.0)
                .fill(if filled { t.accent } else { t.border_strong })
                .hover_fill(t.accent_soft)
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        if s.playback.path.as_deref() == Some(seek_path.as_str()) {
                            b.seek_audio(target_ms);
                        } else {
                            b.play_audio_at(seek_path.clone(), target_ms);
                        }
                    }
                }),
        );
    }

    row()
        .key(format!("{key_prefix}-player"))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            icon_button(
                t,
                format!("{key_prefix}-play"),
                if playing_this { "Pause" } else { "Play" },
                if playing_this {
                    &icons::PAUSE
                } else {
                    &icons::PLAY
                },
                if playing_this { t.accent_soft } else { t.text },
                32.0,
            )
            .fill(if playing_this { t.tint } else { t.field })
            .border(1.0, t.border)
            .on_press(move |s: &mut AppState| {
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
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(icon(&icons::VOLUME, 13.0).color(t.muted))
                                .child(
                                    text(display_label)
                                        .font(font(12.0, 540.0))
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
                            .font(font(11.5, 520.0))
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
    let label_str = label.into();
    let fg = if accent { Color::WHITE } else { t.text };
    let mut b = row()
        .key(key.into())
        .role("button")
        .label(label_str.clone())
        .focusable(true)
        .h(34.0)
        .px(12.0)
        .gap(7.0)
        .center()
        .radius(9.0)
        .fill(if accent { t.accent } else { t.surface })
        .press_scale(0.97);
    if !accent {
        b = b.border(1.0, t.border).hover_fill(t.hover);
    } else {
        b = b.hover_brightness(1.08);
    }
    if let Some(ic) = mark {
        b = b.child(icon(ic, 14.0).color(fg));
    }
    b.child(text(label_str).font(font(12.5, 550.0)).color(fg))
}

#[must_use]
pub fn danger_button(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    mark: Option<&'static Icon>,
) -> El {
    let label_str = label.into();
    let mut b = row()
        .key(key.into())
        .role("button")
        .label(label_str.clone())
        .focusable(true)
        .h(34.0)
        .px(12.0)
        .gap(7.0)
        .center()
        .radius(9.0)
        .fill(t.red_wash)
        .border(1.0, t.red.alpha(0.45))
        .hover_brightness(1.1)
        .press_scale(0.97);
    if let Some(ic) = mark {
        b = b.child(icon(ic, 14.0).color(t.red_text));
    }
    b.child(text(label_str).font(font(12.5, 550.0)).color(t.red_text))
}

#[must_use]
pub fn icon_button(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    mark: &'static Icon,
    tone: Color,
    size: f32,
) -> El {
    el().key(key.into())
        .role("button")
        .label(label.into())
        .focusable(true)
        .size(size, size)
        .center()
        .radius(8.0)
        .hover_fill(t.hover)
        .press_scale(0.92)
        .child(icon(mark, size * 0.5).color(tone))
}

#[must_use]
pub fn switch(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    on: bool,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let key_str = key.into();
    el().key(key_str.clone())
        .role("switch")
        .label(label.into())
        .checked(on)
        .focusable(true)
        .size(44.0, 25.0)
        .radius(13.0)
        .fill(if on { t.accent } else { t.off })
        .motion(motion::SNAPPY)
        .on_press(on_toggle)
        .child(
            el().key(format!("{key_str}-knob"))
                .size(19.0, 19.0)
                .absolute(if on { 22.0 } else { 3.0 }, 3.0)
                .radius(10.0)
                .fill(Color::WHITE)
                .shadow(1.0, 3.0, Color::BLACK.alpha(0.28))
                .motion(motion::SNAPPY),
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
    let mut bar = row()
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(10.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(icon(&icons::SEARCH, 15.0).color(t.muted))
        .child(
            text_input(edit, font(13.0, 430.0).lh(20.0))
                .key(key)
                .label(hint)
                .single_line()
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
            icon_button(
                t,
                format!("{key}-clear"),
                "Clear search",
                &icons::X,
                t.muted,
                24.0,
            )
            .on_press(clear_fn),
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
    row()
        .w_full()
        .h(36.0)
        .px(10.0)
        .center_y()
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            text_input(edit, font(13.0, 430.0).lh(20.0))
                .key(key.into())
                .label(hint)
                .single_line()
                .grow(1.0)
                .min_w(0.0)
                .color(t.text)
                .placeholder(hint, t.faint)
                .on_edit(lens),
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
    let title_str = title.into();
    let dialog = col()
        .key(key)
        .role("dialog")
        .label(title_str.clone())
        .size(size.0, size.1)
        .radius(16.0)
        .continuous_corners()
        .clip_rounded(16.0)
        .fill(t.sunken)
        .border(1.0, t.border_strong)
        .shadow(20.0, 60.0, t.shadow)
        .child(
            row()
                .w_full()
                .h(54.0)
                .px(20.0)
                .center_y()
                .justify_between()
                .fill(t.rail)
                .child(text(title_str).font(font(16.5, 650.0)).color(t.text))
                .child(
                    icon_button(t, format!("{key}-close"), "Close", &icons::X, t.muted, 32.0)
                        .on_press(on_close),
                ),
        )
        .child(divider(t))
        .child(body.grow(1.0).min_h(0.0).w_full());

    col()
        .key(format!("{key}-scrim"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(Color::BLACK.alpha(if t.dark { 0.55 } else { 0.30 }))
        .backdrop_blur(10.0)
        .transition(Transition::opacity())
        .child(dialog)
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

#[must_use]
pub fn empty_state(t: &Theme, mark: &'static Icon, title: &str, detail: &str) -> El {
    col()
        .w_full()
        .py(42.0)
        .px(24.0)
        .items_center()
        .gap(8.0)
        .child(
            el().size(44.0, 44.0)
                .radius(12.0)
                .center()
                .fill(t.surface)
                .border(1.0, t.border)
                .child(icon(mark, 20.0).color(t.muted)),
        )
        .child(
            text(title.to_string())
                .font(font(14.5, 600.0))
                .color(t.text),
        )
        .child(
            text(detail.to_string())
                .font(font(12.5, 400.0).lh(18.0))
                .color(t.muted)
                .wrap()
                .w(320.0),
        )
}

#[must_use]
pub fn stat_card(t: &Theme, label: &str, value: String, sub: String, accent: Color) -> El {
    card(t)
        .gap(6.0)
        .child(
            text(label.to_string())
                .font(font(12.0, 500.0))
                .color(t.muted),
        )
        .child(text(value).font(font(24.0, 700.0)).color(accent))
        .child(text(sub).font(font(11.5, 400.0)).color(t.faint))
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
pub fn short_timestamp(iso: &str) -> String {
    if iso.len() >= 16 && iso.as_bytes()[10] == b'T' {
        format!("{} {}", &iso[5..10], &iso[11..16])
    } else if iso.len() >= 10 {
        iso[..10].to_string()
    } else {
        iso.to_string()
    }
}
