//! Non-destructive schema compatibility upgrades for existing Python OpenWhisper
//! (`schema_version` v6–v23) and legacy FioriVoce SQLite databases.
//!
//! Python OpenWhisper stores its schema version in `schema_version` while `ow-db`
//! tracks applied migrations in `schema_migrations`. Four tables share names across
//! both schemas with different column names, `NOT NULL` constraints, or foreign-key
//! targets:
//!
//! - `transcription_history`: Python uses `text`/`timestamp`/`audio_file`/`audio_duration`
//!   and marks `text`, `timestamp`, `model` as `NOT NULL` without defaults; `ow-db` uses
//!   `created_at`/`updated_at`/`raw_text`/`cleaned_text`/`source`/`duration_ms`/`word_count`/
//!   `audio_path`/`tags_json`/`tags_text`/`starred`/`archived`/`metadata_json` and nullable `model`.
//! - `dictation_stats`: Python uses `timestamp`/`spoken_words`/`final_words`/`audio_seconds`/
//!   `snippets` with `NOT NULL` without defaults; `ow-db` uses `recorded_at`/`recorded_date`/
//!   `word_count`/`final_word_count`/`char_count`/`duration_ms`/`snippets_used`.
//! - `meeting_segments` (+ `meeting_segments_fts` + `meeting_segments_delivery_ai` trigger):
//!   Python uses `start_s`/`end_s`/`speaker_participant_id`/`speaker_source` with `NOT NULL`
//!   and `FOREIGN KEY(meeting_id) REFERENCES meeting_sessions(id)`, plus a 1-column `(text)`
//!   `meeting_segments_fts`; `ow-db` uses `seq`/`start_ms`/`end_ms`/`speaker_id`/`speaker_label`/
//!   `confidence` with `FOREIGN KEY(meeting_id) REFERENCES meetings(id)` and a 2-column
//!   `(text, speaker_label)` `meeting_segments_fts`.
//! - `meeting_questions`: Python uses `text`/`suggested_answer_text`/`thread_json` with
//!   `NOT NULL` and `FOREIGN KEY(meeting_id) REFERENCES meeting_sessions(id)`; `ow-db` uses
//!   `question`/`suggested_answer` with `FOREIGN KEY(meeting_id) REFERENCES meetings(id)`.
//!
//! In addition, Python stores meetings in `meeting_sessions`, speakers in
//! `meeting_participants`, and dashboard cards in `meeting_state_items`. During migration v4,
//! those rows are non-destructively backfilled into `meetings`, `meeting_speakers`, and
//! `meeting_cards` (leaving all Python tables untouched) and all FTS5 virtual tables are rebuilt.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use rusqlite::types::Value as SqlValue;
use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};
use serde_json::{Map as JsonMap, Value as JsonValue};
use tracing::info;

use crate::error::{DbError, DbResult};
use crate::fts::{count_words, format_utc, parse_utc};

/// Column metadata from `PRAGMA table_info(...)`.
#[derive(Debug, Clone)]
pub(crate) struct ColumnInfo {
    pub name: String,
    pub col_type: String,
    pub notnull: bool,
    pub dflt_value: Option<String>,
}

/// Flags returned by [`prepare_migration_v1`] for post-DDL finalization.
#[derive(Debug, Default)]
pub(crate) struct V1CompatPlan {
    pub rebuild_history_fts: bool,
    pub did_legacy_upgrade: bool,
}

/// Flags returned by [`prepare_migration_v2`].
#[derive(Debug, Default)]
pub(crate) struct V2CompatPlan {
    pub did_legacy_upgrade: bool,
}

/// Flags returned by [`prepare_migration_v4`] for post-DDL finalization.
#[derive(Debug, Default)]
pub(crate) struct V4CompatPlan {
    pub rebuild_meetings_fts: bool,
    pub rebuild_segments_fts: bool,
    pub rebuild_insights_fts: bool,
    pub rebuild_cards_fts: bool,
    pub did_legacy_upgrade: bool,
}

// =============================================================================
// Introspection helpers
// =============================================================================

pub(crate) fn table_exists(tx: &Transaction<'_>, name: &str) -> DbResult<bool> {
    let found: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            params![name],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub(crate) fn trigger_exists(tx: &Transaction<'_>, name: &str) -> DbResult<bool> {
    let found: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = ?1 LIMIT 1",
            params![name],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub(crate) fn table_columns(tx: &Transaction<'_>, table: &str) -> DbResult<Vec<ColumnInfo>> {
    let sql = format!("PRAGMA table_info({})", quote_ident(table));
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok(ColumnInfo {
            name: row.get(1)?,
            col_type: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
            notnull: row.get::<_, i64>(3)? != 0,
            dflt_value: row.get(4)?,
        })
    })?;
    let mut cols = Vec::new();
    for row in rows {
        cols.push(row?);
    }
    Ok(cols)
}

fn foreign_key_targets(tx: &Transaction<'_>, table: &str) -> DbResult<HashSet<String>> {
    let sql = format!("PRAGMA foreign_key_list({})", quote_ident(table));
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(2))?;
    let mut targets = HashSet::new();
    for row in rows {
        targets.insert(row?);
    }
    Ok(targets)
}

fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn extra_column_ddl(col: &ColumnInfo) -> String {
    let name = quote_ident(&col.name);
    let declared = if col.col_type.trim().is_empty() {
        "TEXT"
    } else {
        col.col_type.trim()
    };
    if col.notnull {
        if let Some(dflt) = col.dflt_value.as_deref().filter(|s| !s.trim().is_empty()) {
            format!("{name} {declared} NOT NULL DEFAULT {dflt}")
        } else {
            let upper = declared.to_ascii_uppercase();
            let safe_default = if upper.contains("INT") || upper.contains("BOOL") {
                "0"
            } else if upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") {
                "0.0"
            } else if upper.contains("BLOB") {
                "X''"
            } else {
                "''"
            };
            format!("{name} {declared} NOT NULL DEFAULT {safe_default}")
        }
    } else if let Some(dflt) = col.dflt_value.as_deref().filter(|s| !s.trim().is_empty()) {
        format!("{name} {declared} DEFAULT {dflt}")
    } else {
        format!("{name} {declared}")
    }
}

fn fallback_value_for_extra(col: &ColumnInfo) -> SqlValue {
    if !col.notnull {
        return SqlValue::Null;
    }
    let upper = col.col_type.to_ascii_uppercase();
    if upper.contains("INT") || upper.contains("BOOL") {
        SqlValue::Integer(0)
    } else if upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") {
        SqlValue::Real(0.0)
    } else if upper.contains("BLOB") {
        SqlValue::Blob(Vec::new())
    } else {
        SqlValue::Text(String::new())
    }
}

fn add_missing_columns(
    tx: &Transaction<'_>,
    table: &str,
    column_specs: &[(&str, &str)],
) -> DbResult<bool> {
    if !table_exists(tx, table)? {
        return Ok(false);
    }
    let existing: HashSet<String> = table_columns(tx, table)?
        .into_iter()
        .map(|c| c.name)
        .collect();
    let mut added_any = false;
    for &(name, ddl_tail) in column_specs {
        if !existing.contains(name) {
            let sql = format!(
                "ALTER TABLE {} ADD COLUMN {} {ddl_tail}",
                quote_ident(table),
                quote_ident(name)
            );
            tx.execute(&sql, [])?;
            added_any = true;
        }
    }
    Ok(added_any)
}

/// Read all rows of `table` into a vector of column-name -> `SqlValue` maps.
fn read_all_rows(
    tx: &Transaction<'_>,
    table: &str,
    order_by: Option<&str>,
) -> DbResult<Vec<HashMap<String, SqlValue>>> {
    let sql = match order_by {
        Some(order) => format!("SELECT * FROM {} ORDER BY {order}", quote_ident(table)),
        None => format!("SELECT * FROM {}", quote_ident(table)),
    };
    let mut stmt = tx.prepare(&sql)?;
    let col_names: Vec<String> = stmt.column_names().into_iter().map(str::to_owned).collect();
    let mut rows_out = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let mut map = HashMap::with_capacity(col_names.len());
        for (idx, name) in col_names.iter().enumerate() {
            let val: SqlValue = row.get(idx)?;
            map.insert(name.clone(), val);
        }
        rows_out.push(map);
    }
    Ok(rows_out)
}

fn val_as_string(val: Option<&SqlValue>) -> Option<String> {
    match val? {
        SqlValue::Null => None,
        SqlValue::Text(s) => Some(s.clone()),
        SqlValue::Integer(i) => Some(i.to_string()),
        SqlValue::Real(f) => Some(f.to_string()),
        SqlValue::Blob(_) => None,
    }
}

fn val_as_non_empty_string(val: Option<&SqlValue>) -> Option<String> {
    val_as_string(val).and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

fn val_as_i64(val: Option<&SqlValue>) -> Option<i64> {
    match val? {
        SqlValue::Integer(i) => Some(*i),
        SqlValue::Real(f) if f.is_finite() => Some(f.round() as i64),
        SqlValue::Text(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn val_as_bool_int(val: Option<&SqlValue>, default: i64) -> i64 {
    match val {
        Some(SqlValue::Integer(i)) => i64::from(*i != 0),
        Some(SqlValue::Real(f)) => i64::from(*f != 0.0),
        Some(SqlValue::Text(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => 1,
            "0" | "false" | "no" => 0,
            _ => default,
        },
        _ => default,
    }
}

fn val_as_f64(val: Option<&SqlValue>) -> Option<f64> {
    match val? {
        SqlValue::Real(f) if f.is_finite() => Some(*f),
        SqlValue::Integer(i) => Some(*i as f64),
        SqlValue::Text(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn secs_to_ms(val: Option<&SqlValue>) -> Option<i64> {
    let secs = val_as_f64(val)?;
    if secs >= 0.0 {
        Some((secs * 1000.0).round() as i64)
    } else {
        None
    }
}

fn sql_value_to_json(val: &SqlValue) -> Option<JsonValue> {
    match val {
        SqlValue::Null => None,
        SqlValue::Integer(i) => Some(JsonValue::from(*i)),
        SqlValue::Real(f) => serde_json::Number::from_f64(*f).map(JsonValue::Number),
        SqlValue::Text(s) => Some(JsonValue::String(s.clone())),
        SqlValue::Blob(_) => None,
    }
}

fn normalize_timestamp(raw: Option<&str>, fallback: &str) -> String {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => parse_utc(s).map(format_utc).unwrap_or_else(|| s.to_owned()),
        None => fallback.to_owned(),
    }
}

fn normalize_opt_timestamp(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| parse_utc(s).map(format_utc).unwrap_or_else(|| s.to_owned()))
}

fn extract_date_str(iso_ts: &str, fallback_date: &str) -> String {
    if let Some(dt) = parse_utc(iso_ts) {
        return dt.date_naive().format("%Y-%m-%d").to_string();
    }
    let trimmed = iso_ts.trim();
    if trimmed.len() >= 10 && trimmed.as_bytes()[4] == b'-' && trimmed.as_bytes()[7] == b'-' {
        return trimmed[..10].to_owned();
    }
    fallback_date.to_owned()
}

fn ensure_fts_matches_columns(
    tx: &Transaction<'_>,
    fts_table: &str,
    expected_cols: &[&str],
    triggers: &[&str],
) -> DbResult<bool> {
    if !table_exists(tx, fts_table)? {
        return Ok(false);
    }
    let actual: Vec<String> = table_columns(tx, fts_table)?
        .into_iter()
        .map(|c| c.name)
        .collect();
    let expected: Vec<&str> = expected_cols.to_vec();
    let matches =
        actual.len() == expected.len() && actual.iter().zip(expected.iter()).all(|(a, e)| a == e);
    if matches {
        return Ok(false);
    }

    for trig in triggers {
        tx.execute(&format!("DROP TRIGGER IF EXISTS {}", quote_ident(trig)), [])?;
    }
    tx.execute(
        &format!("DROP TABLE IF EXISTS {}", quote_ident(fts_table)),
        [],
    )?;
    info!(
        fts_table,
        actual_columns = ?actual,
        expected_columns = ?expected_cols,
        "dropped legacy FTS5 table with mismatched column layout for rebuild"
    );
    Ok(true)
}

fn table_has_any_rows(tx: &Transaction<'_>, table: &str) -> DbResult<bool> {
    if !table_exists(tx, table)? {
        return Ok(false);
    }
    let found: Option<i64> = tx
        .query_row(
            &format!("SELECT 1 FROM {} LIMIT 1", quote_ident(table)),
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

// =============================================================================
// Migration 1: `transcription_history`, `transcription_history_tags`,
//              `transcription_history_fts`, `record_annotations`
// =============================================================================

const HISTORY_OW_COLUMNS: &[&str] = &[
    "id",
    "created_at",
    "updated_at",
    "raw_text",
    "cleaned_text",
    "title",
    "source",
    "duration_ms",
    "word_count",
    "engine",
    "model",
    "language",
    "app_name",
    "window_title",
    "audio_path",
    "tags_json",
    "tags_text",
    "starred",
    "archived",
    "metadata_json",
];

const HISTORY_LEGACY_META_KEYS: &[&str] = &[
    "transcription_time",
    "file_size",
    "cleanup_provider",
    "cleanup_model",
    "source_name",
    "app_id",
    "app_category",
    "cleanup_level",
    "origin_device_id",
    "origin_device_name",
    "ref_prefix",
    "record_number",
];

pub(crate) fn prepare_migration_v1(tx: &Transaction<'_>) -> DbResult<V1CompatPlan> {
    let mut plan = V1CompatPlan::default();

    if table_exists(tx, "transcription_history")? {
        let cols = table_columns(tx, "transcription_history")?;
        let col_map: HashMap<&str, &ColumnInfo> =
            cols.iter().map(|c| (c.name.as_str(), c)).collect();
        let ow_set: HashSet<&str> = HISTORY_OW_COLUMNS.iter().copied().collect();

        let missing_ow_col = HISTORY_OW_COLUMNS
            .iter()
            .any(|name| !col_map.contains_key(name));
        let blocking_extra_notnull = cols
            .iter()
            .any(|c| !ow_set.contains(c.name.as_str()) && c.notnull && c.dflt_value.is_none());
        let blocking_model_notnull = col_map
            .get("model")
            .is_some_and(|c| c.notnull && c.dflt_value.is_none());
        let has_null_raw_text = if col_map.contains_key("raw_text") {
            tx.query_row(
                "SELECT 1 FROM transcription_history WHERE raw_text IS NULL LIMIT 1",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some()
        } else {
            false
        };

        if missing_ow_col || blocking_extra_notnull || blocking_model_notnull || has_null_raw_text {
            upgrade_transcription_history(tx, &cols)?;
            plan.rebuild_history_fts = true;
            plan.did_legacy_upgrade = true;
        } else if table_has_any_rows(tx, "transcription_history")? {
            plan.rebuild_history_fts = true;
        }
    }

    if add_missing_columns(
        tx,
        "transcription_history_tags",
        &[
            ("entry_id", "TEXT NOT NULL DEFAULT ''"),
            ("tag", "TEXT NOT NULL DEFAULT ''"),
            ("tag_lower", "TEXT NOT NULL DEFAULT ''"),
        ],
    )? {
        plan.did_legacy_upgrade = true;
    }

    if ensure_fts_matches_columns(
        tx,
        "transcription_history_fts",
        &[
            "raw_text",
            "cleaned_text",
            "title",
            "app_name",
            "window_title",
            "tags_text",
        ],
        &[
            "transcription_history_fts_ai",
            "transcription_history_fts_ad",
            "transcription_history_fts_au",
        ],
    )? {
        plan.rebuild_history_fts = true;
        plan.did_legacy_upgrade = true;
    }

    if add_missing_columns(
        tx,
        "record_annotations",
        &[
            ("summary", "TEXT"),
            ("notes", "TEXT"),
            ("tags_json", "TEXT NOT NULL DEFAULT '[]'"),
            ("external_refs_json", "TEXT NOT NULL DEFAULT '[]'"),
            ("author", "TEXT"),
            ("updated_at", "TEXT NOT NULL DEFAULT ''"),
        ],
    )? {
        plan.did_legacy_upgrade = true;
    }

    Ok(plan)
}

pub(crate) fn finalize_migration_v1(tx: &Transaction<'_>, plan: &V1CompatPlan) -> DbResult<()> {
    if plan.rebuild_history_fts {
        tx.execute(
            "INSERT INTO transcription_history_fts(transcription_history_fts) VALUES('rebuild')",
            [],
        )?;
        info!("rebuilt transcription_history_fts index for migrated legacy rows");
    }
    Ok(())
}

fn upgrade_transcription_history(
    tx: &Transaction<'_>,
    existing_cols: &[ColumnInfo],
) -> DbResult<()> {
    let ow_set: HashSet<&str> = HISTORY_OW_COLUMNS.iter().copied().collect();
    let extra_cols: Vec<&ColumnInfo> = existing_cols
        .iter()
        .filter(|c| !ow_set.contains(c.name.as_str()))
        .collect();

    let rows = read_all_rows(tx, "transcription_history", Some("rowid ASC"))?;
    let now_str = format_utc(Utc::now());

    let mut ddl_parts: Vec<String> = vec![
        "id TEXT PRIMARY KEY NOT NULL".to_owned(),
        "created_at TEXT NOT NULL".to_owned(),
        "updated_at TEXT NOT NULL".to_owned(),
        "raw_text TEXT NOT NULL".to_owned(),
        "cleaned_text TEXT".to_owned(),
        "title TEXT".to_owned(),
        "source TEXT NOT NULL DEFAULT 'dictation'".to_owned(),
        "duration_ms INTEGER".to_owned(),
        "word_count INTEGER NOT NULL DEFAULT 0".to_owned(),
        "engine TEXT".to_owned(),
        "model TEXT".to_owned(),
        "language TEXT".to_owned(),
        "app_name TEXT".to_owned(),
        "window_title TEXT".to_owned(),
        "audio_path TEXT".to_owned(),
        "tags_json TEXT NOT NULL DEFAULT '[]'".to_owned(),
        "tags_text TEXT NOT NULL DEFAULT ''".to_owned(),
        "starred INTEGER NOT NULL DEFAULT 0".to_owned(),
        "archived INTEGER NOT NULL DEFAULT 0".to_owned(),
        "metadata_json TEXT".to_owned(),
    ];
    for extra in &extra_cols {
        ddl_parts.push(extra_column_ddl(extra));
    }

    tx.execute("DROP TABLE IF EXISTS transcription_history__ow_migrate", [])?;
    let create_sql = format!(
        "CREATE TABLE transcription_history__ow_migrate (\n    {}\n)",
        ddl_parts.join(",\n    ")
    );
    tx.execute(&create_sql, [])?;

    let mut insert_cols: Vec<String> = HISTORY_OW_COLUMNS.iter().map(|c| quote_ident(c)).collect();
    for extra in &extra_cols {
        insert_cols.push(quote_ident(&extra.name));
    }
    let placeholders = vec!["?"; insert_cols.len()].join(", ");
    let insert_sql = format!(
        "INSERT INTO transcription_history__ow_migrate ({}) VALUES ({placeholders})",
        insert_cols.join(", ")
    );

    {
        let mut insert_stmt = tx.prepare(&insert_sql)?;
        for row in &rows {
            let id = val_as_non_empty_string(row.get("id"))
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let legacy_ts = val_as_string(row.get("timestamp"));
            let created_at = val_as_non_empty_string(row.get("created_at"))
                .map(|s| normalize_timestamp(Some(&s), &now_str))
                .unwrap_or_else(|| normalize_timestamp(legacy_ts.as_deref(), &now_str));
            let updated_at = val_as_non_empty_string(row.get("updated_at"))
                .map(|s| normalize_timestamp(Some(&s), &created_at))
                .unwrap_or_else(|| created_at.clone());

            let text_col = val_as_string(row.get("text")).unwrap_or_default();
            let raw_col = val_as_string(row.get("raw_text")).filter(|s| !s.is_empty());
            let cleaned_col = val_as_string(row.get("cleaned_text")).filter(|s| !s.is_empty());

            let (raw_text, cleaned_text) = match (raw_col, cleaned_col) {
                (Some(raw), Some(cleaned)) => (raw, Some(cleaned)),
                (Some(raw), None) => {
                    let cleaned = if !text_col.is_empty() && text_col != raw {
                        Some(text_col.clone())
                    } else {
                        None
                    };
                    (raw, cleaned)
                }
                (None, Some(cleaned)) => {
                    let raw = if !text_col.is_empty() {
                        text_col.clone()
                    } else {
                        cleaned.clone()
                    };
                    (raw, Some(cleaned))
                }
                (None, None) => (text_col.clone(), None),
            };

            let title = val_as_non_empty_string(row.get("title"));
            let source = val_as_non_empty_string(row.get("source"))
                .or_else(|| val_as_non_empty_string(row.get("entry_kind")))
                .unwrap_or_else(|| {
                    let source_name = val_as_string(row.get("source_name")).unwrap_or_default();
                    let trimmed = source_name.trim();
                    if trimmed.is_empty() || trimmed.starts_with("Quick Record") {
                        "dictation".to_owned()
                    } else {
                        "file".to_owned()
                    }
                });

            let duration_ms = val_as_i64(row.get("duration_ms"))
                .or_else(|| secs_to_ms(row.get("audio_duration")));

            let effective = cleaned_text
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&raw_text);
            let word_count =
                val_as_i64(row.get("word_count")).unwrap_or_else(|| count_words(effective));

            let engine = val_as_non_empty_string(row.get("engine"));
            let model = val_as_non_empty_string(row.get("model"));
            let language = val_as_non_empty_string(row.get("language"));
            let app_name = val_as_non_empty_string(row.get("app_name"));
            let window_title = val_as_non_empty_string(row.get("window_title"));
            let audio_path = val_as_non_empty_string(row.get("audio_path"))
                .or_else(|| val_as_non_empty_string(row.get("audio_file")));
            let tags_json =
                val_as_non_empty_string(row.get("tags_json")).unwrap_or_else(|| "[]".to_owned());
            let tags_text = val_as_string(row.get("tags_text")).unwrap_or_default();
            let starred = val_as_bool_int(row.get("starred"), 0);
            let archived = val_as_bool_int(row.get("archived"), 0);

            let metadata_json = val_as_non_empty_string(row.get("metadata_json")).or_else(|| {
                let mut meta = JsonMap::new();
                for &key in HISTORY_LEGACY_META_KEYS {
                    if let Some(val) = row.get(key)
                        && let Some(json_val) = sql_value_to_json(val)
                    {
                        meta.insert(key.to_owned(), json_val);
                    }
                }
                if meta.is_empty() {
                    None
                } else {
                    Some(JsonValue::Object(meta).to_string())
                }
            });

            let mut values: Vec<SqlValue> = Vec::with_capacity(insert_cols.len());
            values.push(SqlValue::Text(id));
            values.push(SqlValue::Text(created_at));
            values.push(SqlValue::Text(updated_at));
            values.push(SqlValue::Text(raw_text));
            values.push(opt_text(cleaned_text));
            values.push(opt_text(title));
            values.push(SqlValue::Text(source));
            values.push(opt_int(duration_ms));
            values.push(SqlValue::Integer(word_count));
            values.push(opt_text(engine));
            values.push(opt_text(model));
            values.push(opt_text(language));
            values.push(opt_text(app_name));
            values.push(opt_text(window_title));
            values.push(opt_text(audio_path));
            values.push(SqlValue::Text(tags_json));
            values.push(SqlValue::Text(tags_text));
            values.push(SqlValue::Integer(starred));
            values.push(SqlValue::Integer(archived));
            values.push(opt_text(metadata_json));

            for extra in &extra_cols {
                let raw_val = row.get(&extra.name).cloned().unwrap_or(SqlValue::Null);
                if matches!(raw_val, SqlValue::Null) && extra.notnull {
                    values.push(fallback_value_for_extra(extra));
                } else {
                    values.push(raw_val);
                }
            }

            insert_stmt.execute(params_from_iter(values.iter()))?;
        }
    }

    tx.execute("DROP TABLE transcription_history", [])?;
    tx.execute(
        "ALTER TABLE transcription_history__ow_migrate RENAME TO transcription_history",
        [],
    )?;

    // Recreate legacy Python indexes when those columns are present.
    let extra_names: HashSet<&str> = extra_cols.iter().map(|c| c.name.as_str()).collect();
    if extra_names.contains("timestamp") {
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_history_timestamp ON transcription_history (timestamp)",
            [],
        )?;
    }
    if extra_names.contains("audio_file") {
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_history_audio_file ON transcription_history (audio_file)",
            [],
        )?;
    }
    if extra_names.contains("origin_device_id") && extra_names.contains("timestamp") {
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_history_origin_timestamp ON transcription_history (origin_device_id, timestamp)",
            [],
        )?;
    }
    if extra_names.contains("ref_prefix") && extra_names.contains("record_number") {
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_history_ref ON transcription_history (ref_prefix, record_number)",
            [],
        )?;
    }

    if extra_names.contains("origin_device_id") {
        if extra_names.contains("entry_kind") {
            tx.execute("CREATE INDEX IF NOT EXISTS idx_history_retries ON transcription_history(entry_kind)
                WHERE origin_device_id IS NULL AND entry_kind = 'failed_recording'", [])?;
        }
        if extra_names.contains("ref_prefix") && extra_names.contains("record_number") {
            tx.execute("CREATE UNIQUE INDEX IF NOT EXISTS uq_local_history_ref ON transcription_history(ref_prefix, record_number)
                WHERE origin_device_id IS NULL AND ref_prefix IN ('R','U')", [])?;
        }
    }

    info!(
        migrated_rows = rows.len(),
        "upgraded legacy transcription_history table non-destructively"
    );
    Ok(())
}

// =============================================================================
// Migration 2: `dictation_stats`
// =============================================================================

const STATS_OW_COLUMNS: &[&str] = &[
    "id",
    "entry_id",
    "recorded_at",
    "recorded_date",
    "entry_kind",
    "word_count",
    "final_word_count",
    "char_count",
    "words_edited",
    "duration_ms",
    "app_name",
    "app_category",
    "cleanup_level",
    "language",
    "target",
    "snippets_used",
    "snippet_words",
    "corrections",
    "shots",
];

pub(crate) fn prepare_migration_v2(tx: &Transaction<'_>) -> DbResult<V2CompatPlan> {
    let mut plan = V2CompatPlan::default();

    if table_exists(tx, "dictation_stats")? {
        let cols = table_columns(tx, "dictation_stats")?;
        let col_names: HashSet<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        let ow_set: HashSet<&str> = STATS_OW_COLUMNS.iter().copied().collect();

        let missing_ow_col = STATS_OW_COLUMNS
            .iter()
            .any(|name| !col_names.contains(name));
        let blocking_extra_notnull = cols
            .iter()
            .any(|c| !ow_set.contains(c.name.as_str()) && c.notnull && c.dflt_value.is_none());

        if missing_ow_col || blocking_extra_notnull {
            upgrade_dictation_stats(tx, &cols)?;
            plan.did_legacy_upgrade = true;
        }
    }

    Ok(plan)
}

fn upgrade_dictation_stats(tx: &Transaction<'_>, existing_cols: &[ColumnInfo]) -> DbResult<()> {
    let ow_set: HashSet<&str> = STATS_OW_COLUMNS.iter().copied().collect();
    let extra_cols: Vec<&ColumnInfo> = existing_cols
        .iter()
        .filter(|c| !ow_set.contains(c.name.as_str()))
        .collect();

    let rows = read_all_rows(tx, "dictation_stats", Some("rowid ASC"))?;
    let now = Utc::now();
    let now_str = format_utc(now);
    let today_str = now.date_naive().format("%Y-%m-%d").to_string();

    // Note: `entry_id` is intentionally non-UNIQUE on migrated legacy DBs because
    // Python OpenWhisper v18 did not enforce UNIQUE(entry_id); `StatsRepository::record`
    // deduplicates `entry_id` inside its `BEGIN IMMEDIATE` transaction.
    let mut ddl_parts: Vec<String> = vec![
        "id INTEGER PRIMARY KEY AUTOINCREMENT".to_owned(),
        "entry_id TEXT".to_owned(),
        "recorded_at TEXT NOT NULL".to_owned(),
        "recorded_date TEXT NOT NULL".to_owned(),
        "entry_kind TEXT NOT NULL DEFAULT 'dictation'".to_owned(),
        "word_count INTEGER NOT NULL DEFAULT 0".to_owned(),
        "final_word_count INTEGER NOT NULL DEFAULT 0".to_owned(),
        "char_count INTEGER NOT NULL DEFAULT 0".to_owned(),
        "words_edited INTEGER NOT NULL DEFAULT 0".to_owned(),
        "duration_ms INTEGER NOT NULL DEFAULT 0".to_owned(),
        "app_name TEXT".to_owned(),
        "app_category TEXT".to_owned(),
        "cleanup_level TEXT".to_owned(),
        "language TEXT".to_owned(),
        "target TEXT".to_owned(),
        "snippets_used INTEGER NOT NULL DEFAULT 0".to_owned(),
        "snippet_words INTEGER NOT NULL DEFAULT 0".to_owned(),
        "corrections INTEGER NOT NULL DEFAULT 0".to_owned(),
        "shots INTEGER NOT NULL DEFAULT 0".to_owned(),
    ];
    for extra in &extra_cols {
        ddl_parts.push(extra_column_ddl(extra));
    }

    tx.execute("DROP TABLE IF EXISTS dictation_stats__ow_migrate", [])?;
    let create_sql = format!(
        "CREATE TABLE dictation_stats__ow_migrate (\n    {}\n)",
        ddl_parts.join(",\n    ")
    );
    tx.execute(&create_sql, [])?;

    let mut insert_cols: Vec<String> = STATS_OW_COLUMNS.iter().map(|c| quote_ident(c)).collect();
    for extra in &extra_cols {
        insert_cols.push(quote_ident(&extra.name));
    }
    let placeholders = vec!["?"; insert_cols.len()].join(", ");
    let insert_sql = format!(
        "INSERT INTO dictation_stats__ow_migrate ({}) VALUES ({placeholders})",
        insert_cols.join(", ")
    );

    {
        let mut insert_stmt = tx.prepare(&insert_sql)?;
        for row in &rows {
            let id = val_as_i64(row.get("id"));
            let entry_id = val_as_non_empty_string(row.get("entry_id"));
            let legacy_ts = val_as_string(row.get("timestamp"));
            let recorded_at = val_as_non_empty_string(row.get("recorded_at"))
                .map(|s| normalize_timestamp(Some(&s), &now_str))
                .unwrap_or_else(|| normalize_timestamp(legacy_ts.as_deref(), &now_str));
            let recorded_date = val_as_non_empty_string(row.get("recorded_date"))
                .unwrap_or_else(|| extract_date_str(&recorded_at, &today_str));
            let entry_kind = val_as_non_empty_string(row.get("entry_kind"))
                .unwrap_or_else(|| "dictation".to_owned());
            let word_count = val_as_i64(row.get("word_count"))
                .or_else(|| val_as_i64(row.get("spoken_words")))
                .unwrap_or(0)
                .max(0);
            let final_word_count = val_as_i64(row.get("final_word_count"))
                .or_else(|| val_as_i64(row.get("final_words")))
                .unwrap_or(0)
                .max(0);
            let char_count = val_as_i64(row.get("char_count")).unwrap_or(0).max(0);
            let words_edited = val_as_i64(row.get("words_edited")).unwrap_or(0).max(0);
            let duration_ms = val_as_i64(row.get("duration_ms"))
                .or_else(|| secs_to_ms(row.get("audio_seconds")))
                .unwrap_or(0)
                .max(0);
            let app_name = val_as_non_empty_string(row.get("app_name"));
            let app_category = val_as_non_empty_string(row.get("app_category"));
            let cleanup_level = val_as_non_empty_string(row.get("cleanup_level"));
            let language = val_as_non_empty_string(row.get("language"));
            let target = val_as_non_empty_string(row.get("target"));
            let snippets_used = val_as_i64(row.get("snippets_used"))
                .or_else(|| val_as_i64(row.get("snippets")))
                .unwrap_or(0)
                .max(0);
            let snippet_words = val_as_i64(row.get("snippet_words")).unwrap_or(0).max(0);
            let corrections = val_as_i64(row.get("corrections")).unwrap_or(0).max(0);
            let shots = val_as_i64(row.get("shots")).unwrap_or(0).max(0);

            let mut values: Vec<SqlValue> = Vec::with_capacity(insert_cols.len());
            values.push(opt_int(id));
            values.push(opt_text(entry_id));
            values.push(SqlValue::Text(recorded_at));
            values.push(SqlValue::Text(recorded_date));
            values.push(SqlValue::Text(entry_kind));
            values.push(SqlValue::Integer(word_count));
            values.push(SqlValue::Integer(final_word_count));
            values.push(SqlValue::Integer(char_count));
            values.push(SqlValue::Integer(words_edited));
            values.push(SqlValue::Integer(duration_ms));
            values.push(opt_text(app_name));
            values.push(opt_text(app_category));
            values.push(opt_text(cleanup_level));
            values.push(opt_text(language));
            values.push(opt_text(target));
            values.push(SqlValue::Integer(snippets_used));
            values.push(SqlValue::Integer(snippet_words));
            values.push(SqlValue::Integer(corrections));
            values.push(SqlValue::Integer(shots));

            for extra in &extra_cols {
                let raw_val = row.get(&extra.name).cloned().unwrap_or(SqlValue::Null);
                if matches!(raw_val, SqlValue::Null) && extra.notnull {
                    values.push(fallback_value_for_extra(extra));
                } else {
                    values.push(raw_val);
                }
            }

            insert_stmt.execute(params_from_iter(values.iter()))?;
        }
    }

    tx.execute("DROP TABLE dictation_stats", [])?;
    tx.execute(
        "ALTER TABLE dictation_stats__ow_migrate RENAME TO dictation_stats",
        [],
    )?;

    let extra_names: HashSet<&str> = extra_cols.iter().map(|c| c.name.as_str()).collect();
    if extra_names.contains("timestamp") {
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_dictation_stats_timestamp ON dictation_stats (timestamp)",
            [],
        )?;
    }
    tx.execute(
        "CREATE INDEX IF NOT EXISTS idx_dictation_stats_entry_id ON dictation_stats (entry_id)",
        [],
    )?;

    info!(
        migrated_rows = rows.len(),
        "upgraded legacy dictation_stats table non-destructively"
    );
    Ok(())
}

// =============================================================================
// Migration 3: `dictionary_terms`, `snippets`, `cleanup_rules`, `app_styles`
// =============================================================================

pub(crate) fn prepare_migration_v3(tx: &Transaction<'_>) -> DbResult<()> {
    add_missing_columns(
        tx,
        "dictionary_terms",
        &[
            ("phrase_lower", "TEXT NOT NULL DEFAULT ''"),
            ("case_sensitive", "INTEGER NOT NULL DEFAULT 0"),
            ("starred", "INTEGER NOT NULL DEFAULT 0"),
            ("learned", "INTEGER NOT NULL DEFAULT 0"),
            ("protected", "INTEGER NOT NULL DEFAULT 0"),
            ("notes", "TEXT"),
            ("created_at", "TEXT NOT NULL DEFAULT ''"),
            ("updated_at", "TEXT NOT NULL DEFAULT ''"),
        ],
    )?;
    add_missing_columns(
        tx,
        "snippets",
        &[
            ("trigger_norm", "TEXT NOT NULL DEFAULT ''"),
            ("enabled", "INTEGER NOT NULL DEFAULT 1"),
            ("formatted", "INTEGER NOT NULL DEFAULT 0"),
            ("notes", "TEXT"),
            ("created_at", "TEXT NOT NULL DEFAULT ''"),
            ("updated_at", "TEXT NOT NULL DEFAULT ''"),
        ],
    )?;
    add_missing_columns(
        tx,
        "cleanup_rules",
        &[
            ("pattern", "TEXT"),
            ("replacement", "TEXT"),
            ("instruction", "TEXT"),
            ("enabled", "INTEGER NOT NULL DEFAULT 1"),
            ("priority", "INTEGER NOT NULL DEFAULT 0"),
            ("app_scope", "TEXT"),
            ("created_at", "TEXT NOT NULL DEFAULT ''"),
            ("updated_at", "TEXT NOT NULL DEFAULT ''"),
        ],
    )?;
    add_missing_columns(
        tx,
        "app_styles",
        &[
            ("app_pattern_lower", "TEXT NOT NULL DEFAULT ''"),
            ("category", "TEXT NOT NULL DEFAULT 'other'"),
            ("tone", "TEXT NOT NULL DEFAULT 'casual'"),
            ("custom_prompt", "TEXT"),
            ("enabled", "INTEGER NOT NULL DEFAULT 1"),
            ("created_at", "TEXT NOT NULL DEFAULT ''"),
            ("updated_at", "TEXT NOT NULL DEFAULT ''"),
        ],
    )?;
    Ok(())
}

// =============================================================================
// Migration 4: Meetings tables, legacy backfill, and FTS5 alignment
// =============================================================================

const MEETINGS_OW_COLUMNS: &[&str] = &[
    "id",
    "title",
    "status",
    "started_at",
    "ended_at",
    "paused_total_ms",
    "notes",
    "summary",
    "asr_model",
    "agent_provider",
    "agent_model",
    "spool_dir",
    "state_json",
    "tags_json",
    "metadata_json",
    "created_at",
    "updated_at",
];

const MEETING_SEGMENTS_OW_COLUMNS: &[&str] = &[
    "id",
    "meeting_id",
    "seq",
    "channel",
    "start_ms",
    "end_ms",
    "text",
    "speaker_id",
    "speaker_label",
    "speaker_pinned",
    "confidence",
    "created_at",
];

const MEETING_QUESTIONS_OW_COLUMNS: &[&str] = &[
    "id",
    "meeting_id",
    "question",
    "status",
    "answer_text",
    "answer_source",
    "answer_confidence",
    "suggested_answer",
    "evidence_json",
    "asked_at",
    "resolved_at",
    "resolved_by",
];

const MEETING_INSIGHTS_OW_COLUMNS: &[&str] = &[
    "id",
    "meeting_id",
    "kind",
    "title",
    "content",
    "status",
    "confidence",
    "evidence_json",
    "created_at",
    "updated_at",
];

const MEETING_SESSION_LEGACY_META_KEYS: &[&str] = &[
    "origin_device_id",
    "origin_device_name",
    "meeting_number",
    "cloud_enabled",
    "state_seq",
    "asr_remote_json",
    "agent_endpoint_json",
];

pub(crate) fn prepare_migration_v4(tx: &Transaction<'_>) -> DbResult<V4CompatPlan> {
    let mut plan = V4CompatPlan::default();

    // 1. Ensure `meetings`, `meeting_speakers`, `meeting_insights`, `meeting_cards` exist
    //    with the full `ow-db` column layout (non-destructively upgrading any ancient pre-v7
    //    `meetings` or `meeting_insights` tables if present).
    if table_exists(tx, "meetings")? {
        let cols = table_columns(tx, "meetings")?;
        let col_names: HashSet<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        let ow_set: HashSet<&str> = MEETINGS_OW_COLUMNS.iter().copied().collect();
        let needs_upgrade = MEETINGS_OW_COLUMNS
            .iter()
            .any(|name| !col_names.contains(name))
            || cols
                .iter()
                .any(|c| !ow_set.contains(c.name.as_str()) && c.notnull && c.dflt_value.is_none());
        if needs_upgrade {
            upgrade_legacy_meetings_table(tx, &cols)?;
            plan.rebuild_meetings_fts = true;
            plan.did_legacy_upgrade = true;
        }
    } else {
        create_meetings_table_if_missing(tx)?;
    }

    if table_exists(tx, "meeting_speakers")? {
        add_missing_columns(
            tx,
            "meeting_speakers",
            &[
                ("speaker_key", "TEXT NOT NULL DEFAULT ''"),
                ("display_name", "TEXT NOT NULL DEFAULT 'Speaker'"),
                ("role", "TEXT NOT NULL DEFAULT 'participant'"),
                ("is_provisional", "INTEGER NOT NULL DEFAULT 1"),
                ("color", "TEXT"),
                ("created_at", "TEXT NOT NULL DEFAULT ''"),
                ("updated_at", "TEXT NOT NULL DEFAULT ''"),
            ],
        )?;
    } else {
        create_meeting_speakers_table_if_missing(tx)?;
    }

    if table_exists(tx, "meeting_insights")? {
        let cols = table_columns(tx, "meeting_insights")?;
        let col_names: HashSet<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        let ow_set: HashSet<&str> = MEETING_INSIGHTS_OW_COLUMNS.iter().copied().collect();
        let fk_targets = foreign_key_targets(tx, "meeting_insights")?;
        let needs_upgrade = MEETING_INSIGHTS_OW_COLUMNS
            .iter()
            .any(|name| !col_names.contains(name))
            || cols
                .iter()
                .any(|c| !ow_set.contains(c.name.as_str()) && c.notnull && c.dflt_value.is_none())
            || fk_targets.contains("meeting_sessions");
        if needs_upgrade {
            upgrade_legacy_meeting_insights(tx, &cols)?;
            plan.rebuild_insights_fts = true;
            plan.did_legacy_upgrade = true;
        }
    } else {
        create_meeting_insights_table_if_missing(tx)?;
    }

    if table_exists(tx, "meeting_cards")? {
        add_missing_columns(
            tx,
            "meeting_cards",
            &[
                ("card_type", "TEXT NOT NULL DEFAULT 'note'"),
                ("title", "TEXT NOT NULL DEFAULT ''"),
                ("body", "TEXT NOT NULL DEFAULT ''"),
                ("data_json", "TEXT"),
                ("status", "TEXT NOT NULL DEFAULT 'proposed'"),
                ("author_type", "TEXT NOT NULL DEFAULT 'agent'"),
                ("pinned", "INTEGER NOT NULL DEFAULT 0"),
                ("revision", "INTEGER NOT NULL DEFAULT 1"),
                ("evidence_json", "TEXT NOT NULL DEFAULT '[]'"),
                ("created_at", "TEXT NOT NULL DEFAULT ''"),
                ("updated_at", "TEXT NOT NULL DEFAULT ''"),
            ],
        )?;
    } else {
        create_meeting_cards_table_if_missing(tx)?;
    }

    // 2. Non-destructively backfill Python's `meeting_sessions`, `meeting_participants`,
    //    and `meeting_state_items` into `meetings`, `meeting_speakers`, and `meeting_cards`.
    if table_exists(tx, "meeting_sessions")? {
        let copied = backfill_meetings_from_sessions(tx)?;
        if copied > 0 {
            plan.rebuild_meetings_fts = true;
            plan.did_legacy_upgrade = true;
        }
    }
    if table_exists(tx, "meeting_participants")? {
        let copied = backfill_speakers_from_participants(tx)?;
        if copied > 0 {
            plan.did_legacy_upgrade = true;
        }
    }
    if table_exists(tx, "meeting_state_items")? {
        let copied = backfill_cards_from_state_items(tx)?;
        if copied > 0 {
            plan.rebuild_cards_fts = true;
            plan.did_legacy_upgrade = true;
        }
    }

    // 3. Upgrade colliding `meeting_segments` table (Python uses `start_s`/`end_s`/
    //    `speaker_participant_id`/`speaker_source` + FK -> `meeting_sessions` + delivery trigger).
    if table_exists(tx, "meeting_segments")? {
        let cols = table_columns(tx, "meeting_segments")?;
        let col_names: HashSet<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        let ow_set: HashSet<&str> = MEETING_SEGMENTS_OW_COLUMNS.iter().copied().collect();
        let fk_targets = foreign_key_targets(tx, "meeting_segments")?;
        let has_delivery_trigger = trigger_exists(tx, "meeting_segments_delivery_ai")?;

        let missing_ow_col = MEETING_SEGMENTS_OW_COLUMNS
            .iter()
            .any(|name| !col_names.contains(name));
        let blocking_extra_notnull = cols
            .iter()
            .any(|c| !ow_set.contains(c.name.as_str()) && c.notnull && c.dflt_value.is_none());
        let legacy_fk = fk_targets.contains("meeting_sessions") || !fk_targets.contains("meetings");

        if missing_ow_col || blocking_extra_notnull || legacy_fk || has_delivery_trigger {
            upgrade_meeting_segments(tx, &cols)?;
            plan.rebuild_segments_fts = true;
            plan.did_legacy_upgrade = true;
        } else if table_has_any_rows(tx, "meeting_segments")? {
            plan.rebuild_segments_fts = true;
        }
    }

    // 4. Upgrade colliding `meeting_questions` table (Python uses `text`/`thread_json`/
    //    `suggested_answer_text` + FK -> `meeting_sessions`).
    if table_exists(tx, "meeting_questions")? {
        let cols = table_columns(tx, "meeting_questions")?;
        let col_names: HashSet<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        let ow_set: HashSet<&str> = MEETING_QUESTIONS_OW_COLUMNS.iter().copied().collect();
        let fk_targets = foreign_key_targets(tx, "meeting_questions")?;

        let missing_ow_col = MEETING_QUESTIONS_OW_COLUMNS
            .iter()
            .any(|name| !col_names.contains(name));
        let blocking_extra_notnull = cols
            .iter()
            .any(|c| !ow_set.contains(c.name.as_str()) && c.notnull && c.dflt_value.is_none());
        let legacy_fk = fk_targets.contains("meeting_sessions") || !fk_targets.contains("meetings");

        if missing_ow_col || blocking_extra_notnull || legacy_fk {
            upgrade_meeting_questions(tx, &cols)?;
            plan.did_legacy_upgrade = true;
        }
    }

    // 5. Ensure FTS5 virtual tables match `ow-db`'s exact column layout (Python v18's
    //    `meeting_segments_fts` only indexes `(text)` instead of `(text, speaker_label)`).
    if ensure_fts_matches_columns(
        tx,
        "meeting_segments_fts",
        &["text", "speaker_label"],
        &[
            "meeting_segments_fts_ai",
            "meeting_segments_fts_ad",
            "meeting_segments_fts_au",
        ],
    )? {
        plan.rebuild_segments_fts = true;
        plan.did_legacy_upgrade = true;
    }
    if ensure_fts_matches_columns(
        tx,
        "meetings_fts",
        &["title", "notes", "summary"],
        &["meetings_fts_ai", "meetings_fts_ad", "meetings_fts_au"],
    )? {
        plan.rebuild_meetings_fts = true;
        plan.did_legacy_upgrade = true;
    }
    if ensure_fts_matches_columns(
        tx,
        "meeting_insights_fts",
        &["title", "content"],
        &[
            "meeting_insights_fts_ai",
            "meeting_insights_fts_ad",
            "meeting_insights_fts_au",
        ],
    )? {
        plan.rebuild_insights_fts = true;
        plan.did_legacy_upgrade = true;
    }
    if ensure_fts_matches_columns(
        tx,
        "meeting_cards_fts",
        &["title", "body"],
        &[
            "meeting_cards_fts_ai",
            "meeting_cards_fts_ad",
            "meeting_cards_fts_au",
        ],
    )? {
        plan.rebuild_cards_fts = true;
        plan.did_legacy_upgrade = true;
    }

    Ok(plan)
}

pub(crate) fn finalize_migration_v4(tx: &Transaction<'_>, plan: &V4CompatPlan) -> DbResult<()> {
    if plan.rebuild_meetings_fts {
        tx.execute(
            "INSERT INTO meetings_fts(meetings_fts) VALUES('rebuild')",
            [],
        )?;
    }
    if plan.rebuild_segments_fts {
        tx.execute(
            "INSERT INTO meeting_segments_fts(meeting_segments_fts) VALUES('rebuild')",
            [],
        )?;
    }
    if plan.rebuild_insights_fts {
        tx.execute(
            "INSERT INTO meeting_insights_fts(meeting_insights_fts) VALUES('rebuild')",
            [],
        )?;
    }
    if plan.rebuild_cards_fts {
        tx.execute(
            "INSERT INTO meeting_cards_fts(meeting_cards_fts) VALUES('rebuild')",
            [],
        )?;
    }
    if plan.rebuild_meetings_fts
        || plan.rebuild_segments_fts
        || plan.rebuild_insights_fts
        || plan.rebuild_cards_fts
    {
        info!("rebuilt meeting FTS5 indexes for migrated legacy rows");
    }
    Ok(())
}

/// Verify foreign-key integrity on all `ow-db` tables after a legacy schema upgrade.
pub(crate) fn verify_ow_foreign_keys(tx: &Transaction<'_>) -> DbResult<()> {
    for table in [
        "transcription_history_tags",
        "meeting_speakers",
        "meeting_segments",
        "meeting_insights",
        "meeting_cards",
        "meeting_questions",
    ] {
        if !table_exists(tx, table)? {
            continue;
        }
        let sql = format!("PRAGMA foreign_key_check({})", quote_ident(table));
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            let tbl: String = row.get(0)?;
            let rowid: i64 = row.get(1)?;
            let parent: String = row.get(2)?;
            return Err(DbError::Validation(format!(
                "foreign key violation in {tbl} (rowid {rowid} -> {parent}) after legacy migration"
            )));
        }
    }
    Ok(())
}

// =============================================================================
// Migration 4 helpers
// =============================================================================

fn create_meetings_table_if_missing(tx: &Transaction<'_>) -> DbResult<()> {
    tx.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS meetings (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    started_at TEXT NOT NULL,
    ended_at TEXT,
    paused_total_ms INTEGER NOT NULL DEFAULT 0,
    notes TEXT NOT NULL DEFAULT '',
    summary TEXT NOT NULL DEFAULT '',
    asr_model TEXT,
    agent_provider TEXT,
    agent_model TEXT,
    spool_dir TEXT,
    state_json TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    metadata_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#,
    )?;
    Ok(())
}

fn create_meeting_speakers_table_if_missing(tx: &Transaction<'_>) -> DbResult<()> {
    tx.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS meeting_speakers (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    speaker_key TEXT NOT NULL,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'participant',
    is_provisional INTEGER NOT NULL DEFAULT 1,
    color TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (meeting_id, speaker_key),
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE
);
"#,
    )?;
    Ok(())
}

fn create_meeting_insights_table_if_missing(tx: &Transaction<'_>) -> DbResult<()> {
    tx.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS meeting_insights (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    confidence REAL,
    evidence_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE
);
"#,
    )?;
    Ok(())
}

fn create_meeting_cards_table_if_missing(tx: &Transaction<'_>) -> DbResult<()> {
    tx.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS meeting_cards (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    card_type TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    data_json TEXT,
    status TEXT NOT NULL DEFAULT 'proposed',
    author_type TEXT NOT NULL DEFAULT 'agent',
    pinned INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 1,
    evidence_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE
);
"#,
    )?;
    Ok(())
}

fn ensure_meeting_row_exists(
    tx: &Transaction<'_>,
    valid_meetings: &mut HashSet<String>,
    meeting_id: &str,
    fallback_ts: &str,
) -> DbResult<()> {
    if valid_meetings.contains(meeting_id) {
        return Ok(());
    }
    tx.execute(
        r#"
        INSERT OR IGNORE INTO meetings (
            id, title, status, started_at, ended_at, paused_total_ms,
            notes, summary, tags_json, created_at, updated_at
        ) VALUES (?1, 'Untitled meeting', 'ended', ?2, NULL, 0, '', '', '[]', ?2, ?2)
        "#,
        params![meeting_id, fallback_ts],
    )?;
    valid_meetings.insert(meeting_id.to_owned());
    Ok(())
}

fn load_meeting_ids(tx: &Transaction<'_>) -> DbResult<HashSet<String>> {
    let mut stmt = tx.prepare("SELECT id FROM meetings")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut ids = HashSet::new();
    for row in rows {
        ids.insert(row?);
    }
    Ok(ids)
}

fn backfill_meetings_from_sessions(tx: &Transaction<'_>) -> DbResult<usize> {
    let rows = read_all_rows(tx, "meeting_sessions", Some("rowid ASC"))?;
    if rows.is_empty() {
        return Ok(0);
    }
    let now_str = format_utc(Utc::now());
    let mut inserted = 0usize;
    let mut stmt = tx.prepare(
        r#"
        INSERT OR IGNORE INTO meetings (
            id, title, status, started_at, ended_at, paused_total_ms,
            notes, summary, asr_model, agent_provider, agent_model,
            spool_dir, state_json, tags_json, metadata_json, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
        "#,
    )?;

    for row in &rows {
        let Some(id) = val_as_non_empty_string(row.get("id")) else {
            continue;
        };
        let title = val_as_non_empty_string(row.get("title"))
            .unwrap_or_else(|| "Untitled meeting".to_owned());
        let status =
            val_as_non_empty_string(row.get("status")).unwrap_or_else(|| "ended".to_owned());
        let started_raw = val_as_string(row.get("started_at"));
        let started_at = normalize_timestamp(started_raw.as_deref(), &now_str);
        let ended_raw = val_as_string(row.get("ended_at"));
        let ended_at = normalize_opt_timestamp(ended_raw.as_deref());
        let paused_total_ms = secs_to_ms(row.get("paused_total_s")).unwrap_or(0).max(0);
        let asr_model = val_as_non_empty_string(row.get("asr_model"));
        let agent_provider = val_as_non_empty_string(row.get("agent_provider"));
        let agent_model = val_as_non_empty_string(row.get("agent_model"));
        let spool_dir = val_as_non_empty_string(row.get("spool_dir"));
        let state_json = val_as_string(row.get("state_json")).filter(|s| !s.trim().is_empty());

        let mut meta = JsonMap::new();
        for &key in MEETING_SESSION_LEGACY_META_KEYS {
            if let Some(val) = row.get(key)
                && let Some(json_val) = sql_value_to_json(val)
            {
                meta.insert(key.to_owned(), json_val);
            }
        }
        let metadata_json = if meta.is_empty() {
            None
        } else {
            Some(JsonValue::Object(meta).to_string())
        };

        let updated_at = ended_at.clone().unwrap_or_else(|| started_at.clone());
        let affected = stmt.execute(params![
            id,
            title,
            status,
            started_at,
            ended_at,
            paused_total_ms,
            "",
            "",
            asr_model,
            agent_provider,
            agent_model,
            spool_dir,
            state_json,
            "[]",
            metadata_json,
            started_at,
            updated_at,
        ])?;
        inserted += affected;
    }

    if inserted > 0 {
        info!(
            backfilled = inserted,
            "backfilled meetings from legacy meeting_sessions"
        );
    }
    Ok(inserted)
}

fn backfill_speakers_from_participants(tx: &Transaction<'_>) -> DbResult<usize> {
    let rows = read_all_rows(tx, "meeting_participants", Some("rowid ASC"))?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut valid_meetings = load_meeting_ids(tx)?;
    let now_str = format_utc(Utc::now());
    let mut inserted = 0usize;
    let mut stmt = tx.prepare(
        r#"
        INSERT OR IGNORE INTO meeting_speakers (
            id, meeting_id, speaker_key, display_name, role, is_provisional,
            color, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8)
        "#,
    )?;

    for row in &rows {
        let Some(id) = val_as_non_empty_string(row.get("id")) else {
            continue;
        };
        let Some(meeting_id) = val_as_non_empty_string(row.get("meeting_id")) else {
            continue;
        };
        let created_raw = val_as_string(row.get("created_at"));
        let created_at = normalize_timestamp(created_raw.as_deref(), &now_str);
        let updated_raw = val_as_string(row.get("updated_at"));
        let updated_at = normalize_timestamp(updated_raw.as_deref(), &created_at);
        ensure_meeting_row_exists(tx, &mut valid_meetings, &meeting_id, &created_at)?;

        let display_name = val_as_non_empty_string(row.get("display_name"))
            .unwrap_or_else(|| "Speaker".to_owned());
        let role =
            val_as_non_empty_string(row.get("kind")).unwrap_or_else(|| "participant".to_owned());
        let is_provisional = val_as_bool_int(row.get("is_provisional"), 0);

        let affected = stmt.execute(params![
            id,
            meeting_id,
            id,
            display_name,
            role,
            is_provisional,
            created_at,
            updated_at,
        ])?;
        inserted += affected;
    }

    if inserted > 0 {
        info!(
            backfilled = inserted,
            "backfilled meeting_speakers from legacy meeting_participants"
        );
    }
    Ok(inserted)
}

fn backfill_cards_from_state_items(tx: &Transaction<'_>) -> DbResult<usize> {
    let rows = read_all_rows(tx, "meeting_state_items", Some("rowid ASC"))?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut valid_meetings = load_meeting_ids(tx)?;
    let now_str = format_utc(Utc::now());
    let mut inserted = 0usize;
    let mut stmt = tx.prepare(
        r#"
        INSERT OR IGNORE INTO meeting_cards (
            id, meeting_id, card_type, title, body, data_json, status,
            author_type, pinned, revision, evidence_json, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
        "#,
    )?;

    for row in &rows {
        let Some(id) = val_as_non_empty_string(row.get("id")) else {
            continue;
        };
        let Some(meeting_id) = val_as_non_empty_string(row.get("meeting_id")) else {
            continue;
        };
        let created_raw = val_as_string(row.get("created_at"));
        let created_at = normalize_timestamp(created_raw.as_deref(), &now_str);
        let updated_raw = val_as_string(row.get("updated_at"));
        let updated_at = normalize_timestamp(updated_raw.as_deref(), &created_at);
        ensure_meeting_row_exists(tx, &mut valid_meetings, &meeting_id, &created_at)?;

        let card_type =
            val_as_non_empty_string(row.get("card")).unwrap_or_else(|| "note".to_owned());
        let body = val_as_string(row.get("text")).unwrap_or_default();
        let data_json = val_as_string(row.get("data_json")).filter(|s| !s.trim().is_empty());
        let status =
            val_as_non_empty_string(row.get("status")).unwrap_or_else(|| "proposed".to_owned());
        let author_type =
            val_as_non_empty_string(row.get("author_type")).unwrap_or_else(|| "agent".to_owned());
        let pinned = val_as_bool_int(row.get("pinned"), 0);
        let revision = val_as_i64(row.get("revision")).unwrap_or(1).max(1);
        let evidence_json =
            val_as_non_empty_string(row.get("evidence_json")).unwrap_or_else(|| "[]".to_owned());

        let affected = stmt.execute(params![
            id,
            meeting_id,
            card_type,
            card_type,
            body,
            data_json,
            status,
            author_type,
            pinned,
            revision,
            evidence_json,
            created_at,
            updated_at,
        ])?;
        inserted += affected;
    }

    if inserted > 0 {
        info!(
            backfilled = inserted,
            "backfilled meeting_cards from legacy meeting_state_items"
        );
    }
    Ok(inserted)
}

fn upgrade_legacy_meetings_table(
    tx: &Transaction<'_>,
    existing_cols: &[ColumnInfo],
) -> DbResult<()> {
    let ow_set: HashSet<&str> = MEETINGS_OW_COLUMNS.iter().copied().collect();
    let extra_cols: Vec<&ColumnInfo> = existing_cols
        .iter()
        .filter(|c| !ow_set.contains(c.name.as_str()))
        .collect();

    let rows = read_all_rows(tx, "meetings", Some("rowid ASC"))?;
    let now_str = format_utc(Utc::now());

    let mut ddl_parts: Vec<String> = vec![
        "id TEXT PRIMARY KEY NOT NULL".to_owned(),
        "title TEXT NOT NULL".to_owned(),
        "status TEXT NOT NULL DEFAULT 'active'".to_owned(),
        "started_at TEXT NOT NULL".to_owned(),
        "ended_at TEXT".to_owned(),
        "paused_total_ms INTEGER NOT NULL DEFAULT 0".to_owned(),
        "notes TEXT NOT NULL DEFAULT ''".to_owned(),
        "summary TEXT NOT NULL DEFAULT ''".to_owned(),
        "asr_model TEXT".to_owned(),
        "agent_provider TEXT".to_owned(),
        "agent_model TEXT".to_owned(),
        "spool_dir TEXT".to_owned(),
        "state_json TEXT".to_owned(),
        "tags_json TEXT NOT NULL DEFAULT '[]'".to_owned(),
        "metadata_json TEXT".to_owned(),
        "created_at TEXT NOT NULL".to_owned(),
        "updated_at TEXT NOT NULL".to_owned(),
    ];
    for extra in &extra_cols {
        ddl_parts.push(extra_column_ddl(extra));
    }

    tx.execute("DROP TABLE IF EXISTS meetings__ow_migrate", [])?;
    tx.execute(
        &format!(
            "CREATE TABLE meetings__ow_migrate (\n    {}\n)",
            ddl_parts.join(",\n    ")
        ),
        [],
    )?;

    let mut insert_cols: Vec<String> = MEETINGS_OW_COLUMNS.iter().map(|c| quote_ident(c)).collect();
    for extra in &extra_cols {
        insert_cols.push(quote_ident(&extra.name));
    }
    let placeholders = vec!["?"; insert_cols.len()].join(", ");
    let insert_sql = format!(
        "INSERT INTO meetings__ow_migrate ({}) VALUES ({placeholders})",
        insert_cols.join(", ")
    );

    {
        let mut insert_stmt = tx.prepare(&insert_sql)?;
        for row in &rows {
            let id = val_as_non_empty_string(row.get("id"))
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let title = val_as_non_empty_string(row.get("title"))
                .unwrap_or_else(|| "Untitled meeting".to_owned());
            let status =
                val_as_non_empty_string(row.get("status")).unwrap_or_else(|| "ended".to_owned());
            let started_raw = val_as_string(row.get("started_at"))
                .or_else(|| val_as_string(row.get("start_time")));
            let started_at = normalize_timestamp(started_raw.as_deref(), &now_str);
            let ended_raw =
                val_as_string(row.get("ended_at")).or_else(|| val_as_string(row.get("end_time")));
            let ended_at = normalize_opt_timestamp(ended_raw.as_deref());
            let paused_total_ms = val_as_i64(row.get("paused_total_ms"))
                .or_else(|| secs_to_ms(row.get("paused_total_s")))
                .unwrap_or(0)
                .max(0);
            let notes = val_as_string(row.get("notes")).unwrap_or_default();
            let summary = val_as_string(row.get("summary")).unwrap_or_default();
            let created_raw = val_as_string(row.get("created_at"));
            let created_at = normalize_timestamp(created_raw.as_deref(), &started_at);
            let updated_raw = val_as_string(row.get("updated_at"));
            let updated_at = normalize_timestamp(updated_raw.as_deref(), &created_at);

            let mut values: Vec<SqlValue> = Vec::with_capacity(insert_cols.len());
            values.push(SqlValue::Text(id));
            values.push(SqlValue::Text(title));
            values.push(SqlValue::Text(status));
            values.push(SqlValue::Text(started_at));
            values.push(opt_text(ended_at));
            values.push(SqlValue::Integer(paused_total_ms));
            values.push(SqlValue::Text(notes));
            values.push(SqlValue::Text(summary));
            values.push(opt_text(val_as_non_empty_string(row.get("asr_model"))));
            values.push(opt_text(val_as_non_empty_string(row.get("agent_provider"))));
            values.push(opt_text(val_as_non_empty_string(row.get("agent_model"))));
            values.push(opt_text(val_as_non_empty_string(row.get("spool_dir"))));
            values.push(opt_text(val_as_string(row.get("state_json"))));
            values.push(SqlValue::Text(
                val_as_non_empty_string(row.get("tags_json")).unwrap_or_else(|| "[]".to_owned()),
            ));
            values.push(opt_text(val_as_non_empty_string(row.get("metadata_json"))));
            values.push(SqlValue::Text(created_at));
            values.push(SqlValue::Text(updated_at));

            for extra in &extra_cols {
                let raw_val = row.get(&extra.name).cloned().unwrap_or(SqlValue::Null);
                if matches!(raw_val, SqlValue::Null) && extra.notnull {
                    values.push(fallback_value_for_extra(extra));
                } else {
                    values.push(raw_val);
                }
            }
            insert_stmt.execute(params_from_iter(values.iter()))?;
        }
    }

    tx.execute("DROP TABLE meetings", [])?;
    tx.execute("ALTER TABLE meetings__ow_migrate RENAME TO meetings", [])?;
    info!(
        migrated_rows = rows.len(),
        "upgraded legacy meetings table non-destructively"
    );
    Ok(())
}

fn upgrade_legacy_meeting_insights(
    tx: &Transaction<'_>,
    existing_cols: &[ColumnInfo],
) -> DbResult<()> {
    let ow_set: HashSet<&str> = MEETING_INSIGHTS_OW_COLUMNS.iter().copied().collect();
    let extra_cols: Vec<&ColumnInfo> = existing_cols
        .iter()
        .filter(|c| !ow_set.contains(c.name.as_str()))
        .collect();

    let rows = read_all_rows(tx, "meeting_insights", Some("rowid ASC"))?;
    let mut valid_meetings = load_meeting_ids(tx)?;
    let now_str = format_utc(Utc::now());

    let mut ddl_parts: Vec<String> = vec![
        "id TEXT PRIMARY KEY NOT NULL".to_owned(),
        "meeting_id TEXT NOT NULL".to_owned(),
        "kind TEXT NOT NULL".to_owned(),
        "title TEXT NOT NULL".to_owned(),
        "content TEXT NOT NULL".to_owned(),
        "status TEXT NOT NULL DEFAULT 'active'".to_owned(),
        "confidence REAL".to_owned(),
        "evidence_json TEXT NOT NULL DEFAULT '[]'".to_owned(),
        "created_at TEXT NOT NULL".to_owned(),
        "updated_at TEXT NOT NULL".to_owned(),
    ];
    for extra in &extra_cols {
        ddl_parts.push(extra_column_ddl(extra));
    }
    ddl_parts.push("FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE".to_owned());

    tx.execute("DROP TABLE IF EXISTS meeting_insights__ow_migrate", [])?;
    tx.execute(
        &format!(
            "CREATE TABLE meeting_insights__ow_migrate (\n    {}\n)",
            ddl_parts.join(",\n    ")
        ),
        [],
    )?;

    let mut insert_cols: Vec<String> = MEETING_INSIGHTS_OW_COLUMNS
        .iter()
        .map(|c| quote_ident(c))
        .collect();
    for extra in &extra_cols {
        insert_cols.push(quote_ident(&extra.name));
    }
    let placeholders = vec!["?"; insert_cols.len()].join(", ");
    let insert_sql = format!(
        "INSERT INTO meeting_insights__ow_migrate ({}) VALUES ({placeholders})",
        insert_cols.join(", ")
    );

    {
        let mut insert_stmt = tx.prepare(&insert_sql)?;
        for row in &rows {
            let id = val_as_non_empty_string(row.get("id"))
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let Some(meeting_id) = val_as_non_empty_string(row.get("meeting_id")) else {
                continue;
            };
            let created_raw = val_as_string(row.get("created_at"));
            let created_at = normalize_timestamp(created_raw.as_deref(), &now_str);
            let updated_raw = val_as_string(row.get("updated_at"));
            let updated_at = normalize_timestamp(updated_raw.as_deref(), &created_at);
            ensure_meeting_row_exists(tx, &mut valid_meetings, &meeting_id, &created_at)?;

            let kind = val_as_non_empty_string(row.get("kind"))
                .or_else(|| val_as_non_empty_string(row.get("category")))
                .unwrap_or_else(|| "note".to_owned());
            let title = val_as_non_empty_string(row.get("title")).unwrap_or_else(|| kind.clone());
            let content = val_as_string(row.get("content"))
                .or_else(|| val_as_string(row.get("text")))
                .unwrap_or_default();
            let status =
                val_as_non_empty_string(row.get("status")).unwrap_or_else(|| "active".to_owned());
            let confidence = val_as_f64(row.get("confidence"));
            let evidence_json = val_as_non_empty_string(row.get("evidence_json"))
                .unwrap_or_else(|| "[]".to_owned());

            let mut values: Vec<SqlValue> = Vec::with_capacity(insert_cols.len());
            values.push(SqlValue::Text(id));
            values.push(SqlValue::Text(meeting_id));
            values.push(SqlValue::Text(kind));
            values.push(SqlValue::Text(title));
            values.push(SqlValue::Text(content));
            values.push(SqlValue::Text(status));
            values.push(opt_real(confidence));
            values.push(SqlValue::Text(evidence_json));
            values.push(SqlValue::Text(created_at));
            values.push(SqlValue::Text(updated_at));

            for extra in &extra_cols {
                let raw_val = row.get(&extra.name).cloned().unwrap_or(SqlValue::Null);
                if matches!(raw_val, SqlValue::Null) && extra.notnull {
                    values.push(fallback_value_for_extra(extra));
                } else {
                    values.push(raw_val);
                }
            }
            insert_stmt.execute(params_from_iter(values.iter()))?;
        }
    }

    tx.execute("DROP TABLE meeting_insights", [])?;
    tx.execute(
        "ALTER TABLE meeting_insights__ow_migrate RENAME TO meeting_insights",
        [],
    )?;
    info!(
        migrated_rows = rows.len(),
        "upgraded legacy meeting_insights table non-destructively"
    );
    Ok(())
}

fn upgrade_meeting_segments(tx: &Transaction<'_>, existing_cols: &[ColumnInfo]) -> DbResult<()> {
    let ow_set: HashSet<&str> = MEETING_SEGMENTS_OW_COLUMNS.iter().copied().collect();
    let extra_cols: Vec<&ColumnInfo> = existing_cols
        .iter()
        .filter(|c| !ow_set.contains(c.name.as_str()))
        .collect();
    let has_start_s = existing_cols.iter().any(|c| c.name == "start_s");

    let order_by = if has_start_s {
        "meeting_id ASC, start_s ASC, rowid ASC"
    } else {
        "rowid ASC"
    };
    let rows = read_all_rows(tx, "meeting_segments", Some(order_by))?;

    // Build speaker_id -> display_name lookup from `meeting_speakers` (and `meeting_participants`).
    let mut speaker_names: HashMap<String, String> = HashMap::new();
    let mut valid_speakers: HashSet<String> = HashSet::new();
    {
        let mut stmt = tx.prepare("SELECT id, display_name FROM meeting_speakers")?;
        let iter = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for r in iter {
            let (id, name) = r?;
            valid_speakers.insert(id.clone());
            speaker_names.insert(id, name);
        }
    }
    if table_exists(tx, "meeting_participants")? {
        let mut stmt = tx.prepare("SELECT id, display_name FROM meeting_participants")?;
        let iter = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for r in iter {
            let (id, name) = r?;
            speaker_names.entry(id).or_insert(name);
        }
    }

    let mut valid_meetings = load_meeting_ids(tx)?;
    let now_str = format_utc(Utc::now());

    let mut ddl_parts: Vec<String> = vec![
        "id TEXT PRIMARY KEY NOT NULL".to_owned(),
        "meeting_id TEXT NOT NULL".to_owned(),
        "seq INTEGER NOT NULL".to_owned(),
        "channel TEXT NOT NULL DEFAULT 'mixed'".to_owned(),
        "start_ms INTEGER NOT NULL".to_owned(),
        "end_ms INTEGER NOT NULL".to_owned(),
        "text TEXT NOT NULL".to_owned(),
        "speaker_id TEXT".to_owned(),
        "speaker_label TEXT".to_owned(),
        "speaker_pinned INTEGER NOT NULL DEFAULT 0".to_owned(),
        "confidence REAL".to_owned(),
        "created_at TEXT NOT NULL".to_owned(),
    ];
    for extra in &extra_cols {
        ddl_parts.push(extra_column_ddl(extra));
    }
    ddl_parts.push("FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE".to_owned());
    ddl_parts.push(
        "FOREIGN KEY (speaker_id) REFERENCES meeting_speakers(id) ON DELETE SET NULL".to_owned(),
    );

    tx.execute("DROP TABLE IF EXISTS meeting_segments__ow_migrate", [])?;
    let create_sql = format!(
        "CREATE TABLE meeting_segments__ow_migrate (\n    {}\n)",
        ddl_parts.join(",\n    ")
    );
    tx.execute(&create_sql, [])?;

    let mut insert_cols: Vec<String> = MEETING_SEGMENTS_OW_COLUMNS
        .iter()
        .map(|c| quote_ident(c))
        .collect();
    for extra in &extra_cols {
        insert_cols.push(quote_ident(&extra.name));
    }
    let placeholders = vec!["?"; insert_cols.len()].join(", ");
    let insert_sql = format!(
        "INSERT INTO meeting_segments__ow_migrate ({}) VALUES ({placeholders})",
        insert_cols.join(", ")
    );

    let mut seq_by_meeting: HashMap<String, i64> = HashMap::new();
    {
        let mut insert_stmt = tx.prepare(&insert_sql)?;
        for row in &rows {
            let id = val_as_non_empty_string(row.get("id"))
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let Some(meeting_id) = val_as_non_empty_string(row.get("meeting_id")) else {
                continue;
            };
            let created_raw = val_as_string(row.get("created_at"));
            let created_at = normalize_timestamp(created_raw.as_deref(), &now_str);
            ensure_meeting_row_exists(tx, &mut valid_meetings, &meeting_id, &created_at)?;

            let counter = seq_by_meeting.entry(meeting_id.clone()).or_insert(0);
            let seq = val_as_i64(row.get("seq")).unwrap_or(*counter);
            *counter = (*counter).max(seq + 1);

            let channel =
                val_as_non_empty_string(row.get("channel")).unwrap_or_else(|| "mixed".to_owned());
            let start_ms = val_as_i64(row.get("start_ms"))
                .or_else(|| secs_to_ms(row.get("start_s")))
                .unwrap_or(0)
                .max(0);
            let end_ms = val_as_i64(row.get("end_ms"))
                .or_else(|| secs_to_ms(row.get("end_s")))
                .unwrap_or(start_ms)
                .max(start_ms);
            let text = val_as_string(row.get("text")).unwrap_or_default();

            let candidate_speaker = val_as_non_empty_string(row.get("speaker_id"))
                .or_else(|| val_as_non_empty_string(row.get("speaker_participant_id")));
            let speaker_id = candidate_speaker
                .as_ref()
                .filter(|sid| valid_speakers.contains(*sid))
                .cloned();
            let speaker_label = val_as_non_empty_string(row.get("speaker_label")).or_else(|| {
                candidate_speaker
                    .as_deref()
                    .and_then(|sid| speaker_names.get(sid))
                    .cloned()
            });
            let speaker_pinned = val_as_bool_int(row.get("speaker_pinned"), 0);
            let confidence = val_as_f64(row.get("confidence"));

            let mut values: Vec<SqlValue> = Vec::with_capacity(insert_cols.len());
            values.push(SqlValue::Text(id));
            values.push(SqlValue::Text(meeting_id));
            values.push(SqlValue::Integer(seq));
            values.push(SqlValue::Text(channel));
            values.push(SqlValue::Integer(start_ms));
            values.push(SqlValue::Integer(end_ms));
            values.push(SqlValue::Text(text));
            values.push(opt_text(speaker_id));
            values.push(opt_text(speaker_label));
            values.push(SqlValue::Integer(speaker_pinned));
            values.push(opt_real(confidence));
            values.push(SqlValue::Text(created_at));

            for extra in &extra_cols {
                let raw_val = row.get(&extra.name).cloned().unwrap_or(SqlValue::Null);
                if matches!(raw_val, SqlValue::Null) && extra.notnull {
                    values.push(fallback_value_for_extra(extra));
                } else {
                    values.push(raw_val);
                }
            }

            insert_stmt.execute(params_from_iter(values.iter()))?;
        }
    }

    // Dropping `meeting_segments` (with `foreign_keys = OFF`) preserves incoming FKs
    // from `meeting_segment_delivery(segment_id)` while dropping stale Python triggers
    // (`meeting_segments_delivery_ai` and 1-column `meeting_segments_fts_*`).
    tx.execute("DROP TABLE meeting_segments", [])?;
    tx.execute(
        "ALTER TABLE meeting_segments__ow_migrate RENAME TO meeting_segments",
        [],
    )?;

    if has_start_s {
        tx.execute(
            "CREATE INDEX IF NOT EXISTS idx_msegments_time ON meeting_segments (meeting_id, start_s)",
            [],
        )?;
    }

    info!(
        migrated_rows = rows.len(),
        "upgraded legacy meeting_segments table non-destructively"
    );
    Ok(())
}

fn upgrade_meeting_questions(tx: &Transaction<'_>, existing_cols: &[ColumnInfo]) -> DbResult<()> {
    let ow_set: HashSet<&str> = MEETING_QUESTIONS_OW_COLUMNS.iter().copied().collect();
    let extra_cols: Vec<&ColumnInfo> = existing_cols
        .iter()
        .filter(|c| !ow_set.contains(c.name.as_str()))
        .collect();

    let rows = read_all_rows(tx, "meeting_questions", Some("rowid ASC"))?;
    let mut valid_meetings = load_meeting_ids(tx)?;
    let now_str = format_utc(Utc::now());

    let mut ddl_parts: Vec<String> = vec![
        "id TEXT PRIMARY KEY NOT NULL".to_owned(),
        "meeting_id TEXT NOT NULL".to_owned(),
        "question TEXT NOT NULL".to_owned(),
        "status TEXT NOT NULL DEFAULT 'open'".to_owned(),
        "answer_text TEXT".to_owned(),
        "answer_source TEXT".to_owned(),
        "answer_confidence REAL".to_owned(),
        "suggested_answer TEXT".to_owned(),
        "evidence_json TEXT NOT NULL DEFAULT '[]'".to_owned(),
        "asked_at TEXT NOT NULL".to_owned(),
        "resolved_at TEXT".to_owned(),
        "resolved_by TEXT".to_owned(),
    ];
    for extra in &extra_cols {
        ddl_parts.push(extra_column_ddl(extra));
    }
    ddl_parts.push("FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE".to_owned());

    tx.execute("DROP TABLE IF EXISTS meeting_questions__ow_migrate", [])?;
    let create_sql = format!(
        "CREATE TABLE meeting_questions__ow_migrate (\n    {}\n)",
        ddl_parts.join(",\n    ")
    );
    tx.execute(&create_sql, [])?;

    let mut insert_cols: Vec<String> = MEETING_QUESTIONS_OW_COLUMNS
        .iter()
        .map(|c| quote_ident(c))
        .collect();
    for extra in &extra_cols {
        insert_cols.push(quote_ident(&extra.name));
    }
    let placeholders = vec!["?"; insert_cols.len()].join(", ");
    let insert_sql = format!(
        "INSERT INTO meeting_questions__ow_migrate ({}) VALUES ({placeholders})",
        insert_cols.join(", ")
    );

    {
        let mut insert_stmt = tx.prepare(&insert_sql)?;
        for row in &rows {
            let id = val_as_non_empty_string(row.get("id"))
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let Some(meeting_id) = val_as_non_empty_string(row.get("meeting_id")) else {
                continue;
            };
            let asked_raw = val_as_string(row.get("asked_at"));
            let asked_at = normalize_timestamp(asked_raw.as_deref(), &now_str);
            ensure_meeting_row_exists(tx, &mut valid_meetings, &meeting_id, &asked_at)?;

            let question = val_as_non_empty_string(row.get("question"))
                .or_else(|| val_as_non_empty_string(row.get("text")))
                .unwrap_or_default();
            let status =
                val_as_non_empty_string(row.get("status")).unwrap_or_else(|| "open".to_owned());
            let answer_text = val_as_string(row.get("answer_text"));
            let answer_source = val_as_non_empty_string(row.get("answer_source"));
            let answer_confidence = val_as_f64(row.get("answer_confidence"));
            let suggested_answer = val_as_string(row.get("suggested_answer"))
                .or_else(|| val_as_string(row.get("suggested_answer_text")));
            let evidence_json = val_as_non_empty_string(row.get("evidence_json"))
                .unwrap_or_else(|| "[]".to_owned());
            let resolved_raw = val_as_string(row.get("resolved_at"));
            let resolved_at = normalize_opt_timestamp(resolved_raw.as_deref());
            let resolved_by = val_as_non_empty_string(row.get("resolved_by"));

            let mut values: Vec<SqlValue> = Vec::with_capacity(insert_cols.len());
            values.push(SqlValue::Text(id));
            values.push(SqlValue::Text(meeting_id));
            values.push(SqlValue::Text(question));
            values.push(SqlValue::Text(status));
            values.push(opt_text(answer_text));
            values.push(opt_text(answer_source));
            values.push(opt_real(answer_confidence));
            values.push(opt_text(suggested_answer));
            values.push(SqlValue::Text(evidence_json));
            values.push(SqlValue::Text(asked_at));
            values.push(opt_text(resolved_at));
            values.push(opt_text(resolved_by));

            for extra in &extra_cols {
                let raw_val = row.get(&extra.name).cloned().unwrap_or(SqlValue::Null);
                if matches!(raw_val, SqlValue::Null) && extra.notnull {
                    values.push(fallback_value_for_extra(extra));
                } else {
                    values.push(raw_val);
                }
            }

            insert_stmt.execute(params_from_iter(values.iter()))?;
        }
    }

    tx.execute("DROP TABLE meeting_questions", [])?;
    tx.execute(
        "ALTER TABLE meeting_questions__ow_migrate RENAME TO meeting_questions",
        [],
    )?;
    tx.execute(
        "CREATE INDEX IF NOT EXISTS idx_mquestions_meeting ON meeting_questions (meeting_id)",
        [],
    )?;

    info!(
        migrated_rows = rows.len(),
        "upgraded legacy meeting_questions table non-destructively"
    );
    Ok(())
}

fn opt_text(val: Option<String>) -> SqlValue {
    match val {
        Some(s) => SqlValue::Text(s),
        None => SqlValue::Null,
    }
}

fn opt_int(val: Option<i64>) -> SqlValue {
    match val {
        Some(i) => SqlValue::Integer(i),
        None => SqlValue::Null,
    }
}

fn opt_real(val: Option<f64>) -> SqlValue {
    match val {
        Some(f) if f.is_finite() => SqlValue::Real(f),
        _ => SqlValue::Null,
    }
}
