//! Apply a validated [`MeetingOp`] to a meeting and its transcript.

use std::collections::HashSet;

use chrono::Utc;
use serde_json::{Map, Value, json};

use super::op::{
    AuthorType, CardKey, Change, ItemStatus, MeetingOp, ParticipantKind, QuestionStatus,
    ReportStatus, ReportUpdate, check_occurrence_correction,
};
use super::{
    ActorType, CardItem, CitationCheckRecord, CustomReportRecord, InboxQuestion,
    MAX_CUSTOM_REPORTS, MAX_EVIDENCE_IDS, MAX_HIGHLIGHT_PULSES, MAX_ITEMS_PER_CARD,
    MAX_OPEN_QUESTIONS, MAX_OPEN_QUESTIONS_HUMAN, MAX_TERM_RULES, MeetingState, OpResult,
    Participant, RESOLVE_CONFIDENCE, ScopedCorrection, StoredSegment, TermCorrectionRule,
    item_text_too_similar, new_prefixed_id, normalize_text_for_dedupe, review,
};
use crate::intel::citations;

const MAX_PARTICIPANTS: usize = 200;

/// What changed, or the reason nothing did.
type Outcome = Result<Value, Refusal>;

struct Refusal {
    reason: &'static str,
    /// What the sender should read again before retrying.
    target_id: Option<String>,
    current_revision: Option<u64>,
}

impl From<&'static str> for Refusal {
    fn from(reason: &'static str) -> Self {
        Self {
            reason,
            target_id: None,
            current_revision: None,
        }
    }
}

impl Refusal {
    fn conflict(item: &CardItem) -> Self {
        Self {
            reason: "revision_conflict",
            target_id: Some(item.id.clone()),
            current_revision: Some(item.revision),
        }
    }
}

/// Apply one JSON-encoded op to `state` and `segments`, enforcing OpenWhisper actor permissions,
/// duplicate rejection, revision checks, and card limits.
pub fn apply_single_op(
    state: &mut MeetingState,
    segments: &mut [StoredSegment],
    actor_type: ActorType,
    actor_id: Option<&str>,
    op: &Value,
) -> OpResult {
    apply_tracked_op(state, segments, actor_type, actor_id, op, &mut |_, _| {})
}

// The store snapshots only rows that actually receive a write. Most meeting
// operations (notes, cards, questions) never need a copy of the transcript.
pub(super) fn apply_tracked_op(
    state: &mut MeetingState,
    segments: &mut [StoredSegment],
    actor_type: ActorType,
    actor_id: Option<&str>,
    op: &Value,
    before_edit: &mut impl FnMut(usize, &StoredSegment),
) -> OpResult {
    let result = apply_op(state, segments, actor_type, actor_id, op, before_edit);
    if result.ok && !state.citation_checks.is_empty() {
        recheck_citations(state, &result, op);
    }
    result
}

/// Checks that read wording or a speaker this edit changed no longer count.
fn recheck_citations(state: &mut MeetingState, result: &OpResult, op: &Value) {
    let item = result
        .effect
        .as_ref()
        .and_then(|effect| effect.get("item").or_else(|| effect.get("removed")));
    if item.is_some_and(|item| item["card"] == CardKey::UserNotes.as_str())
        || matches!(
            result.op.as_str(),
            "add_term_correction" | "remove_term_correction"
        )
    {
        for check in state.citation_checks.values_mut() {
            check.invalidated = true;
        }
    } else if result.op == "reassign_segment_speaker"
        && let Some(id) = op["segment_id"].as_str()
    {
        for item in state.cards.values().flatten() {
            if item.evidence.iter().any(|cited| cited == id)
                && let Some(check) = state.citation_checks.get_mut(&item.id)
            {
                check.invalidated = true;
            }
        }
    }
}

fn apply_op(
    state: &mut MeetingState,
    segments: &mut [StoredSegment],
    actor_type: ActorType,
    actor_id: Option<&str>,
    op: &Value,
    before_edit: &mut impl FnMut(usize, &StoredSegment),
) -> OpResult {
    state.ensure_canonical_cards();
    // Review answers change the insight, its note and the review together.
    if let Some(name @ ("review_answer" | "review_skip" | "review_reopen")) = op["op"].as_str() {
        return review::apply(state, actor_type, actor_id, op, name);
    }
    let MeetingOp {
        name,
        evidence,
        change,
    } = match MeetingOp::parse(op, actor_type) {
        Ok(op) => op,
        Err(refused) => return *refused,
    };
    let edit = Edit {
        state,
        segments,
        actor: actor_type,
        actor_id,
        evidence,
        now: Utc::now().to_rfc3339(),
        before_edit,
    };
    match edit.apply(change) {
        Ok(effect) => OpResult::ok(name, Some(effect)),
        Err(refusal) => OpResult {
            target_id: refusal.target_id,
            current_revision: refusal.current_revision,
            ..OpResult::rejected(name, refusal.reason)
        },
    }
}

struct Edit<'a, F> {
    state: &'a mut MeetingState,
    segments: &'a mut [StoredSegment],
    actor: ActorType,
    actor_id: Option<&'a str>,
    evidence: Vec<String>,
    now: String,
    before_edit: &'a mut F,
}

impl<F: FnMut(usize, &StoredSegment)> Edit<'_, F> {
    fn apply(mut self, change: Change) -> Outcome {
        match change {
            Change::AddItem {
                card,
                id,
                text,
                data,
            } => self.add_item(card, id, text, data),
            Change::UpdateItem {
                id,
                base_revision,
                force,
                text,
                data,
                restore_status,
            } => {
                let (card, item) = self.item(&id)?;
                self.may_edit(&card, item)?;
                let item = &mut self.state.cards.get_mut(&card).ok_or("item_not_found")?[item];
                let agent = self.actor == ActorType::Agent;
                if (agent || base_revision.is_some()) && base_revision != Some(item.revision) {
                    return Err(Refusal::conflict(item));
                }
                if text.is_none() && data.is_none() && restore_status.is_none() {
                    return Err("empty_update".into());
                }
                if agent && self.evidence.is_empty() && item.evidence.is_empty() {
                    return Err("missing_evidence".into());
                }
                if let Some(text) = text {
                    item.text = text;
                }
                if let Some(mut data) = data {
                    if card == CardKey::LiveNotes.as_str()
                        && !force
                        && let Some(old) = item.data.as_object()
                    {
                        for key in ["heading", "start_s"] {
                            if let (false, Some(kept)) = (data.contains_key(key), old.get(key)) {
                                data.insert(key.to_owned(), kept.clone());
                            }
                        }
                    }
                    item.data = Value::Object(data);
                }
                if let Some(status) = restore_status {
                    item.confirmed = status == ItemStatus::Confirmed;
                    item.status = status;
                } else if matches!(self.actor, ActorType::Host | ActorType::Guest) {
                    item.confirmed = false;
                    item.status = ItemStatus::Edited;
                }
                if force && !self.evidence.is_empty() {
                    item.evidence = self.evidence;
                } else {
                    for id in self.evidence {
                        if item.evidence.len() >= MAX_EVIDENCE_IDS {
                            break;
                        }
                        if !item.evidence.contains(&id) {
                            item.evidence.push(id);
                        }
                    }
                }
                item.revision += 1;
                item.updated_at = self.now;
                self.state.citation_checks.remove(&id);
                Ok(json!({ "item": item }))
            }
            Change::RemoveItem { id, base_revision } => {
                let (card, at) = self.item(&id)?;
                self.may_edit(&card, at).map_err(|reason| match reason {
                    // Removal names the lock for the host's own notes too.
                    "agent_cannot_write_user_notes" => "item_locked_by_human",
                    reason => reason,
                })?;
                let items = self.state.cards.get_mut(&card).ok_or("item_not_found")?;
                if (self.actor == ActorType::Agent || base_revision.is_some())
                    && base_revision != Some(items[at].revision)
                {
                    return Err(Refusal::conflict(&items[at]));
                }
                let removed = items.remove(at);
                self.state.citation_checks.remove(&removed.id);
                Ok(json!({ "removed": removed }))
            }
            Change::PinItem { id, pinned } => self.mark_item(&id, |item| item.pinned = pinned),
            Change::ConfirmItem { id, confirmed } => self.mark_item(&id, |item| {
                item.confirmed = confirmed;
                item.status = if confirmed {
                    ItemStatus::Confirmed
                } else {
                    ItemStatus::Proposed
                };
            }),
            Change::SetTopic { text } => {
                self.state.topic = text;
                if let Some(history) = self
                    .state
                    .runtime
                    .entry("topic_history")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                {
                    history.push(json!({
                        "text": self.state.topic,
                        "ts": self.now,
                        "evidence": self.evidence,
                        "actor_type": self.actor,
                    }));
                }
                Ok(json!({ "topic": self.state.topic }))
            }
            Change::SetRollingSummary { text } => {
                self.state.rolling_summary = text;
                self.state.rolling_summary_evidence = self.evidence;
                Ok(json!({ "rolling_summary": self.state.rolling_summary }))
            }
            Change::SetTitle { text } => {
                self.state.title = text;
                Ok(json!({ "title": self.state.title }))
            }
            Change::SetIntent { text } => {
                self.state.meeting_brief = text;
                Ok(json!({ "meeting_brief": self.state.meeting_brief }))
            }
            Change::SetCloudEnabled { enabled } => {
                self.state.cloud_enabled = enabled;
                Ok(json!({ "cloud_enabled": enabled }))
            }
            Change::UpsertParticipant {
                id,
                display_name,
                kind,
                is_provisional,
            } => self.upsert_participant(id, display_name, kind, is_provisional),
            Change::RenameParticipant {
                id,
                display_name,
                is_provisional,
            } => {
                self.participant(&id)?;
                self.name_participant(&id, display_name, is_provisional, false)
            }
            Change::SuggestParticipantName { id, name } => {
                if confirmed_person(self.participant(&id)?) {
                    return Err("participant_locked_by_human".into());
                }
                self.name_participant(&id, name, true, true)
            }
            Change::AskQuestion { text } => self.ask(text),
            Change::ResolveQuestion {
                id,
                answer,
                confidence,
            } => {
                let agent = self.actor == ActorType::Agent;
                let question = self.question(&id)?;
                if agent && question.status != QuestionStatus::Open {
                    return Err("question_not_open".into());
                }
                if !agent || confidence >= RESOLVE_CONFIDENCE {
                    let source = if self.actor == ActorType::Host {
                        "user"
                    } else {
                        "audio"
                    };
                    return self.settle(&id, answer, confidence, source);
                }
                question.suggested_answer = Some(answer);
                question.confidence = Some(confidence);
                Ok(json!({ "question": question, "suggested": true }))
            }
            Change::AnswerQuestion { id, answer } => {
                // The host's own answer keeps the evidence the question was asked with.
                self.evidence.clear();
                let reply = json!({
                    "text": answer,
                    "author_type": self.actor.as_str(),
                    "author_id": self.actor_id,
                    "ts": self.now,
                });
                self.question(&id)?.thread.push(reply);
                self.settle(&id, answer, 1.0, "user")
            }
            Change::ReopenQuestion { id } => {
                let question = self.question(&id)?;
                if question.status == QuestionStatus::Open {
                    return Err("already_open".into());
                }
                question.status = QuestionStatus::Open;
                question.answer_text = None;
                question.answer_source = None;
                question.confidence = None;
                question.resolved_at = None;
                question.resolved_by = None;
                Ok(json!({ "question": question }))
            }
            Change::DismissQuestion { id } => {
                let (now, by) = (self.now.clone(), self.actor_id.map(str::to_owned));
                let question = self.question(&id)?;
                if question.status == QuestionStatus::Dismissed {
                    return Err("already_dismissed".into());
                }
                question.status = QuestionStatus::Dismissed;
                question.resolved_at = Some(now);
                question.resolved_by = by;
                Ok(json!({ "question": question }))
            }
            Change::ReviseSegmentText { segment_id, text } => self.revise_segment(segment_id, text),
            Change::RevertScopedCorrection { id } => {
                let correction = self
                    .state
                    .scoped_corrections
                    .iter_mut()
                    .find(|correction| correction.id == id)
                    .ok_or("correction_not_found")?;
                if correction.reverted {
                    return Err("already_reverted".into());
                }
                if let Some((at, segment)) = find_segment(self.segments, &correction.segment_id) {
                    (self.before_edit)(at, segment);
                    segment.text.clone_from(&correction.original_text);
                }
                correction.reverted = true;
                Ok(json!({ "correction": correction }))
            }
            Change::ReassignSegmentSpeaker {
                segment_id,
                participant_id,
                force,
                source,
            } => {
                let name = match &participant_id {
                    Some(id) => Some(self.participant(id)?.display_name.clone()),
                    None => None,
                };
                let (at, segment) =
                    find_segment(self.segments, &segment_id).ok_or("segment_not_found")?;
                let host = self.actor == ActorType::Host;
                if segment.speaker_pinned && !host && !force {
                    return Err("segment_speaker_pinned".into());
                }
                (self.before_edit)(at, segment);
                segment.speaker_participant_id = participant_id;
                segment.speaker_label = name;
                if host {
                    segment.speaker_pinned = true;
                    segment.speaker_source = "human".to_owned();
                } else {
                    segment.speaker_source = source;
                }
                Ok(json!({ "segment": segment }))
            }
            Change::AddTermCorrection { heard, replacement } => {
                if self.state.term_corrections.len() >= MAX_TERM_RULES {
                    return Err("term_rule_limit_reached".into());
                }
                let rule = TermCorrectionRule {
                    id: new_prefixed_id("tc"),
                    heard,
                    replacement,
                    author: self.author(),
                    evidence: self.evidence,
                    created_at: self.now,
                };
                let effect = json!({ "rule": rule });
                self.state.term_corrections.push(rule);
                Ok(effect)
            }
            Change::RemoveTermCorrection { id } => {
                let rules = &mut self.state.term_corrections;
                let before = rules.len();
                rules.retain(|rule| rule.id != id);
                if rules.len() == before {
                    return Err("rule_not_found".into());
                }
                Ok(json!({ "removed_id": id }))
            }
            Change::AddReport {
                only_one_running,
                id,
                request,
                title,
                status,
                markdown,
            } => {
                let reports = &mut self.state.custom_reports;
                if reports.len() >= MAX_CUSTOM_REPORTS {
                    return Err("report_limit_reached".into());
                }
                if only_one_running && reports.iter().any(|r| r.status == ReportStatus::Running) {
                    return Err("report_already_running".into());
                }
                let report = CustomReportRecord {
                    id: id.unwrap_or_else(|| new_prefixed_id("r")),
                    request,
                    title,
                    status,
                    markdown,
                    error: None,
                    sources: Vec::new(),
                    created_at: self.now.clone(),
                    updated_at: self.now,
                };
                let effect = json!({ "report": report });
                reports.push(report);
                Ok(effect)
            }
            Change::UpdateReport(update) => self.update_report(update),
            Change::RemoveReport { id } => {
                let reports = &mut self.state.custom_reports;
                let before = reports.len();
                reports.retain(|report| report.id != id);
                if reports.len() == before {
                    return Err("report_not_found".into());
                }
                Ok(json!({ "removed_id": id }))
            }
            Change::PublishHighlights { pulses } => {
                let highlights = &mut self.state.highlights;
                let mut added = 0usize;
                for pulse in pulses {
                    if let Some(known) = highlights.iter_mut().find(|known| known.id == pulse.id) {
                        *known = pulse;
                    } else {
                        highlights.push(pulse);
                        added += 1;
                    }
                }
                let excess = highlights.len().saturating_sub(MAX_HIGHLIGHT_PULSES);
                highlights.drain(..excess);
                Ok(json!({ "added": added }))
            }
            Change::CitationCheck {
                item_id,
                revision,
                status,
                model,
                source_fingerprint,
                supported,
                score,
            } => {
                if let Some(revision) = revision {
                    let item = self.state.find_item(&item_id).ok_or("item_not_found")?;
                    if item.revision != revision {
                        return Err("revision_conflict".into());
                    }
                    // Read the corrected sources again under the lock that publishes the result.
                    // This catches speaker and wording changes made during the check.
                    if !source_fingerprint.is_empty() {
                        let sources = citations::evidence(self.state, self.segments, item);
                        if citations::fingerprint(&sources) != source_fingerprint {
                            return Err("citation_sources_changed".into());
                        }
                    }
                }
                let check = CitationCheckRecord {
                    status,
                    revision,
                    model,
                    source_fingerprint,
                    item_id: item_id.clone(),
                    supported,
                    score,
                    checked_at: self.now,
                    invalidated: false,
                };
                let effect = json!({ "citation_check": check });
                self.state.citation_checks.insert(item_id, check);
                Ok(effect)
            }
            Change::InvalidateCitations { segment_ids } => {
                let citing: Option<HashSet<&str>> = segment_ids.as_ref().map(|ids| {
                    let items = self.state.cards.values().flatten();
                    items
                        .filter(|item| item.evidence.iter().any(|id| ids.contains(id)))
                        .map(|item| item.id.as_str())
                        .collect()
                });
                let mut count = 0usize;
                for (item_id, check) in &mut self.state.citation_checks {
                    let affected = citing
                        .as_ref()
                        .is_none_or(|items| items.contains(item_id.as_str()));
                    if affected && !check.invalidated {
                        check.invalidated = true;
                        count += 1;
                    }
                }
                Ok(json!({ "invalidated": count }))
            }
            Change::VoiceFeedback { feedback } => {
                self.state.voice_feedback = Some(feedback.clone());
                Ok(json!({ "voice_feedback": feedback }))
            }
            Change::UpdateReview {
                status,
                message,
                items,
                item,
            } => {
                let review = &mut self.state.review;
                if let Some(status) = status {
                    review.status = status;
                }
                if let Some(message) = message {
                    review.message = message;
                }
                if let Some(items) = items {
                    review.items = items;
                }
                if let Some(update) = item
                    && let Some(item) = review.items.iter_mut().find(|item| item.id == update.id)
                {
                    if let Some(status) = update.status {
                        item.status = status;
                    }
                    if update.note.is_some() {
                        item.note = update.note;
                    }
                }
                Ok(json!({ "review": review }))
            }
        }
    }

    fn author(&self) -> String {
        self.actor_id.unwrap_or(self.actor.as_str()).to_owned()
    }

    /// The card holding an item and its place there.
    fn item(&self, id: &str) -> Result<(String, usize), &'static str> {
        self.state
            .cards
            .iter()
            .find_map(|(card, items)| {
                let at = items.iter().position(|item| item.id == id)?;
                Some((card.clone(), at))
            })
            .ok_or("item_not_found")
    }

    fn may_edit(&self, card: &str, at: usize) -> Result<(), &'static str> {
        let user_notes = card == CardKey::UserNotes.as_str();
        match self.actor {
            ActorType::Guest if !user_notes => Err("guest_forbidden_card"),
            ActorType::Agent if user_notes => Err("agent_cannot_write_user_notes"),
            ActorType::Agent if self.state.cards[card][at].is_protected() => {
                Err("item_locked_by_human")
            }
            _ => Ok(()),
        }
    }

    fn mark_item(self, id: &str, mark: impl FnOnce(&mut CardItem)) -> Outcome {
        let item = self
            .state
            .cards
            .values_mut()
            .flatten()
            .find(|item| item.id == id)
            .ok_or("item_not_found")?;
        mark(item);
        item.revision += 1;
        item.updated_at = self.now;
        Ok(json!({ "item": item }))
    }

    fn add_item(
        self,
        card: CardKey,
        id: Option<String>,
        text: String,
        mut data: Map<String, Value>,
    ) -> Outcome {
        if card == CardKey::UserNotes
            && data.get("kind").and_then(Value::as_str) == Some("occurrence_correction")
        {
            self.anchor_correction(&mut data)?;
        }
        if self.state.cards[card.as_str()].len() >= MAX_ITEMS_PER_CARD {
            return Err("card_limit_reached".into());
        }
        if self.actor == ActorType::Agent && self.repeats_an_item(card, &text) {
            return Err("duplicate_item".into());
        }
        let items = self
            .state
            .cards
            .entry(card.as_str().to_owned())
            .or_default();
        let edited = matches!(self.actor, ActorType::Host | ActorType::Guest);
        let item = CardItem {
            id: id.unwrap_or_else(|| new_prefixed_id("it")),
            card: card.as_str().to_owned(),
            text,
            status: if edited {
                ItemStatus::Edited
            } else {
                ItemStatus::Proposed
            },
            pinned: false,
            confirmed: false,
            revision: 1,
            evidence: self.evidence,
            data: Value::Object(data),
            author_type: AuthorType::from(self.actor),
            author_id: self.actor_id.map(str::to_owned),
            created_at: self.now.clone(),
            updated_at: self.now,
        };
        let effect = json!({ "item": item });
        items.push(item);
        Ok(effect)
    }

    /// Tie a correction to the words the sender selected in the corrected transcript.
    fn anchor_correction(&self, data: &mut Map<String, Value>) -> Result<(), &'static str> {
        let line = self
            .segments
            .iter()
            .find(|line| self.evidence.first() == Some(&line.id))
            .ok_or("unknown_evidence")?;
        let words = |key| data.get(key).and_then(Value::as_str).unwrap_or_default();
        if let Some(start) = data.get("display_start").and_then(Value::as_u64) {
            let selected = words("selected_text").trim();
            if selected.chars().count() > 120 {
                return Err("invalid_occurrence_correction");
            }
            let (index, fingerprint) = self
                .state
                .corrections()
                .anchor(
                    &line.id,
                    &line.text,
                    selected,
                    start,
                    words("display_fingerprint"),
                )
                .ok_or("Select an unchanged word or phrase in the transcript.")?;
            data.insert("occurrence_index".to_owned(), json!(index));
            data.insert("base_fingerprint".to_owned(), json!(fingerprint));
        }
        check_occurrence_correction(data, &self.evidence).ok_or("invalid_occurrence_correction")
    }

    /// Whether the agent already said this. Running notes repeat the other cards by design.
    fn repeats_an_item(&self, card: CardKey, text: &str) -> bool {
        self.state.cards.iter().any(|(other, items)| {
            let same_card = other == card.as_str();
            let notes = CardKey::LiveNotes;
            if other == CardKey::UserNotes.as_str()
                || (!same_card && (other == notes.as_str() || card == notes))
            {
                return false;
            }
            let (jaccard, containment) = if same_card {
                (0.60, 0.75)
            } else {
                (0.75, 0.90)
            };
            items.iter().any(|item| {
                item.status != ItemStatus::Removed
                    && item_text_too_similar(&item.text, text, jaccard, containment)
            })
        })
    }

    fn participant(&mut self, id: &str) -> Result<&mut Participant, &'static str> {
        self.state
            .participants
            .iter_mut()
            .find(|person| person.id == id)
            .ok_or("participant_not_found")
    }

    fn upsert_participant(
        mut self,
        id: Option<String>,
        display_name: String,
        kind: ParticipantKind,
        is_provisional: bool,
    ) -> Outcome {
        if let Some(id) = &id
            && let Ok(person) = self.participant(id)
        {
            let locked = confirmed_person(person);
            if self.actor == ActorType::Agent && locked {
                return Err("participant_locked_by_human".into());
            }
            return self.name_participant(id, display_name, is_provisional, false);
        }
        if self.actor == ActorType::Agent && id.is_some() {
            return Err("participant_not_found".into());
        }
        if self.state.participants.len() >= MAX_PARTICIPANTS {
            return Err("participant_limit_reached".into());
        }
        let person = Participant {
            id: id
                .filter(|id| !id.trim().is_empty())
                .unwrap_or_else(|| new_prefixed_id("p")),
            display_name,
            kind,
            is_provisional,
            suggested_name: None,
        };
        let effect = json!({ "participant": person });
        self.state.participants.push(person);
        Ok(effect)
    }

    /// Rename someone and every transcript line that shows their name.
    fn name_participant(
        mut self,
        id: &str,
        name: String,
        is_provisional: bool,
        suggested: bool,
    ) -> Outcome {
        for (at, segment) in self.segments.iter_mut().enumerate() {
            if segment.speaker_participant_id.as_deref() == Some(id)
                && segment.speaker_label.as_ref() != Some(&name)
            {
                (self.before_edit)(at, segment);
                segment.speaker_label = Some(name.clone());
            }
        }
        let person = self.participant(id)?;
        person.suggested_name = suggested.then(|| name.clone());
        person.display_name = name;
        person.is_provisional = is_provisional;
        Ok(json!({ "participant": person }))
    }

    fn question(&mut self, id: &str) -> Result<&mut InboxQuestion, &'static str> {
        self.state
            .questions
            .iter_mut()
            .find(|question| question.id == id)
            .ok_or("question_not_found")
    }

    fn ask(self, text: String) -> Outcome {
        let questions = &mut self.state.questions;
        let limit = match self.actor {
            ActorType::Agent => MAX_OPEN_QUESTIONS,
            ActorType::Host | ActorType::Guest => MAX_OPEN_QUESTIONS_HUMAN,
            ActorType::System => usize::MAX,
        };
        let open = questions
            .iter()
            .filter(|question| question.status == QuestionStatus::Open);
        if open.count() >= limit {
            return Err("question_limit".into());
        }
        let words = normalize_text_for_dedupe(&text);
        if questions.iter().any(|question| {
            question.status == QuestionStatus::Open
                && normalize_text_for_dedupe(&question.text) == words
        }) {
            return Err("duplicate_question".into());
        }
        let question = InboxQuestion {
            id: new_prefixed_id("q"),
            text,
            status: QuestionStatus::Open,
            answer_text: None,
            answer_source: None,
            thread: Vec::new(),
            suggested_answer: None,
            confidence: None,
            evidence: self.evidence,
            created_at: self.now,
            resolved_at: None,
            resolved_by: None,
        };
        let effect = json!({ "question": question });
        questions.push(question);
        Ok(effect)
    }

    fn settle(mut self, id: &str, answer: String, confidence: f64, source: &str) -> Outcome {
        let (now, by) = (self.now.clone(), self.author());
        let evidence = std::mem::take(&mut self.evidence);
        let question = self.question(id)?;
        question.status = QuestionStatus::Resolved;
        question.answer_text = Some(answer);
        question.suggested_answer = None;
        question.answer_source = Some(source.to_owned());
        question.confidence = Some(confidence);
        question.resolved_at = Some(now);
        question.resolved_by = Some(by);
        for id in evidence {
            if !question.evidence.contains(&id) {
                question.evidence.push(id);
            }
        }
        Ok(json!({ "question": question }))
    }

    fn revise_segment(self, segment_id: String, text: String) -> Outcome {
        // The agent sees corrected text. Writing a one-off human edit back into the raw speech
        // would prevent removing that edit later.
        if self.actor == ActorType::Agent
            && self.state.correction_notes().any(|note| {
                note.data["kind"] == "occurrence_correction" && note.evidence.contains(&segment_id)
            })
        {
            return Err(Refusal {
                target_id: Some(segment_id),
                ..Refusal::from("human_scoped_correction")
            });
        }
        let author = self.author();
        let (at, segment) = find_segment(self.segments, &segment_id).ok_or("segment_not_found")?;
        (self.before_edit)(at, segment);
        let original_text = std::mem::replace(&mut segment.text, text.clone());
        // Citations were checked against the earlier wording.
        for item in self.state.cards.values().flatten() {
            if item.evidence.contains(&segment_id)
                && let Some(check) = self.state.citation_checks.get_mut(&item.id)
            {
                check.invalidated = true;
            }
        }
        let correction = ScopedCorrection {
            id: new_prefixed_id("sc"),
            segment_id,
            original_text,
            revised_text: text,
            reverted: false,
            author,
            created_at: self.now,
        };
        let effect = json!({ "segment": segment, "correction": correction });
        self.state.scoped_corrections.push(correction);
        Ok(effect)
    }

    fn update_report(self, update: ReportUpdate) -> Outcome {
        let report = self
            .state
            .custom_reports
            .iter_mut()
            .find(|report| report.id == update.id)
            .ok_or("report_not_found")?;
        if update.finishes {
            if report.status != ReportStatus::Running {
                return Err("stale_report".into());
            }
            match update.status {
                Some(ReportStatus::Failed) => {}
                Some(ReportStatus::Ready) => {
                    let text = update.markdown.as_deref().unwrap_or("");
                    if text.trim().is_empty() {
                        return Err("empty_report_markdown".into());
                    }
                }
                _ => return Err("invalid_report_status".into()),
            }
        }
        if let Some(status) = update.status {
            report.status = status;
        }
        if let Some(title) = update.title {
            report.title = title;
        }
        if let Some(markdown) = update.markdown {
            report.markdown = markdown;
        }
        if let Some(error) = update.error {
            report.error = error;
        }
        if let Some(sources) = update.sources {
            report.sources = sources;
        }
        report.updated_at = self.now;
        Ok(json!({ "report": report }))
    }
}

/// The host or the recorder settled who this is.
fn confirmed_person(person: &Participant) -> bool {
    !person.is_provisional || person.kind != ParticipantKind::OthersCluster
}

fn find_segment<'a>(
    segments: &'a mut [StoredSegment],
    id: &str,
) -> Option<(usize, &'a mut StoredSegment)> {
    segments
        .iter_mut()
        .enumerate()
        .find(|(_, segment)| segment.id == id)
}
