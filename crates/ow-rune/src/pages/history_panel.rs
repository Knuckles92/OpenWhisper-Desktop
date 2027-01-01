//! The side panel at the right of the main window: History on Quick Record, saved walkthroughs
//! on Walkthrough and past meetings on Meeting Mode, with the tab that opens and closes it.

use crate::icons;
use crate::shell::HISTORY_WIDTH;
use crate::state::{
    AppState, ConfirmAction, ConfirmDialogState, DropdownMenu, Page, SavedRecordingAction,
    ToastTone,
};
use crate::theme::{Theme, font};
use crate::widgets::{day_words, fmt_clock, icon_button, local_day};
use chrono::Datelike;
use ow_app::controller::{UiHistoryEntry, UiMeetingSummary};
use ow_db::history::TranscriptVersion;
use ow_walkthrough::desktop::UiWalkthroughSummary;
use rune::{
    Color, El, Icon, ScrollSpec, SurfaceFit, TextEdit, Tx, col, el, icon, row, text, text_input,
};
use std::borrow::Cow;
use std::rc::Rc;

/// How many saved walkthroughs show their first screenshot.
pub const THUMBS_SHOWN: usize = 60;

/// The panel's name on each page.
#[must_use]
pub const fn name(page: Page) -> &'static str {
    match page {
        Page::QuickRecord => "History",
        Page::Walkthrough => "Walkthroughs",
        Page::Meeting => "Past Meetings",
    }
}

/// The tab that opens and closes the panel, `right` points from the window's or page's edge.
/// Its rounded right side is cut off, so it reads as part of that edge.
#[must_use]
pub fn edge_tab(s: &AppState, t: &Theme, right: f32) -> El {
    let open = s.history_open;
    let label = format!("{} {}", if open { "Close" } else { "Open" }, name(s.page));
    row()
        .key("history-edge-wrap")
        .pin(None, Some(0.0), Some(right), Some(0.0))
        .w(24.0)
        .clip_x()
        .center_y()
        .child(
            el().key("history-edge-open")
                .role("button")
                .label(label.clone())
                .help(format!("{label} (Ctrl+H)"))
                .focusable(true)
                .expanded(open)
                .size(32.0, 80.0)
                .pr(8.0)
                .shrink_by(0.0)
                .center()
                .radius(8.0)
                .fill(t.surface)
                .border(1.0, t.border)
                .hover_fill(t.hover)
                .on_press(|s: &mut AppState| s.history_open = !s.history_open)
                .child(
                    icon(
                        if open {
                            &icons::CHEVRON_RIGHT
                        } else {
                            &icons::CHEVRON_LEFT
                        },
                        14.0,
                    )
                    .color(t.muted),
                ),
        )
}

#[must_use]
pub fn sidebar(s: &AppState, t: &Theme) -> El {
    match s.page {
        Page::QuickRecord => history(s, t),
        Page::Walkthrough => walkthroughs(s, t),
        Page::Meeting => meetings(s, t),
    }
}

/// The panel's frame: a title row, a search box, and a list that scrolls.
fn panel(t: &Theme, label: &'static str, head: El, search: El, list: El) -> El {
    col()
        .key("history-sidebar")
        .role("complementary")
        .label(label)
        .w(HISTORY_WIDTH)
        .h_full()
        .fill(t.bg)
        .child(
            el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(1.0)
                .fill(t.border),
        )
        .child(
            col()
                .w_full()
                .px(16.0)
                .pt(16.0)
                .gap(12.0)
                .child(head)
                .child(search),
        )
        .child(
            col()
                .key("history-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list.w_full().px(16.0).pt(12.0).pb(16.0).gap(12.0)),
        )
}

fn title(t: &Theme, words: &'static str) -> El {
    text(words).font(font(16.0, 700.0).lh(22.0)).color(t.text)
}

/// `☰`, the title and the calendar, as on History and Past Meetings.
fn menu_head(t: &Theme, words: &'static str, menu: DropdownMenu, menu_key: &'static str) -> El {
    row()
        .w_full()
        .h(28.0)
        .gap(8.0)
        .center_y()
        .child(
            icon_button(t, menu_key, "More", &icons::MENU, t.muted, 28.0)
                .on_press(move |s: &mut AppState| s.open_menu(menu, menu_key)),
        )
        .child(title(t, words).grow(1.0))
        .child(calendar_button(t))
}

/// A calendar page with today's date on it.
fn calendar_button(t: &Theme) -> El {
    let today = chrono::Local::now().day().to_string();
    let hint = "See history on a calendar (Ctrl+Shift+D)";
    let ring = |x: f32| el().absolute(x, 5.5).size(1.4, 3.5).fill(t.muted);
    el().key("hist-calendar-btn")
        .role("button")
        .label(hint)
        .help(hint)
        .focusable(true)
        .size(28.0, 28.0)
        .radius(14.0)
        .hover_fill(t.hover)
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .child(
            col()
                .absolute(6.0, 7.0)
                .size(16.0, 15.0)
                .radius(3.5)
                .clip_rounded(3.5)
                .border(1.4, t.muted)
                .child(el().w_full().h(4.5).fill(t.muted))
                .child(
                    row()
                        .w_full()
                        .grow(1.0)
                        .center()
                        .child(text(today).font(font(8.0, 700.0).lh(9.0)).color(t.muted)),
                )
                .a11y_hidden(),
        )
        .child(ring(9.8).a11y_hidden())
        .child(ring(16.8).a11y_hidden())
        .on_press(|s: &mut AppState| s.open_history_calendar())
}

fn search(
    t: &Theme,
    key: &'static str,
    hint: &'static str,
    edit: &TextEdit,
    lens: fn(&mut AppState) -> &mut TextEdit,
    clear: fn(&mut AppState, &mut Tx),
) -> El {
    row()
        .key(format!("{key}-box"))
        .w_full()
        .h(32.0)
        .pl(12.0)
        .pr(4.0)
        .center_y()
        .radius(8.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .focus_within_ring(1.0, 0.0, t.accent)
        .focus_within_flat()
        .child(
            text_input(edit, font(12.0, 440.0).lh(18.0))
                .key(key)
                .label(hint)
                .single_line()
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .color(t.text)
                .placeholder(hint, t.muted)
                .on_edit(lens),
        )
        .children((!edit.text.is_empty()).then(|| {
            icon_button(
                t,
                format!("{key}-clear"),
                "Clear search",
                &icons::X,
                t.muted,
                24.0,
            )
            .on_press(clear)
        }))
}

fn count_line(t: &Theme, words: String) -> El {
    text(words)
        .font(font(11.0, 600.0).lh(15.0))
        .color(t.muted)
        .w_full()
        .pt(4.0)
        .pl(3.0)
}

/// The cards of a list, building only those near the view. `shown` holds their places in
/// `all`; `name` is the key each card is found by.
fn cards<T: 'static>(
    t: &Theme,
    key: &'static str,
    shown: Vec<usize>,
    usual_height: f32,
    all: fn(&AppState) -> &[T],
    name: fn(&T) -> String,
    build: fn(&AppState, &Theme, &T) -> El,
) -> El {
    let t = *t;
    let shown = Rc::new(shown);
    let keys = Rc::clone(&shown);
    col()
        .key(key)
        .w_full()
        .gap(12.0)
        .virtual_overscan(1.0, 0.5)
        .virtual_rows(
            shown.len(),
            usual_height,
            move |s: &AppState, i| {
                keys.get(i).and_then(|&at| all(s).get(at)).map_or_else(
                    || Cow::Owned(format!("{key}-{i}")),
                    |item| Cow::Owned(name(item)),
                )
            },
            move |s: &AppState, i| {
                shown
                    .get(i)
                    .and_then(|&at| all(s).get(at))
                    .map_or_else(el, |item| build(s, &t, item))
            },
        )
}

fn empty(t: &Theme, words: &'static str) -> El {
    text(words)
        .font(font(12.0, 440.0).lh(17.0))
        .color(t.faint)
        .wrap()
        .w_full()
        .py(8.0)
}

/// One entry in any of the three lists.
fn card(t: &Theme, key: String, label: String, selected: bool) -> El {
    let fill = if selected {
        t.accent.alpha(0.16)
    } else {
        t.surface.alpha(0.5)
    };
    col()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .px(14.0)
        .py(12.0)
        .radius(12.0)
        .fill(fill)
        .border(
            1.0,
            if selected {
                t.accent.alpha(0.55)
            } else {
                t.border.alpha(0.6)
            },
        )
        .hover_fill(if selected { fill } else { t.hover.alpha(0.6) })
        .hover_border(t.accent.alpha(if selected { 0.55 } else { 0.35 }))
        .focus_ring(1.5, 0.0, t.focus_ring_color())
}

/// A small tinted label with an outline, as on every card.
pub(super) fn chip(words: impl Into<String>, ink: Color, wash: Color) -> El {
    row()
        .h(20.0)
        .px(8.0)
        .center()
        .shrink_by(0.0)
        .max_w(150.0)
        .radius(6.0)
        .fill(wash.alpha(0.13))
        .border(1.0, wash.alpha(0.26))
        .child(
            text(words.into())
                .font(font(10.0, 600.0).lh(14.0))
                .color(ink)
                .truncate()
                .min_w(0.0),
        )
}

/// `R-042`; a press copies it.
pub(super) fn reference(s: &AppState, t: &Theme, words: &str) -> El {
    let key = format!("panel-ref-{words}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| *k == key);
    let copy = words.to_owned();
    let ink = if copied { t.green_text } else { t.accent_soft };
    row()
        .key(key.clone())
        .role("button")
        .label(format!("Copy reference {words}"))
        .help(if copied {
            format!("Copied {words}")
        } else {
            format!("Copy reference {words}")
        })
        .focusable(true)
        .h(17.0)
        .px(6.0)
        .center()
        .shrink_by(0.0)
        .radius(5.0)
        .fill(ink.alpha(0.12))
        .border(1.0, ink.alpha(0.45))
        .hover_fill(ink.alpha(0.22))
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .on_press(move |s: &mut AppState, tx: &mut Tx| s.copy_text(key.clone(), copy.clone(), tx))
        .child(
            text(words.to_owned())
                .font(font(11.0, 700.0).lh(14.0))
                .color(ink),
        )
}

/// The quiet and the green button under a recording.
fn small_button(
    t: &Theme,
    key: String,
    words: &'static str,
    mark: Option<&'static Icon>,
    go: bool,
) -> El {
    let ink = if go { t.green_text } else { t.body };
    let wash = if go { t.green } else { t.muted };
    row()
        .key(key)
        .role("button")
        .label(words)
        .focusable(true)
        .h(28.0)
        .px(12.0)
        .gap(6.0)
        .center()
        .shrink_by(0.0)
        .radius(7.0)
        .fill(wash.alpha(0.12))
        .border(1.0, wash.alpha(if go { 0.28 } else { 0.18 }))
        .hover_fill(if go {
            t.green.alpha(0.22)
        } else {
            t.accent.alpha(0.14)
        })
        .hover_border(if go {
            t.green.alpha(0.45)
        } else {
            t.accent.alpha(0.35)
        })
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .children(mark.map(|m| icon(m, 11.0).color(ink)))
        .child(
            text(words)
                .font(font(11.0, 600.0).lh(15.0))
                .color(ink)
                .a11y_hidden(),
        )
}

/// "Dec 31, 2026 09:42 AM", in local time.
pub(super) fn when(iso: &str, format: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(iso) {
        Ok(stamp) => stamp
            .with_timezone(&chrono::Local)
            .format(format)
            .to_string(),
        Err(_) => iso.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

/// Ask for History again with the search and filters as they are now.
pub fn requery(s: &AppState) {
    if let Some(b) = &s.backend {
        b.query_history(
            s.history_query.text.clone(),
            s.history_starred_only,
            s.history_source_filter.clone(),
        );
    }
}

fn clear_history_search(s: &mut AppState, _: &mut Tx) {
    s.history_query = TextEdit::new("");
    s.history_pending_query.clear();
    s.history_last_query.clear();
    s.history_search_debounce_secs = 0.0;
    requery(s);
}

/// The entries the panel filters: the whole archive for a chosen day, else the recent ones.
fn entries(s: &AppState) -> &[UiHistoryEntry] {
    if s.history_day_filter.is_some() {
        s.archive
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(&[][..], |a| a.entries.as_slice())
    } else {
        &s.history
    }
}

/// The places in [`entries`] that match the search and filters.
fn shown_entries(s: &AppState) -> Vec<usize> {
    let day = s
        .history_day_filter
        .and_then(|(y, m, d)| chrono::NaiveDate::from_ymd_opt(y, m, d));
    let query = s.history_query.text.trim().to_lowercase();
    let search_here = !query.is_empty() && (s.backend.is_none() || day.is_some());
    entries(s)
        .iter()
        .enumerate()
        .filter(|(_, e)| !s.history_starred_only || e.starred)
        .filter(|(_, e)| {
            s.history_source_filter
                .as_ref()
                .is_none_or(|source| e.source.eq_ignore_ascii_case(source))
        })
        .filter(|(_, e)| day.is_none() || local_day(&e.created_at) == day)
        .filter(|(_, e)| {
            !search_here
                || e.text.to_lowercase().contains(&query)
                || e.title.to_lowercase().contains(&query)
        })
        .map(|(at, _)| at)
        .collect()
}

fn history(s: &AppState, t: &Theme) -> El {
    let shown = shown_entries(s);
    let mut list = col();
    if !s.retry_queue.is_empty() || s.retry_batch.is_some() {
        list = list.child(retry_group(s, t));
    }
    if shown.is_empty() {
        let filtered = !s.history_query.text.trim().is_empty()
            || s.history_starred_only
            || s.history_source_filter.is_some()
            || s.history_day_filter.is_some();
        list = list.children(filter_chips(s, t)).child(empty(
            t,
            if filtered {
                "No matching entries"
            } else {
                "No history yet"
            },
        ));
    } else {
        list = list
            .child(count_line(
                t,
                if shown.len() == 1 {
                    "1 entry".to_owned()
                } else {
                    format!("{} entries", shown.len())
                },
            ))
            .children(filter_chips(s, t))
            .child(cards(
                t,
                "hist-rows",
                shown,
                150.0,
                entries,
                |e| format!("hist-row-{}", e.id),
                history_card,
            ));
    }
    panel(
        t,
        "History",
        menu_head(t, "History", DropdownMenu::History, "hist-menu-btn"),
        search(
            t,
            "history-search-input",
            "Search history…",
            &s.history_query,
            |s| &mut s.history_query,
            clear_history_search,
        ),
        list,
    )
}

/// The filters that are on; pressing one takes it off. Nothing while none is.
fn filter_chips(s: &AppState, t: &Theme) -> Option<El> {
    let filter = |key: &'static str, words: String| {
        row()
            .key(key)
            .role("button")
            .label(format!("Remove filter: {words}"))
            .focusable(true)
            .h(24.0)
            .px(9.0)
            .gap(6.0)
            .center()
            .radius(12.0)
            .fill(t.tint)
            .border(1.0, t.accent.alpha(0.4))
            .hover_border(t.accent)
            .child(
                text(words)
                    .font(font(11.0, 600.0).lh(15.0))
                    .color(t.accent_soft)
                    .a11y_hidden(),
            )
            .child(icon(&icons::X, 10.0).color(t.accent_soft))
    };
    let source = s.history_source_filter.as_deref().map(source_name);
    let none = s.history_day_filter.is_none() && source.is_none() && !s.history_starred_only;
    if none {
        return None;
    }
    let chips = row()
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .children(s.history_day_filter.map(|(y, m, d)| {
            filter("hist-day-chip-clear", format!("{y:04}-{m:02}-{d:02}"))
                .on_press(|s: &mut AppState| s.history_day_filter = None)
        }))
        .children(source.map(|words| {
            filter("hist-source-chip-clear", words.to_owned()).on_press(|s: &mut AppState| {
                s.history_source_filter = None;
                requery(s);
            })
        }))
        .children(s.history_starred_only.then(|| {
            filter("hist-star-chip-clear", "Starred".to_owned()).on_press(|s: &mut AppState| {
                s.history_starred_only = false;
                requery(s);
            })
        }));
    Some(chips)
}

/// A History source's name in the filter menu.
#[must_use]
pub fn source_name(source: &str) -> &'static str {
    match source {
        "dictation" => "Dictations",
        "meeting" => "Meetings",
        "upload" => "Files",
        _ => "Other",
    }
}

pub(super) fn kind_words(source: &str) -> &'static str {
    match source {
        "failed_recording" => "Transcription failed",
        "command" => "Command",
        "transform" => "Transform",
        "walkthrough" => "Walkthrough",
        _ => "",
    }
}

/// "Parakeet Unified EN 0.6B" for a model this computer lists, else its id.
pub(super) fn model_name(s: &AppState, id: &str) -> String {
    s.models
        .iter()
        .find(|m| m.id == id)
        .map_or_else(|| id.to_owned(), |m| m.name.clone())
}

fn cleanup_words(entry: &UiHistoryEntry) -> String {
    let level = entry
        .details
        .as_ref()
        .and_then(|d| d.cleanup_level.as_deref())
        .unwrap_or_default();
    match level {
        "" => "✦ AI cleanup".to_owned(),
        level => format!("✦ {}{}", level[..1].to_uppercase(), &level[1..]),
    }
}

fn history_card(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let failed = entry.source == "failed_recording";
    let kind = kind_words(&entry.source);
    let mut chips = Vec::new();
    if !kind.is_empty() {
        chips.push(chip(kind, t.amber_text, t.amber));
    }
    if entry.audio_path.is_some() {
        let size = entry.details.as_ref().and_then(|d| d.file_size_bytes);
        chips.push(chip(
            size.map_or_else(|| "Audio".to_owned(), file_size),
            t.muted,
            t.muted,
        ));
    }
    if entry.version == Some(TranscriptVersion::Original) {
        chips.push(chip("Original", t.muted, t.muted));
    } else if entry.cleaned_up {
        chips.push(chip(cleanup_words(entry), t.purple_text, t.purple));
    }
    chips.extend(
        entry
            .app_context
            .as_ref()
            .filter(|a| !a.trim().is_empty())
            .map(|a| chip(a.trim().to_owned(), t.muted, t.muted)),
    );
    chips.extend(
        entry
            .origin_device_name
            .as_ref()
            .map(|host| chip(format!("On {host}"), t.green_text, t.green)),
    );
    if entry
        .annotations
        .as_ref()
        .is_some_and(|a| !a.trim().is_empty())
        || !entry.tags.is_empty()
    {
        let note = match entry.tags.len() {
            0 => "✦ Note".to_owned(),
            n => format!("✦ Note · {n}"),
        };
        chips.push(chip(note, t.purple_text, t.purple));
    }

    let named = if entry.title.trim().is_empty() {
        entry.source_name.as_deref().unwrap_or_default()
    } else {
        entry.title.trim()
    };
    let preview: String = if failed {
        if entry.audio_path.is_some() {
            "Audio saved. Retry with the currently selected speech engine.".to_owned()
        } else {
            "The saved audio is no longer available.".to_owned()
        }
    } else {
        entry.text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let open = entry.clone();
    let menu = entry.id.clone();
    let mut item = card(
        t,
        format!("hist-row-{}", entry.id),
        format!("Open {named}"),
        false,
    )
    .gap(10.0)
    .on_press(move |s: &mut AppState| s.open_history_entry(open.clone()))
    .on_secondary_press(move |s: &mut AppState, at, _| {
        s.open_entry_menu(menu.clone(), [at.x, at.y]);
    })
    .child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .children(entry.reference.as_ref().map(|r| reference(s, t, r)))
            .child(
                text(when(&entry.created_at, "%b %d, %Y %I:%M %p"))
                    .font(font(12.5, 440.0).lh(17.0))
                    .color(t.muted)
                    .shrink_by(0.0),
            )
            .child(el().grow(1.0))
            .children(entry.starred.then(|| {
                icon(&icons::STAR, 12.0)
                    .color(t.amber_text)
                    .label("Starred")
            }))
            .children((!entry.model_id.is_empty()).then(|| {
                chip(model_name(s, &entry.model_id), t.accent_soft, t.accent)
                    .max_w(120.0)
                    .min_w(0.0)
                    .shrink_by(1.0)
                    .help(entry.model_id.clone())
            })),
    )
    .children((!chips.is_empty()).then(|| row().w_full().gap(6.0).flex_wrap().children(chips)))
    .children((!named.is_empty()).then(|| {
        text(named.to_owned())
            .font(font(14.0, 650.0).lh(18.0))
            .color(t.text)
            .wrap()
            .max_lines(2)
            .w_full()
    }))
    .child(
        text(preview)
            .font(font(13.5, 420.0).lh(17.0))
            .color(t.body)
            .wrap()
            .max_lines(3)
            .w_full(),
    );
    if entry.audio_path.is_some() {
        item = item.child(audio_footer(s, t, entry, failed));
    }
    if failed && entry.origin_device_id.is_none() {
        item = item.child(recovery_buttons(s, t, entry));
    }
    item
}

pub(super) fn file_size(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1.0 {
        format!("{mb:.1} MB")
    } else {
        format!("{:.0} KB", (bytes as f64 / 1024.0).max(1.0))
    }
}

fn audio_footer(s: &AppState, t: &Theme, entry: &UiHistoryEntry, failed: bool) -> El {
    let path = entry.audio_path.clone().unwrap_or_default();
    let playing = s.playback.playing && s.playback.path.as_ref() == Some(&path);
    let id = entry.id.clone();
    let scope = entry.origin_device_id.clone();
    row()
        .w_full()
        .pt(2.0)
        .gap(8.0)
        .center_y()
        .child(
            small_button(
                t,
                format!("hist-play-{id}"),
                if playing { "Stop" } else { "Play" },
                Some(if playing {
                    &icons::SQUARE
                } else {
                    &icons::PLAY
                }),
                false,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if s.is_busy_dictating() || s.meeting_recording || s.walkthrough_recording {
                    s.toast(
                        "Finish active recording before playing audio",
                        ToastTone::Warning,
                        tx,
                    );
                } else if let Some(b) = s.backend.clone() {
                    if playing {
                        b.stop_audio_playback();
                    } else {
                        b.play_audio_file(path.clone());
                    }
                }
            }),
        )
        .children((entry.duration_ms > 0).then(|| {
            text(fmt_clock((entry.duration_ms / 1000) as u64))
                .font(font(10.0, 440.0).lh(14.0))
                .color(t.faint)
        }))
        .child(el().grow(1.0))
        .children(s.retry_batch.is_none().then(|| {
            small_button(
                t,
                format!("rq-retry-{id}"),
                if failed {
                    "Retry transcription"
                } else {
                    "Transcribe again"
                },
                None,
                true,
            )
            .on_press(move |s: &mut AppState| {
                let action = if failed {
                    SavedRecordingAction::Retry {
                        queued: s.retry_queue.iter().any(|e| e.id == id),
                    }
                } else {
                    SavedRecordingAction::Transcribe {
                        scope: scope.clone(),
                    }
                };
                s.review_saved_recording(id.clone(), action);
            })
        }))
}

fn recovery_buttons(s: &AppState, t: &Theme, entry: &UiHistoryEntry) -> El {
    let queued = s.retry_queue.iter().any(|e| e.id == entry.id);
    let keep = entry.id.clone();
    let discard = entry.id.clone();
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(if queued {
            small_button(t, format!("rq-keep-{}", entry.id), "Keep", None, false)
                .help("Remove from Needs retry and keep in History for manual retry")
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.keep_failed_recording(keep.clone());
                    }
                })
        } else {
            text("Kept in History")
                .font(font(12.0, 440.0).lh(16.0))
                .color(t.muted)
        })
        .child(el().grow(1.0))
        .child(
            small_button(t, format!("rq-disc-{}", entry.id), "Discard", None, false)
                .help("Delete this History entry and its saved audio")
                .on_press(move |s: &mut AppState| {
                    s.confirm_dialog = Some(ConfirmDialogState {
                        title: "Discard failed recording?".into(),
                        message: "This permanently deletes the failed recording and its saved audio file.".into(),
                        confirm_label: "Discard".into(),
                        danger: true,
                        action: ConfirmAction::DeleteHistoryEntry {
                            id: discard.clone(),
                            delete_audio: None,
                            failed_only: true,
                        },
                    });
                }),
        )
}

fn retry_group(s: &AppState, t: &Theme) -> El {
    let all = match &s.retry_batch {
        Some(batch) if batch.canceled => Some("Stopping…".to_owned()),
        Some(batch) => Some(format!(
            "Cancel {}/{}",
            batch.total - batch.remaining.len(),
            batch.total
        )),
        None => s
            .retry_queue
            .iter()
            .any(|e| e.audio_path.is_some())
            .then(|| "Retry all".to_owned()),
    };
    col()
        .key("hist-retry-queue")
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(count_line(t, format!("Needs retry ({})", s.retry_queue.len())).grow(1.0))
                .children(all.map(|words| {
                    small_button(t, "hist-retry-all".into(), "", None, true)
                        .label(words.clone())
                        .child(
                            text(words)
                                .font(font(11.0, 600.0).lh(15.0))
                                .color(t.green_text)
                                .a11y_hidden(),
                        )
                        .on_press(|s: &mut AppState| s.toggle_retry_all())
                })),
        )
        .children(s.retry_queue.iter().map(|e| history_card(s, t, e)))
}

/// Removes an entry, and its audio when the reader ticks that in the dialog. With asking
/// turned off, the audio stays on disk.
pub fn delete(s: &mut AppState, entry: &UiHistoryEntry, tx: &mut Tx) {
    if !s.asks_before_deleting_entry(entry) {
        s.delete_history_entry(&entry.id, false, false, tx);
        return;
    }
    let audio = entry.audio_path.is_some() && entry.origin_device_id.is_none();
    s.confirm_dialog = Some(ConfirmDialogState {
        title: "Delete this transcription?".into(),
        message: "This removes the entry from History.".into(),
        confirm_label: "Delete".into(),
        danger: true,
        action: ConfirmAction::DeleteHistoryEntry {
            id: entry.id.clone(),
            delete_audio: audio.then_some(false),
            failed_only: false,
        },
    });
}

// ---------------------------------------------------------------------------
// Walkthroughs
// ---------------------------------------------------------------------------

fn matches(query: &TextEdit, parts: &[&str]) -> bool {
    let query = query.text.trim().to_lowercase();
    query.is_empty() || parts.iter().any(|p| p.to_lowercase().contains(&query))
}

fn walkthroughs(s: &AppState, t: &Theme) -> El {
    let shown: Vec<_> = s
        .walkthroughs
        .iter()
        .enumerate()
        .filter(|(_, w)| {
            matches(
                &s.walkthrough_query,
                &[&w.title, w.reference.as_deref().unwrap_or_default()],
            )
        })
        .map(|(at, _)| at)
        .collect();
    let list = if shown.is_empty() {
        col().child(empty(
            t,
            if s.walkthroughs.is_empty() {
                "No walkthroughs yet"
            } else {
                "No matching walkthroughs"
            },
        ))
    } else {
        col()
            .child(count_line(
                t,
                format!(
                    "{} walkthrough{}",
                    shown.len(),
                    if shown.len() == 1 { "" } else { "s" }
                ),
            ))
            .child(cards(
                t,
                "sb-wt-rows",
                shown,
                190.0,
                |s| &s.walkthroughs,
                |w| format!("sb-wt-{}", w.id),
                walkthrough_card,
            ))
    };
    let head = row()
        .w_full()
        .h(28.0)
        .center_y()
        .child(title(t, "Walkthroughs").grow(1.0))
        .child(
            text("Open library")
                .key("sb-wt-library")
                .role("button")
                .label("Open library")
                .help("Review, fix, copy and delete walkthroughs")
                .focusable(true)
                .font(font(12.0, 600.0).lh(16.0))
                .color(t.accent_soft)
                .on_press(|s: &mut AppState| crate::pages::walkthrough::open_library(s)),
        );
    panel(
        t,
        "Walkthroughs",
        head,
        search(
            t,
            "sb-wt-search",
            "Search walkthroughs…",
            &s.walkthrough_query,
            |s| &mut s.walkthrough_query,
            |s, _| s.walkthrough_query = TextEdit::new(""),
        ),
        list,
    )
}

fn walkthrough_card(s: &AppState, t: &Theme, w: &UiWalkthroughSummary) -> El {
    let id = w.id.clone();
    let named = if w.title.trim().is_empty() {
        "Untitled walkthrough"
    } else {
        w.title.trim()
    };
    let selected = s
        .selected_walkthrough
        .as_ref()
        .is_some_and(|d| d.id == w.id);
    card(t, format!("sb-wt-{id}"), format!("Open {named}"), selected)
        .gap(6.0)
        .on_press(move |s: &mut AppState| {
            super::walkthrough::select_walkthrough(s, &id);
        })
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .children(w.reference.as_ref().map(|r| reference(s, t, r)))
                .child(
                    text(format!(
                        "{} · {}",
                        day_words(&w.created_at),
                        when(&w.created_at, "%-I:%M %p")
                    ))
                    .font(font(12.0, 440.0).lh(16.0))
                    .color(t.muted)
                    .truncate()
                    .grow(1.0),
                )
                .children(if w.status == "interrupted" {
                    Some(chip("Interrupted", t.amber_text, t.amber))
                } else {
                    w.written_up
                        .then(|| chip("AI write-up", t.accent_soft, t.accent))
                }),
        )
        .child(
            text(named.to_owned())
                .font(font(14.0, 600.0).lh(18.0))
                .color(t.text)
                .wrap()
                .max_lines(3)
                .w_full(),
        )
        .children(s.media.pixels(&format!("wt-thumb-{}", w.id)).map(|shot| {
            el().w_full()
                .h(100.0)
                .radius(8.0)
                .pixels_fit(shot, SurfaceFit::Fill)
        }))
        .child(
            text(format!(
                "{} screenshot{} · {}",
                w.shot_count,
                if w.shot_count == 1 { "" } else { "s" },
                fmt_clock(w.duration_sec)
            ))
            .font(font(11.0, 440.0).lh(15.0))
            .color(t.faint),
        )
}

// ---------------------------------------------------------------------------
// Past meetings
// ---------------------------------------------------------------------------

fn meetings(s: &AppState, t: &Theme) -> El {
    let shown: Vec<_> = s
        .meetings
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            matches(
                &s.meeting_query,
                &[
                    &m.title,
                    m.reference.as_deref().unwrap_or_default(),
                    m.preview_text.as_deref().unwrap_or_default(),
                ],
            )
        })
        .map(|(at, _)| at)
        .collect();
    let list = if shown.is_empty() {
        col().child(empty(
            t,
            if s.meetings.is_empty() {
                "No past meetings yet"
            } else {
                "No matching meetings"
            },
        ))
    } else {
        col()
            .child(count_line(
                t,
                format!(
                    "{} meeting{}",
                    shown.len(),
                    if shown.len() == 1 { "" } else { "s" }
                ),
            ))
            .child(cards(
                t,
                "sb-mtg-rows",
                shown,
                150.0,
                |s| &s.meetings,
                |m| format!("sb-mtg-{}", m.id),
                meeting_card,
            ))
    };
    panel(
        t,
        "Past Meetings",
        menu_head(
            t,
            "Past Meetings",
            DropdownMenu::PastMeetings,
            "sb-mtg-menu-btn",
        ),
        search(
            t,
            "sb-mtg-search",
            "Search meetings…",
            &s.meeting_query,
            |s| &mut s.meeting_query,
            |s, _| s.meeting_query = TextEdit::new(""),
        ),
        list,
    )
}

fn meeting_length(seconds: i64) -> String {
    let minutes = seconds / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => format!("{seconds} sec"),
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

fn meeting_card(s: &AppState, t: &Theme, m: &UiMeetingSummary) -> El {
    let id = m.id.clone();
    let named = if m.title.trim().is_empty() {
        "Untitled meeting"
    } else {
        m.title.trim()
    };
    let selected = s.selected_meeting.as_ref().is_some_and(|d| d.id == m.id);
    let nothing_heard = m.word_count == 0;
    let warning = if m.failed_start {
        Some("Meeting failed to start")
    } else if nothing_heard && m.has_audio == Some(false) {
        Some("No audio or transcript captured")
    } else if nothing_heard {
        Some("No transcript captured")
    } else {
        None
    };
    let meta = |words: String| text(words).font(font(11.5, 440.0).lh(16.0)).color(t.muted);
    card(t, format!("sb-mtg-{id}"), format!("Open {named}"), selected)
        .gap(10.0)
        .on_press(move |s: &mut AppState| s.select_meeting(id.clone()))
        .child(
            text(named.to_owned())
                .font(font(14.0, 650.0).lh(18.0))
                .color(t.text)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .children(m.reference.as_ref().map(|r| reference(s, t, r)))
                .child(meta(when(&m.started_at, "%b %d, %Y · %I:%M %p")).truncate()),
        )
        .children(
            m.preview_text
                .as_ref()
                .filter(|p| !p.trim().is_empty())
                .map(|p| {
                    text(p.trim().to_owned())
                        .font(font(13.0, 420.0).lh(17.0))
                        .color(t.body)
                        .wrap()
                        .max_lines(3)
                        .w_full()
                }),
        )
        .children(warning.map(|words| {
            text(words)
                .font(font(11.0, 440.0).lh(15.0))
                .color(t.amber_text)
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(meta(meeting_length(m.duration_sec)))
                .children(
                    m.has_insights
                        .then(|| pill(t.green_text, t.green, "Insights ready")),
                )
                .children((m.has_notes && !m.has_insights).then(|| pill(t.muted, t.muted, "Notes")))
                .children(
                    m.origin_device_name
                        .as_ref()
                        .map(|host| pill(t.muted, t.muted, &format!("From {host}"))),
                ),
        )
}

fn pill(ink: Color, wash: Color, words: &str) -> El {
    chip(words, ink, wash).radius(10.0).border(0.0, wash)
}
