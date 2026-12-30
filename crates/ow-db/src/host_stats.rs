//! Statistics about the work this computer does for paired ones.
//!
//! Rows are written as the host serves a request and hold no words. They outlive the records and
//! the pairing they came from. The summary is the one Python OpenWhisper sends to paired
//! computers (`services/storage/host_stats.py`), field for field.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, TimeZone, Timelike, Utc};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::connection::Database;
use crate::error::DbResult;
use crate::fts::{format_utc, parse_utc};

mod day;
pub use day::{ComputerDay, HostDay};

pub(crate) const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS host_work (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    timestamp TEXT NOT NULL,
    kind TEXT NOT NULL,
    device_id TEXT,
    device_name TEXT,
    words INTEGER NOT NULL DEFAULT 0,
    audio_seconds REAL,
    host_seconds REAL,
    engine_label TEXT,
    language TEXT,
    success BOOLEAN NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_host_work_timestamp ON host_work (timestamp);
"#;

const COLUMNS: &str = "timestamp, kind, device_id, device_name, words, audio_seconds, \
                       host_seconds, engine_label, language, success";

/// Take over what Python OpenWhisper counted, from a database it made.
pub(crate) fn backfill(conn: &Connection) -> DbResult<()> {
    let found: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM pragma_table_info('host_stats')
             WHERE name IN ('{}')",
            COLUMNS.replace(", ", "','")
        ),
        [],
        |row| row.get(0),
    )?;
    if found == 10 {
        conn.execute(
            &format!(
                "INSERT INTO host_work ({COLUMNS})
                 SELECT {COLUMNS} FROM host_stats WHERE kind <> 'marker' ORDER BY id"
            ),
            [],
        )?;
    }
    Ok(())
}

/// Everything a host does for others, in the order it is shown.
pub const SERVICES: [&str; 9] = [
    "transcribe",
    "text_cleanup",
    "fast_judge",
    "file_decode",
    "meeting_ai",
    "meeting",
    "walkthrough",
    "agent_ask",
    "record_stored",
];
const SPEECH: [&str; 3] = ["transcribe", "file_decode", "meeting"];
const AI: [&str; 5] = [
    "text_cleanup",
    "fast_judge",
    "walkthrough",
    "meeting_ai",
    "agent_ask",
];
const DECODING: [&str; 2] = ["transcribe", "file_decode"];
pub(crate) const PERIODS: [(&str, Option<u64>); 3] =
    [("week", Some(7)), ("month", Some(30)), ("all", None)];
pub(crate) const ACTIVITY_DAYS: u64 = 371;
const MONTH_BARS: usize = 12;
const MIN_MONTH_BARS: usize = 6;
const TOP_CLIENTS: usize = 6;

/// One piece of work to count.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewHostStat {
    /// One of [`SERVICES`].
    pub kind: String,
    pub device_id: String,
    pub device_name: String,
    pub words: u64,
    pub audio_seconds: f64,
    pub host_seconds: f64,
    pub engine_label: String,
    pub language: String,
    pub success: bool,
    pub at: Option<DateTime<Utc>>,
}

/// One piece of work, for a list of the latest.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostWorkRow {
    pub at: String,
    pub kind: String,
    pub client: String,
    pub audio_seconds: f64,
    pub host_seconds: f64,
    pub success: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostServiceStats {
    pub key: String,
    pub count: u64,
    pub words: u64,
    pub audio_seconds: f64,
    pub host_seconds: f64,
    pub failed: u64,
    /// Requests per bar of the period's chart, oldest first.
    pub trend: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ClientUsage {
    pub name: String,
    /// Local-only identity for matching storage, excluded from paired summaries.
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub last_active: Option<DateTime<Utc>>,
    pub words: u64,
    pub requests: u64,
    pub failed_requests: u64,
    pub audio_seconds: f64,
    pub host_seconds: f64,
    pub decode_audio_seconds: f64,
    pub decode_host_seconds: f64,
    pub decode_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostPeriodStats {
    pub key: String,
    pub days: Option<u64>,
    pub words: u64,
    pub previous_words: Option<u64>,
    pub requests: u64,
    pub previous_requests: Option<u64>,
    pub failed_requests: u64,
    pub transcriptions: u64,
    pub ai_requests: u64,
    pub audio_seconds: f64,
    pub host_seconds: f64,
    pub decode_audio_seconds: f64,
    pub decode_host_seconds: f64,
    pub decode_count: u64,
    /// `words` or `requests`: what `bars` and `grid` count.
    pub bars_unit: String,
    pub bars: Vec<(NaiveDate, u64)>,
    /// By weekday (Monday first), then hour.
    pub grid: Vec<Vec<u64>>,
    pub top_clients: Vec<ClientUsage>,
    pub service_shares: Vec<(String, u64)>,
    pub engine_shares: Vec<(String, u64)>,
    pub language_shares: Vec<(String, u64)>,
    pub services: Vec<HostServiceStats>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostStatsSummary {
    pub words_all_time: u64,
    pub requests_all_time: u64,
    pub audio_seconds_all_time: f64,
    pub host_seconds_all_time: f64,
    pub entries: u64,
    pub client_count: u64,
    pub day_streak: u64,
    pub longest_streak: u64,
    pub served_today: bool,
    pub first_day: Option<NaiveDate>,
    pub activity_unit: String,
    pub activity: Vec<(NaiveDate, u64)>,
    pub periods: Vec<HostPeriodStats>,
}

impl HostStatsSummary {
    /// Python's host_stats response omits both values, even if sharing names is enabled.
    pub fn peer_payload(self) -> serde_json::Result<serde_json::Value> {
        let mut payload = serde_json::to_value(self)?;
        if let Some(periods) = payload["periods"].as_array_mut() {
            for period in periods {
                if let Some(clients) = period["top_clients"].as_array_mut() {
                    for client in clients
                        .iter_mut()
                        .filter_map(serde_json::Value::as_object_mut)
                    {
                        client.remove("device_id");
                        client.remove("last_active");
                    }
                }
            }
        }
        Ok(payload)
    }
}

/// Whose names a summary shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Names<'a> {
    Real,
    /// Hide them all but the reader's own, which reads "This computer".
    HiddenFrom(&'a str),
}

struct Row {
    day: NaiveDate,
    hour: usize,
    device_id: String,
    local_timestamp: Option<DateTime<Utc>>,
    kind: String,
    client: String,
    words: u64,
    audio: f64,
    host: f64,
    engine: String,
    language: String,
    ok: bool,
}

impl Row {
    fn is(&self, kinds: &[&str]) -> bool {
        kinds.contains(&self.kind.as_str())
    }

    fn spoken(&self) -> u64 {
        if self.ok && self.is(&SPEECH) {
            self.words
        } else {
            0
        }
    }

    fn timed(&self) -> bool {
        self.is(&DECODING) && self.audio > 0.0 && self.host > 0.0
    }
}

#[derive(Debug, Clone)]
pub struct HostStatsRepository {
    db: Database,
}

impl HostStatsRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn record(&self, stat: &NewHostStat) -> DbResult<()> {
        if !SERVICES.contains(&stat.kind.as_str()) {
            return Ok(());
        }
        let text = |value: &str, most: usize| {
            let clean = value.split_whitespace().collect::<Vec<_>>().join(" ");
            (!clean.is_empty()).then(|| clean.chars().take(most).collect::<String>())
        };
        self.db.with_conn(|conn| {
            conn.execute(
                &format!(
                    "INSERT INTO host_work ({COLUMNS})
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
                ),
                params![
                    format_utc(stat.at.unwrap_or_else(Utc::now)),
                    stat.kind,
                    text(&stat.device_id, 128),
                    text(&stat.device_name, 120).unwrap_or_else(|| "Paired computer".to_owned()),
                    i64::try_from(stat.words).unwrap_or(i64::MAX),
                    stat.audio_seconds.max(0.0),
                    stat.host_seconds.max(0.0),
                    text(&stat.engine_label, 120),
                    text(&stat.language, 32),
                    stat.success,
                ],
            )?;
            Ok(())
        })
    }

    /// The latest work, newest first.
    pub fn recent(
        &self,
        most: usize,
        current_names: &HashMap<String, String>,
    ) -> DbResult<Vec<HostWorkRow>> {
        self.db.with_conn(|conn| {
            let mut query = conn.prepare(
                "SELECT timestamp, kind, COALESCE(device_id, ''), COALESCE(device_name, ''),
                        COALESCE(audio_seconds, 0), COALESCE(host_seconds, 0), success
                 FROM host_work ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = query.query_map([i64::try_from(most).unwrap_or(0)], |row| {
                let device: String = row.get(2)?;
                Ok(HostWorkRow {
                    at: row.get(0)?,
                    kind: row.get(1)?,
                    client: match current_names.get(&device) {
                        Some(name) => name.clone(),
                        None => row.get(3)?,
                    },
                    audio_seconds: row.get(4)?,
                    host_seconds: row.get(5)?,
                    success: row.get(6)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Forget all of it. History, records and this computer's own statistics stay.
    pub fn reset(&self) -> DbResult<()> {
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM host_work", [])?;
            Ok(())
        })
    }

    /// What this computer did for others, up to today.
    pub fn summary(
        &self,
        names: Names,
        current_names: &HashMap<String, String>,
    ) -> DbResult<HostStatsSummary> {
        self.summary_on(names, current_names, Local::now().date_naive(), &Local)
    }

    /// [`Self::summary`] for a given day and time zone.
    pub fn summary_on<Tz: TimeZone>(
        &self,
        names: Names,
        current_names: &HashMap<String, String>,
        today: NaiveDate,
        zone: &Tz,
    ) -> DbResult<HostStatsSummary> {
        let rows = self.rows(names, current_names, zone)?;
        Ok(summarize(&rows, today))
    }

    fn rows<Tz: TimeZone>(
        &self,
        names: Names,
        current_names: &HashMap<String, String>,
        zone: &Tz,
    ) -> DbResult<Vec<Row>> {
        let mut hidden: HashMap<(bool, String), String> = HashMap::new();
        self.db.with_read(|conn| {
            let mut query = conn.prepare(
                "SELECT timestamp, kind, COALESCE(device_id, ''), COALESCE(device_name, ''),
                        words, COALESCE(audio_seconds, 0), COALESCE(host_seconds, 0),
                        COALESCE(engine_label, ''), COALESCE(language, ''), success
                 FROM host_work ORDER BY id",
            )?;
            let mut found = query.query([])?;
            let mut rows = Vec::new();
            while let Some(row) = found.next()? {
                let kind: String = row.get(1)?;
                let Some(at) = day::local_instant(&row.get::<_, String>(0)?, zone) else {
                    continue;
                };
                if !SERVICES.contains(&kind.as_str()) {
                    continue;
                }
                let (device, saved): (String, String) = (row.get(2)?, row.get(3)?);
                let real = current_names.get(&device).cloned().unwrap_or(saved);
                let local = matches!(names, Names::Real);
                let device_id = if local { device.clone() } else { String::new() };
                let client = match names {
                    Names::Real => real,
                    Names::HiddenFrom(reader) if !device.is_empty() && device == reader => {
                        "This computer".to_owned()
                    }
                    Names::HiddenFrom(_) => {
                        let next = hidden.len() + 1;
                        let key = if device.is_empty() {
                            (false, real)
                        } else {
                            (true, device)
                        };
                        hidden
                            .entry(key)
                            .or_insert_with(|| format!("Computer {next}"))
                            .clone()
                    }
                };
                rows.push(Row {
                    day: at.date_naive(),
                    hour: at.hour() as usize,
                    device_id,
                    local_timestamp: local.then(|| at.with_timezone(&Utc)),
                    kind,
                    client,
                    words: u64::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
                    audio: row.get::<_, f64>(5)?.max(0.0),
                    host: row.get::<_, f64>(6)?.max(0.0),
                    engine: row.get(7)?,
                    language: row.get(8)?,
                    ok: row.get(9)?,
                });
            }
            Ok(rows)
        })
    }
}

pub(crate) type ByDay = BTreeMap<NaiveDate, u64>;

fn summarize(rows: &[Row], today: NaiveDate) -> HostStatsSummary {
    let mut words_by_day = ByDay::new();
    let mut requests_by_day = ByDay::new();
    let mut clients = BTreeSet::new();
    let (mut audio, mut host) = (0.0, 0.0);
    for row in rows.iter().filter(|r| r.ok) {
        *requests_by_day.entry(row.day).or_default() += 1;
        *words_by_day.entry(row.day).or_default() += row.spoken();
        clients.insert(row.client.as_str());
        audio += row.audio;
        host += row.host;
    }
    let words_all_time: u64 = words_by_day.values().sum();
    let speech = words_all_time > 0;
    let activity = if speech {
        &words_by_day
    } else {
        &requests_by_day
    };
    let days: BTreeSet<NaiveDate> = requests_by_day.keys().copied().collect();
    HostStatsSummary {
        words_all_time,
        requests_all_time: requests_by_day.values().sum(),
        audio_seconds_all_time: audio,
        host_seconds_all_time: host,
        entries: rows.len() as u64,
        client_count: clients.len() as u64,
        day_streak: streak(&days, today),
        longest_streak: longest_streak(&days),
        served_today: days.contains(&today),
        first_day: days.first().copied(),
        activity_unit: unit(speech),
        activity: days_back(today, ACTIVITY_DAYS, activity),
        periods: PERIODS
            .iter()
            .map(|(key, span)| {
                period(
                    rows,
                    &words_by_day,
                    &requests_by_day,
                    speech,
                    key,
                    *span,
                    today,
                )
            })
            .collect(),
    }
}

fn unit(words: bool) -> String {
    if words { "words" } else { "requests" }.to_owned()
}

fn period(
    rows: &[Row],
    words_by_day: &ByDay,
    requests_by_day: &ByDay,
    any_speech: bool,
    key: &str,
    span: Option<u64>,
    today: NaiveDate,
) -> HostPeriodStats {
    let start = span.map(|days| today - Days::new(days - 1));
    let every: Vec<&Row> = rows
        .iter()
        .filter(|r| start.is_none_or(|start| (start..=today).contains(&r.day)))
        .collect();
    let before = |by_day: &ByDay| {
        let (start, days) = (start?, span?);
        Some(
            (1..=days)
                .filter_map(|back| by_day.get(&(start - Days::new(back))))
                .sum::<u64>(),
        )
    };
    let done: Vec<&Row> = every.iter().copied().filter(|r| r.ok).collect();
    let words: u64 = done.iter().map(|r| r.spoken()).sum();
    let use_words = words > 0 || (any_speech && done.is_empty());
    let series = if use_words {
        words_by_day
    } else {
        requests_by_day
    };
    let bars = match span {
        Some(days) => days_back(today, days, series),
        None => month_bars(series, today),
    };
    let mut grid = vec![vec![0; 24]; 7];
    for row in &done {
        grid[row.day.weekday().num_days_from_monday() as usize][row.hour] +=
            if use_words { row.spoken() } else { 1 };
    }
    let count = |kinds: &[&str]| done.iter().filter(|r| r.is(kinds)).count() as u64;
    let decoded: Vec<&&Row> = done.iter().filter(|r| r.timed()).collect();
    let speech: Vec<&Row> = done.iter().copied().filter(|r| r.is(&SPEECH)).collect();
    HostPeriodStats {
        key: key.to_owned(),
        days: span,
        words,
        previous_words: before(words_by_day),
        requests: done.len() as u64,
        previous_requests: before(requests_by_day),
        failed_requests: (every.len() - done.len()) as u64,
        transcriptions: count(&["transcribe"]),
        ai_requests: count(&AI),
        audio_seconds: done.iter().map(|r| r.audio).sum(),
        host_seconds: done.iter().map(|r| r.host).sum(),
        decode_audio_seconds: decoded.iter().map(|r| r.audio).sum(),
        decode_host_seconds: decoded.iter().map(|r| r.host).sum(),
        decode_count: decoded.len() as u64,
        bars_unit: unit(use_words),
        services: services(&every, &bars, span.is_none()),
        bars,
        grid,
        top_clients: top_clients(&every, words > 0),
        service_shares: shares(&done, |r| &r.kind),
        engine_shares: shares(&speech, |r| &r.engine),
        language_shares: shares(&speech, |r| &r.language),
    }
}

pub(crate) fn days_back(today: NaiveDate, days: u64, by_day: &ByDay) -> Vec<(NaiveDate, u64)> {
    (0..days)
        .rev()
        .map(|back| today - Days::new(back))
        .map(|day| (day, by_day.get(&day).copied().unwrap_or(0)))
        .collect()
}

pub(crate) fn month_of(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

/// The last months, back to the first with anything in it, and never too few to read as a chart.
pub(crate) fn month_bars(by_day: &ByDay, today: NaiveDate) -> Vec<(NaiveDate, u64)> {
    let mut by_month = ByDay::new();
    for (day, value) in by_day {
        *by_month.entry(month_of(*day)).or_default() += value;
    }
    let first = by_month.keys().next().copied().unwrap_or(today);
    let mut months = vec![month_of(today)];
    while months.len() < MONTH_BARS && (months[0] > first || months.len() < MIN_MONTH_BARS) {
        months.insert(0, month_of(months[0] - Days::new(1)));
    }
    months
        .into_iter()
        .map(|month| (month, by_month.get(&month).copied().unwrap_or(0)))
        .collect()
}

pub(crate) fn streak(days: &BTreeSet<NaiveDate>, today: NaiveDate) -> u64 {
    let mut day = if days.contains(&today) {
        today
    } else {
        today - Days::new(1)
    };
    let mut streak = 0;
    while days.contains(&day) {
        streak += 1;
        day = day - Days::new(1);
    }
    streak
}

pub(crate) fn longest_streak(days: &BTreeSet<NaiveDate>) -> u64 {
    let (mut longest, mut run) = (0, 0);
    let mut last = None;
    for day in days {
        run = if last == Some(*day - Days::new(1)) {
            run + 1
        } else {
            1
        };
        longest = longest.max(run);
        last = Some(*day);
    }
    longest
}

fn shares(rows: &[&Row], key: impl Fn(&Row) -> &String) -> Vec<(String, u64)> {
    let mut counts: BTreeMap<&String, u64> = BTreeMap::new();
    for row in rows {
        let name = key(row);
        if !name.is_empty() {
            *counts.entry(name).or_default() += 1;
        }
    }
    let mut all: Vec<(String, u64)> = counts.into_iter().map(|(k, n)| (k.clone(), n)).collect();
    all.sort_by_key(|(name, count)| (std::cmp::Reverse(*count), name.to_lowercase()));
    all
}

fn top_clients(rows: &[&Row], by_words: bool) -> Vec<ClientUsage> {
    let mut clients: BTreeMap<&str, ClientUsage> = BTreeMap::new();
    for row in rows {
        let client = clients.entry(&row.client).or_insert_with(|| ClientUsage {
            name: row.client.clone(),
            ..ClientUsage::default()
        });
        if client.device_id.is_empty() {
            client.device_id.clone_from(&row.device_id);
        }
        if !row.ok {
            client.failed_requests += 1;
            continue;
        }
        client.requests += 1;
        client.last_active = client.last_active.max(row.local_timestamp);
        client.words += row.spoken();
        client.audio_seconds += row.audio;
        client.host_seconds += row.host;
        if row.timed() {
            client.decode_audio_seconds += row.audio;
            client.decode_host_seconds += row.host;
            client.decode_count += 1;
        }
    }
    let mut all: Vec<ClientUsage> = clients.into_values().collect();
    all.sort_by_key(|c| {
        let first = if by_words { c.words } else { c.requests };
        (
            std::cmp::Reverse((first, c.requests)),
            c.name.to_lowercase(),
        )
    });
    all.truncate(TOP_CLIENTS);
    all
}

fn services(rows: &[&Row], bars: &[(NaiveDate, u64)], monthly: bool) -> Vec<HostServiceStats> {
    SERVICES
        .iter()
        .map(|key| {
            let mut stats = HostServiceStats {
                key: (*key).to_owned(),
                trend: vec![0; bars.len()],
                ..HostServiceStats::default()
            };
            for row in rows.iter().filter(|r| r.kind == *key) {
                if !row.ok {
                    stats.failed += 1;
                    continue;
                }
                stats.count += 1;
                stats.words += row.words;
                stats.audio_seconds += row.audio;
                stats.host_seconds += row.host;
                let slot = if monthly { month_of(row.day) } else { row.day };
                if let Some(at) = bars.iter().position(|(start, _)| *start == slot) {
                    stats.trend[at] += 1;
                }
            }
            stats
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: u32, hour: u32) -> Option<DateTime<Utc>> {
        Utc.with_ymd_and_hms(2026, 3, day, hour, 0, 0).single()
    }

    fn day(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, day).unwrap()
    }

    fn filled() -> HostStatsRepository {
        let repo = HostStatsRepository::new(Database::in_memory().unwrap());
        let speech = |id: &str, name: &str, words, when| NewHostStat {
            kind: "transcribe".into(),
            device_id: id.into(),
            device_name: name.into(),
            words,
            audio_seconds: 10.0,
            host_seconds: 0.5,
            engine_label: "Parakeet".into(),
            language: "en".into(),
            success: true,
            at: when,
        };
        for stat in [
            speech("a", "Laptop", 30, at(10, 9)),
            speech("a", "Laptop", 20, at(9, 9)),
            speech("b", "Tablet", 100, at(1, 23)),
            NewHostStat {
                kind: "text_cleanup".into(),
                words: 7,
                engine_label: "small".into(),
                ..speech("b", "Tablet", 0, at(10, 12))
            },
            NewHostStat {
                success: false,
                ..speech("b", "Tablet", 0, at(10, 13))
            },
            NewHostStat {
                kind: "not a service".into(),
                ..speech("b", "Tablet", 5, at(10, 14))
            },
        ] {
            repo.record(&stat).unwrap();
        }
        repo
    }

    #[test]
    fn a_week_counts_words_work_and_computers() {
        let all = filled()
            .summary_on(Names::Real, &HashMap::new(), day(10), &Utc)
            .unwrap();
        assert_eq!((all.entries, all.requests_all_time), (5, 4));
        assert_eq!((all.words_all_time, all.client_count), (150, 2));
        assert_eq!((all.day_streak, all.longest_streak), (2, 2));
        assert!(all.served_today);
        assert_eq!(all.first_day, Some(day(1)));
        assert_eq!(all.activity.len(), 371);
        let week = &all.periods[0];
        assert_eq!((week.words, week.previous_words), (50, Some(100)));
        assert_eq!((week.requests, week.failed_requests), (3, 1));
        assert_eq!((week.transcriptions, week.ai_requests), (2, 1));
        assert_eq!(week.bars.last(), Some(&(day(10), 30)));
        // The 10th was a Tuesday. A cleanup adds no spoken words.
        assert_eq!((week.grid[1][9], week.grid[1][12]), (30, 0));
        assert_eq!(week.top_clients[0].name, "Laptop");
        assert_eq!(week.top_clients[0].device_id, "a");
        assert_eq!(week.top_clients[0].last_active, at(10, 9));
        assert_eq!(week.top_clients[1].last_active, at(10, 12));
        assert_eq!(week.top_clients[1].failed_requests, 1);
        assert_eq!(week.engine_shares, [("Parakeet".to_owned(), 2)]);
        assert_eq!(week.services[0].trend[6], 1);
        assert_eq!(week.services[1].words, 7);
        assert_eq!(all.periods[2].bars.len(), 6);
        let peer = all.peer_payload().unwrap();
        for period in peer["periods"].as_array().unwrap() {
            for client in period["top_clients"].as_array().unwrap() {
                assert!(client.get("device_id").is_none());
                assert!(client.get("last_active").is_none());
                assert!(client["decode_count"].is_number());
            }
        }
    }

    #[test]
    fn what_python_openwhisper_counted_is_kept() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE host_stats (id INTEGER PRIMARY KEY, source_key TEXT, timestamp TEXT,
                kind TEXT, device_id TEXT, device_name TEXT, words INTEGER, audio_seconds REAL,
                host_seconds REAL, engine_label TEXT, language TEXT, success BOOLEAN);
             INSERT INTO host_stats VALUES
                (1, NULL, '2026-03-10T09:00:00+00:00', 'marker', NULL, NULL, 0, NULL, NULL,
                 NULL, NULL, 1),
                (2, NULL, '2026-03-10T09:00:00.123456+00:00', 'transcribe', 'a', 'Laptop', 12,
                 3.0, 0.2, 'Whisper', 'en', 1);",
        )
        .unwrap();
        conn.execute_batch(MIGRATION).unwrap();
        backfill(&conn).unwrap();
        let kept: (i64, i64) = conn
            .query_row("SELECT COUNT(*), SUM(words) FROM host_work", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(kept, (1, 12));
    }

    #[test]
    fn names_can_be_hidden_from_a_paired_computer() {
        let repo = filled();
        let hidden = repo
            .summary_on(Names::HiddenFrom("a"), &HashMap::new(), day(10), &Utc)
            .unwrap();
        let names: Vec<_> = hidden.periods[2]
            .top_clients
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["Computer 1", "This computer"]);
        // A computer renamed since shows its name now.
        let renamed = HashMap::from([("b".to_owned(), "Kitchen".to_owned())]);
        let latest = repo.recent(2, &renamed).unwrap();
        assert_eq!(
            (latest[0].client.as_str(), latest[0].success),
            ("Kitchen", false)
        );
        assert_eq!(latest[1].kind, "text_cleanup");
        let shown = repo
            .summary_on(Names::Real, &renamed, day(10), &Utc)
            .unwrap();
        assert_eq!(shown.periods[2].top_clients[0].name, "Kitchen");
        repo.reset().unwrap();
        let empty = repo
            .summary_on(Names::Real, &renamed, day(10), &Utc)
            .unwrap();
        assert_eq!((empty.entries, empty.periods.len()), (0, 3));
    }
}
