//! Candidate passages for device-local semantic ranking.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params_from_iter, types::Value};

use super::{
    MeetingSearchHit, MeetingSearchKind, MeetingSearchOptions, MeetingsRepository,
    append_meeting_scope,
};
use crate::{DbResult, OriginFilter};

const MAX_PASSAGES: usize = 48;
const STOP_WORDS: &[&str] = &[
    "the", "did", "what", "when", "where", "how", "was", "were", "about", "with", "that", "meeting",
];

impl MeetingsRepository {
    /// Reserve half the budget for passages without a shared keyword.
    /// In both queries, exclude host copies and apply scope before ranking.
    pub fn semantic_passages(
        &self,
        query: &str,
        options: &MeetingSearchOptions,
    ) -> DbResult<Vec<MeetingSearchHit>> {
        let terms = query
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|term| {
                term.chars().count() > 2 && !STOP_WORDS.contains(&term.to_lowercase().as_str())
            })
            .take(20)
            .map(|term| format!("\"{term}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut passages = self.db.with_conn(|conn| {
            let mut seen = HashSet::new();
            let mut matched = if terms.is_empty() {
                Vec::new()
            } else {
                fetch(conn, options, Some(&terms))?
            };
            let rest = matched.split_off(matched.len().min(MAX_PASSAGES / 2));
            let recent = fetch(conn, options, None)?;
            Ok(matched
                .into_iter()
                .chain(recent)
                .chain(rest)
                .filter(|hit| seen.insert(hit.item_id.clone()))
                .take(MAX_PASSAGES)
                .collect::<Vec<_>>())
        })?;
        let mut corrections = HashMap::new();
        for hit in &mut passages {
            let rules = match corrections.entry(hit.meeting_id.clone()) {
                std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(self.transcript_corrections(&hit.meeting_id)?)
                }
            };
            rules.project(&hit.item_id, &mut hit.snippet);
        }
        Ok(passages)
    }
}

fn fetch(
    conn: &Connection,
    options: &MeetingSearchOptions,
    terms: Option<&str>,
) -> DbResult<Vec<MeetingSearchHit>> {
    let mut params = Vec::new();
    let mut scope = String::new();
    if let Some(query) = terms {
        params.push(Value::Text(query.to_owned()));
    }
    append_meeting_scope(&mut scope, &mut params, "m.id", options);
    if let Some(cond) = OriginFilter::LocalOnly.predicate(conn, "meetings", "m", &mut params)? {
        scope.push_str(&format!(" AND {cond}"));
    }
    let sql = if terms.is_some() {
        format!(
            "SELECT ms.id, ms.meeting_id, m.title, ms.speaker_label, ms.start_ms, ms.text
             FROM meeting_segments_fts
             JOIN meeting_segments ms ON ms.rowid = meeting_segments_fts.rowid
             JOIN meetings m ON m.id = ms.meeting_id
             WHERE meeting_segments_fts MATCH ? {scope}
             ORDER BY bm25(meeting_segments_fts), m.started_at DESC, ms.start_ms, ms.id LIMIT {MAX_PASSAGES}"
        )
    } else {
        // Choose the longest utterance from each minute. Interleave meetings
        // so a single long call cannot displace every earlier conversation.
        format!(
            "WITH passages AS (
               SELECT ms.id, ms.meeting_id, ms.start_ms, m.started_at,
                 row_number() OVER (PARTITION BY ms.meeting_id, ms.start_ms / 60000
                                    ORDER BY length(ms.text) DESC, ms.id) AS minute_row
               FROM meeting_segments ms JOIN meetings m ON m.id = ms.meeting_id
               WHERE length(ms.text) > 20 {scope}
             ), diverse AS (
               SELECT p.id, p.started_at,
                 row_number() OVER (PARTITION BY p.meeting_id ORDER BY p.start_ms DESC) AS meeting_row
               FROM passages p
               WHERE p.minute_row = 1
             )
             SELECT ms.id, ms.meeting_id, m.title, ms.speaker_label, ms.start_ms, ms.text
             FROM diverse d JOIN meeting_segments ms ON ms.id = d.id
             JOIN meetings m ON m.id = ms.meeting_id
             ORDER BY d.meeting_row, d.started_at DESC, ms.id LIMIT {MAX_PASSAGES}"
        )
    };
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
        Ok(MeetingSearchHit {
            kind: MeetingSearchKind::Segment,
            item_id: row.get(0)?,
            meeting_id: row.get(1)?,
            meeting_title: row.get(2)?,
            speaker_label: row.get(3)?,
            start_ms: row.get(4)?,
            rank: 0.0,
            snippet: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}
