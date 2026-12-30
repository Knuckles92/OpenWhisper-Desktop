//! Slide-over History sidebar with real FTS5 search, source/star filters, and full
//! Transcript Viewer modal (Cleaned vs Raw tabs, inline audio playback, title/notes editing,
//! star toggle, retry, copy, and delete).

use crate::app_models::HistoryCalendarState;
use crate::icons;
use crate::pages::extra_modals::default_export_state;
use crate::shell::HISTORY_WIDTH;
use crate::state::AppState;
use crate::theme::{Theme, font};
use crate::widgets::{
    audio_player_bar, badge, danger_button, divider, empty_state, fmt_duration_ms, icon_button,
    modal_shell, pill_button, ref_chip, scroll_area, search_field, short_timestamp,
    single_line_input,
};
use chrono::Datelike as _;
use ow_app::controller::{UiHistoryEntry, UiHistoryEntryPatch};
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};

#[must_use]
pub fn edge_tab(t: &Theme) -> El {
    row()
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .center_y()
        .child(
            el().key("history-edge-open")
                .role("button")
                .label("Open History")
                .focusable(true)
                .size(22.0, 82.0)
                .center()
                .radius(8.0)
                .fill(t.surface)
                .border(1.0, t.border)
                .hover_fill(t.hover)
                .on_press(|s: &mut AppState| s.history_open = true)
                .child(icon(&icons::CHEVRON_LEFT, 14.0).color(t.muted)),
        )
}

#[must_use]
pub fn sidebar(s: &AppState, t: &Theme) -> El {
    let header = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(text("History").font(font(16.0, 650.0)).color(t.text))
                .child(badge(format!("{}", s.history.len()), t.muted, t.surface)),
        )
        .child(
            row()
                .gap(4.0)
                .child(
                    icon_button(
                        t,
                        "hist-star-filter",
                        "Toggle starred only",
                        &icons::STAR,
                        if s.history_starred_only {
                            t.amber_text
                        } else {
                            t.muted
                        },
                        28.0,
                    )
                    .on_press(|s: &mut AppState| {
                        s.history_starred_only = !s.history_starred_only;
                        if let Some(b) = s.backend.clone() {
                            b.query_history(
                                s.history_query.text.clone(),
                                s.history_starred_only,
                                s.history_source_filter.clone(),
                            );
                        }
                    }),
                )
                .child(
                    icon_button(
                        t,
                        "hist-calendar-btn",
                        "Filter by calendar date",
                        &icons::CALENDAR,
                        if s.history_day_filter.is_some() {
                            t.accent_soft
                        } else {
                            t.muted
                        },
                        28.0,
                    )
                    .on_press(|s: &mut AppState| {
                        let today = chrono::Utc::now().date_naive();
                        s.history_calendar = Some(HistoryCalendarState {
                            year: today.year(),
                            month: today.month(),
                            selected_day: s.history_day_filter,
                        });
                    }),
                )
                .child(
                    icon_button(
                        t,
                        "hist-export-btn",
                        "Export history",
                        &icons::DOWNLOAD,
                        t.muted,
                        28.0,
                    )
                    .on_press(|s: &mut AppState| {
                        s.history_export = Some(default_export_state());
                    }),
                )
                .child(
                    icon_button(t, "hist-close", "Close History", &icons::X, t.muted, 28.0)
                        .on_press(|s: &mut AppState| s.history_open = false),
                ),
        );

    let search = search_field(
        t,
        "history-search-input",
        "Search transcripts (FTS5)…",
        &s.history_query,
        |s| &mut s.history_query,
        Some(|s, _| {
            s.history_query = TextEdit::new("");
            s.history_last_query.clear();
            if let Some(b) = s.backend.clone() {
                b.query_history(
                    String::new(),
                    s.history_starred_only,
                    s.history_source_filter.clone(),
                );
            }
        }),
    );

    let mut filter_bar = row().w_full().gap(6.0);
    for (label, value) in [
        ("All", None),
        ("Dictation", Some("dictation")),
        ("Meeting", Some("meeting")),
        ("Upload", Some("upload")),
    ] {
        let on = s.history_source_filter.as_deref() == value;
        let val_owned = value.map(str::to_string);
        filter_bar = filter_bar.child(
            row()
                .key(format!("hist-filter-{label}"))
                .role("button")
                .label(format!("Filter {label}"))
                .focusable(true)
                .h(26.0)
                .px(9.0)
                .center()
                .radius(7.0)
                .fill(if on { t.tint } else { t.surface })
                .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                .hover_fill(if on { t.tint } else { t.hover })
                .on_press(move |s: &mut AppState| {
                    s.history_source_filter = val_owned.clone();
                    if let Some(b) = s.backend.clone() {
                        b.query_history(
                            s.history_query.text.clone(),
                            s.history_starred_only,
                            s.history_source_filter.clone(),
                        );
                    }
                })
                .child(
                    text(label)
                        .font(font(11.5, if on { 600.0 } else { 480.0 }))
                        .color(if on { t.accent_soft } else { t.muted }),
                ),
        );
    }

    let q_lower = s.history_query.text.trim().to_ascii_lowercase();
    let visible: Vec<&UiHistoryEntry> = s
        .history
        .iter()
        .filter(|e| {
            if s.history_starred_only && !e.starred {
                return false;
            }
            if let Some(src) = &s.history_source_filter
                && !e.source.eq_ignore_ascii_case(src)
            {
                return false;
            }
            if let Some((fy, fm, fd)) = s.history_day_filter {
                let prefix = format!("{fy:04}-{fm:02}-{fd:02}");
                if !e.created_at.starts_with(&prefix) {
                    return false;
                }
            }
            if s.backend.is_none() && !q_lower.is_empty() {
                return e.text.to_ascii_lowercase().contains(&q_lower)
                    || e.title.to_ascii_lowercase().contains(&q_lower);
            }
            true
        })
        .collect();

    let mut list = col().w_full().px(10.0).pb(16.0).gap(6.0);
    if visible.is_empty() {
        list = list.child(empty_state(
            t,
            &icons::SEARCH,
            "No matching recordings",
            "Try clearing your search or filter to see all saved transcripts.",
        ));
    } else {
        for entry in visible {
            list = list.child(history_row(s, t, entry));
        }
    }

    col()
        .key("history-sidebar")
        .role("complementary")
        .label("History")
        .w(HISTORY_WIDTH)
        .h_full()
        .fill(t.rail)
        .child(
            el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(1.0)
                .fill(t.border),
        )
        .child(
            col()
                .w_full()
                .px(14.0)
                .pt(14.0)
                .pb(10.0)
                .gap(10.0)
                .child(header)
                .child(search)
                .child(filter_bar),
        )
        .child(divider(t))
        .child(
            col()
                .key("history-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list.pt(10.0)),
        )
}

fn history_row(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let id = entry.id.clone();
    let copy_key = format!("hist-copy-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let open_entry = entry.clone();
    let copy_text = entry.text.clone();
    let star_id = entry.id.clone();
    let starred = entry.starred;

    let mut top = row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(6.0)
        .child(
            text(if entry.title.trim().is_empty() {
                "Untitled recording".to_string()
            } else {
                entry.title.clone()
            })
            .font(font(13.0, 600.0))
            .color(t.text)
            .truncate()
            .grow(1.0),
        )
        .child(
            text(short_timestamp(&entry.created_at))
                .font(font(11.0, 400.0))
                .color(t.faint),
        );

    if let Some(r) = &entry.reference {
        top = top.child(ref_chip(s, t, &format!("hrow-{id}"), r));
    }

    let snippet: String = entry.text.replace('\n', " ").chars().take(120).collect();

    col()
        .key(format!("hist-row-{id}"))
        .role("button")
        .label(format!("Open {}", entry.title))
        .focusable(true)
        .w_full()
        .padding(11.0)
        .gap(6.0)
        .radius(11.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border)
        .hover_fill(t.hover)
        .on_press(move |s: &mut AppState| {
            s.editing_title = TextEdit::new(&open_entry.title);
            s.editing_notes = TextEdit::new(open_entry.annotations.as_deref().unwrap_or(""));
            s.editing_summary = TextEdit::new(open_entry.annotations.as_deref().unwrap_or(""));
            s.editing_tags = TextEdit::new(open_entry.tags.join(", "));
            s.viewing_raw_tab = false;
            s.viewing_entry = Some(open_entry.clone());
        })
        .child(top)
        .child(
            text(snippet)
                .font(font(12.2, 420.0).lh(17.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(format!(
                                "{} words · {}",
                                entry.word_count,
                                fmt_duration_ms(entry.duration_ms)
                            ))
                            .font(font(11.0, 450.0))
                            .color(t.faint),
                        )
                        .child(if entry.cleaned_up {
                            badge("AI", t.purple_text, t.purple_wash)
                        } else {
                            el()
                        }),
                )
                .child(
                    row()
                        .gap(2.0)
                        .child(
                            icon_button(
                                t,
                                format!("hist-star-{id}"),
                                if starred { "Unstar" } else { "Star" },
                                &icons::STAR,
                                if starred { t.amber_text } else { t.faint },
                                26.0,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.update_history_entry(
                                        star_id.clone(),
                                        UiHistoryEntryPatch {
                                            starred: Some(!starred),
                                            ..Default::default()
                                        },
                                    );
                                } else if let Some(h) =
                                    s.history.iter_mut().find(|h| h.id == star_id)
                                {
                                    h.starred = !starred;
                                }
                            }),
                        )
                        .child(
                            icon_button(
                                t,
                                format!("hist-cp-{id}"),
                                if copied { "Copied" } else { "Copy" },
                                if copied { &icons::CHECK } else { &icons::COPY },
                                if copied { t.green_text } else { t.muted },
                                26.0,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    s.copy_text(copy_key.clone(), copy_text.clone(), tx);
                                },
                            ),
                        ),
                ),
        )
}

#[must_use]
pub fn viewer_modal(s: &AppState, t: &Theme, entry: &UiHistoryEntry, [w, h]: [f32; 2]) -> El {
    let id = entry.id.clone();
    let copy_key = format!("viewer-copy-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let restyled = s
        .quick_extra
        .restyled_preview
        .as_ref()
        .filter(|(eid, _, _)| eid == &entry.id);
    let shown_text = if s.viewing_raw_tab && !entry.raw_text.is_empty() {
        entry.raw_text.clone()
    } else if let Some((_, _, txt)) = restyled {
        txt.clone()
    } else {
        entry.text.clone()
    };
    let copy_payload = shown_text.clone();
    let save_id = entry.id.clone();
    let ann_id = entry.id.clone();
    let retry_id = entry.id.clone();
    let del_id = entry.id.clone();
    let audio_path = entry.audio_path.clone();

    let tabs = row()
        .gap(8.0)
        .child(
            pill_button(
                t,
                "viewer-tab-clean",
                "Cleaned",
                Some(&icons::WAND_SPARKLES),
                !s.viewing_raw_tab,
            )
            .on_press(|s: &mut AppState| s.viewing_raw_tab = false),
        )
        .child(
            pill_button(
                t,
                "viewer-tab-raw",
                "Original Raw",
                Some(&icons::AUDIO_LINES),
                s.viewing_raw_tab,
            )
            .on_press(|s: &mut AppState| s.viewing_raw_tab = true),
        );

    let mut content = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(tabs)
                .child({
                    let mut meta = row().gap(6.0).center_y();
                    if let Some(r) = &entry.reference {
                        meta = meta.child(ref_chip(s, t, "viewer", r));
                    }
                    meta.child(badge(
                        format!("{} words", entry.word_count),
                        t.muted,
                        t.surface,
                    ))
                    .child(badge(
                        fmt_duration_ms(entry.duration_ms),
                        t.muted,
                        t.surface,
                    ))
                    .child(badge(
                        entry.model_id.clone(),
                        t.accent_soft,
                        t.tint,
                    ))
                }),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Title").font(font(12.0, 550.0)).color(t.muted))
                .child(single_line_input(
                    t,
                    "viewer-title-edit",
                    "Recording title",
                    &s.editing_title,
                    |s| &mut s.editing_title,
                )),
        )
        .child(
            el().w_full()
                .min_h(160.0)
                .padding(16.0)
                .radius(12.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text(shown_text)
                        .font(font(14.5, 430.0).lh(23.0))
                        .color(t.text)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        );

    if !s.profiles.is_empty() {
        let mut restyle_strip = row().w_full().gap(6.0).center_y().flex_wrap().child(
            text(if s.quick_extra.restyle_busy {
                "Restyling…"
            } else {
                "Restyle:"
            })
            .font(font(12.0, 560.0))
            .color(t.muted),
        );
        for p in s.profiles.iter().take(6) {
            let eid = entry.id.clone();
            let pid = p.id.clone();
            let pname = p.name.clone();
            let active = restyled.is_some_and(|(_, rn, _)| rn == &p.name);
            restyle_strip = restyle_strip.child(
                pill_button(
                    t,
                    format!("viewer-restyle-{}", p.id),
                    p.name.clone(),
                    Some(&icons::WAND_SPARKLES),
                    active,
                )
                .on_press(move |s: &mut AppState| {
                    s.quick_extra.restyle_busy = true;
                    if let Some(b) = s.backend.clone() {
                        b.restyle_dictation(eid.clone(), pid.clone(), pname.clone());
                    } else {
                        s.quick_extra.restyle_busy = false;
                    }
                }),
            );
        }
        content = content.child(restyle_strip);
    }

    if let Some(path) = audio_path {
        content = content.child(audio_player_bar(
            s,
            t,
            "viewer-audio",
            path,
            entry.duration_ms,
            Some(entry.title.clone()),
        ));
    }

    content = content
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text("Notes / Annotations")
                        .font(font(12.0, 550.0))
                        .color(t.muted),
                )
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .child(
                            col()
                                .grow(1.0)
                                .gap(4.0)
                                .child(text("Summary").font(font(11.5, 540.0)).color(t.muted))
                                .child(single_line_input(
                                    t,
                                    "viewer-summary-edit",
                                    "Short summary (optional)…",
                                    &s.editing_summary,
                                    |s| &mut s.editing_summary,
                                )),
                        )
                        .child(
                            col()
                                .grow(1.0)
                                .gap(4.0)
                                .child(
                                    text("Tags (comma separated)")
                                        .font(font(11.5, 540.0))
                                        .color(t.muted),
                                )
                                .child(single_line_input(
                                    t,
                                    "viewer-tags-edit",
                                    "architecture, meeting, idea…",
                                    &s.editing_tags,
                                    |s| &mut s.editing_tags,
                                )),
                        ),
                )
                .child(
                    el().w_full()
                        .min_h(72.0)
                        .padding(10.0)
                        .radius(10.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text_input(&s.editing_notes, font(13.0, 420.0).lh(19.0))
                                .key("viewer-notes-edit")
                                .label("Annotations")
                                .w_full()
                                .color(t.text)
                                .placeholder("Add private notes or context…", t.faint)
                                .on_edit(|s: &mut AppState| &mut s.editing_notes),
                        ),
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
                                "viewer-copy-btn",
                                if copied { "Copied" } else { "Copy" },
                                Some(if copied { &icons::CHECK } else { &icons::COPY }),
                                true,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    s.copy_text(copy_key.clone(), copy_payload.clone(), tx);
                                },
                            ),
                        )
                        .child(
                            pill_button(
                                t,
                                "viewer-save-btn",
                                "Save Title & Notes",
                                Some(&icons::SAVE),
                                false,
                            )
                            .on_press(move |s: &mut AppState| {
                                let title = s.editing_title.text.clone();
                                let summary = s.editing_summary.text.trim().to_string();
                                let notes = s.editing_notes.text.trim().to_string();
                                let tags: Vec<String> = s
                                    .editing_tags
                                    .text
                                    .split(',')
                                    .map(|p| p.trim().to_string())
                                    .filter(|p| !p.is_empty())
                                    .collect();
                                if let Some(b) = s.backend.clone() {
                                    b.retitle_history_entry(save_id.clone(), title);
                                    b.annotate_history_entry(
                                        ann_id.clone(),
                                        if summary.is_empty() {
                                            None
                                        } else {
                                            Some(summary)
                                        },
                                        if notes.is_empty() { None } else { Some(notes) },
                                        if tags.is_empty() { None } else { Some(tags) },
                                    );
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "viewer-retry-btn",
                                "Re-transcribe",
                                Some(&icons::REFRESH),
                                false,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.retry_history_entry(retry_id.clone());
                                }
                            }),
                        ),
                )
                .child(
                    danger_button(t, "viewer-del-btn", "Delete", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            s.confirm_dialog = Some(crate::state::ConfirmDialogState {
                                title: "Delete recording?".into(),
                                message: "This permanently removes the transcript and any saved audio recording from History.".into(),
                                confirm_label: "Delete Recording".into(),
                                danger: true,
                                action: crate::state::ConfirmAction::DeleteHistoryEntry {
                                    id: del_id.clone(),
                                },
                            });
                        },
                    ),
                ),
        );

    modal_shell(
        t,
        "transcript-viewer",
        "Recording Details",
        ((w - 56.0).min(760.0), (h - 56.0).min(640.0)),
        |s, _| s.viewing_entry = None,
        scroll_area("viewer-scroll", content),
    )
}
