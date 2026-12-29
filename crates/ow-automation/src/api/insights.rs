//! Shared saved-meeting projection for REST and MCP. The dashboard snapshot
//! contains private agent state, so only copy fields from the v1 read models.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use ow_db::refs::{RecordKind, RefRepository};
use ow_db::{Database, MeetingsRepository, OriginFilter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::ApiError;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Snapshot {
    #[serde(alias = "state_seq")]
    seq: u64,
    rolling_summary: String,
    rolling_summary_evidence: Vec<String>,
    participants: Participants,
    cards: BTreeMap<String, Value>,
    questions: Vec<Value>,
    custom_reports: Vec<Report>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Participants {
    ById(BTreeMap<String, Participant>),
    List(Vec<Participant>),
}

impl Default for Participants {
    fn default() -> Self {
        Self::List(Vec::new())
    }
}

#[derive(Deserialize, Serialize)]
struct Participant {
    id: String,
    display_name: String,
    #[serde(default = "default_kind")]
    kind: String,
}

fn default_kind() -> String {
    "others_cluster".into()
}

#[derive(Deserialize, Serialize)]
struct Report {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    request: String,
    #[serde(default = "running")]
    status: String,
    #[serde(default)]
    markdown: String,
}

fn running() -> String {
    "running".into()
}

#[derive(Deserialize)]
struct Item {
    id: String,
    #[serde(default)]
    text: String,
    status: Option<String>,
    #[serde(default)]
    evidence: Vec<String>,
}

#[derive(Deserialize)]
struct Card {
    #[serde(flatten)]
    item: Item,
    #[serde(default)]
    pinned: bool,
    data: Option<CardData>,
}

#[derive(Default, Deserialize, Serialize)]
struct CardData {
    heading: Option<String>,
    start_s: Option<f64>,
    owner_participant_id: Option<String>,
    due_date: Option<String>,
    severity: Option<String>,
    #[serde(skip_serializing)]
    deadline: Option<String>,
}

#[derive(Deserialize)]
struct Question {
    #[serde(flatten)]
    item: Item,
    #[serde(alias = "answer_text")]
    answer: Option<String>,
    answer_source: Option<String>,
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "snapshot_unavailable",
        "Stored meeting insights could not be read; the transcript is still available.",
    )
}

pub(crate) fn saved_insights(
    db: &Database,
    id: &str,
    origin: OriginFilter<'_>,
) -> Result<Value, ApiError> {
    let repo = MeetingsRepository::new(db.clone());
    let meeting = repo
        .get_by_origin(id, origin)
        .map_err(|_| ApiError::database_unavailable())?
        .ok_or_else(|| ApiError::not_found("Record not found."))?;
    let reference = if ow_db::host_index::origin(meeting.metadata_json.as_deref()).is_none() {
        RefRepository::new(db.clone())
            .get(RecordKind::Meeting, id)
            .map_err(|_| ApiError::database_unavailable())?
    } else {
        None
    };
    let raw = meeting.state_json.as_deref().filter(|s| !s.is_empty());
    let snapshot: Snapshot = raw
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| unavailable())?
        .unwrap_or_default();
    let participants = match snapshot.participants {
        Participants::ById(map) => map.into_values().collect(),
        Participants::List(list) => list,
    };
    let mut cards = Vec::new();
    for (key, rows) in snapshot.cards {
        if !matches!(
            key.as_str(),
            "key_points"
                | "decisions"
                | "action_items"
                | "risks"
                | "timeline"
                | "live_notes"
                | "user_notes"
        ) {
            continue;
        }
        let Value::Array(rows) = rows else {
            return Err(unavailable());
        };
        for row in rows {
            if row["status"] == "removed" {
                continue;
            }
            let Card { item, pinned, data } =
                serde_json::from_value(row).map_err(|_| unavailable())?;
            let mut data = data.unwrap_or_default();
            if key == "action_items" {
                // Match Python's deadline precedence before trimming. Relative dates
                // are useful as recorded, even when they cannot be parsed as dates.
                data.due_date = data
                    .deadline
                    .take()
                    .filter(|s| !s.is_empty())
                    .or(data.due_date)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
            }
            cards.push(json!({"card": key, "id": item.id, "text": item.text,
                "status": item.status.as_deref().unwrap_or("proposed"), "pinned": pinned,
                "evidence": item.evidence, "data": data}));
        }
    }
    let mut questions = Vec::new();
    for row in snapshot.questions {
        if row["status"] == "dismissed" {
            continue;
        }
        let Question {
            item,
            answer,
            answer_source,
        } = serde_json::from_value(row).map_err(|_| unavailable())?;
        questions.push(json!({"id": item.id, "text": item.text,
            "status": item.status.as_deref().unwrap_or("open"), "answer": answer,
            "answer_source": answer_source, "evidence": item.evidence}));
    }
    // Support older Rust records that saved separate rows instead of a snapshot.
    if raw.is_none() {
        cards = repo
            .list_cards(id)
            .map_err(|_| ApiError::database_unavailable())?
            .into_iter()
            .map(|c| json!(c))
            .collect();
        questions = repo
            .list_questions(id, None)
            .map_err(|_| ApiError::database_unavailable())?
            .into_iter()
            .map(|q| json!(q))
            .collect();
    }
    let insights = repo
        .list_insights(id, None)
        .map_err(|_| ApiError::database_unavailable())?;
    Ok(json!({
        "meeting_id": id, "ref": reference, "device_id": null,
        "snapshot_available": raw.is_some(), "state_seq": snapshot.seq,
        "rolling_summary": snapshot.rolling_summary,
        "rolling_summary_evidence": snapshot.rolling_summary_evidence,
        "participants": participants, "custom_reports": snapshot.custom_reports,
        "cards": cards, "questions": questions,
        "title": meeting.title, "summary": meeting.summary,
        "notes": meeting.notes, "insights": insights,
    }))
}
