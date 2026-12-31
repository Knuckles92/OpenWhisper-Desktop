//! Modal dialogs: History Calendar, History Export, Log Review & Redaction,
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
use ow_app::controller::{AutomationActionInput, UiAppSettingsPatch, UiHistoryEntry};
use rune::{Color, El, TextEdit, Tx, col, el, icon, row, text, text_input};
use std::collections::HashMap;

// -----------------------------------------------------------------------------
// 1. 2-Column History Calendar & Day Agenda Modal
// -----------------------------------------------------------------------------

fn archive_status(
    s: &AppState,
    t: &Theme,
    w: f32,
    key: &'static str,
    title: &'static str,
    close: fn(&mut AppState, &mut Tx),
) -> El {
    let body = col().center().padding(16.0).gap(12.0);
    let body = if matches!(s.archive, Some(Err(_))) {
        body.child(text("Couldn’t load history").color(t.text))
            .child(
                pill_button(t, "archive-retry", "Try again", None, true)
                    .on_press(|s: &mut AppState| s.load_archive()),
            )
    } else {
        body.child(text("Loading history…").color(t.muted))
    };
    modal_shell(t, key, title, ((w - 32.0).min(380.0), 190.0), close, body)
}

#[must_use]
pub fn history_calendar_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(cal) = s.history_calendar else {
        return el();
    };
    let Some(Ok(archive)) = &s.archive else {
        return archive_status(s, t, w, "history-calendar", "History Calendar", |s, _| {
            s.history_calendar = None
        });
    };
    let today = chrono::Local::now().date_naive();
    let mut dict_counts: HashMap<(i32, u32, u32), usize> = HashMap::new();
    let mut mtg_counts: HashMap<(i32, u32, u32), usize> = HashMap::new();
    let mut month_totals: HashMap<(i32, u32), usize> = HashMap::new();

    for d in archive.days.iter().flatten() {
        *dict_counts
            .entry((d.year(), d.month(), d.day()))
            .or_insert(0) += 1;
        *month_totals.entry((d.year(), d.month())).or_insert(0) += 1;
    }
    for d in archive.meeting_days.iter().flatten() {
        *mtg_counts
            .entry((d.year(), d.month(), d.day()))
            .or_insert(0) += 1;
        *month_totals.entry((d.year(), d.month())).or_insert(0) += 1;
    }

    let first = NaiveDate::from_ymd_opt(cal.year, cal.month, 1)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2026, 1, 1).expect("valid date"));
    let first_wd = first.weekday().num_days_from_sunday();
    let days_in_month = (1..=31)
        .rev()
        .find(|&d| NaiveDate::from_ymd_opt(cal.year, cal.month, d).is_some())
        .unwrap_or(30);

    // Busiest day in displayed month
    let mut busiest: Option<(u32, usize)> = None;
    for d in 1..=days_in_month {
        let total = dict_counts
            .get(&(cal.year, cal.month, d))
            .copied()
            .unwrap_or(0)
            + mtg_counts
                .get(&(cal.year, cal.month, d))
                .copied()
                .unwrap_or(0);
        if total > 0 && busiest.is_none_or(|(_, best)| total > best) {
            busiest = Some((d, total));
        }
    }

    let month_name = |m: u32| match m {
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
    let month_short = |m: u32| &month_name(m)[..3];
    let cur_month_name = month_name(cal.month);

    let nav_row = row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(6.0)
        .child(
            row()
                .gap(5.0)
                .child(
                    pill_button(t, "cal-prev", "Prev", Some(&icons::CHEVRON_LEFT), false)
                        .h(28.0)
                        .px(8.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(c) = &mut s.history_calendar {
                                if c.month == 1 {
                                    c.year -= 1;
                                    c.month = 12;
                                } else {
                                    c.month -= 1;
                                }
                            }
                        }),
                )
                .child(
                    pill_button(t, "cal-today", "Today", None, false)
                        .h(28.0)
                        .px(8.0)
                        .on_press(move |s: &mut AppState| {
                            if let Some(c) = &mut s.history_calendar {
                                c.year = today.year();
                                c.month = today.month();
                                c.selected_day = Some((today.year(), today.month(), today.day()));
                            }
                        }),
                ),
        )
        .child(
            text(format!("{cur_month_name} {}", cal.year))
                .font(font(15.5, 650.0))
                .color(t.text),
        )
        .child(
            pill_button(t, "cal-next", "Next", Some(&icons::CHEVRON_RIGHT), false)
                .h(28.0)
                .px(8.0)
                .on_press(|s: &mut AppState| {
                    if let Some(c) = &mut s.history_calendar {
                        if c.month == 12 {
                            c.year += 1;
                            c.month = 1;
                        } else {
                            c.month += 1;
                        }
                    }
                }),
        );

    // 12-month YearStrip
    let mut year_strip = row().key("cal-year-strip").w_full().gap(3.0);
    for m in 1..=12u32 {
        let on = m == cal.month;
        let has_data = month_totals.get(&(cal.year, m)).copied().unwrap_or(0) > 0;
        year_strip = year_strip.child(
            row()
                .key(format!("cal-yr-m-{m}"))
                .role("button")
                .label(month_name(m))
                .focusable(true)
                .grow(1.0)
                .h(24.0)
                .center()
                .radius(6.0)
                .fill(if on {
                    t.accent
                } else if has_data {
                    t.tint
                } else {
                    t.field
                })
                .on_press(move |s: &mut AppState| {
                    if let Some(c) = &mut s.history_calendar {
                        c.month = m;
                    }
                })
                .child(
                    text(month_short(m))
                        .font(font(10.0, if on { 700.0 } else { 520.0 }))
                        .color(if on {
                            Color::WHITE
                        } else if has_data {
                            t.accent_soft
                        } else {
                            t.muted
                        }),
                ),
        );
    }

    let mut wd_row = row().w_full().gap(5.0);
    for wd in ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] {
        wd_row = wd_row.child(
            el().grow(1.0)
                .h(20.0)
                .center()
                .child(text(wd).font(font(10.5, 650.0)).color(t.faint)),
        );
    }

    let active_day = cal
        .selected_day
        .filter(|&(y, m, _)| (y, m) == (cal.year, cal.month))
        .unwrap_or_else(|| {
            let day = if (cal.year, cal.month) == (today.year(), today.month()) {
                today.day()
            } else {
                busiest.map_or(1, |(day, _)| day)
            };
            (cal.year, cal.month, day)
        });

    let mut grid = col().w_full().gap(5.0);
    let mut day_cursor: i32 = 1 - (first_wd as i32);
    for week in 0..6 {
        if day_cursor > days_in_month as i32 {
            break;
        }
        let mut r = row().key(format!("cal-wk-{week}")).w_full().gap(5.0);
        for _ in 0..7 {
            if day_cursor < 1 || day_cursor > days_in_month as i32 {
                r = r.child(el().grow(1.0).h(46.0));
            } else {
                let d = day_cursor as u32;
                let key_tuple = (cal.year, cal.month, d);
                let dc = dict_counts.get(&key_tuple).copied().unwrap_or(0);
                let mc = mtg_counts.get(&key_tuple).copied().unwrap_or(0);
                let count = dc + mc;
                let selected = active_day == key_tuple;
                let is_today = (today.year(), today.month(), today.day()) == key_tuple;
                let mut dots = row().gap(3.0).center();
                if dc > 0 {
                    dots = dots.child(el().size(5.0, 5.0).radius(2.5).fill(if selected {
                        Color::WHITE
                    } else {
                        t.accent_soft
                    }));
                }
                if mc > 0 {
                    dots = dots.child(el().size(5.0, 5.0).radius(2.5).fill(if selected {
                        Color::WHITE.alpha(0.85)
                    } else {
                        t.purple
                    }));
                }
                r = r.child(
                    col()
                        .key(format!("cal-d-{d}"))
                        .role("button")
                        .label(format!("{cur_month_name} {d}, {count} item(s)"))
                        .focusable(true)
                        .grow(1.0)
                        .h(46.0)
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
                            if is_today { 1.5 } else { 1.0 },
                            if selected {
                                t.accent_soft
                            } else if is_today {
                                t.green
                            } else if count > 0 {
                                t.accent.alpha(0.45)
                            } else {
                                t.border
                            },
                        )
                        .hover_fill(if selected { t.accent } else { t.hover })
                        .on_press(move |s: &mut AppState| {
                            if let Some(c) = &mut s.history_calendar {
                                c.selected_day = Some(key_tuple);
                            }
                        })
                        .child(
                            text(format!("{d}"))
                                .font(font(
                                    12.5,
                                    if count > 0 || selected || is_today {
                                        650.0
                                    } else {
                                        450.0
                                    },
                                ))
                                .color(if selected { Color::WHITE } else { t.text }),
                        )
                        .child(if count > 0 { dots } else { el().h(5.0) }),
                );
            }
            day_cursor += 1;
        }
        grid = grid.child(r);
    }

    let summary_pills = row()
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .center_y()
        .child(badge(
            format!("Streak: {}d", s.stats.streak_days),
            t.green_text,
            t.green_wash,
        ))
        .child(if let Some((bd, bc)) = busiest {
            badge(
                format!("Busiest: {} {bd} ({bc})", month_short(cal.month)),
                t.purple_text,
                t.purple_wash,
            )
        } else {
            badge("No activity this month", t.muted, t.field)
        });

    let left_col = col()
        .key("cal-left-col")
        .grow(1.15)
        .min_w(0.0)
        .gap(10.0)
        .child(nav_row)
        .child(year_strip)
        .child(wd_row)
        .child(grid)
        .child(summary_pills);

    // Right Column: Day Agenda (Dictations + Meetings on `active_day`)
    let (ay, am, ad) = active_day;
    let date = NaiveDate::from_ymd_opt(ay, am, ad);
    let day_dicts: Vec<_> = archive
        .entries
        .iter()
        .zip(&archive.days)
        .filter_map(|(e, day)| (*day == date).then_some(e))
        .collect();
    let day_mtgs: Vec<_> = archive
        .meetings
        .iter()
        .zip(&archive.meeting_days)
        .filter_map(|(m, day)| (*day == date).then_some(m))
        .collect();

    let mut agenda_list = col().w_full().gap(6.0);
    if day_dicts.is_empty() && day_mtgs.is_empty() {
        agenda_list = agenda_list.child(
            text("No dictations or meetings recorded on this day.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap(),
        );
    } else {
        for m in &day_mtgs {
            let mid = m.id.clone();
            agenda_list = agenda_list.child(
                col()
                    .key(format!("cal-ag-m-{}", m.id))
                    .role("button")
                    .label(m.title.clone())
                    .focusable(true)
                    .w_full()
                    .padding(9.0)
                    .gap(3.0)
                    .radius(9.0)
                    .fill(t.purple_wash)
                    .border(1.0, t.purple.alpha(0.35))
                    .on_press(move |s: &mut AppState| {
                        s.history_calendar = None;
                        s.navigate_to_page(crate::state::Page::Meeting);
                        s.select_meeting(mid.clone());
                    })
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(badge("Meeting", t.purple_text, t.surface))
                            .child(
                                text(format!("{}w", m.word_count))
                                    .font(font(10.5, 500.0))
                                    .color(t.muted),
                            ),
                    )
                    .child(
                        text(if m.title.trim().is_empty() {
                            "Untitled meeting".to_string()
                        } else {
                            m.title.clone()
                        })
                        .font(font(12.5, 600.0))
                        .color(t.text)
                        .truncate(),
                    ),
            );
        }
        for e in &day_dicts {
            let open_e = (*e).clone();
            agenda_list = agenda_list.child(
                col()
                    .key(format!("cal-ag-d-{}", e.id))
                    .role("button")
                    .label(e.title.clone())
                    .focusable(true)
                    .w_full()
                    .padding(9.0)
                    .gap(3.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .on_press(move |s: &mut AppState| {
                        s.history_calendar = None;
                        s.open_history_entry(open_e.clone());
                    })
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(
                                text(if e.title.trim().is_empty() {
                                    "Dictation".to_string()
                                } else {
                                    e.title.clone()
                                })
                                .font(font(12.2, 600.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                            )
                            .child(
                                text(format!("{}w", e.word_count))
                                    .font(font(10.5, 500.0))
                                    .color(t.faint),
                            ),
                    )
                    .child(
                        text(e.text.replace('\n', " "))
                            .font(font(11.2, 420.0))
                            .color(t.muted)
                            .truncate(),
                    ),
            );
        }
    }

    let right_col = col()
        .key("cal-right-agenda")
        .grow(0.95)
        .min_w(0.0)
        .h_full()
        .padding(12.0)
        .gap(10.0)
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text(format!("{} {ad}, {ay}", month_name(am)))
                        .font(font(13.5, 650.0))
                        .color(t.text),
                )
                .child(
                    row()
                        .gap(4.0)
                        .child(badge(
                            format!("{} dict", day_dicts.len()),
                            t.accent_soft,
                            t.tint,
                        ))
                        .child(badge(
                            format!("{} mtg", day_mtgs.len()),
                            t.purple_text,
                            t.purple_wash,
                        )),
                ),
        )
        .child(scroll_area("cal-agenda-scroll", agenda_list))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    pill_button(
                        t,
                        "cal-filter-day",
                        "Filter History to Day",
                        Some(&icons::CHECK),
                        true,
                    )
                    .grow(1.0)
                    .on_press(move |s: &mut AppState| {
                        s.navigate_to_page(crate::state::Page::QuickRecord);
                        s.history_query = TextEdit::new("");
                        s.history_starred_only = false;
                        s.history_source_filter = None;
                        if let Some(b) = &s.backend {
                            b.query_history(String::new(), false, None);
                        }
                        s.history_day_filter = Some(active_day);
                        s.history_open = true;
                        s.history_calendar = None;
                    }),
                )
                .child(pill_button(t, "cal-clear", "Clear", None, false).on_press(
                    |s: &mut AppState| {
                        s.history_day_filter = None;
                        s.history_calendar = None;
                    },
                )),
        );

    let body = if w < 780.0 || h < 590.0 {
        scroll_area(
            "calendar-scroll",
            col()
                .w_full()
                .padding(12.0)
                .gap(12.0)
                .child(left_col.w_full())
                .child(right_col.w_full().h(300.0)),
        )
    } else {
        row()
            .w_full()
            .h_full()
            .padding(18.0)
            .gap(16.0)
            .child(left_col)
            .child(right_col)
    };

    modal_shell(
        t,
        "history-calendar",
        "History Calendar & Day Agenda",
        ((w - 48.0).min(820.0), (h - 48.0).min(540.0)),
        |s, _| s.history_calendar = None,
        body,
    )
}

// -----------------------------------------------------------------------------
// 2. Full History Export Modal (6 Formats + Real Disk Save + Date/Audio Filters)
// -----------------------------------------------------------------------------

fn format_srt_ts(ms: i64, vtt: bool) -> String {
    let total = ms.max(0);
    let hours = total / 3_600_000;
    let mins = (total % 3_600_000) / 60_000;
    let secs = (total % 60_000) / 1000;
    let rem = total % 1000;
    let sep = if vtt { '.' } else { ',' };
    format!("{hours:02}:{mins:02}:{secs:02}{sep}{rem:03}")
}

fn render_export_entry_text(entry: &ow_app::controller::UiHistoryEntry, include: &str) -> String {
    match include {
        "raw" => {
            if entry.raw_text.trim().is_empty() {
                entry.text.clone()
            } else {
                entry.raw_text.clone()
            }
        }
        "both" => {
            if entry.raw_text.trim().is_empty() || entry.raw_text.trim() == entry.text.trim() {
                entry.text.clone()
            } else {
                format!("{}\n\n[Original Raw]\n{}", entry.text, entry.raw_text)
            }
        }
        _ => entry.text.clone(),
    }
}

fn build_history_export_documents(
    entries: &[&ow_app::controller::UiHistoryEntry],
    fmt: ow_platform::export::HistoryFormat,
    include_text: &str,
    separate: bool,
) -> Vec<ow_platform::export::HistoryDocument> {
    use ow_platform::export::{HistoryDocument, HistoryFormat};

    let format_one = |e: &ow_app::controller::UiHistoryEntry| -> String {
        let body = render_export_entry_text(e, include_text);
        match fmt {
            HistoryFormat::Md => format!(
                "## {} ({})\n\n{}\n",
                if e.title.trim().is_empty() {
                    "Untitled"
                } else {
                    e.title.as_str()
                },
                e.created_at,
                body
            ),
            HistoryFormat::Txt => format!(
                "[{}] {}\n{}\n",
                e.created_at,
                if e.title.trim().is_empty() {
                    "Untitled"
                } else {
                    e.title.as_str()
                },
                body
            ),
            HistoryFormat::Json => serde_json::json!({
                "id": e.id,
                "ref": e.reference,
                "title": e.title,
                "createdAt": e.created_at,
                "durationMs": e.duration_ms,
                "wordCount": e.word_count,
                "text": body,
                "rawText": e.raw_text,
                "starred": e.starred,
                "tags": e.tags,
            })
            .to_string(),
            HistoryFormat::Csv => {
                let esc = |v: &str| format!("\"{}\"", v.replace('"', "\"\""));
                format!(
                    "{},{},{},{},{}",
                    esc(&e.created_at),
                    esc(&e.title),
                    e.word_count,
                    e.duration_ms,
                    esc(&body)
                )
            }
            HistoryFormat::Srt => format!(
                "1\n{} --> {}\n{}\n",
                format_srt_ts(0, false),
                format_srt_ts(e.duration_ms.max(1000), false),
                body
            ),
            HistoryFormat::Vtt => format!(
                "WEBVTT\n\n{} --> {}\n{}\n",
                format_srt_ts(0, true),
                format_srt_ts(e.duration_ms.max(1000), true),
                body
            ),
        }
    };

    if separate {
        return entries
            .iter()
            .map(|e| {
                let date_part: String = e
                    .created_at
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .take(14)
                    .collect();
                let prefix = if date_part.is_empty() {
                    "unknown_date".to_string()
                } else {
                    date_part
                };
                let safe_title: String = e
                    .title
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() || "-_".contains(c) {
                            c
                        } else {
                            '_'
                        }
                    })
                    .take(40)
                    .collect();
                let stem = if safe_title.trim_matches('_').is_empty() {
                    prefix
                } else {
                    format!("{prefix}_{}", safe_title.trim_matches('_'))
                };
                HistoryDocument {
                    stem,
                    content: format_one(e),
                }
            })
            .collect();
    }

    let combined = match fmt {
        HistoryFormat::Md => entries
            .iter()
            .map(|e| format_one(e))
            .collect::<Vec<_>>()
            .join("\n"),
        HistoryFormat::Txt => entries
            .iter()
            .map(|e| format_one(e))
            .collect::<Vec<_>>()
            .join("\n---\n\n"),
        HistoryFormat::Json => {
            let items: Vec<serde_json::Value> = entries
                .iter()
                .map(|e| {
                    serde_json::json!({
                        "id": e.id,
                        "ref": e.reference,
                        "title": e.title,
                        "createdAt": e.created_at,
                        "durationMs": e.duration_ms,
                        "wordCount": e.word_count,
                        "text": render_export_entry_text(e, include_text),
                        "rawText": e.raw_text,
                        "starred": e.starred,
                        "tags": e.tags,
                    })
                })
                .collect();
            serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".into())
        }
        HistoryFormat::Csv => {
            let mut out = String::from("created_at,title,word_count,duration_ms,text\n");
            for e in entries {
                out.push_str(&format_one(e));
                out.push('\n');
            }
            out
        }
        HistoryFormat::Srt => {
            let mut out = String::new();
            let mut cursor_ms = 0i64;
            for (idx, e) in entries.iter().enumerate() {
                let dur = e.duration_ms.max(1000);
                out.push_str(&format!(
                    "{}\n{} --> {}\n{}\n\n",
                    idx + 1,
                    format_srt_ts(cursor_ms, false),
                    format_srt_ts(cursor_ms + dur, false),
                    render_export_entry_text(e, include_text)
                ));
                cursor_ms += dur + 250;
            }
            out
        }
        HistoryFormat::Vtt => {
            let mut out = String::from("WEBVTT\n\n");
            let mut cursor_ms = 0i64;
            for e in entries {
                let dur = e.duration_ms.max(1000);
                out.push_str(&format!(
                    "{} --> {}\n{}\n\n",
                    format_srt_ts(cursor_ms, true),
                    format_srt_ts(cursor_ms + dur, true),
                    render_export_entry_text(e, include_text)
                ));
                cursor_ms += dur + 250;
            }
            out
        }
    };

    vec![HistoryDocument {
        stem: "openwhisper_history".into(),
        content: combined,
    }]
}

fn parse_export_format(fmt: &str) -> ow_platform::export::HistoryFormat {
    match fmt {
        "json" => ow_platform::export::HistoryFormat::Json,
        "csv" => ow_platform::export::HistoryFormat::Csv,
        "txt" => ow_platform::export::HistoryFormat::Txt,
        "srt" => ow_platform::export::HistoryFormat::Srt,
        "vtt" => ow_platform::export::HistoryFormat::Vtt,
        _ => ow_platform::export::HistoryFormat::Md,
    }
}

fn filter_export_entries<'a>(
    s: &'a AppState,
    exp: &HistoryExportState,
) -> Result<Vec<&'a ow_app::controller::UiHistoryEntry>, &'static str> {
    let Some(Ok(archive)) = &s.archive else {
        return Err("History is unavailable");
    };
    let parse = |value: &str| {
        let value = value.trim();
        if value.is_empty() {
            Ok(None)
        } else {
            value
                .parse::<NaiveDate>()
                .map(Some)
                .map_err(|_| "Enter a valid date in YYYY-MM-DD format")
        }
    };
    let from = parse(&exp.from_date.text)?;
    let to = parse(&exp.to_date.text)?;
    if from.zip(to).is_some_and(|(start, end)| start > end) {
        return Err("From date must be on or before To date");
    }
    Ok(archive
        .entries
        .iter()
        .zip(&archive.days)
        .filter_map(|(entry, day)| {
            if exp.starred_only && !entry.starred || exp.audio_only && entry.audio_path.is_none() {
                return None;
            }
            if from.is_some() || to.is_some() {
                let date = (*day)?;
                if from.is_some_and(|start| date < start) || to.is_some_and(|end| date > end) {
                    return None;
                }
            }
            Some(entry)
        })
        .collect())
}

fn export_rows<'a>(
    s: &'a AppState,
    exp: &HistoryExportState,
) -> Result<Vec<&'a UiHistoryEntry>, &'static str> {
    let mut rows = filter_export_entries(s, exp)?;
    if let Some(selected) = &exp.selected_ids {
        rows.retain(|entry| selected.contains(&entry.id));
        if rows.is_empty() {
            return Err("Select at least one recording that matches the filters");
        }
    } else if rows.is_empty() {
        return Err("No recordings match the export filters");
    }
    Ok(rows)
}

fn run_history_export(s: &mut AppState, tx: &mut Tx, save_to_disk: bool) {
    let Some(exp) = &s.history_export else { return };
    let matching = match export_rows(s, exp) {
        Ok(rows) => rows,
        Err(err) => {
            s.toast(err, ToastTone::Warning, tx);
            return;
        }
    };
    let fmt = parse_export_format(&exp.format);
    let separate = save_to_disk && exp.separate_files;
    let docs = build_history_export_documents(&matching, fmt, &exp.include_text, separate);
    let Some(first) = docs.first() else { return };
    if let Some(e) = &mut s.history_export {
        e.last_preview = Some(first.content.chars().take(600).collect());
    }
    if !save_to_disk {
        tx.copy(first.content.clone());
        s.toast("Export copied to clipboard", ToastTone::Success, tx);
    } else if let Some(b) = s.backend.clone() {
        b.save_history_export(fmt, separate, docs);
    } else {
        s.toast(
            "Disk export requires a live backend session",
            ToastTone::Info,
            tx,
        );
    }
}

fn export_picker(t: &Theme, exp: &HistoryExportState, entries: &[&UiHistoryEntry]) -> El {
    const PAGE_SIZE: usize = 6;
    let mut list = col().key("exp-picker").w_full().gap(6.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(
                text("Choose individual recordings")
                    .font(font(12.5, 560.0))
                    .color(t.text),
            )
            .child(switch(
                t,
                "exp-choose",
                "Choose individual recordings",
                exp.selected_ids.is_some(),
                |s, _| {
                    if let Some(e) = &mut s.history_export {
                        e.selected_ids = if e.selected_ids.is_some() {
                            None
                        } else {
                            Some(Default::default())
                        };
                        e.selection_page = 0;
                        e.selection_search = TextEdit::new("");
                    }
                },
            )),
    );
    let Some(selected) = &exp.selected_ids else {
        return list;
    };
    // Search only narrows the picker. Keep choices from other searches and pages.
    let selected_count = entries
        .iter()
        .filter(|entry| selected.contains(&entry.id))
        .count();
    let query = exp.selection_search.text.trim().to_lowercase();
    let visible: Vec<_> = entries
        .iter()
        .filter(|entry| {
            query.is_empty()
                || entry.title.to_lowercase().contains(&query)
                || entry.text.to_lowercase().contains(&query)
                || entry.raw_text.to_lowercase().contains(&query)
        })
        .collect();
    let pages = visible.len().div_ceil(PAGE_SIZE);
    let page = exp.selection_page.min(pages.saturating_sub(1));
    list = list
        .child(single_line_input(
            t,
            "exp-search",
            "Search recordings…",
            &exp.selection_search,
            |s| {
                let e = s.history_export.as_mut().expect("history export");
                e.selection_page = 0;
                &mut e.selection_search
            },
        ))
        .child(
            text(format!(
                "{selected_count} selected for export · {} shown by search",
                visible.len()
            ))
            .font(font(11.5, 520.0))
            .color(t.muted),
        );
    for entry in visible.into_iter().skip(page * PAGE_SIZE).take(PAGE_SIZE) {
        let id = entry.id.clone();
        let checked = selected.contains(&id);
        let title = [
            entry.title.as_str(),
            entry.text.as_str(),
            entry.raw_text.as_str(),
        ]
        .into_iter()
        .find(|v| !v.trim().is_empty())
        .unwrap_or("Empty transcript");
        let stamp = crate::widgets::short_timestamp(&entry.created_at);
        let label = format!(
            "{stamp}  ·  {}",
            title.trim().chars().take(96).collect::<String>()
        )
        .replace(['\r', '\n'], " ");
        list = list.child(
            row()
                .key(format!("exp-row-{id}"))
                .role("checkbox")
                .checked(checked)
                .label(label.clone())
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .fill(if checked { t.tint } else { t.surface })
                .hover_fill(t.hover)
                .on_press(move |s: &mut AppState| {
                    if let Some(ids) = s
                        .history_export
                        .as_mut()
                        .and_then(|e| e.selected_ids.as_mut())
                        && !ids.remove(&id)
                    {
                        ids.insert(id.clone());
                    }
                })
                .child(
                    el().size(16.0, 16.0)
                        .radius(4.0)
                        .center()
                        .border(1.0, if checked { t.accent } else { t.border_strong })
                        .child(if checked {
                            icon(&icons::CHECK, 12.0).color(t.accent_soft)
                        } else {
                            el()
                        }),
                )
                .child(
                    text(label)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(font(12.5, 480.0))
                        .color(t.text)
                        .truncate(),
                ),
        );
    }
    if pages > 1 {
        let mut pager = row()
            .key("exp-pager")
            .w_full()
            .center_y()
            .justify_between()
            .child(
                text(format!("Page {} of {pages}", page + 1))
                    .color(t.muted)
                    .font(font(12.0, 520.0)),
            );
        if page > 0 {
            pager = pager.child(
                pill_button(t, "exp-prev", "Previous", None, false).on_press(
                    move |s: &mut AppState| {
                        if let Some(e) = &mut s.history_export {
                            e.selection_page = page - 1;
                        }
                    },
                ),
            );
        }
        if page + 1 < pages {
            pager = pager.child(pill_button(t, "exp-next", "Next", None, false).on_press(
                move |s: &mut AppState| {
                    if let Some(e) = &mut s.history_export {
                        e.selection_page = page + 1;
                    }
                },
            ));
        }
        list = list.child(pager);
    }
    list
}

#[cfg(test)]
#[test]
fn export_uses_inclusive_local_days_and_ignores_the_sidebar_query() {
    use chrono::TimeZone;
    let mut state = crate::default_offline_state();
    state.history.truncate(1);
    let stamp = chrono::Local
        .with_ymd_and_hms(2025, 1, 2, 23, 57, 0)
        .unwrap();
    state.history[0].created_at = stamp.to_utc().to_rfc3339();
    let mut invalid = state.history[0].clone();
    invalid.created_at = "✓bad times🕐".to_owned();
    invalid.id = "invalid".into();
    state.history.push(invalid);
    state.history_export = Some(default_export_state());
    state.load_archive();
    state.history.clear();
    let mut exp = default_export_state();
    assert_eq!(filter_export_entries(&state, &exp).unwrap().len(), 2);
    assert_eq!(export_rows(&state, &exp).unwrap().len(), 2);
    exp.selected_ids = Some(Default::default());
    assert!(export_rows(&state, &exp).is_err());
    exp.selected_ids = Some(["invalid".to_owned()].into());
    exp.selection_search = TextEdit::new("other search");
    let selected = export_rows(&state, &exp).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].id, "invalid");
    exp.from_date = TextEdit::new("2025-01-02");
    assert!(export_rows(&state, &exp).is_err());
    exp.to_date = TextEdit::new("2025-01-02");
    assert_eq!(filter_export_entries(&state, &exp).unwrap().len(), 1);
    exp.to_date = TextEdit::new("2025-01-01");
    assert!(filter_export_entries(&state, &exp).is_err());
    exp.to_date = TextEdit::new("2025-02-30");
    assert!(filter_export_entries(&state, &exp).is_err());
}

#[must_use]
pub fn history_export_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(exp) = &s.history_export else {
        return el();
    };
    let mut fmt_row = row().w_full().gap(6.0).flex_wrap();
    for (val, lbl) in [
        ("md", "Markdown"),
        ("json", "JSON"),
        ("csv", "CSV"),
        ("txt", "Plain Text"),
        ("srt", "SRT"),
        ("vtt", "VTT"),
    ] {
        let on = exp.format == val || (val == "md" && exp.format == "markdown");
        fmt_row = fmt_row.child(
            pill_button(t, format!("exp-fmt-{val}"), lbl, None, on)
                .h(28.0)
                .px(9.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(e) = &mut s.history_export {
                        e.format = val.to_string();
                    }
                }),
        );
    }

    let mut version_row = row().w_full().gap(6.0);
    for (val, lbl) in [
        ("cleaned", "Cleaned"),
        ("raw", "Original Raw"),
        ("both", "Both"),
    ] {
        let on = exp.include_text == val;
        version_row = version_row.child(
            pill_button(t, format!("exp-ver-{val}"), lbl, None, on)
                .h(28.0)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(e) = &mut s.history_export {
                        e.include_text = val.to_string();
                    }
                }),
        );
    }

    if !matches!(s.archive, Some(Ok(_))) {
        return archive_status(s, t, w, "history-export", "Export History", |s, _| {
            s.history_export = None
        });
    }
    let matching = filter_export_entries(s, exp);

    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .child(section_label(t, "Export format"))
        .child(fmt_row)
        .child(section_label(t, "Transcript version"))
        .child(version_row)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .gap(4.0)
                        .child(
                            text("From date (YYYY-MM-DD)")
                                .font(font(11.0, 520.0))
                                .color(t.muted),
                        )
                        .child(single_line_input(
                            t,
                            "exp-from-date",
                            "e.g. 2026-01-01",
                            &exp.from_date,
                            |s| &mut s.history_export.as_mut().expect("history export").from_date,
                        )),
                )
                .child(
                    col()
                        .grow(1.0)
                        .gap(4.0)
                        .child(
                            text("To date (YYYY-MM-DD)")
                                .font(font(11.0, 520.0))
                                .color(t.muted),
                        )
                        .child(single_line_input(
                            t,
                            "exp-to-date",
                            "e.g. 2026-12-31",
                            &exp.to_date,
                            |s| &mut s.history_export.as_mut().expect("history export").to_date,
                        )),
                ),
        )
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
                                .font(font(12.5, 560.0))
                                .color(t.text),
                        )
                        .child(
                            text(match &matching {
                                Ok(rows) if rows.len() == 1 => "1 recording matches".to_owned(),
                                Ok(rows) => format!("{} recordings match", rows.len()),
                                Err(err) => err.to_string(),
                            })
                            .font(font(11.5, 420.0))
                            .color(if matching.is_err() {
                                t.amber_text
                            } else {
                                t.muted
                            }),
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
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Only entries with saved audio")
                        .font(font(12.5, 560.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "exp-audio-only",
                    "Audio entries only",
                    exp.audio_only,
                    |s, _| {
                        if let Some(e) = &mut s.history_export {
                            e.audio_only = !e.audio_only;
                        }
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Save each recording as a separate file")
                        .min_w(0.0)
                        .grow(1.0)
                        .wrap()
                        .font(font(12.5, 560.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "exp-separate",
                    "Separate files",
                    exp.separate_files,
                    |s, _| {
                        if let Some(e) = &mut s.history_export {
                            e.separate_files = !e.separate_files;
                        }
                    },
                )),
        )
        .child(export_picker(
            t,
            exp,
            matching.as_deref().unwrap_or_default(),
        ))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .child(
                    pill_button(
                        t,
                        "exp-save-disk",
                        if exp.separate_files {
                            "Save to Folder…"
                        } else {
                            "Save File…"
                        },
                        Some(&icons::SAVE),
                        true,
                    )
                    .grow(1.0)
                    .on_press(|s: &mut AppState, tx: &mut Tx| run_history_export(s, tx, true)),
                )
                .child(
                    pill_button(t, "exp-run", "Copy to Clipboard", Some(&icons::COPY), false)
                        .on_press(|s: &mut AppState, tx: &mut Tx| run_history_export(s, tx, false)),
                ),
        );

    if let Some(preview) = &exp.last_preview {
        body = body.child(
            card(t).gap(6.0).child(section_label(t, "Preview")).child(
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
        (
            (w - 48.0).min(620.0),
            (h - 48.0).min(if exp.selected_ids.is_some() {
                920.0
            } else {
                614.0
            }),
        ),
        |s, _| s.history_export = None,
        scroll_area("exp-scroll", body),
    )
}

// -----------------------------------------------------------------------------
// 3. Log Review & Redaction Modal (`LogShare.tsx` / `log_review.rs` parity)
// -----------------------------------------------------------------------------

#[must_use]
pub fn log_review_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    use ow_platform::logs::Kind as PK;
    let Some(lr) = &s.log_review else {
        return el();
    };
    let id = lr.review_id;
    let apply_review = |s: &mut AppState| {
        if let Some(l) = &s.log_review {
            let hidden = l.hidden_kinds();
            let words = l.parsed_custom_words();
            let marked = l.marked_only;
            let rid = l.review_id;
            if let Some(b) = s.backend.clone() {
                b.update_log_review_full(rid, hidden, words, marked);
            }
        }
    };

    let cat_chip = |key: &'static str, label: &'static str, kind: PK, active: bool| {
        let count = lr.counts.get(&kind).copied().unwrap_or(0);
        let caption = if count > 0 {
            format!("{label} ({count})")
        } else {
            label.to_string()
        };
        pill_button(t, key, caption, None, active)
            .h(26.0)
            .px(8.0)
            .on_press(move |s: &mut AppState| {
                if let Some(l) = &mut s.log_review {
                    match kind {
                        PK::Secret => l.hide_secret = !l.hide_secret,
                        PK::User => l.hide_user = !l.hide_user,
                        PK::File => l.hide_file = !l.hide_file,
                        PK::Computer => l.hide_computer = !l.hide_computer,
                        PK::Device => l.hide_device = !l.hide_device,
                        PK::Address => l.hide_address = !l.hide_address,
                        PK::Custom => l.hide_custom = !l.hide_custom,
                    }
                }
                apply_review(s);
            })
    };

    let toggles = row()
        .w_full()
        .gap(5.0)
        .flex_wrap()
        .center_y()
        .child(cat_chip("lr-secret", "Secrets", PK::Secret, lr.hide_secret))
        .child(cat_chip("lr-user", "Usernames", PK::User, lr.hide_user))
        .child(cat_chip("lr-file", "Files", PK::File, lr.hide_file))
        .child(cat_chip(
            "lr-comp",
            "Computers",
            PK::Computer,
            lr.hide_computer,
        ))
        .child(cat_chip("lr-dev", "Devices", PK::Device, lr.hide_device))
        .child(cat_chip(
            "lr-addr",
            "Addresses",
            PK::Address,
            lr.hide_address,
        ))
        .child(cat_chip("lr-cust", "Custom", PK::Custom, lr.hide_custom))
        .child(el().grow(1.0))
        .child(badge(
            format!("{} lines · {} redacted", lr.line_count, lr.redacted_count),
            t.green_text,
            t.green_wash,
        ));

    let custom_words_row = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            single_line_input(
                t,
                "lr-custom-words",
                "Extra words to hide (comma-separated)…",
                &lr.custom_words,
                |s| &mut s.log_review.as_mut().expect("log review").custom_words,
            )
            .grow(1.0),
        )
        .child(
            pill_button(t, "lr-apply-words", "Apply", Some(&icons::CHECK), false)
                .h(32.0)
                .on_press(move |s: &mut AppState| apply_review(s)),
        )
        .child(
            pill_button(
                t,
                "lr-marked-toggle",
                if lr.marked_only {
                    "Marked lines"
                } else {
                    "Whole log"
                },
                None,
                lr.marked_only,
            )
            .h(32.0)
            .on_press(move |s: &mut AppState| {
                if let Some(l) = &mut s.log_review {
                    l.marked_only = !l.marked_only;
                }
                apply_review(s);
            }),
        );

    let body = col()
        .w_full()
        .h_full()
        .padding(18.0)
        .gap(10.0)
        .child(
            text("Review every redaction category before sharing logs. Secrets, personal names, file paths, hostnames, devices, and IP addresses are scrubbed locally.")
                .font(font(12.2, 430.0).lh(17.5))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(toggles)
        .child(custom_words_row)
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
    let outcome = s
        .update_outcome
        .as_ref()
        .filter(|u| (u.channel == "beta") == s.settings.beta_channel);
    let rollback = s.update_modal.rollback_error.as_ref();
    let checked = outcome.is_some_and(|u| u.source_configured);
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
        .unwrap_or_else(|| "Check for updates to see the latest release notes.".into());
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
                            text(if rollback.is_some() {
                                "Previous update failed and was rolled back".into()
                            } else if s.update_checking {
                                "Checking for updates…".into()
                            } else if available {
                                format!("RustyWhisper {latest} is available")
                            } else if !checked {
                                "RustyWhisper".into()
                            } else {
                                "RustyWhisper is up to date".into()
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
                    if available {
                        "Update Ready"
                    } else if checked {
                        "Current"
                    } else {
                        "Installed"
                    },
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
                .child(section_label(
                    t,
                    if rollback.is_some() {
                        "Update error"
                    } else {
                        "Release notes"
                    },
                ))
                .child(
                    text(rollback.cloned().unwrap_or(notes))
                        .font(font(13.0, 420.0).lh(19.5))
                        .color(t.body)
                        .wrap()
                        .w_full(),
                ),
        );

    if s.update_modal.downloading {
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

    if s.update_needs_restart {
        body = body.child(
            row()
                .key("upd-restart-banner")
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(t.green_wash)
                .border(1.0, t.green.alpha(0.5))
                .child(
                    text("The updater is ready. Quit RustyWhisper to continue installation.")
                        .font(font(12.5, 560.0))
                        .color(t.green_text)
                        .wrap()
                        .grow(1.0),
                )
                .child(
                    pill_button(
                        t,
                        "upd-restart-now",
                        "Quit to Restart",
                        Some(&icons::REFRESH),
                        true,
                    )
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        crate::request_quit(s, tx);
                    }),
                ),
        );
    }

    let auto_check = s.settings.check_for_updates;
    let notify_upd = s.settings.notify_updates;
    let beta_chan = s.settings.beta_channel;
    body = body.child(
        card(t)
            .gap(6.0)
            .child(section_label(t, "Update preferences"))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text("Check automatically on startup")
                            .font(font(12.5, 520.0))
                            .color(t.text),
                    )
                    .child(switch(
                        t,
                        "upd-pref-auto",
                        "Check automatically",
                        auto_check,
                        move |s, _| {
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                check_for_updates: Some(!auto_check),
                                ..Default::default()
                            });
                        },
                    )),
            )
            .child(divider(t))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text("Show update notifications")
                            .font(font(12.5, 520.0))
                            .color(t.text),
                    )
                    .child(switch(
                        t,
                        "upd-pref-notify",
                        "Notify updates",
                        notify_upd,
                        move |s, _| {
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                notify_updates: Some(!notify_upd),
                                ..Default::default()
                            });
                        },
                    )),
            )
            .child(divider(t))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text("Include beta / pre-release builds")
                            .font(font(12.5, 520.0))
                            .color(t.text),
                    )
                    .child(switch(
                        t,
                        "upd-pref-beta",
                        "Beta channel",
                        beta_chan,
                        move |s, _| {
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                beta_channel: Some(!beta_chan),
                                ..Default::default()
                            });
                        },
                    )),
            ),
    );

    if let Some(msg) = &s.update_modal.status_message {
        body = body.child(text(msg.clone()).font(font(12.0, 500.0)).color(t.muted));
    }

    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .flex_wrap()
            .child(
                pill_button(t, "upd-check", "Check Again", Some(&icons::REFRESH), false)
                    .on_press(AppState::check_for_updates),
            )
            .child(
                pill_button(
                    t,
                    "upd-release-page",
                    "Release Page",
                    Some(&icons::EXTERNAL_LINK),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.open_update_release_page();
                    }
                }),
            )
            .child(
                if s.update_modal.downloading
                    && let Some(tx_id) = s.update_modal.transaction_id.clone()
                {
                    danger_button(t, "upd-cancel-dl", "Cancel", Some(&icons::X)).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.cancel_app_update(tx_id.clone());
                            } else {
                                s.update_modal.downloading = false;
                            }
                        },
                    )
                } else {
                    el()
                },
            )
            .child(el().grow(1.0))
            .child(
                if available
                    && !s.update_checking
                    && rollback.is_none()
                    && !dl_url.is_empty()
                    && !s.update_needs_restart
                    && !s.update_modal.downloading
                {
                    let target_ver = latest.clone();
                    pill_button(
                        t,
                        "upd-install",
                        "Download & Install",
                        Some(&icons::DOWNLOAD),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            s.update_modal.transaction_id = None;
                            s.update_modal.progress_pct = 0;
                            s.update_modal.status_message = None;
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
                },
            ),
    );

    modal_shell(
        t,
        "app-update-modal",
        "Software Updates",
        ((w - 56.0).min(600.0), (h - 56.0).min(560.0)),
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
                .child(section_label(t, "Capture checklist"))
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
        .child(section_label(t, "Profile name"))
        .child(single_line_input(
            t,
            "prof-ed-name",
            "e.g. Executive Summary, PR Review…",
            &ed.name,
            |s| &mut s.profile_editor.as_mut().expect("profile editor").name,
        ))
        .child(section_label(t, "AI instructions"))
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
                        .child(section_label(t, "Dedicated hotkey (optional)"))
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
                        .child(section_label(t, "Accent color"))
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
        .child(section_label(t, "Action name"))
        .child(single_line_input(
            t,
            "act-ed-name",
            "e.g. Create Linear Issue",
            &ed.name,
            |s| &mut s.action_editor.as_mut().expect("action editor").name,
        ))
        .child(section_label(t, "Action type"))
        .child(kind_row)
        .child(section_label(t, "Target URL / command / agent"))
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
                        .child(section_label(t, "Voice trigger phrase"))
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
                        .child(section_label(t, "Hotkey (optional)"))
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

pub fn apply_captured_hotkey(s: &mut AppState, field_key: &str, value: String) {
    let mut patch = UiAppSettingsPatch::default();
    match field_key {
        "recordToggleHotkey" => {
            s.settings.record_toggle_hotkey = value.clone();
            patch.record_toggle_hotkey = Some(value);
        }
        "cancelHotkey" => {
            s.settings.cancel_hotkey = value.clone();
            patch.cancel_hotkey = Some(value);
        }
        "minimizeTrayHotkey" => {
            s.settings.minimize_tray_hotkey = value.clone();
            patch.minimize_tray_hotkey = Some(value);
        }
        "commandModeHotkey" => {
            s.settings.command_mode_hotkey = value.clone();
            patch.command_mode_hotkey = Some(value);
        }
        "routeByVoiceHotkey" => {
            s.settings.route_by_voice_hotkey = value.clone();
            patch.route_by_voice_hotkey = Some(value);
        }
        "pasteOriginalHotkey" => {
            s.settings.paste_original_hotkey = value.clone();
            patch.paste_original_hotkey = Some(value);
        }
        "switchLanguageHotkey" => {
            s.settings.switch_language_hotkey = value.clone();
            patch.switch_language_hotkey = Some(value);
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
    use ow_platform::logs::Kind as PK;
    let mut counts = std::collections::BTreeMap::new();
    counts.insert(PK::Secret, 1);
    counts.insert(PK::User, 1);
    counts.insert(PK::File, 1);
    LogReviewUiState {
        review_id: 1,
        include_crash: true,
        hide_secret: true,
        hide_user: true,
        hide_file: true,
        hide_computer: true,
        hide_device: true,
        hide_address: true,
        hide_custom: true,
        marked_only: false,
        custom_words: TextEdit::new(""),
        counts,
        preview_text: "2026-12-29 14:02:11 INFO  ow_app::bootstrap - RustyWhisper Rune ready\n\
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
