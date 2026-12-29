//! What the user did with OpenWhisper, over a week, a month and all time.
//!
//! Follows `services/storage/dictation_stats.py`. Days and hours are the user's own.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, TimeZone, Timelike, Utc};
use serde::Serialize;

use crate::connection::Database;
use crate::error::DbResult;
use crate::fts::{count_words, parse_utc};
use crate::host_stats::{
    ACTIVITY_DAYS, ByDay, PERIODS, days_back, longest_streak, month_bars, month_of, streak,
};
use crate::stats::{BASELINE_TYPING_WPM, COUNTED_KINDS, MIN_PACE_DURATION_MS};

const TOP_APPS: usize = 5;

/// Something counted that is not a dictation: a meeting, a file or a walkthrough.
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    /// `meetings`, `files` or `walkthroughs`.
    pub kind: &'static str,
    pub at: DateTime<Utc>,
    pub seconds: f64,
    pub words: u64,
    pub shots: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct FeatureStats {
    /// `meetings`, `files`, `walkthroughs` or `commands`.
    pub key: String,
    pub count: u64,
    pub seconds: f64,
    pub words: u64,
    pub shots: u64,
    /// `count` per bar of the period's chart, oldest first.
    pub trend: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct PeriodStats {
    pub key: String,
    pub days: Option<u64>,
    pub words: u64,
    /// Words in as many days just before, or `None` for all time.
    pub previous_words: Option<u64>,
    pub dictations: u64,
    pub average_wpm: f64,
    /// Minutes typing these words would have taken, less saying them.
    pub minutes_saved: f64,
    pub words_cleaned_up: u64,
    pub top_apps: Vec<(String, u64)>,
    pub bars: Vec<(NaiveDate, u64)>,
    /// By weekday (Monday first), then hour.
    pub grid: Vec<Vec<u64>>,
    pub languages: Vec<(String, u64)>,
    pub features: Vec<FeatureStats>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UsageSummary {
    pub words_all_time: u64,
    pub entries: u64,
    pub day_streak: u64,
    pub longest_streak: u64,
    pub dictated_today: bool,
    pub first_day: Option<NaiveDate>,
    pub next_milestone: i64,
    /// Words per day for the last 53 weeks, oldest first.
    pub activity: Vec<(NaiveDate, u64)>,
    pub periods: Vec<PeriodStats>,
}

struct Row {
    day: NaiveDate,
    hour: usize,
    kind: String,
    words: u64,
    final_words: u64,
    edited: u64,
    ms: i64,
    app: String,
    language: String,
    shots: u64,
}

impl Row {
    fn spoken(&self) -> bool {
        COUNTED_KINDS.contains(&self.kind.as_str())
    }

    fn feature(&self) -> Option<&'static str> {
        Some(match self.kind.as_str() {
            "meeting" | "meetings" => "meetings",
            "file" | "files" | "upload" => "files",
            "walkthrough" | "walkthroughs" => "walkthroughs",
            "command" | "transform" => "commands",
            _ => return None,
        })
    }
}

/// Everything counted up to today. `more` adds what other tables and files record.
pub fn summary(db: &Database, more: &[Activity]) -> DbResult<UsageSummary> {
    summary_on(db, more, Local::now().date_naive(), &Local)
}

/// [`summary`] for a given day and time zone.
pub fn summary_on<Tz: TimeZone>(
    db: &Database,
    more: &[Activity],
    today: NaiveDate,
    zone: &Tz,
) -> DbResult<UsageSummary> {
    let mut rows = rows(db, zone)?;
    rows.extend(meetings(db)?.iter().chain(more).map(|a| {
        let at = a.at.with_timezone(zone);
        Row {
            day: at.date_naive(),
            hour: at.hour() as usize,
            kind: a.kind.to_owned(),
            words: 0,
            final_words: a.words,
            edited: 0,
            ms: (a.seconds * 1000.0) as i64,
            app: String::new(),
            language: String::new(),
            shots: a.shots,
        }
    }));
    let mut by_day = ByDay::new();
    let mut days = BTreeSet::new();
    for row in rows.iter().filter(|r| r.spoken()) {
        *by_day.entry(row.day).or_default() += row.words;
        days.insert(row.day);
    }
    let words: u64 = by_day.values().sum();
    Ok(UsageSummary {
        words_all_time: words,
        entries: rows.len() as u64,
        day_streak: streak(&days, today),
        longest_streak: longest_streak(&days),
        dictated_today: days.contains(&today),
        first_day: days.first().copied(),
        next_milestone: crate::stats::next_milestone(i64::try_from(words).unwrap_or(i64::MAX)),
        activity: days_back(today, ACTIVITY_DAYS, &by_day),
        periods: PERIODS
            .iter()
            .map(|(key, span)| period(&rows, &by_day, key, *span, today))
            .collect(),
    })
}

fn rows<Tz: TimeZone>(db: &Database, zone: &Tz) -> DbResult<Vec<Row>> {
    db.with_read(|conn| {
        let mut query = conn.prepare(
            "SELECT recorded_at, entry_kind, word_count, final_word_count, words_edited,
                    duration_ms, COALESCE(app_name, ''), COALESCE(language, ''), shots
             FROM dictation_stats",
        )?;
        let mut found = query.query([])?;
        let mut rows = Vec::new();
        while let Some(row) = found.next()? {
            let Some(at) = parse_utc(&row.get::<_, String>(0)?) else {
                continue;
            };
            let at = at.with_timezone(zone);
            let count = |column| -> rusqlite::Result<u64> {
                Ok(u64::try_from(row.get::<_, i64>(column)?).unwrap_or(0))
            };
            rows.push(Row {
                day: at.date_naive(),
                hour: at.hour() as usize,
                kind: row.get(1)?,
                words: count(2)?,
                final_words: count(3)?,
                edited: count(4)?,
                ms: row.get(5)?,
                app: row.get(6)?,
                language: row.get(7)?,
                shots: count(8)?,
            });
        }
        Ok(rows)
    })
}

/// Meetings that ended, with their length and words.
fn meetings(db: &Database) -> DbResult<Vec<Activity>> {
    db.with_read(|conn| {
        let mut query = conn.prepare(
            "SELECT m.started_at, m.ended_at, COALESCE(GROUP_CONCAT(s.text, ' '), '')
             FROM meetings m LEFT JOIN meeting_segments s ON s.meeting_id = m.id
             WHERE m.ended_at IS NOT NULL
               AND CASE WHEN json_valid(m.metadata_json) THEN nullif(json_extract(m.metadata_json, '$.origin_device_id'), '') END IS NULL
             GROUP BY m.id",
        )?;
        let mut found = query.query([])?;
        let mut all = Vec::new();
        while let Some(row) = found.next()? {
            let (Some(at), Some(end)) = (
                parse_utc(&row.get::<_, String>(0)?),
                parse_utc(&row.get::<_, String>(1)?),
            ) else {
                continue;
            };
            all.push(Activity {
                kind: "meetings",
                at,
                seconds: (end - at).as_seconds_f64().max(0.0),
                words: u64::try_from(count_words(&row.get::<_, String>(2)?)).unwrap_or(0),
                shots: 0,
            });
        }
        Ok(all)
    })
}

fn period(
    rows: &[Row],
    by_day: &ByDay,
    key: &str,
    span: Option<u64>,
    today: NaiveDate,
) -> PeriodStats {
    let start = span.map(|days| today - Days::new(days - 1));
    let every: Vec<&Row> = rows
        .iter()
        .filter(|r| start.is_none_or(|start| (start..=today).contains(&r.day)))
        .collect();
    let said: Vec<&Row> = every.iter().copied().filter(|r| r.spoken()).collect();
    let bars = match span {
        Some(days) => days_back(today, days, by_day),
        None => month_bars(by_day, today),
    };
    let mut grid = vec![vec![0; 24]; 7];
    let (mut paced_words, mut paced_ms) = (0, 0);
    for row in &said {
        grid[row.day.weekday().num_days_from_monday() as usize][row.hour] += row.words;
        // Shorter recordings say little about pace.
        if row.words > 0 && row.ms >= MIN_PACE_DURATION_MS {
            paced_words += row.words;
            paced_ms += row.ms;
        }
    }
    let words: u64 = said.iter().map(|r| r.words).sum();
    let average_wpm = if paced_ms > 0 {
        paced_words as f64 / (paced_ms as f64 / 60_000.0)
    } else {
        0.0
    };
    PeriodStats {
        key: key.to_owned(),
        days: span,
        words,
        previous_words: start.zip(span).map(|(start, days)| {
            (1..=days)
                .filter_map(|back| by_day.get(&(start - Days::new(back))))
                .sum()
        }),
        dictations: said.iter().filter(|r| r.kind == "dictation").count() as u64,
        average_wpm,
        minutes_saved: if average_wpm > BASELINE_TYPING_WPM {
            words as f64 / BASELINE_TYPING_WPM - words as f64 / average_wpm
        } else {
            0.0
        },
        words_cleaned_up: said.iter().map(|r| r.edited).sum(),
        top_apps: {
            let mut apps = most(&said, |r| &r.app);
            apps.truncate(TOP_APPS);
            apps
        },
        languages: most(&said, |r| &r.language),
        features: features(&every, &bars, span.is_none()),
        bars,
        grid,
    }
}

/// Words by `key`, most first.
fn most(rows: &[&Row], key: impl Fn(&Row) -> &String) -> Vec<(String, u64)> {
    let mut words: BTreeMap<&String, u64> = BTreeMap::new();
    for row in rows {
        let name = key(row);
        if !name.is_empty() && row.words > 0 {
            *words.entry(name).or_default() += row.words;
        }
    }
    let mut all: Vec<(String, u64)> = words.into_iter().map(|(k, n)| (k.clone(), n)).collect();
    all.sort_by_key(|(name, words)| (std::cmp::Reverse(*words), name.to_lowercase()));
    all
}

fn features(rows: &[&Row], bars: &[(NaiveDate, u64)], monthly: bool) -> Vec<FeatureStats> {
    ["meetings", "files", "walkthroughs", "commands"]
        .into_iter()
        .map(|key| {
            let mut stats = FeatureStats {
                key: key.to_owned(),
                trend: vec![0; bars.len()],
                ..FeatureStats::default()
            };
            for row in rows.iter().filter(|r| r.feature() == Some(key)) {
                stats.count += 1;
                stats.seconds += row.ms as f64 / 1000.0;
                stats.words += row.final_words;
                stats.shots += row.shots;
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
    use crate::stats::{StatRecordInput, StatsRepository};

    #[test]
    fn a_week_adds_up_what_was_dictated_and_done() {
        let db = Database::in_memory().unwrap();
        let stats = StatsRepository::new(db.clone());
        let at = |day, hour| Utc.with_ymd_and_hms(2026, 3, day, hour, 0, 0).single();
        let said = |words, ms, app: &str, when| StatRecordInput {
            recorded_at: when,
            word_count: words,
            final_word_count: words,
            duration_ms: ms,
            words_edited: 2,
            app_name: Some(app.to_owned()),
            language: Some("en".to_owned()),
            ..StatRecordInput::default()
        };
        for input in [
            said(120, 60_000, "Slack", at(10, 9)),
            said(60, 30_000, "Word", at(9, 14)),
            said(40, 500, "Slack", at(1, 9)),
            StatRecordInput {
                entry_kind: "upload".to_owned(),
                final_word_count: 500,
                duration_ms: 90_000,
                recorded_at: at(10, 11),
                ..StatRecordInput::default()
            },
        ] {
            stats.record(input).unwrap();
        }
        let walk = Activity {
            kind: "walkthroughs",
            at: at(8, 10).unwrap(),
            seconds: 30.0,
            words: 0,
            shots: 4,
        };
        let today = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        let all = summary_on(&db, &[walk], today, &Utc).unwrap();
        assert_eq!((all.words_all_time, all.day_streak), (220, 2));
        assert_eq!(all.next_milestone, 1000);
        let week = &all.periods[0];
        assert_eq!((week.words, week.previous_words), (180, Some(40)));
        assert_eq!((week.dictations, week.words_cleaned_up), (2, 4));
        // 180 words in a minute and a half.
        assert!((week.average_wpm - 120.0).abs() < 0.01);
        assert!((week.minutes_saved - 3.0).abs() < 0.01);
        assert_eq!(week.top_apps[0], ("Slack".to_owned(), 120));
        assert_eq!(week.bars.last(), Some(&(today, 120)));
        assert_eq!(week.grid[0][14], 60);
        let feature = |key: &str| week.features.iter().find(|f| f.key == key).unwrap();
        assert_eq!((feature("files").count, feature("files").words), (1, 500));
        assert_eq!(feature("walkthroughs").shots, 4);
        assert_eq!(feature("walkthroughs").trend[4], 1);
        assert_eq!(all.periods[2].bars.last().unwrap().1, 220);
    }
}
