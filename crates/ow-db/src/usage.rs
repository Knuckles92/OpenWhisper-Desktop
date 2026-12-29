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
    /// Feature identifier shared with the desktop Stats view.
    pub key: String,
    pub count: u64,
    pub seconds: f64,
    pub words: u64,
    pub shots: u64,
    /// `count` per bar of the period's chart, oldest first.
    pub trend: Vec<u64>,
    pub top: Vec<(String, u64)>,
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
    pub rewrites: u64,
    pub categories: Vec<(String, u64)>,
    pub cleanup_levels: Vec<(String, u64)>,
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

#[derive(Default)]
struct Row {
    day: NaiveDate,
    hour: usize,
    kind: String,
    words: u64,
    final_words: u64,
    edited: u64,
    ms: i64,
    app: String,
    category: String,
    cleanup: String,
    target: String,
    snippets: u64,
    snippet_words: u64,
    corrections: u64,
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
            "action" => "actions",
            _ => return None,
        })
    }
}

/// Everything counted up to today. `more` adds what other tables and files record.
pub fn summary(db: &Database, more: &[Activity]) -> DbResult<UsageSummary> {
    summary_on(db, more, Local::now().date_naive(), &Local)
}

/// Guides from before the shared History entry still count. New guides
/// already have a stats row, even after History retention deletes their text.
pub fn count_saved_guides(db: &Database, guides: &[(String, Activity)]) -> DbResult<()> {
    if guides.is_empty() {
        return Ok(());
    }
    db.with_tx(|tx| {
        let marker: Option<String> = tx.query_row(
            "SELECT MAX(recorded_at) FROM dictation_stats WHERE entry_kind='marker' AND target='features'",
            [], |row| row.get(0),
        )?;
        let since = marker.as_deref().and_then(parse_utc);
        let mut save = tx.prepare(
            "INSERT INTO dictation_stats(entry_id, recorded_at, recorded_date, entry_kind, shots, duration_ms)
             SELECT ?1, ?2, ?3, 'walkthrough', ?4, ?5
             WHERE NOT EXISTS (SELECT 1 FROM dictation_stats WHERE entry_id IN (?1, ?6))"
        )?;
        for (id, guide) in guides {
            if since.is_some_and(|reset| guide.at <= reset) {
                continue;
            }
            save.execute(rusqlite::params![
                format!("walkthrough-{id}"), crate::fts::format_utc(guide.at),
                guide.at.date_naive().to_string(), guide.shots, (guide.seconds * 1000.) as i64, id
            ])?;
        }
        Ok(())
    })
}

/// [`summary`] for a given day and time zone.
pub fn summary_on<Tz: TimeZone>(
    db: &Database,
    more: &[Activity],
    today: NaiveDate,
    zone: &Tz,
) -> DbResult<UsageSummary> {
    db.with_tx(|tx| {
        count_history(tx)?;
        count_meetings(tx, None)
    })?;
    let mut rows = rows(db, zone)?;
    rows.extend(more.iter().map(|a| {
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
            ..Default::default()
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
                    duration_ms, COALESCE(app_name, ''), COALESCE(language, ''), shots,
                    COALESCE(app_category, ''), COALESCE(cleanup_level, ''), COALESCE(target, ''),
                    snippets_used, snippet_words, corrections
             FROM dictation_stats WHERE entry_kind != 'marker'",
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
                category: row.get(9)?,
                cleanup: row.get(10)?,
                target: row.get(11)?,
                snippets: count(12)?,
                snippet_words: count(13)?,
                corrections: count(14)?,
            });
        }
        Ok(rows)
    })
}

/// Populate missing counters once for profiles from before Stats. The two
/// generations of Python counters have independent reset markers.
fn count_history(tx: &rusqlite::Transaction<'_>) -> DbResult<()> {
    let (dictations, features): (bool, bool) = tx.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM dictation_stats WHERE entry_kind='marker' AND target IS NULL),
                NOT EXISTS(SELECT 1 FROM dictation_stats WHERE entry_kind='marker' AND target IN ('features','history_files'))",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if !dictations && !features {
        return Ok(());
    }
    let mut params = Vec::new();
    let local = crate::OriginFilter::LocalOnly
        .predicate(tx, "transcription_history", "h", &mut params)?
        .unwrap_or_else(|| "0".to_owned());
    let mut query = tx.prepare(&format!(
        "SELECT id,created_at,source,raw_text,cleaned_text,duration_ms,app_name,language,metadata_json
         FROM transcription_history h WHERE {local}
         AND source IN ('dictation','file','upload','walkthrough')
         AND NOT EXISTS (SELECT 1 FROM dictation_stats WHERE entry_id=h.id)"
    ))?;
    let mut pending = query.query(rusqlite::params_from_iter(params))?;
    let mut insert = tx.prepare(
        "INSERT INTO dictation_stats (entry_id,recorded_at,recorded_date,entry_kind,word_count,
         final_word_count,words_edited,duration_ms,app_name,language,app_category,cleanup_level)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
    )?;
    while let Some(row) = pending.next()? {
        let kind: String = row.get(2)?;
        let spoken = kind == "dictation";
        if (spoken && !dictations) || (!spoken && !features) {
            continue;
        }
        let Some(at) = parse_utc(&row.get::<_, String>(1)?) else {
            continue;
        };
        let metadata = row
            .get::<_, Option<String>>(8)?
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .unwrap_or_default();
        let source = metadata["source_name"].as_str().unwrap_or_default();
        if metadata["retranscription"] == true
            || (source.starts_with("recording_") && source.ends_with(".wav"))
        {
            continue;
        }
        let raw: String = row.get(3)?;
        let clean: Option<String> = row.get(4)?;
        let text = clean.as_deref().filter(|v| !v.is_empty()).unwrap_or(&raw);
        insert.execute(rusqlite::params![
            row.get::<_, String>(0)?,
            crate::fts::format_utc(at),
            at.date_naive().to_string(),
            kind,
            if spoken { count_words(&raw) } else { 0 },
            count_words(text),
            if spoken {
                ow_core::words::words_edited(&raw, text)
            } else {
                0
            },
            row.get::<_, Option<i64>>(5)?.unwrap_or_default().max(0),
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<String>>(7)?,
            metadata["app_category"].as_str(),
            metadata["cleanup_level"].as_str()
        ])?;
    }
    let now = Utc::now();
    // Meeting counts use a completion cutoff. An initial history scan
    // must not set that cutoff and accidentally hide older meetings.
    for (needed, target) in [(dictations, None), (features, Some("history_files"))] {
        if needed {
            tx.execute(
                "INSERT INTO dictation_stats(recorded_at,recorded_date,entry_kind,target)
                 VALUES (?1,?2,'marker',?3)",
                rusqlite::params![
                    crate::fts::format_utc(now),
                    now.date_naive().to_string(),
                    target
                ],
            )?;
        }
    }
    Ok(())
}

/// Snapshot each finished, local meeting once, on first display or before
/// deletion. The transaction also serializes with Reset and with imported
/// profiles that do not have a unique constraint on entry_id.
pub(crate) fn count_meetings(tx: &rusqlite::Transaction<'_>, id: Option<&str>) -> DbResult<()> {
    let marker: Option<String> = tx.query_row(
        "SELECT (SELECT recorded_at FROM dictation_stats
                 WHERE entry_kind = 'marker' AND target = 'features' ORDER BY id DESC LIMIT 1)",
        [],
        |row| row.get(0),
    )?;
    let since = marker.as_deref().and_then(parse_utc);
    let mut sql = String::from(
        "SELECT m.id, m.started_at, m.ended_at, m.paused_total_ms
         FROM meetings m
         WHERE m.ended_at IS NOT NULL AND m.status NOT IN ('active', 'paused', 'ending')
           AND m.id NOT IN (SELECT entry_id FROM dictation_stats WHERE entry_id IS NOT NULL)",
    );
    let mut params = Vec::new();
    if let Some(local) =
        crate::OriginFilter::LocalOnly.predicate(tx, "meetings", "m", &mut params)?
    {
        sql.push_str(" AND ");
        sql.push_str(&local);
    }
    if let Some(id) = id {
        sql.push_str(" AND m.id = ?");
        params.push(rusqlite::types::Value::Text(id.to_owned()));
    }

    let mut query = tx.prepare(&sql)?;
    let mut pending = query.query(rusqlite::params_from_iter(params))?;
    let mut transcript = tx.prepare("SELECT text FROM meeting_segments WHERE meeting_id = ?1")?;
    let mut insert = tx.prepare(
        "INSERT INTO dictation_stats (entry_id, recorded_at, recorded_date, entry_kind,
                                      word_count, final_word_count, duration_ms)
         VALUES (?1, ?2, ?3, 'meeting', 0, ?4, ?5)",
    )?;
    while let Some(row) = pending.next()? {
        let (Some(start), Some(end)) = (
            parse_utc(&row.get::<_, String>(1)?),
            parse_utc(&row.get::<_, String>(2)?),
        ) else {
            continue;
        };
        if since.is_some_and(|reset| end <= reset) {
            continue;
        }
        let meeting_id: String = row.get(0)?;
        let paused = row.get::<_, i64>(3)?.max(0);
        let duration = (end - start)
            .num_milliseconds()
            .saturating_sub(paused)
            .max(0);
        let mut segments = transcript.query([&meeting_id])?;
        let mut words = 0;
        while let Some(segment) = segments.next()? {
            words += count_words(&segment.get::<_, String>(0)?);
        }
        insert.execute(rusqlite::params![
            meeting_id,
            crate::fts::format_utc(start),
            start.date_naive().to_string(),
            words,
            duration,
        ])?;
    }
    Ok(())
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
    let average_wpm =
        crate::stats::compute_wpm(i64::try_from(paced_words).unwrap_or(i64::MAX), paced_ms);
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
        rewrites: said.iter().filter(|r| r.kind != "dictation").count() as u64,
        categories: shares(&said, |r| &r.category),
        cleanup_levels: shares(&said, |r| &r.cleanup),
        languages: shares(&said, |r| &r.language),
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

/// Include unclassified words only when at least one row names a category.
fn shares(rows: &[&Row], key: impl Fn(&Row) -> &String) -> Vec<(String, u64)> {
    let mut counts = BTreeMap::new();
    for row in rows.iter().filter(|row| row.words > 0) {
        *counts.entry(key(row).clone()).or_insert(0u64) += row.words;
    }
    if counts.keys().all(String::is_empty) {
        return Vec::new();
    }
    let mut result = counts.into_iter().collect::<Vec<_>>();
    result.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    result
}

fn features(rows: &[&Row], bars: &[(NaiveDate, u64)], monthly: bool) -> Vec<FeatureStats> {
    [
        "meetings",
        "files",
        "walkthroughs",
        "actions",
        "commands",
        "snippets",
        "dictionary",
    ]
    .into_iter()
    .map(|key| {
        let mut stats = FeatureStats {
            key: key.to_owned(),
            trend: vec![0; bars.len()],
            ..FeatureStats::default()
        };
        let mut targets = BTreeMap::new();
        for row in rows {
            let count = match key {
                "snippets" => row.snippets,
                "dictionary" => row.corrections,
                _ if row.feature() == Some(key) => 1,
                _ => continue,
            };
            if count == 0 {
                continue;
            }
            stats.count = stats.count.saturating_add(count);
            match key {
                "actions" if !row.target.is_empty() => {
                    *targets.entry(row.target.clone()).or_insert(0) += 1
                }
                "commands" => stats.words += row.edited,
                "snippets" => stats.words += row.snippet_words,
                "walkthroughs" => {
                    stats.seconds += row.ms as f64 / 1000.0;
                    stats.shots += row.shots;
                }
                "meetings" | "files" => {
                    stats.seconds += row.ms as f64 / 1000.0;
                    stats.words += row.final_words;
                }
                _ => {}
            }
            let slot = if monthly { month_of(row.day) } else { row.day };
            if let Some(at) = bars.iter().position(|(start, _)| *start == slot) {
                stats.trend[at] = stats.trend[at].saturating_add(count);
            }
        }
        stats.top = targets.into_iter().collect();
        stats
            .top
            .sort_by_key(|(name, count)| (std::cmp::Reverse(*count), name.to_lowercase()));
        stats.top.truncate(3);
        stats
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{StatRecordInput, StatsRepository};

    #[test]
    fn older_profiles_count_local_history_once_and_skip_retranscriptions() {
        let db = Database::in_memory().unwrap();
        let entries = crate::HistoryRepository::new(db.clone());
        for (source, meta) in [
            ("dictation", "{}"),
            ("file", r#"{"source_name":"talk.mp3"}"#),
            ("file", r#"{"source_name":"recording_20261005.wav"}"#),
            ("dictation", r#"{"retranscription":true}"#),
            ("dictation", r#"{"origin_device_id":"paired"}"#),
            ("failed_recording", "{}"),
            ("walkthrough", "{}"),
        ] {
            entries
                .insert(crate::NewHistoryEntry {
                    source: Some(source.into()),
                    metadata_json: Some(meta.into()),
                    raw_text: "three spoken words".into(),
                    ..Default::default()
                })
                .unwrap();
        }
        for _ in 0..2 {
            let found = summary(&db, &[]).unwrap();
            assert_eq!((found.entries, found.words_all_time), (3, 3));
            assert_eq!(found.periods[0].features[1].count, 1);
            assert_eq!(found.periods[0].features[2].count, 1);
        }
        assert_eq!(StatsRepository::new(db.clone()).reset().unwrap(), 3);
        assert_eq!(summary(&db, &[]).unwrap().entries, 0);
    }

    #[test]
    fn features_survive_deletion_without_duplicate_guides_or_resurrection_after_reset() {
        let db = Database::in_memory().unwrap();
        let repo = StatsRepository::new(db.clone());
        let at = Utc.with_ymd_and_hms(2020, 3, 9, 12, 0, 0).unwrap();
        let guides = vec![(
            "guide".to_owned(),
            Activity {
                kind: "walkthroughs",
                at,
                seconds: 5.,
                words: 0,
                shots: 2,
            },
        )];
        for _ in 0..2 {
            count_saved_guides(&db, &guides).unwrap();
        }
        for (kind, words) in [("dictation", 40), ("action", 0), ("transform", 0)] {
            repo.record(StatRecordInput {
                entry_kind: kind.into(),
                recorded_at: Some(at),
                word_count: words,
                final_word_count: 100,
                words_edited: 3,
                snippets_used: 2,
                snippet_words: 7,
                corrections: 1,
                app_category: Some("work".into()),
                cleanup_level: Some("light".into()),
                target: Some("Journal".into()),
                ..Default::default()
            })
            .unwrap();
        }
        let summary = summary_on(&db, &[], at.date_naive(), &Utc).unwrap();
        let week = &summary.periods[0];
        let feature = |key: &str| week.features.iter().find(|f| f.key == key).unwrap();
        assert_eq!((week.words, week.rewrites), (40, 2));
        assert_eq!(week.categories, [("work".to_owned(), 40)]);
        assert_eq!(week.cleanup_levels, [("light".to_owned(), 40)]);
        assert_eq!(feature("walkthroughs").count, 1);
        assert_eq!(feature("actions").top, [("Journal".to_owned(), 1)]);
        assert_eq!(feature("commands").words, 3);
        assert_eq!(feature("snippets").trend[6], 6);
        assert_eq!(feature("snippets").words, 21);
        assert_eq!(feature("dictionary").count, 3);
        assert_eq!(repo.reset().unwrap(), 4);
        count_saved_guides(&db, &guides).unwrap();
        assert_eq!(
            summary_on(&db, &[], at.date_naive(), &Utc).unwrap().entries,
            0
        );
    }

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
