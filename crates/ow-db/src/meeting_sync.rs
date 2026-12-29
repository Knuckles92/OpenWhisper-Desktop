//! Meeting transcript reconciliation, evidence remapping, content summaries, and
//! paired-computer origin row sync (`meeting/persist/repository.py`, M7.7 & M9.4).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::{DbError, DbResult};

/// Minimum time-interval Intersection-over-Union required to match a live segment to an offline one.
pub const MIN_MATCH_IOU: f64 = 0.25;

/// Known meeting state card keys remapped during offline transcript reconciliation.
const KNOWN_STATE_CARDS: &[&str] = &[
    "key_points",
    "decisions",
    "risks",
    "user_notes",
    "action_items",
    "timeline",
];

// =============================================================================
// Pure reconciliation, evidence remapping & content summary helpers
// =============================================================================

/// Intersection-over-Union of two time intervals `[a_start, a_end]` and `[b_start, b_end]`.
///
/// Returns `0.0` for empty, disjoint, or inverted intervals.
#[must_use]
pub fn interval_iou(a_start: f64, a_end: f64, b_start: f64, b_end: f64) -> f64 {
    let inter = a_end.min(b_end) - a_start.max(b_start);
    if inter <= 0.0 {
        return 0.0;
    }
    let union = (a_end - a_start).max(0.0) + (b_end - b_start).max(0.0) - inter;
    if union <= 0.0 {
        return 0.0;
    }
    inter / union
}

/// Snapshot of an existing live segment before offline re-transcription replacement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveSegmentRef {
    pub id: String,
    pub start_s: f64,
    pub end_s: f64,
    pub pinned: bool,
    pub speaker_participant_id: Option<String>,
    pub speaker_source: String,
    pub channel: String,
}

/// Offline replacement transcript segment whose speaker metadata may be preserved from live rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OfflineTranscriptSegment {
    pub segment_id: String,
    pub meeting_id: String,
    pub chunk_id: Option<i64>,
    pub channel: String,
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
    pub speaker_participant_id: Option<String>,
    pub speaker_source: String,
    pub speaker_pinned: bool,
}

/// Result of [`match_live_to_offline`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveToOfflineMatch {
    /// Ordered `(old_segment_id, new_segment_id)` pairs in matching order.
    pub id_map: Vec<(String, String)>,
    /// Sorted set of old segment IDs consumed by a match.
    pub used_old: Vec<String>,
}

/// Time and audio track of a single utterance. The matcher does not need the
/// transcript text, speaker vectors, or copies of the session audio.
#[derive(Clone, Copy)]
pub struct SegmentInterval<'a> {
    pub channel: &'a str,
    pub start_s: f64,
    pub end_s: f64,
}

pub struct TranscriptAlignment {
    /// Successful pairs ordered by descending overlap, old index and new index.
    pub pairs: Vec<(usize, usize)>,
    /// An unmatched line can still cite a passage when exactly one
    /// interval qualifies. This fallback never transfers a speaker.
    pub unique_new_for_old: Vec<Option<usize>>,
}

/// Match the strongest same-track overlaps first. Equal overlaps favor the
/// later original indices, just like Python's reverse tuple sort. Indexing
/// by channel and prefix maximum end avoids a full scan for every turn.
#[must_use]
pub fn align_transcript(
    old: &[SegmentInterval<'_>],
    new: &[SegmentInterval<'_>],
) -> TranscriptAlignment {
    let mut channels = BTreeMap::<&str, Vec<(usize, f64)>>::new();
    for (i, line) in new.iter().enumerate() {
        channels
            .entry(line.channel)
            .or_default()
            .push((i, line.end_s));
    }
    for rows in channels.values_mut() {
        rows.sort_by(|a, b| new[a.0].start_s.total_cmp(&new[b.0].start_s));
        let mut end = f64::NEG_INFINITY;
        for (_, max_end) in rows {
            end = end.max(*max_end);
            *max_end = end;
        }
    }
    let mut pairs = Vec::new();
    let mut unique_new_for_old = vec![None; old.len()];
    for (oi, line) in old.iter().enumerate() {
        let Some(rows) = channels.get(line.channel) else {
            continue;
        };
        let start = rows.partition_point(|(_, end)| *end <= line.start_s);
        let before = pairs.len();
        for &(ni, _) in &rows[start..] {
            let item = &new[ni];
            if item.start_s >= line.end_s {
                break;
            }
            let score = interval_iou(line.start_s, line.end_s, item.start_s, item.end_s);
            if score >= MIN_MATCH_IOU {
                pairs.push((score, oi, ni));
            }
        }
        if pairs.len() == before + 1 {
            unique_new_for_old[oi] = Some(pairs[before].2);
        }
    }
    pairs.sort_unstable_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });
    let mut matched = vec![false; old.len()];
    let mut old_for_new = vec![None; new.len()];
    let mut selected = Vec::new();
    for (_, oi, ni) in pairs {
        if !matched[oi] && old_for_new[ni].is_none() {
            selected.push((oi, ni));
            matched[oi] = true;
            old_for_new[ni] = Some(oi);
        }
    }
    TranscriptAlignment {
        pairs: selected,
        unique_new_for_old,
    }
}

fn align_rows(old: &[LiveSegmentRef], new: &[OfflineTranscriptSegment]) -> TranscriptAlignment {
    let old: Vec<_> = old
        .iter()
        .map(|s| SegmentInterval {
            channel: &s.channel,
            start_s: s.start_s,
            end_s: s.end_s,
        })
        .collect();
    let new: Vec<_> = new
        .iter()
        .map(|s| SegmentInterval {
            channel: &s.channel,
            start_s: s.start_s,
            end_s: s.end_s,
        })
        .collect();
    align_transcript(&old, &new)
}

/// Pair existing live segments to newly decoded offline segments on the same channel,
/// preserving pinned human speaker assignments and backfilling unlabeled offline rows
/// (`meeting/persist/repository.py::_match_live_to_offline`).
#[must_use]
pub fn match_live_to_offline(
    old_items: &[LiveSegmentRef],
    new_items: &mut [OfflineTranscriptSegment],
) -> LiveToOfflineMatch {
    let mut id_map: Vec<(String, String)> = Vec::new();
    let mut used_old: BTreeSet<String> = BTreeSet::new();

    let matches = align_rows(old_items, new_items);
    for (idx, ni) in matches.pairs {
        let seg = &mut new_items[ni];
        let old = &old_items[idx];
        used_old.insert(old.id.clone());
        id_map.push((old.id.clone(), seg.segment_id.clone()));
        if old.pinned
            || (old
                .speaker_participant_id
                .as_deref()
                .is_some_and(|s| !s.is_empty())
                && seg
                    .speaker_participant_id
                    .as_deref()
                    .is_none_or(str::is_empty))
        {
            seg.speaker_participant_id
                .clone_from(&old.speaker_participant_id);
            seg.speaker_source.clone_from(&old.speaker_source);
            seg.speaker_pinned = old.pinned;
        }
    }

    LiveToOfflineMatch {
        id_map,
        used_old: used_old.into_iter().collect(),
    }
}

fn remap_evidence_array(arr: &[Value], ids: &BTreeMap<&str, &str>) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    arr.iter()
        .filter_map(Value::as_str)
        .filter(|id| id.starts_with("sg_"))
        .filter_map(|id| ids.get(id))
        .filter(|id| seen.insert(**id))
        .map(|id| Value::String((*id).to_owned()))
        .collect()
}

/// Remap segment evidence references inside a meeting state JSON document after replacing
/// live segments with offline segments (`meeting/persist/repository.py::_remap_state_evidence`).
///
/// - Drops non-`"sg_"` IDs and unmapped IDs.
/// - Deduplicates evidence lists preserving order.
/// - Clears `citation_check` on known card items while leaving unknown card keys untouched.
/// - Drops `live_highlights` entries whose `segment_id` no longer resolves.
pub fn remap_state_evidence(
    state: &mut Value,
    id_map: &[(String, String)],
    old_items: &[LiveSegmentRef],
    new_items: &[OfflineTranscriptSegment],
    retained_ids: &BTreeSet<String>,
) {
    let Some(root) = state.as_object_mut() else {
        return;
    };
    let mut map_lookup: BTreeMap<&str, &str> = id_map
        .iter()
        .map(|(old, new)| (old.as_str(), new.as_str()))
        .collect();
    for id in retained_ids {
        map_lookup.entry(id).or_insert(id);
    }
    let matches = align_rows(old_items, new_items);
    for (old, idx) in old_items.iter().zip(matches.unique_new_for_old) {
        if let Some(idx) = idx {
            map_lookup
                .entry(&old.id)
                .or_insert(&new_items[idx].segment_id);
        }
    }

    if let Some(cards) = root.get_mut("cards").and_then(Value::as_object_mut) {
        for &card_key in KNOWN_STATE_CARDS {
            let Some(items) = cards.get_mut(card_key).and_then(Value::as_array_mut) else {
                continue;
            };
            for item in items.iter_mut() {
                let Some(obj) = item.as_object_mut() else {
                    continue;
                };
                if let Some(ev) = obj.get("evidence").and_then(Value::as_array) {
                    let remapped = remap_evidence_array(ev, &map_lookup);
                    obj.insert("evidence".to_owned(), Value::Array(remapped));
                }
                obj.insert("citation_check".into(), json!({}));
            }
        }
    }

    if let Some(questions) = root.get_mut("questions").and_then(Value::as_array_mut) {
        for q in questions.iter_mut() {
            let Some(obj) = q.as_object_mut() else {
                continue;
            };
            if let Some(ev) = obj.get("evidence").and_then(Value::as_array) {
                let remapped = remap_evidence_array(ev, &map_lookup);
                obj.insert("evidence".to_owned(), Value::Array(remapped));
            }
        }
    }

    if let Some(highlights) = root
        .get_mut("live_highlights")
        .and_then(Value::as_array_mut)
    {
        let mut kept = Vec::with_capacity(highlights.len());
        for mut item in highlights.drain(..) {
            if let Some(raw_id) = item.get("segment_id").and_then(Value::as_str)
                && raw_id.starts_with("sg_")
                && let Some(&mapped) = map_lookup.get(raw_id)
            {
                item["segment_id"] = Value::String(mapped.to_owned());
                kept.push(item);
            }
        }
        *highlights = kept;
    }

    if let Some(rolling) = root
        .get("rolling_summary_evidence")
        .and_then(Value::as_array)
    {
        let remapped = remap_evidence_array(rolling, &map_lookup);
        root.insert(
            "rolling_summary_evidence".to_owned(),
            Value::Array(remapped),
        );
    }
}

/// Aggregate summary of a meeting's audio and transcript content
/// (`meeting/persist/repository.py::_content_summary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeetingContentSummary {
    pub has_audio: bool,
    pub has_loopback: bool,
    pub audio_count: usize,
    pub segment_count: usize,
    pub is_empty: bool,
    pub preview: String,
}

/// Build a [`MeetingContentSummary`], truncating `preview` at 100 Unicode code points
/// (trimming trailing whitespace and appending `'…'` U+2026 when over 100 code points).
#[must_use]
pub fn content_summary(
    audio_count: usize,
    has_loopback: bool,
    segment_count: usize,
    preview: &str,
) -> MeetingContentSummary {
    let trimmed = preview.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    let formatted_preview = if chars.len() <= 100 {
        trimmed.to_owned()
    } else {
        let prefix: String = chars[..100].iter().collect();
        format!("{}…", prefix.trim_end())
    };
    let has_audio = audio_count > 0;
    MeetingContentSummary {
        has_audio,
        has_loopback,
        audio_count,
        segment_count,
        is_empty: audio_count == 0 && segment_count == 0,
        preview: formatted_preview,
    }
}

// =============================================================================
// Paired-computer Origin Meeting Store (meeting.persist.repository_origin.py)
// =============================================================================

/// Paired-computer origin summary returned by [`MeetingOriginStore::record_owners`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginOwner {
    pub origin_device_id: String,
    pub origin_device_name: Option<String>,
    pub meeting_count: usize,
}

/// Origin selection for local history queries and [`MeetingOriginStore::list_past_meeting_ids`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginFilter<'a> {
    /// Return past meetings regardless of origin (Python's `origin=...`).
    All,
    /// Return only local meetings where `origin_device_id IS NULL` (Python's `origin=None`).
    LocalOnly,
    /// Return only meetings belonging to a specific paired device ID.
    Origin(&'a str),
}

const SESSION_COLUMNS: &[&str] = &[
    "id",
    "title",
    "status",
    "started_at",
    "ended_at",
    "paused_total_s",
    "host_token",
    "guest_token",
    "cloud_enabled",
    "asr_model",
    "asr_remote_json",
    "agent_provider",
    "agent_model",
    "agent_endpoint_json",
    "spool_dir",
    "state_json",
    "state_seq",
    "app_pid",
    "app_heartbeat_at",
    "origin_device_id",
    "origin_device_name",
];

const CHUNK_COLUMNS: &[&str] = &[
    "chunk_ref",
    "meeting_id",
    "channel",
    "seq",
    "file_path",
    "start_s",
    "duration_s",
    "sample_rate",
    "asr_status",
    "asr_attempts",
    "asr_error",
];

const SEGMENT_COLUMNS: &[&str] = &[
    "id",
    "meeting_id",
    "chunk_id",
    "channel",
    "start_s",
    "end_s",
    "text",
    "speaker_participant_id",
    "speaker_source",
    "speaker_pinned",
    "embedding",
    "created_at",
];

const PARTICIPANT_COLUMNS: &[&str] = &[
    "id",
    "meeting_id",
    "display_name",
    "kind",
    "name_source",
    "is_provisional",
    "created_at",
    "updated_at",
];

const STATE_ITEM_COLUMNS: &[&str] = &[
    "id",
    "meeting_id",
    "card",
    "text",
    "data_json",
    "status",
    "author_type",
    "author_id",
    "pinned",
    "revision",
    "evidence_json",
    "created_at",
    "updated_at",
];

const QUESTION_COLUMNS: &[&str] = &[
    "id",
    "meeting_id",
    "text",
    "status",
    "answer_text",
    "answer_source",
    "answer_confidence",
    "suggested_answer_text",
    "suggested_confidence",
    "thread_json",
    "evidence_json",
    "asked_at",
    "resolved_at",
    "resolved_by",
];

const EVENT_COLUMNS: &[&str] = &[
    "meeting_id",
    "seq",
    "ts",
    "actor_type",
    "actor_id",
    "action",
    "target_id",
    "payload_json",
    "inverse_json",
];

/// SQLite repository implementing OpenWhisper's paired-computer meeting row sync,
/// export/replace transaction contracts, FTS5 indexing, delivery log, and origin queries
/// (`meeting/persist/repository.py` M9.4).
pub struct MeetingOriginStore {
    conn: Connection,
}

impl MeetingOriginStore {
    /// Open an in-memory [`MeetingOriginStore`] with the upstream meeting schema initialized.
    pub fn open_in_memory() -> DbResult<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    /// Wrap an existing SQLite [`Connection`] and ensure the meeting origin tables/triggers exist.
    pub fn from_connection(conn: Connection) -> DbResult<Self> {
        conn.execute_batch(
            r#"
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS meeting_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'ended',
    started_at TEXT NOT NULL,
    ended_at TEXT,
    paused_total_s REAL NOT NULL DEFAULT 0.0,
    host_token TEXT NOT NULL,
    guest_token TEXT NOT NULL,
    cloud_enabled INTEGER NOT NULL DEFAULT 0,
    asr_model TEXT,
    asr_remote_json TEXT,
    agent_provider TEXT,
    agent_model TEXT,
    agent_endpoint_json TEXT,
    spool_dir TEXT NOT NULL,
    state_json TEXT,
    state_seq INTEGER NOT NULL DEFAULT 0,
    app_pid INTEGER,
    app_heartbeat_at TEXT,
    origin_device_id TEXT,
    origin_device_name TEXT
);

CREATE TABLE IF NOT EXISTS meeting_audio_chunks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    meeting_id TEXT NOT NULL,
    channel TEXT NOT NULL,
    seq INTEGER NOT NULL,
    file_path TEXT NOT NULL,
    start_s REAL NOT NULL,
    duration_s REAL NOT NULL,
    sample_rate INTEGER NOT NULL,
    asr_status TEXT NOT NULL DEFAULT 'pending',
    asr_attempts INTEGER NOT NULL DEFAULT 0,
    asr_error TEXT,
    FOREIGN KEY (meeting_id) REFERENCES meeting_sessions(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS meeting_segments (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    chunk_id INTEGER,
    channel TEXT NOT NULL,
    start_s REAL NOT NULL,
    end_s REAL NOT NULL,
    text TEXT NOT NULL,
    speaker_participant_id TEXT,
    speaker_source TEXT NOT NULL DEFAULT 'channel',
    speaker_pinned INTEGER NOT NULL DEFAULT 0,
    embedding BLOB,
    created_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meeting_sessions(id) ON DELETE CASCADE,
    FOREIGN KEY (chunk_id) REFERENCES meeting_audio_chunks(id) ON DELETE SET NULL
);

CREATE TABLE IF NOT EXISTS meeting_segment_delivery (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    segment_id TEXT NOT NULL,
    meeting_id TEXT NOT NULL
);

CREATE TRIGGER IF NOT EXISTS meeting_segments_delivery_ai
AFTER INSERT ON meeting_segments BEGIN
    INSERT INTO meeting_segment_delivery(segment_id, meeting_id)
    VALUES (new.id, new.meeting_id);
END;

CREATE VIRTUAL TABLE IF NOT EXISTS meeting_segments_fts USING fts5(
    text,
    content='meeting_segments',
    content_rowid='rowid',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS meeting_segments_fts_ai
AFTER INSERT ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(rowid, text) VALUES (new.rowid, new.text);
END;

CREATE TRIGGER IF NOT EXISTS meeting_segments_fts_ad
AFTER DELETE ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(meeting_segments_fts, rowid, text)
    VALUES ('delete', old.rowid, old.text);
END;

CREATE TRIGGER IF NOT EXISTS meeting_segments_fts_au
AFTER UPDATE OF text ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(meeting_segments_fts, rowid, text)
    VALUES ('delete', old.rowid, old.text);
    INSERT INTO meeting_segments_fts(rowid, text) VALUES (new.rowid, new.text);
END;

CREATE TABLE IF NOT EXISTS meeting_participants (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'other',
    name_source TEXT NOT NULL DEFAULT 'auto',
    is_provisional INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meeting_sessions(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS meeting_state_items (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    card TEXT NOT NULL,
    text TEXT NOT NULL,
    data_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'proposed',
    author_type TEXT NOT NULL DEFAULT 'agent',
    author_id TEXT,
    pinned INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 1,
    evidence_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meeting_sessions(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS meeting_questions (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    text TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open',
    answer_text TEXT,
    answer_source TEXT,
    answer_confidence REAL,
    suggested_answer_text TEXT,
    suggested_confidence REAL,
    thread_json TEXT NOT NULL DEFAULT '[]',
    evidence_json TEXT NOT NULL DEFAULT '[]',
    asked_at TEXT NOT NULL,
    resolved_at TEXT,
    resolved_by TEXT,
    FOREIGN KEY (meeting_id) REFERENCES meeting_sessions(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS meeting_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    meeting_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    ts TEXT NOT NULL,
    actor_type TEXT NOT NULL,
    actor_id TEXT,
    action TEXT NOT NULL,
    target_id TEXT,
    payload_json TEXT NOT NULL DEFAULT '{}',
    inverse_json TEXT,
    FOREIGN KEY (meeting_id) REFERENCES meeting_sessions(id) ON DELETE CASCADE
);
"#,
        )?;
        Ok(Self { conn })
    }

    /// Borrow the underlying SQLite connection (for FTS / delivery inspection in tests).
    #[must_use]
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Seed a full meeting fixture (with explicit chunk/event IDs) for parity tests or imports.
    pub fn seed_meeting(&mut self, fixture: &Value) -> DbResult<()> {
        let obj = fixture
            .as_object()
            .ok_or_else(|| DbError::Validation("meeting fixture must be an object".to_owned()))?;
        let session = obj
            .get("session")
            .and_then(Value::as_object)
            .ok_or_else(|| DbError::Validation("fixture missing session".to_owned()))?;

        let tx = self.conn.transaction()?;
        insert_session_row(&tx, session)?;

        if let Some(chunks) = obj.get("chunks").and_then(Value::as_array) {
            for row in chunks {
                let map = row
                    .as_object()
                    .ok_or_else(|| DbError::Validation("chunk row must be an object".to_owned()))?;
                let id = req_i64(map, "id")?;
                tx.execute(
                    "INSERT INTO meeting_audio_chunks (id, meeting_id, channel, seq, file_path, start_s, duration_s, sample_rate, asr_status, asr_attempts, asr_error)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        id,
                        req_str(map, "meeting_id")?,
                        req_str(map, "channel")?,
                        req_i64(map, "seq")?,
                        req_str(map, "file_path")?,
                        req_f64(map, "start_s")?,
                        req_f64(map, "duration_s")?,
                        req_i64(map, "sample_rate")?,
                        opt_str(map, "asr_status")?.unwrap_or("pending"),
                        opt_i64(map, "asr_attempts")?.unwrap_or(0),
                        opt_str(map, "asr_error")?,
                    ],
                )?;
            }
        }
        if let Some(segments) = obj.get("segments").and_then(Value::as_array) {
            for row in segments {
                let map = row.as_object().ok_or_else(|| {
                    DbError::Validation("segment row must be an object".to_owned())
                })?;
                insert_segment_row(&tx, map, opt_i64(map, "chunk_id")?)?;
            }
        }
        if let Some(participants) = obj.get("participants").and_then(Value::as_array) {
            for row in participants {
                let map = row.as_object().ok_or_else(|| {
                    DbError::Validation("participant row must be an object".to_owned())
                })?;
                insert_participant_row(&tx, map)?;
            }
        }
        if let Some(items) = obj.get("state_items").and_then(Value::as_array) {
            for row in items {
                let map = row.as_object().ok_or_else(|| {
                    DbError::Validation("state_item row must be an object".to_owned())
                })?;
                insert_state_item_row(&tx, map)?;
            }
        }
        if let Some(questions) = obj.get("questions").and_then(Value::as_array) {
            for row in questions {
                let map = row.as_object().ok_or_else(|| {
                    DbError::Validation("question row must be an object".to_owned())
                })?;
                insert_question_row(&tx, map)?;
            }
        }
        if let Some(events) = obj.get("events").and_then(Value::as_array) {
            for row in events {
                let map = row
                    .as_object()
                    .ok_or_else(|| DbError::Validation("event row must be an object".to_owned()))?;
                let id = opt_i64(map, "id")?;
                tx.execute(
                    "INSERT INTO meeting_events (id, meeting_id, seq, ts, actor_type, actor_id, action, target_id, payload_json, inverse_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        id,
                        req_str(map, "meeting_id")?,
                        req_i64(map, "seq")?,
                        req_str(map, "ts")?,
                        req_str(map, "actor_type")?,
                        opt_str(map, "actor_id")?,
                        req_str(map, "action")?,
                        opt_str(map, "target_id")?,
                        opt_str(map, "payload_json")?.unwrap_or("{}"),
                        opt_str(map, "inverse_json")?,
                    ],
                )?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Export a meeting session and all 6 child tables as JSON (`export_meeting_rows`).
    /// Returns `Ok(None)` when `meeting_id` does not exist.
    pub fn export_meeting_rows(&self, meeting_id: &str) -> DbResult<Option<Value>> {
        let session = self
            .conn
            .query_row(
                "SELECT id, title, status, started_at, ended_at, paused_total_s, host_token,
                        guest_token, cloud_enabled, asr_model, asr_remote_json, agent_provider,
                        agent_model, agent_endpoint_json, spool_dir, state_json, state_seq,
                        app_pid, app_heartbeat_at, origin_device_id, origin_device_name
                 FROM meeting_sessions WHERE id = ?1",
                params![meeting_id],
                |row| {
                    Ok(json!({
                        "id": row.get::<_, String>(0)?,
                        "title": row.get::<_, String>(1)?,
                        "status": row.get::<_, String>(2)?,
                        "started_at": row.get::<_, String>(3)?,
                        "ended_at": row.get::<_, Option<String>>(4)?,
                        "paused_total_s": row.get::<_, f64>(5)?,
                        "host_token": row.get::<_, String>(6)?,
                        "guest_token": row.get::<_, String>(7)?,
                        "cloud_enabled": row.get::<_, i64>(8)? != 0,
                        "asr_model": row.get::<_, Option<String>>(9)?,
                        "asr_remote_json": row.get::<_, Option<String>>(10)?,
                        "agent_provider": row.get::<_, Option<String>>(11)?,
                        "agent_model": row.get::<_, Option<String>>(12)?,
                        "agent_endpoint_json": row.get::<_, Option<String>>(13)?,
                        "spool_dir": row.get::<_, String>(14)?,
                        "state_json": row.get::<_, Option<String>>(15)?,
                        "state_seq": row.get::<_, i64>(16)?,
                        "app_pid": row.get::<_, Option<i64>>(17)?,
                        "app_heartbeat_at": row.get::<_, Option<String>>(18)?,
                        "origin_device_id": row.get::<_, Option<String>>(19)?,
                        "origin_device_name": row.get::<_, Option<String>>(20)?,
                    }))
                },
            )
            .optional()?;

        let Some(session_val) = session else {
            return Ok(None);
        };

        let mut chunks_stmt = self.conn.prepare(
            "SELECT id, meeting_id, channel, seq, file_path, start_s, duration_s, sample_rate,
                    asr_status, asr_attempts, asr_error
             FROM meeting_audio_chunks WHERE meeting_id = ?1 ORDER BY id ASC",
        )?;
        let chunks: Vec<Value> = chunks_stmt
            .query_map(params![meeting_id], |row| {
                Ok(json!({
                    "id": row.get::<_, i64>(0)?,
                    "meeting_id": row.get::<_, String>(1)?,
                    "channel": row.get::<_, String>(2)?,
                    "seq": row.get::<_, i64>(3)?,
                    "file_path": row.get::<_, String>(4)?,
                    "start_s": row.get::<_, f64>(5)?,
                    "duration_s": row.get::<_, f64>(6)?,
                    "sample_rate": row.get::<_, i64>(7)?,
                    "asr_status": row.get::<_, String>(8)?,
                    "asr_attempts": row.get::<_, i64>(9)?,
                    "asr_error": row.get::<_, Option<String>>(10)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut segs_stmt = self.conn.prepare(
            "SELECT id, meeting_id, chunk_id, channel, start_s, end_s, text,
                    speaker_participant_id, speaker_source, speaker_pinned, embedding, created_at
             FROM meeting_segments WHERE meeting_id = ?1 ORDER BY start_s ASC, id ASC",
        )?;
        let segments: Vec<Value> = segs_stmt
            .query_map(params![meeting_id], |row| {
                let emb: Option<Vec<u8>> = row.get(10)?;
                let emb_json = match emb {
                    Some(bytes) => json!({"$b64": base64_encode(&bytes)}),
                    None => Value::Null,
                };
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "meeting_id": row.get::<_, String>(1)?,
                    "chunk_id": row.get::<_, Option<i64>>(2)?,
                    "channel": row.get::<_, String>(3)?,
                    "start_s": row.get::<_, f64>(4)?,
                    "end_s": row.get::<_, f64>(5)?,
                    "text": row.get::<_, String>(6)?,
                    "speaker_participant_id": row.get::<_, Option<String>>(7)?,
                    "speaker_source": row.get::<_, String>(8)?,
                    "speaker_pinned": row.get::<_, i64>(9)? != 0,
                    "embedding": emb_json,
                    "created_at": row.get::<_, String>(11)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut parts_stmt = self.conn.prepare(
            "SELECT id, meeting_id, display_name, kind, name_source, is_provisional,
                    created_at, updated_at
             FROM meeting_participants WHERE meeting_id = ?1 ORDER BY id ASC",
        )?;
        let participants: Vec<Value> = parts_stmt
            .query_map(params![meeting_id], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "meeting_id": row.get::<_, String>(1)?,
                    "display_name": row.get::<_, String>(2)?,
                    "kind": row.get::<_, String>(3)?,
                    "name_source": row.get::<_, String>(4)?,
                    "is_provisional": row.get::<_, i64>(5)? != 0,
                    "created_at": row.get::<_, String>(6)?,
                    "updated_at": row.get::<_, String>(7)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut items_stmt = self.conn.prepare(
            "SELECT id, meeting_id, card, text, data_json, status, author_type, author_id,
                    pinned, revision, evidence_json, created_at, updated_at
             FROM meeting_state_items WHERE meeting_id = ?1 ORDER BY id ASC",
        )?;
        let state_items: Vec<Value> = items_stmt
            .query_map(params![meeting_id], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "meeting_id": row.get::<_, String>(1)?,
                    "card": row.get::<_, String>(2)?,
                    "text": row.get::<_, String>(3)?,
                    "data_json": row.get::<_, String>(4)?,
                    "status": row.get::<_, String>(5)?,
                    "author_type": row.get::<_, String>(6)?,
                    "author_id": row.get::<_, Option<String>>(7)?,
                    "pinned": row.get::<_, i64>(8)? != 0,
                    "revision": row.get::<_, i64>(9)?,
                    "evidence_json": row.get::<_, String>(10)?,
                    "created_at": row.get::<_, String>(11)?,
                    "updated_at": row.get::<_, String>(12)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut q_stmt = self.conn.prepare(
            "SELECT id, meeting_id, text, status, answer_text, answer_source, answer_confidence,
                    suggested_answer_text, suggested_confidence, thread_json, evidence_json,
                    asked_at, resolved_at, resolved_by
             FROM meeting_questions WHERE meeting_id = ?1 ORDER BY id ASC",
        )?;
        let questions: Vec<Value> = q_stmt
            .query_map(params![meeting_id], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "meeting_id": row.get::<_, String>(1)?,
                    "text": row.get::<_, String>(2)?,
                    "status": row.get::<_, String>(3)?,
                    "answer_text": row.get::<_, Option<String>>(4)?,
                    "answer_source": row.get::<_, Option<String>>(5)?,
                    "answer_confidence": row.get::<_, Option<f64>>(6)?,
                    "suggested_answer_text": row.get::<_, Option<String>>(7)?,
                    "suggested_confidence": row.get::<_, Option<f64>>(8)?,
                    "thread_json": row.get::<_, String>(9)?,
                    "evidence_json": row.get::<_, String>(10)?,
                    "asked_at": row.get::<_, String>(11)?,
                    "resolved_at": row.get::<_, Option<String>>(12)?,
                    "resolved_by": row.get::<_, Option<String>>(13)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut ev_stmt = self.conn.prepare(
            "SELECT id, meeting_id, seq, ts, actor_type, actor_id, action, target_id,
                    payload_json, inverse_json
             FROM meeting_events WHERE meeting_id = ?1 ORDER BY seq ASC, id ASC",
        )?;
        let events: Vec<Value> = ev_stmt
            .query_map(params![meeting_id], |row| {
                Ok(json!({
                    "id": row.get::<_, i64>(0)?,
                    "meeting_id": row.get::<_, String>(1)?,
                    "seq": row.get::<_, i64>(2)?,
                    "ts": row.get::<_, String>(3)?,
                    "actor_type": row.get::<_, String>(4)?,
                    "actor_id": row.get::<_, Option<String>>(5)?,
                    "action": row.get::<_, String>(6)?,
                    "target_id": row.get::<_, Option<String>>(7)?,
                    "payload_json": row.get::<_, String>(8)?,
                    "inverse_json": row.get::<_, Option<String>>(9)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(Some(json!({
            "session": session_val,
            "chunks": chunks,
            "segments": segments,
            "participants": participants,
            "state_items": state_items,
            "questions": questions,
            "events": events,
        })))
    }

    /// Atomically replace a meeting's session and all child tables (`replace_meeting_rows`).
    ///
    /// - Validates every column name against the table's schema (rejects unknown keys).
    /// - Requires `chunk_ref` on incoming chunk rows and maps each segment's `chunk_id` to
    ///   the newly inserted chunk ID (clearing orphan refs to `NULL`).
    /// - Rejects non-boolean values for boolean columns and non-`{"$b64": ...}` values for BLOBs.
    /// - Rolls back the entire transaction on any error, leaving existing rows, FTS5, and
    ///   delivery log untouched.
    pub fn replace_meeting_rows(
        &mut self,
        meeting_id: &str,
        session_values: &Value,
        rows: &Value,
    ) -> DbResult<()> {
        let session_map = session_values
            .as_object()
            .ok_or_else(|| DbError::Validation("session_values must be an object".to_owned()))?;
        validate_allowed_keys(session_map, SESSION_COLUMNS, "session")?;

        let rows_map = rows
            .as_object()
            .ok_or_else(|| DbError::Validation("rows must be an object".to_owned()))?;

        let tx = self.conn.transaction()?;

        // Explicitly delete children before session so FTS delete triggers always fire.
        tx.execute(
            "DELETE FROM meeting_events WHERE meeting_id = ?1",
            params![meeting_id],
        )?;
        tx.execute(
            "DELETE FROM meeting_questions WHERE meeting_id = ?1",
            params![meeting_id],
        )?;
        tx.execute(
            "DELETE FROM meeting_state_items WHERE meeting_id = ?1",
            params![meeting_id],
        )?;
        tx.execute(
            "DELETE FROM meeting_participants WHERE meeting_id = ?1",
            params![meeting_id],
        )?;
        tx.execute(
            "DELETE FROM meeting_segments WHERE meeting_id = ?1",
            params![meeting_id],
        )?;
        tx.execute(
            "DELETE FROM meeting_segment_delivery WHERE meeting_id = ?1",
            params![meeting_id],
        )?;
        tx.execute(
            "DELETE FROM meeting_audio_chunks WHERE meeting_id = ?1",
            params![meeting_id],
        )?;
        tx.execute(
            "DELETE FROM meeting_sessions WHERE id = ?1",
            params![meeting_id],
        )?;

        let mut normalized_session = session_map.clone();
        normalized_session.insert("id".to_owned(), Value::String(meeting_id.to_owned()));
        insert_session_row(&tx, &normalized_session)?;

        let mut chunk_id_map: BTreeMap<i64, i64> = BTreeMap::new();
        if let Some(chunks) = rows_map.get("chunks").and_then(Value::as_array) {
            for row in chunks {
                let map = row
                    .as_object()
                    .ok_or_else(|| DbError::Validation("chunk row must be an object".to_owned()))?;
                validate_allowed_keys(map, CHUNK_COLUMNS, "chunks")?;
                let chunk_ref = req_i64(map, "chunk_ref")?;
                tx.execute(
                    "INSERT INTO meeting_audio_chunks (meeting_id, channel, seq, file_path, start_s, duration_s, sample_rate, asr_status, asr_attempts, asr_error)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        meeting_id,
                        req_str(map, "channel")?,
                        req_i64(map, "seq")?,
                        req_str(map, "file_path")?,
                        req_f64(map, "start_s")?,
                        req_f64(map, "duration_s")?,
                        req_i64(map, "sample_rate")?,
                        opt_str(map, "asr_status")?.unwrap_or("pending"),
                        opt_i64(map, "asr_attempts")?.unwrap_or(0),
                        opt_str(map, "asr_error")?,
                    ],
                )?;
                let new_id = tx.last_insert_rowid();
                chunk_id_map.insert(chunk_ref, new_id);
            }
        }

        if let Some(segments) = rows_map.get("segments").and_then(Value::as_array) {
            for row in segments {
                let map = row.as_object().ok_or_else(|| {
                    DbError::Validation("segment row must be an object".to_owned())
                })?;
                validate_allowed_keys(map, SEGMENT_COLUMNS, "segments")?;
                let remapped_chunk = opt_i64(map, "chunk_id")?
                    .and_then(|old_ref| chunk_id_map.get(&old_ref).copied());
                let mut seg_map = map.clone();
                seg_map.insert(
                    "meeting_id".to_owned(),
                    Value::String(meeting_id.to_owned()),
                );
                insert_segment_row(&tx, &seg_map, remapped_chunk)?;
            }
        }

        if let Some(participants) = rows_map.get("participants").and_then(Value::as_array) {
            for row in participants {
                let map = row.as_object().ok_or_else(|| {
                    DbError::Validation("participant row must be an object".to_owned())
                })?;
                validate_allowed_keys(map, PARTICIPANT_COLUMNS, "participants")?;
                let mut p_map = map.clone();
                p_map.insert(
                    "meeting_id".to_owned(),
                    Value::String(meeting_id.to_owned()),
                );
                insert_participant_row(&tx, &p_map)?;
            }
        }

        if let Some(items) = rows_map.get("state_items").and_then(Value::as_array) {
            for row in items {
                let map = row.as_object().ok_or_else(|| {
                    DbError::Validation("state_item row must be an object".to_owned())
                })?;
                validate_allowed_keys(map, STATE_ITEM_COLUMNS, "state_items")?;
                let mut item_map = map.clone();
                item_map.insert(
                    "meeting_id".to_owned(),
                    Value::String(meeting_id.to_owned()),
                );
                insert_state_item_row(&tx, &item_map)?;
            }
        }

        if let Some(questions) = rows_map.get("questions").and_then(Value::as_array) {
            for row in questions {
                let map = row.as_object().ok_or_else(|| {
                    DbError::Validation("question row must be an object".to_owned())
                })?;
                validate_allowed_keys(map, QUESTION_COLUMNS, "questions")?;
                let mut q_map = map.clone();
                q_map.insert(
                    "meeting_id".to_owned(),
                    Value::String(meeting_id.to_owned()),
                );
                insert_question_row(&tx, &q_map)?;
            }
        }

        if let Some(events) = rows_map.get("events").and_then(Value::as_array) {
            for row in events {
                let map = row
                    .as_object()
                    .ok_or_else(|| DbError::Validation("event row must be an object".to_owned()))?;
                validate_allowed_keys(map, EVENT_COLUMNS, "events")?;
                tx.execute(
                    "INSERT INTO meeting_events (meeting_id, seq, ts, actor_type, actor_id, action, target_id, payload_json, inverse_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        meeting_id,
                        req_i64(map, "seq")?,
                        req_str(map, "ts")?,
                        req_str(map, "actor_type")?,
                        opt_str(map, "actor_id")?,
                        req_str(map, "action")?,
                        opt_str(map, "target_id")?,
                        opt_str(map, "payload_json")?.unwrap_or("{}"),
                        opt_str(map, "inverse_json")?,
                    ],
                )?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Return paired-computer owners present in `meeting_sessions` (`record_owners`).
    pub fn record_owners(&self) -> DbResult<Vec<OriginOwner>> {
        let mut stmt = self.conn.prepare(
            "SELECT origin_device_id,
                    MAX(CASE WHEN origin_device_name IS NOT NULL AND origin_device_name != '' THEN origin_device_name END) AS name,
                    COUNT(*)
             FROM meeting_sessions
             WHERE origin_device_id IS NOT NULL AND origin_device_id != ''
             GROUP BY origin_device_id
             ORDER BY origin_device_id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(OriginOwner {
                    origin_device_id: row.get(0)?,
                    origin_device_name: row.get(1)?,
                    meeting_count: row.get::<_, i64>(2)? as usize,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Update `origin_device_name` for all meetings from `origin_device_id` (`rename_origin`).
    pub fn rename_origin(&self, origin_device_id: &str, name: &str) -> DbResult<usize> {
        let trimmed = name.trim();
        let val: Option<&str> = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        let changed = self.conn.execute(
            "UPDATE meeting_sessions SET origin_device_name = ?1 WHERE origin_device_id = ?2",
            params![val, origin_device_id],
        )?;
        Ok(changed)
    }

    /// Return `(meeting_id, spool_dir)` for non-empty spool directories of `origin_device_id`
    /// (`origin_spools`).
    pub fn origin_spools(&self, origin_device_id: &str) -> DbResult<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, spool_dir FROM meeting_sessions
             WHERE origin_device_id = ?1 AND spool_dir IS NOT NULL AND spool_dir != ''
             ORDER BY id ASC",
        )?;
        let rows = stmt
            .query_map(params![origin_device_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Count audio chunks for `meeting_id` whose `asr_status != 'done'` (`count_unfinished_chunks`).
    pub fn count_unfinished_chunks(&self, meeting_id: &str) -> DbResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM meeting_audio_chunks WHERE meeting_id = ?1 AND asr_status != 'done'",
            params![meeting_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    /// List IDs of past (non-active/paused/ending) meetings matching `origin`, newest first
    /// (`list_past_meeting_summaries(origin=...)`).
    pub fn list_past_meeting_ids(&self, origin: OriginFilter<'_>) -> DbResult<Vec<String>> {
        let (sql, bound): (&str, Option<&str>) = match origin {
            OriginFilter::All => (
                "SELECT id FROM meeting_sessions
                 WHERE status NOT IN ('active', 'paused', 'ending')
                 ORDER BY started_at DESC, id DESC",
                None,
            ),
            OriginFilter::LocalOnly => (
                "SELECT id FROM meeting_sessions
                 WHERE status NOT IN ('active', 'paused', 'ending')
                   AND origin_device_id IS NULL
                 ORDER BY started_at DESC, id DESC",
                None,
            ),
            OriginFilter::Origin(dev) => (
                "SELECT id FROM meeting_sessions
                 WHERE status NOT IN ('active', 'paused', 'ending')
                   AND origin_device_id = ?1
                 ORDER BY started_at DESC, id DESC",
                Some(dev),
            ),
        };
        let mut stmt = self.conn.prepare(sql)?;
        let ids = if let Some(dev) = bound {
            stmt.query_map(params![dev], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            stmt.query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(ids)
    }

    /// Query FTS5 segment IDs matching `match_expr` (sorted ascending).
    pub fn fts_segment_ids(&self, match_expr: &str) -> DbResult<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT meeting_segments.id
             FROM meeting_segments_fts
             JOIN meeting_segments ON meeting_segments.rowid = meeting_segments_fts.rowid
             WHERE meeting_segments_fts MATCH ?1
             ORDER BY meeting_segments.id ASC",
        )?;
        let rows = stmt
            .query_map(params![match_expr], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Return `(segment_id, meeting_id)` delivery log entries ordered by `seq`.
    pub fn delivery_rows(&self) -> DbResult<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT segment_id, meeting_id FROM meeting_segment_delivery ORDER BY seq ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

// =============================================================================
// Internal validation & row insertion helpers
// =============================================================================

fn validate_allowed_keys(
    map: &Map<String, Value>,
    allowed: &[&str],
    table_name: &str,
) -> DbResult<()> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(DbError::Validation(format!(
                "unknown column '{key}' for {table_name}"
            )));
        }
    }
    Ok(())
}

fn req_str<'a>(map: &'a Map<String, Value>, key: &str) -> DbResult<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| DbError::Validation(format!("missing required string column '{key}'")))
}

fn opt_str<'a>(map: &'a Map<String, Value>, key: &str) -> DbResult<Option<&'a str>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(DbError::Validation(format!(
            "column '{key}' must be a string or null"
        ))),
    }
}

fn req_i64(map: &Map<String, Value>, key: &str) -> DbResult<i64> {
    map.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| DbError::Validation(format!("missing required integer column '{key}'")))
}

fn opt_i64(map: &Map<String, Value>, key: &str) -> DbResult<Option<i64>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| DbError::Validation(format!("column '{key}' must be an integer"))),
    }
}

fn req_f64(map: &Map<String, Value>, key: &str) -> DbResult<f64> {
    map.get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| DbError::Validation(format!("missing required float column '{key}'")))
}

fn opt_f64(map: &Map<String, Value>, key: &str) -> DbResult<Option<f64>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .map(Some)
            .ok_or_else(|| DbError::Validation(format!("column '{key}' must be a number"))),
    }
}

fn opt_bool(map: &Map<String, Value>, key: &str, default: bool) -> DbResult<bool> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(DbError::Validation(format!(
            "column '{key}' must be a boolean"
        ))),
    }
}

fn opt_blob(map: &Map<String, Value>, key: &str) -> DbResult<Option<Vec<u8>>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(obj)) if obj.len() == 1 && obj.contains_key("$b64") => {
            let raw = obj
                .get("$b64")
                .and_then(Value::as_str)
                .ok_or_else(|| DbError::Validation(format!("invalid $b64 in '{key}'")))?;
            let decoded = base64_decode(raw)
                .ok_or_else(|| DbError::Validation(format!("invalid base64 in '{key}'")))?;
            Ok(Some(decoded))
        }
        Some(_) => Err(DbError::Validation(format!(
            "column '{key}' must be null or {{\"$b64\": \"...\"}} bytes"
        ))),
    }
}

fn insert_session_row(tx: &rusqlite::Transaction<'_>, map: &Map<String, Value>) -> DbResult<()> {
    tx.execute(
        "INSERT INTO meeting_sessions (
            id, title, status, started_at, ended_at, paused_total_s, host_token, guest_token,
            cloud_enabled, asr_model, asr_remote_json, agent_provider, agent_model,
            agent_endpoint_json, spool_dir, state_json, state_seq, app_pid, app_heartbeat_at,
            origin_device_id, origin_device_name
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
        params![
            req_str(map, "id")?,
            opt_str(map, "title")?.unwrap_or(""),
            opt_str(map, "status")?.unwrap_or("ended"),
            req_str(map, "started_at")?,
            opt_str(map, "ended_at")?,
            opt_f64(map, "paused_total_s")?.unwrap_or(0.0),
            req_str(map, "host_token")?,
            req_str(map, "guest_token")?,
            i64::from(opt_bool(map, "cloud_enabled", false)?),
            opt_str(map, "asr_model")?,
            opt_str(map, "asr_remote_json")?,
            opt_str(map, "agent_provider")?,
            opt_str(map, "agent_model")?,
            opt_str(map, "agent_endpoint_json")?,
            req_str(map, "spool_dir")?,
            opt_str(map, "state_json")?,
            opt_i64(map, "state_seq")?.unwrap_or(0),
            opt_i64(map, "app_pid")?,
            opt_str(map, "app_heartbeat_at")?,
            opt_str(map, "origin_device_id")?,
            opt_str(map, "origin_device_name")?,
        ],
    )?;
    Ok(())
}

fn insert_segment_row(
    tx: &rusqlite::Transaction<'_>,
    map: &Map<String, Value>,
    chunk_id: Option<i64>,
) -> DbResult<()> {
    let emb = opt_blob(map, "embedding")?;
    tx.execute(
        "INSERT INTO meeting_segments (
            id, meeting_id, chunk_id, channel, start_s, end_s, text,
            speaker_participant_id, speaker_source, speaker_pinned, embedding, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            req_str(map, "id")?,
            req_str(map, "meeting_id")?,
            chunk_id,
            req_str(map, "channel")?,
            req_f64(map, "start_s")?,
            req_f64(map, "end_s")?,
            req_str(map, "text")?,
            opt_str(map, "speaker_participant_id")?,
            opt_str(map, "speaker_source")?.unwrap_or("channel"),
            i64::from(opt_bool(map, "speaker_pinned", false)?),
            emb,
            req_str(map, "created_at")?,
        ],
    )?;
    Ok(())
}

fn insert_participant_row(
    tx: &rusqlite::Transaction<'_>,
    map: &Map<String, Value>,
) -> DbResult<()> {
    tx.execute(
        "INSERT INTO meeting_participants (
            id, meeting_id, display_name, kind, name_source, is_provisional, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            req_str(map, "id")?,
            req_str(map, "meeting_id")?,
            req_str(map, "display_name")?,
            opt_str(map, "kind")?.unwrap_or("other"),
            opt_str(map, "name_source")?.unwrap_or("auto"),
            i64::from(opt_bool(map, "is_provisional", false)?),
            req_str(map, "created_at")?,
            req_str(map, "updated_at")?,
        ],
    )?;
    Ok(())
}

fn insert_state_item_row(tx: &rusqlite::Transaction<'_>, map: &Map<String, Value>) -> DbResult<()> {
    tx.execute(
        "INSERT INTO meeting_state_items (
            id, meeting_id, card, text, data_json, status, author_type, author_id,
            pinned, revision, evidence_json, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            req_str(map, "id")?,
            req_str(map, "meeting_id")?,
            req_str(map, "card")?,
            req_str(map, "text")?,
            opt_str(map, "data_json")?.unwrap_or("{}"),
            opt_str(map, "status")?.unwrap_or("proposed"),
            opt_str(map, "author_type")?.unwrap_or("agent"),
            opt_str(map, "author_id")?,
            i64::from(opt_bool(map, "pinned", false)?),
            opt_i64(map, "revision")?.unwrap_or(1),
            opt_str(map, "evidence_json")?.unwrap_or("[]"),
            req_str(map, "created_at")?,
            req_str(map, "updated_at")?,
        ],
    )?;
    Ok(())
}

fn insert_question_row(tx: &rusqlite::Transaction<'_>, map: &Map<String, Value>) -> DbResult<()> {
    tx.execute(
        "INSERT INTO meeting_questions (
            id, meeting_id, text, status, answer_text, answer_source, answer_confidence,
            suggested_answer_text, suggested_confidence, thread_json, evidence_json,
            asked_at, resolved_at, resolved_by
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            req_str(map, "id")?,
            req_str(map, "meeting_id")?,
            req_str(map, "text")?,
            opt_str(map, "status")?.unwrap_or("open"),
            opt_str(map, "answer_text")?,
            opt_str(map, "answer_source")?,
            opt_f64(map, "answer_confidence")?,
            opt_str(map, "suggested_answer_text")?,
            opt_f64(map, "suggested_confidence")?,
            opt_str(map, "thread_json")?.unwrap_or("[]"),
            opt_str(map, "evidence_json")?.unwrap_or("[]"),
            req_str(map, "asked_at")?,
            opt_str(map, "resolved_at")?,
            opt_str(map, "resolved_by")?,
        ],
    )?;
    Ok(())
}

// =============================================================================
// Minimal zero-dependency RFC 4648 base64 codec for BLOB JSON round-trip
// =============================================================================

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode `bytes` as standard padded base64.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decode standard padded base64 into raw bytes.
#[must_use]
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let raw = input.as_bytes();
    if !raw.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((raw.len() / 4) * 3);
    for &chunk in raw.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if pad2 && !pad3 {
            return None;
        }
        let c = if pad2 { 0 } else { val(chunk[2])? };
        let d = if pad3 { 0 } else { val(chunk[3])? };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xFF) as u8);
        if !pad2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}
