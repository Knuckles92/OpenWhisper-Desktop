//! Apply only the operations allowed for the current agent pass. Keep one
//! answer per submitted operation, including rejected ones, in request order.
use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::agent::tools::sanitize_evidence_ids;
use crate::error::{MeetingError, MeetingResult};
use crate::state::{
    ActorType, MAX_EVIDENCE_IDS, MeetingStateStore, OpResult, filter_notes_ops, live_note_ids,
};

pub(super) const MAX_BATCH_OPS: usize = 25;

fn normalize(
    op: &mut Value,
    valid: &HashSet<String>,
    starts: &HashMap<&str, f64>,
) -> Result<(), &'static str> {
    let Some(evidence) = op.get("evidence").and_then(Value::as_array) else {
        return Ok(());
    };
    if evidence.len() > MAX_EVIDENCE_IDS {
        return Err("invalid_evidence");
    }
    let mut repaired = Vec::new();
    for entry in evidence {
        let raw = entry.as_str().ok_or("invalid_evidence")?;
        let id = if valid.contains(raw) {
            raw.to_owned()
        } else {
            sanitize_evidence_ids(&[raw.to_owned()], valid)
                .pop()
                .filter(|id| valid.contains(id))
                .ok_or("unknown_evidence")?
        };
        repaired.push(id);
    }
    if op["op"] == "add_item"
        && matches!(op["card"].as_str(), Some("live_notes" | "timeline"))
        && (op["data"].is_null() || op["data"].is_object())
        && op["data"].get("start_s").is_none()
        && let Some(start) = repaired.first().and_then(|id| starts.get(id.as_str()))
    {
        op["data"]["start_s"] = json!((start * 1000.0).round() / 1000.0);
    }
    op["evidence"] = json!(repaired);
    Ok(())
}

pub fn apply_external_ops(
    store: &MeetingStateStore,
    actor: &str,
    pass: &str,
    ops: &[Value],
) -> MeetingResult<Vec<OpResult>> {
    if ops.is_empty() || ops.len() > MAX_BATCH_OPS {
        return Err(MeetingError::Validation(format!(
            "Submit 1 to {MAX_BATCH_OPS} operations."
        )));
    }
    if !matches!(pass, "cards" | "notes" | "polish" | "consolidation") {
        return Err(MeetingError::Validation(format!(
            "Unsupported pass {pass:?}."
        )));
    }
    let note_ids =
        (pass == "notes").then(|| live_note_ids(&store.snapshot()).into_iter().collect());
    let segments = store.segments();
    let valid = segments.iter().map(|s| s.id.clone()).collect();
    let starts = segments
        .iter()
        .map(|s| (s.id.as_str(), s.start_s))
        .collect();
    let mut allowed = Vec::new();
    let mut denied = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let name = op["op"].as_str().unwrap_or_default();
        let mut normalized = op.clone();
        let result = if pass == "polish" && name != "revise_segment_text" {
            Err("polish_only")
        } else if pass == "notes"
            && filter_notes_ops(std::slice::from_ref(op), note_ids.as_ref()).is_empty()
        {
            Err("notes_only")
        } else if !matches!(
            name,
            "add_item"
                | "update_item"
                | "remove_item"
                | "set_topic"
                | "set_rolling_summary"
                | "upsert_participant"
                | "suggest_participant_name"
                | "ask_question"
                | "resolve_question"
                | "revise_segment_text"
        ) {
            return Err(MeetingError::PermissionDenied(format!(
                "Agents cannot use the operation {name:?}."
            )));
        } else {
            normalize(&mut normalized, &valid, &starts)
        };
        match result {
            Ok(()) => allowed.push(normalized),
            Err(reason) => denied.push((index, OpResult::rejected(name, reason))),
        }
    }
    let mut results = store.apply(ActorType::Agent, Some(actor), &allowed);
    for (index, rejected) in denied {
        results.insert(index, rejected);
    }
    // Keep desktop rejection strings stable. Assistants use Python's reason
    // codes to decide whether a retry is appropriate.
    for (op, result) in ops.iter().zip(&mut results) {
        let reason = match result.reason.as_deref() {
            Some("item_locked_by_human") => "human_edited",
            Some("revision_conflict") => "revision_mismatch",
            Some("agent_cannot_write_user_notes") => "human_only_card",
            Some("item_not_found") => "unknown_item",
            Some("card_limit_reached") => "card_full",
            _ => continue,
        };
        result.reason = Some(reason.to_owned());
        if result.target_id.is_none() {
            result.target_id = op["id"].as_str().map(str::to_owned);
        }
    }
    Ok(results)
}
