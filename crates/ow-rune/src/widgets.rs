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
