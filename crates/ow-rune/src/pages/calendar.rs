//! The History calendar: a month of days with their recordings, the twelve months around it, and
//! the chosen day's recordings.

use super::history_panel::{reference, when};
use crate::app_models::HistoryCalendarState;
use crate::history_archive::Archive;
use crate::icons;
use crate::state::{AppState, Page};
use crate::theme::{Theme, font};
use crate::widgets::{fmt_duration_ms, pill_button, scroll_area, window_dialog};
use chrono::{Datelike as _, Days, NaiveDate};
use ow_app::controller::{UiHistoryEntry, UiMeetingSummary};
use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, text};

const KINDS: [&str; 3] = ["Dictations", "Files", "Meetings"];
const KIND: [&str; 3] = ["Dictation", "File", "Meeting"];

#[derive(Clone, Copy)]
enum Record<'a> {
    Entry(&'a UiHistoryEntry),
    Meeting(&'a UiMeetingSummary),
}

impl Record<'_> {
    fn kind(self) -> usize {
        match self {
            Self::Entry(e) if e.source == "upload" => 1,
            Self::Entry(e) if e.source != "meeting" => 0,
            _ => 2,
        }
    }

    fn id(&self) -> &str {
        match self {
            Self::Entry(e) => &e.id,
            Self::Meeting(m) => &m.id,
        }
    }

    fn at(&self) -> &str {
        match self {
            Self::Entry(e) => &e.created_at,
            Self::Meeting(m) => &m.started_at,
        }
    }

    fn duration_ms(self) -> i64 {
        match self {
            Self::Entry(e) => e.duration_ms,
            Self::Meeting(m) => m.duration_sec * 1000,
        }
    }

    fn title(&self) -> &str {
        match self {
            Self::Entry(e) => e.title.trim(),
            Self::Meeting(m) if m.title.trim().is_empty() => "Untitled meeting",
            Self::Meeting(m) => m.title.trim(),
        }
    }

    fn preview(self) -> String {
        let words = match self {
            Self::Entry(e) => &e.text,
            Self::Meeting(m) => m.preview_text.as_deref().unwrap_or_default(),
        };
        words
            .split_whitespace()
            .take(60)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The one line a day has room for.
    fn line(self) -> String {
        if self.title().is_empty() {
            self.preview()
        } else {
            self.title().to_owned()
        }
    }

    fn open(self) -> impl Fn(&mut AppState) + 'static {
        let entry = match self {
            Self::Entry(e) => Some(e.clone()),
            Self::Meeting(_) => None,
        };
        let id = self.id().to_owned();
        move |s| {
            s.history_calendar = None;
            if let Some(entry) = &entry {
                s.open_history_entry(entry.clone());
            } else {
                s.navigate_to_page(Page::Meeting);
                s.select_meeting(id.clone());
            }
        }
    }
}

fn first_day(year: i32, month: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_default()
}

fn shift((year, month): (i32, u32), by: i32) -> (i32, u32) {
    let months = year * 12 + month as i32 - 1 + by;
    (months.div_euclid(12), months.rem_euclid(12) as u32 + 1)
}

/// The chosen day: the last one pressed, or today or the 1st when the month moved away from it.
fn chosen_day(cal: HistoryCalendarState, archive: &Archive) -> NaiveDate {
    let today = chrono::Local::now().date_naive();
    let shown = |d: &NaiveDate| (d.year(), d.month()) == (cal.year, cal.month);
    cal.selected_day
        .and_then(|(y, m, d)| NaiveDate::from_ymd_opt(y, m, d))
        .filter(shown)
        .or_else(|| Some(today).filter(shown))
        .or_else(|| {
            let days = archive.days.iter().chain(&archive.meeting_days);
            days.flatten().filter(|d| shown(d)).min().copied()
        })
        .unwrap_or_else(|| first_day(cal.year, cal.month))
}

/// The recordings that pass the Dictations, Files and Meetings switches, with their days.
fn records(archive: &Archive, hidden: [bool; 3]) -> impl Iterator<Item = (NaiveDate, Record<'_>)> {
    let entries = archive.entries.iter().map(Record::Entry).zip(&archive.days);
    let meetings = archive
        .meetings
        .iter()
        .map(Record::Meeting)
        .zip(&archive.meeting_days);
    entries
        .chain(meetings)
        .filter_map(|(r, day)| Some(((*day)?, r)))
        .filter(move |(_, r)| !hidden[r.kind()])
}

fn on_day<'a>(archive: &'a Archive, hidden: [bool; 3], day: NaiveDate) -> Vec<Record<'a>> {
    let mut found: Vec<_> = records(archive, hidden)
        .filter_map(|(d, r)| (d == day).then_some(r))
        .collect();
    found.sort_by(|a, b| a.at().cmp(b.at()));
    found
}

fn go_to(s: &mut AppState, (year, month): (i32, u32)) {
    if let Some(cal) = &mut s.history_calendar {
        cal.year = year;
        cal.month = month;
        cal.picking_month = false;
    }
}

fn select(s: &mut AppState, day: NaiveDate) {
    go_to(s, (day.year(), day.month()));
    if let Some(cal) = &mut s.history_calendar {
        cal.selected_day = Some((day.year(), day.month(), day.day()));
    }
}

fn close(s: &mut AppState, _: &mut Tx) {
    s.history_calendar = None;
}

fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let (Some(cal), Some(Ok(archive))) = (s.history_calendar, &s.archive) else {
        return false;
    };
    if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt {
        return false;
    }
    let day = chosen_day(cal, archive);
    let month = (cal.year, cal.month);
    let moved = match &ev.key {
        // On a button, Enter presses that button.
        Key::Enter if tx.focused() == Some("calendar-body") => {
            let open = on_day(archive, cal.hidden_kinds, day)
                .first()
                .map(|r| r.open());
            if let Some(open) = open {
                open(s);
            }
            return true;
        }
        Key::Left => day.checked_sub_days(Days::new(1)),
        Key::Right => day.checked_add_days(Days::new(1)),
        Key::Up => day.checked_sub_days(Days::new(7)),
        Key::Down => day.checked_add_days(Days::new(7)),
        Key::Text(c) if c.eq_ignore_ascii_case("t") => Some(chrono::Local::now().date_naive()),
        Key::PageUp => {
            go_to(s, shift(month, -1));
            return true;
        }
        Key::PageDown => {
            go_to(s, shift(month, 1));
            return true;
        }
        _ => return false,
    };
    if let Some(day) = moved {
        select(s, day);
    }
    true
}

#[must_use]
pub fn modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(cal) = s.history_calendar else {
        return el();
    };
    let Some(Ok(archive)) = &s.archive else {
        return super::extra_modals::archive_status(s, t, w, "history-calendar", "Calendar", close);
    };
    let size = ((w - 48.0).min(1180.0), (h - 48.0).min(800.0));
    let day = chosen_day(cal, archive);
    let stacked = size.0 < 800.0;

    let grid_width = size.0 - 44.0 - if stacked { 0.0 } else { 364.0 };
    let grid = month_grid(
        t,
        cal,
        archive,
        day,
        grid_width,
        if stacked { 520.0 } else { size.1 },
    );
    let side = col()
        .gap(8.0)
        .child(months_strip(t, cal, archive))
        .child(agenda(s, t, archive, cal, day));
    let body = if stacked {
        scroll_area(
            "calendar-scroll",
            col()
                .w_full()
                .gap(16.0)
                .child(grid.w_full().h(520.0))
                .child(side.w_full().h(420.0)),
        )
    } else {
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(16.0)
            .child(grid.grow(1.0).min_w(0.0).h_full())
            .child(side.w(348.0).shrink_by(0.0).h_full())
    };
    let content = col()
        .key("calendar-body")
        .focusable(true)
        .no_focus_ring()
        .w_full()
        .h_full()
        .px(22.0)
        .pt(20.0)
        .pb(12.0)
        .on_key(on_key)
        .child(header(t, cal, archive, size.0))
        .child(body)
        .child(
            text("Arrow keys move between days · Page Up and Page Down change the month · T goes to today · Enter opens the day's first recording")
                .font(font(11.0, 440.0).lh(15.0))
                .color(t.faint)
                .truncate()
                .w_full()
                .pt(10.0),
        )
        .children(cal.picking_month.then(|| month_picker(t, cal, archive, size.0)));
    window_dialog(t, "history-calendar", "Calendar", size, close, content)
}

fn round_button(t: &Theme, key: &'static str, label: &'static str, back: bool) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .size(32.0, 32.0)
        .center()
        .radius(16.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .hover_fill(t.hover)
        .focus_ring(2.0, 1.5, t.focus_ring_color())
        .child(
            icon(
                if back {
                    &icons::CHEVRON_LEFT
                } else {
                    &icons::CHEVRON_RIGHT
                },
                15.0,
            )
            .color(t.text),
        )
}

fn header(t: &Theme, cal: HistoryCalendarState, archive: &Archive, width: f32) -> El {
    let compact = width < 460.0;
    let month = (cal.year, cal.month);
    let mut counts = [0; 3];
    for (day, record) in records(archive, [false; 3]) {
        if (day.year(), day.month()) == month {
            counts[record.kind()] += 1;
        }
    }
    let colors = [t.accent, t.purple, t.amber];
    let chips = (0..3).map(|k| {
        let on = !cal.hidden_kinds[k];
        row()
            .key(format!("cal-kind-{k}"))
            .role("checkbox")
            .label(KINDS[k])
            .checked(on)
            .focusable(true)
            .h(30.0)
            .px(11.0)
            .gap(7.0)
            .center()
            .radius(15.0)
            .fill(if on { t.surface } else { Color::TRANSPARENT })
            .border(1.0, t.border_strong)
            .hover_fill(t.hover)
            .focus_ring(2.0, 1.5, t.focus_ring_color())
            .on_press(move |s: &mut AppState| {
                if let Some(cal) = &mut s.history_calendar {
                    cal.hidden_kinds[k] = !cal.hidden_kinds[k];
                }
            })
            .child(
                el().size(8.0, 8.0)
                    .radius(4.0)
                    .fill(if on { colors[k] } else { t.off }),
            )
            .child(
                text(format!("{}  {}", KINDS[k], counts[k]))
                    .font(font(12.0, 650.0).lh(16.0))
                    .color(if on { t.text } else { t.muted })
                    .a11y_hidden(),
            )
    });
    row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(10.0)
        .flex_wrap()
        .child(
            row()
                .center_y()
                .gap(8.0)
                .child(
                    row()
                        .key("cal-today")
                        .role("button")
                        .label("Today")
                        .focusable(true)
                        .h(30.0)
                        .px(15.0)
                        .center()
                        .radius(15.0)
                        .fill(t.accent.alpha(0.18))
                        .border(1.0, t.accent.alpha(0.45))
                        .hover_fill(t.accent.alpha(0.3))
                        .focus_ring(2.0, 1.5, t.focus_ring_color())
                        .on_press(|s: &mut AppState| {
                            select(s, chrono::Local::now().date_naive());
                        })
                        .child(
                            text("Today")
                                .font(font(12.0, 650.0).lh(16.0))
                                .color(t.accent_soft),
                        ),
                )
                .child(el())
                .child(
                    round_button(t, "cal-prev", "Previous month", true)
                        .on_press(move |s: &mut AppState| go_to(s, shift(month, -1))),
                )
                .child(
                    round_button(t, "cal-next", "Next month", false)
                        .on_press(move |s: &mut AppState| go_to(s, shift(month, 1))),
                )
                .child(
                    row()
                        .key("cal-month")
                        .role("button")
                        .label("Choose a month")
                        .expanded(cal.picking_month)
                        .focusable(true)
                        .px(8.0)
                        .gap(8.0)
                        .center_y()
                        .radius(8.0)
                        .hover_fill(t.hover)
                        .focus_ring(2.0, 1.5, t.focus_ring_color())
                        .on_press(|s: &mut AppState| {
                            if let Some(cal) = &mut s.history_calendar {
                                cal.picking_month = !cal.picking_month;
                            }
                        })
                        .child(
                            text(
                                first_day(cal.year, cal.month)
                                    .format(if compact { "%b %Y" } else { "%B %Y" })
                                    .to_string(),
                            )
                            .font(font(if compact { 18.0 } else { 24.0 }, 700.0).lh(36.0))
                            .color(t.text)
                            .nowrap(),
                        )
                        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(t.faint)),
                ),
        )
        .child(row().gap(8.0).flex_wrap().children(chips))
}

/// A year at a time, each month tinted by how much was recorded in it.
fn month_picker(t: &Theme, cal: HistoryCalendarState, archive: &Archive, width: f32) -> El {
    let mut counts = [0_usize; 12];
    for (day, _) in records(archive, cal.hidden_kinds) {
        if day.year() == cal.year {
            counts[day.month0() as usize] += 1;
        }
    }
    let busiest = counts.iter().copied().max().unwrap_or(0).max(1);
    let year = |by: i32| {
        move |s: &mut AppState| {
            if let Some(cal) = &mut s.history_calendar {
                cal.year += by;
            }
        }
    };
    let tile = |month: u32| {
        let count = counts[month as usize - 1];
        let on = month == cal.month;
        let name = first_day(cal.year, month).format("%b").to_string();
        col()
            .key(format!("cal-pick-{month}"))
            .role("button")
            .label(format!("{name}, {count} recordings"))
            .focusable(true)
            .flex_basis(0.0)
            .grow(1.0)
            .h(48.0)
            .center()
            .radius(8.0)
            .fill(if on {
                t.accent
            } else if count == 0 {
                Color::TRANSPARENT
            } else {
                t.accent
                    .alpha(0.07 + 0.24 * (count as f32 / busiest as f32).powf(1.4))
            })
            .hover_border(t.accent)
            .focus_ring(2.0, 1.0, t.focus_ring_color())
            .on_press(move |s: &mut AppState| go_to(s, (cal.year, month)))
            .child(text(name).font(font(12.5, 650.0).lh(16.0)).color(if on {
                Color::WHITE
            } else {
                t.text
            }))
            .children((count > 0).then(|| {
                text(count.to_string())
                    .font(font(10.0, 500.0).lh(13.0))
                    .color(if on { Color::WHITE } else { t.muted })
            }))
    };
    col()
        .key("cal-picker")
        .absolute((width - 314.0).clamp(0.0, 150.0), 62.0)
        .w(292.0)
        .padding(12.0)
        .gap(6.0)
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(10.0, 30.0, t.shadow)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(round_button(t, "cal-pick-prev", "Previous year", true).on_press(year(-1)))
                .child(
                    text(cal.year.to_string())
                        .font(font(15.0, 700.0).lh(20.0))
                        .color(t.text),
                )
                .child(round_button(t, "cal-pick-next", "Next year", false).on_press(year(1))),
        )
        .children((0..4).map(|r| {
            row()
                .w_full()
                .gap(6.0)
                .children((1..=3).map(|c| tile(r * 3 + c)))
        }))
}

fn month_grid(
    t: &Theme,
    cal: HistoryCalendarState,
    archive: &Archive,
    chosen: NaiveDate,
    width: f32,
    height: f32,
) -> El {
    let first = first_day(cal.year, cal.month);
    let (next_year, next_month) = shift((cal.year, cal.month), 1);
    let days = (first_day(next_year, next_month) - first).num_days() as usize;
    let lead = first.weekday().num_days_from_monday() as usize;
    let weeks = (lead + days).div_ceil(7);

    let mut by_day = vec![Vec::new(); days];
    let mut length_ms = 0;
    for (day, record) in records(archive, cal.hidden_kinds) {
        if (day.year(), day.month()) == (cal.year, cal.month) {
            by_day[day.day0() as usize].push(record);
            length_ms += record.duration_ms();
        }
    }
    for day in &mut by_day {
        day.sort_by(|a, b| a.at().cmp(b.at()));
    }
    let total: usize = by_day.iter().map(Vec::len).sum();
    let active = by_day.iter().filter(|d| !d.is_empty()).count();
    let busiest = by_day.iter().map(Vec::len).max().unwrap_or(0).max(1);

    let strong = |words: String| {
        text(words)
            .font(font(12.5, 700.0).lh(17.0))
            .color(t.muted)
            .nowrap()
    };
    let plain = |words: String| {
        text(words)
            .font(font(12.5, 440.0).lh(17.0))
            .color(t.muted)
            .nowrap()
    };
    let mut line = row().w_full().h(28.0).center_y().gap(3.0);
    if total == 0 {
        line = line.child(plain(format!("Nothing recorded in {}", first.format("%B"))));
    } else {
        line = line
            .child(strong(total.to_string()))
            .child(plain(format!("{} ·", plural(total, "recording"))));
        if length_ms >= 1000 {
            line = line
                .child(strong(fmt_duration_ms(length_ms)))
                .child(plain("of audio ·".into()));
        }
        line = line
            .child(strong(active.to_string()))
            .child(plain(plural(active, "day")));
    }

    // Header, count line, weekday names and the hint take 172 points around the cells.
    let cell_height = (height - 172.0) / weeks as f32 - 6.0;
    // Small cells show the date, milestone and total instead of one-letter previews.
    let compact = width < 550.0;
    let room = ((cell_height - 36.0) / 16.0).max(0.0) as usize;
    let start = first - Days::new(lead as u64);
    let cells = (0..weeks).map(|week| {
        row()
            .key(format!("cal-week-{week}"))
            .w_full()
            .flex_basis(0.0)
            .grow(1.0)
            .min_h(0.0)
            .gap(6.0)
            .children((0..7).map(|weekday| {
                let day = start + Days::new((week * 7 + weekday) as u64);
                let inside = day.month() == cal.month;
                let found = if inside {
                    by_day[day.day0() as usize].as_slice()
                } else {
                    &[]
                };
                day_cell(
                    t,
                    archive,
                    day,
                    inside,
                    found,
                    busiest,
                    room,
                    compact,
                    day == chosen,
                )
            }))
    });
    col()
        .key("cal-left-col")
        .child(line)
        .child(row().w_full().gap(6.0).pb(9.0).children(
            ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map(|name| {
                text(name)
                    .font(font(11.0, 650.0).lh(15.0))
                    .color(t.muted)
                    .flex_basis(0.0)
                    .grow(1.0)
                    .pl(8.0)
            }),
        ))
        .child(col().w_full().grow(1.0).min_h(0.0).gap(6.0).children(cells))
}

fn plural(count: usize, one: &str) -> String {
    if count == 1 {
        one.to_owned()
    } else {
        format!("{one}s")
    }
}

#[allow(clippy::too_many_arguments)]
fn day_cell(
    t: &Theme,
    archive: &Archive,
    day: NaiveDate,
    inside: bool,
    found: &[Record<'_>],
    busiest: usize,
    room: usize,
    compact: bool,
    chosen: bool,
) -> El {
    let today = day == chrono::Local::now().date_naive();
    let colors = [t.accent, t.purple, t.amber];
    let number = el()
        .size(22.0, 22.0)
        .center()
        .radius(11.0)
        .fill(if today { t.accent } else { Color::TRANSPARENT })
        .child(
            text(day.day().to_string())
                .font(font(12.5, 650.0).lh(16.0))
                .color(if today {
                    Color::WHITE
                } else if inside {
                    t.text
                } else {
                    t.faint
                }),
        );
    let starred = found
        .iter()
        .any(|r| archive.milestones.contains_key(r.id()));
    let shown = if compact {
        0
    } else if found.len() > room {
        room.saturating_sub(1)
    } else {
        found.len()
    };
    let lines = found.iter().take(shown).map(|record| {
        row()
            .w_full()
            .h(16.0)
            .gap(4.0)
            .center_y()
            .child(
                el().size(6.0, 6.0)
                    .shrink_by(0.0)
                    .radius(3.0)
                    .fill(colors[record.kind()]),
            )
            .child(
                text(record.line())
                    .font(font(11.0, 440.0).lh(15.0))
                    .color(t.body)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
    });
    let bar = (!found.is_empty()).then(|| {
        let mut counts = [0_usize; 3];
        for record in found {
            counts[record.kind()] += 1;
        }
        row()
            .pin(Some(9.0), None, Some(9.0), Some(4.0))
            .h(3.0)
            .radius(1.5)
            .clip_rounded(1.5)
            .children(
                (0..3)
                    .filter(|k| counts[*k] > 0)
                    .map(|k| el().flex_basis(0.0).grow(counts[k] as f32).fill(colors[k])),
            )
    });
    let heat = if found.is_empty() {
        Color::TRANSPARENT
    } else {
        let level = (found.len() as f32 / busiest as f32).powf(0.8);
        t.accent
            .alpha(0.06 + if t.dark { 0.44 } else { 0.30 } * level)
    };
    let open = found.first().map(|r| r.open());
    col()
        .key(format!("cal-d-{}", day.format("%m-%d")))
        .role("button")
        .label(format!(
            "{}, {} {}",
            day.format("%B %-d"),
            found.len(),
            plural(found.len(), "recording")
        ))
        .checked(chosen)
        .focusable(true)
        .flex_basis(0.0)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .radius(9.0)
        .clip_rounded(9.0)
        .fill(t.surface.alpha(if inside { 0.55 } else { 0.14 }))
        .border(
            if chosen { 2.0 } else { 1.0 },
            if chosen { t.accent } else { Color::TRANSPARENT },
        )
        .hover_border(t.accent.alpha(if chosen { 1.0 } else { 0.5 }))
        .focus_ring(2.0, 0.0, t.focus_ring_color())
        .on_press(move |s: &mut AppState| {
            // A second press on the chosen day opens its first recording.
            match &open {
                Some(open) if chosen => open(s),
                _ => select(s, day),
            }
        })
        .child(
            col()
                .w_full()
                .h_full()
                .px(if compact { 2.0 } else { 6.0 })
                .pt(5.0)
                .gap(3.0)
                .fill(heat)
                .child(
                    row()
                        .w_full()
                        .h(22.0)
                        .center_y()
                        .child(number)
                        .children(starred.then(|| {
                            text("✦")
                                .font(font(12.0, 700.0).lh(16.0))
                                .color(t.amber)
                                .pl(if compact { 0.0 } else { 4.0 })
                        }))
                        .child(el().grow(1.0))
                        .children((!compact && !found.is_empty()).then(|| {
                            text(found.len().to_string())
                                .font(font(10.5, 650.0).lh(14.0))
                                .color(t.muted)
                        })),
                )
                .children((compact && !found.is_empty() && room > 0).then(|| {
                    text(found.len().to_string())
                        .font(font(11.0, 650.0).lh(14.0))
                        .color(t.muted)
                        .pl(7.0)
                }))
                .children(lines)
                .children((!compact && found.len() > shown && room > 0).then(|| {
                    text(format!("+{} more", found.len() - shown))
                        .font(font(10.5, 650.0).lh(16.0))
                        .color(t.muted)
                        .pl(10.0)
                }))
                .children(bar),
        )
}

/// A bar for each of twelve months; a press shows that month.
fn months_strip(t: &Theme, cal: HistoryCalendarState, archive: &Archive) -> El {
    let today = chrono::Local::now().date_naive();
    let index = |(y, m): (i32, u32)| y * 12 + m as i32;
    let shown = (cal.year, cal.month);
    let now = (today.year(), today.month());
    let ago = index(now) - index(shown);
    // The year up to now, or centred on the month shown when it is older.
    let end = if (0..12).contains(&ago) {
        now
    } else {
        shift(shown, 6)
    };
    let mut counts = [0_usize; 12];
    for (day, _) in records(archive, cal.hidden_kinds) {
        let back = index(end) - index((day.year(), day.month()));
        if (0..12).contains(&back) {
            counts[11 - back as usize] += 1;
        }
    }
    let busiest = counts.iter().copied().max().unwrap_or(0).max(1);
    row()
        .key("cal-year-strip")
        .w_full()
        .h(48.0)
        .children((0..12_usize).map(|i| {
            let month = shift(end, i as i32 - 11);
            let count = counts[i];
            let on = month == shown;
            let height = (30.0 * count as f32 / busiest as f32).max(2.0);
            let first = first_day(month.0, month.1);
            col()
                .key(format!("cal-yr-m-{i}"))
                .role("button")
                .label(format!("{}, {count} recordings", first.format("%B %Y")))
                .help(format!("{}: {count}", first.format("%B %Y")))
                .focusable(true)
                .flex_basis(0.0)
                .grow(1.0)
                .h_full()
                .justify_end()
                .items_center()
                .gap(3.0)
                .focus_ring(1.5, 0.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| go_to(s, month))
                .child(
                    el().w(13.0)
                        .h(height)
                        .radius(3.0_f32.min(height / 2.0))
                        .fill(if on {
                            t.accent
                        } else if count > 0 {
                            t.accent.alpha(0.41)
                        } else {
                            t.border_strong
                        }),
                )
                .child(
                    text(first.format("%b").to_string()[..1].to_owned())
                        .font(font(10.0, 650.0).lh(15.0))
                        .color(if on {
                            t.text
                        } else if month == now {
                            t.accent_soft
                        } else {
                            t.muted
                        }),
                )
        }))
}

fn agenda(
    s: &AppState,
    t: &Theme,
    archive: &Archive,
    cal: HistoryCalendarState,
    day: NaiveDate,
) -> El {
    let today = chrono::Local::now().date_naive();
    let found = on_day(archive, cal.hidden_kinds, day);
    let length: i64 = found.iter().map(|r| r.duration_ms()).sum();
    let summary = match found.len() {
        0 => "Nothing recorded".to_owned(),
        n if length >= 1000 => format!(
            "{n} {} · {} of audio",
            plural(n, "recording"),
            fmt_duration_ms(length)
        ),
        n => format!("{n} {}", plural(n, "recording")),
    };
    let head = col()
        .w_full()
        .gap(2.0)
        .child(
            row()
                .w_full()
                .h(20.0)
                .center_y()
                .gap(8.0)
                .child(
                    text(day.format("%A").to_string())
                        .font(font(13.0, 650.0).lh(18.0))
                        .color(t.accent_soft),
                )
                .children((day == today).then(|| {
                    row()
                        .h(16.0)
                        .px(10.0)
                        .center()
                        .radius(8.0)
                        .fill(t.accent)
                        .child(
                            text("Today")
                                .font(font(10.5, 700.0).lh(14.0))
                                .color(Color::WHITE),
                        )
                })),
        )
        .child(
            text(if day.year() == today.year() {
                day.format("%B %-d").to_string()
            } else {
                day.format("%B %-d, %Y").to_string()
            })
            .font(font(21.0, 700.0).lh(28.0))
            .color(t.text),
        )
        .child(
            text(summary)
                .font(font(12.0, 440.0).lh(17.0))
                .color(t.muted),
        );
    let quiet = || {
        let any = records(archive, cal.hidden_kinds)
            .any(|(d, _)| (d.year(), d.month()) == (cal.year, cal.month));
        let (title, words) = if archive.entries.is_empty() && archive.meetings.is_empty() {
            (
                "Nothing recorded yet",
                "Dictations, files you transcribe and meetings appear here on the day they happen, tinted brighter on busier days.",
            )
        } else if any {
            (
                "A quiet day",
                "Nothing was recorded on this day. Days with recordings are tinted; the brighter the tint, the more was recorded.",
            )
        } else {
            (
                "Nothing recorded this month",
                "The bars above show the months with recordings.",
            )
        };
        col()
            .w_full()
            .gap(4.0)
            .child(text(title).font(font(14.0, 620.0).lh(19.0)).color(t.body))
            .child(
                text(words)
                    .font(font(12.0, 420.0).lh(16.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            )
    };
    let list = if found.is_empty() {
        quiet()
    } else {
        col()
            .w_full()
            .gap(10.0)
            .children(found.iter().map(|r| agenda_card(s, t, archive, *r)))
    };
    let filtered = s.history_day_filter.is_some();
    col()
        .key("cal-right-agenda")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .pt(12.0)
        .pb(14.0)
        .gap(12.0)
        .radius(12.0)
        .fill(t.surface.alpha(0.45))
        .border(1.0, t.border)
        .child(head)
        .child(scroll_area("cal-agenda-scroll", list))
        .child(
            row()
                .flex_wrap()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(t, "cal-filter-day", "Show this day in History", None, false)
                        .grow(1.0)
                        .on_press(move |s: &mut AppState| {
                            s.navigate_to_page(Page::QuickRecord);
                            s.history_query = TextEdit::new("");
                            s.history_starred_only = false;
                            s.history_source_filter = None;
                            super::history_panel::requery(s);
                            s.history_day_filter = Some((day.year(), day.month(), day.day()));
                            s.history_open = true;
                            s.history_calendar = None;
                        }),
                )
                .children(filtered.then(|| {
                    pill_button(t, "cal-clear", "Clear filter", None, false).on_press(
                        |s: &mut AppState| {
                            s.history_day_filter = None;
                            s.history_calendar = None;
                        },
                    )
                })),
        )
}

fn milestone_words(ordinal: usize) -> String {
    if ordinal == 1 {
        return "Your first recording".into();
    }
    // Milestones are round numbers, so they all end in "th".
    format!(
        "Your {}th recording",
        crate::widgets::fmt_thousands(ordinal as i64)
    )
}

fn agenda_card(s: &AppState, t: &Theme, archive: &Archive, record: Record<'_>) -> El {
    let kind = record.kind();
    let (wash, ink) = [
        (t.accent, t.accent_soft),
        (t.purple, t.purple_text),
        (t.amber, t.amber_text),
    ][kind];
    let (chip, host) = match record {
        Record::Entry(e) => (&e.reference, &e.origin_device_name),
        Record::Meeting(m) => (&m.reference, &m.origin_device_name),
    };
    let small = |words: String, ink: Color, wash: Color| {
        row()
            .h(16.0)
            .px(7.0)
            .center()
            .shrink_by(0.0)
            .radius(6.0)
            .fill(wash.alpha(0.14))
            .child(
                text(words)
                    .font(font(10.0, 700.0).lh(14.0))
                    .color(ink)
                    .nowrap(),
            )
    };
    let title = record.title().to_owned();
    let preview = record.preview();
    let words = if preview == title {
        String::new()
    } else {
        preview
    };
    let words = if words.is_empty() && title.is_empty() {
        "Nothing was transcribed".to_owned()
    } else {
        words
    };
    let duration = record.duration_ms();
    let open = record.open();
    row()
        .key(format!("cal-ag-{}", record.id()))
        .role("button")
        .label(format!(
            "{} at {}",
            KIND[kind],
            when(record.at(), "%-I:%M %p")
        ))
        .focusable(true)
        .w_full()
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(t.surface.alpha(0.8))
        .border(1.0, t.border.alpha(0.6))
        .hover_fill(t.hover)
        .hover_border(t.accent.alpha(0.35))
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .on_press(open)
        .child(el().w(3.0).h_full().shrink_by(0.0).fill(wash))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .pl(13.0)
                .pr(12.0)
                .py(9.0)
                .gap(5.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .children(chip.as_ref().map(|r| reference(s, t, r)))
                        .child(
                            text(when(record.at(), "%-I:%M %p"))
                                .font(font(11.0, 620.0).lh(15.0))
                                .color(t.muted)
                                .nowrap(),
                        )
                        .child(small(KIND[kind].into(), ink, wash))
                        .child(el().grow(1.0))
                        .children(
                            host.as_ref()
                                .map(|h| small(format!("On {h}"), t.green_text, t.green)),
                        )
                        .children((duration >= 1000).then(|| {
                            text(fmt_duration_ms(duration))
                                .font(font(10.5, 550.0).lh(14.0))
                                .color(t.muted)
                                .nowrap()
                        })),
                )
                .children((!title.is_empty()).then(|| {
                    text(title)
                        .font(font(13.0, 620.0).lh(17.0))
                        .color(t.text)
                        .wrap()
                        .max_lines(2)
                        .w_full()
                }))
                .children((!words.is_empty()).then(|| {
                    text(words)
                        .font(font(12.0, 420.0).lh(15.0))
                        .color(t.body)
                        .wrap()
                        .max_lines(3)
                        .w_full()
                }))
                .children(archive.milestones.get(record.id()).map(|n| {
                    text(format!("✦ {}", milestone_words(*n)))
                        .font(font(11.0, 700.0).lh(15.0))
                        .color(t.amber_text)
                })),
        )
}
