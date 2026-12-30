//! Auxiliary modals: Scratchpad, Logs Viewer, Consent Prompt, Safe Quit Confirmation,
//! and First-run Setup Wizard — all wired directly to `AppController`.

use crate::icons;
use crate::state::{AppState, ConsentDialogState, QuitConfirmState};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, empty_state, modal_shell, pill_button, scroll_area, search_field,
};
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

#[must_use]
pub fn scratchpad_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let copied = s
        .copied_key
        .as_ref()
        .is_some_and(|(k, _)| k == "scratchpad");

    let body = col()
        .w_full()
        .h_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text("Dictate, draft, or paste text freely. Save to History when you want to keep a snapshot.")
                .font(font(12.5, 420.0))
                .color(t.muted),
        )
        .child(
            el().w_full()
                .grow(1.0)
                .min_h(220.0)
                .padding(14.0)
                .radius(12.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text_input(&s.scratchpad_text, font(14.5, 430.0).lh(22.0))
                        .key("scratchpad-editor")
                        .label("Scratchpad text")
                        .w_full()
                        .color(t.text)
                        .placeholder("Start typing or trigger dictation…", t.faint)
                        .on_edit(|s: &mut AppState| &mut s.scratchpad_text),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            pill_button(
                                t,
                                "sp-copy",
                                if copied { "Copied" } else { "Copy All" },
                                Some(if copied { &icons::CHECK } else { &icons::COPY }),
                                true,
                            )
                            .on_press(|s: &mut AppState, tx: &mut Tx| {
                                let content = s.scratchpad_text.text.clone();
                                s.copy_text("scratchpad", content, tx);
                            }),
                        )
                        .child(
                            pill_button(t, "sp-save", "Save to History", Some(&icons::SAVE), false)
                                .on_press(|s: &mut AppState| {
                                    let txt = s.scratchpad_text.text.trim().to_string();
                                    if !txt.is_empty()
                                        && let Some(b) = s.backend.clone()
                                    {
                                        b.save_scratchpad_entry(txt);
                                    }
                                }),
                        )
                        .child(
                            pill_button(
                                t,
                                "sp-popout",
                                "Pop Out Window",
                                Some(&icons::EXTERNAL_LINK),
                                false,
                            )
                            .on_press(|s: &mut AppState, tx: &mut Tx| {
                                crate::windows::scratchpad::open(s, tx);
                            }),
                        ),
                )
                .child(
                    danger_button(t, "sp-clear", "Clear", Some(&icons::TRASH))
                        .on_press(|s: &mut AppState| s.scratchpad_text = TextEdit::new("")),
                ),
        );

    modal_shell(
        t,
        "scratchpad-modal",
        "Scratchpad",
        ((w - 56.0).min(720.0), (h - 56.0).min(520.0)),
        |s, _| s.scratchpad_open = false,
        body,
    )
}

#[must_use]
pub fn logs_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let q = s.log_filter.text.trim().to_ascii_lowercase();
    let mut controls = row().w_full().px(18.0).py(12.0).gap(8.0).center_y().child(
        search_field(
            t,
            "logs-search",
            "Filter log lines…",
            &s.log_filter,
            |s| &mut s.log_filter,
            Some(|s, _| s.log_filter = TextEdit::new("")),
        )
        .grow(1.0),
    );

    for (label, lvl) in [
        ("All", None),
        ("WARN", Some("WARN")),
        ("ERROR", Some("ERROR")),
    ] {
        let on = s.log_level_filter.as_deref() == lvl;
        let owned = lvl.map(str::to_string);
        controls = controls.child(
            pill_button(t, format!("log-lvl-{label}"), label, None, on)
                .on_press(move |s: &mut AppState| s.log_level_filter = owned.clone()),
        );
    }

    controls = controls
        .child(
            pill_button(t, "logs-refresh", "Refresh", Some(&icons::REFRESH), false)
                .on_press(|s: &mut AppState| s.refresh_logs_from_disk()),
        )
        .child(
            pill_button(
                t,
                "logs-review",
                "Review & Redact",
                Some(&icons::SHIELD),
                true,
            )
            .on_press(|s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.begin_log_review(true);
                } else {
                    s.log_review = Some(crate::pages::extra_modals::sample_log_review());
                }
                s.logs_open = false;
            }),
        )
        .child(
            pill_button(t, "logs-reveal", "Open File", Some(&icons::FOLDER), false).on_press(
                |s: &mut AppState| {
                    if let Some(b) = s.backend.as_ref() {
                        let f = ow_app::logging::log_file(b.controller().paths());
                        let _ = ow_app::logging::reveal(&f);
                    }
                },
            ),
        );

    let mut rows = col().w_full().padding(16.0).gap(4.0);
    let filtered: Vec<_> = s
        .log_lines
        .iter()
        .filter(|row| {
            if let Some(lvl) = &s.log_level_filter
                && &row.level != lvl
            {
                return false;
            }
            if !q.is_empty() && !row.line.to_ascii_lowercase().contains(&q) {
                return false;
            }
            true
        })
        .take(150)
        .collect();

    if filtered.is_empty() {
        rows = rows.child(empty_state(
            t,
            &icons::TERMINAL,
            "No log entries",
            "Diagnostic log entries will appear here once OpenWhisper runs.",
        ));
    } else {
        for (i, entry) in filtered.iter().enumerate() {
            let fg = match entry.level.as_str() {
                "ERROR" => t.red_text,
                "WARN" => t.amber_text,
                _ => t.body,
            };
            rows = rows.child(
                row()
                    .key(format!("log-row-{i}"))
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .gap(8.0)
                    .radius(7.0)
                    .fill(t.field)
                    .child(badge(entry.level.clone(), fg, t.surface))
                    .child(
                        text(entry.line.clone())
                            .font(font(11.5, 420.0).lh(16.0))
                            .color(fg)
                            .wrap()
                            .grow(1.0)
                            .selectable(true),
                    ),
            );
        }
    }

    modal_shell(
        t,
        "logs-modal",
        "Diagnostic Logs",
        ((w - 56.0).min(880.0), (h - 56.0).min(600.0)),
        |s, _| s.logs_open = false,
        col()
            .w_full()
            .h_full()
            .child(controls)
            .child(scroll_area("logs-scroll", rows)),
    )
}

#[must_use]
pub fn consent_modal(t: &Theme, prompt: &ConsentDialogState) -> El {
    let allow_id = prompt.request_id.clone();
    let deny_id = prompt.request_id.clone();
    let body = col()
        .w_full()
        .padding(22.0)
        .gap(16.0)
        .child(
            text(prompt.detail.clone())
                .font(font(14.0, 440.0).lh(21.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(10.0)
                .child(
                    danger_button(t, "consent-deny", "Deny", Some(&icons::X)).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.respond_consent(deny_id.clone(), false);
                            } else {
                                s.consent_prompt = None;
                            }
                        },
                    ),
                )
                .child(
                    pill_button(t, "consent-allow", "Approve", Some(&icons::CHECK), true).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.respond_consent(allow_id.clone(), true);
                            } else {
                                s.consent_prompt = None;
                            }
                        },
                    ),
                ),
        );

    modal_shell(
        t,
        "consent-modal",
        prompt.title.clone(),
        (460.0, 240.0),
        |s, _| s.consent_prompt = None,
        body,
    )
}

#[must_use]
pub fn quit_confirm_modal(t: &Theme, quit: &QuitConfirmState) -> El {
    let mut reasons = col().w_full().gap(6.0);
    for (i, reason) in quit.reasons.iter().enumerate() {
        reasons = reasons.child(
            row()
                .key(format!("quit-reason-{i}"))
                .px(10.0)
                .py(7.0)
                .radius(8.0)
                .fill(t.amber_wash)
                .child(
                    text(reason.clone())
                        .font(font(12.5, 500.0))
                        .color(t.amber_text),
                ),
        );
    }

    let body = col()
        .w_full()
        .padding(22.0)
        .gap(14.0)
        .child(
            text("OpenWhisper has active work in progress. Quitting now may interrupt:")
                .font(font(13.5, 450.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(reasons)
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(10.0)
                .child(
                    pill_button(t, "quit-keep-open", "Keep Open", None, false)
                        .on_press(|s: &mut AppState| s.quit_confirm = None),
                )
                .child(
                    danger_button(t, "quit-force", "Quit Anyway", Some(&icons::WARNING)).on_press(
                        |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.shutdown();
                            }
                            s.quit_confirm = None;
                            tx.quit();
                        },
                    ),
                ),
        );

    modal_shell(
        t,
        "quit-confirm-modal",
        "Active Work in Progress",
        (480.0, 290.0),
        |s, _| s.quit_confirm = None,
        body,
    )
}

#[must_use]
pub fn setup_wizard_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let body = col()
        .w_full()
        .padding(24.0)
        .gap(16.0)
        .child(
            card(t)
                .gap(8.0)
                .child(text("Welcome to OpenWhisper (Rune GPU Edition)").font(font(16.0, 650.0)).color(t.text))
                .child(
                    text("Everything runs natively on your machine: local speech recognition, dual-channel meeting transcripts, narrated walkthroughs, and private SQLite history.")
                        .font(font(13.0, 420.0).lh(19.0))
                        .color(t.body)
                        .wrap()
                        .w_full(),
                )
                .child(badge(
                    format!("Speech engine: {}", s.runtime_status.runtime_name),
                    t.accent_soft,
                    t.tint,
                )),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(10.0)
                .child(
                    pill_button(t, "wiz-settings", "Open Speech Settings", Some(&icons::SLIDERS_HORIZONTAL), false)
                        .on_press(|s: &mut AppState| {
                            s.setup_wizard_open = false;
                            s.settings_open = true;
                            s.settings_group = crate::state::SettingsGroup::AudioSpeech;
                        }),
                )
                .child(
                    pill_button(t, "wiz-done", "Start Using OpenWhisper", Some(&icons::CHECK), true)
                        .on_press(|s: &mut AppState| s.setup_wizard_open = false),
                ),
        );

    modal_shell(
        t,
        "setup-wizard",
        "Get Started",
        ((w - 56.0).min(560.0), (h - 56.0).min(360.0)),
        |s, _| s.setup_wizard_open = false,
        body,
    )
}
