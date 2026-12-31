//! Meeting agent tool schemas, request-scoped tool policy, evidence tracking/repair,
//! and strict revoked-agent read denial (`a29-revoked-agent-reads`).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::state::{
    ActorType, CARD_KEYS, MeetingStateStore, RESOLVE_CONFIDENCE, SUGGEST_CONFIDENCE,
};

/// Canonical names of the exact 5 meeting tools offered to the native and installed agents.
pub const MEETING_TOOL_NAMES: &[&str] = &[
    "patch_state",
    "ask_question",
    "resolve_question",
    "search_past_meetings",
    "search_context_files",
];

/// Exact refusal text returned to a revoked/canceled agent attempting read tools
/// (`docs/port/differences.md` `a29-revoked-agent-reads`).
pub const REVOKED_AGENT_SOURCES_MESSAGE: &str =
    "This meeting agent no longer has access to meeting sources.";

/// Exact refusal text returned when a request's tool authority has been revoked.
pub const REQUEST_INACTIVE_MESSAGE: &str = "Meeting request is no longer active";

/// Result of executing one meeting agent tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub ok: bool,
    pub tool_name: String,
    pub payload: Value,
}

/// Build the OpenAI/Chat-Completions function tool definitions for the exact 5 meeting tools.
#[must_use]
pub fn meeting_function_tools() -> Vec<Value> {
    let agent_cards: Vec<&str> = CARD_KEYS
        .iter()
        .copied()
        .filter(|&k| k != "user_notes")
        .collect();
    let evidence_schema = json!({
        "type": "array",
        "items": { "type": "string" },
        "description": "Supporting transcript segment ids (sg_...), copied exactly.",
        "minItems": 1
    });

    vec![
        json!({
            "type": "function",
            "function": {
                "name": "patch_state",
                "description": "Apply one or more state-patch operations to the meeting dashboard. Each op is validated independently; rejected ops return a reason.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "ops": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "op": {
                                        "type": "string",
                                        "enum": [
                                            "add_item", "update_item", "remove_item",
                                            "set_topic", "set_rolling_summary",
                                            "upsert_participant", "suggest_participant_name",
                                            "revise_segment_text"
                                        ]
                                    },
                                    "card": { "type": "string", "enum": agent_cards },
                                    "id": { "type": "string" },
                                    "base_revision": { "type": "integer" },
                                    "text": { "type": "string" },
                                    "set": { "type": "object" },
                                    "data": { "type": "object" },
                                    "display_name": { "type": "string" },
                                    "participant_id": { "type": "string" },
                                    "segment_id": { "type": "string" },
                                    "kind": { "type": "string", "enum": ["others_cluster"] },
                                    "evidence": evidence_schema
                                },
                                "required": ["op", "evidence"]
                            }
                        }
                    },
                    "required": ["ops"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "ask_question",
                "description": "Add a question to the quiet inbox. Use sparingly; only decision-relevant, thought-provoking questions.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "description": "The question." },
                        "evidence": evidence_schema
                    },
                    "required": ["text", "evidence"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "resolve_question",
                "description": format!(
                    "Answer an open inbox question from meeting audio. Confidence >= {RESOLVE_CONFIDENCE} resolves it; {SUGGEST_CONFIDENCE}-{RESOLVE_CONFIDENCE} stores a greyed suggestion; lower is rejected."
                ),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "question_id": { "type": "string" },
                        "answer_text": { "type": "string" },
                        "confidence": { "type": "number", "minimum": 0, "maximum": 1 },
                        "evidence": evidence_schema
                    },
                    "required": ["question_id", "answer_text", "confidence", "evidence"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_past_meetings",
                "description": "Search earlier RustyWhisper meetings for names, decisions, or phrasing. Read-only. Never copy past:... refs into evidence.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "meeting_id": { "type": "string" },
                        "limit": { "type": "integer" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_context_files",
                "description": "Search the user's local knowledge folder for reference context. Read-only. Never copy file:... refs into evidence.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "relative_path": { "type": "string" },
                        "limit": { "type": "integer" }
                    }
                }
            }
        }),
    ]
}

/// Capability-probe `noop` tool definition (`A26-31`).
#[must_use]
pub fn noop_function_tool() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "noop",
            "description": "No-op capability probe. Call with no arguments.",
            "parameters": { "type": "object", "properties": {} }
        }
    })
}

/// Meeting tools formatted in MCP `tools/list` shape (`name`, `description`, `inputSchema`).
#[must_use]
pub fn mcp_meeting_tool_definitions() -> Vec<Value> {
    meeting_function_tools()
        .into_iter()
        .filter_map(|t| {
            let f = t.get("function")?;
            Some(json!({
                "name": f.get("name")?,
                "description": f.get("description")?,
                "inputSchema": f.get("parameters")?,
            }))
        })
        .collect()
}

/// Strip invalid/foreign evidence references (`past:...`, `file:...`, or unknown IDs) and
/// repair unambiguous truncated prefixes or 1-char typos against `valid_segment_ids`
/// (`meeting.agent.tool_policy.py` `repair_evidence`).
#[must_use]
pub fn sanitize_evidence_ids(raw: &[String], valid_segment_ids: &HashSet<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in raw {
        let trimmed = id.trim();
        if trimmed.is_empty() || trimmed.starts_with("past:") || trimmed.starts_with("file:") {
            continue;
        }
        let resolved: Option<&str> = if valid_segment_ids.contains(trimmed) {
            Some(trimmed)
        } else {
            repair_single_segment_id(trimmed, valid_segment_ids)
        };
        if let Some(valid) = resolved
            && seen.insert(valid.to_owned())
        {
            out.push(valid.to_owned());
        }
    }
    out
}

fn repair_single_segment_id<'a>(
    candidate: &str,
    valid_ids: &'a HashSet<String>,
) -> Option<&'a str> {
    if !candidate.starts_with("sg_") || candidate.len() < 10 {
        return None;
    }
    // 1. Unambiguous prefix match (e.g. truncated segment ID).
    let prefix_hits: Vec<&str> = valid_ids
        .iter()
        .filter(|id| id.starts_with(candidate))
        .map(String::as_str)
        .collect();
    if prefix_hits.len() == 1 {
        return Some(prefix_hits[0]);
    }
    // 2. Unambiguous 1-char substitution match of equal length.
    let typo_hits: Vec<&str> = valid_ids
        .iter()
        .filter(|id| {
            id.len() == candidate.len()
                && id
                    .bytes()
                    .zip(candidate.bytes())
                    .filter(|(a, b)| a != b)
                    .count()
                    == 1
        })
        .map(String::as_str)
        .collect();
    if typo_hits.len() == 1 {
        return Some(typo_hits[0]);
    }
    None
}

fn parse_tool_limit(val: Option<&Value>, default_limit: usize) -> usize {
    let Some(v) = val else {
        return default_limit;
    };
    let parsed: Option<i64> = match v {
        Value::Bool(_) => None,
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    match parsed {
        Some(n) => n.clamp(1, 20) as usize,
        None => default_limit,
    }
}

/// Injectable provider answering read-only context queries (`search_past_meetings` & `search_context_files`).
pub trait ReadSourceProvider: Send + Sync {
    /// The store supplies this ID independently of the agent's search arguments.
    /// Sources shared between sessions must exclude it from both search and direct reads.
    fn search_past_meetings_for(
        &self,
        _current_meeting_id: &str,
        query: &str,
        meeting_id: Option<&str>,
        limit: usize,
    ) -> Value {
        self.search_past_meetings(query, meeting_id, limit)
    }

    /// A report's reader may already be bound to a specific meeting.
    fn search_past_meetings(
        &self,
        _query: &str,
        _meeting_id: Option<&str>,
        _limit: usize,
    ) -> Value {
        json!({
            "ok": true,
            "disabled": true,
            "hits": [],
            "text": "Past meeting recall is turned off in Settings."
        })
    }

    fn search_context_files(&self, query: &str, relative_path: Option<&str>, limit: usize)
    -> Value;
}

/// Default read-source provider reporting both recall and knowledge folder disabled.
#[derive(Debug, Default)]
pub struct DisabledReadSources;

impl ReadSourceProvider for DisabledReadSources {
    fn search_context_files(
        &self,
        _query: &str,
        _relative_path: Option<&str>,
        _limit: usize,
    ) -> Value {
        json!({
            "ok": true,
            "disabled": true,
            "hits": [],
            "text": "Knowledge folder is turned off in Settings."
        })
    }
}

/// Trait implemented by tool hosts handling tool calls from [`super::NativeAgentCore`] or MCP.
pub trait MeetingToolHost: Send + Sync {
    /// Returns `true` while this agent pass is still authorized to read sources and apply writes.
    fn writes_allowed(&self) -> bool;

    /// Revoke all future reads and writes for this host (`a29-revoked-agent-reads`).
    fn revoke(&self);

    /// Execute one tool invocation by name and JSON arguments.
    fn execute_tool(&self, name: &str, arguments: &Value) -> ToolCallResult;
}

/// Production tool host bridging the native agent loop to [`MeetingStateStore`] and
/// [`ReadSourceProvider`], enforcing request-scoped authority, evidence repair, and
/// `a29-revoked-agent-reads`.
pub struct StoreToolHost {
    store: Arc<MeetingStateStore>,
    actor_id: String,
    allowed: AtomicBool,
    sources: Arc<dyn ReadSourceProvider>,
    pass: &'static str,
    applied: AtomicUsize,
    rejected: AtomicUsize,
}

impl StoreToolHost {
    #[must_use]
    pub fn new(
        store: Arc<MeetingStateStore>,
        actor_id: impl Into<String>,
        sources: Arc<dyn ReadSourceProvider>,
    ) -> Self {
        Self {
            store,
            actor_id: actor_id.into(),
            allowed: AtomicBool::new(true),
            sources,
            pass: "cards",
            applied: AtomicUsize::new(0),
            rejected: AtomicUsize::new(0),
        }
    }

    pub(crate) fn for_pass(mut self, pass: &'static str) -> Self {
        self.pass = pass;
        self
    }

    pub(crate) fn op_counts(&self) -> (usize, usize) {
        (
            self.applied.load(Ordering::Relaxed),
            self.rejected.load(Ordering::Relaxed),
        )
    }

    fn valid_segment_ids(&self) -> HashSet<String> {
        self.store.segments().into_iter().map(|s| s.id).collect()
    }

    fn repair_op_evidence(&self, op: &Value, valid_ids: &HashSet<String>) -> Value {
        let Some(mut obj) = op.as_object().cloned() else {
            return op.clone();
        };
        if let Some(ev_arr) = obj.get("evidence").and_then(Value::as_array) {
            let raw: Vec<String> = ev_arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let repaired = sanitize_evidence_ids(&raw, valid_ids);
            obj.insert(
                "evidence".to_owned(),
                Value::Array(repaired.into_iter().map(Value::String).collect()),
            );
        }
        Value::Object(obj)
    }
}

impl MeetingToolHost for StoreToolHost {
    fn writes_allowed(&self) -> bool {
        self.allowed.load(Ordering::Acquire)
    }

    fn revoke(&self) {
        self.allowed.store(false, Ordering::Release);
    }

    fn execute_tool(&self, name: &str, arguments: &Value) -> ToolCallResult {
        if name == "noop" {
            return ToolCallResult {
                ok: true,
                tool_name: "noop".to_owned(),
                payload: json!({ "ok": true }),
            };
        }

        // Enforce `a29-revoked-agent-reads`: once writes_allowed() is false, BOTH read
        // sources and write mutations are immediately refused.
        if !self.writes_allowed() {
            if matches!(name, "search_past_meetings" | "search_context_files") {
                return ToolCallResult {
                    ok: false,
                    tool_name: name.to_owned(),
                    payload: json!({
                        "ok": false,
                        "disabled": true,
                        "hits": [],
                        "text": REVOKED_AGENT_SOURCES_MESSAGE,
                    }),
                };
            }
            return ToolCallResult {
                ok: false,
                tool_name: name.to_owned(),
                payload: json!({
                    "ok": false,
                    "error": REQUEST_INACTIVE_MESSAGE,
                }),
            };
        }

        if matches!(name, "ask_question" | "resolve_question")
            && matches!(self.pass, "notes" | "polish")
        {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            return ToolCallResult {
                ok: false,
                tool_name: name.to_owned(),
                payload: json!({"ok":false, "reason": format!("{}_only", self.pass)}),
            };
        }

        let valid_ids = self.valid_segment_ids();

        match name {
            "patch_state" => {
                let Some(ops_arr) = arguments.get("ops").and_then(Value::as_array) else {
                    return ToolCallResult {
                        ok: false,
                        tool_name: name.to_owned(),
                        payload: json!({ "ok": false, "error": "ops must be an array" }),
                    };
                };
                let results = if matches!(self.pass, "notes" | "polish") {
                    match super::external::apply_external_ops(
                        &self.store,
                        &self.actor_id,
                        self.pass,
                        ops_arr,
                    ) {
                        Ok(results) => results,
                        Err(err) => {
                            self.rejected.fetch_add(ops_arr.len(), Ordering::Relaxed);
                            return ToolCallResult {
                                ok: false,
                                tool_name: name.to_owned(),
                                payload: json!({"ok":false,"error":err.to_string()}),
                            };
                        }
                    }
                } else {
                    let repaired_ops: Vec<Value> = ops_arr
                        .iter()
                        .map(|op| self.repair_op_evidence(op, &valid_ids))
                        .collect();
                    self.store
                        .apply(ActorType::Agent, Some(&self.actor_id), &repaired_ops)
                };
                let applied = results.iter().filter(|r| r.ok).count();
                let rejected = results.len().saturating_sub(applied);
                self.applied.fetch_add(applied, Ordering::Relaxed);
                self.rejected.fetch_add(rejected, Ordering::Relaxed);
                ToolCallResult {
                    ok: true,
                    tool_name: name.to_owned(),
                    payload: json!({
                        "ok": true,
                        "applied": applied,
                        "rejected": rejected,
                        "results": results,
                    }),
                }
            }
            "ask_question" | "resolve_question" => {
                let mut op = Map::new();
                op.insert("op".to_owned(), Value::String(name.to_owned()));
                for field in [
                    "text",
                    "question_id",
                    "answer_text",
                    "confidence",
                    "evidence",
                ] {
                    if let Some(v) = arguments.get(field) {
                        op.insert(field.to_owned(), v.clone());
                    }
                }
                let repaired = self.repair_op_evidence(&Value::Object(op), &valid_ids);
                let res = self
                    .store
                    .apply(ActorType::Agent, Some(&self.actor_id), &[repaired]);
                let ok = res.first().is_some_and(|r| r.ok);
                if ok {
                    self.applied.fetch_add(1, Ordering::Relaxed);
                } else {
                    self.rejected.fetch_add(1, Ordering::Relaxed);
                }
                ToolCallResult {
                    ok,
                    tool_name: name.to_owned(),
                    payload: json!({ "ok": ok, "result": res.first() }),
                }
            }
            "search_past_meetings" => {
                let query = arguments.get("query").and_then(Value::as_str).unwrap_or("");
                let meeting_id = arguments
                    .get("meeting_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let limit = parse_tool_limit(arguments.get("limit"), 10);
                let payload = self.sources.search_past_meetings_for(
                    &self.store.snapshot().meeting_id,
                    query,
                    meeting_id,
                    limit,
                );
                let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(true);
                ToolCallResult {
                    ok,
                    tool_name: name.to_owned(),
                    payload,
                }
            }
            "search_context_files" => {
                let query = arguments.get("query").and_then(Value::as_str).unwrap_or("");
                let rel = arguments
                    .get("relative_path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let limit = parse_tool_limit(arguments.get("limit"), 10);
                let payload = self.sources.search_context_files(query, rel, limit);
                let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(true);
                ToolCallResult {
                    ok,
                    tool_name: name.to_owned(),
                    payload,
                }
            }
            other => ToolCallResult {
                ok: false,
                tool_name: other.to_owned(),
                payload: json!({
                    "ok": false,
                    "error": format!("Unknown meeting tool: {other}"),
                }),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{MeetingState, StoredSegment};

    #[test]
    fn questions_count_as_writes_but_missing_speech_and_human_corrections_are_refused() {
        let store = Arc::new(MeetingStateStore::new(MeetingState::new("m", "Demo"), None));
        let host = StoreToolHost::new(store.clone(), "assistant", Arc::new(DisabledReadSources));
        let ask = json!({"text":"When?", "evidence":["sg_1"]});
        assert!(!host.execute_tool("ask_question", &ask).ok);
        store
            .append_segments(vec![StoredSegment {
                id: "sg_1".into(),
                channel: "mic".into(),
                seq: 1,
                text: "When? Friday.".into(),
                start_s: 0.,
                end_s: 2.,
                speaker_label: None,
                speaker_participant_id: None,
                speaker_source: "channel".into(),
                speaker_pinned: false,
            }])
            .unwrap();
        let asked = host.execute_tool("ask_question", &ask);
        assert!(asked.ok);
        let answer = json!({"question_id":asked.payload["result"]["target_id"],
            "answer_text":"Friday", "confidence":0.95, "evidence":["sg_1"]});
        assert!(host.execute_tool("resolve_question", &answer).ok);
        let edits =
            json!({"ops":[{"op":"add_term_correction","heard":"Friday","replacement":"Tuesday"}]});
        assert_eq!(
            host.execute_tool("patch_state", &edits).payload["rejected"],
            1
        );
        assert_eq!(host.op_counts(), (2, 2));
        assert_eq!(store.segments()[0].text, "When? Friday.");
    }
}
