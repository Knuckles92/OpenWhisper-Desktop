//! Decode the original meeting/state/schema.py wire shape retained by the
//! SQLite importer. This reads dashboard content only. In particular, replaying
//! a snapshot cannot restore provider credentials, worker IDs or consent.

use super::{
    AuthorType, CARD_KEYS, CardItem, CitationCheckRecord, CustomReportRecord, FinalizationDocument,
    FinalizationStepState, HighlightPulse, InboxQuestion, InsightReviewItem, InsightReviewState,
    MeetingState, Participant, ParticipantKind, QuestionStatus,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

fn text(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or_default().to_owned()
}

fn optional(row: &Value, key: &str) -> Option<String> {
    row[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v.is_object())
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn flag(value: &Value) -> bool {
    value == true
        || value == 1
        || value
            .as_str()
            .is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// Copy only documented scalar fields. Unknown nested data, including
/// snapshots of agents and their connection settings, stays in the source DB.
fn fields(value: &Value, keys: &[&str]) -> Value {
    let mut result = json!({});
    for &key in keys {
        if let Some(v) = value.get(key).filter(|v| !v.is_array() && !v.is_object()) {
            result[key] = v.clone();
        }
    }
    result
}

pub(super) fn parse(raw: &str) -> Option<MeetingState> {
    let doc: Value = serde_json::from_str(raw).ok()?;
    // Do not reinterpret a malformed Rust snapshot as an empty Python one.
    if !doc["topic"].is_object()
        && !doc["participants"].is_object()
        && !doc["intent"].is_object()
        && !doc["insight_review"].is_object()
        && doc["finalization"].get("message").is_none()
        && !rows(&doc["custom_reports"]).any(|r| r["sources"].is_object())
    {
        return None;
    }
    let mut state = MeetingState::new(optional(&doc, "meeting_id")?, "");
    state.seq = doc["seq"].as_u64().unwrap_or_default();
    state.title = text(&doc, "title");
    state.status = optional(&doc, "status").unwrap_or_else(|| "active".into());
    state.started_at = text(&doc, "started_at");
    state.ended_at = optional(&doc, "ended_at");
    state.cloud_enabled = doc["cloud_enabled"] == true;
    state.meeting_brief =
        optional(&doc["intent"], "text").unwrap_or_else(|| text(&doc, "meeting_brief"));
    state.topic = optional(&doc["topic"], "current").unwrap_or_else(|| text(&doc, "topic"));
    state.rolling_summary = text(&doc, "rolling_summary");
    state.rolling_summary_evidence = strings(&doc["rolling_summary_evidence"]);
    let history = rows(&doc["topic"]["history"])
        .map(|row| {
            let mut entry = fields(row, &["text", "ts", "actor_type"]);
            entry["evidence"] = json!(strings(&row["evidence"]));
            entry
        })
        .collect();
    state
        .runtime
        .insert("topic_history".into(), Value::Array(history));
    let views = strings(&doc["report_views"]);
    state.runtime.insert(
        "report_views".into(),
        if views.is_empty() {
            json!(["ribbon", "brief", "signal"])
        } else {
            json!(views)
        },
    );
    if doc["capture"].is_object() {
        state.runtime.insert(
            "capture".into(),
            fields(
                &doc["capture"],
                &[
                    "mic_available",
                    "loopback_available",
                    "audio_incomplete",
                    "message",
                    "integrity_error",
                ],
            ),
        );
    }
    state.live_highlights_status = text(&doc, "live_highlights_status");
    if doc["voice_feedback"]["message"].is_string() {
        state.voice_feedback = Some(fields(&doc["voice_feedback"], &["message", "at"]));
    }
    if let Some(people) = doc["participants"].as_object() {
        for (id, person) in people {
            if id.trim().is_empty() || !person.is_object() {
                continue;
            }
            state.participants.push(Participant {
                id: id.clone(),
                display_name: text(person, "display_name"),
                kind: optional(person, "kind")
                    .map_or(ParticipantKind::OthersCluster, |kind| kind.as_str().into()),
                is_provisional: person["is_provisional"] == true,
                suggested_name: optional(person, "suggested_name"),
            });
        }
    } else {
        state.participants = rows(&doc["participants"])
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect();
    }
    read_cards(&mut state, &doc["cards"]);
    state.questions = rows(&doc["questions"]).filter_map(question).collect();
    state.highlights = rows(&doc["live_highlights"])
        .filter_map(highlight)
        .collect();
    let ended = terminal(&state.status);
    state.review = review(&doc["insight_review"], ended);
    state.custom_reports = rows(&doc["custom_reports"])
        .filter_map(|r| report(r, ended))
        .collect();
    state.finalization = finalization(&doc["finalization"], state.cloud_enabled, ended);
    if flag(&doc["finalization"]["card_deferred"]) {
        state
            .runtime
            .insert("finalization_deferred".into(), Value::Bool(true));
    }
    Some(state)
}

fn read_cards(state: &mut MeetingState, cards: &Value) {
    let mut seen = HashSet::new();
    for &card in CARD_KEYS {
        let Some(items) = state.cards.get_mut(card) else {
            continue;
        };
        for row in rows(&cards[card]) {
            let Some(id) = optional(row, "id") else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let revision = row["revision"].as_u64().unwrap_or(1);
            let status = optional(row, "status").unwrap_or_else(|| "proposed".into());
            let mut data = fields(
                &row["data"],
                &[
                    "start_s",
                    "end_s",
                    "heading",
                    "owner_participant_id",
                    "owner_name",
                    "deadline",
                    "due_date",
                    "commitment",
                    "resolution",
                    "severity",
                    "priority",
                    "kind",
                    "selected_text",
                    "replacement",
                    "occurrence_index",
                    "base_fingerprint",
                    "source",
                    "command",
                    "insight_synthesized",
                    "item_id",
                    "review_item_id",
                    "note_id",
                    "question_id",
                ],
            );
            if row["review"]["state"].is_string() {
                data["review"] = fields(
                    &row["review"],
                    &[
                        "state",
                        "revision",
                        "field",
                        "answer",
                        "reviewed_by",
                        "reviewed_at",
                        "assessed_at",
                    ],
                );
            }
            let citation = &row["citation_check"];
            if let Some(status) = citation["status"].as_str() {
                data["citation_check"] = fields(
                    citation,
                    &["status", "revision", "confidence", "checked_at"],
                );
                state.citation_checks.insert(
                    id.clone(),
                    CitationCheckRecord {
                        status: status.to_owned(),
                        revision: citation["revision"].as_u64(),
                        model: text(citation, "model"),
                        source_fingerprint: text(citation, "source_fingerprint"),
                        item_id: id.clone(),
                        supported: status == "supported",
                        score: citation["confidence"].as_f64().unwrap_or_default(),
                        checked_at: text(citation, "checked_at"),
                        invalidated: citation["revision"].as_u64().is_some_and(|v| v != revision),
                    },
                );
            }
            items.push(CardItem {
                id,
                card: card.into(),
                text: text(row, "text"),
                confirmed: status == "confirmed",
                status: status.as_str().into(),
                author_type: optional(row, "author_type")
                    .map_or(AuthorType::Agent, |author| author.as_str().into()),
                author_id: optional(row, "author_id"),
                pinned: row["pinned"] == true,
                revision,
                evidence: strings(&row["evidence"]),
                data,
                created_at: text(row, "created_at"),
                updated_at: text(row, "updated_at"),
            });
        }
    }
}

fn question(q: &Value) -> Option<InboxQuestion> {
    Some(InboxQuestion {
        id: optional(q, "id")?,
        text: text(q, "text"),
        status: optional(q, "status").map_or(QuestionStatus::Open, |status| status.as_str().into()),
        answer_text: optional(q, "answer").or_else(|| optional(q, "answer_text")),
        answer_source: optional(q, "answer_source"),
        thread: q["thread"].as_array().cloned().unwrap_or_default(),
        suggested_answer: optional(q, "suggested_answer"),
        confidence: q["confidence"]
            .as_f64()
            .or_else(|| q["suggested_confidence"].as_f64()),
        evidence: strings(&q["evidence"]),
        created_at: optional(q, "asked_at").unwrap_or_else(|| text(q, "created_at")),
        resolved_at: optional(q, "resolved_at"),
        resolved_by: optional(q, "resolved_by"),
    })
}

fn highlight(p: &Value) -> Option<HighlightPulse> {
    Some(HighlightPulse {
        id: optional(p, "id")?,
        kind: optional(p, "kind")?,
        text: text(p, "text"),
        segment_id: optional(p, "segment_id")?,
        start_s: p["start_s"].as_f64()?,
        confidence: p["probability"]
            .as_f64()
            .or_else(|| p["confidence"].as_f64())
            .unwrap_or_default(),
        created_at: text(p, "created_at"),
    })
}

fn review(value: &Value, ended: bool) -> InsightReviewState {
    let mut review = InsightReviewState {
        status: optional(value, "status").unwrap_or_else(|| "idle".into()),
        message: text(value, "message"),
        items: rows(&value["questions"])
            .filter(|q| !flag(&q["superseded"]))
            .filter_map(|q| {
                let status = match q["status"].as_str() {
                    Some("answered") => "resolved",
                    Some(status) => status,
                    None => "open",
                };
                Some(InsightReviewItem {
                    id: optional(q, "id")?,
                    item_id: optional(q, "item_id")?,
                    revision: q["revision"].as_u64(),
                    field: text(q, "field"),
                    note_id: optional(q, "note_id"),
                    answer: optional(q, "answer"),
                    prompt: text(q, "text"),
                    status: status.into(),
                    score: q["score"].as_f64().unwrap_or_default(),
                    note: optional(q, "correction"),
                    evidence: strings(&q["evidence"]),
                })
            })
            .collect(),
    };
    if ended && review.status == "running" {
        review.status = "unavailable".into();
        review.message = "Review was interrupted. Retry when ready.".into();
    }
    review
}

fn report(row: &Value, ended: bool) -> Option<CustomReportRecord> {
    // A Rust report edit updates just custom_reports, leaving its surrounding
    // Python document intact. A native job in flight must still be finishable.
    if row["sources"].is_array() {
        return serde_json::from_value(row.clone()).ok();
    }
    let mut status = row["status"].as_str().unwrap_or("running");
    let mut error = optional(row, "message");
    if ended && status == "running" {
        status = "failed";
        error = Some("This report was interrupted. Ask for it again.".into());
    }
    if !matches!(status, "running" | "ready" | "failed") {
        status = "failed";
    }
    let source = &row["sources"];
    let mut sources = Vec::new();
    for key in [
        "transcript_lines",
        "duration_s",
        "transcript_complete",
        "past_meetings",
        "knowledge_folder",
        "model",
        "provider",
    ] {
        let value = &source[key];
        if value.is_number()
            || value.is_boolean()
            || (matches!(key, "model" | "provider") && value.is_string())
        {
            sources.push(format!("{key}: {value}"));
        }
    }
    if let Some(tools) = source["tools_used"].as_object() {
        for (tool, count) in tools {
            if count.is_u64() {
                sources.push(format!("{tool}: {count}"));
            }
        }
    }
    Some(CustomReportRecord {
        id: optional(row, "id")?,
        request: text(row, "request"),
        status: status.into(),
        title: text(row, "title"),
        markdown: text(row, "markdown"),
        error,
        sources,
        created_at: text(row, "created_at"),
        updated_at: text(row, "updated_at"),
    })
}

fn terminal(status: &str) -> bool {
    matches!(status, "ended" | "failed" | "needs_recovery" | "completed")
}

fn finalization(value: &Value, cloud: bool, ended: bool) -> FinalizationDocument {
    let mut headline = text(value, "message");
    let mut status = value["status"].as_str().unwrap_or_default();
    let interrupted = ended && cloud && status == "running";
    if !matches!(status, "completed" | "failed" | "unavailable" | "disabled")
        && (ended || !matches!(status, "running" | "pending"))
    {
        (status, headline) = if !cloud {
            ("disabled", "AI insights are off for this meeting.".into())
        } else if interrupted {
            (
                "failed",
                "Final insights were interrupted before they finished.".into(),
            )
        } else if ended {
            (
                "unavailable",
                "Final insights were not recorded for this meeting.".into(),
            )
        } else {
            ("pending", String::new())
        };
    }
    let steps: Vec<_> = rows(&value["steps"])
        .filter_map(|step| {
            let id = step["id"].as_str().or_else(|| step["key"].as_str())?;
            let key = match id {
                "consolidation" => "cleanup_report",
                "finalize" => "state_finalize",
                _ => id,
            };
            let mut status = step["status"].as_str().unwrap_or("pending");
            let mut detail = text(step, "detail");
            if interrupted && matches!(status, "running" | "pending") {
                status = "failed";
                if detail.is_empty() {
                    detail = "Interrupted before this step finished.".into();
                }
            }
            Some(FinalizationStepState {
                key: key.into(),
                label: optional(step, "name").unwrap_or_else(|| text(step, "label")),
                detail,
                status: if status == "completed" {
                    "done"
                } else {
                    status
                }
                .into(),
            })
        })
        .collect();
    if status == "completed" {
        status = if steps.iter().any(|s| s.status == "failed") {
            "incomplete"
        } else {
            "complete"
        };
    }
    FinalizationDocument {
        status: status.into(),
        headline,
        detail: optional(value, "step_details").unwrap_or_else(|| text(value, "stage")),
        can_skip: status == "running" && flag(&value["can_skip"]),
        summary_stats: value["summary_stats"]
            .as_object()
            .filter(|s| !s.is_empty())
            .and_then(|s| serde_json::from_value(Value::Object(s.clone())).ok()),
        steps,
        updated_at: text(value, "updated_at"),
    }
}

// Summary queries must not allocate the full transcript, reports and cards.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Header {
    cloud_enabled: bool,
    topic: Value,
    intent: Option<serde::de::IgnoredAny>,
    finalization: Value,
}

impl Header {
    fn is_python(&self) -> bool {
        self.intent.is_some()
            || self.topic.is_object()
            || self.finalization.get("message").is_some()
    }
}

pub(super) fn saved_status(raw: &str, status: &str) -> Option<String> {
    let h: Header = serde_json::from_str(raw).ok()?;
    if h.is_python() {
        Some(finalization(&h.finalization, h.cloud_enabled, terminal(status)).status)
    } else {
        optional(&h.finalization, "status")
    }
}

pub(super) fn saved_finalization(raw: &str, status: &str) -> Option<FinalizationDocument> {
    let h: Header = serde_json::from_str(raw).ok()?;
    h.is_python()
        .then(|| finalization(&h.finalization, h.cloud_enabled, terminal(status)))
}

#[cfg(test)]
mod tests;
