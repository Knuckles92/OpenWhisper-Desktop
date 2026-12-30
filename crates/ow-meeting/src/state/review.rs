//! Host decisions update the insight, its linked note and the review in one store patch.
use super::{
    ActorType, CardItem, InsightReviewItem, ItemStatus, MAX_ITEM_TEXT_LEN, MAX_ITEMS_PER_CARD,
    MeetingState, OpResult, check_data_size, new_prefixed_id,
};
use chrono::Utc;
use serde_json::{Value, json};

const CLARIFICATION: &str = "\n\nUser clarification (supersedes earlier wording on this point): ";

pub(super) fn apply(
    state: &mut MeetingState,
    actor: ActorType,
    actor_id: Option<&str>,
    op: &Value,
    name: &str,
) -> OpResult {
    if actor != ActorType::Host {
        return OpResult::rejected(name, "host_only");
    }
    if state.status != "ended"
        || matches!(state.finalization.status.as_str(), "pending" | "running")
    {
        return OpResult::rejected(name, "meeting_not_ready");
    }
    let Some(index) = state
        .review
        .items
        .iter()
        .position(|q| Some(q.id.as_str()) == op["question_id"].as_str())
    else {
        return OpResult::rejected(name, "unknown_review_question");
    };
    let mut q = state.review.items[index].clone();
    let Some(item) = state.find_item(&q.item_id).cloned() else {
        return OpResult::rejected(name, "review_changed");
    };
    if q.revision.is_some_and(|r| r != item.revision)
        || q.evidence != item.evidence
        || (item.status == ItemStatus::Removed && q.note.is_none())
    {
        return OpResult::rejected(name, "review_changed");
    }
    if q.status != "open" && name != "review_reopen" {
        return OpResult::rejected(name, "already_closed");
    }
    match name {
        "review_reopen" => q.status = "open".into(),
        "review_skip" => q.status = "skipped".into(),
        _ => {
            if let Err(reason) = answer(state, &mut q, item, actor_id, op) {
                return OpResult::rejected(name, reason);
            }
        }
    }
    let id = q.item_id.clone();
    state.review.items[index] = q;
    let mut result = OpResult::ok(
        name,
        Some(json!({"entity":"review","review":state.review,"item":state.find_item(&id)})),
    );
    result.target_id = Some(id);
    result
}

fn field_text<'a>(op: &'a Value, key: &str) -> Option<&'a str> {
    let text = match op.get(key) {
        Some(value) => value.as_str()?,
        None => "",
    };
    (text.chars().count() <= 120).then(|| text.trim())
}

fn answer(
    state: &mut MeetingState,
    q: &mut InsightReviewItem,
    mut item: CardItem,
    actor_id: Option<&str>,
    op: &Value,
) -> Result<(), &'static str> {
    let action = op["answer"].as_str().unwrap_or_default();
    let label = match (q.field.as_str(), action) {
        (_, "edit") => "Corrected",
        (_, "incorrect") => "Incorrect; removed",
        ("owner" | "deadline", _) => return Err("invalid_review_answer"),
        ("acceptance", "accepted") => "Agreed",
        ("acceptance", "offered") => "Only offered, not agreed",
        ("resolution", "resolved") => "Risk resolved",
        ("resolution", "open") => "Risk remains open",
        ("support" | "", "accurate") => "Confirmed as accurate",
        _ => return Err("invalid_review_answer"),
    };
    let mut text = match op.get("text") {
        None => item.text.as_str(),
        Some(v) => v.as_str().ok_or("invalid_review_text")?,
    };
    if text.trim().is_empty() || text.chars().count() > 3500 {
        return Err("invalid_review_text");
    }
    text = text.trim();
    let mut data = if item.data.is_object() {
        item.data.clone()
    } else {
        json!({})
    };
    let mut suffix = String::new();
    match (action, q.field.as_str()) {
        ("edit", "owner") => {
            let owner = &op["owner_participant_id"];
            let person = state
                .participants
                .iter()
                .find(|p| Some(p.id.as_str()) == owner.as_str());
            if !owner.is_null() && person.is_none() {
                return Err("invalid_owner");
            }
            let name = field_text(op, "owner_name").ok_or("invalid_owner")?;
            if (owner != &data["owner_participant_id"]
                || (person.is_none() && name != data["owner_name"].as_str().unwrap_or_default()))
                && text == item.text
            {
                return Err("review_wording_required");
            }
            data["owner_participant_id"] = owner.clone();
            data["owner_name"] = json!(if person.is_none() { name } else { "" });
            data.as_object_mut().unwrap().remove("owner");
            let display = person
                .map(|p| p.display_name.as_str())
                .unwrap_or(if name.is_empty() { "Unassigned" } else { name });
            suffix = format!(" Owner: {display}.");
        }
        ("edit", "deadline") => {
            let deadline = field_text(op, "deadline").ok_or("invalid_deadline")?;
            let current = data["deadline"]
                .as_str()
                .filter(|d| !d.is_empty())
                .or_else(|| data["due_date"].as_str())
                .unwrap_or_default();
            if deadline != current && text == item.text {
                return Err("review_wording_required");
            }
            data["deadline"] = json!((!deadline.is_empty()).then_some(deadline));
            data.as_object_mut().unwrap().remove("due_date");
            suffix = format!(
                " Deadline: {}.",
                if deadline.is_empty() {
                    "None agreed"
                } else {
                    deadline
                }
            );
        }
        ("offered" | "accepted", _) => data["commitment"] = json!(action),
        ("resolved" | "open", _) => data["resolution"] = json!(action),
        _ => {}
    }
    if !check_data_size(&data) {
        return Err("data_too_large");
    }
    let now = Utc::now().to_rfc3339();
    const OFFER: &str = "Offered, not agreed: ";
    const RESOLVED: &str = "Resolved: ";
    let wording = match action {
        "offered" if !text.starts_with(OFFER) => format!("{OFFER}{text}"),
        "accepted" if q.answer.as_deref() == Some("offered") => {
            text.strip_prefix(OFFER).unwrap_or(text).to_owned()
        }
        "resolved" if !text.starts_with(RESOLVED) => format!("{RESOLVED}{text}"),
        "open" if q.answer.as_deref() == Some("resolved") => {
            text.strip_prefix(RESOLVED).unwrap_or(text).to_owned()
        }
        _ => text.to_owned(),
    };
    let correction = format!("{label} — {wording}{suffix}");
    // A saved note id alone does not authorize changing another card.
    let notes = &state.cards["user_notes"];
    let linked = notes.iter().position(|n| {
        Some(n.id.as_str()) == q.note_id.as_deref() && n.data["review_item_id"] == item.id
    });
    if linked.is_none() && notes.len() >= MAX_ITEMS_PER_CARD {
        return Err("item_limit");
    }
    let Some(target) = state.cards.values_mut().flatten().find(|c| c.id == item.id) else {
        return Err("review_changed");
    };
    item.data = data;
    item.text = wording;
    item.status = if action == "incorrect" {
        "removed"
    } else {
        "edited"
    }
    .into();
    item.updated_at = now.clone();
    item.revision = item.revision.saturating_add(1);
    *target = item.clone();
    if let Some(check) = state.citation_checks.get_mut(&item.id) {
        check.invalidated = true;
    }
    let notes = state.cards.entry("user_notes".to_owned()).or_default();
    if let Some(idx) = linked {
        let note = &mut notes[idx];
        note.text = correction.clone();
        note.status = "edited".into();
        note.revision = note.revision.saturating_add(1);
        note.updated_at = now.clone();
    } else {
        let id = new_prefixed_id("it");
        q.note_id = Some(id.clone());
        notes.push(CardItem {
            id,
            card: "user_notes".into(),
            text: correction.clone(),
            status: "edited".into(),
            pinned: false,
            confirmed: false,
            revision: 1,
            evidence: item.evidence.clone(),
            data: json!({"review_item_id":item.id}),
            author_type: "user".into(),
            author_id: actor_id.map(str::to_owned),
            created_at: now.clone(),
            updated_at: now.clone(),
        });
    }
    for note in state.cards.entry("live_notes".to_owned()).or_default() {
        if note.status == ItemStatus::Removed
            || !note.evidence.iter().any(|e| item.evidence.contains(e))
        {
            continue;
        }
        let suffix = format!("{CLARIFICATION}{correction}");
        let old = q.note.as_ref().map(|s| format!("{CLARIFICATION}{s}"));
        let revised = match old {
            Some(v) if note.text.contains(&v) => note.text.replace(&v, &suffix),
            _ => format!("{}{suffix}", note.text),
        };
        if revised.chars().count() <= MAX_ITEM_TEXT_LEN {
            note.text = revised;
            note.status = "edited".into();
            note.revision = note.revision.saturating_add(1);
            note.updated_at = now.clone();
        }
    }
    q.revision = Some(item.revision);
    q.note = Some(correction);
    q.answer = Some(action.into());
    q.status = "answered".into();
    Ok(())
}
