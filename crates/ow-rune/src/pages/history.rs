//! Slide-over contextual right sidebar (History on Quick Record with FTS5 search, Needs Retry
//! queue, inline audio playback, AI/Original toggle, removable Date chip, Clear Local History;
//! Saved Walkthroughs on Walkthrough; Past Meetings on Meeting) + full Document Reader modal
//! (Cleaned vs Raw tabs, Find bar with match count, Zoom, Readable/Wide toggle, Reading time,
//! Save to Disk MD/TXT/HTML, real hydrated annotations & clickable external references).

use crate::icons;
use crate::pages::extra_modals::default_export_state;
use crate::shell::HISTORY_WIDTH;
use crate::state::{AppState, ConfirmAction, ConfirmDialogState, Page};
use crate::theme::{Theme, font, mono};
use crate::widgets::{
    audio_player_bar, badge, danger_button, divider, empty_state, fmt_duration_ms, icon_button,
    modal_shell, pill_button, ref_chip, scroll_area, search_field, section_label, short_timestamp,
    single_line_input,
};
use ow_app::controller::{UiHistoryEntry, UiHistoryEntryPatch};
use ow_db::history::TranscriptVersion;
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};

#[must_use]
pub fn edge_tab(s: &AppState, t: &Theme) -> El {
    let label = match s.page {
        Page::QuickRecord => "Open History",
        Page::Walkthrough => "Open Walkthroughs",
        Page::Meeting => "Open Past Meetings",
    };
    row()
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .center_y()
        .child(
            el().key("history-edge-open")
                .role("button")
                .label(label)
                .help(label)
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
    if !s.sidebar_show_history_override {
        match s.page {
            Page::Walkthrough => return walkthroughs_sidebar(s, t),
            Page::Meeting => return meetings_sidebar(s, t),
            Page::QuickRecord => {}
        }
    }
    history_sidebar(s, t)
}

fn walkthroughs_sidebar(s: &AppState, t: &Theme) -> El {
    let header = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(text("Walkthroughs").font(font(16.0, 650.0)).color(t.text))
                .child(badge(
                    format!("{}", s.walkthroughs.len()),
                    t.muted,
                    t.surface,
                )),
        )
        .child(
            row()
                .gap(4.0)
                .child(
                    pill_button(
                        t,
                        "sb-wt-show-hist",
                        "History",
                        Some(&icons::HISTORY),
                        false,
                    )
                    .h(26.0)
                    .px(8.0)
                    .on_press(|s: &mut AppState| s.sidebar_show_history_override = true),
                )
                .child(
                    icon_button(t, "hist-close", "Close Sidebar", &icons::X, t.muted, 28.0)
                        .on_press(|s: &mut AppState| s.history_open = false),
                ),
        );

    let mut list = col().w_full().px(10.0).pb(16.0).gap(6.0);
    if s.walkthroughs.is_empty() {
        list = list.child(empty_state(
            t,
            &icons::CAMERA,
            "No saved walkthroughs",
            "Start a walkthrough to capture screenshots and spoken notes.",
        ));
    } else {
        for wt in &s.walkthroughs {
            let wid = wt.id.clone();
            let active = s
                .selected_walkthrough
                .as_ref()
                .is_some_and(|w| w.id == wt.id);
            list = list.child(
                col()
                    .key(format!("sb-wt-{}", wt.id))
                    .role("button")
                    .label(wt.title.clone())
                    .focusable(true)
                    .w_full()
                    .padding(11.0)
                    .gap(5.0)
                    .radius(11.0)
                    .fill(if active { t.tint } else { t.surface })
                    .border(
                        1.0,
                        if active {
                            t.accent.alpha(0.6)
                        } else {
                            t.border
                        },
                    )
                    .hover_fill(if active { t.tint } else { t.hover })
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.load_walkthrough_detail(wid.clone());
                        }
                    })
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .gap(6.0)
                            .child(
                                text(if wt.title.trim().is_empty() {
                                    "Untitled walkthrough".to_string()
                                } else {
                                    wt.title.clone()
                                })
                                .font(font(13.0, 600.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                            )
                            .child(
                                text(short_timestamp(&wt.created_at))
                                    .font(font(11.0, 400.0))
                                    .color(t.faint),
                            ),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(badge(
                                format!("{} shot(s)", wt.shot_count),
                                t.muted,
                                t.field,
                            ))
                            .child(badge(wt.status.clone(), t.accent_soft, t.tint)),
                    ),
            );
        }
    }

    col()
        .key("history-sidebar")
        .role("complementary")
        .label("Walkthroughs")
        .w(HISTORY_WIDTH)
        .h_full()
        .fill(t.rail)
        .child(
            el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(1.0)
                .fill(t.border),
        )
        .child(col().w_full().px(14.0).pt(14.0).pb(10.0).child(header))
        .child(divider(t))
        .child(
            col()
                .key("sb-wt-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list.pt(10.0)),
        )
}

fn meetings_sidebar(s: &AppState, t: &Theme) -> El {
    let header = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(text("Past Meetings").font(font(16.0, 650.0)).color(t.text))
                .child(badge(format!("{}", s.meetings.len()), t.muted, t.surface)),
        )
        .child(
            row()
                .gap(4.0)
                .child(
                    pill_button(
                        t,
                        "sb-mtg-show-hist",
                        "History",
                        Some(&icons::HISTORY),
                        false,
                    )
                    .h(26.0)
                    .px(8.0)
                    .on_press(|s: &mut AppState| s.sidebar_show_history_override = true),
                )
                .child(
                    icon_button(t, "hist-close", "Close Sidebar", &icons::X, t.muted, 28.0)
                        .on_press(|s: &mut AppState| s.history_open = false),
                ),
        );

    let mut list = col().w_full().px(10.0).pb(16.0).gap(6.0);
    if s.meetings.is_empty() {
        list = list.child(empty_state(
            t,
            &icons::USERS,
            "No past meetings",
            "Start a meeting recording to capture transcript, speakers, and AI notes.",
        ));
    } else {
        for m in &s.meetings {
            let mid = m.id.clone();
            let active = s.selected_meeting.as_ref().is_some_and(|sm| sm.id == m.id);
            list = list.child(
                col()
                    .key(format!("sb-mtg-{}", m.id))
                    .role("button")
                    .label(m.title.clone())
                    .focusable(true)
                    .w_full()
                    .padding(11.0)
                    .gap(5.0)
                    .radius(11.0)
                    .fill(if active { t.tint } else { t.surface })
                    .border(
                        1.0,
                        if active {
                            t.accent.alpha(0.6)
                        } else {
                            t.border
                        },
                    )
                    .hover_fill(if active { t.tint } else { t.hover })
                    .on_press(move |s: &mut AppState| {
                        s.select_meeting(mid.clone());
                    })
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .gap(6.0)
                            .child(
                                text(if m.title.trim().is_empty() {
                                    "Untitled meeting".to_string()
                                } else {
                                    m.title.clone()
                                })
                                .font(font(13.0, 600.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                            )
                            .child(
                                text(short_timestamp(&m.started_at))
                                    .font(font(11.0, 400.0))
                                    .color(t.faint),
                            ),
                    )
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(badge(
                                format!(
                                    "{}w · {}",
                                    m.word_count,
                                    fmt_duration_ms(m.duration_sec * 1000)
                                ),
                                t.muted,
                                t.field,
                            ))
                            .child(if m.has_notes {
                                badge("Notes", t.purple_text, t.purple_wash)
                            } else {
                                el()
                            }),
                    ),
            );
        }
    }

    col()
        .key("history-sidebar")
        .role("complementary")
        .label("Past Meetings")
        .w(HISTORY_WIDTH)
        .h_full()
        .fill(t.rail)
        .child(
            el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(1.0)
                .fill(t.border),
        )
        .child(col().w_full().px(14.0).pt(14.0).pb(10.0).child(header))
        .child(divider(t))
        .child(
            col()
                .key("sb-mtg-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list.pt(10.0)),
        )
}

fn history_sidebar(s: &AppState, t: &Theme) -> El {
    let show_context_back = s.sidebar_show_history_override && s.page != Page::QuickRecord;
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
                .gap(3.0)
                .child(if show_context_back {
                    icon_button(
                        t,
                        "hist-back-ctx",
                        if s.page == Page::Walkthrough {
                            "Show Walkthroughs"
                        } else {
                            "Show Meetings"
                        },
                        &icons::ARROW_LEFT,
                        t.accent_soft,
                        26.0,
                    )
                    .on_press(|s: &mut AppState| s.sidebar_show_history_override = false)
                } else {
                    el()
                })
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
                        26.0,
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
                        26.0,
                    )
                    .on_press(|s: &mut AppState| {
                        s.open_history_calendar();
                    }),
                )
                .child(
                    icon_button(
                        t,
                        "hist-export-btn",
                        "Export history",
                        &icons::DOWNLOAD,
                        t.muted,
                        26.0,
                    )
                    .on_press(|s: &mut AppState| {
                        s.history_export = Some(default_export_state());
                        s.load_archive();
                    }),
                )
                .child(
                    icon_button(
                        t,
                        "hist-clear-local-btn",
                        "Clear local history",
                        &icons::TRASH,
                        t.muted,
                        26.0,
                    )
                    .on_press(|s: &mut AppState| {
                        s.confirm_dialog = Some(ConfirmDialogState {
                            title: "Clear all local history?".into(),
                            message: "This removes all local transcripts. History on paired computers is kept.".into(),
                            confirm_label: "Clear Local History".into(),
                            danger: true,
                            action: ConfirmAction::ClearLocalHistory { delete_audio: false },
                        });
                    }),
                )
                .child(
                    icon_button(t, "hist-close", "Close History", &icons::X, t.muted, 26.0)
                        .on_press(|s: &mut AppState| s.history_open = false),
                ),
        );

    let search = search_field(
        t,
        "history-search-input",
        "Search transcripts…",
        &s.history_query,
        |s| &mut s.history_query,
        Some(|s, _| {
            s.history_query = TextEdit::new("");
            s.history_pending_query.clear();
            s.history_last_query.clear();
            s.history_search_debounce_secs = 0.0;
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

    let mut top_controls = col()
        .w_full()
        .px(14.0)
        .pt(14.0)
        .pb(10.0)
        .gap(9.0)
        .child(header)
        .child(search)
        .child(filter_bar);

    if let Some((fy, fm, fd)) = s.history_day_filter {
        top_controls = top_controls.child(
            row()
                .key("hist-day-filter-chip")
                .w_full()
                .px(10.0)
                .py(5.0)
                .center_y()
                .justify_between()
                .radius(8.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.5))
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::CALENDAR, 12.5).color(t.accent_soft))
                        .child(
                            text(format!("Date: {fy:04}-{fm:02}-{fd:02}"))
                                .font(font(11.5, 600.0))
                                .color(t.accent_soft),
                        ),
                )
                .child(
                    icon_button(
                        t,
                        "hist-day-chip-clear",
                        "Clear date filter",
                        &icons::X,
                        t.accent_soft,
                        20.0,
                    )
                    .on_press(|s: &mut AppState| s.history_day_filter = None),
                ),
        );
    }

    let q_lower = s.history_query.text.trim().to_ascii_lowercase();
    let entries = if s.history_day_filter.is_some() {
        s.archive
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(&[][..], |a| a.entries.as_slice())
    } else {
        &s.history
    };
    let visible: Vec<&UiHistoryEntry> = entries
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
            if let Some((fy, fm, fd)) = s.history_day_filter
                && crate::widgets::local_day(&e.created_at)
                    != chrono::NaiveDate::from_ymd_opt(fy, fm, fd)
            {
                return false;
            }
            if (s.backend.is_none() || s.history_day_filter.is_some()) && !q_lower.is_empty() {
                return e.text.to_ascii_lowercase().contains(&q_lower)
                    || e.title.to_ascii_lowercase().contains(&q_lower);
            }
            true
        })
        .collect();

    let mut list = col().w_full().px(10.0).pb(16.0).gap(6.0);

    // Failed recordings retry queue (`recording_retry_queue()`)
    if !s.retry_queue.is_empty() || s.retry_batch.is_some() {
        let mut rq_card = col()
            .key("hist-retry-queue")
            .w_full()
            .padding(10.0)
            .gap(7.0)
            .radius(11.0)
            .fill(t.amber_wash)
            .border(1.0, t.amber.alpha(0.5))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(icon(&icons::WARNING, 13.5).color(t.amber_text))
                            .child(
                                text(format!("Needs Retry ({})", s.retry_queue.len()))
                                    .font(font(12.0, 650.0))
                                    .color(t.amber_text),
                            ),
                    )
                    .child(
                        if s.retry_batch.is_some()
                            || s.retry_queue.iter().any(|e| e.audio_path.is_some())
                        {
                            let label = match &s.retry_batch {
                                Some(batch) if batch.canceled => "Stopping…".to_owned(),
                                Some(batch) => format!(
                                    "Cancel {}/{}",
                                    batch.total - batch.remaining.len(),
                                    batch.total
                                ),
                                None => "Retry all".to_owned(),
                            };
                            pill_button(t, "hist-retry-all", label, None, false)
                                .h(26.0)
                                .px(7.0)
                                .on_press(|s: &mut AppState| s.toggle_retry_all())
                        } else {
                            el()
                        },
                    )
                    .child(
                        icon_button(
                            t,
                            "hist-rq-refresh",
                            "Refresh retry queue",
                            &icons::REFRESH,
                            t.amber_text,
                            22.0,
                        )
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.refresh_retry_queue();
                            }
                        }),
                    ),
            );
        for item in &s.retry_queue {
            let rid = item.id.clone();
            let keep_id = item.id.clone();
            let del_id = item.id.clone();
            rq_card = rq_card.child(
                col()
                    .key(format!("hist-rq-{}", item.id))
                    .w_full()
                    .padding(8.0)
                    .gap(5.0)
                    .radius(8.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(
                                text(if item.title.trim().is_empty() {
                                    "Failed recording".to_string()
                                } else {
                                    item.title.clone()
                                })
                                .font(font(12.0, 600.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                            )
                            .child(
                                text(fmt_duration_ms(item.duration_ms))
                                    .font(font(10.5, 500.0))
                                    .color(t.muted),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(5.0)
                            .child(if item.audio_path.is_none() {
                                text("Audio missing").font(font(11.0, 500.0)).color(t.amber_text)
                            } else if s.retry_batch.is_some() { el() } else {
                                pill_button(
                                    t,
                                    format!("rq-retry-{}", item.id),
                                    "Retry",
                                    Some(&icons::REFRESH),
                                    true,
                                )
                                .h(24.0)
                                .px(8.0)
                                .on_press(move |s: &mut AppState| {
                                    s.review_saved_recording(rid.clone(), crate::state::SavedRecordingAction::Retry { queued: true });
                                })
                            })
                            .child(
                                pill_button(t, format!("rq-keep-{}", item.id), "Keep", None, false)
                                    .h(24.0)
                                    .px(8.0)
                                    .on_press(move |s: &mut AppState| {
                                        if let Some(b) = s.backend.clone() {
                                            b.keep_failed_recording(keep_id.clone());
                                        }
                                    }),
                            )
                            .child(
                                danger_button(
                                    t,
                                    format!("rq-disc-{}", item.id),
                                    "Discard",
                                    Some(&icons::TRASH),
                                )
                                .h(24.0)
                                .px(8.0)
                                .on_press(move |s: &mut AppState| {
                                    s.confirm_dialog = Some(ConfirmDialogState {
                                        title: "Discard failed recording?".into(),
                                        message: "This permanently deletes the failed recording and its saved audio file.".into(),
                                        confirm_label: "Discard".into(),
                                        danger: true,
                                        action: ConfirmAction::DeleteHistoryEntry {
                                            id: del_id.clone(),
                                            delete_audio: None,
                                            failed_only: true,
                                        },
                                    });
                                }),
                            ),
                    ),
            );
        }
        list = list.child(rq_card);
    }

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
        .child(top_controls)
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
    let ver_id = entry.id.clone();
    let starred = entry.starred;
    let has_alt_version = !entry.raw_text.trim().is_empty()
        && (entry.cleaned_up
            || entry
                .ai_text
                .as_deref()
                .is_some_and(|a| !a.trim().is_empty()));
    let showing_orig = entry.version == Some(TranscriptVersion::Original);
    let audio_path = entry.audio_path.clone();
    let is_playing_this = audio_path
        .as_deref()
        .is_some_and(|p| s.playback.playing && s.playback.path.as_deref() == Some(p));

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

    let mut meta_left = row().gap(5.0).center_y().child(
        text(format!(
            "{}w · {}",
            entry.word_count,
            fmt_duration_ms(entry.duration_ms)
        ))
        .font(font(11.0, 450.0))
        .color(t.faint),
    );
    if has_alt_version {
        let next_ver = if showing_orig {
            TranscriptVersion::Ai
        } else {
            TranscriptVersion::Original
        };
        meta_left = meta_left.child(
            row()
                .key(format!("hist-ver-{id}"))
                .role("button")
                .label(if showing_orig {
                    "Switch to AI version"
                } else {
                    "Switch to Original version"
                })
                .focusable(true)
                .px(6.0)
                .h(20.0)
                .center()
                .radius(6.0)
                .fill(if showing_orig { t.field } else { t.purple_wash })
                .border(
                    1.0,
                    if showing_orig {
                        t.border
                    } else {
                        t.purple.alpha(0.45)
                    },
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.update_history_entry(
                            ver_id.clone(),
                            UiHistoryEntryPatch {
                                version: Some(next_ver),
                                ..Default::default()
                            },
                        );
                    } else if let Some(h) = s.history.iter_mut().find(|h| h.id == ver_id) {
                        h.version = Some(next_ver);
                    }
                })
                .child(
                    text(if showing_orig { "Orig" } else { "AI" })
                        .font(font(10.0, 640.0))
                        .color(if showing_orig { t.muted } else { t.purple_text }),
                ),
        );
    } else if entry.cleaned_up {
        meta_left = meta_left.child(badge("AI", t.purple_text, t.purple_wash));
    }

    let mut actions = row().gap(2.0).center_y();
    if let Some(ap) = audio_path {
        actions = actions.child(
            icon_button(
                t,
                format!("hist-play-{id}"),
                if is_playing_this {
                    "Stop audio"
                } else {
                    "Play audio"
                },
                if is_playing_this {
                    &icons::SQUARE
                } else {
                    &icons::PLAY
                },
                if is_playing_this {
                    t.accent_soft
                } else {
                    t.muted
                },
                24.0,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.is_busy_dictating() || s.meeting_recording || s.walkthrough_recording {
                    s.toast(
                        "Finish active recording before playing audio",
                        crate::state::ToastTone::Warning,
                        tx,
                    );
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    if is_playing_this {
                        b.stop_audio_playback();
                    } else {
                        b.play_audio_file(ap.clone());
                    }
                }
            }),
        );
    }
    actions = actions
        .child(
            icon_button(
                t,
                format!("hist-star-{id}"),
                if starred { "Unstar" } else { "Star" },
                &icons::STAR,
                if starred { t.amber_text } else { t.faint },
                24.0,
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
                } else if let Some(h) = s.history.iter_mut().find(|h| h.id == star_id) {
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
                24.0,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.copy_text(copy_key.clone(), copy_text.clone(), tx);
            }),
        );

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
            s.open_history_entry(open_entry.clone());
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
                .child(meta_left)
                .child(actions),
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
    let local = entry.origin_device_id.is_none();
    let can_edit = local && matches!(s.viewer_notes_status, Some(Ok(())));
    let retry_id = entry.id.clone();
    let retry_scope = entry.origin_device_id.clone();
    let failed = entry.source == "failed_recording";
    let has_audio = entry.audio_path.is_some();
    let optional_audio = has_audio && entry.origin_device_id.is_none();
    let del_id = entry.id.clone();
    let audio_path = entry.audio_path.clone();
    let zoom_pct = s.viewer_zoom_pct.clamp(85, 175);
    let body_font_sz = 14.5 * (f32::from(zoom_pct) / 100.0);
    let read_mins = ((entry.word_count.max(1) as f64) / 210.0).ceil().max(1.0) as i64;
    let find_q = s.viewer_find_query.text.trim().to_ascii_lowercase();
    let find_hits = if s.viewer_find_open && !find_q.is_empty() {
        shown_text.to_ascii_lowercase().matches(&find_q).count()
    } else {
        0
    };

    let tabs = row()
        .gap(6.0)
        .center_y()
        .child(
            pill_button(
                t,
                "viewer-tab-clean",
                "Cleaned",
                Some(&icons::WAND_SPARKLES),
                !s.viewing_raw_tab,
            )
            .h(28.0)
            .px(9.0)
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
            .h(28.0)
            .px(9.0)
            .on_press(|s: &mut AppState| s.viewing_raw_tab = true),
        );

    // Document Reader toolbar: Find (Ctrl+F), Zoom (85–175%), Readable/Wide, Save MD/TXT/HTML
    let slug: String = entry
        .title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(48)
        .collect::<String>()
        .trim_matches('_')
        .to_string();
    let doc_stem = if slug.is_empty() {
        format!("transcript_{}", entry.id)
    } else {
        slug
    };
    let md_title = entry.title.clone();
    let md_body = shown_text.clone();
    let txt_body = shown_text.clone();
    let html_title = entry.title.clone();
    let html_body = shown_text.clone();
    let stem_md = doc_stem.clone();
    let stem_txt = doc_stem.clone();
    let stem_html = doc_stem;

    let reader_toolbar = row()
        .key("viewer-reader-toolbar")
        .w_full().flex_wrap()
        .center_y()
        .justify_between()
        .gap(8.0)
        .flex_wrap()
        .child(
            row()
                .gap(5.0)
                .center_y()
                .child(
                    pill_button(
                        t,
                        "viewer-find-toggle",
                        "Find",
                        Some(&icons::SEARCH),
                        s.viewer_find_open,
                    )
                    .h(26.0)
                    .px(8.0)
                    .help("Find in transcript (Ctrl+F)")
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.viewer_find_open = !s.viewer_find_open;
                        if s.viewer_find_open {
                            tx.focus_when_shown_and_reveal("viewer-find-input", true);
                        }
                    }),
                )
                .child(
                    pill_button(t, "viewer-zoom-out", "−", None, false)
                        .h(26.0)
                        .px(7.0)
                        .help("Decrease text size")
                        .on_press(|s: &mut AppState| {
                            s.viewer_zoom_pct = s.viewer_zoom_pct.saturating_sub(15).max(85);
                        }),
                )
                .child(badge(format!("{zoom_pct}%"), t.muted, t.field))
                .child(
                    pill_button(t, "viewer-zoom-in", "+", None, false)
                        .h(26.0)
                        .px(7.0)
                        .help("Increase text size")
                        .on_press(|s: &mut AppState| {
                            s.viewer_zoom_pct = (s.viewer_zoom_pct + 15).min(175);
                        }),
                )
                .child(
                    pill_button(
                        t,
                        "viewer-width-toggle",
                        if s.viewer_wide { "Wide" } else { "Readable" },
                        None,
                        false,
                    )
                    .h(26.0)
                    .px(8.0)
                    .on_press(|s: &mut AppState| s.viewer_wide = !s.viewer_wide),
                )
                .child(badge(format!("~{read_mins} min read"), t.faint, t.surface)),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(
                    pill_button(t, "viewer-save-md", "Save MD", Some(&icons::DOWNLOAD), false)
                        .h(26.0)
                        .px(8.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            let content = format!("# {md_title}\n\n{md_body}\n");
                            if let Some(b) = s.backend.clone() {
                                b.save_single_document_to_disk(stem_md.clone(), "md".into(), content);
                            } else {
                                tx.copy(content);
                                s.toast("Copied Markdown (demo mode)", crate::state::ToastTone::Info, tx);
                            }
                        }),
                )
                .child(
                    pill_button(t, "viewer-save-txt", "TXT", None, false)
                        .h(26.0)
                        .px(7.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.save_single_document_to_disk(
                                    stem_txt.clone(),
                                    "txt".into(),
                                    txt_body.clone(),
                                );
                            } else {
                                tx.copy(txt_body.clone());
                                s.toast("Copied TXT (demo mode)", crate::state::ToastTone::Info, tx);
                            }
                        }),
                )
                .child(
                    pill_button(t, "viewer-save-html", "HTML", None, false)
                        .h(26.0)
                        .px(7.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            let esc = html_body
                                .replace('&', "&amp;")
                                .replace('<', "&lt;")
                                .replace('>', "&gt;");
                            let html = format!(
                                "<!doctype html><html><head><meta charset=\"utf-8\"><title>{html_title}</title></head><body style=\"max-width:720px;margin:2rem auto;font-family:system-ui,sans-serif;line-height:1.6\"><h1>{html_title}</h1><p>{}</p></body></html>",
                                esc.replace('\n', "<br>")
                            );
                            if let Some(b) = s.backend.clone() {
                                b.save_single_document_to_disk(stem_html.clone(), "html".into(), html);
                            } else {
                                tx.copy(html);
                                s.toast("Copied HTML (demo mode)", crate::state::ToastTone::Info, tx);
                            }
                        }),
                ),
        );

    let mut content = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .flex_wrap()
                .gap(8.0)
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
        .child(reader_toolbar);

    if s.viewer_find_open {
        content = content.child(
            row()
                .key("viewer-find-bar")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    search_field(
                        t,
                        "viewer-find-input",
                        "Find in transcript…",
                        &s.viewer_find_query,
                        |s| &mut s.viewer_find_query,
                        Some(|s, _| s.viewer_find_query = TextEdit::new("")),
                    )
                    .grow(1.0),
                )
                .child(badge(
                    if find_q.is_empty() {
                        "Type to search".to_string()
                    } else if find_hits == 1 {
                        "1 match".to_string()
                    } else {
                        format!("{find_hits} matches")
                    },
                    if find_hits > 0 { t.green_text } else { t.muted },
                    if find_hits > 0 { t.green_wash } else { t.field },
                )),
        );
    }

    let text_box = el()
        .w_full()
        .max_w(if s.viewer_wide { 1200.0 } else { 620.0 })
        .min_h(160.0)
        .padding(16.0)
        .radius(12.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            text(shown_text)
                .font(font(body_font_sz, 430.0).lh(body_font_sz * 1.58))
                .color(t.text)
                .wrap()
                .w_full()
                .selectable(true),
        );

    content = content
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Title").font(font(12.0, 550.0)).color(t.muted))
                .child(if local {
                    single_line_input(
                        t,
                        "viewer-title-edit",
                        "Recording title",
                        &s.editing_title,
                        |s| &mut s.editing_title,
                    )
                } else {
                    text(entry.title.clone()).color(t.text).wrap().w_full()
                }),
        )
        .child(row().w_full().justify_center().child(text_box));

    // Hydrated external references from `record_annotation`
    if let Some(ann) = &s.viewer_annotation
        && !ann.external_refs.is_empty()
    {
        let mut refs_row = row()
            .key("viewer-ext-refs")
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .center_y()
            .child(section_label(t, "LINKED REFERENCES"));
        for (idx, ext) in ann.external_refs.iter().enumerate() {
            let label = ext
                .label
                .as_deref()
                .filter(|l| !l.trim().is_empty())
                .unwrap_or(&ext.system)
                .to_string();
            let open_url = ext.url.clone();
            let rid = entry.id.clone();
            refs_row = refs_row.child(
                pill_button(
                    t,
                    format!("viewer-extref-{idx}"),
                    label,
                    Some(&icons::EXTERNAL_LINK),
                    false,
                )
                .h(26.0)
                .px(8.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(url) = open_url.clone()
                        && let Some(b) = s.backend.clone()
                    {
                        b.open_record_reference(
                            ow_db::refs::RecordKind::Transcription,
                            rid.clone(),
                            url,
                        );
                    }
                }),
            );
        }
        content = content.child(refs_row);
    }

    if let Some(det) = &entry.details {
        let mut parts = Vec::new();
        if let Some(ms) = det.transcription_ms {
            parts.push(format!("ASR {ms} ms"));
        }
        if let Some(provider) = &det.cleanup_provider {
            let model = det
                .cleanup_model
                .as_deref()
                .map(|m| format!(" ({m})"))
                .unwrap_or_default();
            parts.push(format!("Cleanup: {provider}{model}"));
        }
        if let Some(lvl) = &det.cleanup_level {
            parts.push(format!("Level: {lvl}"));
        }
        if let Some(bytes) = det.file_size_bytes {
            parts.push(format!("{} KB", (bytes + 512) / 1024));
        }
        if !parts.is_empty() {
            content = content.child(
                text(parts.join(" · "))
                    .key("viewer-recording-info")
                    .w_full()
                    .wrap()
                    .font(mono(11.0, 500.0))
                    .color(t.faint),
            );
        }
    }

    if local && entry.source == "dictation" && !entry.raw_text.trim().is_empty() {
        let mut restyle_strip = row()
            .key("viewer-restyle")
            .w_full()
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(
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

    if can_edit {
        content = content.child(
            col()
                .key("viewer-annotations")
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
        );
    } else if local {
        let message = match &s.viewer_notes_status {
            Some(Err(err)) => format!("Couldn’t load notes. {err}"),
            _ => "Loading notes…".to_owned(),
        };
        content = content.child(
            text(message)
                .key("viewer-annotation-status")
                .font(font(12.5, 440.0))
                .color(t.muted)
                .w_full()
                .wrap(),
        );
    }

    content = content.child(
        row()
            .key("viewer-actions")
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .center_y()
            .child(
                pill_button(
                    t,
                    "viewer-copy-btn",
                    if copied { "Copied" } else { "Copy" },
                    Some(if copied { &icons::CHECK } else { &icons::COPY }),
                    true,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.copy_text(copy_key.clone(), copy_payload.clone(), tx);
                }),
            )
            .child(if can_edit {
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
                        b.save_history_edits(save_id.clone(), title, summary, notes, tags);
                    }
                })
            } else {
                el()
            })
            .child(if has_audio && s.retry_batch.is_none() {
                pill_button(
                    t,
                    "viewer-retry-btn",
                    if failed { "Retry" } else { "Re-transcribe" },
                    Some(&icons::REFRESH),
                    false,
                )
                .on_press(move |s: &mut AppState| {
                    use crate::state::SavedRecordingAction;
                    let action = if failed {
                        SavedRecordingAction::Retry { queued: false }
                    } else {
                        SavedRecordingAction::Transcribe {
                            scope: retry_scope.clone(),
                        }
                    };
                    s.review_saved_recording(retry_id.clone(), action);
                })
            } else {
                el()
            })
            .child(
                danger_button(t, "viewer-del-btn", "Delete", Some(&icons::TRASH)).on_press(
                    move |s: &mut AppState| {
                        s.confirm_dialog = Some(crate::state::ConfirmDialogState {
                            title: "Delete recording?".into(),
                            message: if optional_audio || !has_audio {
                                "This permanently removes the transcript from History.".into()
                            } else {
                                "This permanently removes the transcript and its audio.".into()
                            },
                            confirm_label: "Delete Recording".into(),
                            danger: true,
                            action: crate::state::ConfirmAction::DeleteHistoryEntry {
                                id: del_id.clone(),
                                delete_audio: optional_audio.then_some(false),
                                failed_only: false,
                            },
                        });
                    },
                ),
            ),
    );

    modal_shell(
        t,
        "transcript-viewer",
        "Document Reader",
        ((w - 48.0).min(860.0), (h - 48.0).min(680.0)),
        |s, _| {
            s.viewing_entry = None;
            s.viewer_find_open = false;
        },
        scroll_area("viewer-scroll", content),
    )
}
