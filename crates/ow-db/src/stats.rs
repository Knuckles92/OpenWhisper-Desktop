//! Dictation usage statistics repository and aggregations.
//!
//! Per `ARCHITECTURE.md`, adding a history entry does **not** implicitly record
//! statistics. Callers invoke [`StatsRepository::record`] explicitly, and stats
//! rows carry no foreign key to `transcription_history` so usage totals survive
//! deleting or clearing history.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::connection::Database;
use crate::error::DbResult;
use crate::fts::{count_chars, count_words, format_utc, parse_utc};
use crate::history::HistoryEntry;

/// Baseline typing speed (words per minute) used to compute estimated time saved.
pub const BASELINE_TYPING_WPM: f64 = 40.0;

/// Minimum recording duration (ms) included in WPM calculations (matches OpenWhisper's 1.0s).
pub const MIN_PACE_DURATION_MS: i64 = 1_000;

/// Entry kinds whose words count toward dictated totals and active-day streaks.
pub const COUNTED_KINDS: &[&str] = &["dictation", "command", "transform", "action"];

/// Word-count milestones (past 1M, every additional million).
pub const WORD_MILESTONES: &[i64] = &[
    1_000, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000,
];

/// Compute the smallest milestone strictly greater than `words`.
#[must_use]
pub fn next_milestone(words: i64) -> i64 {
    for &m in WORD_MILESTONES {
        if m > words {
            return m;
        }
    }
    let millions = words.div_euclid(1_000_000);
    (millions + 1) * 1_000_000
}

/// Input payload for explicitly recording a dictation statistics row.
#[derive(Debug, Clone)]
pub struct StatRecordInput {
    /// Optional history entry ID. Recording twice with the same `entry_id` is a no-op.
    pub entry_id: Option<String>,
    pub recorded_at: Option<DateTime<Utc>>,
    /// Entry kind (e.g. `"dictation"`, `"command"`, `"transform"`, `"action"`, `"file"`, `"walkthrough"`, `"meeting"`).
    pub entry_kind: String,
    pub word_count: i64,
    pub final_word_count: i64,
    pub char_count: i64,
    pub words_edited: i64,
    pub duration_ms: i64,
    pub app_name: Option<String>,
    pub app_category: Option<String>,
    pub cleanup_level: Option<String>,
    pub language: Option<String>,
    pub target: Option<String>,
    pub snippets_used: i64,
    pub snippet_words: i64,
    pub corrections: i64,
    pub shots: i64,
}

impl Default for StatRecordInput {
    fn default() -> Self {
        Self {
            entry_id: None,
            recorded_at: None,
            entry_kind: "dictation".to_owned(),
            word_count: 0,
            final_word_count: 0,
            char_count: 0,
            words_edited: 0,
            duration_ms: 0,
            app_name: None,
            app_category: None,
            cleanup_level: None,
            language: None,
            target: None,
            snippets_used: 0,
            snippet_words: 0,
            corrections: 0,
            shots: 0,
        }
    }
}

impl StatRecordInput {
    /// Build a [`StatRecordInput`] from a [`HistoryEntry`].
    ///
    /// Callers pass the result to [`StatsRepository::record`] explicitly.
    #[must_use]
    pub fn from_history_entry(entry: &HistoryEntry) -> Self {
        let spoken_words = count_words(&entry.raw_text);
        let effective = entry.effective_text();
        let final_words = count_words(effective);
        let chars = count_chars(effective);
        Self {
            entry_id: Some(entry.id.clone()),
            recorded_at: Some(entry.created_at),
            entry_kind: entry.source.clone(),
            word_count: spoken_words,
            final_word_count: final_words,
            char_count: chars,
            words_edited: ow_core::words::words_edited(&entry.raw_text, effective),
            duration_ms: entry.duration_ms.unwrap_or(0).max(0),
            app_name: entry.app_name.clone(),
            language: entry.language.clone(),
            ..Default::default()
        }
    }
}

/// A persisted row in `dictation_stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatRecord {
    pub id: i64,
    pub entry_id: Option<String>,
    pub recorded_at: DateTime<Utc>,
    pub recorded_date: NaiveDate,
    pub entry_kind: String,
    pub word_count: i64,
    pub final_word_count: i64,
    pub char_count: i64,
    pub words_edited: i64,
    pub duration_ms: i64,
    pub app_name: Option<String>,
    pub app_category: Option<String>,
    pub cleanup_level: Option<String>,
    pub language: Option<String>,
    pub target: Option<String>,
    pub snippets_used: i64,
    pub snippet_words: i64,
    pub corrections: i64,
    pub shots: i64,
}

/// Filtering options for statistics queries.
#[derive(Debug, Clone, Default)]
pub struct StatsFilter {
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub entry_kind: Option<String>,
    pub app_name: Option<String>,
}

/// Aggregated dictation metrics for a single calendar day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyStats {
    pub date: NaiveDate,
    pub entries: i64,
    pub words: i64,
    pub chars: i64,
    pub duration_ms: i64,
    pub average_wpm: f64,
}

/// Aggregated dictation metrics for a single target application.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStats {
    pub app_name: String,
    pub entries: i64,
    pub words: i64,
    pub chars: i64,
    pub duration_ms: i64,
    pub share_percent: f64,
}

/// Real per-application dictation breakdown queried directly from SQLite `dictation_stats`.
///
/// Mirrors the UI `AppUsageBreakdown` contract (`appName`, `dictations`, `words`, `percentage`)
/// while also exposing `chars` and `durationMs` for richer analytics consumers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppBreakdown {
    pub app_name: String,
    pub dictations: i64,
    pub words: i64,
    pub chars: i64,
    pub duration_ms: i64,
    pub percentage: f64,
}

/// Active-day dictation streak metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreakInfo {
    /// Consecutive active days ending today (or yesterday if nothing dictated yet today).
    pub current_days: i64,
    /// Longest consecutive active-day run across all recorded history.
    pub longest_days: i64,
    /// Whether any counted dictation was recorded on `today`.
    pub dictated_today: bool,
}

/// Comprehensive dictation usage summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsSummary {
    pub total_entries: i64,
    pub total_words: i64,
    pub total_final_words: i64,
    pub total_chars: i64,
    pub total_words_edited: i64,
    pub total_duration_ms: i64,
    /// Average speaking pace in words per minute (rounded to 0.1) across recordings >= 1s.
    pub average_wpm: f64,
    /// Estimated minutes saved vs. typing at [`BASELINE_TYPING_WPM`] (40 WPM).
    pub estimated_minutes_saved: f64,
    pub streak: StreakInfo,
    pub next_milestone: i64,
    pub per_day: Vec<DailyStats>,
    pub per_app: Vec<AppStats>,
}

/// Repository for `dictation_stats`.
#[derive(Debug, Clone)]
pub struct StatsRepository {
    db: Database,
}

impl StatsRepository {
    /// Construct a statistics repository backed by `db`.
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Record a usage statistics row explicitly.
    ///
    /// If `input.entry_id` is `Some(id)` and a row for that `entry_id` already
    /// exists, returns `Ok(None)` without duplicating the count.
    pub fn record(&self, input: StatRecordInput) -> DbResult<Option<StatRecord>> {
        let recorded_at = input.recorded_at.unwrap_or_else(Utc::now);
        let recorded_date = recorded_at.date_naive();
        let recorded_at_str = format_utc(recorded_at);
        let recorded_date_str = recorded_date.format("%Y-%m-%d").to_string();

        let entry_kind = if input.entry_kind.trim().is_empty() {
            "dictation".to_owned()
        } else {
            input.entry_kind.trim().to_owned()
        };

        let word_count = input.word_count.max(0);
        let final_word_count = input.final_word_count.max(0);
        let char_count = input.char_count.max(0);
        let words_edited = input.words_edited.max(0);
        let duration_ms = input.duration_ms.max(0);
        let snippets_used = input.snippets_used.max(0);
        let snippet_words = input.snippet_words.max(0);
        let corrections = input.corrections.max(0);
        let shots = input.shots.max(0);
        let entry_id = input
            .entry_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let app_name = input
            .app_name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        self.db.with_tx(|tx| {
            if let Some(eid) = entry_id.as_deref() {
                let exists: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM dictation_stats WHERE entry_id = ?1 LIMIT 1",
                        params![eid],
                        |row| row.get(0),
                    )
                    .optional()?;
                if exists.is_some() {
                    return Ok(None);
                }
            }

            tx.execute(
                r#"
                INSERT INTO dictation_stats (
                    entry_id, recorded_at, recorded_date, entry_kind,
                    word_count, final_word_count, char_count, words_edited, duration_ms,
                    app_name, app_category, cleanup_level, language, target,
                    snippets_used, snippet_words, corrections, shots
                ) VALUES (
                    ?1, ?2, ?3, ?4,
                    ?5, ?6, ?7, ?8, ?9,
                    ?10, ?11, ?12, ?13, ?14,
                    ?15, ?16, ?17, ?18
                )
                "#,
                params![
                    entry_id,
                    recorded_at_str,
                    recorded_date_str,
                    entry_kind,
                    word_count,
                    final_word_count,
                    char_count,
                    words_edited,
                    duration_ms,
                    app_name,
                    input.app_category,
                    input.cleanup_level,
                    input.language,
                    input.target,
                    snippets_used,
                    snippet_words,
                    corrections,
                    shots,
                ],
            )?;

            let id = tx.last_insert_rowid();
            Ok(Some(StatRecord {
                id,
                entry_id,
                recorded_at,
                recorded_date,
                entry_kind,
                word_count,
                final_word_count,
                char_count,
                words_edited,
                duration_ms,
                app_name,
                app_category: input.app_category,
                cleanup_level: input.cleanup_level,
                language: input.language,
                target: input.target,
                snippets_used,
                snippet_words,
                corrections,
                shots,
            }))
        })
    }

    /// List raw stat records matching `filter` in chronological order.
    pub fn list(&self, filter: &StatsFilter) -> DbResult<Vec<StatRecord>> {
        self.db.with_read(|conn| {
            let (where_clause, params) = build_stats_filter(filter);
            let sql = format!(
                "SELECT id, entry_id, recorded_at, recorded_date, entry_kind, \
                        word_count, final_word_count, char_count, words_edited, duration_ms, \
                        app_name, app_category, cleanup_level, language, target, \
                        snippets_used, snippet_words, corrections, shots \
                 FROM dictation_stats {where_clause} \
                 ORDER BY recorded_at ASC, id ASC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), row_to_stat_record)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Aggregate stats per calendar day (oldest day first).
    pub fn per_day(&self, filter: &StatsFilter) -> DbResult<Vec<DailyStats>> {
        let records = self.list(filter)?;
        Ok(aggregate_per_day(&records))
    }

    /// Aggregate stats per application (highest word count first, capped at `limit`).
    pub fn per_app(&self, filter: &StatsFilter, limit: usize) -> DbResult<Vec<AppStats>> {
        let records = self.list(filter)?;
        Ok(aggregate_per_app(&records, limit))
    }

    /// Query real per-application dictation counts, words, characters, duration, and word share
    /// directly from SQLite `dictation_stats` via `GROUP BY`.
    ///
    /// Rows with `NULL` or blank `app_name` are excluded, and no synthetic or placeholder baseline
    /// records are ever injected. Pass `limit = 0` to return all applications.
    pub fn app_breakdown(&self, filter: &StatsFilter, limit: usize) -> DbResult<Vec<AppBreakdown>> {
        self.db.with_read(|conn| {
            let (mut where_clause, params) = build_stats_filter(filter);
            where_clause.push_str(" AND app_name IS NOT NULL AND TRIM(app_name) != ''");

            let sql = format!(
                "SELECT TRIM(app_name) AS app, \
                        COUNT(*) AS dictations, \
                        COALESCE(SUM(word_count), 0) AS words, \
                        COALESCE(SUM(char_count), 0) AS chars, \
                        COALESCE(SUM(duration_ms), 0) AS duration_ms \
                 FROM dictation_stats {where_clause} \
                 GROUP BY TRIM(app_name) \
                 ORDER BY words DESC, dictations DESC, LOWER(TRIM(app_name)) ASC"
            );

            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })?;

            let mut raw = Vec::new();
            let mut total_words = 0i64;
            for row in rows {
                let item = row?;
                total_words += item.2.max(0);
                raw.push(item);
            }

            let mut out: Vec<AppBreakdown> = raw
                .into_iter()
                .map(|(app_name, dictations, words, chars, duration_ms)| {
                    let percentage = if total_words > 0 {
                        (((words as f64) / (total_words as f64)) * 1000.0).round() / 10.0
                    } else {
                        0.0
                    };
                    AppBreakdown {
                        app_name,
                        dictations,
                        words,
                        chars,
                        duration_ms,
                        percentage,
                    }
                })
                .collect();

            if limit > 0 && out.len() > limit {
                out.truncate(limit);
            }
            Ok(out)
        })
    }

    /// Compute active-day streaks relative to `today` across all counted dictation rows.
    pub fn streaks(&self, today: NaiveDate) -> DbResult<StreakInfo> {
        let records = self.list(&StatsFilter::default())?;
        Ok(compute_streaks(&records, today))
    }

    /// Build a full [`StatsSummary`] for `filter` with streaks calculated relative to `today`.
    pub fn summary(
        &self,
        filter: &StatsFilter,
        today: NaiveDate,
        top_apps_limit: usize,
    ) -> DbResult<StatsSummary> {
        let filtered = self.list(filter)?;
        // Streaks are computed across all counted records so a narrow filter doesn't clip a streak.
        let all_records = if filter.from.is_none()
            && filter.to.is_none()
            && filter.entry_kind.is_none()
            && filter.app_name.is_none()
        {
            None
        } else {
            Some(self.list(&StatsFilter::default())?)
        };
        let streak = compute_streaks(all_records.as_deref().unwrap_or(&filtered), today);

        let mut total_entries = 0i64;
        let mut total_words = 0i64;
        let mut total_final_words = 0i64;
        let mut total_chars = 0i64;
        let mut total_words_edited = 0i64;
        let mut total_duration_ms = 0i64;
        let mut pace_words = 0i64;
        let mut pace_duration_ms = 0i64;

        for rec in &filtered {
            total_entries += 1;
            total_words += rec.word_count;
            total_final_words += rec.final_word_count;
            total_chars += rec.char_count;
            total_words_edited += rec.words_edited;
            total_duration_ms += rec.duration_ms;

            if rec.duration_ms >= MIN_PACE_DURATION_MS && rec.word_count > 0 {
                pace_words += rec.word_count;
                pace_duration_ms += rec.duration_ms;
            }
        }

        let average_wpm = compute_wpm(pace_words, pace_duration_ms);
        let estimated_minutes_saved = compute_minutes_saved(total_words, average_wpm);
        let per_day = aggregate_per_day(&filtered);
        let per_app = aggregate_per_app(&filtered, top_apps_limit);

        Ok(StatsSummary {
            total_entries,
            total_words,
            total_final_words,
            total_chars,
            total_words_edited,
            total_duration_ms,
            average_wpm,
            estimated_minutes_saved,
            streak,
            next_milestone: next_milestone(total_words),
            per_day,
            per_app,
        })
    }

    /// Reset usage without allowing older history to be counted again.
    pub fn reset(&self) -> DbResult<usize> {
        self.db.with_tx(|tx| {
            tx.execute("DELETE FROM dictation_stats WHERE entry_kind='marker'", [])?;
            let deleted = tx.execute("DELETE FROM dictation_stats", [])?;
            let now = Utc::now();
            tx.execute(
                "INSERT INTO dictation_stats(recorded_at,recorded_date,entry_kind,target)
                 VALUES (?1,?2,'marker',NULL),(?1,?2,'marker','features')",
                rusqlite::params![format_utc(now), now.date_naive().to_string()],
            )?;
            Ok(deleted)
        })
    }
}

/// Compute words-per-minute rounded to 0.1.
#[must_use]
pub fn compute_wpm(words: i64, duration_ms: i64) -> f64 {
    if words <= 0 || duration_ms <= 0 {
        return 0.0;
    }
    let minutes = (duration_ms as f64) / 60_000.0;
    let raw = (words as f64) / minutes;
    (raw * 10.0).round() / 10.0
}

/// Compute estimated minutes saved compared to typing at [`BASELINE_TYPING_WPM`].
#[must_use]
pub fn compute_minutes_saved(words: i64, average_wpm: f64) -> f64 {
    if words <= 0 || average_wpm <= BASELINE_TYPING_WPM {
        return 0.0;
    }
    let spoken = words as f64;
    let saved = (spoken / BASELINE_TYPING_WPM) - (spoken / average_wpm);
    if saved > 0.0 {
        (saved * 10.0).round() / 10.0
    } else {
        0.0
    }
}

fn aggregate_per_day(records: &[StatRecord]) -> Vec<DailyStats> {
    struct Acc {
        entries: i64,
        words: i64,
        chars: i64,
        duration_ms: i64,
        pace_words: i64,
        pace_ms: i64,
    }
    let mut by_day: BTreeMap<NaiveDate, Acc> = BTreeMap::new();
    for rec in records {
        let acc = by_day.entry(rec.recorded_date).or_insert(Acc {
            entries: 0,
            words: 0,
            chars: 0,
            duration_ms: 0,
            pace_words: 0,
            pace_ms: 0,
        });
        acc.entries += 1;
        acc.words += rec.word_count;
        acc.chars += rec.char_count;
        acc.duration_ms += rec.duration_ms;
        if rec.duration_ms >= MIN_PACE_DURATION_MS && rec.word_count > 0 {
            acc.pace_words += rec.word_count;
            acc.pace_ms += rec.duration_ms;
        }
    }
    by_day
        .into_iter()
        .map(|(date, acc)| DailyStats {
            date,
            entries: acc.entries,
            words: acc.words,
            chars: acc.chars,
            duration_ms: acc.duration_ms,
            average_wpm: compute_wpm(acc.pace_words, acc.pace_ms),
        })
        .collect()
}

fn aggregate_per_app(records: &[StatRecord], limit: usize) -> Vec<AppStats> {
    struct Acc {
        entries: i64,
        words: i64,
        chars: i64,
        duration_ms: i64,
    }
    let mut by_app: BTreeMap<String, Acc> = BTreeMap::new();
    let mut total_words_named = 0i64;
    for rec in records {
        let Some(app) = rec.app_name.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let acc = by_app.entry(app.to_owned()).or_insert(Acc {
            entries: 0,
            words: 0,
            chars: 0,
            duration_ms: 0,
        });
        acc.entries += 1;
        acc.words += rec.word_count;
        acc.chars += rec.char_count;
        acc.duration_ms += rec.duration_ms;
        total_words_named += rec.word_count;
    }

    let mut list: Vec<AppStats> = by_app
        .into_iter()
        .map(|(app_name, acc)| {
            let share = if total_words_named > 0 {
                (((acc.words as f64) / (total_words_named as f64)) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            AppStats {
                app_name,
                entries: acc.entries,
                words: acc.words,
                chars: acc.chars,
                duration_ms: acc.duration_ms,
                share_percent: share,
            }
        })
        .collect();

    list.sort_by(|a, b| {
        b.words
            .cmp(&a.words)
            .then_with(|| b.entries.cmp(&a.entries))
            .then_with(|| a.app_name.to_lowercase().cmp(&b.app_name.to_lowercase()))
    });

    if limit > 0 && list.len() > limit {
        list.truncate(limit);
    }
    list
}

fn compute_streaks(records: &[StatRecord], today: NaiveDate) -> StreakInfo {
    let active_days: BTreeSet<NaiveDate> = records
        .iter()
        .filter(|r| COUNTED_KINDS.contains(&r.entry_kind.as_str()))
        .map(|r| r.recorded_date)
        .collect();

    let dictated_today = active_days.contains(&today);

    // Current streak stays alive through today before anything is recorded by counting back from yesterday.
    let mut cursor = if dictated_today {
        today
    } else {
        today - Duration::days(1)
    };
    let mut current_days = 0i64;
    while active_days.contains(&cursor) {
        current_days += 1;
        cursor -= Duration::days(1);
    }

    let mut longest_days = 0i64;
    let mut run = 0i64;
    let mut prev: Option<NaiveDate> = None;
    for day in active_days {
        if let Some(p) = prev
            && day == p + Duration::days(1)
        {
            run += 1;
        } else {
            run = 1;
        }
        if run > longest_days {
            longest_days = run;
        }
        prev = Some(day);
    }

    StreakInfo {
        current_days,
        longest_days,
        dictated_today,
    }
}

fn build_stats_filter(filter: &StatsFilter) -> (String, Vec<SqlValue>) {
    // Hide only our one-time import/reset bookkeeping. Older profiles
    // can have other marker records that raw repository clients can read.
    let mut conds = vec![
        "(entry_kind != 'marker' OR (target IS NOT NULL AND target NOT IN ('features','history_files')))".to_owned()
    ];
    let mut params = Vec::new();

    if let Some(from) = filter.from {
        conds.push("recorded_at >= ?".to_owned());
        params.push(SqlValue::Text(format_utc(from)));
    }
    if let Some(to) = filter.to {
        conds.push("recorded_at <= ?".to_owned());
        params.push(SqlValue::Text(format_utc(to)));
    }
    if let Some(kind) = filter.entry_kind.as_deref()
        && !kind.trim().is_empty()
    {
        conds.push("entry_kind = ?".to_owned());
        params.push(SqlValue::Text(kind.trim().to_owned()));
    }
    if let Some(app) = filter.app_name.as_deref()
        && !app.trim().is_empty()
    {
        conds.push("LOWER(app_name) = LOWER(?)".to_owned());
        params.push(SqlValue::Text(app.trim().to_owned()));
    }

    (format!("WHERE {}", conds.join(" AND ")), params)
}

fn row_to_stat_record(row: &Row<'_>) -> rusqlite::Result<StatRecord> {
    let recorded_at_raw: String = row.get(2)?;
    let recorded_date_raw: String = row.get(3)?;
    let recorded_at = parse_utc(&recorded_at_raw).unwrap_or_else(Utc::now);
    let recorded_date = NaiveDate::parse_from_str(&recorded_date_raw, "%Y-%m-%d")
        .unwrap_or_else(|_| recorded_at.date_naive());

    Ok(StatRecord {
        id: row.get(0)?,
        entry_id: row.get(1)?,
        recorded_at,
        recorded_date,
        entry_kind: row.get(4)?,
        word_count: row.get(5)?,
        final_word_count: row.get(6)?,
        char_count: row.get(7)?,
        words_edited: row.get(8)?,
        duration_ms: row.get(9)?,
        app_name: row.get(10)?,
        app_category: row.get(11)?,
        cleanup_level: row.get(12)?,
        language: row.get(13)?,
        target: row.get(14)?,
        snippets_used: row.get(15)?,
        snippet_words: row.get(16)?,
        corrections: row.get(17)?,
        shots: row.get(18)?,
    })
}
