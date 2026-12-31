//! Detached floating Scratchpad window (`420x520`) mirroring `StandaloneScratchpadWindow`,
//! allowing quick note dictation and editing alongside other desktop apps.

use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{badge, divider, icon_button, pill_button};
use rune::{
    Cx, El, ScrollSpec, SharedWindowSpec, TextEdit, Tx, WindowOptions, col, el, icon, row, text,
    text_input,
};

const SCRATCH_SIZE: (f32, f32) = (420.0, 520.0);

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() {
        return;
    }
    if let Some(existing) = &s.scratchpad_window {
        if !existing.is_closed() {
            existing.open();
            existing.focus();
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
            "RustyWhisper Scratchpad",
            SCRATCH_SIZE,
            window_view,
        )
        .options(options)
        .poll(crate::poll)
        .on_close(|s, _| {
            on_close(s);
            s.scratchpad_window = None;
        }),
    );
    s.scratchpad_window = Some(handle);
    s.scratchpad_open = false;
}

fn on_close(s: &mut AppState) {
    if let Some(b) = &s.backend {
        b.set_scratchpad_focus(false);
    }
    s.flush_scratchpad();
}

pub fn close(s: &mut AppState) {
    on_close(s);
    if let Some(w) = s.scratchpad_window.take() {
        w.close();
    }
}

fn window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    let zoom = f32::from(s.settings.font_scale.clamp(90, 130)) / 100.0;
    cx.zoom(zoom);
    scratchpad_surface(s, &t).on_window_focus(|s: &mut AppState, focused, tx| {
        if let Some(b) = &s.backend {
            b.set_scratchpad_focus(focused);
        }
        if focused {
            tx.focus("sp-win-editor", false);
        } else {
            s.flush_scratchpad();
        }
    })
}

#[must_use]
pub fn scratchpad_surface(s: &AppState, t: &Theme) -> El {
    let words = s.scratchpad_text.text.split_whitespace().count();
    let pinned = s.settings.scratchpad_always_on_top;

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
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(
                            pill_button(
                                t,
                                "sp-win-pin",
                                if pinned { "Pinned" } else { "Pin on Top" },
                                Some(&icons::PIN),
                                pinned,
                            )
                            .h(26.0)
                            .px(8.0)
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    let next = !pinned;
                                    s.dispatch_patch_settings(
                                        ow_app::controller::UiAppSettingsPatch {
                                            scratchpad_always_on_top: Some(next),
                                            ..Default::default()
                                        },
                                    );
                                    // Reopen detached window so the native always-on-top flag takes effect immediately.
                                    close(s);
                                    open(s, tx);
                                },
                            ),
                        )
                        .child(
                            icon_button(t, "sp-win-close", "Close", &icons::X, t.muted, 26.0)
                                .on_press(|s: &mut AppState| close(s)),
                        ),
                ),
        )
        .child(divider(t))
        .child(scratchpad_body(s, t, false).grow(1.0).min_h(0.0))
}

#[must_use]
pub fn scratchpad_body(s: &AppState, t: &Theme, in_modal: bool) -> El {
    let words = s.scratchpad_text.text.split_whitespace().count();
    let copied = s
        .copied_key
        .as_ref()
        .is_some_and(|(k, _)| k == "sp-body-copy");
    let pinned = s.settings.scratchpad_always_on_top;
    let can_undo = s.scratchpad_undo_snapshot.is_some();
    let transforms_open = s.scratchpad_transforms_open;
    let busy = s.scratchpad_transform_busy;

    let mut top_bar = row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(6.0)
        .flex_wrap()
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(badge(format!("{words} words"), t.muted, t.field))
                .child(if s.scratchpad_save_failed {
                    pill_button(t, "sp-retry", "Retry save", Some(&icons::REFRESH), false)
                        .on_press(|s: &mut AppState| s.flush_scratchpad())
                } else {
                    let label = if s.backend.is_none() {
                        "Demo draft"
                    } else if s.scratchpad_revision.is_some() {
                        "Saving draft…"
                    } else {
                        "Draft saved"
                    };
                    badge(label, t.muted, t.surface)
                }),
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    pill_button(
                        t,
                        "sp-transforms-btn",
                        if busy {
                            "Transforming…"
                        } else {
                            "Quick Transforms"
                        },
                        Some(&icons::WAND_SPARKLES),
                        transforms_open,
                    )
                    .h(28.0)
                    .px(9.0)
                    .on_press(|s: &mut AppState| {
                        s.scratchpad_transforms_open = !s.scratchpad_transforms_open;
                        if s.scratchpad_transforms_open
                            && s.set_deep.transforms.is_empty()
                            && let Some(b) = s.backend.clone()
                        {
                            b.list_transforms();
                        }
                    }),
                )
                .child(
                    pill_button(t, "sp-undo-btn", "Undo", Some(&icons::REFRESH), false)
                        .h(28.0)
                        .px(9.0)
                        .opacity(if can_undo { 1.0 } else { 0.45 })
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Some(prev) = s.scratchpad_undo_snapshot.take() {
                                let cur = s.scratchpad_text.text.clone();
                                s.scratchpad_undo_snapshot = Some(cur);
                                s.scratchpad_text = TextEdit::new(&prev);
                                s.stage_scratchpad();
                                s.toast("Restored previous scratchpad text", ToastTone::Info, tx);
                            }
                        }),
                )
                .child(
                    pill_button(
                        t,
                        "sp-restore-btn",
                        "Restore Saved",
                        Some(&icons::HISTORY),
                        false,
                    )
                    .h(28.0)
                    .px(9.0)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.clone() {
                            b.restore_scratchpad_draft();
                        } else {
                            s.toast("Draft restore requires a live session", ToastTone::Info, tx);
                        }
                    }),
                ),
        );

    if in_modal {
        top_bar = top_bar.child(
            pill_button(
                t,
                "sp-modal-pin",
                if pinned {
                    "Pop-out Pinned"
                } else {
                    "Pin Pop-out"
                },
                Some(&icons::PIN),
                pinned,
            )
            .h(28.0)
            .px(9.0)
            .on_press(move |s: &mut AppState| {
                s.dispatch_patch_settings(ow_app::controller::UiAppSettingsPatch {
                    scratchpad_always_on_top: Some(!pinned),
                    ..Default::default()
                });
            }),
        );
    }

    let mut body = col()
        .w_full()
        .h_full()
        .padding(if in_modal { 18.0 } else { 14.0 })
        .gap(10.0)
        .child(top_bar);

    if transforms_open {
        let mut t_row = row()
            .key("sp-transforms-tray")
            .w_full()
            .padding(10.0)
            .gap(6.0)
            .flex_wrap()
            .radius(10.0)
            .fill(t.surface)
            .border(1.0, t.border);
        if s.set_deep.transforms.is_empty() {
            t_row = t_row.child(
                text("No saved transforms yet. Add transforms in Settings → Personalize.")
                    .font(font(12.0, 440.0))
                    .color(t.muted),
            );
        } else {
            for tr in &s.set_deep.transforms {
                let tid = tr.id.clone();
                t_row = t_row.child(
                    pill_button(
                        t,
                        format!("sp-tr-{}", tr.id),
                        tr.name.clone(),
                        Some(&icons::SPARKLES),
                        false,
                    )
                    .h(26.0)
                    .px(9.0)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let txt = s.scratchpad_text.text.trim().to_string();
                        if txt.is_empty() {
                            s.toast("Write or dictate text first", ToastTone::Warning, tx);
                            return;
                        }
                        s.scratchpad_transforms_open = false;
                        if let Some(b) = s.backend.clone() {
                            s.scratchpad_transform_busy = true;
                            b.run_scratchpad_transform(tid.clone(), txt);
                        } else {
                            s.toast(
                                "Transforms require a live backend session",
                                ToastTone::Info,
                                tx,
                            );
                        }
                    }),
                );
            }
        }
        body = body.child(t_row);
    }

    let mut action_row = row()
        .w_full()
        .gap(8.0)
        .flex_wrap()
        .child(
            pill_button(
                t,
                "sp-body-dictate",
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
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.dispatch_toggle_dictation(tx);
            }),
        )
        .child(
            pill_button(
                t,
                "sp-body-copy",
                if copied { "Copied" } else { "Copy All" },
                Some(if copied { &icons::CHECK } else { &icons::COPY }),
                true,
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                let txt = s.scratchpad_text.text.clone();
                s.copy_text("sp-body-copy", txt, tx);
            }),
        )
        .child(
            pill_button(
                t,
                "sp-body-save",
                "Save to History",
                Some(&icons::SAVE),
                false,
            )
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
        );

    if in_modal {
        action_row = action_row.child(
            pill_button(
                t,
                "sp-body-popout",
                "Pop Out Window",
                Some(&icons::EXTERNAL_LINK),
                false,
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                open(s, tx);
            }),
        );
    }

    action_row = action_row.child(el().grow(1.0)).child(
        pill_button(t, "sp-body-clear", "Clear", Some(&icons::TRASH), false).on_press(
            |s: &mut AppState| {
                if !s.scratchpad_text.text.is_empty() {
                    s.scratchpad_undo_snapshot = Some(s.scratchpad_text.text.clone());
                }
                s.scratchpad_text = TextEdit::new("");
                s.stage_scratchpad();
            },
        ),
    );

    body.child(
        col()
            .key("scratchpad-box")
            .w_full()
            .grow(1.0)
            .min_h(160.0)
            .padding(12.0)
            .radius(10.0)
            .fill(t.field)
            .border(1.0, t.border)
            .clip_rounded(10.0)
            .scroll(ScrollSpec::default())
            .child(
                text_input(&s.scratchpad_text, font(14.0, 420.0).lh(21.0))
                    .key(if in_modal {
                        "scratchpad-editor"
                    } else {
                        "sp-win-editor"
                    })
                    .label("Scratchpad text")
                    .w_full()
                    .color(t.text)
                    .placeholder("Dictate or type quick notes here…", t.faint)
                    .on_edit(|s: &mut AppState| &mut s.scratchpad_text)
                    .on_input_change(|s: &mut AppState, tx| {
                        s.stage_scratchpad();
                        tx.wake_after(std::time::Duration::ZERO);
                    }),
            ),
    )
    .child(action_row)
}
