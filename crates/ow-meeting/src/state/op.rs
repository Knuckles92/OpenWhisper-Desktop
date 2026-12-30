//! Meeting edits as types.
//!
//! Agents, guests and the dashboard send edits as JSON. [`MeetingOp::parse`] reads one into a
//! [`Change`] and refuses anything malformed or outside the sender's authority. The code that
//! applies a change can then rely on its fields and must handle every kind of change.
//!
//! The reason codes and the order in which they are checked match OpenWhisper's
//! `meeting/state/patches.py`. Agents read those codes to correct their next call.

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use super::{
    ActorType, HighlightPulse, InsightReviewItem, MAX_EVIDENCE_IDS, MAX_INTENT_LEN,
    MAX_ITEM_TEXT_LEN, MAX_PARTICIPANT_NAME_LEN, MAX_ROLLING_SUMMARY_LEN, MAX_TITLE_LEN,
    MAX_TOPIC_LEN, OpResult, SUGGEST_CONFIDENCE, check_data_size, check_text,
    valid_segment_fingerprint,
};

/// A closed set of names saved in meeting documents.
///
/// `Other` keeps a name written by another version exactly as it was, so opening and saving a
/// meeting never rewrites it.
macro_rules! saved_names {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $name { $($variant,)+ Other(String) }

        impl $name {
            #[must_use]
            pub fn as_str(&self) -> &str {
                match self { $(Self::$variant => $text,)+ Self::Other(name) => name }
            }
        }

        impl From<&str> for $name {
            fn from(name: &str) -> Self {
                match name { $($text => Self::$variant,)+ other => Self::Other(other.to_owned()) }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer).map(|name| Self::from(name.as_str()))
            }
        }
    };
}

saved_names! {
    /// Where a card item stands between an agent's suggestion and the host's decision.
    ItemStatus { Proposed = "proposed", Confirmed = "confirmed", Edited = "edited", Removed = "removed" }
}
saved_names! {
    QuestionStatus { Open = "open", Resolved = "resolved", Dismissed = "dismissed" }
}
saved_names! {
    ReportStatus { Pending = "pending", Running = "running", Ready = "ready", Failed = "failed" }
}
saved_names! {
    ParticipantKind { Me = "me", OthersCluster = "others_cluster", Guest = "guest" }
}
saved_names! {
    /// Who wrote a card item. Meetings saved before authors were recorded have an empty name.
    AuthorType { Host = "host", Guest = "guest", Agent = "agent", System = "system" }
}

impl Default for AuthorType {
    fn default() -> Self {
        Self::Other(String::new())
    }
}

impl From<ActorType> for AuthorType {
    fn from(actor: ActorType) -> Self {
        Self::from(actor.as_str())
    }
}

/// A dashboard card that edits may target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardKey {
    KeyPoints,
    Decisions,
    ActionItems,
    Risks,
    Timeline,
    LiveNotes,
    UserNotes,
}

impl CardKey {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KeyPoints => "key_points",
            Self::Decisions => "decisions",
            Self::ActionItems => "action_items",
            Self::Risks => "risks",
            Self::Timeline => "timeline",
            Self::LiveNotes => "live_notes",
            Self::UserNotes => "user_notes",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "key_points" => Self::KeyPoints,
            "decisions" => Self::Decisions,
            "action_items" => Self::ActionItems,
            "risks" => Self::Risks,
            "timeline" => Self::Timeline,
            "live_notes" => Self::LiveNotes,
            "user_notes" => Self::UserNotes,
            _ => return None,
        })
    }
}

/// One valid edit. Fields that depend on the current meeting, such as whether an ID exists, are
/// checked when the change is applied.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    AddItem {
        card: CardKey,
        id: Option<String>,
        text: String,
        data: Map<String, Value>,
    },
    UpdateItem {
        id: String,
        base_revision: Option<u64>,
        force: bool,
        text: Option<String>,
        data: Option<Map<String, Value>>,
        restore_status: Option<ItemStatus>,
    },
    RemoveItem {
        id: String,
        base_revision: Option<u64>,
    },
    PinItem {
        id: String,
        pinned: bool,
    },
    ConfirmItem {
        id: String,
        confirmed: bool,
    },
    SetTopic {
        text: String,
    },
    SetRollingSummary {
        text: String,
    },
    SetTitle {
        text: String,
    },
    SetIntent {
        text: String,
    },
    SetCloudEnabled {
        enabled: bool,
    },
    UpsertParticipant {
        id: Option<String>,
        display_name: String,
        kind: ParticipantKind,
        is_provisional: bool,
    },
    RenameParticipant {
        id: String,
        display_name: String,
        is_provisional: bool,
    },
    SuggestParticipantName {
        id: String,
        name: String,
    },
    AskQuestion {
        text: String,
    },
    ResolveQuestion {
        id: String,
        answer: String,
        confidence: f64,
    },
    AnswerQuestion {
        id: String,
        answer: String,
    },
    ReopenQuestion {
        id: String,
    },
    DismissQuestion {
        id: String,
    },
    ReviseSegmentText {
        segment_id: String,
        text: String,
    },
    RevertScopedCorrection {
        id: String,
    },
    ReassignSegmentSpeaker {
        segment_id: String,
        /// `None` clears the speaker, which only the host may do.
        participant_id: Option<String>,
        force: bool,
        source: String,
    },
    AddTermCorrection {
        heard: String,
        replacement: String,
    },
    RemoveTermCorrection {
        id: String,
    },
    AddReport {
        /// A requested report runs now, so only one may be in progress.
        only_one_running: bool,
        id: Option<String>,
        request: String,
        title: String,
        status: ReportStatus,
        markdown: String,
    },
    UpdateReport(ReportUpdate),
    RemoveReport {
        id: String,
    },
    PublishHighlights {
        pulses: Vec<HighlightPulse>,
    },
    CitationCheck {
        item_id: String,
        revision: Option<u64>,
        status: String,
        model: String,
        source_fingerprint: String,
        supported: bool,
        score: f64,
    },
    InvalidateCitations {
        /// `None` covers every citation.
        segment_ids: Option<HashSet<String>>,
    },
    VoiceFeedback {
        feedback: Value,
    },
    UpdateReview {
        status: Option<String>,
        message: Option<String>,
        items: Option<Vec<InsightReviewItem>>,
        item: Option<ReviewItemUpdate>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReportUpdate {
    pub id: String,
    /// The writer's last update. It must still find the report running and say how it ended.
    pub finishes: bool,
    pub status: Option<ReportStatus>,
    pub title: Option<String>,
    pub markdown: Option<String>,
    /// `Some(None)` clears an earlier error.
    pub error: Option<Option<String>>,
    pub sources: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewItemUpdate {
    pub id: String,
    pub status: Option<String>,
    pub note: Option<String>,
}

/// An edit that passed validation, with the segments cited for it.
#[derive(Debug, Clone, PartialEq)]
pub struct MeetingOp<'a> {
    /// The name the sender used. Results repeat it, including the older aliases.
    pub name: &'a str,
    pub evidence: Vec<String>,
    pub change: Change,
}

impl<'a> MeetingOp<'a> {
    /// Read one JSON edit from `actor`.
    ///
    /// # Errors
    /// The refusal to return to the sender.
    pub fn parse(raw: &'a Value, actor: ActorType) -> Result<Self, Box<OpResult>> {
        let Some(fields) = raw.as_object() else {
            return Err(Box::new(OpResult::rejected("unknown", "op_not_object")));
        };
        let Some(name) = fields.get("op").and_then(Value::as_str) else {
            return Err(Box::new(OpResult::rejected("unknown", "missing_op")));
        };
        let read = || {
            let evidence = parse_evidence(fields)?;
            let change = Reader {
                fields,
                actor,
                evidence: &evidence,
            }
            .change(name)?;
            Ok(Self {
                name,
                evidence,
                change,
            })
        };
        read().map_err(|reason: &'static str| Box::new(OpResult::rejected(name, reason)))
    }
}

type Reason = &'static str;

struct Reader<'a> {
    fields: &'a Map<String, Value>,
    actor: ActorType,
    evidence: &'a [String],
}

impl<'a> Reader<'a> {
    fn change(&self, name: &str) -> Result<Change, Reason> {
        Ok(match name {
            "add_item" => self.add_item()?,
            "update_item" => self.update_item()?,
            "remove_item" => Change::RemoveItem {
                id: self.id()?,
                base_revision: self.get("base_revision").and_then(Value::as_u64),
            },
            "pin_item" | "unpin_item" => {
                self.host()?;
                Change::PinItem {
                    id: self.id()?,
                    pinned: name == "pin_item" && self.flag("pinned").unwrap_or(true),
                }
            }
            "confirm_item" => {
                self.host()?;
                Change::ConfirmItem {
                    id: self.id()?,
                    confirmed: self.flag("confirmed").unwrap_or(true),
                }
            }
            "set_topic" => {
                self.not_guest()?;
                self.agent_cites()?;
                Change::SetTopic {
                    text: self.text(MAX_TOPIC_LEN)?,
                }
            }
            "set_rolling_summary" => self.set_rolling_summary()?,
            "set_title" => {
                self.host()?;
                let text = self.first(["text", "title"]).unwrap_or("").trim();
                if text.is_empty()
                    || text.chars().count() > MAX_TITLE_LEN
                    || text.chars().any(char::is_control)
                {
                    return Err("invalid_title");
                }
                Change::SetTitle {
                    text: text.to_owned(),
                }
            }
            "set_intent" | "set_meeting_intent" => {
                self.host()?;
                let text = match self.get("text") {
                    None | Some(Value::Null) => "",
                    Some(value) => value.as_str().ok_or("invalid_text")?.trim(),
                };
                if text.chars().count() > MAX_INTENT_LEN {
                    return Err("text_too_long");
                }
                Change::SetIntent {
                    text: text.to_owned(),
                }
            }
            "set_cloud_enabled" => {
                self.host()?;
                Change::SetCloudEnabled {
                    enabled: self.flag("enabled").ok_or("invalid_enabled")?,
                }
            }
            "upsert_participant" => self.upsert_participant()?,
            "rename_participant" => {
                self.host()?;
                Change::RenameParticipant {
                    id: self.participant()?,
                    display_name: self.display_name()?,
                    is_provisional: self.str("_name_source") == Some("default")
                        && self.actor == ActorType::System,
                }
            }
            "suggest_participant_name" => {
                (self.actor != ActorType::Guest)
                    .then_some(())
                    .ok_or("host_required")?;
                self.agent_cites()?;
                Change::SuggestParticipantName {
                    id: self.participant()?,
                    name: self.display_name()?,
                }
            }
            "ask_question" => {
                self.agent_cites()?;
                Change::AskQuestion {
                    text: self.text(MAX_ITEM_TEXT_LEN).map_err(|_| "empty_question")?,
                }
            }
            "resolve_question" => self.resolve_question()?,
            "answer_question" => {
                self.host()?;
                Change::AnswerQuestion {
                    id: self.question()?,
                    answer: self.answer()?,
                }
            }
            "reopen_question" => {
                self.host()?;
                Change::ReopenQuestion {
                    id: self.question()?,
                }
            }
            "dismiss_question" => {
                self.host()?;
                Change::DismissQuestion {
                    id: self.question()?,
                }
            }
            "revise_segment_text" => {
                self.not_guest()?;
                let segment_id = self.required("segment_id", "missing_segment_id")?;
                if self.actor == ActorType::Agent && !self.evidence.contains(&segment_id) {
                    return Err("missing_evidence");
                }
                Change::ReviseSegmentText {
                    segment_id,
                    text: self.text(MAX_ITEM_TEXT_LEN)?,
                }
            }
            "revert_scoped_correction" => {
                self.host()?;
                Change::RevertScopedCorrection { id: self.id()? }
            }
            "reassign_segment_speaker" => {
                if matches!(self.actor, ActorType::Guest | ActorType::Agent) {
                    return Err("guest_forbidden");
                }
                let segment_id = self.required("segment_id", "missing_segment_id")?;
                if segment_id.trim().is_empty() {
                    return Err("missing_segment_id");
                }
                Change::ReassignSegmentSpeaker {
                    segment_id,
                    participant_id: match self.get("participant_id") {
                        Some(Value::Null) if self.actor == ActorType::Host => None,
                        Some(Value::String(id)) => Some(id.clone()),
                        _ => return Err("missing_participant_id"),
                    },
                    force: self.flag("force").unwrap_or(false) && self.actor == ActorType::System,
                    source: self.str("_source").unwrap_or("diarizer").to_owned(),
                }
            }
            "add_term_correction" => {
                self.host()?;
                let heard = self.str("heard").unwrap_or("").trim();
                let replacement = self.str("replacement").unwrap_or("").trim();
                if [heard, replacement]
                    .iter()
                    .any(|words| words.is_empty() || words.chars().count() > 120)
                {
                    return Err("empty_term_correction");
                }
                Change::AddTermCorrection {
                    heard: heard.to_owned(),
                    replacement: replacement.to_owned(),
                }
            }
            "remove_term_correction" => {
                self.host()?;
                Change::RemoveTermCorrection { id: self.id()? }
            }
            "add_custom_report" | "request_custom_report" => {
                self.add_report(name == "request_custom_report")?
            }
            "update_custom_report" | "finish_custom_report" => {
                self.update_report(name == "finish_custom_report")?
            }
            "remove_custom_report" => {
                self.host()?;
                Change::RemoveReport { id: self.report()? }
            }
            "publish_highlights" => {
                self.system()?;
                Change::PublishHighlights {
                    pulses: self
                        .get("highlights")
                        .or_else(|| self.get("pulses"))
                        .and_then(Value::as_array)
                        .map(|rows| readable(rows))
                        .ok_or("missing_highlights")?,
                }
            }
            "citation_check" => {
                self.system()?;
                let item_id = self
                    .first(["item_id", "id"])
                    .ok_or("missing_item_id")?
                    .to_owned();
                // The checker nests its result. Older senders put it beside the item ID.
                let check = match self.get("check") {
                    Some(check) => check.as_object(),
                    None => Some(self.fields),
                };
                let field = |key: &str| check.and_then(|check| check.get(key));
                let words = |key| field(key).and_then(Value::as_str).unwrap_or("").to_owned();
                let status = words("status");
                Change::CitationCheck {
                    item_id,
                    revision: self
                        .get("revision")
                        .and_then(Value::as_u64)
                        .or_else(|| field("revision").and_then(Value::as_u64)),
                    model: words("model"),
                    source_fingerprint: words("source_fingerprint"),
                    supported: if status.is_empty() {
                        field("supported").and_then(Value::as_bool).unwrap_or(false)
                    } else {
                        status == "supported"
                    },
                    status,
                    score: field("confidence")
                        .and_then(Value::as_f64)
                        .or_else(|| field("score").and_then(Value::as_f64))
                        .unwrap_or(0.0),
                }
            }
            "invalidate_citations" => {
                self.host()?;
                Change::InvalidateCitations {
                    segment_ids: match self.get("segment_ids") {
                        None | Some(Value::Null) => None,
                        Some(Value::Array(ids)) => Some(strings(ids).collect()),
                        Some(_) => return Err("invalid_segment_ids"),
                    },
                }
            }
            "voice_feedback" => {
                self.system()?;
                Change::VoiceFeedback {
                    feedback: self
                        .get("feedback")
                        .cloned()
                        .unwrap_or_else(|| Value::Object(Map::new())),
                }
            }
            "update_review" => {
                self.host()?;
                Change::UpdateReview {
                    status: self.str("status").map(str::to_owned),
                    message: self.str("message").map(str::to_owned),
                    items: self
                        .get("items")
                        .and_then(Value::as_array)
                        .map(|rows| readable(rows)),
                    item: self.str("review_item_id").map(|id| ReviewItemUpdate {
                        id: id.to_owned(),
                        status: self.str("item_status").map(str::to_owned),
                        note: self.str("note").map(str::to_owned),
                    }),
                }
            }
            _ => return Err("unknown_op"),
        })
    }

    fn add_item(&self) -> Result<Change, Reason> {
        let card = self.str("card").ok_or("missing_card")?;
        let card = CardKey::parse(card).ok_or("unknown_card")?;
        if self.actor == ActorType::Guest && card != CardKey::UserNotes {
            return Err("guest_forbidden_card");
        }
        if self.actor == ActorType::Agent && card == CardKey::UserNotes {
            return Err("agent_cannot_write_user_notes");
        }
        self.agent_cites()?;
        let text = self.text(MAX_ITEM_TEXT_LEN)?;
        let mut data = match self.get("data") {
            None | Some(Value::Null) => Map::new(),
            Some(value) => item_data(value)?,
        };
        if card == CardKey::Timeline {
            match data.get("start_s") {
                Some(start) => {
                    let start = non_negative(start).ok_or("timeline_invalid_start_s")?;
                    data.insert("start_s".to_owned(), start.into());
                }
                None if matches!(self.actor, ActorType::Agent | ActorType::System) => {
                    return Err("timeline_missing_start_s");
                }
                None => {}
            }
        }
        if card == CardKey::UserNotes
            && data.get("kind").and_then(Value::as_str) == Some("occurrence_correction")
            && self.actor == ActorType::System
        {
            return Err("host_required");
        }
        Ok(Change::AddItem {
            card,
            id: self.new_id(["id"]),
            text,
            data,
        })
    }

    fn update_item(&self) -> Result<Change, Reason> {
        let id = self.id()?;
        let set = match self.get("set") {
            None => None,
            Some(value) => Some(value.as_object().ok_or("invalid_set")?),
        };
        let base_revision = match self.get("base_revision") {
            None => None,
            Some(value) => Some(value.as_u64().ok_or("invalid_base_revision")?),
        };
        let host = matches!(self.actor, ActorType::Host | ActorType::System);
        // Older senders put the new values beside `set` instead of inside it.
        let edited = |key| set.and_then(|set| set.get(key)).or_else(|| self.get(key));
        Ok(Change::UpdateItem {
            id,
            base_revision,
            force: host && self.flag("force").unwrap_or(false),
            text: edited("text")
                .map(|text| check_text(text, MAX_ITEM_TEXT_LEN))
                .transpose()?,
            data: edited("data").map(item_data).transpose()?,
            restore_status: self
                .str("restore_status")
                .filter(|_| host)
                .map(ItemStatus::from),
        })
    }

    fn set_rolling_summary(&self) -> Result<Change, Reason> {
        self.not_guest()?;
        self.agent_cites()?;
        let text = self
            .get("text")
            .ok_or("missing_text")?
            .as_str()
            .ok_or("invalid_text")?
            .trim();
        if text.is_empty() && self.actor != ActorType::System {
            return Err("empty_text");
        }
        if text.chars().count() > MAX_ROLLING_SUMMARY_LEN {
            return Err("text_too_long");
        }
        Ok(Change::SetRollingSummary {
            text: text.to_owned(),
        })
    }

    fn upsert_participant(&self) -> Result<Change, Reason> {
        self.not_guest()?;
        self.agent_cites()?;
        let display_name = self.display_name()?;
        let kind = match self.get("kind") {
            None | Some(Value::Null) => ParticipantKind::OthersCluster,
            Some(value) => match value.as_str().map(ParticipantKind::from) {
                None | Some(ParticipantKind::Other(_)) => return Err("invalid_participant_kind"),
                Some(kind) => kind,
            },
        };
        // Only the recorder can create a channel identity.
        if self.actor != ActorType::System && kind != ParticipantKind::OthersCluster {
            return Err("invalid_kind");
        }
        let id = match self.get("id") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_str().ok_or("invalid_participant_id")?.to_owned()),
        };
        Ok(Change::UpsertParticipant {
            id,
            display_name,
            // An agent cannot promote its own guess into a human-confirmed name.
            is_provisional: match self.actor {
                ActorType::Agent => true,
                ActorType::System => self.flag("is_provisional").unwrap_or(false),
                ActorType::Host | ActorType::Guest => false,
            },
            kind,
        })
    }

    fn resolve_question(&self) -> Result<Change, Reason> {
        self.not_guest()?;
        self.agent_cites()?;
        let id = self.question()?;
        let answer = self.answer()?;
        let confidence = match self.get("confidence") {
            Some(value) => confidence(value).or((self.actor != ActorType::Agent).then_some(1.0)),
            None => (self.actor == ActorType::Host).then_some(1.0),
        }
        .ok_or("invalid_confidence")?;
        if self.actor == ActorType::Agent && confidence < SUGGEST_CONFIDENCE {
            return Err("confidence_too_low");
        }
        Ok(Change::ResolveQuestion {
            id,
            answer,
            confidence,
        })
    }

    fn add_report(&self, requested: bool) -> Result<Change, Reason> {
        self.host()?;
        let request = self
            .get("request")
            .and_then(|value| check_text(value, MAX_INTENT_LEN).ok())
            .ok_or("empty_report_request")?;
        Ok(Change::AddReport {
            only_one_running: requested,
            id: self.new_id(["id", "report_id"]),
            request,
            title: self
                .str("title")
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .unwrap_or("Custom report")
                .chars()
                .take(MAX_TITLE_LEN)
                .collect(),
            status: match self.str("status") {
                Some(status) => status.into(),
                None if requested => ReportStatus::Running,
                None => ReportStatus::Pending,
            },
            markdown: self.str("markdown").unwrap_or("").to_owned(),
        })
    }

    fn update_report(&self, finishes: bool) -> Result<Change, Reason> {
        self.host()?;
        Ok(Change::UpdateReport(ReportUpdate {
            id: self.report()?,
            finishes,
            status: self.str("status").map(ReportStatus::from),
            title: self
                .str("title")
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(|title| title.chars().take(MAX_TITLE_LEN).collect()),
            markdown: self
                .str("markdown")
                .map(|text| text.chars().take(60_000).collect()),
            error: self
                .get("error")
                .or_else(|| self.get("message"))
                .map(|error| {
                    error
                        .as_str()
                        .map(|text| text.chars().take(500).collect::<String>())
                        .filter(|text| !text.is_empty())
                }),
            sources: self
                .get("sources")
                .and_then(Value::as_array)
                .map(|rows| strings(rows).collect()),
        }))
    }

    // Authority. A System edit has the host's rights unless a check names System alone.

    fn host(&self) -> Result<(), Reason> {
        matches!(self.actor, ActorType::Host | ActorType::System)
            .then_some(())
            .ok_or("host_required")
    }

    fn system(&self) -> Result<(), Reason> {
        (self.actor == ActorType::System)
            .then_some(())
            .ok_or("system_required")
    }

    fn not_guest(&self) -> Result<(), Reason> {
        (self.actor != ActorType::Guest)
            .then_some(())
            .ok_or("guest_forbidden")
    }

    fn agent_cites(&self) -> Result<(), Reason> {
        (self.actor != ActorType::Agent || !self.evidence.is_empty())
            .then_some(())
            .ok_or("missing_evidence")
    }

    // Fields.

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.fields.get(key)
    }

    fn str(&self, key: &str) -> Option<&'a str> {
        self.get(key).and_then(Value::as_str)
    }

    fn flag(&self, key: &str) -> Option<bool> {
        self.get(key).and_then(Value::as_bool)
    }

    /// The first key that is present decides, even when its value is not text.
    fn first<const N: usize>(&self, keys: [&str; N]) -> Option<&'a str> {
        keys.into_iter()
            .find_map(|key| self.get(key))
            .and_then(Value::as_str)
    }

    fn required(&self, key: &str, missing: Reason) -> Result<String, Reason> {
        self.str(key).map(str::to_owned).ok_or(missing)
    }

    fn text(&self, max_len: usize) -> Result<String, Reason> {
        check_text(self.get("text").ok_or("empty_text")?, max_len)
    }

    fn id(&self) -> Result<String, Reason> {
        self.required("id", "missing_id")
    }

    fn new_id<const N: usize>(&self, keys: [&str; N]) -> Option<String> {
        self.first(keys)
            .filter(|id| !id.trim().is_empty())
            .map(str::to_owned)
    }

    fn report(&self) -> Result<String, Reason> {
        self.new_id(["id", "report_id"]).ok_or("missing_id")
    }

    fn participant(&self) -> Result<String, Reason> {
        self.first(["participant_id", "id"])
            .map(str::to_owned)
            .ok_or("missing_participant_id")
    }

    fn question(&self) -> Result<String, Reason> {
        self.first(["question_id", "id"])
            .map(str::to_owned)
            .ok_or("missing_question_id")
    }

    fn display_name(&self) -> Result<String, Reason> {
        self.get("display_name")
            .and_then(|name| check_text(name, MAX_PARTICIPANT_NAME_LEN).ok())
            .ok_or("empty_display_name")
    }

    fn answer(&self) -> Result<String, Reason> {
        self.get("answer_text")
            .and_then(|answer| check_text(answer, MAX_ITEM_TEXT_LEN).ok())
            .ok_or("empty_answer")
    }
}

/// Rows that parse. One bad row does not discard the others.
fn readable<T: serde::de::DeserializeOwned>(rows: &[Value]) -> Vec<T> {
    rows.iter()
        .filter_map(|row| T::deserialize(row).ok())
        .collect()
}

fn strings(rows: &[Value]) -> impl Iterator<Item = String> + '_ {
    rows.iter().filter_map(Value::as_str).map(str::to_owned)
}

fn item_data(value: &Value) -> Result<Map<String, Value>, Reason> {
    let data = value.as_object().ok_or("invalid_data")?;
    if !check_data_size(value) {
        return Err("data_too_large");
    }
    Ok(data.clone())
}

fn parse_evidence(fields: &Map<String, Value>) -> Result<Vec<String>, Reason> {
    let rows = match fields.get("evidence") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(value) => value.as_array().ok_or("invalid_evidence")?,
    };
    if rows.len() > MAX_EVIDENCE_IDS {
        return Err("too_many_evidence_ids");
    }
    let mut ids: Vec<String> = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.as_str().ok_or("invalid_evidence")?.trim();
        if !id.is_empty() && !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

/// A number, or text holding one. Models often quote numbers.
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn non_negative(value: &Value) -> Option<f64> {
    number(value).filter(|number| number.is_finite() && *number >= 0.0)
}

fn confidence(value: &Value) -> Option<f64> {
    number(value).filter(|number| (0.0..=1.0).contains(number))
}

/// A correction names one occurrence in one unchanged segment.
pub(super) fn check_occurrence_correction(
    data: &Map<String, Value>,
    evidence: &[String],
) -> Option<()> {
    for key in ["selected_text", "replacement"] {
        let words = data.get(key)?.as_str()?.trim();
        if words.is_empty() || words.chars().count() > 120 {
            return None;
        }
    }
    let known_place = data.get("occurrence_index")?.as_u64()? <= 1000
        && valid_segment_fingerprint(data.get("base_fingerprint")?.as_str()?);
    (known_place && evidence.len() == 1).then_some(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_status_from_another_version_survives_opening_and_saving() {
        let saved = json!({
            "id": "it_1", "card": "risks", "text": "Budget", "status": "escalated",
            "created_at": "", "updated_at": ""
        });
        let item: super::super::CardItem = serde_json::from_value(saved).unwrap();
        assert_eq!(item.status, ItemStatus::Other("escalated".to_owned()));
        let saved_again = serde_json::to_value(&item).unwrap();
        assert_eq!(saved_again["status"], "escalated");
        assert_eq!(saved_again["author_type"], "");
    }

    #[test]
    fn every_card_can_be_named_in_an_edit() {
        for name in super::super::CARD_KEYS {
            assert_eq!(CardKey::parse(name).map(CardKey::as_str), Some(*name));
        }
    }

    #[test]
    fn authority_is_checked_before_the_fields() {
        // A guest learns that the edit is not theirs to make, not how to fix its fields.
        let refused = MeetingOp::parse(&json!({"op": "set_topic"}), ActorType::Guest).unwrap_err();
        assert_eq!(refused.reason.as_deref(), Some("guest_forbidden"));
    }
}
