//! Meetings persistence repository (`meetings`, `meeting_speakers`,
//! `meeting_segments`, `meeting_insights`, `meeting_cards`, `meeting_questions`)
//! with FTS5 full-text search across transcripts, notes, insights, and cards.

use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::connection::Database;
use crate::error::{DbError, DbResult};
use crate::fts::{escape_fts5_query, format_utc, parse_utc, validate_title};

mod recovery;
mod semantic;
pub use recovery::PythonChunk;

// =============================================================================
// Domain structs
// =============================================================================

/// A persisted meeting session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Meeting {
    pub id: String,
    pub title: String,
    pub status: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub paused_total_ms: i64,
    pub notes: String,
    pub summary: String,
    pub asr_model: Option<String>,
    pub agent_provider: Option<String>,
    pub agent_model: Option<String>,
    pub spool_dir: Option<String>,
    pub state_json: Option<String>,
    pub tags: Vec<String>,
    pub metadata_json: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating a new meeting session.
#[derive(Debug, Clone, Default)]
pub struct NewMeeting {
    pub id: Option<String>,
    pub title: String,
    pub status: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub notes: String,
    pub summary: String,
    pub asr_model: Option<String>,
    pub agent_provider: Option<String>,
    pub agent_model: Option<String>,
    pub spool_dir: Option<String>,
    pub state_json: Option<String>,
    pub tags: Vec<String>,
    pub metadata_json: Option<String>,
}

/// Partial update for a meeting session.
#[derive(Debug, Clone, Default)]
pub struct MeetingUpdate {
    pub title: Option<String>,
    pub status: Option<String>,
    pub ended_at: Option<Option<DateTime<Utc>>>,
    pub paused_total_ms: Option<i64>,
    pub notes: Option<String>,
    pub summary: Option<String>,
    pub state_json: Option<Option<String>>,
    pub tags: Option<Vec<String>>,
    pub metadata_json: Option<Option<String>>,
}

/// Filtering and pagination options for listing meetings.
#[derive(Debug, Clone)]
pub struct MeetingFilter {
    pub status: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for MeetingFilter {
    fn default() -> Self {
        Self {
            status: None,
            from: None,
            to: None,
            limit: 50,
            offset: 0,
        }
    }
}

/// A labeled speaker / participant in a meeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingSpeaker {
    pub id: String,
    pub meeting_id: String,
    pub speaker_key: String,
    pub display_name: String,
    pub role: String,
    pub is_provisional: bool,
    pub color: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating or updating a speaker label within a meeting.
#[derive(Debug, Clone)]
pub struct UpsertSpeaker {
    pub meeting_id: String,
    pub speaker_key: String,
    pub display_name: String,
    pub role: String,
    pub is_provisional: bool,
    pub color: Option<String>,
}

/// A time-aligned transcript segment belonging to a meeting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingSegment {
    pub id: String,
    pub meeting_id: String,
    pub seq: i64,
    pub channel: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    pub speaker_id: Option<String>,
    pub speaker_label: Option<String>,
    pub speaker_pinned: bool,
    pub confidence: Option<f64>,
    pub created_at: DateTime<Utc>,
}

/// Only the fields changed by a transcript patch. Editing text must not
/// replace a concurrent human speaker assignment.
#[derive(Debug, Clone)]
pub struct SegmentEdit {
    pub id: String,
    pub text: Option<String>,
    pub speaker: Option<SegmentAssignment>,
}

#[derive(Debug, Clone)]
pub struct SegmentAssignment {
    pub key: Option<String>,
    pub label: Option<String>,
    pub pinned: bool,
    pub was_pinned: bool,
}

/// Input for appending a transcript segment.
#[derive(Debug, Clone, Default)]
pub struct NewMeetingSegment {
    pub id: Option<String>,
    pub meeting_id: String,
    pub seq: i64,
    pub channel: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    pub speaker_id: Option<String>,
    pub speaker_label: Option<String>,
    pub speaker_pinned: bool,
    pub confidence: Option<f64>,
}

/// The transcript and its references share a transaction. A final pass
/// must still describe the same draft the recognizer read.
pub enum TranscriptChange<'a> {
    Edit(&'a [SegmentEdit]),
    /// A saved reader draft must still refer to the meeting it was opened on.
    ReaderEdit {
        previous: &'a Meeting,
        edits: &'a [SegmentEdit],
    },
    Replace {
        previous: Vec<NewMeetingSegment>,
        fresh: Vec<NewMeetingSegment>,
    },
}

/// An AI-extracted or user-curated meeting insight (summary, action item, decision, etc.).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingInsight {
    pub id: String,
    pub meeting_id: String,
    pub kind: String,
    pub title: String,
    pub content: String,
    pub status: String,
    pub confidence: Option<f64>,
    pub evidence_json: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating a meeting insight.
#[derive(Debug, Clone, Default)]
pub struct NewMeetingInsight {
    pub id: Option<String>,
    pub meeting_id: String,
    pub kind: String,
    pub title: String,
    pub content: String,
    pub status: Option<String>,
    pub confidence: Option<f64>,
    pub evidence_json: Option<String>,
}

/// A dashboard card item associated with a meeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingCard {
    pub id: String,
    pub meeting_id: String,
    pub card_type: String,
    pub title: String,
    pub body: String,
    pub data_json: Option<String>,
    pub status: String,
    pub author_type: String,
    pub pinned: bool,
    pub revision: i64,
    pub evidence_json: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating or updating a meeting card.
#[derive(Debug, Clone, Default)]
pub struct UpsertMeetingCard {
    pub id: Option<String>,
    pub meeting_id: String,
    pub card_type: String,
    pub title: String,
    pub body: String,
    pub data_json: Option<String>,
    pub status: Option<String>,
    pub author_type: Option<String>,
    pub pinned: bool,
    pub evidence_json: Option<String>,
}

/// An open, resolved, or dismissed question tracked during a meeting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingQuestion {
    pub id: String,
    pub meeting_id: String,
    pub question: String,
    pub status: String,
    pub answer_text: Option<String>,
    pub answer_source: Option<String>,
    pub answer_confidence: Option<f64>,
    pub suggested_answer: Option<String>,
    pub evidence_json: String,
    pub asked_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolved_by: Option<String>,
}

/// Input for creating a meeting question.
#[derive(Debug, Clone, Default)]
pub struct NewMeetingQuestion {
    pub id: Option<String>,
    pub meeting_id: String,
    pub question: String,
    pub suggested_answer: Option<String>,
    pub evidence_json: Option<String>,
    pub asked_at: Option<DateTime<Utc>>,
}

/// Kind of entity matched by a meeting full-text search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingSearchKind {
    Segment,
    MeetingNotes,
    Insight,
    Card,
}

/// A ranked FTS5 search hit across meeting transcripts, notes, insights, or cards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingSearchHit {
    pub kind: MeetingSearchKind,
    pub meeting_id: String,
    pub meeting_title: String,
    pub item_id: String,
    pub speaker_label: Option<String>,
    pub start_ms: Option<i64>,
    pub rank: f64,
    pub snippet: String,
}

/// Options scoping a meeting full-text search.
#[derive(Debug, Clone)]
pub struct MeetingSearchOptions {
    pub meeting_id: Option<String>,
    pub exclude_meeting_id: Option<String>,
    pub limit: usize,
    pub prefix_last: bool,
}

impl Default for MeetingSearchOptions {
    fn default() -> Self {
        Self {
            meeting_id: None,
            exclude_meeting_id: None,
            limit: 50,
            prefix_last: false,
        }
    }
}

// =============================================================================
// Repository implementation
// =============================================================================

/// Data for a Past Meetings card. The desktop gets a short preview, never a
/// full transcript or a state document during search.
pub struct MeetingOverview {
    pub meeting: Meeting,
    pub speakers: usize,
    pub words: i64,
    pub has_insights: bool,
    pub preview_text: String,
    pub content_match: bool,
}

fn contains_visible_text(value: &serde_json::Value, needle: &str) -> bool {
    match value {
        serde_json::Value::String(s) => s.to_lowercase().contains(needle),
        serde_json::Value::Array(items) => items.iter().any(|v| contains_visible_text(v, needle)),
        serde_json::Value::Object(map) => {
            if value["status"] == "removed"
                || matches!(
                    value["data"]["kind"].as_str(),
                    Some("term_correction" | "occurrence_correction")
                )
            {
                return false;
            }
            map.values().any(|v| contains_visible_text(v, needle))
        }
        _ => false,
    }
}

fn meeting_content_match(meeting: &Meeting, state: &serde_json::Value, needle: &str) -> bool {
    [&meeting.status, &meeting.summary, &meeting.notes]
        .iter()
        .any(|s| s.to_lowercase().contains(needle))
        || [
            "topic",
            "rolling_summary",
            "meeting_brief",
            "brief",
            "cards",
            "custom_reports",
            "questions",
            "participants",
        ]
        .iter()
        .any(|key| contains_visible_text(&state[*key], needle))
}

/// Repository for meetings, speakers, segments, insights, cards, questions, and FTS5 search.
#[derive(Debug, Clone)]
pub struct MeetingsRepository {
    db: Database,
}

const SELECT_MEETING_COLUMNS: &str = r#"
    id, title, status, started_at, ended_at, paused_total_ms, notes, summary,
    asr_model, agent_provider, agent_model, spool_dir, state_json, tags_json,
    metadata_json, created_at, updated_at
"#;

fn check_draft(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    expected: &[NewMeetingSegment],
) -> DbResult<()> {
    let stale = || {
        DbError::Validation(
            "The transcript changed during processing. The current transcript was kept.".into(),
        )
    };
    let mut by_id = std::collections::HashMap::with_capacity(expected.len());
    for segment in expected {
        if segment.meeting_id != id
            || by_id
                .insert(segment.id.as_deref().ok_or_else(stale)?, segment)
                .is_some()
        {
            return Err(stale());
        }
    }
    let mut stmt = tx.prepare(
        "SELECT s.id, s.text, s.channel, s.start_ms, s.end_ms, s.speaker_pinned, s.speaker_label, p.speaker_key
         FROM meeting_segments s LEFT JOIN meeting_speakers p ON p.id=s.speaker_id AND p.meeting_id=s.meeting_id
         WHERE s.meeting_id=?1"
    )?;
    let mut rows = stmt.query([id])?;
    while let Some(row) = rows.next()? {
        let line = by_id
            .remove(row.get::<_, String>(0)?.as_str())
            .ok_or_else(stale)?;
        if row.get::<_, String>(1)? != line.text
            || row.get::<_, Option<String>>(2)? != line.channel
            || row.get::<_, i64>(3)? != line.start_ms
            || row.get::<_, i64>(4)? != line.end_ms
            || row.get::<_, bool>(5)? != line.speaker_pinned
            || ((line.speaker_pinned || line.speaker_label.is_some())
                && row.get::<_, Option<String>>(6)? != line.speaker_label)
            || (line.speaker_pinned && row.get::<_, Option<String>>(7)? != line.speaker_id)
        {
            return Err(stale());
        }
    }
    if !by_id.is_empty() {
        return Err(stale());
    }
    Ok(())
}

fn insert_segments(
    tx: &rusqlite::Transaction<'_>,
    inputs: Vec<NewMeetingSegment>,
) -> DbResult<Vec<MeetingSegment>> {
    let now = Utc::now();
    let now_str = format_utc(now);
    let mut inserted = Vec::with_capacity(inputs.len());
    for input in inputs {
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let channel = input
            .channel
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "mixed".to_owned());

        // The meeting engine names people by its own key, such as `p_me`. Someone the meeting
        // does not list keeps only a label.
        let speaker_id: Option<String> = match input.speaker_id.as_deref() {
            Some(who) => tx
                .query_row(
                    "SELECT id FROM meeting_speakers
                     WHERE meeting_id = ?1 AND (id = ?2 OR speaker_key = ?2)",
                    params![input.meeting_id, who],
                    |row| row.get(0),
                )
                .optional()?,
            None => None,
        };
        // Resolve speaker_label from speaker_id if not explicitly supplied.
        let speaker_label = match (input.speaker_label, speaker_id.as_deref()) {
            (Some(label), _) => Some(label),
            (None, Some(sid)) => tx
                .query_row(
                    "SELECT display_name FROM meeting_speakers WHERE id = ?1",
                    params![sid],
                    |row| row.get::<_, String>(0),
                )
                .optional()?,
            (None, None) => None,
        };

        tx.execute(
            r#"
            INSERT INTO meeting_segments (
                id, meeting_id, seq, channel, start_ms, end_ms, text,
                speaker_id, speaker_label, speaker_pinned, confidence, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            "#,
            params![
                id,
                input.meeting_id,
                input.seq,
                channel,
                input.start_ms,
                input.end_ms,
                input.text,
                speaker_id,
                speaker_label,
                i64::from(input.speaker_pinned),
                input.confidence,
                now_str,
            ],
        )?;

        inserted.push(MeetingSegment {
            id,
            meeting_id: input.meeting_id,
            seq: input.seq,
            channel,
            start_ms: input.start_ms,
            end_ms: input.end_ms,
            text: input.text,
            speaker_id,
            speaker_label,
            speaker_pinned: input.speaker_pinned,
            confidence: input.confidence,
            created_at: now,
        });
    }
    Ok(inserted)
}

impl MeetingsRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    // -------------------------------------------------------------------------
    // Meetings CRUD
    // -------------------------------------------------------------------------

    /// Create a new meeting session.
    pub fn create(&self, input: NewMeeting) -> DbResult<Meeting> {
        let title = if input.title.trim().is_empty() {
            "Untitled meeting".to_owned()
        } else {
            validate_title(&input.title)?
        };
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let status = input
            .status
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "active".to_owned());
        let now = Utc::now();
        let started_at = input.started_at.unwrap_or(now);
        let tags_json = serde_json::to_string(&input.tags)?;

        let meeting = Meeting {
            id,
            title,
            status,
            started_at,
            ended_at: None,
            paused_total_ms: 0,
            notes: input.notes,
            summary: input.summary,
            asr_model: input.asr_model,
            agent_provider: input.agent_provider,
            agent_model: input.agent_model,
            spool_dir: input.spool_dir,
            state_json: input.state_json,
            tags: input.tags,
            metadata_json: input.metadata_json,
            created_at: now,
            updated_at: now,
        };

        self.db.with_tx(|tx| {
            tx.execute(
                r#"
                INSERT INTO meetings (
                    id, title, status, started_at, ended_at, paused_total_ms,
                    notes, summary, asr_model, agent_provider, agent_model,
                    spool_dir, state_json, tags_json, metadata_json, created_at, updated_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?10, ?11,
                    ?12, ?13, ?14, ?15, ?16, ?17
                )
                "#,
                params![
                    meeting.id,
                    meeting.title,
                    meeting.status,
                    format_utc(meeting.started_at),
                    Option::<String>::None,
                    meeting.paused_total_ms,
                    meeting.notes,
                    meeting.summary,
                    meeting.asr_model,
                    meeting.agent_provider,
                    meeting.agent_model,
                    meeting.spool_dir,
                    meeting.state_json,
                    tags_json,
                    meeting.metadata_json,
                    format_utc(meeting.created_at),
                    format_utc(meeting.updated_at),
                ],
            )?;
            Ok(())
        })?;

        Ok(meeting)
    }

    /// Imported Python profiles keep their chunk timeline in SQLite. Use only
    /// files directly in this meeting’s rebased spool, never arbitrary DB paths.
    pub fn legacy_audio_chunks(
        &self,
        id: &str,
        dir: &std::path::Path,
    ) -> DbResult<Vec<ow_core::meeting_audio::MeetingChunk>> {
        self.db.with_conn(|conn| {
            let mut parts=Vec::new();
            if !conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='meeting_audio_chunks')",[],|r|r.get::<_,bool>(0))? {
                return Ok(parts)
            }
            let mut query=conn.prepare_cached("SELECT id,file_path,start_s,duration_s FROM meeting_audio_chunks WHERE meeting_id=?1 ORDER BY id")?;
            let mut rows=query.query([id])?;
            while let Some(row)=rows.next()?{
                let path=std::path::PathBuf::from(row.get::<_,String>(1)?);
                let part=ow_core::meeting_audio::MeetingChunk{
                    id:row.get(0)?,
                    name:path.file_name().and_then(|s|s.to_str()).unwrap_or_default().to_owned(),
                    start_s:row.get(2)?,
                    duration_s:row.get(3)?,
                };
                if path.parent()!=Some(dir)||!part.valid() {
                    return Err(DbError::Validation("Audio chunk outside its meeting or invalid timing.".into()))
                }
                parts.push(part);
            }
            Ok(parts)
        })
    }

    /// Fetch a meeting by ID.
    pub fn get(&self, id: &str) -> DbResult<Option<Meeting>> {
        self.get_by_origin(id, crate::OriginFilter::LocalOnly)
    }

    pub fn get_by_origin(
        &self,
        id: &str,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Option<Meeting>> {
        self.db.with_conn(|conn| {
            let mut sql = format!("SELECT {SELECT_MEETING_COLUMNS} FROM meetings WHERE id = ?");
            let mut params = vec![SqlValue::Text(id.to_owned())];
            if let Some(cond) = origin.predicate(conn, "meetings", "meetings", &mut params)? {
                sql.push_str(&format!(" AND {cond}"));
            }
            conn.query_row(&sql, params_from_iter(params.iter()), row_to_meeting)
                .optional()
                .map_err(DbError::from)
        })
    }

    /// List meetings ordered newest first with optional status/date filtering and pagination.
    pub fn list(&self, filter: &MeetingFilter) -> DbResult<Vec<Meeting>> {
        self.list_by_origin(filter, crate::OriginFilter::LocalOnly)
    }

    /// Return one local history window. Seek by both fields so insertions
    /// between requests cannot shift older meetings off the next page.
    pub fn history_page(
        &self,
        query: &str,
        since: &str,
        before: Option<(DateTime<Utc>, String)>,
        limit: usize,
    ) -> DbResult<Vec<Meeting>> {
        self.db.with_read(|conn| {
            let mut args = Vec::new();
            let mut filters = Vec::new();
            if let Some(local) = crate::OriginFilter::LocalOnly.predicate(conn, "meetings", "m", &mut args)? {
                filters.push(local);
            }
            if !since.is_empty() {
                filters.push("julianday(m.started_at) >= julianday(?)".to_owned());
                args.push(SqlValue::Text(since.to_owned()));
            }
            if let Some((start, id)) = before {
                filters.push("(m.started_at, m.id) < (?, ?)".to_owned());
                args.push(SqlValue::Text(format_utc(start)));
                args.push(SqlValue::Text(id));
            }
            let needle = query.trim();
            if !needle.is_empty() {
                args.push(SqlValue::Text(needle.to_owned()));
                let n = args.len();
                // Search literal text, including % and _. Avoid matching removed
                // notes, correction tombstones, or internal JSON field names.
                filters.push(format!(
                    "(instr(lower(m.title),lower(?{n})) OR instr(lower(m.summary),lower(?{n}))
                     OR instr(m.started_at,?{n}) OR instr(lower(m.status),lower(?{n}))
                     OR instr(lower(m.notes),lower(?{n}))
                     OR CASE WHEN json_valid(m.state_json) THEN
                        instr(lower(json_extract(m.state_json, '$.topic')),lower(?{n}))
                        OR instr(lower(json_extract(m.state_json, '$.rolling_summary')),lower(?{n}))
                        OR EXISTS (
                          SELECT 1 FROM json_each(m.state_json, '$.cards') c,
                              json_each(CASE WHEN c.type='array' THEN c.value ELSE '[]' END) item
                          WHERE CASE WHEN item.type='object' THEN
                             coalesce(json_extract(item.value,'$.status'),'') != 'removed'
                             AND coalesce(json_extract(item.value,'$.data.kind'),'') NOT IN ('term_correction','occurrence_correction')
                             AND instr(lower(json_extract(item.value,'$.text')),lower(?{n})) END)
                        END
                     OR EXISTS (SELECT 1 FROM meeting_segments s WHERE s.meeting_id=m.id
                        AND instr(lower(s.text),lower(?{n}))))"
                ));
            }
            let where_sql = if filters.is_empty() { String::new() } else {
                format!("WHERE {}", filters.join(" AND "))
            };
            args.push(SqlValue::Integer(limit.min(501) as i64));
            let sql = format!("SELECT {SELECT_MEETING_COLUMNS} FROM meetings m {where_sql}
                ORDER BY started_at DESC, id DESC LIMIT ?");
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(args.iter()), row_to_meeting)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Read just the newest desktop cards. Reuse one statement to count
    /// words from borrowed text, without allocating every segment and speaker.
    pub fn desktop_overviews(
        &self,
        limit: usize,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Vec<MeetingOverview>> {
        self.desktop_overviews_page(limit, 0, origin)
    }

    pub fn desktop_overviews_page(
        &self,
        limit: usize,
        offset: usize,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Vec<MeetingOverview>> {
        self.desktop_overviews_search(limit, offset, origin, "")
    }

    /// The sidebar also matches references, annotations and localized dates
    /// outside SQLite. Return a match bit so those filters can share a page.
    pub fn desktop_overviews_search(
        &self,
        limit: usize,
        offset: usize,
        origin: crate::OriginFilter<'_>,
        search: &str,
    ) -> DbResult<Vec<MeetingOverview>> {
        let needle = search.trim().to_lowercase();
        self.db.with_read(|conn| {
            let mut args = Vec::new();
            let scope = origin.predicate(conn, "meetings", "m", &mut args)?
                .map(|p| format!("WHERE {p}")).unwrap_or_default();
            args.push(SqlValue::Integer(limit.min(500) as i64));
            args.push(SqlValue::Integer(i64::try_from(offset).unwrap_or(i64::MAX)));
            let sql = format!(
                "SELECT id,title,status,started_at,ended_at,paused_total_ms,
                    notes,summary,asr_model,agent_provider,agent_model,spool_dir,NULL,tags_json,metadata_json,created_at,updated_at,
                    (SELECT count(*) FROM meeting_speakers WHERE meeting_id=m.id),
                    EXISTS(SELECT 1 FROM meeting_insights WHERE meeting_id=m.id),m.state_json
                 FROM meetings m {scope} ORDER BY started_at DESC,id DESC LIMIT ? OFFSET ?");
            let mut stmt = conn.prepare(&sql)?;
            let mut lines = conn.prepare("SELECT id,text FROM meeting_segments WHERE meeting_id=?1 ORDER BY start_ms,seq,id")?;
            let mut cards = stmt.query(params_from_iter(args.iter()))?;
            let mut out = Vec::new();
            while let Some(card) = cards.next()? {
                let meeting = row_to_meeting(card)?;
                let raw = card.get_ref(19)?.as_str().unwrap_or_default();
                let state: serde_json::Value = if !needle.is_empty() || raw.contains("_correction") {
                    serde_json::from_str(raw).unwrap_or_default()
                } else {
                    serde_json::Value::Null
                };
                let rules = ow_core::term_corrections::TranscriptCorrections::from_state(&state);
                let mut content_match = !needle.is_empty() && meeting_content_match(&meeting, &state, &needle);
                let mut preview = String::new();
                let mut rows = lines.query([&meeting.id])?;
                let mut words = 0;
                while let Some(row) = rows.next()? {
                    let text = row.get_ref(1)?.as_str().unwrap_or_default();
                    if text.trim().is_empty() { continue; }
                    words += text.split_whitespace().count() as i64;
                    if !content_match && !needle.is_empty() {
                        content_match = text.to_lowercase().contains(&needle);
                    }
                    if preview.is_empty() || (!content_match && !needle.is_empty()) {
                        let mut displayed = text.to_owned();
                        rules.project(row.get_ref(0)?.as_str().unwrap_or_default(), &mut displayed);
                        if !content_match && !needle.is_empty() {
                            content_match = displayed.to_lowercase().contains(&needle);
                        }
                        if preview.is_empty() {
                            preview = displayed.trim().to_owned();
                        }
                    }
                }
                if preview.is_empty() && !raw.is_empty() {
                    let snapshot: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
                    let topic = &snapshot["topic"];
                    preview = topic["current"].as_str().or_else(|| topic.as_str()).unwrap_or_default().trim().to_owned();
                }
                let mut preview_text: String = preview.chars().take(100).collect();
                if preview_text.len() < preview.len() {
                    preview_text.truncate(preview_text.trim_end().len());
                    preview_text.push('…');
                }
                out.push(MeetingOverview {
                    meeting,
                    speakers: card.get(17)?,
                    words,
                    has_insights: card.get(18)?,
                    preview_text,
                    content_match,
                });
            }
            Ok(out)
        })
    }

    pub fn list_by_origin(
        &self,
        filter: &MeetingFilter,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Vec<Meeting>> {
        self.db.with_read(|conn| {
            let mut conds = Vec::new();
            let mut params = Vec::new();
            if let Some(cond) = origin.predicate(conn, "meetings", "meetings", &mut params)? {
                conds.push(cond);
            }
            if let Some(status) = filter.status.as_deref()
                && !status.trim().is_empty()
            {
                conds.push("status = ?".to_owned());
                params.push(SqlValue::Text(status.trim().to_owned()));
            }
            if let Some(from) = filter.from {
                conds.push("started_at >= ?".to_owned());
                params.push(SqlValue::Text(format_utc(from)));
            }
            if let Some(to) = filter.to {
                conds.push("started_at <= ?".to_owned());
                params.push(SqlValue::Text(format_utc(to)));
            }
            let where_clause = if conds.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", conds.join(" AND "))
            };
            params.push(SqlValue::Integer(filter.limit.min(10_000) as i64));
            params.push(SqlValue::Integer(filter.offset as i64));

            let sql = format!(
                "SELECT {SELECT_MEETING_COLUMNS} FROM meetings {where_clause} \
                 ORDER BY started_at DESC, id DESC LIMIT ? OFFSET ?"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), row_to_meeting)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Update fields on an existing meeting.
    pub fn update(&self, id: &str, changes: MeetingUpdate) -> DbResult<Meeting> {
        self.db.with_tx(|tx| {
            let sql = format!("SELECT {SELECT_MEETING_COLUMNS} FROM meetings WHERE id = ?1");
            let mut meeting = tx
                .query_row(&sql, params![id], row_to_meeting)
                .optional()?
                .ok_or_else(|| DbError::NotFound {
                    kind: "meeting",
                    id: id.to_owned(),
                })?;

            if let Some(title) = changes.title {
                meeting.title = validate_title(&title)?;
            }
            if let Some(status) = changes.status {
                let s = status.trim();
                if s.is_empty() {
                    return Err(DbError::Validation("status must not be empty".to_owned()));
                }
                meeting.status = s.to_owned();
            }
            if let Some(ended_at) = changes.ended_at {
                meeting.ended_at = ended_at;
            }
            if let Some(paused) = changes.paused_total_ms {
                meeting.paused_total_ms = paused.max(0);
            }
            if let Some(notes) = changes.notes {
                meeting.notes = notes;
            }
            if let Some(summary) = changes.summary {
                meeting.summary = summary;
            }
            if let Some(state_json) = changes.state_json {
                meeting.state_json = state_json;
            }
            if let Some(tags) = changes.tags {
                meeting.tags = tags;
            }
            if let Some(metadata_json) = changes.metadata_json {
                meeting.metadata_json = metadata_json;
            }

            meeting.updated_at = Utc::now();
            let tags_json = serde_json::to_string(&meeting.tags)?;

            tx.execute(
                r#"
                UPDATE meetings
                SET title = ?1, status = ?2, ended_at = ?3, paused_total_ms = ?4,
                    notes = ?5, summary = ?6, state_json = ?7, tags_json = ?8,
                    metadata_json = ?9, updated_at = ?10
                WHERE id = ?11
                "#,
                params![
                    meeting.title,
                    meeting.status,
                    meeting.ended_at.map(format_utc),
                    meeting.paused_total_ms,
                    meeting.notes,
                    meeting.summary,
                    meeting.state_json,
                    tags_json,
                    meeting.metadata_json,
                    format_utc(meeting.updated_at),
                    meeting.id,
                ],
            )?;
            Ok(meeting)
        })
    }

    /// Validate a report operation against the latest document under the database
    /// writer lock. A pending writer can outlive its desktop or dashboard store.
    /// Only the report list and sequence change, leaving newer edits intact.
    pub fn edit_custom_reports<T>(
        &self,
        id: &str,
        edit: impl FnOnce(&Meeting) -> DbResult<(T, Option<String>)>,
    ) -> DbResult<T> {
        self.db.with_tx(|tx| {
            let sql = format!("SELECT {SELECT_MEETING_COLUMNS} FROM meetings WHERE id = ?1");
            let row = tx.query_row(&sql, params![id], row_to_meeting)?;
            let (result, reports) = edit(&row)?;
            if let Some(reports) = reports {
                tx.execute(
                    "UPDATE meetings SET state_json = json_set(
                        coalesce(state_json, json_object('meeting_id', id)),
                        '$.custom_reports', json(?1),
                        '$.seq', coalesce(json_extract(state_json, '$.seq'), 0) + 1
                     ), updated_at = ?2 WHERE id = ?3",
                    params![reports, format_utc(Utc::now()), id],
                )?;
            }
            Ok(result)
        })
    }

    /// Atomically persist a meeting state snapshot delta (meeting row + changed speakers +
    /// changed cards) in a single SQLite transaction without re-reading the full `state_json`
    /// row or triggering `meetings_fts` rebuilds when `title`/`notes`/`summary` did not change.
    #[allow(clippy::too_many_arguments)]
    pub fn write_state_delta(
        &self,
        id: &str,
        title: Option<&str>,
        status: &str,
        ended_at: Option<DateTime<Utc>>,
        summary: Option<&str>,
        notes: Option<&str>,
        state_json: &str,
        dirty_speakers: &[UpsertSpeaker],
        dirty_cards: &[UpsertMeetingCard],
        edits: &[SegmentEdit],
    ) -> DbResult<()> {
        self.write_state_and_segments(
            id,
            title,
            status,
            ended_at,
            summary,
            notes,
            state_json,
            dirty_speakers,
            dirty_cards,
            TranscriptChange::Edit(edits),
        )
    }

    /// Commit the transcript, participant changes, card evidence and saved state together.
    #[allow(clippy::too_many_arguments)]
    pub fn write_state_and_segments(
        &self,
        id: &str,
        title: Option<&str>,
        status: &str,
        ended_at: Option<DateTime<Utc>>,
        summary: Option<&str>,
        notes: Option<&str>,
        state_json: &str,
        dirty_speakers: &[UpsertSpeaker],
        dirty_cards: &[UpsertMeetingCard],
        transcript: TranscriptChange<'_>,
    ) -> DbResult<()> {
        let now = Utc::now();
        let now_str = format_utc(now);
        let ended_str = ended_at.map(format_utc);
        let validated_title = match title {
            Some(t) => Some(validate_title(t)?),
            None => None,
        };

        self.db.with_tx(|tx| {
            if let TranscriptChange::Replace { previous, fresh } = &transcript {
                if fresh.iter().any(|line| line.meeting_id != id) {
                    return Err(DbError::Validation("Transcript belongs to a different meeting.".into()));
                }
                check_draft(tx, id, previous)?;
            }
            if let TranscriptChange::ReaderEdit { previous, .. } = &transcript {
                let unchanged = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM meetings WHERE id = ?1 AND status = ?2
                     AND title = ?3 AND notes = ?4 AND state_json IS ?5)",
                    params![id, previous.status, previous.title, previous.notes, previous.state_json],
                    |row| row.get::<_, bool>(0),
                )?;
                if !unchanged {
                    return Err(DbError::Validation("The meeting changed. Refresh it before editing.".into()));
                }
            }
            // Update only the columns that changed so `meetings_fts_au` (`AFTER UPDATE OF
            // title, notes, summary`) only runs when searchable meeting metadata changed.
            match (validated_title.as_deref(), notes, summary) {
                (None, None, None) => {
                    tx.execute(
                        "UPDATE meetings SET status = ?1, ended_at = ?2, state_json = ?3, updated_at = ?4 WHERE id = ?5",
                        params![status, ended_str, state_json, now_str, id],
                    )?;
                }
                (t, n, s) => {
                    let mut sets = vec![
                        "status = ?".to_owned(),
                        "ended_at = ?".to_owned(),
                        "state_json = ?".to_owned(),
                        "updated_at = ?".to_owned(),
                    ];
                    let mut values: Vec<SqlValue> = vec![
                        SqlValue::Text(status.to_owned()),
                        match ended_str {
                            Some(v) => SqlValue::Text(v),
                            None => SqlValue::Null,
                        },
                        SqlValue::Text(state_json.to_owned()),
                        SqlValue::Text(now_str.clone()),
                    ];
                    if let Some(tv) = t {
                        sets.push("title = ?".to_owned());
                        values.push(SqlValue::Text(tv.to_owned()));
                    }
                    if let Some(nv) = n {
                        if matches!(transcript, TranscriptChange::ReaderEdit { .. }) {
                            // Mark and write an explicit edit together, including an empty note.
                            sets.push("notes = ?".to_owned());
                            sets.push("metadata_json = json_set(COALESCE(metadata_json, '{}'), '$.notes_edited', 1)".to_owned());
                        } else {
                            // Generated search text must not overwrite the user's edit.
                            sets.push("notes = CASE WHEN json_extract(CASE WHEN json_valid(metadata_json) THEN metadata_json END, '$.notes_edited') = 1 THEN notes ELSE ? END".to_owned());
                        }
                        values.push(SqlValue::Text(nv.to_owned()));
                    }
                    if let Some(sv) = s {
                        sets.push("summary = ?".to_owned());
                        values.push(SqlValue::Text(sv.to_owned()));
                    }
                    values.push(SqlValue::Text(id.to_owned()));
                    let sql = format!("UPDATE meetings SET {} WHERE id = ?", sets.join(", "));
                    tx.execute(&sql, params_from_iter(values.iter()))?;
                }
            }

            for sp in dirty_speakers {
                let key = sp.speaker_key.trim();
                let display_name = sp.display_name.trim();
                if key.is_empty() || display_name.is_empty() {
                    continue;
                }
                let role = if sp.role.trim().is_empty() {
                    "participant"
                } else {
                    sp.role.trim()
                };
                let existing: Option<String> = tx
                    .query_row(
                        "SELECT id FROM meeting_speakers WHERE meeting_id = ?1 AND speaker_key = ?2",
                        params![sp.meeting_id, key],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(existing_id) = existing {
                    tx.execute(
                        "UPDATE meeting_speakers SET display_name = ?1, role = ?2, is_provisional = ?3, color = ?4, updated_at = ?5 WHERE id = ?6",
                        params![
                            display_name,
                            role,
                            i64::from(sp.is_provisional),
                            sp.color,
                            now_str,
                            existing_id,
                        ],
                    )?;
                    tx.execute(
                        "UPDATE meeting_segments SET speaker_label = ?1 WHERE speaker_id = ?2",
                        params![display_name, existing_id],
                    )?;
                } else {
                    let sp_id = Uuid::new_v4().to_string();
                    tx.execute(
                        "INSERT INTO meeting_speakers (id, meeting_id, speaker_key, display_name, role, is_provisional, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![
                            sp_id,
                            sp.meeting_id,
                            key,
                            display_name,
                            role,
                            i64::from(sp.is_provisional),
                            sp.color,
                            now_str,
                            now_str,
                        ],
                    )?;
                }
            }

            // Resolve the engine's participant key after inserting any new
            // speakers in this transaction. Never touch another meeting's row.
            let edits = match transcript {
                TranscriptChange::Edit(edits) | TranscriptChange::ReaderEdit { edits, .. } => edits,
                TranscriptChange::Replace { fresh, .. } => {
                    tx.execute("DELETE FROM meeting_segments WHERE meeting_id = ?1", [id])?;
                    insert_segments(tx, fresh)?;
                    &[]
                }
            };
            // Each UPDATE rebuilds the segment's FTS entry. Apply a corrected
            // speaker and text together and reuse the statement across the batch.
            for edit in edits {
                if let Some(speaker) = &edit.speaker {
                    let changed = tx.prepare_cached(
                        "UPDATE meeting_segments SET
                            speaker_id = (SELECT id FROM meeting_speakers WHERE meeting_id = ?1 AND speaker_key = ?3),
                            speaker_label = ?4, speaker_pinned = ?5, text = COALESCE(?7, text)
                         WHERE meeting_id = ?1 AND id = ?2 AND speaker_pinned = ?6",
                    )?.execute(params![
                        id, edit.id, speaker.key, speaker.label,
                        speaker.pinned, speaker.was_pinned, edit.text,
                    ])?;
                    if changed != 1 {
                        return Err(DbError::Validation("The segment or its pinned speaker changed.".into()));
                    }
                } else if let Some(text) = &edit.text {
                    let changed = tx.prepare_cached(
                        "UPDATE meeting_segments SET text = ?1 WHERE meeting_id = ?2 AND id = ?3",
                    )?.execute(params![text, id, edit.id])?;
                    if changed != 1 {
                        return Err(DbError::Validation("Transcript segment no longer exists.".into()));
                    }
                }
            }

            for card in dirty_cards {
                let card_type = card.card_type.trim();
                if card_type.is_empty() {
                    continue;
                }
                let card_status = card
                    .status
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("proposed");
                let author_type = card
                    .author_type
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("agent");
                let evidence_json = card.evidence_json.as_deref().unwrap_or("[]");

                let updated = if let Some(existing_id) =
                    card.id.as_deref().filter(|s| !s.trim().is_empty())
                {
                    tx.execute(
                        "UPDATE meeting_cards SET card_type = ?1, title = ?2, body = ?3, data_json = ?4, status = ?5, author_type = ?6, pinned = ?7, revision = revision + 1, evidence_json = ?8, updated_at = ?9 WHERE id = ?10 AND meeting_id = ?11",
                        params![
                            card_type,
                            card.title,
                            card.body,
                            card.data_json,
                            card_status,
                            author_type,
                            i64::from(card.pinned),
                            evidence_json,
                            now_str,
                            existing_id,
                            id,
                        ],
                    )?
                } else {
                    0
                };

                if updated == 0 {
                    let card_id = card
                        .id
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| Uuid::new_v4().to_string());
                    tx.execute(
                        "INSERT INTO meeting_cards (id, meeting_id, card_type, title, body, data_json, status, author_type, pinned, revision, evidence_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11, ?12)",
                        params![
                            card_id,
                            card.meeting_id,
                            card_type,
                            card.title,
                            card.body,
                            card.data_json,
                            card_status,
                            author_type,
                            i64::from(card.pinned),
                            evidence_json,
                            now_str,
                            now_str,
                        ],
                    )?;
                }
            }

            Ok(())
        })
    }

    /// Rename a meeting using OpenWhisper's title validation contract.
    pub fn rename(&self, id: &str, title: &str) -> DbResult<Meeting> {
        let valid = validate_title(title)?;
        self.update(
            id,
            MeetingUpdate {
                title: Some(valid),
                ..Default::default()
            },
        )
    }

    /// Keep user-edited text independent of subsequent topic and summary indexing.
    pub fn save_user_notes(&self, id: &str, notes: &str) -> DbResult<()> {
        self.db.with_tx(|tx| {
            let changed = tx.execute(
                "UPDATE meetings SET notes = ?1, updated_at = ?2,
                 metadata_json = json_set(COALESCE(metadata_json, '{}'), '$.notes_edited', 1)
                 WHERE id = ?3",
                params![notes, format_utc(Utc::now()), id],
            )?;
            if changed == 0 {
                return Err(DbError::NotFound {
                    kind: "meeting",
                    id: id.to_owned(),
                });
            }
            Ok(())
        })
    }

    /// Update a meeting's notes and optional summary (reflected in `meetings_fts`).
    pub fn update_notes(
        &self,
        id: &str,
        notes: impl Into<String>,
        summary: Option<String>,
    ) -> DbResult<Meeting> {
        self.update(
            id,
            MeetingUpdate {
                notes: Some(notes.into()),
                summary,
                ..Default::default()
            },
        )
    }

    /// Mark a meeting as completed with `ended_at`.
    pub fn end_meeting(&self, id: &str, ended_at: Option<DateTime<Utc>>) -> DbResult<Meeting> {
        self.update(
            id,
            MeetingUpdate {
                status: Some("completed".to_owned()),
                ended_at: Some(Some(ended_at.unwrap_or_else(Utc::now))),
                ..Default::default()
            },
        )
    }

    /// Delete a meeting and all child rows.
    ///
    /// Child rows are deleted explicitly inside the transaction before deleting
    /// the parent `meetings` row because SQLite does not fire `AFTER DELETE`
    /// triggers for `ON DELETE CASCADE`, which would otherwise orphan entries
    /// in FTS5 indexes.
    pub fn delete(&self, id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            // Stats outlive the meeting. Count it before removing the
            // transcript, even if the Stats window has never been opened.
            crate::usage::count_meetings(tx, Some(id))?;
            tx.execute(
                "DELETE FROM record_annotations WHERE record_kind = 'meeting' AND record_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM meeting_questions WHERE meeting_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM meeting_cards WHERE meeting_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM meeting_insights WHERE meeting_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM meeting_segments WHERE meeting_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM meeting_speakers WHERE meeting_id = ?1",
                params![id],
            )?;
            recovery::delete_python_capture(tx, id)?;
            let affected = tx.execute("DELETE FROM meetings WHERE id = ?1", params![id])?;
            Ok(affected > 0)
        })
    }

    // -------------------------------------------------------------------------
    // Speaker labels (`meeting_speakers`)
    // -------------------------------------------------------------------------

    /// Insert or update a speaker label keyed by `(meeting_id, speaker_key)`.
    pub fn upsert_speaker(&self, input: UpsertSpeaker) -> DbResult<MeetingSpeaker> {
        let key = input.speaker_key.trim().to_owned();
        let display_name = input.display_name.trim().to_owned();
        if key.is_empty() || display_name.is_empty() {
            return Err(DbError::Validation(
                "speaker_key and display_name must not be empty".to_owned(),
            ));
        }
        let role = if input.role.trim().is_empty() {
            "participant".to_owned()
        } else {
            input.role.trim().to_owned()
        };
        let now = Utc::now();
        let now_str = format_utc(now);

        self.db.with_tx(|tx| {
            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT id, created_at FROM meeting_speakers WHERE meeting_id = ?1 AND speaker_key = ?2",
                    params![input.meeting_id, key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;

            if let Some((existing_id, created_raw)) = existing {
                tx.execute(
                    r#"
                    UPDATE meeting_speakers
                    SET display_name = ?1, role = ?2, is_provisional = ?3, color = ?4, updated_at = ?5
                    WHERE id = ?6
                    "#,
                    params![
                        display_name,
                        role,
                        i64::from(input.is_provisional),
                        input.color,
                        now_str,
                        existing_id,
                    ],
                )?;
                tx.execute(
                    "UPDATE meeting_segments SET speaker_label = ?1 WHERE speaker_id = ?2",
                    params![display_name, existing_id],
                )?;
                Ok(MeetingSpeaker {
                    id: existing_id,
                    meeting_id: input.meeting_id,
                    speaker_key: key,
                    display_name,
                    role,
                    is_provisional: input.is_provisional,
                    color: input.color,
                    created_at: parse_utc(&created_raw).unwrap_or(now),
                    updated_at: now,
                })
            } else {
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    r#"
                    INSERT INTO meeting_speakers (
                        id, meeting_id, speaker_key, display_name, role, is_provisional, color, created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                    "#,
                    params![
                        id,
                        input.meeting_id,
                        key,
                        display_name,
                        role,
                        i64::from(input.is_provisional),
                        input.color,
                        now_str,
                        now_str,
                    ],
                )?;
                Ok(MeetingSpeaker {
                    id,
                    meeting_id: input.meeting_id,
                    speaker_key: key,
                    display_name,
                    role,
                    is_provisional: input.is_provisional,
                    color: input.color,
                    created_at: now,
                    updated_at: now,
                })
            }
        })
    }

    /// List all speakers for a meeting.
    pub fn list_speakers(&self, meeting_id: &str) -> DbResult<Vec<MeetingSpeaker>> {
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id, meeting_id, speaker_key, display_name, role, is_provisional, color, created_at, updated_at
                FROM meeting_speakers
                WHERE meeting_id = ?1
                ORDER BY created_at ASC, speaker_key ASC
                "#,
            )?;
            let rows = stmt.query_map(params![meeting_id], row_to_speaker)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Rename a speaker and propagate the new display label to all linked segments (and FTS5).
    pub fn rename_speaker(&self, speaker_id: &str, new_name: &str) -> DbResult<MeetingSpeaker> {
        let name = new_name.trim();
        if name.is_empty() {
            return Err(DbError::Validation(
                "speaker display_name must not be empty".to_owned(),
            ));
        }
        let now = Utc::now();
        let now_str = format_utc(now);

        self.db.with_tx(|tx| {
            let mut speaker = tx
                .query_row(
                    r#"
                    SELECT id, meeting_id, speaker_key, display_name, role, is_provisional, color, created_at, updated_at
                    FROM meeting_speakers WHERE id = ?1
                    "#,
                    params![speaker_id],
                    row_to_speaker,
                )
                .optional()?
                .ok_or_else(|| DbError::NotFound {
                    kind: "meeting_speaker",
                    id: speaker_id.to_owned(),
                })?;

            speaker.display_name = name.to_owned();
            speaker.is_provisional = false;
            speaker.updated_at = now;

            tx.execute(
                "UPDATE meeting_speakers SET display_name = ?1, is_provisional = 0, updated_at = ?2 WHERE id = ?3",
                params![speaker.display_name, now_str, speaker.id],
            )?;
            tx.execute(
                "UPDATE meeting_segments SET speaker_label = ?1 WHERE speaker_id = ?2",
                params![speaker.display_name, speaker.id],
            )?;
            Ok(speaker)
        })
    }

    /// Delete a speaker (linked segments retain their text with `speaker_id = NULL`).
    pub fn delete_speaker(&self, speaker_id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected = tx.execute(
                "DELETE FROM meeting_speakers WHERE id = ?1",
                params![speaker_id],
            )?;
            Ok(affected > 0)
        })
    }

    // -------------------------------------------------------------------------
    // Transcript segments (`meeting_segments`)
    // -------------------------------------------------------------------------

    /// Append a transcript segment to a meeting.
    pub fn add_segment(&self, input: NewMeetingSegment) -> DbResult<MeetingSegment> {
        let mut results = self.add_segments_batch(vec![input])?;
        Ok(results.remove(0))
    }

    /// Append a batch of transcript segments inside one transaction.
    pub fn add_segments_batch(
        &self,
        inputs: Vec<NewMeetingSegment>,
    ) -> DbResult<Vec<MeetingSegment>> {
        self.db.with_tx(|tx| insert_segments(tx, inputs))
    }

    /// Swap a meeting's whole transcript, or leave the old one if the new one cannot be saved.
    pub fn replace_segments(
        &self,
        meeting_id: &str,
        inputs: Vec<NewMeetingSegment>,
    ) -> DbResult<Vec<MeetingSegment>> {
        self.db.with_tx(|tx| {
            tx.execute(
                "DELETE FROM meeting_segments WHERE meeting_id = ?1",
                params![meeting_id],
            )?;
            insert_segments(tx, inputs)
        })
    }

    /// Record the agent that actually took over, without overwriting edits to the meeting.
    pub fn set_note_taker(&self, id: &str, provider: &str, model: &str) -> DbResult<()> {
        self.set_note_taker_endpoint(id, provider, model, None)
    }

    /// Update the agent and non-secret connection atomically, including removing
    /// a prior server snapshot on a switch to an installed agent or MCP.
    pub fn set_note_taker_endpoint(
        &self,
        id: &str,
        provider: &str,
        model: &str,
        endpoint: Option<String>,
    ) -> DbResult<()> {
        self.db.with_conn(|conn| {
            let mut sql = "UPDATE meetings SET agent_provider=?1, agent_model=?2,
                metadata_json = CASE
                    WHEN ?3 IS NOT NULL THEN json_set(COALESCE(metadata_json,'{}'), '$.agent_endpoint_json', ?3)
                    WHEN metadata_json IS NOT NULL THEN json_remove(metadata_json, '$.agent_endpoint_json')
                END WHERE id=?4".to_owned();
            let mut args = vec![
                SqlValue::Text(provider.into()),
                SqlValue::Text(model.into()),
                endpoint.map_or(SqlValue::Null, SqlValue::Text),
                SqlValue::Text(id.into()),
            ];
            if let Some(condition) =
                crate::OriginFilter::LocalOnly.predicate(conn, "meetings", "meetings", &mut args)?
            {
                sql.push_str(&format!(" AND {condition}"));
            }
            if conn.execute(&sql, params_from_iter(args.iter()))? == 0 {
                return Err(DbError::NotFound {
                    kind: "meeting",
                    id: id.into(),
                });
            }
            Ok(())
        })
    }

    /// Change both status copies together. A stale pause request cannot revive
    /// a finished meeting or overwrite a newer transition.
    pub fn set_live_paused(&self, id: &str, paused: bool, seq: u64) -> DbResult<()> {
        let (before, after) = if paused {
            ("active", "paused")
        } else {
            ("paused", "active")
        };
        self.db.with_tx(|tx| {
            let changed = tx.execute(
                "UPDATE meetings SET status = ?1, updated_at = ?2,
                    state_json = json_set(state_json, '$.status', ?1, '$.seq', ?3)
                 WHERE id = ?4 AND status = ?5 AND ended_at IS NULL AND json_type(state_json) = 'object'",
                params![after, format_utc(Utc::now()), seq, id, before],
            )?;
            if changed != 1 {
                return Err(DbError::Validation("The live meeting changed.".into()));
            }
            Ok(())
        })
    }

    pub fn set_paused_total(&self, id: &str, paused_ms: i64) -> DbResult<()> {
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE meetings SET paused_total_ms=?1 WHERE id=?2",
                params![paused_ms.max(0), id],
            )?;
            Ok(())
        })
    }

    pub fn transcript_count(&self, id: &str) -> DbResult<i64> {
        self.db.with_conn(|conn| Ok(conn.query_row(
            "SELECT count(*) FROM meeting_segments WHERE meeting_id=?1 AND length(trim(text)) > 0", [id], |row| row.get(0)
        )?))
    }

    pub fn meeting_exists(&self, id: &str) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM meetings WHERE id=?1)",
                [id],
                |row| row.get(0),
            )?)
        })
    }

    pub fn saved_segment(
        &self,
        meeting_id: &str,
        id: &str,
    ) -> DbResult<Option<(MeetingSegment, Option<String>)>> {
        let rules = self.transcript_corrections(meeting_id)?;
        self.db.with_conn(|conn| Ok(conn.query_row(
            "SELECT s.id,s.meeting_id,s.seq,s.channel,s.start_ms,s.end_ms,s.text,
                    s.speaker_id,s.speaker_label,s.speaker_pinned,s.confidence,s.created_at,p.speaker_key
             FROM meeting_segments s LEFT JOIN meeting_speakers p
               ON p.id=s.speaker_id AND p.meeting_id=s.meeting_id
             WHERE s.meeting_id=?1 AND s.id=?2", [meeting_id,id],
            |row| {
                let mut segment = row_to_segment(row)?;
                rules.project(&segment.id, &mut segment.text);
                Ok((segment,row.get(12)?))
            }
        ).optional()?))
    }

    /// Dashboard order is (time, id), independent of the order in which
    /// channels were committed. Resolve speaker keys in the same query.
    pub fn transcript_page(
        &self,
        meeting_id: &str,
        after: Option<(i64, String)>,
        limit: usize,
    ) -> DbResult<Vec<(MeetingSegment, Option<String>)>> {
        let rules = self.transcript_corrections(meeting_id)?;
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT s.id,s.meeting_id,s.seq,s.channel,s.start_ms,s.end_ms,s.text,
                        s.speaker_id,s.speaker_label,s.speaker_pinned,s.confidence,s.created_at,p.speaker_key
                 FROM meeting_segments s LEFT JOIN meeting_speakers p
                   ON p.id=s.speaker_id AND p.meeting_id=s.meeting_id
                 WHERE s.meeting_id=?1 AND (s.start_ms,s.id) > (?2,?3)
                 ORDER BY s.start_ms,s.id LIMIT ?4"
            )?;
            let (start, id) = after.unwrap_or((i64::MIN, String::new()));
            let rows = stmt.query_map(params![meeting_id, start, id, limit.min(1001) as i64],
                |row| {
                    let mut segment = row_to_segment(row)?;
                    rules.project(&segment.id, &mut segment.text);
                    Ok((segment,row.get(12)?))
                })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Fetch only correction metadata for the reader, avoiding large report
    /// bodies and unrelated dashboard cards on each transcript page.
    fn transcript_corrections(
        &self,
        id: &str,
    ) -> DbResult<ow_core::term_corrections::TranscriptCorrections> {
        let raw: Option<String> = self.db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT CASE WHEN json_valid(state_json) THEN json_object(
                  'term_corrections',json_extract(state_json,'$.term_corrections'),
                  'cards',json_object('user_notes',json_extract(state_json,'$.cards.user_notes'))
              ) END FROM meetings WHERE id=?1",
                    [id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten())
        })?;
        let Some(raw) = raw else {
            return Ok(Default::default());
        };
        Ok(
            ow_core::term_corrections::TranscriptCorrections::from_state(&serde_json::from_str(
                &raw,
            )?),
        )
    }

    /// Text as displayed. Editing, import and re-decode use the untouched rows.
    pub fn displayed_segments(&self, id: &str) -> DbResult<Vec<MeetingSegment>> {
        let mut rows = self.list_segments(id)?;
        let rules = self.transcript_corrections(id)?;
        for row in &mut rows {
            rules.project(&row.id, &mut row.text);
        }
        Ok(rows)
    }

    /// List all raw transcript segments for a meeting in chronological order.
    pub fn list_segments(&self, meeting_id: &str) -> DbResult<Vec<MeetingSegment>> {
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id, meeting_id, seq, channel, start_ms, end_ms, text,
                       speaker_id, speaker_label, speaker_pinned, confidence, created_at
                FROM meeting_segments
                WHERE meeting_id = ?1
                ORDER BY start_ms ASC, seq ASC, id ASC
                "#,
            )?;
            let rows = stmt.query_map(params![meeting_id], row_to_segment)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Update the transcript text of a segment (triggers update `meeting_segments_fts`).
    pub fn update_segment_text(&self, segment_id: &str, text: &str) -> DbResult<MeetingSegment> {
        self.db.with_tx(|tx| {
            let affected = tx.execute(
                "UPDATE meeting_segments SET text = ?1 WHERE id = ?2",
                params![text, segment_id],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    kind: "meeting_segment",
                    id: segment_id.to_owned(),
                });
            }
            tx.query_row(
                r#"
                SELECT id, meeting_id, seq, channel, start_ms, end_ms, text,
                       speaker_id, speaker_label, speaker_pinned, confidence, created_at
                FROM meeting_segments WHERE id = ?1
                "#,
                params![segment_id],
                row_to_segment,
            )
            .map_err(DbError::from)
        })
    }

    /// Assign a speaker to a segment and optionally pin it against re-diarization.
    pub fn assign_segment_speaker(
        &self,
        segment_id: &str,
        speaker_id: Option<&str>,
        speaker_label: Option<&str>,
        pinned: bool,
    ) -> DbResult<MeetingSegment> {
        self.db.with_tx(|tx| {
            let resolved_label = match (speaker_label, speaker_id) {
                (Some(lbl), _) => Some(lbl.to_owned()),
                (None, Some(sid)) => tx
                    .query_row(
                        "SELECT display_name FROM meeting_speakers WHERE id = ?1",
                        params![sid],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?,
                (None, None) => None,
            };

            let affected = tx.execute(
                "UPDATE meeting_segments SET speaker_id = ?1, speaker_label = ?2, speaker_pinned = ?3 WHERE id = ?4",
                params![speaker_id, resolved_label, i64::from(pinned), segment_id],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    kind: "meeting_segment",
                    id: segment_id.to_owned(),
                });
            }
            tx.query_row(
                r#"
                SELECT id, meeting_id, seq, channel, start_ms, end_ms, text,
                       speaker_id, speaker_label, speaker_pinned, confidence, created_at
                FROM meeting_segments WHERE id = ?1
                "#,
                params![segment_id],
                row_to_segment,
            )
            .map_err(DbError::from)
        })
    }

    /// Delete a single segment.
    pub fn delete_segment(&self, segment_id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected = tx.execute(
                "DELETE FROM meeting_segments WHERE id = ?1",
                params![segment_id],
            )?;
            Ok(affected > 0)
        })
    }

    // -------------------------------------------------------------------------
    // Insights (`meeting_insights`)
    // -------------------------------------------------------------------------

    /// Add an insight to a meeting.
    pub fn add_insight(&self, input: NewMeetingInsight) -> DbResult<MeetingInsight> {
        let kind = input.kind.trim().to_owned();
        if kind.is_empty() {
            return Err(DbError::Validation(
                "insight kind must not be empty".to_owned(),
            ));
        }
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let status = input
            .status
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "active".to_owned());
        let evidence_json = input.evidence_json.unwrap_or_else(|| "[]".to_owned());
        let now = Utc::now();
        let now_str = format_utc(now);

        self.db.with_tx(|tx| {
            tx.execute(
                r#"
                INSERT INTO meeting_insights (
                    id, meeting_id, kind, title, content, status, confidence, evidence_json, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                "#,
                params![
                    id,
                    input.meeting_id,
                    kind,
                    input.title,
                    input.content,
                    status,
                    input.confidence,
                    evidence_json,
                    now_str,
                    now_str,
                ],
            )?;
            Ok(())
        })?;

        Ok(MeetingInsight {
            id,
            meeting_id: input.meeting_id,
            kind,
            title: input.title,
            content: input.content,
            status,
            confidence: input.confidence,
            evidence_json,
            created_at: now,
            updated_at: now,
        })
    }

    /// List insights for a meeting (optionally filtered by `kind`).
    pub fn list_insights(
        &self,
        meeting_id: &str,
        kind: Option<&str>,
    ) -> DbResult<Vec<MeetingInsight>> {
        self.db.with_conn(|conn| {
            let mut out = Vec::new();
            if let Some(k) = kind.filter(|s| !s.trim().is_empty()) {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT id, meeting_id, kind, title, content, status, confidence, evidence_json, created_at, updated_at
                    FROM meeting_insights
                    WHERE meeting_id = ?1 AND kind = ?2
                    ORDER BY created_at ASC, id ASC
                    "#,
                )?;
                let rows = stmt.query_map(params![meeting_id, k.trim()], row_to_insight)?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT id, meeting_id, kind, title, content, status, confidence, evidence_json, created_at, updated_at
                    FROM meeting_insights
                    WHERE meeting_id = ?1
                    ORDER BY created_at ASC, id ASC
                    "#,
                )?;
                let rows = stmt.query_map(params![meeting_id], row_to_insight)?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    /// Update an insight's title, content, and status.
    pub fn update_insight(
        &self,
        insight_id: &str,
        title: Option<&str>,
        content: Option<&str>,
        status: Option<&str>,
    ) -> DbResult<MeetingInsight> {
        let now = Utc::now();
        let now_str = format_utc(now);

        self.db.with_tx(|tx| {
            let mut insight = tx
                .query_row(
                    r#"
                    SELECT id, meeting_id, kind, title, content, status, confidence, evidence_json, created_at, updated_at
                    FROM meeting_insights WHERE id = ?1
                    "#,
                    params![insight_id],
                    row_to_insight,
                )
                .optional()?
                .ok_or_else(|| DbError::NotFound {
                    kind: "meeting_insight",
                    id: insight_id.to_owned(),
                })?;

            if let Some(t) = title {
                insight.title = t.to_owned();
            }
            if let Some(c) = content {
                insight.content = c.to_owned();
            }
            if let Some(s) = status {
                insight.status = s.to_owned();
            }
            insight.updated_at = now;

            tx.execute(
                "UPDATE meeting_insights SET title = ?1, content = ?2, status = ?3, updated_at = ?4 WHERE id = ?5",
                params![insight.title, insight.content, insight.status, now_str, insight.id],
            )?;
            Ok(insight)
        })
    }

    /// Delete an insight by ID.
    pub fn delete_insight(&self, insight_id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected = tx.execute(
                "DELETE FROM meeting_insights WHERE id = ?1",
                params![insight_id],
            )?;
            Ok(affected > 0)
        })
    }

    // -------------------------------------------------------------------------
    // Cards (`meeting_cards`)
    // -------------------------------------------------------------------------

    /// Create or update a meeting dashboard card (incrementing `revision` on update).
    pub fn upsert_card(&self, input: UpsertMeetingCard) -> DbResult<MeetingCard> {
        let card_type = input.card_type.trim().to_owned();
        if card_type.is_empty() {
            return Err(DbError::Validation(
                "card_type must not be empty".to_owned(),
            ));
        }
        let status = input
            .status
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "proposed".to_owned());
        let author_type = input
            .author_type
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "agent".to_owned());
        let evidence_json = input.evidence_json.unwrap_or_else(|| "[]".to_owned());
        let now = Utc::now();
        let now_str = format_utc(now);

        self.db.with_tx(|tx| {
            if let Some(existing_id) = input.id.as_deref().filter(|s| !s.trim().is_empty()) {
                let existing: Option<(i64, String)> = tx
                    .query_row(
                        "SELECT revision, created_at FROM meeting_cards WHERE id = ?1",
                        params![existing_id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;

                if let Some((rev, created_raw)) = existing {
                    let next_rev = rev + 1;
                    tx.execute(
                        r#"
                        UPDATE meeting_cards
                        SET card_type = ?1, title = ?2, body = ?3, data_json = ?4,
                            status = ?5, author_type = ?6, pinned = ?7, revision = ?8,
                            evidence_json = ?9, updated_at = ?10
                        WHERE id = ?11
                        "#,
                        params![
                            card_type,
                            input.title,
                            input.body,
                            input.data_json,
                            status,
                            author_type,
                            i64::from(input.pinned),
                            next_rev,
                            evidence_json,
                            now_str,
                            existing_id,
                        ],
                    )?;
                    return Ok(MeetingCard {
                        id: existing_id.to_owned(),
                        meeting_id: input.meeting_id,
                        card_type,
                        title: input.title,
                        body: input.body,
                        data_json: input.data_json,
                        status,
                        author_type,
                        pinned: input.pinned,
                        revision: next_rev,
                        evidence_json,
                        created_at: parse_utc(&created_raw).unwrap_or(now),
                        updated_at: now,
                    });
                }
            }

            let id = input
                .id
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            tx.execute(
                r#"
                INSERT INTO meeting_cards (
                    id, meeting_id, card_type, title, body, data_json, status,
                    author_type, pinned, revision, evidence_json, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11, ?12)
                "#,
                params![
                    id,
                    input.meeting_id,
                    card_type,
                    input.title,
                    input.body,
                    input.data_json,
                    status,
                    author_type,
                    i64::from(input.pinned),
                    evidence_json,
                    now_str,
                    now_str,
                ],
            )?;
            Ok(MeetingCard {
                id,
                meeting_id: input.meeting_id,
                card_type,
                title: input.title,
                body: input.body,
                data_json: input.data_json,
                status,
                author_type,
                pinned: input.pinned,
                revision: 1,
                evidence_json,
                created_at: now,
                updated_at: now,
            })
        })
    }

    /// List dashboard cards for a meeting (pinned first, then creation order).
    pub fn list_cards(&self, meeting_id: &str) -> DbResult<Vec<MeetingCard>> {
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT id, meeting_id, card_type, title, body, data_json, status,
                       author_type, pinned, revision, evidence_json, created_at, updated_at
                FROM meeting_cards
                WHERE meeting_id = ?1
                ORDER BY pinned DESC, created_at ASC, id ASC
                "#,
            )?;
            let rows = stmt.query_map(params![meeting_id], row_to_card)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Delete a card by ID.
    pub fn delete_card(&self, card_id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected =
                tx.execute("DELETE FROM meeting_cards WHERE id = ?1", params![card_id])?;
            Ok(affected > 0)
        })
    }

    // -------------------------------------------------------------------------
    // Questions (`meeting_questions`)
    // -------------------------------------------------------------------------

    /// Add an open question to a meeting.
    pub fn add_question(&self, input: NewMeetingQuestion) -> DbResult<MeetingQuestion> {
        let question = input.question.trim().to_owned();
        if question.is_empty() {
            return Err(DbError::Validation(
                "meeting question must not be empty".to_owned(),
            ));
        }
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let asked_at = input.asked_at.unwrap_or_else(Utc::now);
        let evidence_json = input.evidence_json.unwrap_or_else(|| "[]".to_owned());

        self.db.with_tx(|tx| {
            tx.execute(
                r#"
                INSERT INTO meeting_questions (
                    id, meeting_id, question, status, answer_text, answer_source,
                    answer_confidence, suggested_answer, evidence_json, asked_at,
                    resolved_at, resolved_by
                ) VALUES (?1, ?2, ?3, 'open', NULL, NULL, NULL, ?4, ?5, ?6, NULL, NULL)
                "#,
                params![
                    id,
                    input.meeting_id,
                    question,
                    input.suggested_answer,
                    evidence_json,
                    format_utc(asked_at),
                ],
            )?;
            Ok(())
        })?;

        Ok(MeetingQuestion {
            id,
            meeting_id: input.meeting_id,
            question,
            status: "open".to_owned(),
            answer_text: None,
            answer_source: None,
            answer_confidence: None,
            suggested_answer: input.suggested_answer,
            evidence_json,
            asked_at,
            resolved_at: None,
            resolved_by: None,
        })
    }

    /// List questions for a meeting (optionally filtered by status: `open`, `resolved`, `dismissed`).
    pub fn list_questions(
        &self,
        meeting_id: &str,
        status: Option<&str>,
    ) -> DbResult<Vec<MeetingQuestion>> {
        self.db.with_conn(|conn| {
            let mut out = Vec::new();
            if let Some(st) = status.filter(|s| !s.trim().is_empty()) {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT id, meeting_id, question, status, answer_text, answer_source,
                           answer_confidence, suggested_answer, evidence_json, asked_at,
                           resolved_at, resolved_by
                    FROM meeting_questions
                    WHERE meeting_id = ?1 AND status = ?2
                    ORDER BY asked_at ASC, id ASC
                    "#,
                )?;
                let rows = stmt.query_map(params![meeting_id, st.trim()], row_to_question)?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT id, meeting_id, question, status, answer_text, answer_source,
                           answer_confidence, suggested_answer, evidence_json, asked_at,
                           resolved_at, resolved_by
                    FROM meeting_questions
                    WHERE meeting_id = ?1
                    ORDER BY asked_at ASC, id ASC
                    "#,
                )?;
                let rows = stmt.query_map(params![meeting_id], row_to_question)?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    /// Resolve a meeting question with an answer and attribution.
    pub fn resolve_question(
        &self,
        question_id: &str,
        answer_text: &str,
        answer_source: &str,
        confidence: Option<f64>,
        resolved_by: Option<&str>,
    ) -> DbResult<MeetingQuestion> {
        let resolved_at = Utc::now();
        self.db.with_tx(|tx| {
            let affected = tx.execute(
                r#"
                UPDATE meeting_questions
                SET status = 'resolved',
                    answer_text = ?1,
                    answer_source = ?2,
                    answer_confidence = ?3,
                    resolved_at = ?4,
                    resolved_by = ?5
                WHERE id = ?6
                "#,
                params![
                    answer_text,
                    answer_source,
                    confidence,
                    format_utc(resolved_at),
                    resolved_by,
                    question_id,
                ],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    kind: "meeting_question",
                    id: question_id.to_owned(),
                });
            }
            tx.query_row(
                r#"
                SELECT id, meeting_id, question, status, answer_text, answer_source,
                       answer_confidence, suggested_answer, evidence_json, asked_at,
                       resolved_at, resolved_by
                FROM meeting_questions WHERE id = ?1
                "#,
                params![question_id],
                row_to_question,
            )
            .map_err(DbError::from)
        })
    }

    /// Mark a question as dismissed.
    pub fn dismiss_question(
        &self,
        question_id: &str,
        dismissed_by: Option<&str>,
    ) -> DbResult<MeetingQuestion> {
        let resolved_at = Utc::now();
        self.db.with_tx(|tx| {
            let affected = tx.execute(
                "UPDATE meeting_questions SET status = 'dismissed', resolved_at = ?1, resolved_by = ?2 WHERE id = ?3",
                params![format_utc(resolved_at), dismissed_by, question_id],
            )?;
            if affected == 0 {
                return Err(DbError::NotFound {
                    kind: "meeting_question",
                    id: question_id.to_owned(),
                });
            }
            tx.query_row(
                r#"
                SELECT id, meeting_id, question, status, answer_text, answer_source,
                       answer_confidence, suggested_answer, evidence_json, asked_at,
                       resolved_at, resolved_by
                FROM meeting_questions WHERE id = ?1
                "#,
                params![question_id],
                row_to_question,
            )
            .map_err(DbError::from)
        })
    }

    /// Delete a question by ID.
    pub fn delete_question(&self, question_id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let affected = tx.execute(
                "DELETE FROM meeting_questions WHERE id = ?1",
                params![question_id],
            )?;
            Ok(affected > 0)
        })
    }

    // -------------------------------------------------------------------------
    // FTS5 Search across meeting transcripts, notes, insights, and cards
    // -------------------------------------------------------------------------

    /// Full-text FTS5 search over meeting transcript segments (`meeting_segments_fts`).
    pub fn search_transcripts(
        &self,
        query: &str,
        options: &MeetingSearchOptions,
    ) -> DbResult<Vec<MeetingSearchHit>> {
        self.search_transcripts_by_origin(query, options, crate::OriginFilter::LocalOnly)
    }

    pub fn search_transcripts_by_origin(
        &self,
        query: &str,
        options: &MeetingSearchOptions,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Vec<MeetingSearchHit>> {
        let Some(escaped) = escape_fts5_query(query, options.prefix_last) else {
            return Ok(Vec::new());
        };
        let limit = options.limit.clamp(1, 500) as i64;

        self.db.with_read(|conn| {
            let mut sql = String::from(
                "SELECT ms.id, ms.meeting_id, m.title, ms.speaker_label, ms.start_ms, \
                        bm25(meeting_segments_fts) AS rank, \
                        snippet(meeting_segments_fts, 0, '[', ']', '...', 14) AS excerpt \
                 FROM meeting_segments_fts \
                 JOIN meeting_segments ms ON ms.rowid = meeting_segments_fts.rowid \
                 JOIN meetings m ON m.id = ms.meeting_id \
                 WHERE meeting_segments_fts MATCH ?",
            );
            let mut params = vec![SqlValue::Text(escaped)];
            append_meeting_scope(&mut sql, &mut params, "m.id", options);
            if let Some(cond) = origin.predicate(conn, "meetings", "m", &mut params)? {
                sql.push_str(&format!(" AND {cond}"));
            }
            sql.push_str(" ORDER BY rank ASC, m.started_at DESC, ms.start_ms ASC LIMIT ?");
            params.push(SqlValue::Integer(limit));

            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
                Ok(MeetingSearchHit {
                    kind: MeetingSearchKind::Segment,
                    item_id: row.get(0)?,
                    meeting_id: row.get(1)?,
                    meeting_title: row.get(2)?,
                    speaker_label: row.get(3)?,
                    start_ms: row.get(4)?,
                    rank: row.get(5)?,
                    snippet: row.get(6)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Full-text FTS5 search over meeting titles, notes, summaries, insights, and cards.
    pub fn search_notes(
        &self,
        query: &str,
        options: &MeetingSearchOptions,
    ) -> DbResult<Vec<MeetingSearchHit>> {
        self.search_notes_by_origin(query, options, crate::OriginFilter::LocalOnly)
    }

    pub fn search_notes_by_origin(
        &self,
        query: &str,
        options: &MeetingSearchOptions,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Vec<MeetingSearchHit>> {
        let Some(escaped) = escape_fts5_query(query, options.prefix_last) else {
            return Ok(Vec::new());
        };
        let limit = options.limit.clamp(1, 500);

        self.db.with_read(|conn| {
            let mut hits = Vec::new();

            // 1. meetings_fts (title, notes, summary)
            {
                let mut sql = String::from(
                    "SELECT m.id, m.title, bm25(meetings_fts, 2.0, 1.0, 1.5) AS rank, \
                            snippet(meetings_fts, -1, '[', ']', '...', 14) AS excerpt \
                     FROM meetings_fts \
                     JOIN meetings m ON m.rowid = meetings_fts.rowid \
                     WHERE meetings_fts MATCH ?",
                );
                let mut params = vec![SqlValue::Text(escaped.clone())];
                append_meeting_scope(&mut sql, &mut params, "m.id", options);
                if let Some(cond) = origin.predicate(conn, "meetings", "m", &mut params)? {
                    sql.push_str(&format!(" AND {cond}"));
                }
                sql.push_str(" ORDER BY rank ASC LIMIT ?");
                params.push(SqlValue::Integer(limit as i64));

                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
                    let meeting_id: String = row.get(0)?;
                    Ok(MeetingSearchHit {
                        kind: MeetingSearchKind::MeetingNotes,
                        item_id: meeting_id.clone(),
                        meeting_id,
                        meeting_title: row.get(1)?,
                        speaker_label: None,
                        start_ms: None,
                        rank: row.get(2)?,
                        snippet: row.get(3)?,
                    })
                })?;
                for row in rows {
                    hits.push(row?);
                }
            }

            // 2. meeting_insights_fts (title, content)
            {
                let mut sql = String::from(
                    "SELECT i.id, i.meeting_id, m.title, bm25(meeting_insights_fts) AS rank, \
                            snippet(meeting_insights_fts, -1, '[', ']', '...', 14) AS excerpt \
                     FROM meeting_insights_fts \
                     JOIN meeting_insights i ON i.rowid = meeting_insights_fts.rowid \
                     JOIN meetings m ON m.id = i.meeting_id \
                     WHERE meeting_insights_fts MATCH ?",
                );
                let mut params = vec![SqlValue::Text(escaped.clone())];
                append_meeting_scope(&mut sql, &mut params, "m.id", options);
                if let Some(cond) = origin.predicate(conn, "meetings", "m", &mut params)? {
                    sql.push_str(&format!(" AND {cond}"));
                }
                sql.push_str(" ORDER BY rank ASC LIMIT ?");
                params.push(SqlValue::Integer(limit as i64));

                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
                    Ok(MeetingSearchHit {
                        kind: MeetingSearchKind::Insight,
                        item_id: row.get(0)?,
                        meeting_id: row.get(1)?,
                        meeting_title: row.get(2)?,
                        speaker_label: None,
                        start_ms: None,
                        rank: row.get(3)?,
                        snippet: row.get(4)?,
                    })
                })?;
                for row in rows {
                    hits.push(row?);
                }
            }

            // 3. meeting_cards_fts (title, body)
            {
                let mut sql = String::from(
                    "SELECT c.id, c.meeting_id, m.title, bm25(meeting_cards_fts) AS rank, \
                            snippet(meeting_cards_fts, -1, '[', ']', '...', 14) AS excerpt \
                     FROM meeting_cards_fts \
                     JOIN meeting_cards c ON c.rowid = meeting_cards_fts.rowid \
                     JOIN meetings m ON m.id = c.meeting_id \
                     WHERE meeting_cards_fts MATCH ? AND c.status != 'removed'",
                );
                let mut params = vec![SqlValue::Text(escaped)];
                append_meeting_scope(&mut sql, &mut params, "m.id", options);
                if let Some(cond) = origin.predicate(conn, "meetings", "m", &mut params)? {
                    sql.push_str(&format!(" AND {cond}"));
                }
                sql.push_str(" ORDER BY rank ASC LIMIT ?");
                params.push(SqlValue::Integer(limit as i64));

                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
                    Ok(MeetingSearchHit {
                        kind: MeetingSearchKind::Card,
                        item_id: row.get(0)?,
                        meeting_id: row.get(1)?,
                        meeting_title: row.get(2)?,
                        speaker_label: None,
                        start_ms: None,
                        rank: row.get(3)?,
                        snippet: row.get(4)?,
                    })
                })?;
                for row in rows {
                    hits.push(row?);
                }
            }

            hits.sort_by(|a, b| a.rank.total_cmp(&b.rank));
            hits.truncate(limit);
            Ok(hits)
        })
    }

    /// Unified FTS5 search across meeting transcripts, notes, summaries, insights, and cards.
    pub fn search_all(
        &self,
        query: &str,
        options: &MeetingSearchOptions,
    ) -> DbResult<Vec<MeetingSearchHit>> {
        self.search_all_by_origin(query, options, crate::OriginFilter::LocalOnly)
    }

    pub fn search_all_by_origin(
        &self,
        query: &str,
        options: &MeetingSearchOptions,
        origin: crate::OriginFilter<'_>,
    ) -> DbResult<Vec<MeetingSearchHit>> {
        let mut hits = self.search_transcripts_by_origin(query, options, origin)?;
        hits.extend(self.search_notes_by_origin(query, options, origin)?);
        hits.sort_by(|a, b| a.rank.total_cmp(&b.rank));
        hits.truncate(options.limit.clamp(1, 500));
        Ok(hits)
    }

    /// Substring search over meeting `title`, `state_json`, `started_at`, `status`, and
    /// transcript segment `text` using escaped SQLite `LIKE '%needle%' ESCAPE '\'`
    /// (`meeting/persist/repository.py::_search_filter`), returning sorted meeting IDs.
    pub fn search_substring_ids(&self, needle: &str) -> DbResult<Vec<String>> {
        let escaped = crate::history::escape_sql_like(needle);
        let pattern = format!("%{escaped}%");
        self.db.with_read(|conn| {
            let mut stmt = conn.prepare(
                r#"
                SELECT DISTINCT m.id
                FROM meetings m
                WHERE m.title LIKE ?1 ESCAPE '\'
                   OR COALESCE(m.state_json, '') LIKE ?1 ESCAPE '\'
                   OR m.started_at LIKE ?1 ESCAPE '\'
                   OR m.status LIKE ?1 ESCAPE '\'
                   OR EXISTS (
                       SELECT 1 FROM meeting_segments s
                       WHERE s.meeting_id = m.id
                         AND s.text LIKE ?1 ESCAPE '\'
                   )
                ORDER BY m.id ASC
                "#,
            )?;
            let ids = stmt
                .query_map(params![pattern], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ids)
        })
    }
}

// =============================================================================
// Internal helpers
// =============================================================================

fn append_meeting_scope(
    sql: &mut String,
    params: &mut Vec<SqlValue>,
    col: &str,
    options: &MeetingSearchOptions,
) {
    if let Some(mid) = options.meeting_id.as_deref()
        && !mid.trim().is_empty()
    {
        sql.push_str(&format!(" AND {col} = ?"));
        params.push(SqlValue::Text(mid.trim().to_owned()));
    }
    if let Some(ex) = options.exclude_meeting_id.as_deref()
        && !ex.trim().is_empty()
    {
        sql.push_str(&format!(" AND {col} != ?"));
        params.push(SqlValue::Text(ex.trim().to_owned()));
    }
}

fn row_to_meeting(row: &Row<'_>) -> rusqlite::Result<Meeting> {
    let started_raw: String = row.get(3)?;
    let ended_raw: Option<String> = row.get(4)?;
    let tags_json: String = row.get(13)?;
    let created_raw: String = row.get(15)?;
    let updated_raw: String = row.get(16)?;

    Ok(Meeting {
        id: row.get(0)?,
        title: row.get(1)?,
        status: row.get(2)?,
        started_at: parse_utc(&started_raw).unwrap_or_else(Utc::now),
        ended_at: ended_raw.as_deref().and_then(parse_utc),
        paused_total_ms: row.get(5)?,
        notes: row.get(6)?,
        summary: row.get(7)?,
        asr_model: row.get(8)?,
        agent_provider: row.get(9)?,
        agent_model: row.get(10)?,
        spool_dir: row.get(11)?,
        state_json: row.get(12)?,
        tags: serde_json::from_str(&tags_json).unwrap_or_default(),
        metadata_json: row.get(14)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}

fn row_to_speaker(row: &Row<'_>) -> rusqlite::Result<MeetingSpeaker> {
    let created_raw: String = row.get(7)?;
    let updated_raw: String = row.get(8)?;
    Ok(MeetingSpeaker {
        id: row.get(0)?,
        meeting_id: row.get(1)?,
        speaker_key: row.get(2)?,
        display_name: row.get(3)?,
        role: row.get(4)?,
        is_provisional: row.get::<_, i64>(5)? != 0,
        color: row.get(6)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}

fn row_to_segment(row: &Row<'_>) -> rusqlite::Result<MeetingSegment> {
    let created_raw: String = row.get(11)?;
    Ok(MeetingSegment {
        id: row.get(0)?,
        meeting_id: row.get(1)?,
        seq: row.get(2)?,
        channel: row.get(3)?,
        start_ms: row.get(4)?,
        end_ms: row.get(5)?,
        text: row.get(6)?,
        speaker_id: row.get(7)?,
        speaker_label: row.get(8)?,
        speaker_pinned: row.get::<_, i64>(9)? != 0,
        confidence: row.get(10)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
    })
}

fn row_to_insight(row: &Row<'_>) -> rusqlite::Result<MeetingInsight> {
    let created_raw: String = row.get(8)?;
    let updated_raw: String = row.get(9)?;
    Ok(MeetingInsight {
        id: row.get(0)?,
        meeting_id: row.get(1)?,
        kind: row.get(2)?,
        title: row.get(3)?,
        content: row.get(4)?,
        status: row.get(5)?,
        confidence: row.get(6)?,
        evidence_json: row.get(7)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}

fn row_to_card(row: &Row<'_>) -> rusqlite::Result<MeetingCard> {
    let created_raw: String = row.get(11)?;
    let updated_raw: String = row.get(12)?;
    Ok(MeetingCard {
        id: row.get(0)?,
        meeting_id: row.get(1)?,
        card_type: row.get(2)?,
        title: row.get(3)?,
        body: row.get(4)?,
        data_json: row.get(5)?,
        status: row.get(6)?,
        author_type: row.get(7)?,
        pinned: row.get::<_, i64>(8)? != 0,
        revision: row.get(9)?,
        evidence_json: row.get(10)?,
        created_at: parse_utc(&created_raw).unwrap_or_else(Utc::now),
        updated_at: parse_utc(&updated_raw).unwrap_or_else(Utc::now),
    })
}

fn row_to_question(row: &Row<'_>) -> rusqlite::Result<MeetingQuestion> {
    let asked_raw: String = row.get(9)?;
    let resolved_raw: Option<String> = row.get(10)?;
    Ok(MeetingQuestion {
        id: row.get(0)?,
        meeting_id: row.get(1)?,
        question: row.get(2)?,
        status: row.get(3)?,
        answer_text: row.get(4)?,
        answer_source: row.get(5)?,
        answer_confidence: row.get(6)?,
        suggested_answer: row.get(7)?,
        evidence_json: row.get(8)?,
        asked_at: parse_utc(&asked_raw).unwrap_or_else(Utc::now),
        resolved_at: resolved_raw.as_deref().and_then(parse_utc),
        resolved_by: row.get(11)?,
    })
}
