//! Transcription history repository, FTS5 search, `record_annotations`,
//! bulk organization, multi-format exporters, and legacy JSON import.
//!
//! Per `ARCHITECTURE.md`, inserting a history entry does **not** implicitly
//! record dictation statistics — callers must invoke `StatsRepository::record`
//! explicitly.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::connection::Database;
use crate::error::{DbError, DbResult};
use crate::fts::{
    MAX_TITLE_CHARS, count_words, escape_fts5_query, format_utc, has_disallowed_control, parse_utc,
    preview_text, validate_title,
};

mod recordings;
pub use recordings::HistoryClearResult;

/// Allowed `record_kind` values in `record_annotations`.
pub const ANNOTATION_RECORD_KINDS: &[&str] = &["transcription", "meeting", "walkthrough"];
const MAX_SUMMARY_CHARS: usize = 500;
const MAX_NOTES_CHARS: usize = 16_000;
const MAX_AUTHOR_CHARS: usize = 80;
const MAX_TAGS: usize = 20;
const MAX_TAG_CHARS: usize = 64;
const MAX_EXTERNAL_REFS: usize = 10;
const MAX_REF_SYSTEM_CHARS: usize = 64;
const MAX_REF_ID_CHARS: usize = 256;
const MAX_REF_LABEL_CHARS: usize = 120;
const MAX_REF_URL_CHARS: usize = 1024;
const ALLOWED_URL_SCHEMES: &[&str] = &["http", "https", "obsidian", "notion", "linear", "file"];

/// The displayed version. Both source texts remain intact when this changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum TranscriptVersion {
    Original,
    Ai,
}

fn selected_text<'a>(raw: &'a str, cleaned: Option<&'a str>, show_original: bool) -> &'a str {
    cleaned
        .filter(|s| !show_original && !s.trim().is_empty())
        .unwrap_or(raw)
}

/// A persisted transcription history entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub raw_text: String,
    pub cleaned_text: Option<String>,
    #[serde(default)]
    pub show_original: bool,
    pub title: Option<String>,
    pub source: String,
    pub duration_ms: Option<i64>,
    pub word_count: i64,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub language: Option<String>,
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    pub audio_path: Option<String>,
    pub tags: Vec<String>,
    pub starred: bool,
    pub archived: bool,
    pub metadata_json: Option<String>,
}

/// The subset of persisted metadata shown in History. Keep private metadata out of list responses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HistoryDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcription_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_level: Option<String>,
}

/// Store the actual cleanup destination alongside the timing of a completed transcription.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptionDetails {
    pub seconds: f64,
    pub file_size: Option<u64>,
    pub cleanup: Option<ow_core::EventCleanupInfo>,
}

impl TranscriptionDetails {
    #[must_use]
    pub fn into_metadata(self, mut metadata: serde_json::Value) -> String {
        if !metadata.is_object() {
            metadata = serde_json::json!({});
        }
        metadata["transcription_time_s"] = self.seconds.into();
        if let Some(bytes) = self.file_size {
            metadata["file_size"] = bytes.into();
        }
        if let Some(info) = self.cleanup {
            metadata["cleanup_level"] = info.level.into();
            metadata["cleanup_provider"] = info.provider.into();
            metadata["cleanup_model"] = info.model.into();
        }
        metadata.to_string()
    }
}

impl HistoryEntry {
    #[must_use]
    pub fn details(&self) -> Option<HistoryDetails> {
        let metadata: serde_json::Value =
            serde_json::from_str(self.metadata_json.as_deref()?).ok()?;
        let field = |key: &str| {
            metadata
                .get(key)?
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let details = HistoryDetails {
            transcription_ms: metadata["transcription_time_s"]
                .as_f64()
                .or_else(|| metadata["transcription_time"].as_f64())
                .filter(|s| *s >= 0.0)
                .map(|s| (s * 1000.0).round() as u64),
            file_size_bytes: metadata["file_size"].as_u64(),
            cleanup_provider: field("cleanup_provider"),
            cleanup_model: field("cleanup_model"),
            cleanup_level: field("cleanup_level"),
        };
        (details != HistoryDetails::default()).then_some(details)
    }

    /// Python's history label survives profile changes and renames.
    #[must_use]
    pub fn source_name(&self) -> Option<String> {
        let metadata: serde_json::Value =
            serde_json::from_str(self.metadata_json.as_deref()?).ok()?;
        metadata.get("source_name")?.as_str().map(str::to_owned)
    }

    #[must_use]
    pub fn effective_text(&self) -> &str {
        selected_text(
            &self.raw_text,
            self.cleaned_text.as_deref(),
            self.show_original,
        )
    }

    #[must_use]
    pub fn version(&self) -> Option<TranscriptVersion> {
        if self.raw_text.is_empty()
            || self
                .cleaned_text
                .as_deref()
                .is_none_or(|ai| ai.trim().is_empty() || ai == self.raw_text)
        {
            return None;
        }
        Some(if self.show_original {
            TranscriptVersion::Original
        } else {
            TranscriptVersion::Ai
        })
    }

    #[must_use]
    pub fn is_local(&self) -> bool {
        let Some(metadata) = self
            .metadata_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        else {
            return true;
        };
        is_local_entry(
            metadata["origin_device_id"].as_str(),
            metadata["stored_on"].as_str(),
        )
    }

    /// OpenWhisper 100-character preview of the effective transcript.
    #[must_use]
    pub fn preview(&self) -> String {
        preview_text(self.effective_text())
    }
}

/// Input payload for creating a new history entry.
#[derive(Debug, Clone, Default)]
pub struct NewHistoryEntry {
    pub id: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub raw_text: String,
    pub cleaned_text: Option<String>,
    pub show_original: bool,
    pub title: Option<String>,
    pub source: Option<String>,
    pub duration_ms: Option<i64>,
    pub word_count: Option<i64>,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub language: Option<String>,
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    pub audio_path: Option<String>,
    pub tags: Vec<String>,
    pub starred: bool,
    pub archived: bool,
    pub metadata_json: Option<String>,
}

/// Partial update payload for modifying an existing history entry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistoryUpdate {
    pub version: Option<TranscriptVersion>,
    pub raw_text: Option<String>,
    pub cleaned_text: Option<Option<String>>,
    pub title: Option<Option<String>>,
    pub source: Option<String>,
    pub duration_ms: Option<Option<i64>>,
    pub engine: Option<Option<String>>,
    pub model: Option<Option<String>>,
    pub language: Option<Option<String>>,
    pub app_name: Option<Option<String>>,
    pub window_title: Option<Option<String>>,
    pub audio_path: Option<Option<String>>,
    pub tags: Option<Vec<String>>,
    pub starred: Option<bool>,
    pub archived: Option<bool>,
    pub metadata_json: Option<Option<String>>,
    pub transcription_details: Option<TranscriptionDetails>,
}

/// Filter and pagination options for listing or searching history entries.
#[derive(Debug, Clone)]
pub struct HistoryFilter {
    pub source: Option<String>,
    pub tag: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub starred: Option<bool>,
    pub archived: Option<bool>,
    pub has_audio: Option<bool>,
    pub app_name: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for HistoryFilter {
    fn default() -> Self {
        Self {
            source: None,
            tag: None,
            from: None,
            to: None,
            starred: None,
            archived: None,
            has_audio: None,
            app_name: None,
            limit: 50,
            offset: 0,
        }
    }
}

/// Paginated list of history entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    pub entries: Vec<HistoryEntry>,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

/// Full-text search match with BM25 relevance rank and highlighted snippet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySearchHit {
    pub entry: HistoryEntry,
    /// SQLite FTS5 `bm25()` score (more negative = stronger match).
    pub rank: f64,
    /// Highlighted match excerpt with `[` and `]` markers.
    pub snippet: String,
}

/// External reference link attached to a [`RecordAnnotation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ExternalRef {
    pub system: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Structured user or agent metadata attached to a transcription, meeting, or walkthrough.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RecordAnnotation {
    pub record_kind: String,
    pub record_id: String,
    pub summary: Option<String>,
    pub notes: Option<String>,
    pub tags: Vec<String>,
    pub external_refs: Vec<ExternalRef>,
    pub author: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl RecordAnnotation {
    /// A compact indication for History, including tags-only and links-only records.
    pub fn preview(&self) -> String {
        if let Some(text) = self.notes.as_ref().or(self.summary.as_ref()) {
            text.clone()
        } else if !self.tags.is_empty() {
            self.tags.join(", ")
        } else {
            "Agent notes attached".into()
        }
    }
}

/// Sidebar metadata. Note bodies and external targets stay inside the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AnnotationBadge {
    pub summary: Option<String>,
    pub tags: Vec<String>,
    pub author: Option<String>,
    pub link_count: usize,
}

/// A desktop edit preserves the author and links attached by an agent.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum RecordAnnotationEdit {
    Save {
        summary: String,
        notes: String,
        tags: Vec<String>,
    },
    Clear,
}

/// Input payload for creating or updating a [`RecordAnnotation`].
#[derive(Debug, Clone, Default)]
pub struct AnnotationInput {
    pub summary: Option<String>,
    pub notes: Option<String>,
    pub tags: Vec<String>,
    pub external_refs: Vec<ExternalRef>,
    pub author: Option<String>,
}

/// Supported history export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Txt,
    Markdown,
    Json,
    Csv,
    Srt,
    Vtt,
}

/// Formatting options for history exports.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub include_raw: bool,
    pub include_cleaned: bool,
    pub include_metadata: bool,
    /// Fallback duration in milliseconds for SRT/VTT entries lacking `duration_ms`.
    pub default_cue_duration_ms: i64,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            include_raw: true,
            include_cleaned: true,
            include_metadata: true,
            default_cue_duration_ms: 4_000,
        }
    }
}

/// Summary returned by legacy `transcription_history.json` import.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyImportReport {
    pub imported: usize,
    pub updated: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
    pub backup_path: Option<String>,
}

/// Options controlling legacy JSON import behavior.
#[derive(Debug, Clone)]
pub struct LegacyImportOptions {
    /// When `true`, existing rows with the same ID are updated; when `false`, they are skipped.
    pub overwrite_existing: bool,
    /// When importing from a file path, rename the source file to `<path>.bak` on success.
    pub rename_to_bak: bool,
}

impl Default for LegacyImportOptions {
    fn default() -> Self {
        Self {
            overwrite_existing: false,
            rename_to_bak: true,
        }
    }
}

/// Repository for transcription history, FTS5 search, annotations, bulk ops, and export/import.
#[derive(Debug, Clone)]
pub struct HistoryRepository {
    db: Database,
}

const SELECT_HISTORY_COLUMNS: &str = r#"
    h.id, h.created_at, h.updated_at, h.raw_text, h.cleaned_text, h.title,
    h.source, h.duration_ms, h.word_count, h.engine, h.model, h.language,
    h.app_name, h.window_title, h.audio_path, h.tags_json, h.starred,
    h.archived, h.metadata_json, h.show_original
"#;

impl HistoryRepository {
    /// Construct a repository backed by `db`.
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Insert a new transcription history entry.
    ///
    /// Does **not** implicitly write to `dictation_stats`.
    pub fn insert(&self, input: NewHistoryEntry) -> DbResult<HistoryEntry> {
        self.insert_with_guide(input, None)
    }

    /// The same W number opens the guide in the Library and the words in History.
    pub fn insert_walkthrough(
        &self,
        guide_id: &str,
        mut input: NewHistoryEntry,
    ) -> DbResult<HistoryEntry> {
        input.source = Some("walkthrough".into());
        self.insert_with_guide(input, Some(guide_id))
    }

    fn insert_with_guide(
        &self,
        input: NewHistoryEntry,
        guide_id: Option<&str>,
    ) -> DbResult<HistoryEntry> {
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let now = Utc::now();
        let created_at = input.created_at.unwrap_or(now);
        let updated_at = now;

        let title = match input.title {
            Some(t) if !t.trim().is_empty() => Some(validate_title(&t)?),
            _ => None,
        };
        let source = input
            .source
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "dictation".to_owned());
        let tags = normalize_tags_list(&input.tags)?;
        let tags_json = serde_json::to_string(&tags)?;
        let tags_text = tags.join(" ");
        let word_count = input.word_count.unwrap_or_else(|| {
            count_words(selected_text(
                &input.raw_text,
                input.cleaned_text.as_deref(),
                input.show_original,
            ))
        });

        let created_str = format_utc(created_at);
        let updated_str = format_utc(updated_at);

        let entry = HistoryEntry {
            id: id.clone(),
            created_at,
            updated_at,
            raw_text: input.raw_text,
            cleaned_text: input.cleaned_text,
            show_original: input.show_original,
            title,
            source,
            duration_ms: input.duration_ms,
            word_count,
            engine: input.engine,
            model: input.model,
            language: input.language,
            app_name: input.app_name,
            window_title: input.window_title,
            audio_path: input.audio_path,
            tags: tags.clone(),
            starred: input.starred,
            archived: input.archived,
            metadata_json: input.metadata_json,
        };

        self.db.with_tx(|tx| {
            tx.execute(
                r#"
                INSERT INTO transcription_history (
                    id, created_at, updated_at, raw_text, cleaned_text, title,
                    source, duration_ms, word_count, engine, model, language,
                    app_name, window_title, audio_path, tags_json, tags_text,
                    starred, archived, metadata_json, show_original
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?10, ?11, ?12,
                    ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21
                )
                "#,
                params![
                    entry.id,
                    created_str,
                    updated_str,
                    entry.raw_text,
                    entry.cleaned_text,
                    entry.title,
                    entry.source,
                    entry.duration_ms,
                    entry.word_count,
                    entry.engine,
                    entry.model,
                    entry.language,
                    entry.app_name,
                    entry.window_title,
                    entry.audio_path,
                    tags_json,
                    tags_text,
                    i64::from(entry.starred),
                    i64::from(entry.archived),
                    entry.metadata_json,
                    entry.show_original,
                ],
            )?;

            if let Some(guide) = guide_id {
                tx.execute(
                    "UPDATE record_refs AS h SET prefix='W', number=g.number
                     FROM record_refs AS g WHERE h.record_kind='transcription' AND h.record_id=?1
                     AND g.record_kind='walkthrough' AND g.record_id=?2",
                    params![entry.id, guide],
                )?;
            }
            sync_entry_tags(tx, &entry.id, &tags)?;
            Ok(())
        })?;

        Ok(entry)
    }

    /// Check for a saved ID without loading its transcript or local metadata.
    pub fn contains_id(&self, id: &str) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM transcription_history WHERE id = ?1)",
                params![id],
                |row| row.get(0),
            )
            .map_err(DbError::from)
        })
    }

    /// Fetch a single history entry by ID.
    pub fn get(&self, id: &str) -> DbResult<Option<HistoryEntry>> {
        self.get_by_origin(id, crate::OriginFilter::LocalOnly)
    }

    pub fn get_by_origin(
        &self,
        id: &str,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Option<HistoryEntry>> {
        self.db.with_conn(|conn| {
            let mut params = vec![SqlValue::Text(id.to_owned())];
            let mut sql = format!(
                "SELECT {SELECT_HISTORY_COLUMNS} FROM transcription_history h WHERE h.id = ?"
            );
            if let Some(cond) = origin.predicate(conn, "transcription_history", "h", &mut params)? {
                sql.push_str(&format!(" AND {cond}"));
            }
            conn.query_row(&sql, params_from_iter(params.iter()), row_to_history_entry)
                .optional()
                .map_err(DbError::from)
        })
    }

    /// Find a live take among the 50 most recent local records, as in Python.
    /// Keep this lookup off the paginated list path. The tray needs no total
    /// count, and only the winning row should load potentially long transcripts.
    pub(crate) fn latest_live_take(&self) -> DbResult<Option<HistoryEntry>> {
        self.db.with_conn(|conn| {
            let local = crate::OriginFilter::LocalOnly
                .predicate(conn, "transcription_history", "r", &mut Vec::new())?
                .unwrap_or_else(|| "1".to_owned());
            let sql = format!(
                "SELECT {SELECT_HISTORY_COLUMNS} FROM transcription_history h
                 WHERE h.id = (
                     SELECT id FROM (
                         SELECT r.id, r.source, r.model FROM transcription_history r
                         WHERE {local} ORDER BY r.created_at DESC, r.id DESC LIMIT 50
                     )
                     WHERE source = 'dictation' AND coalesce(model, '') <> 'scratchpad'
                     LIMIT 1
                 )"
            );
            conn.query_row(&sql, [], row_to_history_entry)
                .optional()
                .map_err(DbError::from)
        })
    }

    /// Update fields on an existing history entry and return the updated record.
    pub fn update(&self, id: &str, changes: HistoryUpdate) -> DbResult<HistoryEntry> {
        self.update_entry(id, changes, false)
    }

    /// A slow retry may finish after the row was deleted or replaced.
    pub fn complete_failed_recording(
        &self,
        id: &str,
        changes: HistoryUpdate,
    ) -> DbResult<HistoryEntry> {
        self.update_entry(id, changes, true)
    }

    fn update_entry(
        &self,
        id: &str,
        changes: HistoryUpdate,
        retry: bool,
    ) -> DbResult<HistoryEntry> {
        self.db.with_tx(|tx| {
            let mut sql = format!(
                "SELECT {SELECT_HISTORY_COLUMNS} FROM transcription_history h WHERE h.id = ?1"
            );
            if retry {
                sql.push_str(" AND h.source = 'failed_recording'");
            }
            if (retry || changes.version.is_some())
                && let Some(local) = crate::OriginFilter::LocalOnly.predicate(tx, "transcription_history", "h", &mut Vec::new())?
            {
                sql.push_str(&format!(" AND {local}"));
            }
            let mut entry = tx
                .query_row(&sql, params![id], row_to_history_entry)
                .optional()?
                .ok_or_else(|| DbError::NotFound {
                    kind: "history_entry",
                    id: id.to_owned(),
                })?;

            if retry {
                recordings::finish_retry(tx, &mut entry)?;
            }
            if let Some(version) = changes.version {
                if !entry.is_local() || entry.version().is_none() {
                    return Err(DbError::Validation(
                        "Only local entries with two versions can be switched.".into(),
                    ));
                }
                let show_original = version == TranscriptVersion::Original;
                // A version-only edit never needs to rewrite or re-index either transcript.
                if changes == (HistoryUpdate { version: Some(version), ..Default::default() }) {
                    if show_original != entry.show_original {
                        entry.show_original = show_original;
                        entry.word_count = count_words(entry.effective_text());
                        entry.updated_at = Utc::now();
                        tx.execute(
                            "UPDATE transcription_history SET show_original = ?1, word_count = ?2, updated_at = ?3 WHERE id = ?4",
                            params![show_original, entry.word_count, format_utc(entry.updated_at), id],
                        )?;
                    }
                    return Ok(entry);
                }
                entry.show_original = show_original;
            }
            if changes.raw_text.is_some() || changes.cleaned_text.is_some() {
                entry.show_original = false;
            }
            if let Some(raw_text) = changes.raw_text {
                entry.raw_text = raw_text;
            }
            if let Some(cleaned_text) = changes.cleaned_text {
                entry.cleaned_text = cleaned_text;
            }
            if let Some(title_opt) = changes.title {
                entry.title = match title_opt {
                    Some(t) if !t.trim().is_empty() => Some(validate_title(&t)?),
                    _ => None,
                };
            }
            if let Some(source) = changes.source {
                let s = source.trim();
                if s.is_empty() {
                    return Err(DbError::Validation("source must not be empty".to_owned()));
                }
                entry.source = s.to_owned();
            }
            if let Some(duration_ms) = changes.duration_ms {
                entry.duration_ms = duration_ms;
            }
            if let Some(engine) = changes.engine {
                entry.engine = engine;
            }
            if let Some(model) = changes.model {
                entry.model = model;
            }
            if let Some(language) = changes.language {
                entry.language = language;
            }
            if let Some(app_name) = changes.app_name {
                entry.app_name = app_name;
            }
            if let Some(window_title) = changes.window_title {
                entry.window_title = window_title;
            }
            if let Some(audio_path) = changes.audio_path {
                entry.audio_path = audio_path;
            }
            if let Some(tags) = changes.tags {
                entry.tags = normalize_tags_list(&tags)?;
            }
            if let Some(starred) = changes.starred {
                entry.starred = starred;
            }
            if let Some(archived) = changes.archived {
                entry.archived = archived;
            }
            if let Some(metadata_json) = changes.metadata_json {
                entry.metadata_json = metadata_json;
            }
            if let Some(details) = changes.transcription_details {
                let metadata = entry.metadata_json.as_deref()
                    .map(serde_json::from_str::<serde_json::Value>)
                    .transpose()?
                    .unwrap_or_default();
                entry.metadata_json = Some(details.into_metadata(metadata));
            }

            entry.word_count = count_words(entry.effective_text());
            entry.updated_at = Utc::now();

            let tags_json = serde_json::to_string(&entry.tags)?;
            let tags_text = entry.tags.join(" ");
            let updated_str = format_utc(entry.updated_at);

            tx.execute(
                r#"
                UPDATE transcription_history
                SET updated_at = ?1,
                    raw_text = ?2,
                    cleaned_text = ?3,
                    title = ?4,
                    source = ?5,
                    duration_ms = ?6,
                    word_count = ?7,
                    engine = ?8,
                    model = ?9,
                    language = ?10,
                    app_name = ?11,
                    window_title = ?12,
                    audio_path = ?13,
                    tags_json = ?14,
                    tags_text = ?15,
                    starred = ?16,
                    archived = ?17,
                    metadata_json = ?18, show_original = ?19
                WHERE id = ?20
                "#,
                params![
                    updated_str,
                    entry.raw_text,
                    entry.cleaned_text,
                    entry.title,
                    entry.source,
                    entry.duration_ms,
                    entry.word_count,
                    entry.engine,
                    entry.model,
                    entry.language,
                    entry.app_name,
                    entry.window_title,
                    entry.audio_path,
                    tags_json,
                    tags_text,
                    i64::from(entry.starred),
                    i64::from(entry.archived),
                    entry.metadata_json,
                    entry.show_original,
                    entry.id,
                ],
            )?;

            sync_entry_tags(tx, &entry.id, &entry.tags)?;
            Ok(entry)
        })
    }

    /// Retitle a history entry with OpenWhisper's title validation contract.
    pub fn retitle(&self, id: &str, title: &str) -> DbResult<HistoryEntry> {
        let validated = validate_title(title)?;
        self.update(
            id,
            HistoryUpdate {
                title: Some(Some(validated)),
                ..Default::default()
            },
        )
    }

    /// Delete a single history entry and its annotation (if any).
    /// Returns `true` if the entry existed and was deleted.
    pub fn delete(&self, id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            tx.execute(
                "DELETE FROM record_annotations WHERE record_kind = 'transcription' AND record_id = ?1",
                params![id],
            )?;
            let affected =
                tx.execute("DELETE FROM transcription_history WHERE id = ?1", params![id])?;
            Ok(affected > 0)
        })
    }

    /// Only delete app-owned WAVs. An imported record may point at arbitrary
    /// external media or share its recording with another entry.
    pub fn remove_unreferenced_recording(&self, root: &Path, path: &Path) -> DbResult<()> {
        if path.parent() != Some(root)
            || !path
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|name| name.starts_with("recording_") && name.ends_with(".wav"))
        {
            return Ok(());
        }
        self.db.with_conn(|conn| {
            let referenced: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM transcription_history WHERE audio_path=?1)",
                [path.to_string_lossy()],
                |r| r.get(0),
            )?;
            if !referenced && path.try_exists()? {
                std::fs::remove_file(path)?;
            }
            Ok(())
        })
    }

    /// Count failed recordings toward the cap but preserve them until retried or discarded.
    pub fn enforce_retention(
        &self,
        root: &Path,
        audio: &ow_core::settings::AudioSettings,
    ) -> DbResult<()> {
        use ow_core::RecordingRetentionMode;
        let (count, bytes) = match audio.recording_retention_mode {
            RecordingRetentionMode::KeepAll => return Ok(()),
            RecordingRetentionMode::Custom => {
                (Some(i64::from(audio.max_saved_recordings.max(1))), None)
            }
            RecordingRetentionMode::SizeLimit => (
                None,
                Some(i64::from(audio.max_saved_recordings_mb.max(1)) * 1024 * 1024),
            ),
        };
        let (recordings,protected) = self.db.with_conn(|conn| {
            let mut query = conn.prepare("SELECT audio_path,source FROM transcription_history
                WHERE audio_path IS NOT NULL AND source IN ('dictation','command','action','walkthrough','failed_recording')
                ORDER BY (source='failed_recording') DESC,created_at DESC,rowid DESC")?;
            let mut seen = HashSet::new();
            let mut recordings = Vec::new();
            let mut protected = HashSet::new();
            for item in query.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))? {
                let (name,source) = item?;
                if source=="failed_recording" {protected.insert(name.clone());}
                let path = Path::new(&name);
                if path.parent() == Some(root) && path.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.starts_with("recording_") && n.ends_with(".wav"))
                    && seen.insert(name.clone()) && let Ok(meta) = path.symlink_metadata() && meta.is_file() {
                    recordings.push((name,meta.len()));
                }
            }
            Ok((recordings,protected))
        })?;
        for path in recordings_over_limit(&recordings, count, bytes) {
            if protected.contains(&path) {
                continue;
            }
            self.db.with_conn(|conn| {
                conn.execute("UPDATE transcription_history SET audio_path=NULL WHERE audio_path=?1 AND source IN ('dictation','command','action','walkthrough')", [&path])?;
                Ok(())
            })?;
            self.remove_unreferenced_recording(root, Path::new(&path))?;
        }
        Ok(())
    }

    /// List history entries with filtering and offset/limit pagination (newest first).
    pub fn list(&self, filter: &HistoryFilter) -> DbResult<HistoryPage> {
        self.list_by_origin(filter, crate::OriginFilter::LocalOnly)
    }

    /// Read the whole export in one SQLite snapshot. Paging by offset can
    /// repeat or skip entries if another recording finishes between pages.
    pub fn export_snapshot(
        &self,
        origin: crate::OriginFilter<'_>,
        include_archived: bool,
    ) -> DbResult<Vec<HistoryEntry>> {
        self.db.with_read(|conn| {
            let filter = HistoryFilter {
                archived: (!include_archived).then_some(false),
                ..Default::default()
            };
            let (clause, params) = build_filter_clause(conn, &filter, origin)?;
            let mut stmt = conn.prepare(&format!(
                "SELECT {SELECT_HISTORY_COLUMNS} FROM transcription_history h
                 {clause} ORDER BY h.created_at DESC, h.id DESC"
            ))?;
            let rows = stmt.query_map(params_from_iter(params.iter()), row_to_history_entry)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn list_by_origin(
        &self,
        filter: &HistoryFilter,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<HistoryPage> {
        self.list_matching(filter, origin, "")
    }

    /// Python's sidebar searches literal substrings before limiting the result,
    /// including the name of the computer the record was kept for.
    pub fn list_matching(
        &self,
        filter: &HistoryFilter,
        origin: crate::OriginFilter<'_>,
        search: &str,
    ) -> DbResult<HistoryPage> {
        self.db.with_read(|conn| {
            let (mut where_clause, mut params) = build_filter_clause(conn, filter, origin)?;
            if !search.trim().is_empty(){
                let needle=format!("%{}%",escape_sql_like(search.trim()));
                where_clause.push_str(if where_clause.is_empty() {" WHERE ("} else {" AND ("});
                let fields=["h.raw_text","h.cleaned_text","h.created_at","h.source","h.title","h.app_name","h.tags_text",
                    "CASE WHEN json_valid(h.metadata_json) THEN json_extract(h.metadata_json,'$.source_name') END",
                    "CASE WHEN json_valid(h.metadata_json) THEN json_extract(h.metadata_json,'$.origin_device_name') END"];
                let matches=fields.iter().map(|field|{
                    params.push(SqlValue::Text(needle.clone()));
                    format!("{field} LIKE ? ESCAPE '\\'")
                }).collect::<Vec<_>>().join(" OR ");
                where_clause.push_str(&matches);
                // Match only local annotation summaries and tags. Filtering at
                // this stage lets older matches appear on the first page.
                let local = crate::OriginFilter::LocalOnly
                    .predicate(conn, "transcription_history", "h", &mut params)?
                    .expect("local filter always has a predicate");
                where_clause.push_str(&format!(
                    " OR ({local} AND (
                        h.id IN (SELECT record_id FROM record_annotations
                            WHERE record_kind = 'transcription'
                              AND (summary LIKE ? ESCAPE '\\'
                                OR EXISTS (SELECT 1 FROM json_each(
                                    CASE WHEN json_valid(tags_json) THEN tags_json ELSE '[]' END
                                ) WHERE value LIKE ? ESCAPE '\\')))
                        OR h.id IN (SELECT record_id FROM record_refs
                            WHERE record_kind = 'transcription'
                              AND (printf('%s-%03d', prefix, number) LIKE ? ESCAPE '\\'
                                   OR printf('%s-%03d', prefix, number) = ?))
                    ))"
                ));
                params.extend([
                    SqlValue::Text(needle.clone()),
                    SqlValue::Text(needle.clone()),
                    SqlValue::Text(needle),
                    crate::refs::transcription_reference(search).map_or(SqlValue::Null, SqlValue::Text),
                ]);
                where_clause.push(')');
            }
            let count_sql = format!("SELECT COUNT(*) FROM transcription_history h {where_clause}");
            let total: i64 =
                conn.query_row(&count_sql, params_from_iter(params.iter()), |row| {
                    row.get(0)
                })?;

            let mut list_params = params;
            let limit = filter.limit.min(10_000);
            let offset = filter.offset;
            list_params.push(SqlValue::Integer(limit as i64));
            list_params.push(SqlValue::Integer(offset as i64));

            let sql = format!(
                "SELECT {SELECT_HISTORY_COLUMNS} FROM transcription_history h \
                 {where_clause} \
                 ORDER BY h.created_at DESC, h.id DESC \
                 LIMIT ? OFFSET ?"
            );

            let mut stmt = conn.prepare(&sql)?;
            let rows =
                stmt.query_map(params_from_iter(list_params.iter()), row_to_history_entry)?;
            let mut entries = Vec::new();
            for row in rows {
                entries.push(row?);
            }

            let total_usize = usize::try_from(total.max(0)).unwrap_or(0);
            let has_more = offset.saturating_add(entries.len()) < total_usize;

            Ok(HistoryPage {
                entries,
                total: total_usize,
                limit,
                offset,
                has_more,
            })
        })
    }

    /// Full-text FTS5 search across history entries (`raw_text`, `cleaned_text`,
    /// `title`, `app_name`, `window_title`, `tags`) with BM25 ranking, snippets,
    /// safe query escaping, and optional metadata filters.
    pub fn search(
        &self,
        query: &str,
        filter: &HistoryFilter,
        prefix_last: bool,
    ) -> DbResult<Vec<HistorySearchHit>> {
        self.search_by_origin(query, filter, prefix_last, crate::OriginFilter::LocalOnly)
    }

    pub fn search_by_origin(
        &self,
        query: &str,
        filter: &HistoryFilter,
        prefix_last: bool,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Vec<HistorySearchHit>> {
        let Some(escaped) = escape_fts5_query(query, prefix_last) else {
            return Ok(Vec::new());
        };

        self.db.with_read(|conn| {
            let (where_clause, mut params) = build_filter_clause(conn, filter, origin)?;

            // Insert the MATCH parameter first so positional `?` order aligns cleanly.
            let mut all_params = Vec::with_capacity(params.len() + 3);
            all_params.push(SqlValue::Text(escaped));
            all_params.append(&mut params);
            all_params.push(SqlValue::Integer(filter.limit.min(10_000) as i64));
            all_params.push(SqlValue::Integer(filter.offset as i64));

            let extra_conditions = if where_clause.is_empty() {
                String::new()
            } else {
                // `where_clause` starts with "WHERE ", replace with "AND "
                format!("AND {}", &where_clause["WHERE ".len()..])
            };

            let sql = format!(
                "SELECT {SELECT_HISTORY_COLUMNS}, \
                        bm25(transcription_history_fts, 1.0, 1.2, 2.0, 0.8, 0.5, 1.5) AS rank, \
                        snippet(transcription_history_fts, -1, '[', ']', '...', 16) AS excerpt \
                 FROM transcription_history_fts \
                 JOIN transcription_history h ON h.rowid = transcription_history_fts.rowid \
                 WHERE transcription_history_fts MATCH ? \
                 {extra_conditions} \
                 ORDER BY rank ASC, h.created_at DESC \
                 LIMIT ? OFFSET ?"
            );

            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(all_params.iter()), |row| {
                let entry = row_to_history_entry(row)?;
                let rank: f64 = row.get("rank")?;
                let snippet: String = row.get("excerpt")?;
                Ok(HistorySearchHit {
                    entry,
                    rank,
                    snippet,
                })
            })?;

            let mut hits = Vec::new();
            for row in rows {
                hits.push(row?);
            }
            Ok(hits)
        })
    }

    /// Delete multiple history entries (and their annotations) in a single transaction.
    /// Returns the number of deleted entries.
    pub fn bulk_delete(&self, ids: &[&str]) -> DbResult<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        self.db.with_tx(|tx| {
            let mut deleted = 0usize;
            for id in ids {
                tx.execute(
                    "DELETE FROM record_annotations WHERE record_kind = 'transcription' AND record_id = ?1",
                    params![id],
                )?;
                deleted += tx.execute(
                    "DELETE FROM transcription_history WHERE id = ?1",
                    params![id],
                )?;
            }
            Ok(deleted)
        })
    }

    /// Set the `starred` flag on multiple entries in a single transaction.
    pub fn bulk_set_starred(&self, ids: &[&str], starred: bool) -> DbResult<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = format_utc(Utc::now());
        self.db.with_tx(|tx| {
            let mut updated = 0usize;
            for id in ids {
                updated += tx.execute(
                    "UPDATE transcription_history SET starred = ?1, updated_at = ?2 WHERE id = ?3",
                    params![i64::from(starred), now, id],
                )?;
            }
            Ok(updated)
        })
    }

    /// Set the `archived` flag on multiple entries in a single transaction.
    pub fn bulk_set_archived(&self, ids: &[&str], archived: bool) -> DbResult<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = format_utc(Utc::now());
        self.db.with_tx(|tx| {
            let mut updated = 0usize;
            for id in ids {
                updated += tx.execute(
                    "UPDATE transcription_history SET archived = ?1, updated_at = ?2 WHERE id = ?3",
                    params![i64::from(archived), now, id],
                )?;
            }
            Ok(updated)
        })
    }

    /// Add a tag to multiple history entries (deduplicated case-insensitively).
    pub fn bulk_add_tag(&self, ids: &[&str], raw_tag: &str) -> DbResult<usize> {
        let normalized = normalize_tags_list(&[raw_tag.to_owned()])?;
        let Some(tag) = normalized.into_iter().next() else {
            return Err(DbError::Validation("tag must not be blank".to_owned()));
        };
        if ids.is_empty() {
            return Ok(0);
        }

        let tag_lower = tag.to_lowercase();
        let now = format_utc(Utc::now());
        self.db.with_tx(|tx| {
            let mut touched = 0usize;
            for id in ids {
                let tags_json: Option<String> = tx
                    .query_row(
                        "SELECT tags_json FROM transcription_history WHERE id = ?1",
                        params![id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(existing_json) = tags_json else {
                    continue;
                };
                let mut tags = parse_tags_json(&existing_json);
                if !tags.iter().any(|t| t.to_lowercase() == tag_lower) {
                    if tags.len() >= MAX_TAGS {
                        return Err(DbError::Validation(format!(
                            "at most {MAX_TAGS} tags are allowed per entry"
                        )));
                    }
                    tags.push(tag.clone());
                    let new_json = serde_json::to_string(&tags)?;
                    let new_text = tags.join(" ");
                    tx.execute(
                        "UPDATE transcription_history SET tags_json = ?1, tags_text = ?2, updated_at = ?3 WHERE id = ?4",
                        params![new_json, new_text, now, id],
                    )?;
                    sync_entry_tags(tx, id, &tags)?;
                    touched += 1;
                }
            }
            Ok(touched)
        })
    }

    /// Remove a tag (case-insensitively) from multiple history entries.
    pub fn bulk_remove_tag(&self, ids: &[&str], raw_tag: &str) -> DbResult<usize> {
        let tag_lower = raw_tag.trim().trim_start_matches('#').to_lowercase();
        if tag_lower.is_empty() || ids.is_empty() {
            return Ok(0);
        }
        let now = format_utc(Utc::now());
        self.db.with_tx(|tx| {
            let mut touched = 0usize;
            for id in ids {
                let tags_json: Option<String> = tx
                    .query_row(
                        "SELECT tags_json FROM transcription_history WHERE id = ?1",
                        params![id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(existing_json) = tags_json else {
                    continue;
                };
                let mut tags = parse_tags_json(&existing_json);
                let orig_len = tags.len();
                tags.retain(|t| t.to_lowercase() != tag_lower);
                if tags.len() != orig_len {
                    let new_json = serde_json::to_string(&tags)?;
                    let new_text = tags.join(" ");
                    tx.execute(
                        "UPDATE transcription_history SET tags_json = ?1, tags_text = ?2, updated_at = ?3 WHERE id = ?4",
                        params![new_json, new_text, now, id],
                    )?;
                    sync_entry_tags(tx, id, &tags)?;
                    touched += 1;
                }
            }
            Ok(touched)
        })
    }

    /// Clear all history entries (and transcription annotations). Does **not** clear `dictation_stats`.
    pub fn clear_all(&self) -> DbResult<usize> {
        self.db.with_tx(|tx| {
            let local = crate::OriginFilter::LocalOnly
                .predicate(
                    tx,
                    "transcription_history",
                    "transcription_history",
                    &mut Vec::new(),
                )?
                .expect("LocalOnly has a predicate");
            tx.execute(
                &format!(
                    "DELETE FROM record_annotations WHERE record_kind = 'transcription'
                    AND record_id IN (SELECT id FROM transcription_history WHERE {local})"
                ),
                [],
            )?;
            Ok(tx.execute(
                &format!("DELETE FROM transcription_history WHERE {local}"),
                [],
            )?)
        })
    }

    // -------------------------------------------------------------------------
    // Record annotations (`record_annotations`)
    // -------------------------------------------------------------------------

    /// Fetch the annotation attached to `(record_kind, record_id)`.
    pub fn get_annotation(
        &self,
        record_kind: &str,
        record_id: &str,
    ) -> DbResult<Option<RecordAnnotation>> {
        let kind = validate_annotation_kind(record_kind)?;
        let rid = validate_annotation_record_id(record_id)?;
        self.db.with_conn(|conn| {
            conn.query_row(
                r#"
                SELECT record_kind, record_id, summary, notes, tags_json, external_refs_json, author, updated_at
                FROM record_annotations
                WHERE record_kind = ?1 AND record_id = ?2
                "#,
                params![kind, rid],
                row_to_annotation,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Create, replace, or delete (when all content fields are empty) an annotation.
    ///
    /// Matches OpenWhisper's `annotations.py`: returns `Ok(None)` when an all-empty
    /// input cleared/deleted the annotation.
    pub fn save_annotation(
        &self,
        record_kind: &str,
        record_id: &str,
        input: AnnotationInput,
    ) -> DbResult<Option<RecordAnnotation>> {
        let kind = validate_annotation_kind(record_kind)?;
        let rid = validate_annotation_record_id(record_id)?;
        let summary = validate_annotation_summary(input.summary.as_deref())?;
        let notes = validate_annotation_notes(input.notes.as_deref())?;
        let tags = normalize_tags_list(&input.tags)?;
        let external_refs = validate_external_refs(&input.external_refs)?;
        let author = validate_annotation_author(input.author.as_deref())?;

        if summary.is_none() && notes.is_none() && tags.is_empty() && external_refs.is_empty() {
            self.delete_annotation(&kind, &rid)?;
            return Ok(None);
        }

        // Return the same timestamp precision that a subsequent SQLite read exposes.
        let updated_at = chrono::SubsecRound::trunc_subsecs(Utc::now(), 3);
        let updated_str = format_utc(updated_at);
        let tags_json = serde_json::to_string(&tags)?;
        let refs_json = serde_json::to_string(&external_refs)?;

        self.db.with_tx(|tx| {
            tx.execute(
                r#"
                INSERT INTO record_annotations (
                    record_kind, record_id, summary, notes, tags_json, external_refs_json, author, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ON CONFLICT(record_kind, record_id) DO UPDATE SET
                    summary = excluded.summary,
                    notes = excluded.notes,
                    tags_json = excluded.tags_json,
                    external_refs_json = excluded.external_refs_json,
                    author = excluded.author,
                    updated_at = excluded.updated_at
                "#,
                params![
                    kind,
                    rid,
                    summary,
                    notes,
                    tags_json,
                    refs_json,
                    author,
                    updated_str
                ],
            )?;
            Ok(())
        })?;

        Ok(Some(RecordAnnotation {
            record_kind: kind,
            record_id: rid,
            summary,
            notes,
            tags,
            external_refs,
            author,
            updated_at,
        }))
    }

    /// Delete an annotation without touching the underlying record.
    pub fn delete_annotation(&self, record_kind: &str, record_id: &str) -> DbResult<bool> {
        let kind = validate_annotation_kind(record_kind)?;
        let rid = validate_annotation_record_id(record_id)?;
        self.db.with_tx(|tx| {
            let deleted = tx.execute(
                "DELETE FROM record_annotations WHERE record_kind = ?1 AND record_id = ?2",
                params![kind, rid],
            )?;
            Ok(deleted > 0)
        })
    }

    pub fn edit_annotation(
        &self,
        kind: &str,
        id: &str,
        edit: RecordAnnotationEdit,
    ) -> DbResult<Option<RecordAnnotation>> {
        match edit {
            RecordAnnotationEdit::Save {
                summary,
                notes,
                tags,
            } => {
                let previous = self.get_annotation(kind, id)?;
                self.save_annotation(
                    kind,
                    id,
                    AnnotationInput {
                        summary: Some(summary),
                        notes: Some(notes),
                        tags,
                        author: previous
                            .as_ref()
                            .and_then(|a| a.author.clone())
                            .or_else(|| Some("User".into())),
                        external_refs: previous.map(|a| a.external_refs).unwrap_or_default(),
                    },
                )
            }
            RecordAnnotationEdit::Clear => {
                self.delete_annotation(kind, id)?;
                Ok(None)
            }
        }
    }

    /// Fetch the badges for a page with one query. A library can request all
    /// of its badges before matching titles, tags and spoken words together.
    pub fn annotation_badges(
        &self,
        kind: &str,
        ids: Option<&[&str]>,
    ) -> DbResult<HashMap<String, AnnotationBadge>> {
        let kind = validate_annotation_kind(kind)?;
        let ids = ids.map(serde_json::to_string).transpose()?;
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT record_id, summary, tags_json, author,
                    CASE WHEN json_valid(external_refs_json) THEN json_array_length(external_refs_json) ELSE 0 END
                 FROM record_annotations
                 WHERE record_kind = ?1
                   AND (?2 IS NULL OR record_id IN (SELECT value FROM json_each(?2)))",
            )?;
            let rows = stmt.query_map(params![kind, ids], |row| {
                let tags: String = row.get(2)?;
                Ok((
                    row.get(0)?,
                    AnnotationBadge {
                        summary: row.get(1)?,
                        tags: serde_json::from_str(&tags).unwrap_or_default(),
                        author: row.get(3)?,
                        link_count: row.get(4)?,
                    },
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Batch-fetch all annotations for a given `record_kind` (optionally filtered to `record_ids`).
    pub fn list_annotations(
        &self,
        record_kind: &str,
        record_ids: Option<&[&str]>,
    ) -> DbResult<Vec<RecordAnnotation>> {
        let kind = validate_annotation_kind(record_kind)?;
        if let Some(ids) = record_ids
            && ids.is_empty()
        {
            return Ok(Vec::new());
        }

        self.db.with_conn(|conn| {
            let mut sql = String::from(
                "SELECT record_kind, record_id, summary, notes, tags_json, external_refs_json, author, updated_at \
                 FROM record_annotations WHERE record_kind = ?",
            );
            let mut params = vec![SqlValue::Text(kind)];
            if let Some(ids) = record_ids {
                let placeholders = vec!["?"; ids.len()].join(", ");
                sql.push_str(&format!(" AND record_id IN ({placeholders})"));
                for id in ids {
                    params.push(SqlValue::Text((*id).to_owned()));
                }
            }
            sql.push_str(" ORDER BY updated_at DESC");

            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), row_to_annotation)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    // -------------------------------------------------------------------------
    // Legacy `transcription_history.json` import
    // -------------------------------------------------------------------------

    /// Safely import entries from a legacy OpenWhisper `transcription_history.json` file.
    ///
    /// Supports both `{ "entries": [...] }` and a top-level JSON array `[...]`.
    /// Malformed individual entries are recorded in `report.errors` and skipped
    /// rather than aborting valid entries.
    pub fn import_legacy_json_file(
        &self,
        json_path: impl AsRef<Path>,
        options: &LegacyImportOptions,
    ) -> DbResult<LegacyImportReport> {
        let path = json_path.as_ref();
        let content = std::fs::read_to_string(path)?;
        let mut report = self.import_legacy_json_str(&content, options)?;

        if options.rename_to_bak && (report.imported > 0 || report.updated > 0) {
            let mut backup_os = path.as_os_str().to_os_string();
            backup_os.push(".bak");
            let backup_path = Path::new(&backup_os);
            if !backup_path.exists() {
                std::fs::rename(path, backup_path)?;
                report.backup_path = Some(backup_path.to_string_lossy().into_owned());
            }
        }
        Ok(report)
    }

    /// Safely import entries from a legacy `transcription_history.json` payload string.
    pub fn import_legacy_json_str(
        &self,
        json_str: &str,
        options: &LegacyImportOptions,
    ) -> DbResult<LegacyImportReport> {
        let root: serde_json::Value = serde_json::from_str(json_str)?;
        let entries_val = if let Some(arr) = root.as_array() {
            arr
        } else if let Some(obj) = root.as_object() {
            match obj.get("entries") {
                Some(serde_json::Value::Array(arr)) => arr,
                Some(serde_json::Value::Null) | None => {
                    return Ok(LegacyImportReport::default());
                }
                _ => {
                    return Err(DbError::InvalidLegacyJson(
                        "`entries` field must be an array".to_owned(),
                    ));
                }
            }
        } else {
            return Err(DbError::InvalidLegacyJson(
                "root value must be a JSON object or array".to_owned(),
            ));
        };

        let mut report = LegacyImportReport::default();

        self.db.with_tx(|tx| {
            for (idx, item) in entries_val.iter().enumerate() {
                let Some(obj) = item.as_object() else {
                    report.skipped += 1;
                    report
                        .errors
                        .push(format!("entry[{idx}]: expected JSON object"));
                    continue;
                };

                let id = obj
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());

                let text = obj
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let raw_text_field = obj.get("raw_text").or_else(|| obj.get("rawText")).and_then(serde_json::Value::as_str);
                let cleaned_text_field =
                    obj.get("cleaned_text").or_else(|| obj.get("cleanedText")).and_then(serde_json::Value::as_str);

                // Legacy Python entries store the displayed transcript in `text` and optional
                // pre-cleanup text in `raw_text`. Map cleanly into `(raw_text, cleaned_text)`.
                let (raw_text, cleaned_text) = match (raw_text_field, cleaned_text_field) {
                    (Some(raw), Some(cleaned)) => (raw.to_owned(), Some(cleaned.to_owned())),
                    (Some(raw), None) => {
                        let cleaned = if !text.is_empty() && text != raw {
                            Some(text.to_owned())
                        } else {
                            None
                        };
                        (raw.to_owned(), cleaned)
                    }
                    (None, Some(cleaned)) => (text.to_owned(), Some(cleaned.to_owned())),
                    (None, None) => (text.to_owned(), None),
                };

                let created_at = obj
                    .get("timestamp")
                    .or_else(|| obj.get("created_at"))
                    .or_else(|| obj.get("createdAt"))
                    .and_then(serde_json::Value::as_str)
                    .and_then(parse_utc)
                    .unwrap_or_else(Utc::now);

                let model = obj
                    .get("model")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                let engine = obj
                    .get("engine")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                let audio_path = obj
                    .get("audio_file")
                    .or_else(|| obj.get("audio_path"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                let duration_ms = obj
                    .get("duration_ms")
                    .and_then(serde_json::Value::as_i64)
                    .or_else(|| {
                        obj.get("audio_duration")
                            .and_then(serde_json::Value::as_f64)
                            .filter(|v| v.is_finite() && *v >= 0.0)
                            .map(|secs| (secs * 1000.0).round() as i64)
                    });

                let source = obj
                    .get("entry_kind")
                    .or_else(|| obj.get("source"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        let source_name = obj
                            .get("source_name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        if source_name.is_empty() || source_name.starts_with("Quick Record") {
                            "dictation".to_owned()
                        } else {
                            "file".to_owned()
                        }
                    });

                let title = obj
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|t| validate_title(t).ok());

                let language = obj
                    .get("language")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                let app_name = obj
                    .get("app_name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                let window_title = obj
                    .get("window_title")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                let mut extra_meta = serde_json::Map::new();
                for key in [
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
                ] {
                    if let Some(v) = obj.get(key)
                        && !v.is_null()
                    {
                        extra_meta.insert(key.to_owned(), v.clone());
                    }
                }
                let metadata_json = if extra_meta.is_empty() {
                    None
                } else {
                    Some(serde_json::Value::Object(extra_meta).to_string())
                };

                let show_original = !text.is_empty() && text == raw_text && cleaned_text.as_deref().is_some_and(|s| s != text && !s.is_empty());
                let effective = selected_text(&raw_text, cleaned_text.as_deref(), show_original);
                let word_count = count_words(effective);
                let created_str = format_utc(created_at);
                let updated_str = format_utc(Utc::now());

                let exists: bool = tx
                    .query_row(
                        "SELECT 1 FROM transcription_history WHERE id = ?1",
                        params![id],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();

                if exists && !options.overwrite_existing {
                    report.skipped += 1;
                    continue;
                }

                if exists {
                    tx.execute(
                        r#"
                        UPDATE transcription_history
                        SET created_at = ?1, updated_at = ?2, raw_text = ?3, cleaned_text = ?4,
                            title = ?5, source = ?6, duration_ms = ?7, word_count = ?8,
                            engine = ?9, model = ?10, language = ?11, app_name = ?12,
                            window_title = ?13, audio_path = ?14, metadata_json = ?15, show_original = ?16
                        WHERE id = ?17
                        "#,
                        params![
                            created_str,
                            updated_str,
                            raw_text,
                            cleaned_text,
                            title,
                            source,
                            duration_ms,
                            word_count,
                            engine,
                            model,
                            language,
                            app_name,
                            window_title,
                            audio_path,
                            metadata_json,
                            show_original,
                            id,
                        ],
                    )?;
                    report.updated += 1;
                } else {
                    tx.execute(
                        r#"
                        INSERT INTO transcription_history (
                            id, created_at, updated_at, raw_text, cleaned_text, title,
                            source, duration_ms, word_count, engine, model, language,
                            app_name, window_title, audio_path, tags_json, tags_text,
                            starred, archived, metadata_json, show_original
                        ) VALUES (
                            ?1, ?2, ?3, ?4, ?5, ?6,
                            ?7, ?8, ?9, ?10, ?11, ?12,
                            ?13, ?14, ?15, '[]', '',
                            0, 0, ?16, ?17
                        )
                        "#,
                        params![
                            id,
                            created_str,
                            updated_str,
                            raw_text,
                            cleaned_text,
                            title,
                            source,
                            duration_ms,
                            word_count,
                            engine,
                            model,
                            language,
                            app_name,
                            window_title,
                            audio_path,
                            metadata_json,
                            show_original,
                        ],
                    )?;
                    report.imported += 1;
                }
            }
            Ok(())
        })?;

        Ok(report)
    }
}

// =============================================================================
// Exporters (TXT, Markdown, JSON, CSV, SRT, VTT)
// =============================================================================

/// Render a slice of history entries in the requested [`ExportFormat`].
pub fn export_entries(
    entries: &[HistoryEntry],
    format: ExportFormat,
    options: &ExportOptions,
) -> DbResult<String> {
    match format {
        ExportFormat::Txt => Ok(export_txt(entries, options)),
        ExportFormat::Markdown => Ok(export_markdown(entries, options)),
        ExportFormat::Json => export_json(entries),
        ExportFormat::Csv => Ok(export_csv(entries)),
        ExportFormat::Srt => Ok(export_srt(entries, options)),
        ExportFormat::Vtt => Ok(export_vtt(entries, options)),
    }
}

/// Export history entries directly to a file on disk (creating parent directories if needed).
pub fn export_entries_to_file(
    entries: &[HistoryEntry],
    format: ExportFormat,
    options: &ExportOptions,
    dest: impl AsRef<Path>,
) -> DbResult<()> {
    let path = dest.as_ref();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let rendered = export_entries(entries, format, options)?;
    std::fs::write(path, rendered)?;
    Ok(())
}

fn export_txt(entries: &[HistoryEntry], options: &ExportOptions) -> String {
    let separator = format!("\n{}\n\n", "-".repeat(60));
    let docs: Vec<String> = entries
        .iter()
        .map(|entry| {
            let mut lines = Vec::new();
            let stamp = entry.created_at.format("%Y-%m-%d %H:%M:%S UTC");
            let model = entry.model.as_deref().unwrap_or("unknown");
            lines.push(format!("[{stamp}] {model}"));
            if options.include_metadata {
                if let Some(title) = entry.title.as_deref() {
                    lines.push(format!("Title: {title}"));
                }
                lines.push(format!("Source: {}", entry.source));
                if let Some(app) = entry.app_name.as_deref() {
                    lines.push(format!("App: {app}"));
                }
                if !entry.tags.is_empty() {
                    lines.push(format!("Tags: {}", entry.tags.join(", ")));
                }
            }
            if options.include_cleaned {
                let text = entry.effective_text().trim_end();
                if !text.is_empty() {
                    lines.push(text.to_owned());
                }
            }
            if options.include_raw
                && entry.cleaned_text.is_some()
                && !entry.show_original
                && !entry.raw_text.trim().is_empty()
            {
                lines.push(String::new());
                lines.push("Raw:".to_owned());
                lines.push(entry.raw_text.trim_end().to_owned());
            } else if !options.include_cleaned && options.include_raw {
                lines.push(entry.raw_text.trim_end().to_owned());
            }
            format!("{}\n", lines.join("\n").trim_end())
        })
        .collect();
    docs.join(&separator)
}

fn export_markdown(entries: &[HistoryEntry], options: &ExportOptions) -> String {
    let exported_at = Utc::now().format("%Y-%m-%d %H:%M UTC");
    let mut out = format!(
        "# Transcription History Export\n\n{} transcription(s) · exported {}\n\n---\n\n",
        entries.len(),
        exported_at
    );

    let bodies: Vec<String> = entries
        .iter()
        .map(|entry| {
            let mut lines = Vec::new();
            let heading = entry
                .title
                .clone()
                .unwrap_or_else(|| entry.created_at.format("%Y-%m-%d %H:%M:%S UTC").to_string());
            lines.push(format!("## {heading}"));
            lines.push(String::new());

            if options.include_metadata {
                lines.push(format!(
                    "- Timestamp: {}",
                    entry.created_at.format("%Y-%m-%d %H:%M:%S UTC")
                ));
                lines.push(format!(
                    "- Model: {}",
                    entry.model.as_deref().unwrap_or("unknown")
                ));
                if let Some(engine) = entry.engine.as_deref() {
                    lines.push(format!("- Engine: {engine}"));
                }
                lines.push(format!("- Source: {}", entry.source));
                if let Some(lang) = entry.language.as_deref() {
                    lines.push(format!("- Language: {lang}"));
                }
                if let Some(app) = entry.app_name.as_deref() {
                    lines.push(format!("- App: {app}"));
                }
                if let Some(ms) = entry.duration_ms {
                    lines.push(format!("- Duration: {:.1}s", ms as f64 / 1000.0));
                }
                if !entry.tags.is_empty() {
                    lines.push(format!("- Tags: {}", entry.tags.join(", ")));
                }
                lines.push(String::new());
            }

            if options.include_cleaned {
                let text = entry.effective_text().trim();
                if text.is_empty() {
                    lines.push("_Empty transcript_".to_owned());
                } else {
                    lines.push(text.to_owned());
                }
                lines.push(String::new());
            }

            if options.include_raw
                && (!options.include_cleaned || !entry.show_original)
                && !entry.raw_text.trim().is_empty()
            {
                if options.include_cleaned {
                    lines.push("### Raw".to_owned());
                    lines.push(String::new());
                }
                lines.push(entry.raw_text.trim_end().to_owned());
                lines.push(String::new());
            }

            lines.join("\n").trim_end().to_owned()
        })
        .collect();

    out.push_str(&bodies.join("\n\n---\n\n"));
    out.push('\n');
    out
}

#[derive(Serialize)]
struct JsonTranscript<'a> {
    #[serde(flatten)]
    entry: &'a HistoryEntry,
    text: &'a str,
}

#[derive(Serialize)]
struct JsonExportEnvelope<'a> {
    format_version: u32,
    exported_at: String,
    entries: Vec<JsonTranscript<'a>>,
}

fn export_json(entries: &[HistoryEntry]) -> DbResult<String> {
    let envelope = JsonExportEnvelope {
        format_version: 1,
        exported_at: format_utc(Utc::now()),
        entries: entries
            .iter()
            .map(|entry| JsonTranscript {
                entry,
                text: entry.effective_text(),
            })
            .collect(),
    };
    Ok(serde_json::to_string_pretty(&envelope)?)
}

fn export_csv(entries: &[HistoryEntry]) -> String {
    let mut out = String::from(
        "id,created_at,title,source,duration_ms,word_count,engine,model,language,app_name,window_title,starred,archived,tags,raw_text,cleaned_text,text\n",
    );
    for entry in entries {
        let fields = [
            entry.id.as_str(),
            &format_utc(entry.created_at),
            entry.title.as_deref().unwrap_or(""),
            entry.source.as_str(),
            &entry.duration_ms.map(|v| v.to_string()).unwrap_or_default(),
            &entry.word_count.to_string(),
            entry.engine.as_deref().unwrap_or(""),
            entry.model.as_deref().unwrap_or(""),
            entry.language.as_deref().unwrap_or(""),
            entry.app_name.as_deref().unwrap_or(""),
            entry.window_title.as_deref().unwrap_or(""),
            if entry.starred { "true" } else { "false" },
            if entry.archived { "true" } else { "false" },
            &entry.tags.join(";"),
            entry.raw_text.as_str(),
            entry.cleaned_text.as_deref().unwrap_or(""),
            entry.effective_text(),
        ];
        for (idx, field) in fields.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(&csv_escape(field));
        }
        out.push('\n');
    }
    out
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        let escaped = field.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        field.to_owned()
    }
}

fn export_srt(entries: &[HistoryEntry], options: &ExportOptions) -> String {
    let mut out = String::new();
    let mut cursor_ms: i64 = 0;
    let fallback_ms = options.default_cue_duration_ms.max(500);

    for (idx, entry) in entries.iter().enumerate() {
        let dur = entry.duration_ms.filter(|d| *d > 0).unwrap_or(fallback_ms);
        let start = cursor_ms;
        let end = cursor_ms + dur;
        cursor_ms = end;

        let text = if options.include_cleaned {
            entry.effective_text().trim()
        } else {
            entry.raw_text.trim()
        };

        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            idx + 1,
            format_subtitle_time(start, ','),
            format_subtitle_time(end, ','),
            text
        ));
    }
    out
}

fn export_vtt(entries: &[HistoryEntry], options: &ExportOptions) -> String {
    let mut out = String::from("WEBVTT\n\n");
    let mut cursor_ms: i64 = 0;
    let fallback_ms = options.default_cue_duration_ms.max(500);

    for entry in entries {
        let dur = entry.duration_ms.filter(|d| *d > 0).unwrap_or(fallback_ms);
        let start = cursor_ms;
        let end = cursor_ms + dur;
        cursor_ms = end;

        let text = if options.include_cleaned {
            entry.effective_text().trim()
        } else {
            entry.raw_text.trim()
        };

        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_subtitle_time(start, '.'),
            format_subtitle_time(end, '.'),
            text
        ));
    }
    out
}

fn format_subtitle_time(total_ms: i64, millis_sep: char) -> String {
    let clamped = total_ms.max(0);
    let hours = clamped / 3_600_000;
    let minutes = (clamped % 3_600_000) / 60_000;
    let seconds = (clamped % 60_000) / 1_000;
    let millis = clamped % 1_000;
    format!("{hours:02}:{minutes:02}:{seconds:02}{millis_sep}{millis:03}")
}

// =============================================================================
// Internal helpers & validation
// =============================================================================

fn build_filter_clause(
    conn: &rusqlite::Connection,
    filter: &HistoryFilter,
    origin: crate::OriginFilter<'_>,
) -> DbResult<(String, Vec<SqlValue>)> {
    let mut conditions = Vec::new();
    let mut params = Vec::new();

    if let Some(source) = filter.source.as_deref()
        && !source.trim().is_empty()
    {
        conditions.push("h.source = ?".to_owned());
        params.push(SqlValue::Text(source.trim().to_owned()));
    }
    if let Some(tag) = filter.tag.as_deref() {
        let lower = tag.trim().trim_start_matches('#').to_lowercase();
        if !lower.is_empty() {
            conditions.push(
                "EXISTS (SELECT 1 FROM transcription_history_tags t WHERE t.entry_id = h.id AND t.tag_lower = ?)".to_owned(),
            );
            params.push(SqlValue::Text(lower));
        }
    }
    if let Some(from) = filter.from {
        conditions.push("h.created_at >= ?".to_owned());
        params.push(SqlValue::Text(format_utc(from)));
    }
    if let Some(to) = filter.to {
        conditions.push("h.created_at <= ?".to_owned());
        params.push(SqlValue::Text(format_utc(to)));
    }
    if let Some(starred) = filter.starred {
        conditions.push("h.starred = ?".to_owned());
        params.push(SqlValue::Integer(i64::from(starred)));
    }
    if let Some(archived) = filter.archived {
        conditions.push("h.archived = ?".to_owned());
        params.push(SqlValue::Integer(i64::from(archived)));
    }
    if let Some(has_audio) = filter.has_audio {
        if has_audio {
            conditions.push("(h.audio_path IS NOT NULL AND h.audio_path != '')".to_owned());
        } else {
            conditions.push("(h.audio_path IS NULL OR h.audio_path = '')".to_owned());
        }
    }
    if let Some(app_name) = filter.app_name.as_deref()
        && !app_name.trim().is_empty()
    {
        conditions.push("LOWER(h.app_name) = LOWER(?)".to_owned());
        params.push(SqlValue::Text(app_name.trim().to_owned()));
    }

    if let Some(cond) = origin.predicate(conn, "transcription_history", "h", &mut params)? {
        conditions.push(cond);
    }
    Ok(if conditions.is_empty() {
        (String::new(), params)
    } else {
        (format!("WHERE {}", conditions.join(" AND ")), params)
    })
}

fn sync_entry_tags(
    tx: &rusqlite::Transaction<'_>,
    entry_id: &str,
    tags: &[String],
) -> DbResult<()> {
    tx.execute(
        "DELETE FROM transcription_history_tags WHERE entry_id = ?1",
        params![entry_id],
    )?;
    for tag in tags {
        tx.execute(
            "INSERT OR IGNORE INTO transcription_history_tags (entry_id, tag, tag_lower) VALUES (?1, ?2, ?3)",
            params![entry_id, tag, tag.to_lowercase()],
        )?;
    }
    Ok(())
}

fn row_to_history_entry(row: &Row<'_>) -> rusqlite::Result<HistoryEntry> {
    let created_raw: String = row.get(1)?;
    let updated_raw: String = row.get(2)?;
    let tags_json: String = row.get(15)?;
    let starred_int: i64 = row.get(16)?;
    let archived_int: i64 = row.get(17)?;

    Ok(HistoryEntry {
        id: row.get(0)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
        raw_text: row.get(3)?,
        cleaned_text: row.get(4)?,
        title: row.get(5)?,
        source: row.get(6)?,
        duration_ms: row.get(7)?,
        word_count: row.get(8)?,
        engine: row.get(9)?,
        model: row.get(10)?,
        language: row.get(11)?,
        app_name: row.get(12)?,
        window_title: row.get(13)?,
        audio_path: row.get(14)?,
        tags: parse_tags_json(&tags_json),
        starred: starred_int != 0,
        archived: archived_int != 0,
        metadata_json: row.get(18)?,
        show_original: row.get(19)?,
    })
}

fn row_to_annotation(row: &Row<'_>) -> rusqlite::Result<RecordAnnotation> {
    let tags_json: String = row.get(4)?;
    let refs_json: String = row.get(5)?;
    let updated_raw: String = row.get(7)?;
    let external_refs: Vec<ExternalRef> = serde_json::from_str(&refs_json).unwrap_or_default();

    Ok(RecordAnnotation {
        record_kind: row.get(0)?,
        record_id: row.get(1)?,
        summary: row.get(2)?,
        notes: row.get(3)?,
        tags: parse_tags_json(&tags_json),
        external_refs,
        author: row.get(6)?,
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}

fn parse_tags_json(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_tags_list(raw_tags: &[String]) -> DbResult<Vec<String>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in raw_tags {
        let cleaned = collapse_whitespace(raw.trim().trim_start_matches('#'));
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.chars().count() > MAX_TAG_CHARS || has_disallowed_control(&cleaned, false) {
            return Err(DbError::Validation(format!(
                "each tag must be 1-{MAX_TAG_CHARS} characters without control characters"
            )));
        }
        let key = cleaned.to_lowercase();
        if seen.insert(key) {
            out.push(cleaned);
            if out.len() > MAX_TAGS {
                return Err(DbError::Validation(format!(
                    "at most {MAX_TAGS} tags are allowed"
                )));
            }
        }
    }
    Ok(out)
}

fn validate_annotation_kind(kind: &str) -> DbResult<String> {
    if ANNOTATION_RECORD_KINDS.contains(&kind) {
        Ok(kind.to_owned())
    } else {
        Err(DbError::Validation(
            "record_kind must be one of transcription, meeting, or walkthrough".to_owned(),
        ))
    }
}

fn validate_annotation_record_id(record_id: &str) -> DbResult<String> {
    let trimmed = record_id.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_TITLE_CHARS
        || has_disallowed_control(trimmed, false)
        || trimmed.contains(['/', '\\', '?', '#'])
    {
        return Err(DbError::Validation(
            "record_id must be a valid record identifier".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_annotation_summary(value: Option<&str>) -> DbResult<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let cleaned = collapse_whitespace(raw);
    if cleaned.is_empty() {
        return Ok(None);
    }
    if cleaned.chars().count() > MAX_SUMMARY_CHARS || has_disallowed_control(&cleaned, false) {
        return Err(DbError::Validation(format!(
            "summary must be at most {MAX_SUMMARY_CHARS} characters without control characters"
        )));
    }
    Ok(Some(cleaned))
}

fn validate_annotation_notes(value: Option<&str>) -> DbResult<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let cleaned = normalized.trim();
    if cleaned.is_empty() {
        return Ok(None);
    }
    if cleaned.chars().count() > MAX_NOTES_CHARS || has_disallowed_control(cleaned, true) {
        return Err(DbError::Validation(format!(
            "notes must be at most {MAX_NOTES_CHARS} characters without control characters"
        )));
    }
    Ok(Some(cleaned.to_owned()))
}

fn validate_annotation_author(value: Option<&str>) -> DbResult<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let cleaned = collapse_whitespace(raw);
    if cleaned.is_empty() {
        return Ok(None);
    }
    if cleaned.chars().count() > MAX_AUTHOR_CHARS || has_disallowed_control(&cleaned, false) {
        return Err(DbError::Validation(format!(
            "author must be at most {MAX_AUTHOR_CHARS} characters"
        )));
    }
    Ok(Some(cleaned))
}

fn validate_external_refs(refs: &[ExternalRef]) -> DbResult<Vec<ExternalRef>> {
    let mut out: Vec<ExternalRef> = Vec::new();
    for item in refs {
        let system = item.system.trim();
        let ref_id = item.id.trim();
        if system.is_empty()
            || system.chars().count() > MAX_REF_SYSTEM_CHARS
            || has_disallowed_control(system, false)
        {
            return Err(DbError::Validation(format!(
                "external_refs[].system must be 1-{MAX_REF_SYSTEM_CHARS} characters"
            )));
        }
        if ref_id.is_empty()
            || ref_id.chars().count() > MAX_REF_ID_CHARS
            || has_disallowed_control(ref_id, false)
        {
            return Err(DbError::Validation(format!(
                "external_refs[].id must be 1-{MAX_REF_ID_CHARS} characters"
            )));
        }

        let label = match item.label.as_deref().map(str::trim) {
            Some(l) if !l.is_empty() => {
                if l.chars().count() > MAX_REF_LABEL_CHARS || has_disallowed_control(l, false) {
                    return Err(DbError::Validation(format!(
                        "external_refs[].label must be at most {MAX_REF_LABEL_CHARS} characters"
                    )));
                }
                Some(l.to_owned())
            }
            _ => None,
        };

        let url = match item.url.as_deref().map(str::trim) {
            Some(u) if !u.is_empty() => {
                if u.chars().count() > MAX_REF_URL_CHARS || has_disallowed_control(u, false) {
                    return Err(DbError::Validation(format!(
                        "external_refs[].url must be at most {MAX_REF_URL_CHARS} characters"
                    )));
                }
                let scheme = u
                    .split_once(':')
                    .map(|(s, _)| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if !ALLOWED_URL_SCHEMES.contains(&scheme.as_str()) {
                    return Err(DbError::Validation(format!(
                        "external_refs[].url scheme must be one of: {}",
                        ALLOWED_URL_SCHEMES.join(", ")
                    )));
                }
                Some(u.to_owned())
            }
            _ => None,
        };

        let key_sys = system.to_lowercase();
        out.retain(|existing| {
            !(existing.system.to_lowercase() == key_sys && existing.id == ref_id)
        });
        out.push(ExternalRef {
            system: system.to_owned(),
            id: ref_id.to_owned(),
            label,
            url,
        });
        if out.len() > MAX_EXTERNAL_REFS {
            return Err(DbError::Validation(format!(
                "at most {MAX_EXTERNAL_REFS} external_refs are allowed per record"
            )));
        }
    }
    Ok(out)
}

// =============================================================================
// History manager parity helpers (`services/history_manager.py`)
// =============================================================================

/// Version identifier selecting the raw/original transcript.
pub const ORIGINAL_VERSION: &str = "original";
/// Version identifier selecting the AI-cleaned transcript.
pub const AI_VERSION: &str = "ai";

/// Determine the canonical entry kind (`entry_kind` if non-empty, else `"dictation"` when
/// `source_name` starts with `"Quick Record"`, else `"file"`).
#[must_use]
pub fn kind_of(entry_kind: Option<&str>, source_name: Option<&str>) -> String {
    if let Some(kind) = entry_kind.filter(|s| !s.is_empty()) {
        return kind.to_owned();
    }
    if source_name.is_some_and(|s| s.starts_with("Quick Record")) {
        "dictation".to_owned()
    } else {
        "file".to_owned()
    }
}

/// Return the AI-cleaned text when an entry has distinct raw and AI versions, or `None`.
#[must_use]
pub fn ai_text(text: &str, raw_text: Option<&str>, cleaned_text: Option<&str>) -> Option<String> {
    let raw = raw_text.filter(|s| !s.is_empty())?;
    if let Some(cleaned) = cleaned_text.filter(|s| !s.is_empty()) {
        return (cleaned != raw).then(|| cleaned.to_owned());
    }
    (!text.is_empty() && text != raw).then(|| text.to_owned())
}

/// Return the currently active version of a history entry (`"ai"`, `"original"`, or `""`).
#[must_use]
pub fn entry_version(
    text: &str,
    raw_text: Option<&str>,
    cleaned_text: Option<&str>,
) -> &'static str {
    let Some(raw) = raw_text.filter(|s| !s.is_empty()) else {
        return "";
    };
    if ai_text(text, Some(raw), cleaned_text).is_none() {
        return "";
    }
    if text == raw {
        ORIGINAL_VERSION
    } else {
        AI_VERSION
    }
}

/// Returns `true` when an entry belongs locally to this computer (neither `origin_device_id`
/// nor `stored_on` is set).
#[must_use]
pub fn is_local_entry(origin_device_id: Option<&str>, stored_on: Option<&str>) -> bool {
    origin_device_id.unwrap_or("").is_empty() && stored_on.unwrap_or("").is_empty()
}

/// Result of switching a history entry between `"original"` and `"ai"` transcript versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionSwitchOutcome {
    pub text: String,
    pub raw_text: Option<String>,
    pub cleaned_text: Option<String>,
    pub edited: bool,
}

/// Apply OpenWhisper's non-swapping version switch (`"original"` or `"ai"`) to a 3-column
/// `(text, raw_text, cleaned_text)` history row.
///
/// Returns `Err(DbError::Validation)` for unknown version names, `Ok(None)` when the entry is
/// non-local or lacks the requested version, and `Ok(Some(outcome))` otherwise.
pub fn apply_version_switch(
    text: &str,
    raw_text: Option<&str>,
    cleaned_text: Option<&str>,
    is_local: bool,
    version: &str,
) -> DbResult<Option<VersionSwitchOutcome>> {
    if version != ORIGINAL_VERSION && version != AI_VERSION {
        return Err(DbError::Validation(format!(
            "Unknown history entry version: {version}"
        )));
    }
    if !is_local {
        return Ok(None);
    }
    let Some(raw) = raw_text.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };

    if version == ORIGINAL_VERSION {
        let saved_cleaned = cleaned_text
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| (text != raw && !text.is_empty()).then(|| text.to_owned()));
        let edited = text != raw;
        return Ok(Some(VersionSwitchOutcome {
            text: raw.to_owned(),
            raw_text: Some(raw.to_owned()),
            cleaned_text: saved_cleaned,
            edited,
        }));
    }

    // version == "ai"
    let Some(target) = ai_text(text, Some(raw), cleaned_text) else {
        return Ok(None);
    };
    let saved_cleaned = cleaned_text
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| Some(target.clone()));
    let edited = text != target;
    Ok(Some(VersionSwitchOutcome {
        text: target,
        raw_text: Some(raw.to_owned()),
        cleaned_text: saved_cleaned,
        edited,
    }))
}

/// Format a human-readable summary of recording retention limits (`max_recordings`, `max_bytes`).
#[must_use]
pub fn describe_retention(max_recordings: Option<usize>, max_bytes: Option<u64>) -> String {
    let mut parts = Vec::new();
    if let Some(count) = max_recordings {
        let noun = if count == 1 {
            "recording"
        } else {
            "recordings"
        };
        parts.push(format!("{count} {noun}"));
    }
    if let Some(bytes) = max_bytes {
        parts.push(format_binary_bytes(bytes));
    }
    if parts.is_empty() {
        "unlimited".to_owned()
    } else {
        parts.join(", ")
    }
}

fn format_binary_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Given saved recordings ordered newest-first `(filename, size_bytes)`, return the filenames
/// that exceed `max_recordings` and/or `max_bytes`.
///
/// The newest recording (index 0) is always retained by the byte-limit pass even if it alone
/// exceeds `max_bytes`, whereas `max_recordings <= 0` expires all recordings.
#[must_use]
pub fn recordings_over_limit(
    recordings: &[(String, u64)],
    max_recordings: Option<i64>,
    max_bytes: Option<i64>,
) -> Vec<String> {
    if recordings.is_empty() || (max_recordings.is_none() && max_bytes.is_none()) {
        return Vec::new();
    }

    let mut keep = recordings.len();
    if let Some(max_count) = max_recordings {
        keep = if max_count <= 0 {
            0
        } else {
            keep.min(max_count as usize)
        };
    }

    if let Some(byte_cap) = max_bytes {
        let cap = byte_cap.max(0) as u128;
        let mut running = 0u128;
        for (idx, (_, size)) in recordings.iter().take(keep).enumerate() {
            running += u128::from(*size);
            if idx > 0 && running > cap {
                keep = idx;
                break;
            }
        }
    }

    recordings
        .iter()
        .skip(keep)
        .map(|(name, _)| name.clone())
        .collect()
}

/// Escape SQLite `LIKE` wildcard characters (`\`, `%`, `_`) using `\` as the escape character.
#[must_use]
pub fn escape_sql_like(needle: &str) -> String {
    let mut out = String::with_capacity(needle.len());
    for ch in needle.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

impl HistoryRepository {
    /// Case-insensitive substring search matching `services/database.py::search_history_entries`.
    ///
    /// Uses SQLite `LIKE %needle% ESCAPE '\'` (so `%`, `_`, and `\` match literally) across
    /// `raw_text`, `cleaned_text`, `created_at`, `source`, `title`, `app_name`, `window_title`,
    /// and `metadata_json`, ordered newest-first.
    ///
    /// An empty/whitespace query returns newest-first entries; `limit = None` or `Some(0)`
    /// returns all matching entries.
    pub fn search_substring(
        &self,
        query: &str,
        limit: Option<usize>,
    ) -> DbResult<Vec<HistoryEntry>> {
        let needle = query.trim();
        let cap = limit.filter(|&n| n > 0);
        self.db.with_read(|conn| {
            let mut sql = String::from(
                "SELECT id, created_at, updated_at, raw_text, cleaned_text, title, source, \
                        duration_ms, word_count, engine, model, language, app_name, window_title, \
                        audio_path, tags_json, starred, archived, metadata_json, show_original \
                 FROM transcription_history",
            );
            let mut params_vec: Vec<SqlValue> = Vec::new();
            if !needle.is_empty() {
                let pattern = format!("%{}%", escape_sql_like(needle));
                sql.push_str(
                    " WHERE raw_text LIKE ?1 ESCAPE '\\' \
                         OR COALESCE(cleaned_text, '') LIKE ?1 ESCAPE '\\' \
                         OR created_at LIKE ?1 ESCAPE '\\' \
                         OR source LIKE ?1 ESCAPE '\\' \
                         OR COALESCE(title, '') LIKE ?1 ESCAPE '\\' \
                         OR COALESCE(app_name, '') LIKE ?1 ESCAPE '\\' \
                         OR COALESCE(window_title, '') LIKE ?1 ESCAPE '\\' \
                         OR COALESCE(metadata_json, '') LIKE ?1 ESCAPE '\\'",
                );
                params_vec.push(SqlValue::Text(pattern));
            }
            sql.push_str(" ORDER BY created_at DESC, id DESC");
            if let Some(lim) = cap {
                sql.push_str(" LIMIT ?");
                params_vec.push(SqlValue::Integer(lim as i64));
            }
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params_vec.iter()), row_to_history_entry)?;
            let mut entries = Vec::new();
            for row in rows {
                entries.push(row?);
            }
            Ok(entries)
        })
    }
}
