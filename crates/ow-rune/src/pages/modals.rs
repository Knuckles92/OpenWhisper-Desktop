//! Auxiliary modals: Scratchpad, Logs Viewer, Consent Prompt, Safe Quit Confirmation,
//! and First-run Setup Wizard — all wired directly to `AppController`.

use crate::app_models::{SetupWizardRole, SetupWizardStep};
use crate::icons;
use crate::looks::meter;
use crate::state::{
    AppState, ConfirmAction, ConfirmDialogState, ConsentDialogState, DropdownMenu,
    QuitConfirmState, SettingsPage, ToastTone,
};
use crate::theme::{Theme, font};
use crate::voice::Voice;
use crate::widgets::{
    DialogButton, badge, card, check_row, dialog_button, divider, empty_state, modal_shell,
    modal_shell_trapped, pill_button, scroll_area, scroll_fit, search_field, section_label,
    side_scroll, single_line_input, switch,
};
use ow_app::controller::UiAppSettingsPatch;
use rune::{El, Shape, TextEdit, Tx, canvas_with_live, col, el, icon, row, text, text_input};
use std::sync::Arc;

#[must_use]
pub fn scratchpad_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let body = crate::windows::scratchpad::scratchpad_body(s, t, true);

    modal_shell(
        t,
        "scratchpad-modal",
        "Scratchpad",
        ((w - 56.0).min(740.0), (h - 56.0).min(560.0)),
        |s, _| s.scratchpad_open = false,
        body,
    )
}

#[must_use]
pub fn logs_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let q = s.log_filter.text.trim().to_ascii_lowercase();
    let page = s.log_page.as_ref();
    let crash_tab = s.log_crash_tab;
    let selected_day = s.log_selected_day.clone();

    let mut controls = row()
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            search_field(
                t,
                "logs-search",
                "Filter log lines…",
                &s.log_filter,
                |s| &mut s.log_filter,
                Some(|s, _| {
                    s.log_filter = TextEdit::new("");
                    if let Some(b) = s.backend.clone() {
                        b.read_log_page(
                            s.log_selected_day.clone(),
                            s.log_level_filter.clone().unwrap_or_default(),
                            String::new(),
                            s.log_crash_tab,
                        );
                    }
                }),
            )
            .grow(1.0)
            .min_w(180.0),
        );

    for (label, lvl, api_lvl) in [
        ("All", None, ""),
        ("WARN+", Some("WARN"), "warnings"),
        ("ERROR", Some("ERROR"), "errors"),
    ] {
        let on = !crash_tab && s.log_level_filter.as_deref() == lvl;
        let owned = lvl.map(str::to_string);
        controls = controls.child(
            pill_button(t, format!("log-lvl-{label}"), label, None, on)
                .h(28.0)
                .px(9.0)
                .on_press(move |s: &mut AppState| {
                    s.log_crash_tab = false;
                    s.log_level_filter = owned.clone();
                    if let Some(b) = s.backend.clone() {
                        b.read_log_page(
                            s.log_selected_day.clone(),
                            api_lvl.to_string(),
                            s.log_filter.text.clone(),
                            false,
                        );
                    }
                }),
        );
    }

    let crash_count = page.map_or(0, |p| p.crash_count);
    controls = controls
        .child(
            pill_button(
                t,
                "logs-crash-tab",
                if crash_count > 0 {
                    format!("Crash Log ({crash_count})")
                } else {
                    "Crash Log".to_string()
                },
                Some(&icons::WARNING),
                crash_tab,
            )
            .h(28.0)
            .px(9.0)
            .on_press(|s: &mut AppState| {
                s.log_crash_tab = !s.log_crash_tab;
                if let Some(b) = s.backend.clone() {
                    b.read_log_page(
                        s.log_selected_day.clone(),
                        s.log_level_filter.clone().unwrap_or_default(),
                        s.log_filter.text.clone(),
                        s.log_crash_tab,
                    );
                }
            }),
        )
        .child(
            pill_button(t, "logs-refresh", "Refresh", Some(&icons::REFRESH), false)
                .h(28.0)
                .px(9.0)
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        let api_lvl = match s.log_level_filter.as_deref() {
                            Some("WARN") => "warnings",
                            Some("ERROR") => "errors",
                            _ => "",
                        };
                        b.read_log_page(
                            s.log_selected_day.clone(),
                            api_lvl.to_string(),
                            s.log_filter.text.clone(),
                            s.log_crash_tab,
                        );
                    } else {
                        s.refresh_logs_from_disk();
                    }
                }),
        )
        .child(
            pill_button(
                t,
                "logs-review",
                "Review & Redact",
                Some(&icons::SHIELD),
                true,
            )
            .h(28.0)
            .px(10.0)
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
            pill_button(t, "logs-reveal", "Open File", Some(&icons::FOLDER), false)
                .h(28.0)
                .px(9.0)
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.open_log_file();
                    }
                }),
        );

    // Multi-day rail when `LogPage` has day buckets
    let rail_width = if w < 600.0 { 132.0 } else { 158.0 };
    let mut day_rail = col()
        .key("logs-day-rail")
        .w(rail_width)
        .h_full()
        .padding(10.0)
        .gap(5.0)
        .fill(t.rail)
        .child(section_label(t, "Log days"));
    if let Some(p) = page
        && !p.days.is_empty()
    {
        for day in &p.days {
            let d_str = day.day.clone();
            let active = !crash_tab
                && (selected_day == day.day
                    || selected_day == "latest"
                        && p.days.first().is_some_and(|f| f.day == day.day));
            day_rail = day_rail.child(
                col()
                    .key(format!("log-day-{}", day.day))
                    .role("tab")
                    .label(day.day.clone())
                    .focusable(true)
                    .w_full()
                    .px(9.0)
                    .py(7.0)
                    .gap(3.0)
                    .radius(8.0)
                    .fill(if active { t.tint } else { t.surface })
                    .border(
                        1.0,
                        if active {
                            t.accent.alpha(0.55)
                        } else {
                            t.border
                        },
                    )
                    .on_press(move |s: &mut AppState| {
                        s.log_crash_tab = false;
                        s.log_selected_day = d_str.clone();
                        if let Some(b) = s.backend.clone() {
                            let api_lvl = match s.log_level_filter.as_deref() {
                                Some("WARN") => "warnings",
                                Some("ERROR") => "errors",
                                _ => "",
                            };
                            b.read_log_page(
                                d_str.clone(),
                                api_lvl.to_string(),
                                s.log_filter.text.clone(),
                                false,
                            );
                        }
                    })
                    .child(
                        text(day.day.clone())
                            .font(font(12.0, if active { 650.0 } else { 520.0 }))
                            .color(if active { t.accent_soft } else { t.text }),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .w_full()
                            .gap(4.0)
                            .child(badge(format!("{} rec", day.records), t.muted, t.field))
                            .child(if day.errors > 0 {
                                badge(format!("{}E", day.errors), t.red_text, t.red_wash)
                            } else if day.warnings > 0 {
                                badge(format!("{}W", day.warnings), t.amber_text, t.amber_wash)
                            } else {
                                el()
                            }),
                    ),
            );
        }
    } else {
        day_rail = day_rail.child(
            text("Click Refresh to load multi-day log index.")
                .font(font(11.5, 420.0))
                .color(t.muted)
                .wrap(),
        );
    }

    let mut rows = col().w_full().padding(14.0).gap(4.0);
    if crash_tab {
        let crash_body = page
            .and_then(|p| p.crash_text.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("No crash reports recorded.");
        rows = rows.child(
            text(crash_body.to_string())
                .font(font(11.5, 420.0).lh(17.0))
                .color(t.body)
                .wrap()
                .w_full()
                .selectable(true),
        );
    } else {
        let filtered: Vec<_> = s
            .log_lines
            .iter()
            .filter(|row| {
                if let Some(lvl) = &s.log_level_filter {
                    if lvl == "WARN" {
                        if row.level != "WARN"
                            && row.level != "WARNING"
                            && row.level != "ERROR"
                            && row.level != "CRITICAL"
                        {
                            return false;
                        }
                    } else if &row.level != lvl {
                        return false;
                    }
                }
                q.is_empty() || row.line.to_ascii_lowercase().contains(&q)
            })
            .take(250)
            .collect();

        if filtered.is_empty() {
            rows = rows.child(empty_state(
                t,
                &icons::TERMINAL,
                "No log entries",
                "Diagnostic log entries will appear here once RustyWhisper runs.",
            ));
        } else {
            for (i, entry) in filtered.iter().enumerate() {
                let fg = match entry.level.as_str() {
                    "ERROR" | "CRITICAL" => t.red_text,
                    "WARN" | "WARNING" => t.amber_text,
                    _ => t.body,
                };
                let line = text(entry.line.clone())
                    .font(font(11.5, 420.0).lh(16.0))
                    .color(fg)
                    .wrap()
                    .selectable(true);
                let (container, line) = if w < 600.0 {
                    (col(), line.w_full())
                } else {
                    (row(), line.grow(1.0).min_w(0.0))
                };
                rows = rows.child(
                    container
                        .key(format!("log-row-{i}"))
                        .w_full()
                        .px(10.0)
                        .py(6.0)
                        .gap(8.0)
                        .radius(7.0)
                        .fill(t.field)
                        .child(badge(entry.level.clone(), fg, t.surface))
                        .child(line),
                );
            }
        }
    }

    modal_shell(
        t,
        "logs-modal",
        "Diagnostic Logs",
        ((w - 48.0).min(960.0), (h - 48.0).min(640.0)),
        |s, _| s.logs_open = false,
        col()
            .w_full()
            .h_full()
            .child(controls)
            .child(divider(t))
            .child(
                row()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(side_scroll("logs-days-scroll", rail_width, day_rail))
                    .child(el().w(1.0).h_full().fill(t.border))
                    .child(scroll_area("logs-scroll", rows).grow(1.0).min_w(0.0)),
            ),
    )
}

#[must_use]
pub fn consent_modal(s: &AppState, t: &Theme, prompt: &ConsentDialogState, w: f32) -> El {
    let allow_id = prompt.request_id.clone();
    let deny_id = prompt.request_id.clone();
    let queued = s.consent_queue.len();
    let title = if queued > 1 {
        format!("{} (1 of {queued})", prompt.title)
    } else {
        prompt.title.clone()
    };
    let mut info = col().w_full().gap(10.0);
    if !prompt.destination.is_empty() {
        info = info.child(
            text(prompt.destination.clone())
                .font(font(13.5, 600.0))
                .color(t.accent_soft)
                .w_full()
                .wrap(),
        );
    }
    info = info.child(
        text(prompt.detail.clone())
            .font(font(13.0, 440.0).lh(17.0))
            .color(t.body)
            .wrap()
            .w_full(),
    );
    let mut actions = row().w_full().justify_end().gap(8.0).flex_wrap().child(
        dialog_button(
            t,
            "consent-deny",
            prompt.deny_label.clone(),
            DialogButton::Plain,
        )
        .on_press(move |s: &mut AppState| {
            if let Some(b) = &s.backend {
                b.respond_consent(deny_id.clone(), false);
            } else {
                s.remove_consent(&deny_id);
            }
        }),
    );
    if prompt.kind == "meeting_system_audio" {
        let retry_id = prompt.request_id.clone();
        actions = actions.child(
            dialog_button(t, "consent-retry", "Retry", DialogButton::Plain).on_press(
                move |s: &mut AppState| {
                    if let Some(b) = &s.backend {
                        b.retry_system_audio(retry_id.clone());
                    } else {
                        s.remove_consent(&retry_id);
                    }
                },
            ),
        );
    }
    actions = actions.child(
        dialog_button(
            t,
            "consent-allow",
            prompt.allow_label.clone(),
            DialogButton::Primary,
        )
        .on_press(move |s: &mut AppState| {
            if let Some(b) = &s.backend {
                b.respond_consent(allow_id.clone(), true);
            } else {
                s.remove_consent(&allow_id);
            }
        }),
    );
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .child(scroll_fit("consent-info", info))
        .child(actions);

    modal_shell_trapped(
        t,
        "consent-modal",
        title,
        ((w - 24.0).min(520.0), 400.0),
        None,
        body,
    )
}

/// Unified confirmation dialog with solid-red destructive CTA (`useConfirm` parity).
#[must_use]
pub fn confirm_dialog_modal(t: &Theme, confirm: &ConfirmDialogState, w: f32) -> El {
    let action = confirm.action.clone();
    let confirm_btn = dialog_button(
        t,
        "confirm-ok",
        confirm.confirm_label.clone(),
        if confirm.danger {
            DialogButton::Delete
        } else {
            DialogButton::Primary
        },
    )
    .on_press(move |s: &mut AppState, tx: &mut Tx| {
        s.confirm_dialog = None;
        match &action {
            ConfirmAction::SavedRecording {
                id,
                action,
                destination,
            } => {
                s.run_saved_recording(id.clone(), action.clone(), *destination.clone());
            }
            ConfirmAction::DownloadComponentWithHfConsent { id } => {
                if let Some(b) = s.backend.clone() {
                    b.download_component_with_consent(id.clone(), true);
                }
            }
            ConfirmAction::ForgetRemoteHost => {
                if let Some(b) = s.backend.clone() {
                    b.forget_remote_host();
                } else {
                    s.settings.remote_paired_host = None;
                    s.settings.remote_connected = false;
                    s.toast("Forgot remote host", ToastTone::Info, tx);
                }
            }
            ConfirmAction::GrantPeerMcpSession { peer_id, minutes } => {
                if let Some(b) = s.backend.clone() {
                    b.grant_remote_session(
                        "mcp".into(),
                        peer_id.clone(),
                        Some((*minutes).min(u32::MAX as u64) as u32),
                    );
                }
            }
            ConfirmAction::DeleteHistoryEntry {
                id,
                delete_audio,
                failed_only,
            } => {
                if let Some(b) = s.backend.clone() {
                    b.delete_history_entry(
                        id.clone(),
                        *failed_only || delete_audio.unwrap_or(false),
                        *failed_only,
                    );
                } else {
                    s.retry_queue.retain(|h| &h.id != id);
                    s.history.retain(|h| &h.id != id);
                    if s.last_result.as_ref().is_some_and(|e| &e.id == id) {
                        s.last_result = None;
                    }
                    if s.viewing_entry.as_ref().is_some_and(|e| &e.id == id) {
                        s.viewing_entry = None;
                    }
                    s.toast("Recording deleted", ToastTone::Info, tx);
                }
            }
            ConfirmAction::ClearLocalHistory { delete_audio } => {
                let delete_audio = *delete_audio;
                if let Some(b) = s.backend.clone() {
                    b.run_blocking(
                        move |ctrl| {
                            ctrl.clear_local_history(delete_audio)
                                .map_err(|e| e.to_string())
                        },
                        |s, tx, res| match res {
                            Ok(res) => {
                                s.clear_local_history_view();
                                s.toast(
                                    format!("Cleared {} local recording(s)", res.entries),
                                    ToastTone::Info,
                                    tx,
                                );
                            }
                            Err(err) => s.toast(err, ToastTone::Danger, tx),
                        },
                    );
                } else {
                    s.clear_local_history_view();
                }
            }
            ConfirmAction::ClearPastMeetings => {
                if let Some(b) = s.backend.clone() {
                    b.clear_past_meetings(true);
                } else {
                    s.meetings.clear();
                    s.selected_meeting = None;
                    s.toast("Cleared past meetings", ToastTone::Info, tx);
                }
            }
            ConfirmAction::DiscardWalkthroughEdits {
                next_page,
                close_after,
            } => {
                if let Some(detail) = s.selected_walkthrough.clone() {
                    s.wt_deep.discard_draft(&detail);
                }
                if let Some(next) = next_page {
                    s.apply_page_switch(*next);
                }
                if *close_after {
                    s.shutdown();
                    tx.quit();
                }
            }
        }
    });

    let audio_choice = match &confirm.action {
        ConfirmAction::ClearLocalHistory { delete_audio } => Some(*delete_audio),
        ConfirmAction::DeleteHistoryEntry { delete_audio, .. } => *delete_audio,
        _ => None,
    };
    let mut details = col().w_full().gap(16.0).child(
        text(confirm.message.clone())
            .font(font(13.0, 440.0).lh(17.0))
            .color(t.body)
            .wrap()
            .w_full(),
    );
    if let Some(delete_audio) = audio_choice {
        details = details.child(
            check_row(
                t,
                "confirm-delete-audio",
                "Also delete saved audio",
                delete_audio,
            )
            .on_press(|s: &mut AppState| {
                if let Some(dialog) = &mut s.confirm_dialog {
                    match &mut dialog.action {
                        ConfirmAction::ClearLocalHistory { delete_audio }
                        | ConfirmAction::DeleteHistoryEntry {
                            delete_audio: Some(delete_audio),
                            ..
                        } => *delete_audio = !*delete_audio,
                        _ => {}
                    }
                }
            }),
        );
    }
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(scroll_fit("confirm-details", details))
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(10.0)
                .child(
                    dialog_button(t, "confirm-cancel", "Cancel", DialogButton::Close)
                        .on_press(|s: &mut AppState| s.confirm_dialog = None),
                )
                .child(confirm_btn),
        );

    modal_shell_trapped(
        t,
        "confirm-dialog-modal",
        confirm.title.clone(),
        ((w - 24.0).min(460.0), 400.0),
        None,
        body,
    )
}

#[must_use]
pub fn quit_confirm_modal(t: &Theme, quit: &QuitConfirmState, w: f32) -> El {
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
            text("RustyWhisper has active work in progress. Quitting now may interrupt:")
                .font(font(13.0, 440.0).lh(17.0))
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
                    dialog_button(t, "quit-keep-open", "Keep Open", DialogButton::Close)
                        .on_press(|s: &mut AppState| s.quit_confirm = None),
                )
                .child(
                    dialog_button(t, "quit-force", "Quit Anyway", DialogButton::Delete).on_press(
                        |s: &mut AppState, tx: &mut Tx| {
                            s.shutdown();
                            s.quit_confirm = None;
                            tx.quit();
                        },
                    ),
                ),
        );

    modal_shell_trapped(
        t,
        "quit-confirm-modal",
        "Active Work in Progress",
        (
            (w - 24.0).min(480.0),
            220.0 + 34.0 * quit.reasons.len() as f32,
        ),
        None,
        body,
    )
}

pub(crate) fn close_setup(s: &mut AppState) {
    if s.mic_test_active {
        s.mic_test_active = false;
        if let Some(b) = &s.backend {
            b.toggle_mic_test(false, None);
        }
    }
    if s.setup_wizard.record_check_active {
        s.setup_wizard.record_check_active = false;
        if let Some(b) = &s.backend {
            b.cancel_record_check();
        }
    }
    s.setup_wizard_open = false;
}

#[must_use]
pub fn setup_wizard_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let wiz = &s.setup_wizard;
    let step = wiz.step;

    // Step indicator rail
    let mut stepper = row().w_full().px(20.0).py(12.0).gap(6.0).center_y();
    for st in SetupWizardStep::ALL {
        let on = st == step;
        let done = st.index() < step.index();
        stepper = stepper.child(
            row()
                .key(format!("wiz-step-{}", st.label()))
                .role("tab")
                .label(st.label())
                .help(st.label())
                .focusable(true)
                .grow(1.0)
                .h(30.0)
                .px(8.0)
                .gap(6.0)
                .center()
                .radius(8.0)
                .fill(if on {
                    t.tint
                } else if done {
                    t.green_wash
                } else {
                    t.surface
                })
                .border(
                    1.0,
                    if on {
                        t.accent.alpha(0.6)
                    } else if done {
                        t.green.alpha(0.35)
                    } else {
                        t.border
                    },
                )
                .on_press(move |s: &mut AppState| s.setup_wizard.step = st)
                .child(
                    text(if w < 620.0 && !on {
                        (st.index() + 1).to_string()
                    } else {
                        format!("{}. {}", st.index() + 1, st.label())
                    })
                    .font(font(12.0, if on { 650.0 } else { 500.0 }))
                    .color(if on {
                        t.accent_soft
                    } else if done {
                        t.green_text
                    } else {
                        t.muted
                    }),
                ),
        );
    }

    let step_body = match step {
        SetupWizardStep::Welcome => wizard_welcome_step(s, t),
        SetupWizardStep::Record => wizard_record_step(s, t),
        SetupWizardStep::Cleanup => wizard_cleanup_step(s, t),
        SetupWizardStep::Output => wizard_output_step(s, t),
        SetupWizardStep::Ready => wizard_ready_step(s, t),
    };

    let footer = row()
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .px(20.0)
        .py(12.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(8.0)
                .child(
                    dialog_button(t, "wiz-all-settings", "All Settings", DialogButton::Plain)
                        .on_press(|s: &mut AppState| {
                            close_setup(s);
                            crate::pages::settings::open_page(s, SettingsPage::VoiceModel);
                        }),
                )
                .child(
                    dialog_button(t, "wiz-not-now", "Not now", DialogButton::Close).on_press(
                        |s: &mut AppState| {
                            close_setup(s);
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                guided_setup_state: Some(
                                    ow_core::window_layout::GuidedSetup::Skipped,
                                ),
                                ..Default::default()
                            });
                        },
                    ),
                ),
        )
        .child(
            row()
                .gap(8.0)
                .child(if let Some(prev) = step.prev() {
                    dialog_button(t, "wiz-prev", "Back", DialogButton::Close)
                        .on_press(move |s: &mut AppState| s.setup_wizard.step = prev)
                } else {
                    el()
                })
                .child(if let Some(next) = step.next() {
                    dialog_button(t, "wiz-next", "Continue", DialogButton::Primary)
                        .on_press(move |s: &mut AppState| s.setup_wizard.step = next)
                } else {
                    dialog_button(t, "wiz-finish", "Finish Setup", DialogButton::Primary).on_press(
                        |s: &mut AppState| {
                            close_setup(s);
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                guided_setup_state: Some(
                                    ow_core::window_layout::GuidedSetup::Completed,
                                ),
                                ..Default::default()
                            });
                        },
                    )
                }),
        );

    let body = col()
        .w_full()
        .h_full()
        .child(stepper)
        .child(scroll_area(format!("wiz-body-{}", step.label()), step_body))
        .child(footer);

    modal_shell(
        t,
        "setup-wizard",
        "Set up RustyWhisper",
        ((w - 48.0).min(760.0), (h - 48.0).min(640.0)),
        |s, _| close_setup(s),
        body,
    )
}

fn wizard_welcome_step(s: &AppState, t: &Theme) -> El {
    let wiz = &s.setup_wizard;
    let role_card = |role: SetupWizardRole,
                     key: &'static str,
                     title: &'static str,
                     detail: &'static str,
                     mark: &'static rune::Icon| {
        let on = wiz.role == role;
        col()
            .key(key)
            .role("radio")
            .label(title)
            .checked(on)
            .focusable(true)
            .grow(1.0)
            .min_w(160.0)
            .padding(14.0)
            .gap(6.0)
            .radius(12.0)
            .fill(if on { t.tint } else { t.field })
            .border(
                if on { 2.0 } else { 1.0 },
                if on { t.accent } else { t.border },
            )
            .hover_fill(if on { t.tint } else { t.hover })
            .on_press(move |s: &mut AppState| {
                s.setup_wizard.role = role;
                match role {
                    SetupWizardRole::Local => {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            selected_backend: Some("parakeet".into()),
                            ..Default::default()
                        });
                    }
                    SetupWizardRole::Client => {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            selected_backend: Some("remote".into()),
                            ..Default::default()
                        });
                    }
                    SetupWizardRole::Host => {
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            selected_backend: Some("parakeet".into()),
                            ..Default::default()
                        });
                        if let Some(b) = s.backend.clone() {
                            b.set_remote_host_mode(true);
                        }
                    }
                }
            })
            .child(icon(mark, 18.0).color(icons::tint(
                t,
                mark,
                if on { t.accent_soft } else { t.muted },
            )))
            .child(
                text(title)
                    .font(font(13.5, 620.0))
                    .color(t.text)
                    .wrap()
                    .w_full(),
            )
            .child(
                text(detail)
                    .font(font(11.5, 420.0).lh(16.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            )
    };

    let missing_pkgs: Vec<_> = s
        .remote_extra
        .components
        .iter()
        .filter(|c| {
            c.status != "installed" && (c.id == s.settings.selected_model_id || c.kind == "runtime")
        })
        .take(4)
        .cloned()
        .collect();

    let mut speech_card = card(t).gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .flex_wrap()
            .gap(8.0)
            .child(section_label(t, "Speech engine & models"))
            .child(badge(
                if s.runtime_status.ready {
                    format!(
                        "Ready · {}",
                        s.runtime_status
                            .loaded_model_name
                            .as_deref()
                            .unwrap_or(&s.runtime_status.runtime_name)
                    )
                } else {
                    s.runtime_status.message.clone()
                },
                if s.runtime_status.ready {
                    t.green_text
                } else {
                    t.amber_text
                },
                if s.runtime_status.ready {
                    t.green_wash
                } else {
                    t.amber_wash
                },
            )),
    );

    for pkg in &missing_pkgs {
        let pid = pkg.id.clone();
        let mb = pkg.size_bytes / (1024 * 1024);
        let dl = s.quick_extra.downloads.get(&pkg.id);
        speech_card = speech_card.child(
            row()
                .key(format!("wiz-pkg-{}", pkg.id))
                .w_full()
                .px(10.0)
                .py(8.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    col()
                        .gap(2.0)
                        .child(text(pkg.name.clone()).font(font(12.5, 580.0)).color(t.text))
                        .child(
                            text(if let Some(d) = dl {
                                format!("{} ({}%)", d.message, d.percent)
                            } else {
                                format!("{mb} MB · {}", pkg.kind)
                            })
                            .font(font(11.5, 420.0))
                            .color(t.muted),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        format!("wiz-dl-{}", pkg.id),
                        if dl.is_some() {
                            "Installing…"
                        } else {
                            "Download"
                        },
                        Some(&icons::DOWNLOAD),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.download_component(pid.clone());
                        }
                    }),
                ),
        );
    }

    speech_card = speech_card.child(
        row()
            .w_full()
            .gap(8.0)
            .flex_wrap()
            .child(
                pill_button(
                    t,
                    "wiz-adopt-btn",
                    if wiz.adopt_busy {
                        "Scanning…"
                    } else {
                        "Adopt Existing Models"
                    },
                    Some(&icons::FOLDER),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    s.setup_wizard.adopt_busy = true;
                    if let Some(b) = s.backend.clone() {
                        b.adopt_existing_models(None);
                    }
                }),
            )
            .child(
                pill_button(
                    t,
                    "wiz-reload-btn",
                    "Reload Speech Engine",
                    Some(&icons::REFRESH),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.reload_runtime();
                    }
                }),
            ),
    );
    if let Some(st) = &wiz.adopt_status {
        speech_card = speech_card.child(
            text(st.clone())
                .font(font(12.0, 480.0))
                .color(t.muted)
                .wrap(),
        );
    }

    let mut import_card = card(t).gap(10.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .flex_wrap()
            .gap(8.0)
            .child(section_label(t, "Import from existing OpenWhisper"))
            .child(
                pill_button(
                    t,
                    "wiz-toggle-import",
                    if wiz.import_open {
                        "Hide"
                    } else {
                        "Import Data"
                    },
                    Some(&icons::FOLDER),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    s.setup_wizard.import_open = !s.setup_wizard.import_open;
                }),
            ),
    );
    if wiz.import_open {
        import_card = import_card.child(
            row()
                .center_y()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "wiz-import-path",
                        "Path to OpenWhisper data folder…",
                        &wiz.import_path,
                        |s| &mut s.setup_wizard.import_path,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "wiz-import-pick", "Browse…", Some(&icons::FOLDER), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_and_inspect_import_folder();
                            }
                        }),
                )
                .child(
                    pill_button(t, "wiz-import-inspect", "Inspect", None, false).on_press(
                        |s: &mut AppState| {
                            let p = s.setup_wizard.import_path.text.trim().to_string();
                            if !p.is_empty()
                                && let Some(b) = s.backend.clone()
                            {
                                b.inspect_openwhisper_import(p);
                            }
                        },
                    ),
                ),
        );
        if let Some(status) = &wiz.import_status {
            import_card = import_card.child(
                text(status.clone())
                    .font(font(12.0, 500.0))
                    .color(t.accent_soft)
                    .wrap(),
            );
        }
        if wiz.import_preview_entries.is_some() {
            import_card = import_card.child(
                pill_button(
                    t,
                    "wiz-import-run",
                    if wiz.import_busy {
                        "Importing…"
                    } else {
                        "Start Import"
                    },
                    Some(&icons::CHECK),
                    true,
                )
                .on_press(|s: &mut AppState| {
                    let path = s.setup_wizard.import_path.text.trim().to_string();
                    let folders = s
                        .setup_wizard
                        .import_suggested_folders
                        .clone()
                        .unwrap_or_default();
                    if !path.is_empty()
                        && let Some(b) = s.backend.clone()
                    {
                        s.setup_wizard.import_busy = true;
                        b.import_openwhisper_data(path, folders);
                    }
                }),
            );
        }
    }

    col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text("Choose how this computer uses RustyWhisper")
                .wrap()
                .w_full()
                .font(font(15.5, 650.0))
                .color(t.text),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .flex_wrap()
                .child(role_card(
                    SetupWizardRole::Local,
                    "wiz-role-local",
                    "This Computer",
                    "Run local GPU/CPU speech recognition directly on this machine.",
                    &icons::MIC,
                ))
                .child(role_card(
                    SetupWizardRole::Client,
                    "wiz-role-client",
                    "Connect to Host",
                    "Stream audio securely to another RustyWhisper desktop GPU.",
                    &icons::WIFI,
                ))
                .child(role_card(
                    SetupWizardRole::Host,
                    "wiz-role-host",
                    "Share as Host",
                    "Run locally and share your GPU engine with paired devices.",
                    &icons::SERVER,
                )),
        )
        .child(speech_card)
        .child(import_card)
}

fn wizard_record_step(s: &AppState, t: &Theme) -> El {
    let mic_name = s
        .settings
        .audio_input_device_id
        .as_deref()
        .and_then(|id| {
            s.devices
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.as_str())
        })
        .unwrap_or("System Default Microphone");
    let mic_testing = s.mic_test_active;
    let checking = s.setup_wizard.record_check_active;
    let voice_arc = Arc::clone(&s.meter_voice);
    let colors = [t.accent, t.green, t.amber, t.border];

    let mode_btn = |val: &'static str, label: &'static str| {
        let on = s.settings.record_mode.eq_ignore_ascii_case(val);
        pill_button(t, format!("wiz-mode-{val}"), label, None, on).on_press(
            move |s: &mut AppState| {
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    record_mode: Some(val.to_string()),
                    ..Default::default()
                });
            },
        )
    };

    col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            card(t)
                .gap(10.0)
                .child(section_label(t, "Microphone & live level"))
                .child(
                    row()
                        .flex_wrap()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .justify_between()
                        .child(
                            text(mic_name.to_string())
                                .wrap()
                                .font(font(13.5, 580.0))
                                .color(t.text),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .child(
                                    pill_button(
                                        t,
                                        "wiz-pick-mic",
                                        "Change Mic",
                                        Some(&icons::MIC),
                                        false,
                                    )
                                    .on_press(
                                        |s: &mut AppState| {
                                            s.open_menu(DropdownMenu::Mic, "wiz-pick-mic")
                                        },
                                    ),
                                )
                                .child(
                                    pill_button(
                                        t,
                                        "wiz-mic-test",
                                        if mic_testing { "Stop Test" } else { "Test Mic" },
                                        Some(&icons::VOLUME),
                                        mic_testing,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            let dev = s.settings.audio_input_device_id.clone();
                                            if let Some(b) = s.backend.clone() {
                                                b.toggle_mic_test(!mic_testing, dev);
                                            } else {
                                                s.mic_test_active = !mic_testing;
                                            }
                                        },
                                    ),
                                ),
                        ),
                )
                .child(
                    el().w_full()
                        .h(34.0)
                        .px(6.0)
                        .py(4.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            canvas_with_live(&s.meter_rev, move |[mw, mh], _, shape: Shape| {
                                let v = voice_arc
                                    .lock()
                                    .map(|g| g.clone())
                                    .unwrap_or_else(|_| Voice::new());
                                meter(shape, &v, mw, mh, colors)
                            })
                            .w_full()
                            .h_full()
                            .a11y_hidden(),
                        ),
                ),
        )
        .child(
            card(t)
                .gap(10.0)
                .child(section_label(t, "Record shortcut & trigger mode"))
                .child(
                    row()
                        .flex_wrap()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text("Record hotkey:")
                                        .font(font(13.0, 520.0))
                                        .color(t.muted),
                                )
                                .child(badge(
                                    if s.settings.record_toggle_hotkey.is_empty() {
                                        "Unassigned".into()
                                    } else {
                                        s.settings.record_toggle_hotkey.clone()
                                    },
                                    t.accent_soft,
                                    t.tint,
                                )),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(6.0)
                                .child(
                                    pill_button(
                                        t,
                                        "wiz-rebind-hotkey",
                                        "Change Hotkey",
                                        Some(&icons::KEYBOARD),
                                        false,
                                    )
                                    .on_press(
                                        |s: &mut AppState| {
                                            s.hotkey_capture =
                                                Some(crate::app_models::HotkeyCaptureState {
                                                    field_key: "recordToggleHotkey".into(),
                                                    field_label: "Record / Stop Dictation".into(),
                                                    candidate: s
                                                        .settings
                                                        .record_toggle_hotkey
                                                        .clone(),
                                                    conflict: None,
                                                });
                                            if let Some(b) = s.backend.clone() {
                                                b.set_hotkey_capture(true);
                                            }
                                        },
                                    ),
                                )
                                .child(
                                    pill_button(
                                        t,
                                        "wiz-check-hotkey",
                                        if checking {
                                            "Cancel Hotkey Check"
                                        } else {
                                            "Test Record Hotkey"
                                        },
                                        Some(&icons::ZAP),
                                        checking,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                if checking {
                                                    b.cancel_record_check();
                                                } else {
                                                    s.setup_wizard.record_check_active = true;
                                                    s.setup_wizard.record_check_result = Some(
                                                    "Press your record hotkey now (10s window)…"
                                                        .into(),
                                                );
                                                    b.check_record_shortcut();
                                                }
                                            }
                                        },
                                    ),
                                ),
                        ),
                )
                .child(if let Some(res) = &s.setup_wizard.record_check_result {
                    text(res.clone())
                        .font(font(12.0, 520.0))
                        .color(t.accent_soft)
                } else {
                    el()
                })
                .child(
                    row()
                        .gap(8.0)
                        .child(mode_btn("toggle", "Press to start / stop"))
                        .child(mode_btn("hold", "Hold while speaking")),
                ),
        )
}

fn wizard_cleanup_step(s: &AppState, t: &Theme) -> El {
    let cleanup_on = s.settings.cleanup_enabled;
    let level_card =
        |lvl: &'static str, title: &'static str, said: &'static str, got: &'static str| {
            let on = s.settings.cleanup_level.eq_ignore_ascii_case(lvl);
            col()
                .key(format!("wiz-lvl-{lvl}"))
                .role("radio")
                .label(title)
                .checked(on)
                .focusable(true)
                .w_full()
                .padding(12.0)
                .gap(4.0)
                .radius(10.0)
                .fill(if on { t.tint } else { t.field })
                .border(
                    if on { 2.0 } else { 1.0 },
                    if on { t.accent } else { t.border },
                )
                .on_press(move |s: &mut AppState| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        cleanup_enabled: Some(true),
                        cleanup_level: Some(lvl.to_string()),
                        ..Default::default()
                    });
                })
                .child(
                    text(title)
                        .font(font(13.5, 620.0))
                        .color(t.text)
                        .wrap()
                        .w_full(),
                )
                .child(
                    text(format!("Said: \"{said}\""))
                        .wrap()
                        .w_full()
                        .font(font(12.0, 420.0))
                        .color(t.muted),
                )
                .child(
                    text(format!("Result: \"{got}\""))
                        .wrap()
                        .w_full()
                        .font(font(12.0, 540.0))
                        .color(t.green_text),
                )
        };

    col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            card(t).child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        col().grow(1.0).min_w(0.0)
                            .gap(2.0)
                            .child(
                                text("AI Text Cleanup")
                                    .font(font(14.0, 620.0))
                                    .color(t.text),
                            )
                            .child(
                                text("Remove filler words, fix punctuation, and tidy phrasing.")
                                    .wrap().w_full().font(font(12.0, 420.0))
                                    .color(t.muted),
                            ),
                    )
                    .child(switch(
                        t,
                        "wiz-cleanup-sw",
                        "Enable AI cleanup",
                        cleanup_on,
                        move |s, _| {
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                cleanup_enabled: Some(!cleanup_on),
                                ..Default::default()
                            });
                        },
                    )),
            ),
        )
        .child(level_card(
            "light",
            "Light",
            "um meet at two, actually three",
            "Meet at two, actually three.",
        ))
        .child(level_card(
            "medium",
            "Standard",
            "Meet at two, actually three.",
            "Meet at 3.",
        ))
        .child(level_card(
            "high",
            "Thorough",
            "hey could you maybe send over the Q3 deck when you get a chance today",
            "Could you send the Q3 deck today?",
        ))
        .child(
            row()
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text(format!(
                        "Cleanup provider: {} ({}). Local models stay fully offline; cloud providers send only the transcript text.",
                        s.settings.cleanup_provider, s.settings.cleanup_model
                    ))
                    .font(font(12.0, 440.0).lh(17.0))
                    .color(t.muted)
                    .wrap()
                    .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "wiz-cleanup-provider",
                        "Configure AI",
                        Some(&icons::SLIDERS_HORIZONTAL),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        close_setup(s);
                        crate::pages::settings::open_page(s, SettingsPage::Cleanup);
                    }),
                ),
        )
}

fn wizard_output_step(s: &AppState, t: &Theme) -> El {
    let auto_paste = s.settings.auto_paste;
    let copy_clip = s.settings.copy_to_clipboard;
    let restore_clip = s.settings.restore_clipboard;
    let tray = s.settings.minimize_to_tray;
    let login = s.settings.launch_at_login;

    type ToggleFn = Box<dyn Fn(&mut AppState, &mut Tx)>;
    let row_sw =
        |key: &'static str, title: &'static str, detail: &'static str, on: bool, f: ToggleFn| {
            row()
                .w_full()
                .py(8.0)
                .center_y()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(title)
                                .wrap()
                                .w_full()
                                .font(font(13.5, 550.0))
                                .color(t.text),
                        )
                        .child(
                            text(detail)
                                .wrap()
                                .w_full()
                                .font(font(12.0, 420.0))
                                .color(t.muted),
                        ),
                )
                .child(switch(t, key, title, on, f))
        };

    col().w_full().padding(20.0).gap(12.0).child(
        card(t)
            .gap(4.0)
            .child(section_label(t, "How dictated text is delivered"))
            .child(row_sw(
                "wiz-auto-paste",
                "Auto-paste at cursor",
                "Automatically paste transcribed text into whichever app has focus.",
                auto_paste,
                Box::new(move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        auto_paste: Some(!auto_paste),
                        ..Default::default()
                    });
                }),
            ))
            .child(divider(t))
            .child(row_sw(
                "wiz-copy-clip",
                "Copy to clipboard",
                "Keep the finished transcript on the clipboard.",
                copy_clip,
                Box::new(move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        copy_to_clipboard: Some(!copy_clip),
                        ..Default::default()
                    });
                }),
            ))
            .child(divider(t))
            .child(row_sw(
                "wiz-restore-clip",
                "Restore previous clipboard after pasting",
                "Preserve whatever you had copied before dictating.",
                restore_clip,
                Box::new(move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        restore_clipboard: Some(!restore_clip),
                        ..Default::default()
                    });
                }),
            ))
            .child(divider(t))
            .child(row_sw(
                "wiz-tray",
                "Minimize to system tray on close",
                "Stay ready in the background for global hotkeys.",
                tray,
                Box::new(move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        minimize_to_tray: Some(!tray),
                        ..Default::default()
                    });
                }),
            ))
            .child(divider(t))
            .child(row_sw(
                "wiz-login",
                "Launch RustyWhisper at login",
                "Start automatically when you sign in to Windows.",
                login,
                Box::new(move |s, _| {
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        launch_at_login: Some(!login),
                        ..Default::default()
                    });
                }),
            )),
    )
}

fn wizard_ready_step(s: &AppState, t: &Theme) -> El {
    let mut root = col().w_full().padding(20.0).gap(14.0);
    if !s.runtime_status.ready {
        root = root.child(
            row()
                .key("wiz-ready-not-ready")
                .w_full()
                .padding(14.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(12.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.5))
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(icon(&icons::WARNING, 16.0).color(t.amber_text))
                        .child(
                            text(if s.runtime_status.message.trim().is_empty() {
                                "Speech runtime is still downloading or needs a model before live dictation can start.".to_string()
                            } else {
                                s.runtime_status.message.clone()
                            })
                            .font(font(12.5, 560.0))
                            .color(t.text)
                            .wrap(),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        "wiz-ready-back-speech",
                        "Finish Speech Setup",
                        Some(&icons::DOWNLOAD),
                        true,
                    )
                    .on_press(|s: &mut AppState| s.setup_wizard.step = SetupWizardStep::Welcome),
                ),
        );
    }

    root.child(
        card(t)
            .gap(8.0)
            .child(
                text(if s.runtime_status.ready {
                    "You're ready to dictate!"
                } else {
                    "Almost ready — finish speech setup above to test live dictation"
                })
                .font(font(16.0, 650.0))
                .color(t.text),
            )
            .child(
                text(format!(
                    "Click the box below and press {} (or click Start Recording) to try a live dictation right here.",
                    if s.settings.record_toggle_hotkey.is_empty() {
                        "your record hotkey"
                    } else {
                        &s.settings.record_toggle_hotkey
                    }
                ))
                .font(font(13.0, 430.0).lh(19.0))
                .color(t.body)
                .wrap()
                .w_full(),
            )
            .child(
                el().w_full()
                    .min_h(110.0)
                    .padding(12.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&s.setup_wizard.try_text, font(14.0, 430.0).lh(21.0))
                            .key("wiz-try-input")
                            .label("Try dictating here")
                            .w_full()
                            .color(t.text)
                            .placeholder("Try speaking a sentence here…", t.faint)
                            .on_edit(|s: &mut AppState| &mut s.setup_wizard.try_text),
                    ),
            ),
    )
}
