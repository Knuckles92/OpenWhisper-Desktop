//! Voice commands & OpenWhisper wake-name matching (`a29-wake-names-from-identity`,
//! `a29-local-meeting-judgments`).

use std::sync::{Arc, LazyLock, Mutex};

use ow_ai::error::CancelToken;
use ow_ai::judge::{FastJudge, LocalJudgePurpose, VOICE_NEEDS_LOCAL_JUDGE, require_local_judge};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::live::CaptionFeed;
use crate::state::{ActorType, MeetingStateStore, StoredSegment};

async fn classify(
    judge: &dyn FastJudge,
    text: &str,
    previous: &[&str],
) -> Option<ow_ai::judge::ChoiceAnswer> {
    let state = json!({"utterance": text, "previous": previous});
    let criteria = json!({
        "mark_decision": "User asks to record a decision",
        "mark_action": "User asks to record an action item or follow-up",
        "note_this": "User asks to take a note",
        "set_topic": "User asks to change or mark a new meeting topic",
        "fix_transcript": "User asks to replace or correct a word or name",
        "recap": "User asks for a recap",
        "none": "Ordinary speech that merely mentions the name"
    });
    judge
        .choice(
            &state,
            "Which meeting voice command is the speaker issuing?",
            &criteria,
            Some(4.0),
            &CancelToken::new(),
        )
        .await
}

/// Default wake names. People already say the earlier name, OpenWhisper, so it still works.
pub const DEFAULT_WAKE_NAMES: &[&str] = &[
    "note taker",
    "notetaker",
    "assistant",
    "rustywhisper",
    "rusty whisper",
    "openwhisper",
    "open whisper",
];

/// Confidence threshold for accepting a voice-command classification.
pub const VOICE_COMMAND_CONFIDENCE: f64 = 0.6;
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
    for (pattern, reverse) in [
        (
            r"(?i)\b(?:replace|change|correct)\s+(.+?)\s+(?:with|to)\s+(.+?)(?:\s+please)?[.!?]*$",
            false,
        ),
        (
            r"(?i)\b(?:it is|it's|I said)\s+(.+?),?\s+not\s+(.+?)(?:\s+please)?[.!?]*$",
            true,
        ),
    ] {
        let Some(caps) = Regex::new(pattern).ok()?.captures(text.trim()) else {
            continue;
        };
        let trim = |c: char| c.is_whitespace() || "\"'“”‘’.,!?".contains(c);
        let mut pair = (caps[1].trim_matches(trim), caps[2].trim_matches(trim));
        if reverse {
            pair = (pair.1, pair.0);
        }
        let usable = |s: &str| !s.is_empty() && s.chars().count() <= 120;
        if usable(pair.0) && usable(pair.1) && pair.0.to_lowercase() != pair.1.to_lowercase() {
            return Some((pair.0.to_owned(), pair.1.to_owned()));
        }
    }
    None
}

static WAKE_STUB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:(?:can|could|would) you\s+)?(?:please\s+)?(?:please|(?:can|could|would) you|note that|mark that as|write down|(?:take|make|add) a note(?: that)?)?$"
).unwrap()
});
static INLINE_NOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:(?:can|could|would) you\s+)?(?:please\s+)?(?:note that|note this:|remember that|(?:take|make|add) a note(?: that)?|add (?:an action item|a decision)(?: that)?|write down|capture this:)\s*[.:,-]?\s+(.+)$"
).unwrap()
});

fn separator(c: char) -> bool {
    c.is_whitespace() || ".,!?:;".contains(c)
}

fn correction_note(segment: &StoredSegment, previous: &[StoredSegment]) -> Option<Value> {
    let (source, target) = parse_spoken_correction(&segment.text)?;
    let rule = ow_core::term_corrections::TermCorrections::new(&[(source.clone(), target.clone())]);
    let mut ids: Vec<_> = previous
        .iter()
        .rev()
        .filter(|row| {
            row.id != segment.id
                && row.end_s <= segment.start_s
                && rule.apply(&row.text) != row.text
        })
        .take(18)
        .map(|s| &s.id)
        .collect();
    if ids.is_empty() {
        return None;
    }
    ids.reverse();
    ids.push(&segment.id);
    Some(json!({
        "op":"add_item","card":"user_notes","text":format!("Spoken correction: “{source}” → “{target}”."),
        "evidence":ids, "data":{"kind":"term_correction","selected_text":source,
            "replacement":target,"source":"voice_command","command":"fix_transcript"}
    }))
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
    for n in &effective {
        let lower = n.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        let product = match lower.as_str() {
            "rustywhisper" | "rusty whisper" => Some("RustyWhisper"),
            "openwhisper" | "open whisper" => Some("OpenWhisper"),
            _ => None,
        };
        if let Some(product) = product {
            if !display_names.iter().any(|d| d == product) {
                display_names.push(product.to_owned());
            }
        } else if !display_names.iter().any(|d| d.eq_ignore_ascii_case(&lower)) {
            display_names.push(n.trim().to_owned());
        }
    }
    let mut names = Vec::new();
    for name in &display_names {
        let lower = name.to_lowercase();
        if lower == "notetaker"
            && display_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case("note taker"))
        {
            continue;
        }
        // The earlier name still works, so the guide only lists it when it is the one configured.
        if name == "OpenWhisper" && display_names.iter().any(|n| n == "RustyWhisper") {
            continue;
        }
        let label = if name == "RustyWhisper" || name == "OpenWhisper" {
            name.clone()
        } else {
            let mut chars = lower.chars();
            let Some(c) = chars.next() else { continue };
            format!("{}{}", c.to_uppercase(), chars.as_str())
        };
        if !names.contains(&label) {
            if label == "Assistant" {
                names.insert(0, label);
            } else {
                names.push(label);
            }
        }
    }
    let primary = names.first().map_or("Assistant", String::as_str);
    let examples = [
        ("Take a note", "note that the launch is Friday."),
        ("Mark a decision", "mark that as a decision."),
        ("Add an action", "mark that as an action item."),
        ("Get a recap", "recap the decisions so far."),
        ("Change topic", "new topic, budget."),
        ("Correct a term", "replace Acme with Acme Labs."),
    ]
    .map(|(label, phrase)| json!({"label":label, "phrase":format!("{primary}, {phrase}")}));
    json!({"wake_names":display_names, "primary":primary, "names":names, "examples":examples})
}

/// Processes committed segments for wake-word voice commands using ONLY a local `FastJudge`.
pub struct VoiceCommandListener {
    store: Arc<MeetingStateStore>,
    judge: Option<Arc<dyn FastJudge>>,
    pattern: Option<Regex>,
    names: Vec<String>,
    stub: Mutex<Option<StoredSegment>>,
    recap: Option<Arc<dyn Fn(String) -> bool + Send + Sync>>,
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
            stub: Mutex::default(),
            recap: None,
        }
    }

    pub(crate) fn with_recap(mut self, recap: Arc<dyn Fn(String) -> bool + Send + Sync>) -> Self {
        self.recap = Some(recap);
        self
    }

    fn feedback(&self, phase: &str, message: &str, command: &str) -> VoiceCommandOutcome {
        let feedback = VoiceFeedback {
            phase: phase.into(),
            message: message.into(),
            command: command.into(),
        };
        self.emit_feedback(&feedback);
        VoiceCommandOutcome {
            triggered: true,
            command: command.into(),
            applied_ops: 0,
            feedback: Some(feedback),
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
        let prior = self
            .stub
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let mut command = segment.clone();
        let mut ids = vec![segment.id.clone()];
        if !mentions_assistant(&command.text, self.pattern.as_ref())
            && let Some(stub) = prior
            && stub.channel == command.channel
            && (0.0..=3.0).contains(&(command.start_s - stub.end_s))
        {
            command.text = format!(
                "{}, {}",
                stub.text.trim_end_matches(separator),
                command.text
            );
            command.start_s = stub.start_s;
            ids.insert(0, stub.id);
        }
        let segment = &command;
        let Some(wake) = self.pattern.as_ref().and_then(|p| p.find(&segment.text)) else {
            return VoiceCommandOutcome {
                triggered: false,
                command: String::new(),
                applied_ops: 0,
                feedback: None,
            };
        };
        let body = segment.text[wake.end()..].trim_start_matches(separator);
        if WAKE_STUB.is_match(body.trim_end_matches(separator)) {
            *self
                .stub
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(segment.clone());
            return self.feedback("heard", "Heard you — listening for the rest…", "");
        }
        let prefix = segment.text[..wake.start()].trim_matches(separator);
        let inline = INLINE_NOTE
            .captures(body)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim())
            .or_else(|| {
                (!matches!(
                    prefix.to_lowercase().as_str(),
                    "" | "hey" | "okay" | "ok" | "hi"
                ))
                .then_some(prefix)
            });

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

        let all_segments = self.store.last_segments(25);
        let referents: Vec<&StoredSegment> = all_segments
            .iter()
            .rev()
            .filter(|s| {
                !ids.contains(&s.id)
                    && !mentions_assistant(&s.text, self.pattern.as_ref())
                    && !s.text.trim().is_empty()
                    && s.end_s <= segment.start_s
                    && (segment.start_s - s.end_s) <= REFERENT_MAX_GAP_S
            })
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        let previous = referents
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>();
        let choice = classify(local_judge.as_ref(), &segment.text, &previous).await;

        let Some(ans) = choice else {
            return self.feedback(
                "error",
                "Could not recognize the command. Please try again.",
                "none",
            );
        };
        if ans.choice == "none" || ans.confidence < VOICE_COMMAND_CONFIDENCE {
            return self.feedback(
                "uncertain",
                "No command saved. Try saying “assistant, note that…”",
                "none",
            );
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
                let Some(note) = correction_note(segment, &all_segments) else {
                    return self.feedback(
                        "uncertain",
                        "Use a term in the recent transcript. Say “Note taker, replace X with Y.”",
                        cmd,
                    );
                };
                (
                    vec![note],
                    "Transcript correction applied. Remove the spoken correction note to undo it.",
                )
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
                let body = inline.unwrap_or(&text);
                if body.is_empty() {
                    return self.feedback("uncertain", "Say the point you want me to record.", cmd);
                }
                let mut evidence: Vec<String> = if inline.is_some() {
                    vec![]
                } else {
                    referents.iter().map(|r| r.id.clone()).collect()
                };
                evidence.extend(ids);
                let mut data =
                    json!({"source":"voice_command","command":cmd,"command_segment_id":segment.id});
                if card == "live_notes" {
                    let anchor = if inline.is_some() {
                        segment
                    } else {
                        referents.first().copied().unwrap_or(segment)
                    };
                    data["heading"] = json!("Requested note");
                    data["start_s"] = json!(anchor.start_s);
                }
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
                        "data": data
                    })],
                    msg,
                )
            }
            "recap" => {
                let working = self.feedback("working", "Preparing a recap…", cmd);
                if self
                    .recap
                    .as_ref()
                    .is_some_and(|ask| ask(segment.text.chars().take(1000).collect()))
                {
                    return working;
                }
                return self.feedback(
                    "error",
                    "Recap is unavailable while the note agent is offline.",
                    cmd,
                );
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
            return self.feedback("error", "The command could not be saved.", cmd);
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

/// A slow judgment must not hold up the audio decoder. Durable utterances use
/// one bounded queue. Provisional words come from the latest per-input slot.
pub(crate) struct LiveVoice {
    listener: Arc<VoiceCommandListener>,
    tx: tokio::sync::mpsc::Sender<StoredSegment>,
    task: tokio::task::JoinHandle<()>,
    next_after_wake: std::sync::atomic::AtomicBool,
}

impl LiveVoice {
    pub fn start(listener: VoiceCommandListener, captions: Arc<CaptionFeed>) -> Self {
        let listener = Arc::new(listener);
        let reader = listener.clone();
        let (tx, mut pending) = tokio::sync::mpsc::channel::<StoredSegment>(16);
        let mut previews = captions.subscribe();
        let task = tokio::spawn(async move {
            let mut last: [String; 2] = Default::default();
            loop {
                tokio::select! {
                    biased;
                    row = pending.recv() => {
                        let Some(row) = row else {break};
                        reader.observe(&row).await;
                    }
                    changed = previews.changed() => {
                        if changed.is_err() {break;}
                        let slots = previews.borrow_and_update().clone();
                        for (index, slot) in slots.iter().enumerate() {
                            let Some(caption) = slot else {continue};
                            if caption.committed {
                                last[index].clear();
                                continue;
                            }
                            if last[index] == caption.text {continue;}
                            last[index].clone_from(&caption.text);
                            if !mentions_assistant(&caption.text,reader.pattern.as_ref()) {continue;}
                            let Ok(judge) = require_local_judge(reader.judge.clone(),LocalJudgePurpose::VoiceCommands) else {continue};
                            captions.voice_hint("heard","Heard you — listening…","");
                            if let Some(answer) = classify(judge.as_ref(),&caption.text,&[]).await
                                && answer.choice != "none" && answer.confidence >= VOICE_COMMAND_CONFIDENCE
                                && previews.borrow()[index].as_ref() == Some(caption)
                            {
                                captions.voice_hint("recognized","Got it — waiting for the transcript…",&answer.choice);
                            }
                        }
                    }
                }
            }
        });
        Self {
            listener,
            tx,
            task,
            next_after_wake: Default::default(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.listener.enabled()
    }

    pub fn stop(&self) {
        self.task.abort();
    }

    pub async fn observe(&self, row: &StoredSegment, queued: bool) -> bool {
        if !queued {
            return self.listener.observe(row).await.triggered;
        }
        let wake = mentions_assistant(&row.text, self.listener.pattern.as_ref());
        let prior = self
            .next_after_wake
            .swap(wake, std::sync::atomic::Ordering::AcqRel);
        if !wake && !prior {
            return false;
        }
        if let Err(tokio::sync::mpsc::error::TrySendError::Full(_)) = self.tx.try_send(row.clone())
        {
            self.listener.feedback(
                "error",
                "Voice commands are busy. Please repeat that shortly.",
                "",
            );
        }
        wake || prior
    }
}

impl Drop for LiveVoice {
    fn drop(&mut self) {
        self.stop();
    }
}
