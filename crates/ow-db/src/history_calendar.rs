//! Pure history calendar bucketing, timezone wall-time conversion, source classification,
//! milestone ordinals, streaks, and month/day statistics (`services/history_calendar.py` parity).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{
    DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime,
    TimeZone, Utc, Weekday,
};
use serde::{Deserialize, Serialize};

use crate::connection::Database;
use crate::error::DbResult;
use crate::fts::preview_text;

/// Source prefix identifying live Quick Record dictations.
pub const QUICK_RECORD: &str = "Quick Record";

/// Scope tag for items stored locally on this computer.
pub const PLACE_SCOPE_HERE: &str = "here";
/// Scope tag for items synced from a paired client device.
pub const PLACE_SCOPE_FROM: &str = "from";
/// Scope tag for items kept on a paired remote host.
pub const PLACE_SCOPE_ON: &str = "on";

const MIN_CALENDAR_YEAR: i32 = 1;
const MAX_CALENDAR_YEAR: i32 = 9999;

/// High-level calendar record category (`dictation`, `file`, or `meeting`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarKind {
    Dictation,
    File,
    Meeting,
}

impl CalendarKind {
    /// Canonical lowercase string matching OpenWhisper (`"dictation"`, `"file"`, `"meeting"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::File => "file",
            Self::Meeting => "meeting",
        }
    }

    /// Singular human-readable display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dictation => "Dictation",
            Self::File => "File",
            Self::Meeting => "Meeting",
        }
    }

    /// Plural human-readable display label.
    #[must_use]
    pub const fn plural(self) -> &'static str {
        match self {
            Self::Dictation => "Dictations",
            Self::File => "Files",
            Self::Meeting => "Meetings",
        }
    }

    /// Parse a canonical kind name (`"dictation"`, `"file"`, `"meeting"`).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "dictation" => Some(Self::Dictation),
            "file" => Some(Self::File),
            "meeting" => Some(Self::Meeting),
            _ => None,
        }
    }
}

/// Where a calendar record lives (`("here", "")`, `("from", device)`, or `("on", host)`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarPlace {
    pub scope: String,
    pub name: String,
}

impl CalendarPlace {
    /// Records stored locally on this computer (`("here", "")`).
    #[must_use]
    pub fn here() -> Self {
        Self {
            scope: PLACE_SCOPE_HERE.to_owned(),
            name: String::new(),
        }
    }

    /// Records received from a paired client computer (`("from", name)`).
    #[must_use]
    pub fn from_device(name: impl Into<String>) -> Self {
        Self {
            scope: PLACE_SCOPE_FROM.to_owned(),
            name: name.into(),
        }
    }

    /// Records kept on a paired remote host (`("on", name)`).
    #[must_use]
    pub fn on_host(name: impl Into<String>) -> Self {
        Self {
            scope: PLACE_SCOPE_ON.to_owned(),
            name: name.into(),
        }
    }

    /// Construct a place with arbitrary scope and name.
    #[must_use]
    pub fn new(scope: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            scope: scope.into(),
            name: name.into(),
        }
    }

    fn sort_rank(&self) -> u8 {
        match self.scope.as_str() {
            PLACE_SCOPE_HERE => 0,
            PLACE_SCOPE_FROM => 1,
            PLACE_SCOPE_ON => 2,
            _ => 3,
        }
    }
}

/// Year-month tuple key (`(year, month)` where `month` is `1..=12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MonthKey {
    pub year: i32,
    pub month: u32,
}

impl MonthKey {
    #[must_use]
    pub const fn new(year: i32, month: u32) -> Self {
        Self { year, month }
    }
}

/// Timezone conversion mode used by [`local_wall_time`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarTimezone {
    /// Explicit fixed UTC offset (e.g. `-7h` or `+9h`).
    FixedOffset(FixedOffset),
    /// Machine local timezone via `chrono::Local`.
    Local,
    /// `America/Los_Angeles` (US Pacific PST/PDT DST rules), matching parity replay pins.
    UsPacific,
}

impl CalendarTimezone {
    /// Construct a fixed offset in whole hours (e.g. `-7`, `+9`).
    #[must_use]
    pub fn fixed_hours(hours: i32) -> Option<Self> {
        FixedOffset::east_opt(hours.checked_mul(3600)?).map(Self::FixedOffset)
    }

    fn utc_to_naive(self, utc: DateTime<Utc>) -> Option<NaiveDateTime> {
        let local = match self {
            Self::FixedOffset(offset) => utc.with_timezone(&offset).naive_local(),
            Self::Local => utc.with_timezone(&Local).naive_local(),
            Self::UsPacific => {
                let offset = us_pacific_offset_for_utc(utc);
                utc.with_timezone(&offset).naive_local()
            }
        };
        if (MIN_CALENDAR_YEAR..=MAX_CALENDAR_YEAR).contains(&local.year()) {
            Some(local)
        } else {
            None
        }
    }
}

/// Compute `America/Los_Angeles` UTC offset (`-8h` PST or `-7h` PDT) for a UTC instant.
///
/// Uses the modern US Energy Policy Act of 2005 rules (2007+: 2nd Sunday in March at 02:00 PST
/// = 10:00 UTC through 1st Sunday in November at 02:00 PDT = 09:00 UTC) and the 1987–2006
/// rules (1st Sunday in April through last Sunday in October) for earlier years.
fn us_pacific_offset_for_utc(utc: DateTime<Utc>) -> FixedOffset {
    let year = utc.year();
    let pst = FixedOffset::west_opt(8 * 3600).expect("valid PST offset");
    let pdt = FixedOffset::west_opt(7 * 3600).expect("valid PDT offset");

    if !(1967..=9999).contains(&year) {
        return pst;
    }

    let (start_date, end_date) = if year >= 2007 {
        let march_2nd_sun = nth_weekday_of_month(year, 3, Weekday::Sun, 2);
        let nov_1st_sun = nth_weekday_of_month(year, 11, Weekday::Sun, 1);
        (march_2nd_sun, nov_1st_sun)
    } else {
        let apr_1st_sun = nth_weekday_of_month(year, 4, Weekday::Sun, 1);
        let oct_last_sun = last_weekday_of_month(year, 10, Weekday::Sun);
        (apr_1st_sun, oct_last_sun)
    };

    let (Some(start_day), Some(end_day)) = (start_date, end_date) else {
        return pst;
    };

    let dst_start_utc = Utc.from_utc_datetime(
        &start_day.and_time(NaiveTime::from_hms_opt(10, 0, 0).expect("valid time")),
    );
    let dst_end_utc = Utc.from_utc_datetime(
        &end_day.and_time(NaiveTime::from_hms_opt(9, 0, 0).expect("valid time")),
    );

    if utc >= dst_start_utc && utc < dst_end_utc {
        pdt
    } else {
        pst
    }
}

fn nth_weekday_of_month(year: i32, month: u32, weekday: Weekday, nth: u32) -> Option<NaiveDate> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let offset = (weekday.num_days_from_monday() as i64
        - first.weekday().num_days_from_monday() as i64)
        .rem_euclid(7);
    let day = 1 + offset + i64::from(nth.saturating_sub(1)) * 7;
    NaiveDate::from_ymd_opt(year, month, u32::try_from(day).ok()?)
}

fn last_weekday_of_month(year: i32, month: u32, weekday: Weekday) -> Option<NaiveDate> {
    let last_day = days_in_month(year, month)?;
    let last = NaiveDate::from_ymd_opt(year, month, last_day)?;
    let back = (last.weekday().num_days_from_monday() as i64
        - weekday.num_days_from_monday() as i64)
        .rem_euclid(7);
    last.checked_sub_signed(Duration::days(back))
}

fn days_in_month(year: i32, month: u32) -> Option<u32> {
    if !(1..=12).contains(&month) {
        return None;
    }
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year.checked_add(1)?, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    let last = next.pred_opt()?;
    Some(last.day())
}

/// Parse an ISO-8601 timestamp string and convert timezone-aware timestamps into naive local
/// wall time in `tz`. Naive timestamps are kept unchanged. Unparsable, empty, or out-of-range
/// (`year < 1 || year > 9999`) values return `None`.
#[must_use]
pub fn local_wall_time(value: Option<&str>, tz: CalendarTimezone) -> Option<NaiveDateTime> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }

    // 1. Standard RFC 3339 / ISO-8601 with timezone (`+HH:MM`, `-HH:MM`, `Z`).
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return tz.utc_to_naive(dt.with_timezone(&Utc));
    }

    // 2. ISO-8601 with space separator or compact forms with timezone (`YYYYMMDDTHHMMSSZ`, etc.).
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%:z",
        "%Y-%m-%dT%H:%M%:z",
        "%Y-%m-%d %H:%M%:z",
        "%Y%m%dT%H%M%S%.f%:z",
        "%Y%m%dT%H%M%S%:z",
        "%Y%m%dT%H%M%:z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(raw, fmt) {
            return tz.utc_to_naive(dt.with_timezone(&Utc));
        }
    }

    // Trailing single `Z`/`z` on compact or minute-precision ISO strings (rejecting `ZZ`).
    if let Some(stem) = raw
        .strip_suffix('Z')
        .or_else(|| raw.strip_suffix('z'))
        .filter(|s| !s.ends_with('Z') && !s.ends_with('z'))
        && let Some(naive) = parse_naive_iso(stem)
    {
        let utc = Utc.from_utc_datetime(&naive);
        return tz.utc_to_naive(utc);
    }

    // 3. Naive ISO-8601 datetime, date-only, compact, or ISO week date (`2026-W36-2T10:00`).
    let naive = parse_naive_iso(raw)?;
    if (MIN_CALENDAR_YEAR..=MAX_CALENDAR_YEAR).contains(&naive.year()) {
        Some(naive)
    } else {
        None
    }
}

fn parse_naive_iso(raw: &str) -> Option<NaiveDateTime> {
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
        "%Y%m%dT%H%M%S%.f",
        "%Y%m%dT%H%M%S",
        "%Y%m%dT%H%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(raw, fmt) {
            return Some(dt);
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0);
    }
    if raw.len() == 8
        && raw.bytes().all(|b| b.is_ascii_digit())
        && let Ok(date) = NaiveDate::parse_from_str(raw, "%Y%m%d")
    {
        return date.and_hms_opt(0, 0, 0);
    }

    // Python 3.11+ ISO week date formats: `YYYY-Www-D`, `YYYY-Www-DTHH:MM[:SS[.fff]]`.
    if let Some((date_part, time_part)) = raw
        .split_once('T')
        .or_else(|| raw.split_once('t'))
        .or_else(|| raw.split_once(' '))
    {
        if let Some(date) = parse_iso_week_date(date_part) {
            let time = parse_naive_time(time_part)?;
            return Some(date.and_time(time));
        }
    } else if let Some(date) = parse_iso_week_date(raw) {
        return date.and_hms_opt(0, 0, 0);
    }

    None
}

fn parse_iso_week_date(s: &str) -> Option<NaiveDate> {
    // Supports `YYYY-Www-D` and `YYYYWwwD`.
    let (year_str, rest) = if let Some((y, r)) = s.split_once("-W") {
        (y, r)
    } else if s.len() >= 7 && s.as_bytes().get(4) == Some(&b'W') {
        (&s[..4], &s[5..])
    } else {
        return None;
    };
    let year: i32 = year_str.parse().ok()?;
    let (week_str, day_str) = if let Some((w, d)) = rest.split_once('-') {
        (w, d)
    } else if rest.len() == 3 {
        (&rest[..2], &rest[2..])
    } else {
        return None;
    };
    let week: u32 = week_str.parse().ok()?;
    let day_num: u32 = day_str.parse().ok()?;
    let weekday = match day_num {
        1 => Weekday::Mon,
        2 => Weekday::Tue,
        3 => Weekday::Wed,
        4 => Weekday::Thu,
        5 => Weekday::Fri,
        6 => Weekday::Sat,
        7 => Weekday::Sun,
        _ => return None,
    };
    NaiveDate::from_isoywd_opt(year, week, weekday)
}

fn parse_naive_time(s: &str) -> Option<NaiveTime> {
    for fmt in ["%H:%M:%S%.f", "%H:%M:%S", "%H:%M", "%H%M%S%.f", "%H%M%S"] {
        if let Ok(t) = NaiveTime::parse_from_str(s, fmt) {
            return Some(t);
        }
    }
    None
}

/// Classify a history row's `(source_name, entry_kind)` into `(CalendarKind, label)`.
///
/// Mirrors `services/history_calendar.py::classify_source`.
#[must_use]
pub fn classify_source(
    source_name: Option<&str>,
    entry_kind: Option<&str>,
) -> (CalendarKind, String) {
    let kind_norm = entry_kind
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let name = source_name.map(str::trim).unwrap_or_default();

    match kind_norm.as_str() {
        "command" => return (CalendarKind::Dictation, "Command".to_owned()),
        "walkthrough" => return (CalendarKind::Dictation, "Walkthrough".to_owned()),
        "transform" => {
            let label = strip_prefixed_label(name, "Transform");
            return (CalendarKind::Dictation, label);
        }
        "action" => {
            let label = strip_prefixed_label(name, "Action");
            return (CalendarKind::Dictation, label);
        }
        "file" => return (CalendarKind::File, name.to_owned()),
        _ => {}
    }

    if name.is_empty() || name == QUICK_RECORD {
        return (CalendarKind::Dictation, String::new());
    }

    if let Some(rest) = name.strip_prefix(QUICK_RECORD) {
        let rest_trimmed = rest.trim_start();
        if let Some(after_dot) = rest_trimmed.strip_prefix('·') {
            return (CalendarKind::Dictation, after_dot.trim().to_owned());
        }
    }

    if kind_norm == "dictation" {
        (CalendarKind::Dictation, name.to_owned())
    } else {
        (CalendarKind::File, name.to_owned())
    }
}

fn strip_prefixed_label(name: &str, prefix: &str) -> String {
    if name.is_empty() {
        return prefix.to_owned();
    }
    if let Some(rest) = name.strip_prefix(prefix) {
        let rest_trimmed = rest.trim_start();
        if let Some(after_dot) = rest_trimmed.strip_prefix('·') {
            let detail = after_dot.trim();
            return if detail.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix} · {detail}")
            };
        }
    }
    format!("{prefix} · {name}")
}

/// Determine a record's [`CalendarPlace`] from optional `stored_on` and `origin_device_name`.
///
/// `stored_on` takes precedence over `origin_device_name`; blank/whitespace values are ignored.
#[must_use]
pub fn record_place(stored_on: Option<&str>, origin_device_name: Option<&str>) -> CalendarPlace {
    if let Some(host) = stored_on.map(str::trim).filter(|s| !s.is_empty()) {
        return CalendarPlace::on_host(host);
    }
    if let Some(origin) = origin_device_name.map(str::trim).filter(|s| !s.is_empty()) {
        return CalendarPlace::from_device(origin);
    }
    CalendarPlace::here()
}

/// Human-readable label for a place filter (`None` -> `"Everywhere"`).
#[must_use]
pub fn place_label(place: Option<&CalendarPlace>) -> String {
    let Some(place) = place else {
        return "Everywhere".to_owned();
    };
    match place.scope.as_str() {
        PLACE_SCOPE_FROM => format!("From {}", place.name),
        PLACE_SCOPE_ON => format!("Kept on {}", place.name),
        _ => "This computer".to_owned(),
    }
}

/// Returns `true` for milestone recording ordinals (`1, 10, 50, 100, 250, 500`, and positive
/// multiples of `1,000`).
#[must_use]
pub const fn is_milestone(n: i64) -> bool {
    matches!(n, 1 | 10 | 50 | 100 | 250 | 500) || (n >= 1000 && n % 1000 == 0)
}

/// Format an integer with English ordinal suffix and thousands commas (e.g. `1,000th`, `21st`).
#[must_use]
pub fn ordinal_suffix(n: i64) -> String {
    let abs = n.unsigned_abs();
    let suffix = if (11..=13).contains(&(abs % 100)) {
        "th"
    } else {
        match abs % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        }
    };
    format!("{}{suffix}", format_with_commas(n))
}

fn format_with_commas(n: i64) -> String {
    let negative = n < 0;
    let digits = n.unsigned_abs().to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3 + usize::from(negative));
    if negative {
        out.push('-');
    }
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Human-readable milestone celebration string (`"Your first recording"`, `"Your 1,000th recording"`).
#[must_use]
pub fn milestone_text(n: i64) -> String {
    if n == 1 {
        "Your first recording".to_owned()
    } else {
        format!("Your {} recording", ordinal_suffix(n))
    }
}

/// Extract the [`MonthKey`] (`(year, month)`) for a calendar date.
#[must_use]
pub fn month_key(day: NaiveDate) -> MonthKey {
    MonthKey::new(day.year(), day.month())
}

/// Shift `key` forward or backward by `months` calendar months.
#[must_use]
pub fn shift_month(key: MonthKey, months: i32) -> MonthKey {
    let total = key.year * 12 + (key.month as i32 - 1) + months;
    let year = total.div_euclid(12);
    let month = (total.rem_euclid(12) + 1) as u32;
    MonthKey::new(year, month)
}

/// Absolute distance in months between two [`MonthKey`] values.
#[must_use]
pub fn month_distance(a: MonthKey, b: MonthKey) -> i32 {
    ((a.year * 12 + a.month as i32) - (b.year * 12 + b.month as i32)).abs()
}

/// Build padded 7-day weeks covering `(year, month)` starting on `first_weekday`
/// (Python weekday numbering: `0 = Monday .. 6 = Sunday`, normalized modulo 7).
///
/// Returns `None` if `(year, month)` is invalid or padding overflows the `0001..=9999` date range.
#[must_use]
pub fn month_weeks(year: i32, month: u32, first_weekday: i32) -> Option<Vec<Vec<NaiveDate>>> {
    if !(MIN_CALENDAR_YEAR..=MAX_CALENDAR_YEAR).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let last_dom = days_in_month(year, month)?;
    let last = NaiveDate::from_ymd_opt(year, month, last_dom)?;

    let first_wd = first_weekday.rem_euclid(7) as u32;
    let start_lead = (first.weekday().num_days_from_monday() + 7 - first_wd) % 7;
    let end_wd = (first_wd + 6) % 7;
    let end_trail = (end_wd + 7 - last.weekday().num_days_from_monday()) % 7;

    let grid_start = first.checked_sub_signed(Duration::days(i64::from(start_lead)))?;
    let grid_end = last.checked_add_signed(Duration::days(i64::from(end_trail)))?;

    if grid_start.year() < MIN_CALENDAR_YEAR || grid_end.year() > MAX_CALENDAR_YEAR {
        return None;
    }

    let mut weeks = Vec::new();
    let mut cursor = grid_start;
    while cursor <= grid_end {
        let mut week = Vec::with_capacity(7);
        for _ in 0..7 {
            week.push(cursor);
            cursor = cursor.succ_opt()?;
        }
        weeks.push(week);
    }
    Some(weeks)
}

/// Inclusive-start / exclusive-end `YYYY-MM-DD` query bounds padded by `[-1 day, +2 days]` around
/// `(year, month)` so UTC ISO timestamps can be pre-filtered in SQLite before exact local-time
/// month bucketing.
///
/// Returns `None` if `(year, month)` is invalid or bounds overflow `0001..=9999`.
#[must_use]
pub fn query_bounds(year: i32, month: u32) -> Option<(String, String)> {
    if !(MIN_CALENDAR_YEAR..=MAX_CALENDAR_YEAR).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let last_dom = days_in_month(year, month)?;
    let last = NaiveDate::from_ymd_opt(year, month, last_dom)?;

    let start = first.checked_sub_signed(Duration::days(1))?;
    let end = last.checked_add_signed(Duration::days(2))?;
    if start.year() < MIN_CALENDAR_YEAR || end.year() > MAX_CALENDAR_YEAR {
        return None;
    }
    Some((
        start.format("%Y-%m-%d").to_string(),
        end.format("%Y-%m-%d").to_string(),
    ))
}

/// Lightweight calendar mark representing a single timestamped record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub when: NaiveDateTime,
    pub kind: CalendarKind,
    pub place: CalendarPlace,
    pub record_id: String,
    pub seconds: f64,
}

/// Per-day aggregated summary for a month grid cell.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaySummary {
    pub count: usize,
    pub seconds: f64,
    pub by_kind: BTreeMap<CalendarKind, usize>,
}

/// Aggregated statistics for a single calendar month.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthStats {
    pub count: usize,
    pub seconds: f64,
    pub active_days: usize,
    pub busiest: Option<(NaiveDate, usize)>,
    pub by_kind: BTreeMap<CalendarKind, usize>,
}

/// Rich calendar agenda item (dictation, file, or meeting).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarItem {
    pub kind: CalendarKind,
    pub record_id: String,
    pub when: NaiveDateTime,
    pub title: String,
    pub preview: String,
    pub seconds: f64,
    pub place: CalendarPlace,
    pub also_on: String,
}

impl CalendarItem {
    /// Primary display label for this agenda card.
    #[must_use]
    pub fn label(&self) -> String {
        let title = self.title.trim();
        let preview = self.preview.trim();
        if self.kind == CalendarKind::Dictation {
            if !preview.is_empty() {
                return preview.to_owned();
            }
            if !title.is_empty() {
                return title.to_owned();
            }
            return self.kind.label().to_owned();
        }
        if !title.is_empty() {
            return title.to_owned();
        }
        if !preview.is_empty() {
            return preview.to_owned();
        }
        self.kind.label().to_owned()
    }

    /// `(chip, tooltip)` describing where this record is stored or originated.
    #[must_use]
    pub fn location(&self) -> (String, String) {
        if self.place.scope == PLACE_SCOPE_ON && !self.place.name.trim().is_empty() {
            let host = self.place.name.trim();
            return (
                format!("On {host}"),
                format!("Kept on {host}; opened from there"),
            );
        }
        let also = self.also_on.trim();
        if !also.is_empty() {
            return (
                format!("Also on {also}"),
                format!("Kept here and on {also}"),
            );
        }
        if self.place.scope == PLACE_SCOPE_FROM && !self.place.name.trim().is_empty() {
            let origin = self.place.name.trim();
            return (
                format!("From {origin}"),
                format!("Kept here for {origin}, a paired computer"),
            );
        }
        (String::new(), String::new())
    }
}

/// Input row fields for [`entry_item`].
#[derive(Debug, Clone, Default)]
pub struct CalendarEntryInput<'a> {
    pub id: &'a str,
    pub text: &'a str,
    pub title: Option<&'a str>,
    pub source_name: Option<&'a str>,
    pub entry_kind: Option<&'a str>,
    pub audio_duration_s: Option<f64>,
    pub origin_device_name: Option<&'a str>,
    pub stored_on: Option<&'a str>,
}

/// Convert a history entry into a [`CalendarItem`] with classified kind, preview, and place.
#[must_use]
pub fn entry_item(
    row: &CalendarEntryInput<'_>,
    when: NaiveDateTime,
    also_on: &str,
) -> CalendarItem {
    let (kind, source_label) = classify_source(row.source_name, row.entry_kind);
    let title = row
        .title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(source_label);
    let preview = if row.text.trim().is_empty() {
        String::new()
    } else {
        preview_text(row.text)
    };
    let place = record_place(row.stored_on, row.origin_device_name);
    CalendarItem {
        kind,
        record_id: row.id.to_owned(),
        when,
        title,
        preview,
        seconds: row.audio_duration_s.unwrap_or(0.0).max(0.0),
        place,
        also_on: also_on.to_owned(),
    }
}

/// Indexed, filterable collection of calendar [`Mark`]s supporting month/day bucketing,
/// milestones, streaks, and nearest-month navigation.
#[derive(Debug, Clone)]
pub struct CalendarIndex {
    marks: Vec<Mark>,
    active_days: BTreeSet<NaiveDate>,
    milestones: BTreeMap<String, i64>,
}

impl CalendarIndex {
    /// Build a [`CalendarIndex`] sorted by `(when, record_id)` with global milestone ordinals.
    #[must_use]
    pub fn new(mut marks: Vec<Mark>) -> Self {
        marks.sort_by(|a, b| {
            a.when
                .cmp(&b.when)
                .then_with(|| a.record_id.cmp(&b.record_id))
        });

        let mut active_days = BTreeSet::new();
        let mut milestones = BTreeMap::new();
        for (idx, mark) in marks.iter().enumerate() {
            active_days.insert(mark.when.date());
            let ordinal = (idx + 1) as i64;
            if is_milestone(ordinal) {
                milestones.insert(mark.record_id.clone(), ordinal);
            }
        }

        Self {
            marks,
            active_days,
            milestones,
        }
    }

    /// Load a [`CalendarIndex`] directly from SQLite `transcription_history` and `meetings`.
    pub fn load_from_db(db: &Database, tz: CalendarTimezone) -> DbResult<Self> {
        let mut marks = Vec::new();
        db.with_conn(|conn| {
            // 1. Transcription history rows.
            {
                let mut stmt = conn.prepare(
                    "SELECT id, created_at, source, duration_ms FROM transcription_history",
                )?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let id: String = row.get(0)?;
                    let created_at: String = row.get(1)?;
                    let source: Option<String> = row.get(2)?;
                    let duration_ms: Option<i64> = row.get(3)?;
                    let Some(when) = local_wall_time(Some(&created_at), tz) else {
                        continue;
                    };
                    let (kind, _) = classify_source(source.as_deref(), source.as_deref());
                    let seconds = duration_ms
                        .map(|ms| (ms.max(0) as f64) / 1000.0)
                        .unwrap_or(0.0);
                    marks.push(Mark {
                        when,
                        kind,
                        place: CalendarPlace::here(),
                        record_id: id,
                        seconds,
                    });
                }
            }

            // 2. Past / recorded meetings.
            {
                let mut stmt =
                    conn.prepare("SELECT id, started_at, ended_at, paused_total_ms FROM meetings")?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let id: String = row.get(0)?;
                    let started_at: String = row.get(1)?;
                    let ended_at: Option<String> = row.get(2)?;
                    let paused_ms: i64 = row.get(3)?;
                    let Some(when) = local_wall_time(Some(&started_at), tz) else {
                        continue;
                    };
                    let seconds = match (
                        DateTime::parse_from_rfc3339(&started_at).ok(),
                        ended_at
                            .as_deref()
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok()),
                    ) {
                        (Some(s), Some(e)) => {
                            let elapsed_ms =
                                (e - s).num_milliseconds().saturating_sub(paused_ms.max(0));
                            (elapsed_ms.max(0) as f64) / 1000.0
                        }
                        _ => 0.0,
                    };
                    marks.push(Mark {
                        when,
                        kind: CalendarKind::Meeting,
                        place: CalendarPlace::here(),
                        record_id: id,
                        seconds,
                    });
                }
            }

            Ok(())
        })?;
        Ok(Self::new(marks))
    }

    /// All marks in canonical `(when, record_id)` order.
    #[must_use]
    pub fn marks(&self) -> &[Mark] {
        &self.marks
    }

    /// All distinct calendar dates that contain at least one mark.
    #[must_use]
    pub fn active_days(&self) -> &BTreeSet<NaiveDate> {
        &self.active_days
    }

    /// Distinct places present in the index: `Here` first, then `From` before `On`,
    /// sorted case-insensitively by name.
    #[must_use]
    pub fn places(&self) -> Vec<CalendarPlace> {
        let mut unique: Vec<CalendarPlace> = Vec::new();
        for mark in &self.marks {
            if !unique.contains(&mark.place) {
                unique.push(mark.place.clone());
            }
        }
        unique.sort_by(|a, b| {
            a.sort_rank()
                .cmp(&b.sort_rank())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        unique
    }

    /// Filter marks by optional `kinds` set and optional `place`.
    #[must_use]
    pub fn select(
        &self,
        kinds: Option<&BTreeSet<CalendarKind>>,
        place: Option<&CalendarPlace>,
    ) -> Vec<&Mark> {
        self.marks
            .iter()
            .filter(|m| {
                kinds.is_none_or(|k| k.contains(&m.kind)) && place.is_none_or(|p| &m.place == p)
            })
            .collect()
    }

    /// Record counts per `(year, month)` matching the optional filters.
    #[must_use]
    pub fn month_counts(
        &self,
        kinds: Option<&BTreeSet<CalendarKind>>,
        place: Option<&CalendarPlace>,
    ) -> BTreeMap<MonthKey, usize> {
        let mut counts = BTreeMap::new();
        for mark in self.select(kinds, place) {
            *counts.entry(month_key(mark.when.date())).or_insert(0) += 1;
        }
        counts
    }

    /// Day-by-day summaries for `(year, month)` matching the optional filters.
    #[must_use]
    pub fn days(
        &self,
        year: i32,
        month: u32,
        kinds: Option<&BTreeSet<CalendarKind>>,
        place: Option<&CalendarPlace>,
    ) -> BTreeMap<NaiveDate, DaySummary> {
        let target = MonthKey::new(year, month);
        let mut out: BTreeMap<NaiveDate, DaySummary> = BTreeMap::new();
        for mark in self.select(kinds, place) {
            let day = mark.when.date();
            if month_key(day) != target {
                continue;
            }
            let summary = out.entry(day).or_default();
            summary.count += 1;
            summary.seconds += mark.seconds;
            *summary.by_kind.entry(mark.kind).or_insert(0) += 1;
        }
        out
    }

    /// Aggregated month statistics (`count`, `seconds`, `active_days`, `busiest`, `by_kind`).
    ///
    /// When multiple days tie for busiest, the earliest date wins.
    #[must_use]
    pub fn month_stats(
        &self,
        year: i32,
        month: u32,
        kinds: Option<&BTreeSet<CalendarKind>>,
        place: Option<&CalendarPlace>,
    ) -> MonthStats {
        let days = self.days(year, month, kinds, place);
        let mut stats = MonthStats {
            active_days: days.len(),
            ..Default::default()
        };
        for (day, summary) in days {
            stats.count += summary.count;
            stats.seconds += summary.seconds;
            for (kind, count) in summary.by_kind {
                *stats.by_kind.entry(kind).or_insert(0) += count;
            }
            match stats.busiest {
                Some((_, best_count)) if summary.count <= best_count => {}
                _ => stats.busiest = Some((day, summary.count)),
            }
        }
        stats
    }

    /// Consecutive active-day streak relative to `today`.
    ///
    /// Stays alive through `today` before anything has been recorded by counting back from
    /// yesterday when `today` is not yet active.
    #[must_use]
    pub fn streak(&self, today: NaiveDate) -> usize {
        let mut cursor = if self.active_days.contains(&today) {
            today
        } else {
            let Some(yesterday) = today.pred_opt() else {
                return 0;
            };
            yesterday
        };
        let mut count = 0usize;
        while self.active_days.contains(&cursor) {
            count += 1;
            let Some(prev) = cursor.pred_opt() else {
                break;
            };
            cursor = prev;
        }
        count
    }

    /// Global milestone ordinal for `record_id`, or `None` if not a milestone.
    #[must_use]
    pub fn milestone(&self, record_id: &str) -> Option<i64> {
        self.milestones.get(record_id).copied()
    }

    /// Map of calendar dates in `(year, month)` to the largest milestone ordinal reached that day.
    #[must_use]
    pub fn milestone_days(&self, year: i32, month: u32) -> BTreeMap<NaiveDate, i64> {
        let target = MonthKey::new(year, month);
        let mut out: BTreeMap<NaiveDate, i64> = BTreeMap::new();
        for mark in &self.marks {
            let day = mark.when.date();
            if month_key(day) != target {
                continue;
            }
            if let Some(ordinal) = self.milestone(&mark.record_id) {
                let entry = out.entry(day).or_insert(ordinal);
                if ordinal > *entry {
                    *entry = ordinal;
                }
            }
        }
        out
    }

    /// Closest populated month to `target` matching the optional filters.
    ///
    /// Ties in distance are broken in favor of the earlier month.
    #[must_use]
    pub fn nearest_month(
        &self,
        target: MonthKey,
        kinds: Option<&BTreeSet<CalendarKind>>,
        place: Option<&CalendarPlace>,
    ) -> Option<MonthKey> {
        let counts = self.month_counts(kinds, place);
        counts
            .keys()
            .copied()
            .min_by_key(|&key| (month_distance(key, target), key))
    }
}
