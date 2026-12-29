//! Patch-based Meeting State document, op validation, actor permissions, reversible spoken
//! corrections, host undo, audit log, deterministic repair, and `ow-db` write-through store.
//!
//! Mirrors OpenWhisper's `meeting/state/` (`schema.py`, `patches.py`, `store.py`, `corrections.py`,
//! `repair.py`, `stored.py`).

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use ow_core::term_corrections::{TranscriptCorrections, correction_pair, guidance_author};
use ow_db::meetings::{SegmentAssignment, SegmentEdit, TranscriptChange};

mod apply;
mod op;
mod python;
pub mod reader;
pub(crate) mod redecode;
mod review;
mod spotlight;
mod undo;
use ow_db::{
    Meeting, MeetingsRepository, NewMeeting, NewMeetingSegment, UpsertMeetingCard, UpsertSpeaker,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::error::{MeetingError, MeetingResult};
pub use apply::apply_single_op;
use apply::apply_tracked_op;
pub use op::{
    AuthorType, CardKey, Change, ItemStatus, MeetingOp, ParticipantKind, QuestionStatus,
    ReportStatus, ReportUpdate, ReviewItemUpdate,
};

/// Canonical dashboard card keys.
pub const CARD_KEYS: &[&str] = &[
    "key_points",
    "decisions",
    "action_items",
    "risks",
    "timeline",
    "live_notes",
    "user_notes",
];

/// Confidence threshold at or above which an agent answer resolves an inbox question.
pub const RESOLVE_CONFIDENCE: f64 = 0.8;
/// Confidence threshold at or above which an agent answer is stored as a greyed suggestion.
pub const SUGGEST_CONFIDENCE: f64 = 0.4;
/// Maximum items allowed per card.
pub const MAX_ITEMS_PER_CARD: usize = 500;
/// The agent leaves enough space for questions from people in the meeting.
pub const MAX_OPEN_QUESTIONS: usize = 7;
pub const MAX_OPEN_QUESTIONS_HUMAN: usize = 50;
/// Maximum title length (matches `ow_db` / OpenWhisper validation).
pub const MAX_TITLE_LEN: usize = 200;
/// Maximum meeting-wide term correction rules.
pub const MAX_TERM_RULES: usize = 200;
/// Maximum card item text length (Unicode scalar values).
pub const MAX_ITEM_TEXT_LEN: usize = 4_000;
/// Maximum topic text length (Unicode scalar values).
pub const MAX_TOPIC_LEN: usize = 500;
/// Maximum rolling summary text length (Unicode scalar values).
pub const MAX_ROLLING_SUMMARY_LEN: usize = 8_000;
/// Maximum meeting intent / brief length (Unicode scalar values).
pub const MAX_INTENT_LEN: usize = 2_000;
/// Maximum serialized JSON length for item `data` payload (ASCII-escaped, matching Python `json.dumps`).
pub const MAX_DATA_JSON_LEN: usize = 4_096;
/// Maximum number of evidence segment IDs attached to a single op.
pub const MAX_EVIDENCE_IDS: usize = 20;
/// Maximum custom reports allowed per meeting.
pub const MAX_CUSTOM_REPORTS: usize = 20;
/// Maximum participant display name length.
pub const MAX_PARTICIPANT_NAME_LEN: usize = 120;
/// Maximum live highlight pulses kept per meeting.
pub const MAX_HIGHLIGHT_PULSES: usize = 1_200;

/// Actor category issuing a state patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorType {
    Host,
    Guest,
    Agent,
    System,
}

impl ActorType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Guest => "guest",
            Self::Agent => "agent",
            Self::System => "system",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "host" => Some(Self::Host),
            "guest" => Some(Self::Guest),
            "agent" => Some(Self::Agent),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

/// One card item on the meeting dashboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardItem {
    pub id: String,
    pub card: String,
    pub text: String,
    #[serde(default = "default_item_status")]
    pub status: ItemStatus,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default = "default_revision")]
    pub revision: u64,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub author_type: AuthorType,
    #[serde(default)]
    pub author_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

fn default_item_status() -> ItemStatus {
    ItemStatus::Proposed
}

fn default_revision() -> u64 {
    1
}

impl CardItem {
    /// Returns `true` when this card item is protected against agent mutations
    /// (`meeting.state.schema.py` `CardItem.protected`).
    #[must_use]
    pub fn is_protected(&self) -> bool {
        self.pinned
            || self.confirmed
            || matches!(
                self.status,
                ItemStatus::Edited | ItemStatus::Confirmed | ItemStatus::Removed
            )
            || (self.author_type == AuthorType::System
                && self.author_id.as_deref() == Some("voice_command"))
    }
}

/// A meeting participant (`me`, `others_cluster`, `guest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub id: String,
    pub display_name: String,
    pub kind: ParticipantKind,
    #[serde(default)]
    pub is_provisional: bool,
    #[serde(default)]
    pub suggested_name: Option<String>,
}

/// A quiet-inbox question tracked during the meeting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxQuestion {
    pub id: String,
    pub text: String,
    pub status: QuestionStatus,
    #[serde(default)]
    pub answer_text: Option<String>,
    /// "audio" for a spoken answer, "user" for an explicit human reply.
    #[serde(default)]
    pub answer_source: Option<String>,
    #[serde(default)]
    pub thread: Vec<Value>,
    #[serde(default)]
    pub suggested_answer: Option<String>,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub evidence: Vec<String>,
    pub created_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
    #[serde(default)]
    pub resolved_by: Option<String>,
}

/// One step inside a meeting's post-meeting finalization checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct FinalizationStepState {
    pub key: String,
    pub label: String,
    pub detail: String,
    /// `"pending"`, `"running"`, `"done"`, `"skipped"`, `"failed"`.
    pub status: String,
}

/// Finalization status embedded inside `MeetingState`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct FinalizationDocument {
    /// `"idle"`, `"running"`, `"complete"`, `"incomplete"`, `"failed"`.
    pub status: String,
    pub headline: String,
    pub detail: String,
    #[serde(default)]
    pub can_skip: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_stats: Option<crate::finalization::MeetingSummaryStats>,
    #[serde(default)]
    pub steps: Vec<FinalizationStepState>,
    #[serde(default)]
    pub updated_at: String,
}

impl Default for FinalizationDocument {
    fn default() -> Self {
        Self {
            status: "idle".to_owned(),
            headline: String::new(),
            detail: String::new(),
            can_skip: false,
            summary_stats: None,
            steps: Vec::new(),
            updated_at: Utc::now().to_rfc3339(),
        }
    }
}

/// Custom tailored report persisted inside `MeetingState`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomReportRecord {
    pub id: String,
    pub request: String,
    pub title: String,
    pub status: ReportStatus,
    #[serde(default)]
    pub markdown: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Reversible meeting-wide spoken term correction rule (`replace <heard> with <replacement>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermCorrectionRule {
    pub id: String,
    pub heard: String,
    pub replacement: String,
    pub author: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    pub created_at: String,
}

/// Reversible one-occurrence transcript segment edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedCorrection {
    pub id: String,
    pub segment_id: String,
    pub original_text: String,
    pub revised_text: String,
    pub reverted: bool,
    pub author: String,
    pub created_at: String,
}

/// Live or final highlight pulse item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HighlightPulse {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub segment_id: String,
    pub start_s: f64,
    pub confidence: f64,
    pub created_at: String,
}

/// Citation check annotation for a card item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CitationCheckRecord {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_fingerprint: String,
    pub item_id: String,
    pub supported: bool,
    pub score: f64,
    pub checked_at: String,
    #[serde(default)]
    pub invalidated: bool,
}

/// Insight review question state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsightReviewItem {
    pub id: String,
    pub item_id: String,
    #[serde(default)]
    pub revision: Option<u64>,
    #[serde(default)]
    pub field: String,
    #[serde(default)]
    pub note_id: Option<String>,
    #[serde(default)]
    pub answer: Option<String>,
    pub prompt: String,
    /// `"open"`, `"accepted"`, `"skipped"`, `"resolved"`.
    pub status: String,
    pub score: f64,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub evidence: Vec<String>,
}

/// Insight review state attached to `MeetingState`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct InsightReviewState {
    /// `"idle"`, `"running"`, `"done"`, `"unavailable"`, `"failed"`.
    pub status: String,
    pub message: String,
    #[serde(default)]
    pub items: Vec<InsightReviewItem>,
}

/// Transcript segment stored in memory and mirrored to `ow-db`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredSegment {
    pub id: String,
    pub seq: i64,
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
    /// `"mic"` (`Me`) or `"loopback"` (`Others`).
    pub channel: String,
    #[serde(default)]
    pub speaker_participant_id: Option<String>,
    #[serde(default)]
    pub speaker_label: Option<String>,
    #[serde(default)]
    pub speaker_pinned: bool,
    #[serde(default)]
    pub speaker_source: String,
}

/// Complete patch-based Meeting State document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeetingState {
    pub meeting_id: String,
    #[serde(default)]
    pub seq: u64,
    #[serde(default = "default_title")]
    pub title: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub rolling_summary: String,
    #[serde(default)]
    pub rolling_summary_evidence: Vec<String>,
    #[serde(default)]
    pub meeting_brief: String,
    /// Saved free-form text for explicit local exports. Keep it out of
    /// agent prompts, dashboard state and the rolling state snapshot.
    #[serde(skip)]
    pub edited_notes: String,
    #[serde(default)]
    pub cloud_enabled: bool,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub participants: Vec<Participant>,
    #[serde(default = "default_cards")]
    pub cards: BTreeMap<String, Vec<CardItem>>,
    #[serde(default)]
    pub questions: Vec<InboxQuestion>,
    #[serde(default)]
    pub custom_reports: Vec<CustomReportRecord>,
    #[serde(default)]
    pub finalization: FinalizationDocument,
    #[serde(default)]
    pub review: InsightReviewState,
    #[serde(default)]
    pub highlights: Vec<HighlightPulse>,
    #[serde(default)]
    pub citation_checks: BTreeMap<String, CitationCheckRecord>,
    #[serde(default)]
    pub term_corrections: Vec<TermCorrectionRule>,
    #[serde(default)]
    pub scoped_corrections: Vec<ScopedCorrection>,
    #[serde(default)]
    pub live_highlights_status: String,
    #[serde(default)]
    pub voice_feedback: Option<Value>,
    #[serde(default)]
    pub runtime: Map<String, Value>,
}

/// Read a persisted local snapshot. Native records stay on the typed serde
/// path. Legacy imports retain Python's original JSON until an edit is saved.
pub fn parse_saved_state(raw: &str) -> serde_json::Result<MeetingState> {
    serde_json::from_str(raw).or_else(|original| python::parse(raw).ok_or(original))
}

fn default_title() -> String {
    "Untitled meeting".to_owned()
}

fn default_status() -> String {
    "active".to_owned()
}

fn default_cards() -> BTreeMap<String, Vec<CardItem>> {
    let mut cards = BTreeMap::new();
    for key in CARD_KEYS {
        cards.insert((*key).to_owned(), Vec::new());
    }
    cards
}

impl MeetingState {
    pub(crate) fn guidance(&self) -> impl Iterator<Item = &CardItem> {
        self.cards
            .get("user_notes")
            .into_iter()
            .flatten()
            .filter(|note| {
                note.status != ItemStatus::Removed
                    && guidance_author(
                        note.author_type.as_str(),
                        note.author_id.as_deref(),
                        &note.data,
                    )
                    && matches!(
                        note.data["kind"].as_str(),
                        Some("occurrence_correction" | "term_correction" | "agent_insight")
                    )
            })
    }

    fn correction_notes(&self) -> impl Iterator<Item = &CardItem> {
        self.guidance()
            .filter(|note| note.data["kind"] != "agent_insight")
    }

    fn vocabulary(&self) -> Vec<String> {
        let legacy = self
            .term_corrections
            .iter()
            .map(|r| (r.heard.as_str(), r.replacement.as_str()));
        let current = self
            .correction_notes()
            .filter(|note| note.data["kind"] == "term_correction")
            .filter_map(|note| correction_pair(&note.data));
        bounded_vocabulary(legacy.chain(current), 12, 160)
    }

    fn corrections(&self) -> TranscriptCorrections {
        let notes: Vec<_> = self.correction_notes().collect();
        if notes.is_empty() && self.term_corrections.is_empty() {
            return TranscriptCorrections::default();
        }
        TranscriptCorrections::from_state(&json!({
            "term_corrections": self.term_corrections,
            "cards": { "user_notes": notes }
        }))
    }

    pub(crate) fn project(&self, mut rows: Vec<StoredSegment>) -> Vec<StoredSegment> {
        let corrections = self.corrections();
        for row in &mut rows {
            corrections.project(&row.id, &mut row.text);
        }
        rows
    }

    /// Construct a fresh meeting state document with all canonical cards initialized.
    #[must_use]
    pub fn new(meeting_id: impl Into<String>, title: impl Into<String>) -> Self {
        let title_str = title.into();
        Self {
            meeting_id: meeting_id.into(),
            seq: 0,
            title: if title_str.trim().is_empty() {
                default_title()
            } else {
                title_str.trim().to_owned()
            },
            status: "active".to_owned(),
            topic: String::new(),
            rolling_summary: String::new(),
            rolling_summary_evidence: Vec::new(),
            meeting_brief: String::new(),
            edited_notes: String::new(),
            cloud_enabled: false,
            started_at: Utc::now().to_rfc3339(),
            ended_at: None,
            participants: Vec::new(),
            cards: default_cards(),
            questions: Vec::new(),
            custom_reports: Vec::new(),
            finalization: FinalizationDocument::default(),
            review: InsightReviewState {
                status: "idle".to_owned(),
                message: String::new(),
                items: Vec::new(),
            },
            highlights: Vec::new(),
            citation_checks: BTreeMap::new(),
            term_corrections: Vec::new(),
            scoped_corrections: Vec::new(),
            live_highlights_status: "unavailable".to_owned(),
            voice_feedback: None,
            runtime: Map::new(),
        }
    }

    /// Ensure all canonical card keys exist in `self.cards`.
    pub fn ensure_canonical_cards(&mut self) {
        for key in CARD_KEYS {
            self.cards.entry((*key).to_owned()).or_default();
        }
    }

    /// Find an item by ID across all cards.
    #[must_use]
    pub fn find_item(&self, item_id: &str) -> Option<&CardItem> {
        self.cards
            .values()
            .flat_map(|v| v.iter())
            .find(|item| item.id == item_id)
    }

    /// Returns true if the meeting has any decisions.
    #[must_use]
    pub fn has_decisions(&self) -> bool {
        self.cards
            .get("decisions")
            .is_some_and(|items| !items.is_empty())
    }

    /// Returns true if the meeting has any action items.
    #[must_use]
    pub fn has_actions(&self) -> bool {
        self.cards
            .get("action_items")
            .is_some_and(|items| !items.is_empty())
    }

    /// A clarification continues to apply when its question is reopened, until replaced.
    /// Superseded questions are excluded when a Python snapshot is imported.
    pub fn clarifications(&self) -> impl Iterator<Item = &str> {
        self.review
            .items
            .iter()
            .filter(|q| q.status != "skipped")
            .filter_map(|q| q.note.as_deref())
            .map(str::trim)
            .filter(|note| !note.is_empty())
    }

    /// Returns true if the meeting needs user attention (incomplete/failed finalization or open review items).
    #[must_use]
    pub fn needs_attention(&self) -> bool {
        matches!(self.finalization.status.as_str(), "incomplete" | "failed")
            || self.review.items.iter().any(|i| i.status == "open")
    }
}

/// Outcome of applying a single state op.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpResult {
    pub ok: bool,
    pub op: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub effect: Option<Value>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub current_revision: Option<u64>,
}

impl OpResult {
    #[must_use]
    pub fn ok(op: impl Into<String>, effect: Option<Value>) -> Self {
        let target_id = effect.as_ref().and_then(|effect| {
            [
                "item",
                "removed",
                "question",
                "participant",
                "segment",
                "report",
                "rule",
            ]
            .iter()
            .find_map(|&key| effect[key]["id"].as_str())
            .or_else(|| effect["removed_id"].as_str())
            .map(str::to_owned)
        });
        Self {
            ok: true,
            op: op.into(),
            reason: None,
            effect,
            target_id,
            seq: None,
            current_revision: None,
        }
    }

    #[must_use]
    pub fn rejected(op: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            op: op.into(),
            reason: Some(reason.into()),
            effect: None,
            target_id: None,
            seq: None,
            current_revision: None,
        }
    }
}

/// Broadcast patch notification emitted whenever a store sequence advances.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatePatchEvent {
    pub seq: u64,
    pub actor_type: ActorType,
    pub actor_id: Option<String>,
    pub ops: Vec<Value>,
    pub results: Vec<OpResult>,
    pub state: MeetingState,
    pub timestamp: String,
}

/// One persisted audit trail record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub seq: u64,
    pub actor_type: ActorType,
    pub actor_id: Option<String>,
    pub ops: Vec<Value>,
    pub applied_count: usize,
    pub timestamp: String,
}

fn new_prefixed_id(prefix: &str) -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &hex[..12])
}

/// Normalize card item text for duplicate detection (`meeting.state.patches.py`):
/// Unicode-lowercase, replace non-alphanumeric runs with single spaces, and trim.
#[must_use]
pub fn normalize_item_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.to_lowercase().chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Returns `true` when two card item texts are exact normalized duplicates or exceed
/// the Jaccard or smaller-set containment similarity threshold (`meeting.state.patches.py`).
#[must_use]
pub fn item_text_too_similar(
    left: &str,
    right: &str,
    jaccard_threshold: f64,
    containment_threshold: f64,
) -> bool {
    let norm_a = normalize_item_text(left);
    let norm_b = normalize_item_text(right);
    if norm_a.is_empty() || norm_b.is_empty() {
        return false;
    }
    if norm_a == norm_b {
        return true;
    }
    let set_a: HashSet<&str> = norm_a.split_whitespace().collect();
    let set_b: HashSet<&str> = norm_b.split_whitespace().collect();
    if set_a.is_empty() || set_b.is_empty() {
        return false;
    }
    let inter = set_a.intersection(&set_b).count() as f64;
    let union = set_a.union(&set_b).count() as f64;
    let min_len = set_a.len().min(set_b.len()) as f64;
    (inter / union) >= jaccard_threshold
        || (min_len >= 4.0 && (inter / min_len) >= containment_threshold)
}

/// Compute the serialized JSON length of `value` using Python `json.dumps` ASCII-escaping
/// rules (`\uXXXX` for non-ASCII BMP, `\uXXXX\uXXXX` surrogate pair for astral chars,
/// `", "` and `": "` separators) so `check_data_size` matches `meeting.state.patches.py`.
pub(crate) fn python_json_ascii_len(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(n) => n.to_string().len(),
        Value::String(s) => {
            let mut len = 2; // surrounding quotes
            for ch in s.chars() {
                match ch {
                    '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => len += 2,
                    c if (c as u32) < 0x20 => len += 6,
                    c if c.is_ascii() => len += 1,
                    c if (c as u32) <= 0xFFFF => len += 6,
                    _ => len += 12, // UTF-16 surrogate pair
                }
            }
            len
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                2
            } else {
                2 + arr.iter().map(python_json_ascii_len).sum::<usize>() + 2 * (arr.len() - 1)
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                2
            } else {
                2 + map
                    .iter()
                    .map(|(k, v)| {
                        python_json_ascii_len(&Value::String(k.clone()))
                            + 2
                            + python_json_ascii_len(v)
                    })
                    .sum::<usize>()
                    + 2 * (map.len() - 1)
            }
        }
    }
}

/// Returns `true` when `data` fits within [`MAX_DATA_JSON_LEN`] (4096 chars in ASCII-escaped JSON).
#[must_use]
pub fn check_data_size(data: &Value) -> bool {
    python_json_ascii_len(data) <= MAX_DATA_JSON_LEN
}

/// Validate a JSON text field is a non-empty string within `max_len` Unicode scalar values.
pub fn check_text(value: &Value, max_len: usize) -> Result<String, &'static str> {
    let Some(raw) = value.as_str() else {
        return Err("invalid_text");
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty_text");
    }
    if trimmed.chars().count() > max_len {
        return Err("text_too_long");
    }
    Ok(trimmed.to_owned())
}

/// Filter a batch of ops down to those targeting `live_notes` (used by notes-only passes,
/// matching `meeting.state.patches.py` `filter_notes_ops`).
#[must_use]
pub fn filter_notes_ops(ops: &[Value], known_note_ids: Option<&HashSet<String>>) -> Vec<Value> {
    let mut kept = Vec::new();
    for op in ops {
        let Some(obj) = op.as_object() else {
            continue;
        };
        let Some(name) = obj.get("op").and_then(Value::as_str) else {
            continue;
        };
        match name {
            "add_item" => {
                if obj.get("card").and_then(Value::as_str) == Some("live_notes") {
                    kept.push(op.clone());
                }
            }
            "update_item" | "remove_item" => {
                if let Some(id) = obj.get("id").and_then(Value::as_str)
                    && !id.is_empty()
                    && known_note_ids.is_none_or(|ids| ids.contains(id))
                {
                    kept.push(op.clone());
                }
            }
            _ => {}
        }
    }
    kept
}

/// Return sorted IDs of active (non-removed) `live_notes` items (`meeting.state.patches.py`).
#[must_use]
pub fn live_note_ids(state: &MeetingState) -> Vec<String> {
    let mut ids: Vec<String> = state
        .cards
        .get("live_notes")
        .into_iter()
        .flatten()
        .filter(|item| item.status != ItemStatus::Removed && !item.id.is_empty())
        .map(|item| item.id.clone())
        .collect();
    ids.sort();
    ids
}

fn normalize_text_for_dedupe(text: &str) -> String {
    normalize_item_text(text)
}

/// Apply a deterministic repair pass over `state`:
/// - Ensures all canonical card buckets exist.
/// - Drops duplicate card items (preserving earliest).
/// - Drops dangling evidence IDs if `known_segment_ids` is non-empty.
/// - Normalizes invalid/empty titles and statuses.
pub fn repair_meeting_state(
    state: &mut MeetingState,
    known_segment_ids: &HashSet<String>,
) -> usize {
    let mut repairs = 0usize;
    state.ensure_canonical_cards();

    if state.title.trim().is_empty() {
        state.title = default_title();
        repairs += 1;
    }

    for items in state.cards.values_mut() {
        let mut seen = HashSet::new();
        let before = items.len();
        items.retain(|item| {
            let norm = normalize_text_for_dedupe(&item.text);
            !norm.is_empty() && seen.insert(norm)
        });
        repairs += before.saturating_sub(items.len());

        if !known_segment_ids.is_empty() {
            for item in items.iter_mut() {
                let ev_before = item.evidence.len();
                item.evidence.retain(|id| known_segment_ids.contains(id));
                repairs += ev_before.saturating_sub(item.evidence.len());
            }
        }
    }

    let valid_item_ids: HashSet<String> = state
        .cards
        .values()
        .flat_map(|v| v.iter().map(|i| i.id.clone()))
        .collect();
    let cc_before = state.citation_checks.len();
    state
        .citation_checks
        .retain(|item_id, _| valid_item_ids.contains(item_id));
    repairs += cc_before.saturating_sub(state.citation_checks.len());

    repairs
}

pub use ow_core::term_corrections::{
    OccurrenceRule, correct_text_simultaneous, segment_fingerprint, valid_segment_fingerprint,
};

/// Apply active meeting-wide term correction rules to text (single-pass, longest-first,
/// smart word boundaries, case-insensitive).
#[must_use]
pub fn apply_term_corrections(text: &str, rules: &[TermCorrectionRule]) -> String {
    if text.is_empty() || rules.is_empty() {
        return text.to_owned();
    }
    let pairs: Vec<(String, String)> = rules
        .iter()
        .map(|r| (r.heard.clone(), r.replacement.clone()))
        .collect();
    correct_text_simultaneous(text, &pairs)
}

/// Apply meeting-wide term rules followed by fingerprint-verified scoped occurrence corrections
/// (`meeting.corrections.py` `correct_segment_text`).
#[must_use]
pub fn correct_segment_text(
    text: &str,
    rules: &[TermCorrectionRule],
    scoped_rules: &[OccurrenceRule],
) -> String {
    ow_core::term_corrections::apply_occurrences(apply_term_corrections(text, rules), scoped_rules)
}

/// Extract unique corrected vocabulary terms bounded by `max_terms` and `max_chars`
/// (`meeting.corrections.py` `vocabulary_terms`).
#[must_use]
pub fn vocabulary_terms(
    rules: &[TermCorrectionRule],
    max_terms: usize,
    max_chars: usize,
) -> Vec<String> {
    bounded_vocabulary(
        rules
            .iter()
            .map(|rule| (rule.heard.as_str(), rule.replacement.as_str())),
        max_terms,
        max_chars,
    )
}

fn bounded_vocabulary<'a>(
    rules: impl Iterator<Item = (&'a str, &'a str)>,
    max_terms: usize,
    max_chars: usize,
) -> Vec<String> {
    // Python dict ordering keeps the first position when changing a spelling.
    let mut positions = std::collections::HashMap::new();
    let mut active = Vec::new();
    for (heard, replacement) in rules {
        let spelling = replacement.trim();
        if heard.trim().is_empty() || spelling.is_empty() {
            continue;
        }
        let position = *positions
            .entry(heard.trim().to_lowercase())
            .or_insert(active.len());
        if position == active.len() {
            active.push(spelling);
        } else {
            active[position] = spelling;
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut used_chars = 0usize;
    for repl in active {
        if out.len() >= max_terms {
            break;
        }
        let key = repl.to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let sep = if out.is_empty() { 0 } else { 2 }; // ", "
        let term_len = repl.chars().count();
        if used_chars + sep + term_len > max_chars {
            break;
        }
        used_chars += sep + term_len;
        out.push(repl.to_owned());
    }
    out
}

/// Render ASR vocabulary hint from corrected terms (`meeting.corrections.py` `vocabulary_hint`).
#[must_use]
pub fn vocabulary_hint(rules: &[TermCorrectionRule]) -> String {
    let terms = vocabulary_terms(rules, 12, 160);
    if terms.is_empty() {
        String::new()
    } else {
        format!("{}.", terms.join(", "))
    }
}

struct StoreInner {
    state: MeetingState,
    segments: Vec<StoredSegment>,
    undo_stack: undo::UndoStack,
    audit: Vec<AuditEvent>,
    card_item_json_cache: std::collections::HashMap<String, (u64, String)>,
    cards_json_cache: Option<(u64, String)>,
}

#[derive(Serialize)]
struct MeetingStateWithoutCards<'a> {
    meeting_id: &'a str,
    seq: u64,
    title: &'a str,
    status: &'a str,
    topic: &'a str,
    rolling_summary: &'a str,
    rolling_summary_evidence: &'a [String],
    meeting_brief: &'a str,
    cloud_enabled: bool,
    started_at: &'a str,
    ended_at: &'a Option<String>,
    participants: &'a [Participant],
    questions: &'a [InboxQuestion],
    custom_reports: &'a [CustomReportRecord],
    finalization: &'a FinalizationDocument,
    review: &'a InsightReviewState,
    highlights: &'a [HighlightPulse],
    citation_checks: &'a BTreeMap<String, CitationCheckRecord>,
    term_corrections: &'a [TermCorrectionRule],
    scoped_corrections: &'a [ScopedCorrection],
    live_highlights_status: &'a str,
    voice_feedback: &'a Option<Value>,
    runtime: &'a Map<String, Value>,
}

fn cards_fingerprint(cards: &BTreeMap<String, Vec<CardItem>>) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for (k, items) in cards {
        for &b in k.as_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3);
        }
        h = (h ^ (items.len() as u64)).wrapping_mul(0x0100_0000_01B3);
        for item in items {
            for &b in item.id.as_bytes() {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3);
            }
            h = (h ^ item.revision).wrapping_mul(0x0100_0000_01B3);
        }
    }
    h
}

impl StoreInner {
    /// Serialize `self.state` to JSON, reusing pre-serialized JSON for unchanged card items
    /// so runtime ticks and single-card edits stay O(changed) instead of re-encoding 740+ KB.
    fn serialize_state_cached(&mut self) -> Option<String> {
        let fp = cards_fingerprint(&self.state.cards);
        let needs_rebuild = !self
            .cards_json_cache
            .as_ref()
            .is_some_and(|(cached_fp, _)| *cached_fp == fp);

        if needs_rebuild {
            let mut estimated = 16usize;
            for items in self.state.cards.values() {
                for item in items {
                    let cached_ok = self
                        .card_item_json_cache
                        .get(&item.id)
                        .is_some_and(|(rev, _)| *rev == item.revision);
                    if !cached_ok {
                        let encoded = serde_json::to_string(item).ok()?;
                        self.card_item_json_cache
                            .insert(item.id.clone(), (item.revision, encoded));
                    }
                    if let Some((_, enc)) = self.card_item_json_cache.get(&item.id) {
                        estimated += enc.len() + 2;
                    }
                }
                estimated += 32;
            }
            let mut cards_json = String::with_capacity(estimated);
            cards_json.push('{');
            let mut first_card = true;
            for (k, items) in &self.state.cards {
                if !first_card {
                    cards_json.push(',');
                }
                first_card = false;
                let escaped_key = serde_json::to_string(k).ok()?;
                cards_json.push_str(&escaped_key);
                cards_json.push_str(":[");
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        cards_json.push(',');
                    }
                    if let Some((_, enc)) = self.card_item_json_cache.get(&item.id) {
                        cards_json.push_str(enc);
                    }
                }
                cards_json.push(']');
            }
            cards_json.push('}');
            self.cards_json_cache = Some((fp, cards_json));
        }

        let cards_json = &self.cards_json_cache.as_ref()?.1;
        let header = MeetingStateWithoutCards {
            meeting_id: &self.state.meeting_id,
            seq: self.state.seq,
            title: &self.state.title,
            status: &self.state.status,
            topic: &self.state.topic,
            rolling_summary: &self.state.rolling_summary,
            rolling_summary_evidence: &self.state.rolling_summary_evidence,
            meeting_brief: &self.state.meeting_brief,
            cloud_enabled: self.state.cloud_enabled,
            started_at: &self.state.started_at,
            ended_at: &self.state.ended_at,
            participants: &self.state.participants,
            questions: &self.state.questions,
            custom_reports: &self.state.custom_reports,
            finalization: &self.state.finalization,
            review: &self.state.review,
            highlights: &self.state.highlights,
            citation_checks: &self.state.citation_checks,
            term_corrections: &self.state.term_corrections,
            scoped_corrections: &self.state.scoped_corrections,
            live_highlights_status: &self.state.live_highlights_status,
            voice_feedback: &self.state.voice_feedback,
            runtime: &self.state.runtime,
        };
        let header_json = serde_json::to_string(&header).ok()?;
        let prefix = header_json.strip_suffix('}')?;
        let mut out = String::with_capacity(prefix.len() + 10 + cards_json.len() + 1);
        out.push_str(prefix);
        out.push_str(",\"cards\":");
        out.push_str(cards_json);
        out.push('}');
        Some(out)
    }
}

/// Thread-safe single-writer Meeting State Store with host undo, patch broadcasting,
/// and optional write-through persistence to `ow_db::MeetingsRepository`.
pub struct MeetingStateStore {
    committed: Option<SegmentListener>,
    events: Option<MeetingEventListener>,
    guidance_pending: AtomicBool,
    inner: Mutex<StoreInner>,
    repo: Option<Arc<MeetingsRepository>>,
    patch_tx: broadcast::Sender<StatePatchEvent>,
    transcript_tx: broadcast::Sender<Arc<TranscriptBatch>>,
}

/// The dashboard receives only new speech during capture. On replacement
/// it also receives the old row IDs to discard from its local transcript.
#[derive(Serialize)]
pub(crate) struct TranscriptBatch {
    #[serde(rename = "type")]
    kind: &'static str,
    items: Vec<StoredSegment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    removed_ids: Option<Vec<String>>,
}

/// Meeting ID, current state and the newly committed batch, in commit order.
pub type SegmentListener = Arc<dyn Fn(&str, &str, &[StoredSegment]) + Send + Sync>;
pub type MeetingEventListener = Arc<dyn Fn(ow_core::AppEvent) + Send + Sync>;

// One notification per committed batch. The last explicit correction or brief
// takes priority over an ordinary card edit in the same batch.
fn human_guidance(meeting_id: &str, results: &[OpResult]) -> Option<ow_core::AppEvent> {
    let mut selected = None;
    for result in results.iter().filter(|r| r.ok) {
        let Some(effect) = &result.effect else {
            continue;
        };
        let (kind, entity, item_id, text) = if let Some(text) = effect["meeting_brief"].as_str() {
            ("intent", "intent", None, text)
        } else if let Some(item) = effect.get("item").or_else(|| effect.get("removed")) {
            let Some(card) = item["card"].as_str() else {
                continue;
            };
            if card != "user_notes" && selected.is_some() {
                continue;
            }
            (
                result.op.as_str(),
                card,
                item["id"].as_str(),
                item["text"].as_str().unwrap_or_default(),
            )
        } else {
            continue;
        };
        selected = Some(ow_core::AppEvent::MeetingHumanGuidance {
            meeting_id: meeting_id.to_owned(),
            kind: kind.to_owned(),
            entity: entity.to_owned(),
            item_id: item_id.map(str::to_owned),
            text: text.to_owned(),
        });
    }
    selected
}

fn undo_guidance(current: &MeetingState, restored: &MeetingState) -> Option<ow_core::AppEvent> {
    let effect = if current.meeting_brief != restored.meeting_brief {
        json!({"meeting_brief":restored.meeting_brief})
    } else {
        // Undo can either restore a note or take back an addition.
        let before = current
            .cards
            .get("user_notes")
            .map_or(&[][..], Vec::as_slice);
        let after = restored
            .cards
            .get("user_notes")
            .map_or(&[][..], Vec::as_slice);
        if before == after {
            return None;
        }
        let note = after
            .iter()
            .find(|item| !before.contains(item))
            .or_else(|| before.iter().find(|item| !after.contains(item)))?;
        json!({"item":note})
    };
    human_guidance(&restored.meeting_id, &[OpResult::ok("undo", Some(effect))])
}

/// The engine's own key for each saved speaker.
pub fn speaker_keys(
    repo: &MeetingsRepository,
    meeting_id: &str,
) -> MeetingResult<std::collections::HashMap<String, String>> {
    Ok(repo
        .list_speakers(meeting_id)?
        .into_iter()
        .map(|s| (s.id, s.speaker_key))
        .collect())
}

fn segment_edit(before: &StoredSegment, after: &StoredSegment) -> Option<SegmentEdit> {
    let text = (before.text != after.text).then(|| after.text.clone());
    let speaker = (before.speaker_participant_id != after.speaker_participant_id
        || before.speaker_label != after.speaker_label
        || before.speaker_pinned != after.speaker_pinned)
        .then(|| SegmentAssignment {
            key: after.speaker_participant_id.clone(),
            label: after.speaker_label.clone(),
            pinned: after.speaker_pinned,
            was_pinned: before.speaker_pinned,
        });
    (text.is_some() || speaker.is_some()).then(|| SegmentEdit {
        id: after.id.clone(),
        text,
        speaker,
    })
}

pub(crate) fn segment_inputs(
    meeting_id: &str,
    segments: &[StoredSegment],
) -> Vec<NewMeetingSegment> {
    segments
        .iter()
        .map(|s| NewMeetingSegment {
            id: Some(s.id.clone()),
            meeting_id: meeting_id.to_owned(),
            seq: s.seq,
            channel: Some(s.channel.clone()),
            start_ms: (s.start_s * 1000.0).round() as i64,
            end_ms: (s.end_s * 1000.0).round() as i64,
            text: s.text.clone(),
            speaker_id: s.speaker_participant_id.clone(),
            speaker_label: s.speaker_label.clone(),
            speaker_pinned: s.speaker_pinned,
            confidence: None,
        })
        .collect()
}

impl StoredSegment {
    pub(crate) fn from_saved(s: ow_db::MeetingSegment, participant: Option<String>) -> Self {
        Self {
            id: s.id,
            seq: s.seq,
            start_s: s.start_ms as f64 / 1000.0,
            end_s: s.end_ms as f64 / 1000.0,
            text: s.text,
            channel: s.channel,
            speaker_participant_id: participant,
            speaker_label: s.speaker_label,
            speaker_pinned: s.speaker_pinned,
            speaker_source: if s.speaker_pinned { "human" } else { "channel" }.to_owned(),
        }
    }
}

impl MeetingStateStore {
    /// Create a new in-memory store (optionally backed by `ow-db`).
    #[must_use]
    pub fn new(initial: MeetingState, repo: Option<Arc<MeetingsRepository>>) -> Self {
        let (patch_tx, _) = broadcast::channel(256);
        let mut state = initial;
        state.ensure_canonical_cards();
        Self {
            inner: Mutex::new(StoreInner {
                state,
                segments: Vec::new(),
                undo_stack: undo::UndoStack::default(),
                audit: Vec::new(),
                card_item_json_cache: std::collections::HashMap::new(),
                cards_json_cache: None,
            }),
            repo,
            patch_tx,
            transcript_tx: broadcast::channel(64).0,
            committed: None,
            events: None,
            guidance_pending: AtomicBool::new(false),
        }
    }

    pub(crate) fn with_event_listener(mut self, listener: Option<MeetingEventListener>) -> Self {
        self.events = listener;
        self
    }

    pub(crate) fn has_guidance(&self) -> bool {
        self.guidance_pending.load(Ordering::Acquire)
    }

    pub(crate) fn request_guidance(&self) {
        self.guidance_pending.store(true, Ordering::Release);
    }

    pub(crate) fn take_guidance(&self) -> bool {
        self.guidance_pending.swap(false, Ordering::AcqRel)
    }

    fn notify_guidance(&self, event: ow_core::AppEvent) {
        if let ow_core::AppEvent::MeetingHumanGuidance { entity, .. } = &event
            && matches!(entity.as_str(), "intent" | "user_notes")
        {
            self.guidance_pending.store(true, Ordering::Release);
        }
        if let Some(listener) = &self.events {
            listener(event);
        }
    }

    pub(crate) fn with_segment_listener(mut self, listener: Option<SegmentListener>) -> Self {
        self.committed = listener;
        self
    }

    /// Open a store hydrated from an existing `ow-db` meeting record and its segments.
    pub fn open_from_db(repo: Arc<MeetingsRepository>, meeting_id: &str) -> MeetingResult<Self> {
        let (state, keys) = Self::saved_state(&repo, meeting_id)?;
        let segments = repo
            .list_segments(meeting_id)?
            .into_iter()
            .map(|s| {
                let participant = s.speaker_id.as_ref().and_then(|id| keys.get(id).cloned());
                StoredSegment::from_saved(s, participant)
            })
            .collect();

        let (patch_tx, _) = broadcast::channel(256);
        Ok(Self {
            inner: Mutex::new(StoreInner {
                state,
                segments,
                undo_stack: undo::UndoStack::default(),
                audit: Vec::new(),
                card_item_json_cache: std::collections::HashMap::new(),
                cards_json_cache: None,
            }),
            repo: Some(repo),
            patch_tx,
            transcript_tx: broadcast::channel(64).0,
            committed: None,
            events: None,
            guidance_pending: AtomicBool::new(false),
        })
    }

    fn sync_row_fields(state: &mut MeetingState, row: &Meeting) {
        state.meeting_id.clone_from(&row.id);
        state.title.clone_from(&row.title);
        state.status.clone_from(&row.status);
        state.started_at = row.started_at.to_rfc3339();
        state.ended_at = row.ended_at.map(|dt| dt.to_rfc3339());
        state.ensure_canonical_cards();
    }

    /// Read the saved notes and current speaker names without fetching any transcript.
    pub(crate) fn saved_state(
        repo: &MeetingsRepository,
        meeting_id: &str,
    ) -> MeetingResult<(MeetingState, std::collections::HashMap<String, String>)> {
        let row = repo
            .get(meeting_id)?
            .ok_or_else(|| MeetingError::NotFound(meeting_id.to_owned()))?;
        let mut state = row
            .state_json
            .as_deref()
            .and_then(|raw| parse_saved_state(raw).ok())
            .unwrap_or_else(|| MeetingState::new(&row.id, &row.title));
        Self::sync_row_fields(&mut state, &row);

        // Desktop edits write the speaker table directly. Load current
        // names before the next retry can reuse an older snapshot.
        let mut keys = std::collections::HashMap::new();
        for speaker in repo.list_speakers(meeting_id)? {
            keys.insert(speaker.id, speaker.speaker_key.clone());
            if let Some(p) = state
                .participants
                .iter_mut()
                .find(|p| p.id == speaker.speaker_key)
            {
                p.display_name = speaker.display_name;
                p.is_provisional = speaker.is_provisional;
            } else {
                state.participants.push(Participant {
                    id: speaker.speaker_key,
                    display_name: speaker.display_name,
                    kind: speaker.role.as_str().into(),
                    is_provisional: speaker.is_provisional,
                    suggested_name: None,
                });
            }
        }
        Ok((state, keys))
    }

    /// Persist a brand-new meeting row to `ow-db` when a repository is attached.
    pub fn ensure_persisted(
        &self,
        spool_dir: Option<&str>,
        asr_model: Option<&str>,
    ) -> MeetingResult<()> {
        let Some(repo) = &self.repo else {
            return Ok(());
        };
        let state = self.snapshot();
        if repo.get(&state.meeting_id)?.is_some() {
            return Ok(());
        }
        let state_json = serde_json::to_string(&state)?;
        let started_at = DateTime::parse_from_rfc3339(&state.started_at)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        repo.create(NewMeeting {
            id: Some(state.meeting_id.clone()),
            title: state.title.clone(),
            status: Some(state.status.clone()),
            started_at: Some(started_at),
            notes: state.rolling_summary.clone(),
            summary: state.rolling_summary.clone(),
            asr_model: asr_model.map(str::to_owned),
            agent_provider: None,
            agent_model: None,
            spool_dir: spool_dir.map(str::to_owned),
            state_json: Some(state_json),
            tags: Vec::new(),
            metadata_json: None,
        })?;
        Ok(())
    }

    /// Subscribe to live state patches for WebSocket/UI fan-out.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<StatePatchEvent> {
        self.patch_tx.subscribe()
    }

    /// Subscribe while holding the writer lock, so lines that arrive while
    /// the socket sends hello appear exactly once.
    pub(crate) fn dashboard_snapshot(
        &self,
        limit: usize,
    ) -> (
        MeetingState,
        Vec<StoredSegment>,
        broadcast::Receiver<Arc<TranscriptBatch>>,
    ) {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let start = guard.segments.len().saturating_sub(limit);
        (
            guard.state.clone(),
            guard.state.project(guard.segments[start..].to_vec()),
            self.transcript_tx.subscribe(),
        )
    }

    /// Snapshot the current [`MeetingState`].
    #[must_use]
    pub fn snapshot(&self) -> MeetingState {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .clone()
    }

    pub(crate) fn vocabulary(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .vocabulary()
    }

    pub(crate) fn preview_text(&self, raw: &str) -> String {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .corrections()
            .base(raw)
    }

    /// Count the actual final transcript and visible dashboard items. The
    /// persisted recording clock excludes pauses and post-meeting processing.
    #[must_use]
    pub fn summary_stats(&self) -> crate::finalization::MeetingSummaryStats {
        let (id, mut stats) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                inner.state.meeting_id.clone(),
                crate::finalization::summary_stats(&inner.state, &inner.segments),
            )
        };
        if let Some(repo) = &self.repo
            && let Ok(Some(row)) = repo.get(&id)
            && let Some(end) = row.ended_at
        {
            stats.duration_s = ((end - row.started_at).num_milliseconds() - row.paused_total_ms)
                .max(0) as f64
                / 1000.0;
        }
        stats
    }

    pub(crate) fn participant_names(&self) -> std::collections::HashMap<String, String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .participants
            .iter()
            .map(|p| (p.id.clone(), p.display_name.clone()))
            .collect()
    }

    pub(crate) fn citation_candidate(&self, id: &str) -> Option<(CardItem, Value)> {
        use crate::intel::citations::{evidence, needs_check};
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let item = guard.state.find_item(id)?;
        needs_check(&guard.state, item)
            .then(|| (item.clone(), evidence(&guard.state, &guard.segments, item)))
    }

    /// Snapshot all stored transcript segments in chronological order.
    #[must_use]
    pub fn segments(&self) -> Vec<StoredSegment> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.state.project(guard.segments.clone())
    }

    /// JSON export is the only consumer of both pre-correction and displayed text.
    pub(crate) fn raw_segments(&self) -> Vec<StoredSegment> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .segments
            .clone()
    }

    /// Copy just one chronological page. Interleaved microphone and
    /// loopback chunks need not have been committed in time order.
    pub(crate) fn transcript_page(
        &self,
        after: Option<(f64, String)>,
        count: usize,
    ) -> Vec<StoredSegment> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut rows: Vec<_> = guard
            .segments
            .iter()
            .filter(|row| {
                after.as_ref().is_none_or(|(time, id)| {
                    row.start_s > *time || (row.start_s == *time && &row.id > id)
                })
            })
            .collect();
        let compare = |a: &&StoredSegment, b: &&StoredSegment| {
            a.start_s
                .total_cmp(&b.start_s)
                .then_with(|| a.id.cmp(&b.id))
        };
        if rows.len() > count {
            rows.select_nth_unstable_by(count, compare);
            rows.truncate(count);
        }
        rows.sort_unstable_by(compare);
        guard.state.project(rows.into_iter().cloned().collect())
    }

    /// Fetch the last `n` transcript segments.
    #[must_use]
    pub fn last_segments(&self, n: usize) -> Vec<StoredSegment> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let len = guard.segments.len();
        guard
            .state
            .project(guard.segments[len.saturating_sub(n)..].to_vec())
    }

    /// Lookup one transcript segment by ID.
    #[must_use]
    pub fn get_segment(&self, segment_id: &str) -> Option<StoredSegment> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut row = guard.segments.iter().find(|s| s.id == segment_id)?.clone();
        guard.state.corrections().project(&row.id, &mut row.text);
        Some(row)
    }

    /// Append a batch of committed transcript segments and mirror to `ow-db`.
    pub fn append_segments(
        &self,
        new_segments: Vec<StoredSegment>,
    ) -> MeetingResult<Vec<StoredSegment>> {
        if new_segments.is_empty() {
            return Ok(Vec::new());
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next_seq = guard.segments.iter().map(|s| s.seq).max().unwrap_or(0);
        let mut added = Vec::with_capacity(new_segments.len());
        for mut seg in new_segments {
            next_seq += 1;
            if seg.id.trim().is_empty() {
                seg.id = new_prefixed_id("sg");
            }
            seg.seq = next_seq;
            added.push(seg);
        }

        // Publish the same batch in memory only after SQLite commits it.
        if let Some(repo) = &self.repo {
            repo.add_segments_batch(segment_inputs(&guard.state.meeting_id, &added))?;
        }
        guard.segments.extend_from_slice(&added);
        let added = guard.state.project(added);
        if !added.is_empty() && self.transcript_tx.receiver_count() > 0 {
            let _ = self.transcript_tx.send(Arc::new(TranscriptBatch {
                kind: "segments",
                items: added.clone(),
                removed_ids: None,
            }));
        }
        if let Some(listener) = &self.committed {
            let id = guard.state.meeting_id.clone();
            let status = guard.state.status.clone();
            drop(guard);
            listener(&id, &status, &added);
        }
        Ok(added)
    }

    /// A human correction can affect old rows on every open dashboard.
    /// Send only changed rows, with their original IDs and positions.
    fn publish_corrections(
        &self,
        before: &MeetingState,
        after: &MeetingState,
        rows: &[StoredSegment],
    ) {
        if self.transcript_tx.receiver_count() == 0
            || (before.term_corrections == after.term_corrections
                && before.correction_notes().eq(after.correction_notes()))
        {
            return;
        }
        let old = before.corrections();
        let new = after.corrections();
        let mut items = Vec::new();
        for row in rows {
            let mut prior = row.text.clone();
            old.project(&row.id, &mut prior);
            let mut text = row.text.clone();
            new.project(&row.id, &mut text);
            if prior != text {
                items.push(StoredSegment {
                    text,
                    ..row.clone()
                });
            }
        }
        if !items.is_empty() {
            let _ = self.transcript_tx.send(Arc::new(TranscriptBatch {
                kind: "segments",
                items,
                removed_ids: None,
            }));
        }
    }

    // Report generation may wait minutes for consent or a writer. Another store
    // can edit the archived meeting in the meantime. Run the normal validation
    // on the current saved document and commit only the report list.
    fn apply_saved_report(
        repo: &MeetingsRepository,
        guard: &mut StoreInner,
        actor: ActorType,
        actor_id: Option<&str>,
        op: &Value,
    ) -> ow_db::DbResult<(MeetingState, OpResult)> {
        let (before, after, result) = repo.edit_custom_reports(&guard.state.meeting_id, |row| {
            let mut state = match row.state_json.as_deref() {
                Some(raw) => parse_saved_state(raw)?,
                None => MeetingState::new(&row.id, &row.title),
            };
            if state.seq == guard.state.seq {
                // Retain the current speaker names hydrated from the speaker table.
                state.participants.clone_from(&guard.state.participants);
            }
            Self::sync_row_fields(&mut state, row);
            let before = state.clone();
            let result = apply_single_op(&mut state, &mut [], actor, actor_id, op);
            let reports = result
                .ok
                .then(|| serde_json::to_string(&state.custom_reports))
                .transpose()?;
            Ok(((before, state, result), reports))
        })?;
        if guard.state.seq != before.seq {
            guard.undo_stack.clear();
            guard.cards_json_cache = None;
            guard.card_item_json_cache.clear();
        }
        guard.state = after;
        Ok((before, result))
    }

    /// Apply a batch of ops atomically under the single-writer lock, advancing `seq` if any
    /// op succeeded, recording an undo snapshot & audit event, persisting to `ow-db`, and
    /// broadcasting to live subscribers.
    pub fn apply(
        &self,
        actor_type: ActorType,
        actor_id: Option<&str>,
        ops: &[Value],
    ) -> Vec<OpResult> {
        let (results, patch_event, guidance) = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut before_segments = BTreeMap::new();
            let mut results = Vec::with_capacity(ops.len());
            let report = match (&self.repo, ops) {
                (Some(repo), [op]) if is_report_op(op) => Some((repo, op)),
                _ => None,
            };
            let before_state = if let Some((repo, op)) = report {
                match Self::apply_saved_report(repo, &mut guard, actor_type, actor_id, op) {
                    Ok((before, result)) => {
                        results.push(result);
                        before
                    }
                    Err(err) => {
                        tracing::error!("Could not save the meeting report: {err}");
                        return vec![OpResult::rejected(
                            op["op"].as_str().unwrap_or_default(),
                            "persistence_failed",
                        )];
                    }
                }
            } else {
                let before = guard.state.clone();
                for op in ops {
                    let StoreInner {
                        ref mut state,
                        ref mut segments,
                        ..
                    } = *guard;
                    let res = apply_tracked_op(
                        state,
                        segments,
                        actor_type,
                        actor_id,
                        op,
                        &mut |index, seg| {
                            before_segments.entry(index).or_insert_with(|| seg.clone());
                        },
                    );
                    results.push(res);
                }

                before
            };
            if results.iter().any(|r| r.ok) {
                guard.state.seq += 1;
                let seq = guard.state.seq;
                for result in results.iter_mut().filter(|r| r.ok) {
                    result.seq = Some(seq);
                }
                let dirty_speakers =
                    diff_participants(&before_state.participants, &guard.state.participants);
                let dirty_cards = diff_cards(&before_state.cards, &guard.state.cards);
                let title_changed = before_state.title != guard.state.title;
                let summary_changed = before_state.rolling_summary != guard.state.rolling_summary;
                let notes_changed = before_state.topic != guard.state.topic || summary_changed;
                let mut edits = Vec::new();
                before_segments.retain(|&index, old| {
                    if let Some(edit) = segment_edit(old, &guard.segments[index]) {
                        edits.push(edit);
                        true
                    } else {
                        false
                    }
                });
                if report.is_none() && self.repo.is_some() {
                    let state_json = guard.serialize_state_cached();
                    let meta = (
                        guard.state.meeting_id.clone(),
                        title_changed.then(|| guard.state.title.clone()),
                        guard.state.status.clone(),
                        guard.state.ended_at.clone(),
                        summary_changed.then(|| guard.state.rolling_summary.clone()),
                        notes_changed.then(|| render_notes_for_fts(&guard.state)),
                        state_json,
                    );
                    if !self.write_through_prepared(
                        meta,
                        &dirty_speakers,
                        &dirty_cards,
                        TranscriptChange::Edit(&edits),
                    ) {
                        guard.state = before_state;
                        for (index, old) in before_segments {
                            guard.segments[index] = old;
                        }
                        guard.cards_json_cache = None;
                        guard.card_item_json_cache.clear();
                        for result in &mut results {
                            if result.ok {
                                *result = OpResult::rejected(&result.op, "persistence_failed");
                            }
                        }
                        return results;
                    }
                }
                self.publish_corrections(&before_state, &guard.state, &guard.segments);
                if !before_segments.is_empty() {
                    let rules = guard.state.corrections();
                    for result in &mut results {
                        if let Some(effect) = result.effect.as_mut()
                            && let Some(row) = effect.get_mut("segment")
                            && let Some(id) = row["id"].as_str()
                            && let Some(mut text) = row["text"].as_str().map(str::to_owned)
                        {
                            rules.project(id, &mut text);
                            row["text"] = Value::String(text);
                        }
                    }
                }
                // Keep only the lines touched by this batch. Undo must not
                // remove speech that arrived after the edit.
                guard
                    .undo_stack
                    .push(seq, before_state, before_segments.into_values().collect());
                let applied_count = results.iter().filter(|r| r.ok).count();
                let now = Utc::now().to_rfc3339();
                guard.audit.push(AuditEvent {
                    seq,
                    actor_type,
                    actor_id: actor_id.map(str::to_owned),
                    ops: ops.to_vec(),
                    applied_count,
                    timestamp: now.clone(),
                });
                let event = (self.patch_tx.receiver_count() > 0).then(|| StatePatchEvent {
                    seq,
                    actor_type,
                    actor_id: actor_id.map(str::to_owned),
                    ops: ops.to_vec(),
                    results: results.clone(),
                    state: guard.state.clone(),
                    timestamp: now,
                });
                let guidance = if matches!(actor_type, ActorType::Host | ActorType::Guest)
                    || (actor_type == ActorType::System
                        && actor_id == Some("voice_command")
                        && results.iter().any(|r| {
                            r.effect
                                .as_ref()
                                .is_some_and(|e| e["item"]["card"] == "user_notes")
                        })) {
                    human_guidance(&guard.state.meeting_id, &results)
                } else {
                    None
                };
                (results, event, guidance)
            } else {
                (results, None, None)
            }
        };

        if let Some(event) = patch_event {
            let _ = self.patch_tx.send(event);
        }
        if let Some(event) = guidance {
            self.notify_guidance(event);
        }
        results
    }

    /// Host-only undo to before `seq`.
    pub fn undo(&self, seq: u64, actor_id: Option<&str>) -> OpResult {
        let (res, patch_event, guidance) = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some((mut restored, originals)) = guard.undo_stack.before(seq) else {
                return OpResult::rejected("undo", "unknown_seq");
            };
            let next_seq = guard.state.seq + 1;
            restored.seq = next_seq;
            // Undo document changes without rewinding capture, consent or completion.
            restored.status.clone_from(&guard.state.status);
            restored.ended_at.clone_from(&guard.state.ended_at);
            restored.cloud_enabled = guard.state.cloud_enabled;
            restored.finalization.clone_from(&guard.state.finalization);
            let mut edits = Vec::new();
            let mut updates = Vec::new();
            for original in originals {
                let Some((index, current)) = guard
                    .segments
                    .iter()
                    .enumerate()
                    .find(|(_, s)| s.id == original.id)
                else {
                    return OpResult::rejected("undo", "segment_not_found");
                };
                if let Some(edit) = segment_edit(current, &original) {
                    edits.push(edit);
                    updates.push((index, original));
                }
            }
            if !self.write_through(&guard.state, &restored, &edits) {
                return OpResult::rejected("undo", "persistence_failed");
            }
            guard.undo_stack.remove(seq);
            let guidance = undo_guidance(&guard.state, &restored);
            self.publish_corrections(&guard.state, &restored, &guard.segments);
            guard.state = restored;
            if !updates.is_empty() && self.transcript_tx.receiver_count() > 0 {
                let items = guard
                    .state
                    .project(updates.iter().map(|(_, row)| row.clone()).collect());
                let _ = self.transcript_tx.send(Arc::new(TranscriptBatch {
                    kind: "segments",
                    items,
                    removed_ids: None,
                }));
            }
            for (index, original) in updates {
                guard.segments[index] = original;
            }
            guard.cards_json_cache = None;
            guard.card_item_json_cache.clear();
            let now = Utc::now().to_rfc3339();
            guard.audit.push(AuditEvent {
                seq: next_seq,
                actor_type: ActorType::Host,
                actor_id: actor_id.map(str::to_owned),
                ops: vec![json!({ "op": "undo", "target_seq": seq })],
                applied_count: 1,
                timestamp: now.clone(),
            });
            let snapshot = guard.state.clone();
            let res = OpResult::ok("undo", Some(json!({ "undone_seq": seq, "seq": next_seq })));
            let event = (self.patch_tx.receiver_count() > 0).then(|| StatePatchEvent {
                seq: next_seq,
                actor_type: ActorType::Host,
                actor_id: actor_id.map(str::to_owned),
                ops: vec![json!({ "op": "undo", "target_seq": seq })],
                results: vec![res.clone()],
                state: snapshot.clone(),
                timestamp: now,
            });
            (res, event, guidance)
        };
        if let Some(event) = patch_event {
            let _ = self.patch_tx.send(event);
        }
        if let Some(event) = guidance {
            self.notify_guidance(event);
        }
        res
    }

    /// A failed status write must leave the live snapshot, hardware gate and
    /// subscribers on the same side of a pause. Serialize with other state edits.
    pub(crate) fn change_pause(&self, paused: bool, apply: impl FnOnce()) -> MeetingResult<()> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seq = guard.state.seq + 1;
        if let Some(repo) = &self.repo {
            repo.set_live_paused(&guard.state.meeting_id, paused, seq)
                .map_err(|error| {
                    let action = if paused { "paused" } else { "resumed" };
                    MeetingError::InvalidState(format!(
                        "Could not persist {action} meeting state: {error}"
                    ))
                })?;
        }
        apply();
        guard.state.seq = seq;
        guard.state.status = if paused { "paused" } else { "active" }.to_owned();
        if let Some(event) = self.runtime_event(&guard.state) {
            let _ = self.patch_tx.send(event);
        }
        Ok(())
    }

    fn runtime_event(&self, state: &MeetingState) -> Option<StatePatchEvent> {
        (self.patch_tx.receiver_count() > 0).then(|| StatePatchEvent {
            seq: state.seq,
            actor_type: ActorType::System,
            actor_id: Some("runtime".to_owned()),
            ops: vec![json!({ "op": "runtime_update" })],
            results: vec![OpResult::ok("runtime_update", None)],
            state: state.clone(),
            timestamp: Utc::now().to_rfc3339(),
        })
    }

    /// Mutate runtime/status metadata (finalization card, capture health, highlights status)
    /// and write through to `ow-db` + live subscribers.
    pub fn update_runtime(&self, mutate: impl FnOnce(&mut MeetingState)) -> MeetingState {
        let (snapshot, event) = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let before_participants = guard.state.participants.clone();
            let before_title = guard.state.title.clone();
            let before_summary = guard.state.rolling_summary.clone();
            let before_topic = guard.state.topic.clone();
            let before_card_revs: Vec<(String, usize, u64)> = guard
                .state
                .cards
                .iter()
                .map(|(k, v)| (k.clone(), v.len(), v.iter().map(|i| i.revision).sum()))
                .collect();
            mutate(&mut guard.state);
            guard.state.seq += 1;
            let dirty_speakers = diff_participants(&before_participants, &guard.state.participants);
            let cards_changed = guard.state.cards.len() != before_card_revs.len()
                || guard.state.cards.iter().zip(before_card_revs.iter()).any(
                    |((k, v), (bk, blen, brev))| {
                        k != bk
                            || v.len() != *blen
                            || v.iter().map(|i| i.revision).sum::<u64>() != *brev
                    },
                );
            let dirty_cards = if cards_changed {
                guard.cards_json_cache = None;
                guard.card_item_json_cache.clear();
                guard
                    .state
                    .cards
                    .iter()
                    .flat_map(|(k, items)| items.iter().map(|i| (k.clone(), i.clone())))
                    .collect()
            } else {
                Vec::new()
            };
            let title_changed = before_title != guard.state.title;
            let summary_changed = before_summary != guard.state.rolling_summary;
            let notes_changed = before_topic != guard.state.topic || summary_changed;
            let write_meta = self.repo.is_some().then(|| {
                let state_json = guard.serialize_state_cached();
                (
                    guard.state.meeting_id.clone(),
                    title_changed.then(|| guard.state.title.clone()),
                    guard.state.status.clone(),
                    guard.state.ended_at.clone(),
                    summary_changed.then(|| guard.state.rolling_summary.clone()),
                    notes_changed.then(|| render_notes_for_fts(&guard.state)),
                    state_json,
                )
            });
            let snapshot = guard.state.clone();
            let event = self.runtime_event(&snapshot);
            if let Some(meta) = write_meta {
                self.write_through_prepared(
                    meta,
                    &dirty_speakers,
                    &dirty_cards,
                    TranscriptChange::Edit(&[]),
                );
            }
            (snapshot, event)
        };
        if let Some(ev) = event {
            let _ = self.patch_tx.send(ev);
        }
        snapshot
    }

    /// Run deterministic state repair over the current document and persist if anything changed.
    pub fn repair(&self) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let known: HashSet<String> = guard.segments.iter().map(|s| s.id.clone()).collect();
        let mut repaired = guard.state.clone();
        let count = repair_meeting_state(&mut repaired, &known);
        if count > 0 {
            repaired.seq += 1;
            if !self.write_through(&guard.state, &repaired, &[]) {
                return 0;
            }
            guard.state = repaired;
            guard.cards_json_cache = None;
            guard.card_item_json_cache.clear();
        }
        count
    }

    /// Read audit events before `before_seq` (newest first, capped at `limit`).
    #[must_use]
    pub fn audit_events(&self, before_seq: Option<u64>, limit: usize) -> Vec<AuditEvent> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cap = limit.clamp(1, 500);
        guard
            .audit
            .iter()
            .rev()
            .filter(|ev| before_seq.is_none_or(|b| ev.seq < b))
            .take(cap)
            .cloned()
            .collect()
    }

    /// Flush pre-serialized meeting metadata and only changed participants/cards to `ow-db`
    /// inside a single atomic transaction.
    #[allow(clippy::type_complexity)]
    fn write_through_prepared(
        &self,
        meta: (
            String,
            Option<String>,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
        dirty_speakers: &[Participant],
        dirty_cards: &[(String, CardItem)],
        transcript: TranscriptChange<'_>,
    ) -> bool {
        let Some(repo) = &self.repo else {
            return true;
        };
        let (meeting_id, title_opt, status, ended_at_raw, summary_opt, notes_opt, state_json_opt) =
            meta;
        let Some(state_json) = state_json_opt else {
            return false;
        };
        let ended_at = ended_at_raw
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        let speaker_upserts: Vec<UpsertSpeaker> = dirty_speakers
            .iter()
            .map(|p| UpsertSpeaker {
                meeting_id: meeting_id.clone(),
                speaker_key: p.id.clone(),
                display_name: p.display_name.clone(),
                role: p.kind.to_string(),
                is_provisional: p.is_provisional,
                color: None,
            })
            .collect();

        let card_upserts: Vec<UpsertMeetingCard> = dirty_cards
            .iter()
            .map(|(card_key, item)| UpsertMeetingCard {
                id: Some(item.id.clone()),
                meeting_id: meeting_id.clone(),
                card_type: card_key.clone(),
                title: item.text.chars().take(120).collect(),
                body: item.text.clone(),
                data_json: serde_json::to_string(&item.data).ok(),
                status: Some(item.status.to_string()),
                author_type: Some(item.author_type.to_string()),
                pinned: item.pinned,
                evidence_json: serde_json::to_string(&item.evidence).ok(),
            })
            .collect();

        let saved = repo.write_state_and_segments(
            &meeting_id,
            title_opt.as_deref(),
            &status,
            ended_at,
            summary_opt.as_deref(),
            notes_opt.as_deref(),
            &state_json,
            &speaker_upserts,
            &card_upserts,
            transcript,
        );
        if let Err(err) = saved {
            tracing::error!("Could not save the meeting: {err}");
            return false;
        }
        true
    }

    /// Flush the current state snapshot, participants, and cards to `ow-db`.
    fn write_through(
        &self,
        previous: &MeetingState,
        state: &MeetingState,
        edits: &[SegmentEdit],
    ) -> bool {
        let dirty_cards = diff_cards(&previous.cards, &state.cards);
        let meta = (
            state.meeting_id.clone(),
            Some(state.title.clone()),
            state.status.clone(),
            state.ended_at.clone(),
            Some(state.rolling_summary.clone()),
            Some(render_notes_for_fts(state)),
            serde_json::to_string(state).ok(),
        );
        self.write_through_prepared(
            meta,
            &state.participants,
            &dirty_cards,
            TranscriptChange::Edit(edits),
        )
    }
}

fn is_report_op(op: &Value) -> bool {
    matches!(
        op["op"].as_str(),
        Some(
            "request_custom_report"
                | "finish_custom_report"
                | "remove_custom_report"
                | "add_custom_report"
                | "update_custom_report"
        )
    )
}

fn diff_participants(before: &[Participant], after: &[Participant]) -> Vec<Participant> {
    after
        .iter()
        .filter(|p| before.iter().find(|b| b.id == p.id) != Some(*p))
        .cloned()
        .collect()
}

fn diff_cards(
    before: &BTreeMap<String, Vec<CardItem>>,
    after: &BTreeMap<String, Vec<CardItem>>,
) -> Vec<(String, CardItem)> {
    let mut dirty = Vec::new();
    for (card_key, items) in after {
        let prev_items = before.get(card_key);
        if prev_items == Some(items) {
            continue;
        }
        let mut prev_by_id: std::collections::BTreeMap<&str, &CardItem> = prev_items
            .into_iter()
            .flatten()
            .map(|p| (p.id.as_str(), p))
            .collect();
        for item in items {
            let unchanged = prev_by_id
                .remove(item.id.as_str())
                .is_some_and(|p| p == item);
            if !unchanged {
                dirty.push((card_key.clone(), item.clone()));
            }
        }
        // The JSON document omits deleted cards. Keep the indexed card
        // table in sync for both ordinary removals and undone additions.
        for old in prev_by_id.into_values() {
            let mut removed = old.clone();
            removed.status = ItemStatus::Removed;
            dirty.push((card_key.clone(), removed));
        }
    }
    dirty
}

/// Render searchable meeting notes text for `meetings_fts` indexing.
/// Individual cards are indexed incrementally via `meeting_cards_fts` on `upsert_card`.
fn render_notes_for_fts(state: &MeetingState) -> String {
    search_text(&state.topic, &state.rolling_summary)
}

fn search_text(topic: &str, summary: &str) -> String {
    match (topic.is_empty(), summary.is_empty()) {
        (true, _) => summary.to_owned(),
        (_, true) => topic.to_owned(),
        _ => format!("{topic}\n{summary}"),
    }
}

/// Compute temporal Intersection-over-Union between `[a0, a1]` and `[b0, b1]`.
#[must_use]
pub fn interval_iou(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
    let inter = (a1.min(b1) - a0.max(b0)).max(0.0);
    let union = (a1.max(b1) - a0.min(b0)).max(0.0);
    if union <= 0.0 { 0.0 } else { inter / union }
}

/// The notes column historically doubles as search text for topic and summary.
/// Do not present this generated search text as the user's saved edits.
#[must_use]
pub fn editable_notes(meeting: &Meeting, topic: &str) -> String {
    let edited = meeting
        .metadata_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .is_some_and(|metadata| metadata["notes_edited"] == 1);
    if !edited
        && (meeting.notes == meeting.summary
            || meeting.notes == search_text(topic, &meeting.summary))
    {
        String::new()
    } else {
        meeting.notes.clone()
    }
}

/// Return the editable document and captured host/guest notes separately.
/// Decode only the fields needed by the desktop, including older snapshots.
#[must_use]
pub fn saved_notes(meeting: &Meeting) -> (String, String) {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Saved {
        topic: Value,
        meeting_brief: String,
        intent: Value,
        cards: Cards,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Cards {
        user_notes: Vec<Note>,
    }
    #[derive(Deserialize)]
    struct Note {
        text: String,
        #[serde(default)]
        status: String,
        #[serde(default)]
        data: Value,
    }
    let state = meeting
        .state_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Saved>(raw).ok())
        .unwrap_or_default();
    let mut lines = Vec::new();
    let brief = state.intent["text"]
        .as_str()
        .unwrap_or(&state.meeting_brief);
    if !brief.trim().is_empty() {
        lines.push(format!("### Meeting Brief\n{brief}"));
    }
    for note in state.cards.user_notes {
        if note.status == "removed" || note.text.trim().is_empty() {
            continue;
        }
        let stamp = note.data["start_s"]
            .as_f64()
            .filter(|s| *s >= 0.0)
            .map(|s| format!("[{}] ", crate::export::format_elapsed(s)))
            .unwrap_or_default();
        lines.push(format!("- {stamp}{}", note.text));
    }
    let topic = state
        .topic
        .as_str()
        .or_else(|| state.topic["current"].as_str())
        .unwrap_or_default();
    (editable_notes(meeting, topic), lines.join("\n"))
}

/// Check the saved processing result without allocating every card, participant
/// and note in a meeting each time the desktop displays a list of meetings.
#[must_use]
pub fn saved_finalization_status(meeting: &Meeting) -> Option<String> {
    python::saved_status(meeting.state_json.as_deref()?, &meeting.status)
}

/// Read the saved checklist when opening a single meeting. Older rows
/// without finalization details still have a usable transcript.
#[must_use]
pub fn saved_finalization(meeting: &Meeting) -> Option<FinalizationDocument> {
    #[derive(Deserialize)]
    struct SavedState {
        finalization: FinalizationDocument,
    }
    let raw = meeting.state_json.as_deref()?;
    serde_json::from_str::<SavedState>(raw)
        .ok()
        .map(|s| s.finalization)
        .or_else(|| python::saved_finalization(raw, &meeting.status))
        .filter(|doc| doc.status != "idle")
}

/// Helper to build a public summary JSON object for a persisted [`Meeting`] row.
#[must_use]
pub fn public_meeting_summary(meeting: &Meeting) -> Value {
    let parsed_state = meeting
        .state_json
        .as_deref()
        .and_then(|s| parse_saved_state(s).ok());
    let live = matches!(meeting.status.as_str(), "active" | "paused" | "ending");
    let duration = meeting.ended_at.or_else(|| live.then(Utc::now)).map(|end| {
        ((end - meeting.started_at).num_milliseconds() - meeting.paused_total_ms).max(0) as f64
            / 1000.
    });
    let state = parsed_state.as_ref();
    let topic = state.map(|s| s.topic.as_str()).unwrap_or_default();
    let title = [
        meeting.title.as_str(),
        state.map(|s| s.title.as_str()).unwrap_or_default(),
        topic,
    ]
    .into_iter()
    .map(str::trim)
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let finalization_status = state
        .map(|s| s.finalization.status.as_str())
        .unwrap_or("idle");
    let failed_step = state.is_some_and(|s| {
        s.finalization
            .steps
            .iter()
            .any(|step| step.status == "failed")
    });
    let deferred =
        state.is_some_and(|s| s.runtime.get("finalization_deferred") == Some(&Value::Bool(true)));
    let pill = match finalization_status {
        _ if live => None,
        _ if deferred
            && (failed_step
                || matches!(finalization_status, "incomplete" | "failed" | "unavailable")) =>
        {
            Some(("Saved for later", "warning"))
        }
        "incomplete" | "failed" => Some(("Incomplete", "warning")),
        "unavailable" => Some(("Unavailable", "warning")),
        "complete" | "completed" if failed_step => Some(("Incomplete", "warning")),
        "complete" | "completed" => Some(("Ready", "success")),
        "disabled" => Some(("Off", "neutral")),
        _ => None,
    };
    let count = |key: &str| {
        state.and_then(|s| s.cards.get(key)).map_or(0, |items| {
            items
                .iter()
                .filter(|c| c.status != ItemStatus::Removed)
                .count()
        })
    };
    let mut row = json!({
        "display_title": title,
        "duration_s":duration,
        "paused_total_s":meeting.paused_total_ms as f64/1000.,
        "cloud_enabled":state.is_some_and(|s|s.cloud_enabled),
        "finalization_deferred":deferred,
        "id": meeting.id,
        "title": meeting.title,
        "status": meeting.status,
        "started_at": meeting.started_at.to_rfc3339(),
        "ended_at": meeting.ended_at.map(|d| d.to_rfc3339()),
        "summary": meeting.summary,
        "topic": topic,
        "has_decisions": count("decisions") > 0,
        "has_actions": count("action_items") > 0,
        "needs_attention": pill.is_some_and(|(_,tone)|tone=="warning") || state.is_some_and(|s|s.review.items.iter().any(|q|q.status=="open")),
        "finalization_status": finalization_status,
        "asr_model": meeting.asr_model,
    });
    if let Some((label, tone)) = pill {
        row["insights_pill"] = json!(label);
        row["insights_tone"] = json!(tone);
    }
    if let Some(state) = state {
        let mut people: Vec<_> = state
            .participants
            .iter()
            .filter(|p| !p.id.is_empty())
            .collect();
        people.sort_by_key(|p| (p.kind != ParticipantKind::Me, &p.id));
        let participants: Vec<_> = people
            .iter()
            .take(6)
            .map(|p| {
                json!({
                    "id":p.id, "display_name":p.display_name, "kind":p.kind, "created_at":"",
                })
            })
            .collect();
        row["digest"] = json!({
            "participants":participants, "participant_count":people.len(),
            "decisions":count("decisions"), "action_items":count("action_items"), "risks":count("risks"),
            "open_questions":state.questions.iter().filter(|q|q.status==QuestionStatus::Open).count(),
        });
    }
    row
}
