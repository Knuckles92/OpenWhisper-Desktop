//! Full-parity modal dialogs: History Calendar, History Export, Log Review & Redaction,
//! App Update, Meeting Setup, Cleanup Profile Editor, Automation Action Editor, Interactive
//! Hotkey Capture, and Remote Host Pairing.

use crate::app_models::{
    ActionEditorState, HistoryExportState, LogReviewUiState, ProfileEditorState,
};
use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, divider, modal_shell, pill_button, scroll_area, section_label,
    single_line_input, switch,
};
use chrono::{Datelike as _, NaiveDate};
use ow_ai::text::profiles::CleanupProfile;
use ow_app::controller::{AutomationActionInput, UiAppSettingsPatch};
use rune::{Color, El, TextEdit, Tx, col, el, icon, row, text, text_input};
use std::collections::HashMap;

// -----------------------------------------------------------------------------
// 1. History Calendar Filter Modal
// -----------------------------------------------------------------------------

#[must_use]
pub fn history_calendar_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(cal) = s.history_calendar else {
        return el();
    };
    let mut counts: HashMap<(i32, u32, u32), usize> = HashMap::new();
    for entry in &s.history {
        if entry.created_at.len() >= 10
            && let Ok(d) = NaiveDate::parse_from_str(&entry.created_at[..10], "%Y-%m-%d")
        {
            *counts.entry((d.year(), d.month(), d.day())).or_insert(0) += 1;
        }
    }

    let first = NaiveDate::from_ymd_opt(cal.year, cal.month, 1)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2026, 1, 1).expect("valid date"));
    let first_wd = first.weekday().num_days_from_sunday();
    let days_in_month = (1..=31)
        .rev()
        .find(|&d| NaiveDate::from_ymd_opt(cal.year, cal.month, d).is_some())
        .unwrap_or(30);

    let month_name = match cal.month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        _ => "December",
    };

    let nav_row = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(
            pill_button(t, "cal-prev", "Prev", Some(&icons::CHEVRON_LEFT), false).on_press(
                |s: &mut AppState| {
                    if let Some(c) = &mut s.history_calendar {
                        if c.month == 1 {
                            c.year -= 1;
                            c.month = 12;
                        } else {
                            c.month -= 1;
                        }
                    }
                },
            ),
        )
        .child(
            text(format!("{month_name} {}", cal.year))
                .font(font(16.0, 650.0))
                .color(t.text),
        )
        .child(
            pill_button(t, "cal-next", "Next", Some(&icons::CHEVRON_RIGHT), false).on_press(
                |s: &mut AppState| {
                    if let Some(c) = &mut s.history_calendar {
                        if c.month == 12 {
                            c.year += 1;
                            c.month = 1;
                        } else {
                            c.month += 1;
                        }
                    }
                },
            ),
        );

    let mut wd_row = row().w_full().gap(6.0);
    for wd in ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] {
        wd_row = wd_row.child(
            el().grow(1.0)
                .h(24.0)
                .center()
                .child(text(wd).font(font(11.0, 650.0)).color(t.faint)),
        );
    }

    let mut grid = col().w_full().gap(6.0);
    let mut day_cursor: i32 = 1 - (first_wd as i32);
    for week in 0..6 {
        if day_cursor > days_in_month as i32 {
            break;
        }
        let mut r = row().key(format!("cal-wk-{week}")).w_full().gap(6.0);
        for _ in 0..7 {
            if day_cursor < 1 || day_cursor > days_in_month as i32 {
                r = r.child(el().grow(1.0).h(48.0));
            } else {
                let d = day_cursor as u32;
                let key_tuple = (cal.year, cal.month, d);
                let count = counts.get(&key_tuple).copied().unwrap_or(0);
                let selected = s.history_day_filter == Some(key_tuple);
                r = r.child(
                    col()
                        .key(format!("cal-d-{d}"))
                        .role("button")
                        .label(format!("{month_name} {d}, {} recordings", count))
                        .focusable(true)
                        .grow(1.0)
                        .h(48.0)
                        .center()
                        .gap(3.0)
                        .radius(9.0)
                        .fill(if selected {
                            t.accent
                        } else if count > 0 {
                            t.tint
                        } else {
                            t.field
                        })
                        .border(
                            1.0,
                            if selected {
                                t.accent_soft
                            } else if count > 0 {
                                t.accent.alpha(0.45)
                            } else {
                                t.border
                            },
                        )
                        .hover_fill(if selected { t.accent } else { t.hover })
                        .on_press(move |s: &mut AppState| {
                            s.history_day_filter = Some(key_tuple);
                            s.history_open = true;
                            s.history_calendar = None;
                        })
                        .child(
                            text(format!("{d}"))
                                .font(font(
                                    13.0,
                                    if count > 0 || selected { 650.0 } else { 450.0 },
                                ))
                                .color(if selected { Color::WHITE } else { t.text }),
                        )
                        .child(if count > 0 {
                            text(format!("{count}"))
                                .font(font(10.0, 650.0))
                                .color(if selected {
                                    Color::WHITE.alpha(0.9)
                                } else {
                                    t.accent_soft
                                })
                        } else {
                            el().h(10.0)
                        }),
                );
            }
            day_cursor += 1;
        }
        grid = grid.child(r);
    }

    let body = col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .child(nav_row)
        .child(wd_row)
        .child(grid)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    text("Select any day to filter your History drawer.")
                        .font(font(12.0, 420.0))
                        .color(t.muted),
                )
                .child(
                    pill_button(t, "cal-clear", "Clear Date Filter", None, false).on_press(
                        |s: &mut AppState| {
                            s.history_day_filter = None;
                            s.history_calendar = None;
                        },
                    ),
                ),
        );

    modal_shell(
        t,
        "history-calendar",
        "History Calendar",
        ((w - 64.0).min(540.0), (h - 64.0).min(500.0)),
        |s, _| s.history_calendar = None,
        body,
    )
}

// -----------------------------------------------------------------------------
// 2. History Export Modal
// -----------------------------------------------------------------------------

#[must_use]
pub fn history_export_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(exp) = &s.history_export else {
        return el();
    };
    let mut fmt_row = row().w_full().gap(8.0);
    for (val, lbl) in [
        ("markdown", "Markdown"),
        ("json", "JSON"),
        ("csv", "CSV"),
        ("txt", "Plain Text"),
    ] {
        let on = exp.format == val;
        fmt_row = fmt_row.child(
            pill_button(t, format!("exp-fmt-{val}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(e) = &mut s.history_export {
                        e.format = val.to_string();
                    }
                }),
        );
    }

    let matching_count = s
        .history
        .iter()
        .filter(|h| !exp.starred_only || h.starred)
        .count();

    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(14.0)
        .child(section_label(t, "EXPORT FORMAT"))
        .child(fmt_row)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("Starred entries only")
                                .font(font(13.0, 560.0))
                                .color(t.text),
                        )
                        .child(
                            text(format!("{matching_count} recording(s) will be exported"))
                                .font(font(11.5, 420.0))
                                .color(t.muted),
                        ),
                )
                .child(switch(
                    t,
                    "exp-starred",
                    "Starred entries only",
                    exp.starred_only,
                    |s, _| {
                        if let Some(e) = &mut s.history_export {
                            e.starred_only = !e.starred_only;
                        }
                    },
                )),
        )
        .child(
            pill_button(
                t,
                "exp-run",
                "Export & Copy to Clipboard",
                Some(&icons::DOWNLOAD),
                true,
            )
            .w_full()
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                let (fmt, starred_only) = s
                    .history_export
                    .as_ref()
                    .map(|e| (e.format.clone(), e.starred_only))
                    .unwrap_or_else(|| ("markdown".into(), false));
                let ids: Option<Vec<String>> = if starred_only {
                    Some(
                        s.history
                            .iter()
                            .filter(|h| h.starred)
                            .map(|h| h.id.clone())
                            .collect(),
                    )
                } else {
                    None
                };
                if let Some(b) = s.backend.clone() {
                    b.export_history(fmt, ids);
                } else {
                    let text_out = s
                        .history
                        .iter()
                        .filter(|h| !starred_only || h.starred)
                        .map(|h| format!("## {}\n{}\n", h.title, h.text))
                        .collect::<Vec<_>>()
                        .join("\n");
                    tx.copy(text_out.clone());
                    if let Some(e) = &mut s.history_export {
                        e.last_preview = Some(text_out);
                    }
                    s.toast("Export copied to clipboard", ToastTone::Success, tx);
                }
            }),
        );

    if let Some(preview) = &exp.last_preview {
        body = body.child(
            card(t).gap(6.0).child(section_label(t, "PREVIEW")).child(
                text(preview.clone())
                    .font(font(12.0, 420.0).lh(17.0))
                    .color(t.body)
                    .wrap()
                    .w_full()
                    .selectable(true),
            ),
        );
    }

    modal_shell(
        t,
        "history-export",
        "Export History",
        ((w - 64.0).min(560.0), (h - 64.0).min(460.0)),
        |s, _| s.history_export = None,
        scroll_area("exp-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 3. Log Review & Redaction Modal (`LogShare.tsx` / `log_review.rs` parity)
// -----------------------------------------------------------------------------

#[must_use]
pub fn log_review_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(lr) = &s.log_review else {
        return el();
    };
    let id = lr.review_id;
    let rn = lr.redact_names;
    let rp = lr.redact_paths;
    let rs = lr.redact_secrets;

    let toggles = row()
        .w_full()
        .gap(10.0)
        .child(
            pill_button(t, "lr-names", "Redact Names", Some(&icons::SHIELD), rn).on_press(
                move |s: &mut AppState| {
                    let next = !rn;
                    if let Some(b) = s.backend.clone() {
                        b.update_log_review(id, next, rp, rs);
                    } else if let Some(l) = &mut s.log_review {
                        l.redact_names = next;
                    }
                },
            ),
        )
        .child(
            pill_button(t, "lr-paths", "Redact Paths", Some(&icons::FOLDER), rp).on_press(
                move |s: &mut AppState| {
                    let next = !rp;
                    if let Some(b) = s.backend.clone() {
                        b.update_log_review(id, rn, next, rs);
                    } else if let Some(l) = &mut s.log_review {
                        l.redact_paths = next;
                    }
                },
            ),
        )
        .child(
            pill_button(t, "lr-secrets", "Redact Secrets", Some(&icons::KEY), rs).on_press(
                move |s: &mut AppState| {
                    let next = !rs;
                    if let Some(b) = s.backend.clone() {
                        b.update_log_review(id, rn, rp, next);
                    } else if let Some(l) = &mut s.log_review {
                        l.redact_secrets = next;
                    }
                },
            ),
        )
        .child(el().grow(1.0))
        .child(badge(
            format!("{} lines · {} redacted", lr.line_count, lr.redacted_count),
            t.green_text,
            t.green_wash,
        ));

    let body = col()
        .w_full()
        .h_full()
        .padding(18.0)
        .gap(12.0)
        .child(
            text("Review exactly what will be shared. Personal names, local directories, and API tokens are scrubbed before copying or saving.")
                .font(font(12.5, 430.0).lh(18.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(toggles)
        .child(
            scroll_area(
                "lr-preview-scroll",
                col().w_full().padding(12.0).child(
                    text(lr.preview_text.clone())
                        .font(font(11.5, 420.0).lh(17.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
            )
            .grow(1.0)
            .min_h(0.0)
            .radius(10.0)
            .fill(t.field)
            .border(1.0, t.border),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "lr-copy",
                        "Copy Redacted Logs",
                        Some(&icons::COPY),
                        true,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.clone() {
                            b.finish_log_review(id, false);
                        } else {
                            let preview = s
                                .log_review
                                .as_ref()
                                .map(|l| l.preview_text.clone())
                                .unwrap_or_default();
                            s.copy_text("lr-copy", preview, tx);
                        }
                    }),
                )
                .child(
                    pill_button(t, "lr-save", "Save Log File…", Some(&icons::SAVE), false)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.finish_log_review(id, true);
                            } else {
                                s.toast("Saved openwhisper-reviewed.log", ToastTone::Success, tx);
                            }
                        }),
                )
                .child(el().grow(1.0))
                .child(
                    pill_button(t, "lr-done", "Close", None, false).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.close_log_review(id);
                            }
                            s.log_review = None;
                        },
                    ),
                ),
        );

    modal_shell(
        t,
        "log-review-modal",
        "Review & Share Diagnostic Logs",
        ((w - 56.0).min(820.0), (h - 56.0).min(600.0)),
        |s, _| {
            if let Some(lr) = s.log_review.take()
                && let Some(b) = s.backend.clone()
            {
                b.close_log_review(lr.review_id);
            }
        },
        body,
    )
}

// -----------------------------------------------------------------------------
// 4. App Update Modal
// -----------------------------------------------------------------------------

#[must_use]
pub fn app_update_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let outcome = s.update_outcome.as_ref();
    let current = outcome
        .map(|u| u.current_version.clone())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").into());
    let latest = outcome
        .map(|u| u.latest_version.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| current.clone());
    let available = outcome.is_some_and(|u| u.update_available);
    let notes = outcome
        .map(|u| u.release_notes.clone())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "You are running the latest OpenWhisper Rune build.".into());
    let dl_url = outcome
        .and_then(|u| u.download_url.clone())
        .unwrap_or_default();
    let sha = outcome.and_then(|u| u.sha256.clone()).unwrap_or_default();

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(3.0)
                        .child(
                            text(if available {
                                format!("OpenWhisper {latest} is available")
                            } else {
                                "OpenWhisper is up to date".into()
                            })
                            .font(font(16.0, 650.0))
                            .color(t.text),
                        )
                        .child(
                            text(format!("Installed version: v{current}"))
                                .font(font(12.5, 430.0))
                                .color(t.muted),
                        ),
                )
                .child(badge(
                    if available { "Update Ready" } else { "Current" },
                    if available {
                        t.green_text
                    } else {
                        t.accent_soft
                    },
                    if available { t.green_wash } else { t.tint },
                )),
        )
        .child(
            card(t)
                .gap(8.0)
                .child(section_label(t, "RELEASE NOTES"))
                .child(
                    text(notes)
                        .font(font(13.0, 420.0).lh(19.5))
                        .color(t.body)
                        .wrap()
                        .w_full(),
                ),
        );

    if s.update_modal.downloading || s.update_modal.progress_pct > 0 {
        let frac = (f32::from(s.update_modal.progress_pct) / 100.0).clamp(0.0, 1.0);
        body = body.child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(format!(
                        "Downloading update… {}%",
                        s.update_modal.progress_pct
                    ))
                    .font(font(12.0, 600.0))
                    .color(t.accent_soft),
                )
                .child(
                    row()
                        .w_full()
                        .h(8.0)
                        .radius(4.0)
                        .fill(t.field)
                        .child(
                            el().key("upd-prog-fill")
                                .grow(frac.max(0.001))
                                .h(8.0)
                                .radius(4.0)
                                .fill(t.accent),
                        )
                        .child(
                            el().key("upd-prog-rem")
                                .grow((1.0 - frac).max(0.001))
                                .h(8.0),
                        ),
                ),
        );
    }

    if let Some(msg) = &s.update_modal.status_message {
        body = body.child(text(msg.clone()).font(font(12.0, 500.0)).color(t.muted));
    }

    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .child(
                pill_button(t, "upd-check", "Check Again", Some(&icons::REFRESH), false).on_press(
                    |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            s.update_checking = true;
                            b.check_for_updates();
                        }
                    },
                ),
            )
            .child(el().grow(1.0))
            .child(if available && !dl_url.is_empty() {
                let target_ver = latest.clone();
                pill_button(
                    t,
                    "upd-install",
                    if s.update_modal.downloading {
                        "Downloading…"
                    } else {
                        "Download & Install"
                    },
                    Some(&icons::DOWNLOAD),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        s.update_modal.downloading = true;
                        b.download_and_apply_update(
                            dl_url.clone(),
                            sha.clone(),
                            target_ver.clone(),
                        );
                    }
                })
            } else {
                pill_button(t, "upd-close-btn", "Done", Some(&icons::CHECK), true)
                    .on_press(|s: &mut AppState| s.update_modal.open = false)
            }),
    );

    modal_shell(
        t,
        "app-update-modal",
        "Software Updates",
        ((w - 64.0).min(560.0), (h - 64.0).min(460.0)),
        |s, _| s.update_modal.open = false,
        scroll_area("upd-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 5. Meeting Setup Modal
// -----------------------------------------------------------------------------

#[must_use]
pub fn meeting_setup_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text("Verify dual-channel audio capture and live intelligence before starting your meeting.")
                .font(font(13.0, 430.0).lh(19.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            card(t)
                .gap(10.0)
                .child(section_label(t, "CAPTURE CHECKLIST"))
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(text("Microphone Input").font(font(13.0, 560.0)).color(t.text))
                        .child(badge("Ready", t.green_text, t.green_wash)),
                )
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text("System Audio Loopback (WASAPI)")
                                .font(font(13.0, 560.0))
                                .color(t.text),
                        )
                        .child(badge("Available", t.green_text, t.green_wash)),
                )
                .child(divider(t))
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(text("Automatic Meeting Notes").font(font(13.0, 540.0)).color(t.text))
                        .child(switch(
                            t,
                            "mset-notes",
                            "Automatic Meeting Notes",
                            s.settings.meeting_auto_notes,
                            |s, _| {
                                let v = !s.settings.meeting_auto_notes;
                                s.dispatch_patch_settings(UiAppSettingsPatch {
                                    meeting_auto_notes: Some(v),
                                    ..Default::default()
                                });
                            },
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text("Live Insights & Q&A")
                                .font(font(13.0, 540.0))
                                .color(t.text),
                        )
                        .child(switch(
                            t,
                            "mset-insights",
                            "Live Insights & Q&A",
                            s.settings.meeting_insights_enabled,
                            |s, _| {
                                let v = !s.settings.meeting_insights_enabled;
                                s.dispatch_patch_settings(UiAppSettingsPatch {
                                    meeting_insights_enabled: Some(v),
                                    ..Default::default()
                                });
                            },
                        )),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "mset-cancel", "Close", None, false)
                        .on_press(|s: &mut AppState| s.meeting_extra.setup_open = false),
                )
                .child(
                    pill_button(t, "mset-start", "Start Meeting Now", Some(&icons::PLAY), true)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.meeting_extra.setup_open = false;
                            let title = s.meeting_title_input.text.trim().to_string();
                            let ins = s.settings.meeting_insights_enabled;
                            if let Some(b) = s.backend.clone() {
                                b.start_meeting(title, ins);
                            } else {
                                s.meeting_recording = true;
                                s.toast("Meeting recording started", ToastTone::Success, tx);
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "meeting-setup-modal",
        "Meeting Audio & Intelligence Setup",
        ((w - 64.0).min(560.0), (h - 64.0).min(450.0)),
        |s, _| s.meeting_extra.setup_open = false,
        body,
    )
}

// -----------------------------------------------------------------------------
// 6. Cleanup Profile Editor Modal (`ProfileFields.tsx` parity)
// -----------------------------------------------------------------------------

#[must_use]
pub fn profile_editor_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(ed) = &s.profile_editor else {
        return el();
    };
    let editing_existing = ed.editing_id.is_some();
    let del_id = ed.editing_id.clone();

    let mut color_row = row().w_full().gap(8.0);
    for (name, c) in [
        ("green", t.green),
        ("amber", t.amber),
        ("purple", t.purple),
        ("blue", t.accent),
        ("red", t.red),
    ] {
        let on = ed.color == name;
        color_row = color_row.child(
            el().key(format!("prof-col-{name}"))
                .role("radio")
                .label(name)
                .checked(on)
                .focusable(true)
                .size(26.0, 26.0)
                .radius(13.0)
                .fill(c)
                .border(
                    if on { 2.5 } else { 1.0 },
                    if on { Color::WHITE } else { t.border },
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(p) = &mut s.profile_editor {
                        p.color = name.to_string();
                    }
                }),
        );
    }

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(section_label(t, "PROFILE NAME"))
        .child(single_line_input(
            t,
            "prof-ed-name",
            "e.g. Executive Summary, PR Review…",
            &ed.name,
            |s| &mut s.profile_editor.as_mut().expect("profile editor").name,
        ))
        .child(section_label(t, "AI INSTRUCTIONS"))
        .child(
            el().w_full()
                .h(120.0)
                .padding(10.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text_input(&ed.instructions, font(13.0, 420.0).lh(19.0))
                        .key("prof-ed-inst")
                        .label("Profile AI instructions")
                        .w_full()
                        .color(t.text)
                        .placeholder(
                            "Describe how the AI should rewrite your dictated text…",
                            t.faint,
                        )
                        .on_edit(|s: &mut AppState| {
                            &mut s
                                .profile_editor
                                .as_mut()
                                .expect("profile editor")
                                .instructions
                        }),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .gap(6.0)
                        .child(section_label(t, "DEDICATED HOTKEY (OPTIONAL)"))
                        .child(single_line_input(
                            t,
                            "prof-ed-hotkey",
                            "e.g. Ctrl+Alt+E",
                            &ed.hotkey,
                            |s| &mut s.profile_editor.as_mut().expect("profile editor").hotkey,
                        )),
                )
                .child(
                    col()
                        .gap(6.0)
                        .child(section_label(t, "ACCENT COLOR"))
                        .child(color_row),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Apply learned dictionary & cleanup rules")
                        .font(font(13.0, 520.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "prof-ed-rules",
                    "Apply learned rules",
                    ed.use_learned_rules,
                    |s, _| {
                        if let Some(p) = &mut s.profile_editor {
                            p.use_learned_rules = !p.use_learned_rules;
                        }
                    },
                )),
        )
        .child(divider(t))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(if let Some(id) = del_id {
                    danger_button(t, "prof-ed-del", "Delete", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.delete_cleanup_profile(id.clone());
                            } else {
                                s.profiles.retain(|p| p.id != id);
                            }
                            s.profile_editor = None;
                        },
                    )
                } else {
                    el()
                })
                .child(el().grow(1.0))
                .child(
                    pill_button(t, "prof-ed-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.profile_editor = None),
                )
                .child(
                    pill_button(t, "prof-ed-save", "Save Profile", Some(&icons::SAVE), true)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            let Some(ed) = s.profile_editor.take() else {
                                return;
                            };
                            let name = ed.name.text.trim().to_string();
                            if name.is_empty() {
                                s.profile_editor = Some(ed);
                                s.toast("Profile name is required", ToastTone::Warning, tx);
                                return;
                            }
                            let id = ed.editing_id.unwrap_or_else(|| {
                                name.to_ascii_lowercase()
                                    .chars()
                                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                                    .collect()
                            });
                            let profile = CleanupProfile {
                                id: id.clone(),
                                name,
                                instructions: ed.instructions.text.trim().to_string(),
                                hotkey: ed.hotkey.text.trim().to_string(),
                                use_learned_rules: ed.use_learned_rules,
                                targets: ed.targets,
                                color: ed.color,
                                icon: ed.icon,
                            };
                            if let Some(b) = s.backend.clone() {
                                b.save_cleanup_profile(profile);
                            } else {
                                s.profiles.retain(|p| p.id != id);
                                s.profiles.push(profile);
                                s.toast("Profile saved", ToastTone::Success, tx);
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "profile-editor-modal",
        if editing_existing {
            "Edit Cleanup Profile"
        } else {
            "New Cleanup Profile"
        },
        ((w - 64.0).min(600.0), (h - 64.0).min(520.0)),
        |s, _| s.profile_editor = None,
        scroll_area("prof-ed-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 7. Automation Action Editor Modal (`ActionsPage.tsx` parity)
// -----------------------------------------------------------------------------

#[must_use]
pub fn action_editor_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(ed) = &s.action_editor else {
        return el();
    };
    let editing_id = ed.editing_id.clone();

    let mut kind_row = row().w_full().gap(6.0);
    for (val, lbl) in [
        ("webhook", "Webhook"),
        ("run_program", "Program"),
        ("open_url", "Open URL"),
        ("agent", "AI Agent"),
        ("copy", "Copy"),
    ] {
        let on = ed.kind == val;
        kind_row = kind_row.child(
            pill_button(t, format!("act-kind-{val}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(a) = &mut s.action_editor {
                        a.kind = val.to_string();
                    }
                }),
        );
    }

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(section_label(t, "ACTION NAME"))
        .child(single_line_input(
            t,
            "act-ed-name",
            "e.g. Create Linear Issue",
            &ed.name,
            |s| &mut s.action_editor.as_mut().expect("action editor").name,
        ))
        .child(section_label(t, "ACTION TYPE"))
        .child(kind_row)
        .child(section_label(t, "TARGET URL / COMMAND / AGENT"))
        .child(single_line_input(
            t,
            "act-ed-target",
            "https://… or CLI command",
            &ed.target,
            |s| &mut s.action_editor.as_mut().expect("action editor").target,
        ))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .gap(6.0)
                        .child(section_label(t, "VOICE TRIGGER PHRASE"))
                        .child(single_line_input(
                            t,
                            "act-ed-voice",
                            "e.g. file a bug",
                            &ed.prompt,
                            |s| &mut s.action_editor.as_mut().expect("action editor").prompt,
                        )),
                )
                .child(
                    col()
                        .grow(1.0)
                        .gap(6.0)
                        .child(section_label(t, "HOTKEY (OPTIONAL)"))
                        .child(single_line_input(
                            t,
                            "act-ed-hotkey",
                            "e.g. Ctrl+Alt+L",
                            &ed.hotkey,
                            |s| &mut s.action_editor.as_mut().expect("action editor").hotkey,
                        )),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text("Enabled").font(font(13.0, 540.0)).color(t.text))
                .child(switch(t, "act-ed-en", "Enabled", ed.enabled, |s, _| {
                    if let Some(a) = &mut s.action_editor {
                        a.enabled = !a.enabled;
                    }
                })),
        );

    if let Some(res) = &ed.last_test_result {
        body = body.child(
            row()
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.4))
                .child(
                    text(res.clone())
                        .font(font(12.0, 500.0))
                        .color(t.text)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    body = body.child(divider(t)).child(
        row()
            .w_full()
            .gap(8.0)
            .child(if let Some(tid) = editing_id.clone() {
                pill_button(t, "act-ed-test", "Test Action", Some(&icons::ZAP), false).on_press(
                    move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(b) = s.backend.clone() {
                            b.test_automation_action(tid.clone());
                        } else if let Some(a) = &mut s.action_editor {
                            a.last_test_result = Some("Test succeeded (HTTP 200 OK)".into());
                            s.toast("Action test succeeded", ToastTone::Success, tx);
                        }
                    },
                )
            } else {
                el()
            })
            .child(el().grow(1.0))
            .child(
                pill_button(t, "act-ed-cancel", "Cancel", None, false)
                    .on_press(|s: &mut AppState| s.action_editor = None),
            )
            .child(
                pill_button(t, "act-ed-save", "Save Action", Some(&icons::SAVE), true).on_press(
                    |s: &mut AppState, tx: &mut Tx| {
                        let Some(ed) = s.action_editor.take() else {
                            return;
                        };
                        let name = ed.name.text.trim().to_string();
                        if name.is_empty() {
                            s.action_editor = Some(ed);
                            s.toast("Action name is required", ToastTone::Warning, tx);
                            return;
                        }
                        let hotkey_str = ed.hotkey.text.trim().to_string();
                        let input = AutomationActionInput {
                            id: ed.editing_id.clone(),
                            name: name.clone(),
                            kind: ed.kind.clone(),
                            target: ed.target.text.trim().to_string(),
                            voice_trigger: ed.prompt.text.trim().to_string(),
                            hotkey: (!hotkey_str.is_empty()).then_some(hotkey_str.clone()),
                            require_confirmation: true,
                            enabled: ed.enabled,
                        };
                        if let Some(b) = s.backend.clone() {
                            b.upsert_automation_action(input);
                        } else {
                            let id = ed.editing_id.unwrap_or_else(|| {
                                format!("act-{}", s.automation_actions.len() + 1)
                            });
                            s.automation_actions.retain(|a| a.id != id);
                            s.automation_actions
                                .push(ow_app::controller::AutomationActionItem {
                                    id,
                                    name,
                                    kind: ed.kind,
                                    target: ed.target.text.trim().to_string(),
                                    voice_trigger: ed.prompt.text.trim().to_string(),
                                    hotkey: (!hotkey_str.is_empty()).then_some(hotkey_str),
                                    require_confirmation: true,
                                    enabled: ed.enabled,
                                    saved: None,
                                });
                            s.toast("Automation action saved", ToastTone::Success, tx);
                        }
                    },
                ),
            ),
    );

    modal_shell(
        t,
        "action-editor-modal",
        if editing_id.is_some() {
            "Edit Automation Action"
        } else {
            "New Automation Action"
        },
        ((w - 64.0).min(600.0), (h - 64.0).min(520.0)),
        |s, _| s.action_editor = None,
        scroll_area("act-ed-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 8. Interactive Hotkey Capture Modal (`HotkeyCaptureInput.tsx` parity)
// -----------------------------------------------------------------------------

#[must_use]
pub fn hotkey_capture_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(hk) = &s.hotkey_capture else {
        return el();
    };
    let field_key = hk.field_key.clone();
    let cand = hk.candidate.clone();
    let conflict = hk.conflict.clone();

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Press any key combination on your keyboard to bind \"{}\".",
                hk.field_label
            ))
            .font(font(13.0, 440.0))
            .color(t.muted)
            .wrap()
            .w_full(),
        )
        .child(
            col()
                .w_full()
                .py(22.0)
                .center()
                .radius(12.0)
                .fill(t.field)
                .border(2.0, t.accent_soft)
                .child(
                    text(if cand.is_empty() {
                        "Listening for shortcut…".to_string()
                    } else {
                        cand.clone()
                    })
                    .font(font(22.0, 700.0))
                    .color(if cand.is_empty() {
                        t.faint
                    } else {
                        t.accent_soft
                    }),
                ),
        );

    if let Some(res) = &conflict {
        for item in &res.conflicts {
            let err = item.severity == "error";
            body = body.child(
                row()
                    .w_full()
                    .padding(10.0)
                    .gap(8.0)
                    .center_y()
                    .radius(9.0)
                    .fill(if err { t.red_wash } else { t.amber_wash })
                    .border(
                        1.0,
                        if err {
                            t.red.alpha(0.5)
                        } else {
                            t.amber.alpha(0.5)
                        },
                    )
                    .child(icon(&icons::WARNING, 15.0).color(if err { t.red } else { t.amber }))
                    .child(
                        text(item.message.clone())
                            .font(font(12.0, 500.0))
                            .color(if err { t.red_text } else { t.amber_text })
                            .wrap()
                            .grow(1.0),
                    ),
            );
        }
    }

    let valid = conflict.as_ref().is_none_or(|c| c.valid) && !cand.is_empty();
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .child(
                pill_button(t, "hk-clear", "Clear Shortcut", None, false).on_press(
                    move |s: &mut AppState| {
                        apply_captured_hotkey(s, &field_key, String::new());
                        s.close_hotkey_capture();
                    },
                ),
            )
            .child(el().grow(1.0))
            .child(
                pill_button(t, "hk-cancel", "Cancel", None, false)
                    .on_press(|s: &mut AppState| s.close_hotkey_capture()),
            )
            .child({
                let fk = hk.field_key.clone();
                let val = cand.clone();
                pill_button(t, "hk-save", "Save Shortcut", Some(&icons::CHECK), valid).on_press(
                    move |s: &mut AppState, tx: &mut Tx| {
                        if !valid {
                            s.toast(
                                "Choose a valid non-conflicting shortcut",
                                ToastTone::Warning,
                                tx,
                            );
                            return;
                        }
                        apply_captured_hotkey(s, &fk, val.clone());
                        s.close_hotkey_capture();
                        s.toast(format!("Shortcut updated to {val}"), ToastTone::Success, tx);
                    },
                )
            }),
    );

    modal_shell(
        t,
        "hotkey-capture-modal",
        "Record Global Hotkey",
        ((w - 64.0).min(500.0), (h - 64.0).min(360.0)),
        |s, _| s.close_hotkey_capture(),
        body,
    )
}

fn apply_captured_hotkey(s: &mut AppState, field_key: &str, value: String) {
    let mut patch = UiAppSettingsPatch::default();
    match field_key {
        "recordToggleHotkey" => {
            s.settings.record_toggle_hotkey = value.clone();
            patch.record_toggle_hotkey = Some(value);
        }
        "commandModeHotkey" => {
            s.settings.command_mode_hotkey = value.clone();
            patch.command_mode_hotkey = Some(value);
        }
        "meetingToggleHotkey" => {
            s.settings.meeting_toggle_hotkey = value.clone();
            patch.meeting_toggle_hotkey = Some(value);
        }
        "walkthroughHotkey" => {
            s.settings.walkthrough_hotkey = value.clone();
            patch.walkthrough_hotkey = Some(value);
        }
        "screenshotHotkey" => {
            s.settings.screenshot_hotkey = value.clone();
            patch.screenshot_hotkey = Some(value);
        }
        "pasteWalkthroughHotkey" => {
            s.settings.paste_walkthrough_hotkey = value.clone();
            patch.paste_walkthrough_hotkey = Some(value);
        }
        "scratchpadHotkey" => {
            s.settings.scratchpad_hotkey = value.clone();
            patch.scratchpad_hotkey = Some(value);
        }
        _ => return,
    }
    s.dispatch_patch_settings(patch);
}

/// Construct a default `ProfileEditorState` populated from an existing profile.
#[must_use]
pub fn edit_profile_state(p: &CleanupProfile) -> ProfileEditorState {
    ProfileEditorState {
        editing_id: Some(p.id.clone()),
        name: TextEdit::new(&p.name),
        instructions: TextEdit::new(&p.instructions),
        hotkey: TextEdit::new(&p.hotkey),
        targets: p.targets.clone(),
        color: if p.color.is_empty() {
            "blue".into()
        } else {
            p.color.clone()
        },
        icon: if p.icon.is_empty() {
            "wand".into()
        } else {
            p.icon.clone()
        },
        use_learned_rules: p.use_learned_rules,
    }
}

/// Construct an `ActionEditorState` populated from an existing saved action.
#[must_use]
pub fn edit_action_state(a: &ow_app::controller::AutomationActionItem) -> ActionEditorState {
    ActionEditorState {
        editing_id: Some(a.id.clone()),
        name: TextEdit::new(&a.name),
        kind: a.kind.clone(),
        hotkey: TextEdit::new(a.hotkey.as_deref().unwrap_or("")),
        target: TextEdit::new(&a.target),
        prompt: TextEdit::new(&a.voice_trigger),
        enabled: a.enabled,
        last_test_result: None,
    }
}

/// Default sample Log Review state for offline `--demo` / `--snap` inspection.
#[must_use]
pub fn sample_log_review() -> LogReviewUiState {
    LogReviewUiState {
        review_id: 1,
        include_crash: true,
        redact_names: true,
        redact_paths: true,
        redact_secrets: true,
        preview_text: "2026-12-29 14:02:11 INFO  ow_app::bootstrap - OpenWhisper Rune ready\n\
2026-12-29 14:02:11 INFO  ow_engine::nemo - Loaded Parakeet TDT 0.6B v3 on GPU (RTX 2060)\n\
2026-12-29 14:05:18 INFO  ow_app::dictation - Recording saved in <DATA_DIR>/audio/rec_042.wav\n\
2026-12-29 14:05:19 INFO  ow_ai::cleanup - Cleanup completed via <REDACTED_KEY> (212 ms)\n\
2026-12-29 14:12:04 INFO  ow_walkthrough - Exported walkthrough W-007 for <USER>"
            .into(),
        line_count: 5,
        redacted_count: 3,
        saved_filename: None,
    }
}

/// Default HistoryExportState constructor.
#[must_use]
pub fn default_export_state() -> HistoryExportState {
    HistoryExportState::default()
}
