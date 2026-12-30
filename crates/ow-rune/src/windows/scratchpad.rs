//! Detached floating Scratchpad window (`420x520`) mirroring `StandaloneScratchpadWindow`,
//! allowing quick note dictation and editing alongside other desktop apps.

use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{badge, divider, icon_button, pill_button};
use rune::{
    Cx, El, SharedWindowSpec, TextEdit, Tx, WindowOptions, col, el, icon, row, text, text_input,
};

const SCRATCH_SIZE: (f32, f32) = (420.0, 520.0);

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() {
        return;
    }
    if let Some(existing) = &s.scratchpad_window {
        if !existing.is_closed() {
            existing.open();
            return;
        }
        s.scratchpad_window = None;
    }
    let options = WindowOptions::default()
        .always_on_top(s.settings.scratchpad_always_on_top)
        .resizable(true)
        .min_size((340.0, 360.0));

    let handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "scratchpad",
            "OpenWhisper Scratchpad",
            SCRATCH_SIZE,
            window_view,
        )
        .options(options)
        .poll(crate::poll)
        .on_close(|s, _| {
            s.scratchpad_window = None;
        }),
    );
    s.scratchpad_window = Some(handle);
    s.scratchpad_open = false;
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.scratchpad_window.take() {
        w.close();
    }
}

fn window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    let zoom = f32::from(s.settings.font_scale.clamp(90, 130)) / 100.0;
    cx.zoom(zoom);
    scratchpad_surface(s, &t)
}

#[must_use]
pub fn scratchpad_surface(s: &AppState, t: &Theme) -> El {
    let words = s.scratchpad_text.text.split_whitespace().count();
    let copied = s
        .copied_key
        .as_ref()
        .is_some_and(|(k, _)| k == "sp-win-copy");

    col()
        .key("scratchpad-detached-root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(
            row()
                .w_full()
                .px(14.0)
                .py(10.0)
                .center_y()
                .justify_between()
                .fill(t.surface)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::NOTEBOOK, 15.0).color(t.accent_soft))
                        .child(text("Scratchpad").font(font(14.0, 650.0)).color(t.text))
                        .child(badge(format!("{words} words"), t.muted, t.field)),
                )
                .child(
                    icon_button(t, "sp-win-close", "Close", &icons::X, t.muted, 26.0)
                        .on_press(|s: &mut AppState| close(s)),
                ),
        )
        .child(divider(t))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .padding(14.0)
                .gap(12.0)
                .child(
                    el().w_full()
                        .grow(1.0)
                        .min_h(160.0)
                        .padding(12.0)
                        .radius(10.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text_input(&s.scratchpad_text, font(14.0, 420.0).lh(21.0))
                                .key("sp-win-editor")
                                .label("Detached scratchpad text")
                                .w_full()
                                .color(t.text)
                                .placeholder("Dictate or type quick notes here…", t.faint)
                                .on_edit(|s: &mut AppState| &mut s.scratchpad_text),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            pill_button(
                                t,
                                "sp-win-dictate",
                                if s.is_busy_dictating() {
                                    "Stop"
                                } else {
                                    "Dictate"
                                },
                                Some(if s.is_busy_dictating() {
                                    &icons::SQUARE
                                } else {
                                    &icons::MIC
                                }),
                                s.is_busy_dictating(),
                            )
                            .on_press(
                                |s: &mut AppState, tx: &mut Tx| {
                                    s.dispatch_toggle_dictation(tx);
                                },
                            ),
                        )
                        .child(
                            pill_button(
                                t,
                                "sp-win-copy",
                                if copied { "Copied" } else { "Copy" },
                                Some(if copied { &icons::CHECK } else { &icons::COPY }),
                                true,
                            )
                            .on_press(
                                |s: &mut AppState, tx: &mut Tx| {
                                    let txt = s.scratchpad_text.text.clone();
                                    s.copy_text("sp-win-copy", txt, tx);
                                },
                            ),
                        )
                        .child(
                            pill_button(t, "sp-win-save", "Save", Some(&icons::SAVE), false)
                                .on_press(|s: &mut AppState, tx: &mut Tx| {
                                    let txt = s.scratchpad_text.text.trim().to_string();
                                    if txt.is_empty() {
                                        return;
                                    }
                                    if let Some(b) = s.backend.clone() {
                                        b.save_scratchpad_entry(txt);
                                    } else {
                                        s.toast("Saved to history", ToastTone::Success, tx);
                                    }
                                }),
                        )
                        .child(el().grow(1.0))
                        .child(
                            pill_button(t, "sp-win-clear", "Clear", Some(&icons::TRASH), false)
                                .on_press(|s: &mut AppState| {
                                    s.scratchpad_text = TextEdit::new("");
                                }),
                        ),
                ),
        )
}
