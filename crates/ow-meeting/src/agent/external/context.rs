//! The external assistant consumes a bounded, chronological transcript page
//! plus a dashboard projection. It does not need internal runtime metadata.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::state::{
    ItemStatus, MAX_EVIDENCE_IDS, MAX_OPEN_QUESTIONS, MeetingState, QuestionStatus,
    RESOLVE_CONFIDENCE, SUGGEST_CONFIDENCE, StoredSegment,
};

use super::patches::MAX_BATCH_OPS;

pub struct ContextQuery<'a> {
    pub since_segment_id: &'a str,
    pub after_start_s: Option<f64>,
    pub limit: usize,
    pub recent: usize,
    pub elapsed_s: f64,
}

fn dashboard(state: &MeetingState, connected: bool) -> Value {
    let participants: BTreeMap<_, _> = state.participants.iter().map(|p| (&p.id, p)).collect();
    let mut cards = BTreeMap::new();
    for (key, items) in &state.cards {
        let visible: Vec<_> = items.iter().filter(|item| item.status != ItemStatus::Removed).map(|item| {
            let mut data = item.data.clone();
            if key == "action_items" && let Some(obj) = data.as_object_mut()
                && let Some(deadline) = obj.remove("deadline") {
                obj.entry("due_date").or_insert(deadline);
            }
            let mut entry = json!({
                "id": item.id, "text": item.text, "status": item.status,
                "revision": item.revision, "pinned": item.pinned, "protected": item.is_protected(),
                "author_type": item.author_type, "author_id": item.author_id,
                "evidence": item.evidence, "data": data,
            });
            if let Some(check) = state.citation_checks.get(&item.id) {
                entry["citation_check"] = json!(check);
            }
            entry
        }).collect();
        cards.insert(key, visible);
    }
    let (open, closed): (Vec<_>, Vec<_>) = state
        .questions
        .iter()
        .partition(|q| q.status == QuestionStatus::Open);
    let history = state.runtime.get("topic_history").and_then(Value::as_array);
    let views = state.runtime.get("report_views").and_then(Value::as_array);
    json!({
        "meeting_id": state.meeting_id, "seq": state.seq, "status": state.status,
        "cloud_enabled": state.cloud_enabled,
        "intelligence_online": connected || state.cloud_enabled,
        "title": state.title, "intent": {"text": state.meeting_brief},
        "topic": {"current": state.topic, "history": history.map(Vec::as_slice).unwrap_or_default()},
        "rolling_summary": state.rolling_summary, "rolling_summary_evidence": state.rolling_summary_evidence,
        "participants": participants, "cards": cards,
        "questions": {
            "open": open, "recent_closed": &closed[closed.len().saturating_sub(10)..],
            "open_capacity": MAX_OPEN_QUESTIONS.saturating_sub(open.len()),
        },
        "live_highlights": state.highlights,
        "custom_reports": state.custom_reports,
        "report_views": views.map(Vec::as_slice).unwrap_or_default(),
        "finalization": state.finalization,
    })
}

fn compact_segment(state: &MeetingState, segment: &StoredSegment) -> Value {
    let speaker = segment
        .speaker_participant_id
        .as_ref()
        .and_then(|id| state.participants.iter().find(|p| p.id == *id))
        .map(|p| p.display_name.as_str())
        .filter(|name| !name.is_empty())
        .or(segment.speaker_label.as_deref())
        .unwrap_or(if segment.channel == "mic" {
            "Me"
        } else {
            "Others"
        });
    json!({
        "id": segment.id,
        "start_s": (segment.start_s * 1000.0).round() / 1000.0,
        "end_s": (segment.end_s * 1000.0).round() / 1000.0,
        "channel": segment.channel, "speaker_participant_id": segment.speaker_participant_id,
        "speaker": speaker, "text": segment.text,
    })
}

#[must_use]
pub fn intelligence_context(
    state: &MeetingState,
    mut segments: Vec<StoredSegment>,
    query: ContextQuery<'_>,
    external: Value,
) -> Value {
    segments.sort_by(|a, b| {
        a.start_s
            .total_cmp(&b.start_s)
            .then_with(|| a.id.cmp(&b.id))
    });
    let since = query.since_segment_id.trim();
    let mut reset = false;
    let start = if !since.is_empty() {
        segments.iter().position(|s| s.id == since).map_or_else(
            || {
                reset = true;
                0
            },
            |index| index + 1,
        )
    } else if let Some(after) = query.after_start_s {
        segments.partition_point(|s| s.start_s <= after)
    } else {
        0
    };
    let stop = segments.len().min(start + query.limit.clamp(1, 300));
    let recent = start.saturating_sub(query.recent.min(50));
    let page = &segments[start..stop];
    let last = page
        .last()
        .map(|s| s.id.as_str())
        .or_else(|| (!since.is_empty() && !reset).then_some(since));
    let compact = |rows: &[StoredSegment]| {
        rows.iter()
            .map(|s| compact_segment(state, s))
            .collect::<Vec<_>>()
    };
    json!({
        "meeting_id": state.meeting_id, "elapsed_s": (query.elapsed_s * 10.0).round() / 10.0,
        "dashboard": dashboard(state, external["connected"] == true),
        "external_agent": external,
        "transcript": {
            "total_segments": segments.len(), "new_segments": compact(page),
            "recent_context": compact(&segments[recent..start]),
            "has_more": stop < segments.len(), "last_segment_id": last, "cursor_reset": reset,
        },
        "policy": {
            "max_batch_ops": MAX_BATCH_OPS, "max_evidence_refs": MAX_EVIDENCE_IDS,
            "max_open_questions": MAX_OPEN_QUESTIONS, "resolve_confidence": RESOLVE_CONFIDENCE,
            "suggest_confidence": SUGGEST_CONFIDENCE, "pass_kinds": ["cards", "consolidation", "notes", "polish"],
        },
    })
}
