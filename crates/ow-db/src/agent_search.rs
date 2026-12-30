//! Literal, chronological search for agents. The desktop's relevance-ranked
//! FTS index cannot match punctuation, short substrings or corrected words.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ow_core::term_corrections::TranscriptCorrections;
use rusqlite::{params_from_iter, types::Value as SqlValue};
use serde_json::{Value, json};

use crate::fts::format_utc;
use crate::refs::{RecordKind, RefRepository};
use crate::{Database, DbResult, OriginFilter};

/// Active per-segment edits have already updated the text column. Keep the
/// original wording available for evidence and apply meeting-wide terms once.
#[derive(Default)]
pub struct TranscriptEdits {
    pub seq: u64,
    corrections: TranscriptCorrections,
    originals: HashMap<String, String>,
}

impl TranscriptEdits {
    #[must_use]
    pub fn load(raw: Option<&str>) -> Self {
        let Some(state) = raw.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) else {
            return Self::default();
        };
        let mut originals = HashMap::new();
        for correction in state["scoped_corrections"].as_array().into_iter().flatten() {
            if correction["reverted"] != true
                && let (Some(id), Some(text)) = (
                    correction["segment_id"].as_str(),
                    correction["original_text"].as_str(),
                )
            {
                originals
                    .entry(id.to_owned())
                    .or_insert_with(|| text.to_owned());
            }
        }
        Self {
            seq: state["seq"].as_u64().unwrap_or_default(),
            corrections: TranscriptCorrections::from_state(&state),
            originals,
        }
    }

    #[must_use]
    pub fn wording<'a>(&'a self, id: &str, text: &'a str) -> (&'a str, Option<String>) {
        let original = self.originals.get(id).map_or(text, String::as_str);
        let mut corrected = text.to_owned();
        self.corrections.project(id, &mut corrected);
        (original, (corrected != original).then_some(corrected))
    }
}

pub struct AgentSearch<'a> {
    pub text: &'a str,
    pub kind: &'a str,
    pub origin: OriginFilter<'a>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub limit: usize,
    pub offset: usize,
}

/// SQLite lower() folds ASCII only. Preserve byte offsets for Unicode excerpts.
fn excerpt(text: &str, needle: &str) -> String {
    let at = text.to_ascii_lowercase().find(needle).unwrap_or_default();
    let start = text[..at].chars().count().saturating_sub(80);
    text.chars().skip(start).take(320).collect()
}

pub fn search_records(db: &Database, query: AgentSearch<'_>) -> DbResult<Vec<Value>> {
    let refs = RefRepository::new(db.clone());
    let resolve = |kind| -> DbResult<Option<String>> {
        if query.text.eq_ignore_ascii_case("latest") {
            return Ok(None);
        }
        Ok(refs
            .resolve(kind, query.text)?
            .filter(|id| id != query.text))
    };
    let transcription: Option<String> = resolve(RecordKind::Transcription)?;
    let meeting: Option<String> = resolve(RecordKind::Meeting)?;
    db.with_conn(|conn| search_in_connection(conn, query, transcription, meeting))
}

fn search_in_connection(
    conn: &rusqlite::Connection,
    query: AgentSearch<'_>,
    transcription: Option<String>,
    meeting: Option<String>,
) -> DbResult<Vec<Value>> {
    let needle = query.text.to_ascii_lowercase();
    let mut params = vec![
        SqlValue::Text(needle.clone()),
        SqlValue::Text(query.kind.to_owned()),
        query.from.map(format_utc).into(),
        query.to.map(format_utc).into(),
        transcription.into(),
        meeting.into(),
    ];
    let local = |table, alias, args: &mut Vec<SqlValue>| {
        query
            .origin
            .predicate(conn, table, alias, args)
            .map(|condition| condition.unwrap_or_else(|| "1".into()))
    };
    let history_filter = local("transcription_history", "h", &mut params)?;
    let meeting_filter = local("meetings", "m", &mut params)?;
    // Scope each side before the union. A meeting with corrections may
    // match only the edited words, so include its segments as candidates.
    let sql = format!(
        r#"
            WITH target AS (SELECT ?5 AS recording_id, ?6 AS meeting_id), history AS (
              SELECT h.id, h.title, h.created_at, h.raw_text, h.metadata_json, h.tags_json,
                     CASE WHEN NOT h.show_original AND trim(h.cleaned_text) <> '' THEN h.cleaned_text ELSE h.raw_text END AS text,
                     CASE WHEN json_valid(h.metadata_json) THEN json_extract(h.metadata_json, '$.source_name') END AS source_name
                FROM transcription_history h
               WHERE ?2 IN ('all','transcription')
                 AND (?3 IS NULL OR julianday(h.created_at) >= julianday(?3))
                 AND (?4 IS NULL OR julianday(h.created_at) < julianday(?4))
                 AND {history_filter}
            ), sessions AS (
              SELECT m.id, m.title, m.started_at, m.metadata_json, m.notes,
                     CASE WHEN json_valid(m.state_json) THEN
                       coalesce(json_array_length(m.state_json, '$.term_corrections'),0) +
                       coalesce(json_array_length(m.state_json, '$.scoped_corrections'),0) +
                       coalesce(json_array_length(m.state_json, '$.cards.user_notes'),0)
                     ELSE 0 END AS edits
                FROM meetings m
               WHERE ?2 IN ('all','meeting')
                 AND (?3 IS NULL OR julianday(m.started_at) >= julianday(?3))
                 AND (?4 IS NULL OR julianday(m.started_at) < julianday(?4))
                 AND {meeting_filter}
            ), candidates AS (
              SELECT 'transcription' AS kind, h.id, NULL AS meeting_id, h.title, h.created_at AS stamp,
                     h.text, h.raw_text, h.source_name, h.metadata_json, h.tags_json,
                     NULL AS start_ms, NULL AS end_ms, NULL AS speaker
                FROM history h
               WHERE instr(lower(h.text),?1) OR instr(lower(h.raw_text),?1)
                  OR instr(lower(h.title),?1) OR instr(lower(h.source_name),?1)
                  OR h.id=(SELECT recording_id FROM target)
              UNION ALL
              SELECT 'meeting', m.id, m.id, m.title, m.started_at, m.title, m.notes, NULL,
                     m.metadata_json, NULL, NULL, NULL, NULL
                FROM sessions m WHERE instr(lower(m.title),?1) OR instr(lower(m.notes),?1)
                   OR m.id=(SELECT meeting_id FROM target)
              UNION ALL
              SELECT 'segment', s.id, m.id, m.title, m.started_at, s.text, NULL, NULL,
                     m.metadata_json, NULL, s.start_ms, s.end_ms, s.speaker_label
                FROM meeting_segments s JOIN sessions m ON m.id=s.meeting_id
               WHERE m.edits > 0 OR instr(lower(s.text),?1)
            )
            SELECT c.*, CASE WHEN r.number IS NOT NULL THEN printf('%s-%03d',r.prefix,r.number) END AS reference
              FROM candidates c LEFT JOIN record_refs r ON r.record_id=coalesce(c.meeting_id,c.id)
               AND r.record_kind=CASE WHEN c.meeting_id IS NULL THEN 'transcription' ELSE 'meeting' END
             ORDER BY julianday(c.stamp) DESC, c.kind, c.id
        "#
    );
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(params))?;
    let mut edits = HashMap::new();
    let mut hits = Vec::new();
    let mut skip = query.offset;
    while let Some(row) = rows.next()? {
        let kind: String = row.get("kind")?;
        let id: String = row.get("id")?;
        let meeting_id: Option<String> = row.get("meeting_id")?;
        let text: String = row.get("text")?;
        let title: Option<String> = row.get("title")?;
        let source: Option<String> = row.get("source_name")?;
        let raw: Option<String> = row.get("raw_text")?;
        let mut state_seq = None;
        let mut corrected = None;
        let matches = |text: &str| text.to_ascii_lowercase().contains(&needle);
        let (field, snippet) = if kind == "segment" {
            let owner = meeting_id.as_deref().unwrap_or_default();
            if !edits.contains_key(owner) {
                let raw: Option<String> = conn.query_row(
                    "SELECT state_json FROM meetings WHERE id=?1",
                    [owner],
                    |row| row.get(0),
                )?;
                edits.insert(owner.to_owned(), TranscriptEdits::load(raw.as_deref()));
            }
            let rules = &edits[owner];
            state_seq = Some(rules.seq);
            let (original, changed) = rules.wording(&id, &text);
            corrected = Some(changed.is_some());
            if let Some(words) = changed.filter(|words| matches(words)) {
                ("corrected_text", excerpt(&words, &needle))
            } else if matches(original) {
                ("text", excerpt(original, &needle))
            } else {
                continue;
            }
        } else {
            let fields = [
                ("text", (kind == "transcription").then_some(text.as_str())),
                (
                    "raw_text",
                    raw.as_deref().filter(|_| kind == "transcription"),
                ),
                ("title", title.as_deref()),
                ("notes", raw.as_deref().filter(|_| kind == "meeting")),
                ("source_name", source.as_deref()),
            ];
            let (name, words) = fields
                .into_iter()
                .find_map(|(name, value)| value.filter(|v| matches(v)).map(|v| (name, v)))
                .unwrap_or(("ref", text.as_str()));
            (name, excerpt(words, &needle))
        };
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let stamp: String = row.get("stamp")?;
        let origin =
            crate::host_index::origin(row.get::<_, Option<String>>("metadata_json")?.as_deref());
        let mut hit = json!({
            "kind":kind,"id":id,"meeting_id":meeting_id,
            "ref":row.get::<_,Option<String>>("reference")?,
            "title":title.as_deref().or(source.as_deref()).unwrap_or("Transcription"),
            "timestamp":stamp,"excerpt":snippet,"matched_field":field,
            "is_corrected":corrected,"state_seq":state_seq,
            "start_s":row.get::<_,Option<i64>>("start_ms")?.map(|ms| ms as f64/1000.0),
            "end_s":row.get::<_,Option<i64>>("end_ms")?.map(|ms| ms as f64/1000.0),
            "speaker":row.get::<_,Option<String>>("speaker")?,
        });
        if let Some(origin) = origin {
            hit["device_id"] = json!(origin.device);
            hit["origin_device_name"] = json!(origin.name);
            hit["ref"] = Value::Null;
        }
        if kind == "transcription" {
            hit["record_id"] = json!(id);
            hit["created_at"] = json!(stamp);
            hit["tags"] = row
                .get::<_, Option<String>>("tags_json")?
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!([]));
        } else {
            hit["meeting_title"] = json!(title);
            hit["item_id"] = json!(id);
        }
        hits.push(hit);
        if hits.len() >= query.limit {
            break;
        }
    }
    Ok(hits)
}
