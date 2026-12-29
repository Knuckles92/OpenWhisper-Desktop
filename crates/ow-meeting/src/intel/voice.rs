//! Voice commands & OpenWhisper wake-name matching (`a29-wake-names-from-identity`,
//! `a29-local-meeting-judgments`).

use std::sync::Arc;

use ow_ai::error::CancelToken;
use ow_ai::judge::{FastJudge, LocalJudgePurpose, VOICE_NEEDS_LOCAL_JUDGE, require_local_judge};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::{ActorType, MeetingStateStore, StoredSegment};

/// Default OpenWhisper wake names preserving OpenWhisper product identity.
pub const DEFAULT_WAKE_NAMES: &[&str] = &[
    "note taker",
    "notetaker",
    "assistant",
    "openwhisper",
    "open whisper",
];

/// Confidence threshold for accepting a voice-command classification.
pub const VOICE_COMMAND_CONFIDENCE: f64 = 0.65;
/// Maximum gap (seconds) for resolving "that" to preceding segments.
pub const REFERENT_MAX_GAP_S: f64 = 20.0;

/// Voice feedback payload pushed to the dashboard & state store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceFeedback {
    /// `"working"`, `"saved"`, `"unavailable"`, `"ignored"`.
    pub phase: String,
    pub message: String,
    pub command: String,
}

/// Result of processing one spoken segment through [`VoiceCommandListener`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceCommandOutcome {
    pub triggered: bool,
    pub command: String,
    pub applied_ops: usize,
    pub feedback: Option<VoiceFeedback>,
}

/// Compile whole-word, case-insensitive wake pattern where spaces match whitespace,
/// hyphens, or nothing (`"open whisper"` matches `"open-whisper"` and `"openwhisper"`).
#[must_use]
pub fn compile_wake_pattern(names: &[String]) -> Option<Regex> {
    let mut parts = Vec::new();
    for name in names {
        let tokens: Vec<String> = name
            .split_whitespace()
            .filter(|t| !t.is_empty())
            .map(|t| regex::escape(&t.to_ascii_lowercase()))
            .collect();
        if !tokens.is_empty() {
            parts.push(tokens.join(r"[\s\-]*"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    let expr = format!(r"(?i)(?:^|[^a-z0-9])(?:{})(?:$|[^a-z0-9])", parts.join("|"));
    Regex::new(&expr).ok()
}

/// Returns `true` when `text` addresses the assistant with a configured wake name.
#[must_use]
pub fn mentions_assistant(text: &str, pattern: Option<&Regex>) -> bool {
    pattern.is_some_and(|re| !text.trim().is_empty() && re.is_match(text))
}

/// Extract the topic phrase after a lead-in such as `"new topic: Q3 launch"` or `"moving on to pricing"`.
#[must_use]
pub fn extract_topic(text: &str) -> Option<String> {
    let re = Regex::new(
        r"(?i)(?:new topic(?: is)?|the topic is(?: now)?|topic is(?: now)?|set the topic to|set topic to|we(?:'re| are) moving on to|moving on to|move on to|moving to|new section for|mark a new section for|next topic(?: is)?|switch(?:ing)? to)\s*[:,-]?\s*(.+)$",
    )
    .ok()?;
    let caps = re.captures(text)?;
    let raw = caps.get(1)?.as_str();
    let trailer =
        Regex::new(r"(?i)\s*(?:please|now|thanks|thank you|okay|ok)?\s*[.!?,;:]*\s*$").ok()?;
    let cleaned = trailer
        .replace(raw, "")
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\''))
        .trim()
        .to_owned();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.chars().take(120).collect())
    }
}

/// Parse a spoken term correction (`"replace Acme with Acme Labs"` or `"change Foo to Bar"`).
#[must_use]
pub fn parse_spoken_correction(text: &str) -> Option<(String, String)> {
    let re = Regex::new(r"(?i)(?:replace|change|correct)\s+(.+?)\s+(?:with|to)\s+(.+?)[.!?,;]*$")
        .ok()?;
    let caps = re.captures(text)?;
    let heard = caps.get(1)?.as_str().trim().trim_matches('"').trim();
    let replacement = caps.get(2)?.as_str().trim().trim_matches('"').trim();
    if heard.is_empty() || replacement.is_empty() || heard.eq_ignore_ascii_case(replacement) {
        return None;
    }
    Some((heard.to_owned(), replacement.to_owned()))
}

/// Build the user-facing voice command guide returned by `/api/session` and WS `hello`.
#[must_use]
pub fn voice_command_guide(names: &[String]) -> Value {
    let effective: Vec<String> = if names.is_empty() {
        DEFAULT_WAKE_NAMES.iter().map(|s| (*s).to_owned()).collect()
    } else {
        names.to_vec()
    };
    let mut display_names = Vec::new();
    let mut seen_ow = false;
    for n in &effective {
        let lower = n.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        if lower == "openwhisper" || lower == "open whisper" {
            if !seen_ow {
                seen_ow = true;
                display_names.push("OpenWhisper".to_owned());
            }
        } else if !display_names.iter().any(|d| d.eq_ignore_ascii_case(&lower)) {
            display_names.push(n.trim().to_owned());
        }
    }
    json!({
        "wake_names": display_names,
        "examples": [
            "OpenWhisper, mark that as a decision",
            "Note taker, add an action item",
            "Assistant, new topic: Q3 rollout",
            "Note taker, replace Acme with Acme Labs",
            "OpenWhisper, note that we ship on Friday"
        ]
    })
}

/// Processes committed segments for wake-word voice commands using ONLY a local `FastJudge`.
pub struct VoiceCommandListener {
    store: Arc<MeetingStateStore>,
    judge: Option<Arc<dyn FastJudge>>,
    pattern: Option<Regex>,
    names: Vec<String>,
}

impl VoiceCommandListener {
    #[must_use]
    pub fn new(
        store: Arc<MeetingStateStore>,
        judge: Option<Arc<dyn FastJudge>>,
        names: Option<Vec<String>>,
    ) -> Self {
        let effective =
            names.unwrap_or_else(|| DEFAULT_WAKE_NAMES.iter().map(|s| (*s).to_owned()).collect());
        let pattern = compile_wake_pattern(&effective);
        Self {
            store,
            judge,
            pattern,
            names: effective,
        }
    }

    #[must_use]
    pub fn wake_names(&self) -> &[String] {
        &self.names
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        self.pattern.is_some()
    }

    /// Observe one committed transcript segment. If addressed by a wake name, verifies
    /// a local-only FastJudge (`a29-local-meeting-judgments`), classifies the command,
    /// and applies the resulting state op(s).
    pub async fn observe(&self, segment: &StoredSegment) -> VoiceCommandOutcome {
        if !mentions_assistant(&segment.text, self.pattern.as_ref()) {
            return VoiceCommandOutcome {
                triggered: false,
                command: String::new(),
                applied_ops: 0,
                feedback: None,
            };
        }

        let local_judge =
            match require_local_judge(self.judge.clone(), LocalJudgePurpose::VoiceCommands) {
                Ok(j) => j,
                Err(_) => {
                    let fb = VoiceFeedback {
                        phase: "unavailable".to_owned(),
                        message: VOICE_NEEDS_LOCAL_JUDGE.to_owned(),
                        command: String::new(),
                    };
                    self.emit_feedback(&fb);
                    return VoiceCommandOutcome {
                        triggered: true,
                        command: String::new(),
                        applied_ops: 0,
                        feedback: Some(fb),
                    };
                }
            };

        let all_segments = self.store.segments();
        let referents: Vec<&StoredSegment> = all_segments
            .iter()
            .rev()
            .filter(|s| {
                s.id != segment.id
                    && !s.text.trim().is_empty()
                    && s.end_s <= segment.start_s
                    && (segment.start_s - s.end_s) <= REFERENT_MAX_GAP_S
            })
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        let state = json!({
            "utterance": segment.text,
            "previous": referents.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
        });
        let criteria = json!({
            "mark_decision": "User asks to record a decision",
            "mark_action": "User asks to record an action item or follow-up",
            "note_this": "User asks to take a note",
            "set_topic": "User asks to change or mark a new meeting topic",
            "fix_transcript": "User asks to replace or correct a word or name",
            "recap": "User asks for a recap",
            "none": "Ordinary speech that merely mentions the name"
        });
        let choice = local_judge
            .choice(
                &state,
                "Which meeting voice command is the speaker issuing?",
                &criteria,
                Some(4.0),
                &CancelToken::new(),
            )
            .await;

        let Some(ans) = choice else {
            return VoiceCommandOutcome {
                triggered: true,
                command: "none".to_owned(),
                applied_ops: 0,
                feedback: None,
            };
        };
        if ans.choice == "none" || ans.confidence < VOICE_COMMAND_CONFIDENCE {
            return VoiceCommandOutcome {
                triggered: true,
                command: "none".to_owned(),
                applied_ops: 0,
                feedback: None,
            };
        }

        let cmd = ans.choice.as_str();
        let (ops, saved_msg) = match cmd {
            "set_topic" => {
                if let Some(topic) = extract_topic(&segment.text) {
                    (
                        vec![json!({
                            "op": "set_topic",
                            "text": topic,
                            "evidence": [segment.id],
                        })],
                        "Topic updated",
                    )
                } else {
                    (Vec::new(), "")
                }
            }
            "fix_transcript" => {
                if let Some((heard, replacement)) = parse_spoken_correction(&segment.text) {
                    (
                        vec![json!({
                            "op": "add_term_correction",
                            "heard": heard,
                            "replacement": replacement,
                            "evidence": [segment.id],
                        })],
                        "Correction saved",
                    )
                } else {
                    (Vec::new(), "")
                }
            }
            "mark_decision" | "mark_action" | "note_this" => {
                let card = match cmd {
                    "mark_decision" => "decisions",
                    "mark_action" => "action_items",
                    _ => "live_notes",
                };
                let text = referents
                    .iter()
                    .map(|r| r.text.trim())
                    .collect::<Vec<_>>()
                    .join(" ");
                let body = if text.is_empty() {
                    segment.text.trim().to_owned()
                } else {
                    text
                };
                let mut evidence: Vec<String> = referents.iter().map(|r| r.id.clone()).collect();
                evidence.push(segment.id.clone());
                let msg = match cmd {
                    "mark_decision" => "Decision noted",
                    "mark_action" => "Action item added",
                    _ => "Added to Meeting Notes",
                };
                (
                    vec![json!({
                        "op": "add_item",
                        "card": card,
                        "text": body,
                        "evidence": evidence,
                        "data": {
                            "source": "voice_command",
                            "command": cmd,
                            "command_segment_id": segment.id,
                            "start_s": segment.start_s,
                        }
                    })],
                    msg,
                )
            }
            "recap" => {
                let fb = VoiceFeedback {
                    phase: "working".to_owned(),
                    message: "Preparing a recap…".to_owned(),
                    command: "recap".to_owned(),
                };
                self.emit_feedback(&fb);
                return VoiceCommandOutcome {
                    triggered: true,
                    command: "recap".to_owned(),
                    applied_ops: 0,
                    feedback: Some(fb),
                };
            }
            _ => (Vec::new(), ""),
        };

        if ops.is_empty() {
            return VoiceCommandOutcome {
                triggered: true,
                command: cmd.to_owned(),
                applied_ops: 0,
                feedback: None,
            };
        }

        let results = self
            .store
            .apply(ActorType::System, Some("voice_command"), &ops);
        let applied = results.iter().filter(|r| r.ok).count();
        let fb = if applied > 0 {
            let f = VoiceFeedback {
                phase: "saved".to_owned(),
                message: saved_msg.to_owned(),
                command: cmd.to_owned(),
            };
            self.emit_feedback(&f);
            Some(f)
        } else {
            None
        };

        VoiceCommandOutcome {
            triggered: true,
            command: cmd.to_owned(),
            applied_ops: applied,
            feedback: fb,
        }
    }

    fn emit_feedback(&self, fb: &VoiceFeedback) {
        let _ = self.store.apply(
            ActorType::System,
            Some("voice_command"),
            &[json!({
                "op": "voice_feedback",
                "feedback": fb,
            })],
        );
    }
}
