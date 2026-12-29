//! Multi-protocol LLM wire request builders, non-streaming parsers, and SSE stream accumulators
//! for Chat Completions, Responses API, Anthropic Messages, and Google `generateContent`.
//!
//! Ensures streaming and non-streaming turns produce identical [`TextResult`] structures,
//! preserving opaque provider reasoning replay fields (`_responses`, `_anthropic`, `_google`,
//! `reasoning_content`, `reasoning`, `reasoning_details`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::{AiError, AiResult, CancelToken};
use crate::llm::catalog::TextModelSpec;
use crate::llm::errors::{
    STREAM_FAILED_ERROR, STREAM_MALFORMED_ERROR, error_type_status, provider_error_message_json,
};
use crate::llm::profiles::{LlmProtocol, TextLlmProfile, provider_headers};
use crate::llm::sse::SseEvent;

/// Function name and serialized JSON arguments for a tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFunction {
    pub name: String,
    pub arguments: String,
}

/// One tool invocation returned by an LLM turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub function: ToolFunction,
}

/// Normalized token usage accounting across all four protocols.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LlmUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    #[serde(default)]
    pub requests: u64,
}

impl LlmUsage {
    /// Merge another turn's usage into this cumulative counter (`a27-pass-usage-summed`).
    pub fn merge(&mut self, other: &Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(other.completion_tokens);
        self.total_tokens = self.total_tokens.saturating_add(other.total_tokens);
        self.requests = self.requests.saturating_add(other.requests.max(1));
    }

    /// Normalize usage JSON from Chat, Responses, Anthropic, or Google replies.
    #[must_use]
    pub fn from_json(raw: &Value) -> Option<Self> {
        let obj = raw.as_object()?;
        let prompt = obj
            .get("prompt_tokens")
            .or_else(|| obj.get("input_tokens"))
            .or_else(|| obj.get("promptTokenCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let completion = obj
            .get("completion_tokens")
            .or_else(|| obj.get("output_tokens"))
            .or_else(|| obj.get("candidatesTokenCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total = obj
            .get("total_tokens")
            .or_else(|| obj.get("totalTokenCount"))
            .and_then(Value::as_u64)
            .unwrap_or_else(|| prompt.saturating_add(completion));
        if prompt == 0 && completion == 0 && total == 0 {
            return None;
        }
        Some(Self {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: total,
            requests: 1,
        })
    }
}

/// Stream delta event kinds matching `pi-ai`'s AssistantMessageEvent vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamDelta {
    ThinkingStart,
    ThinkingDelta,
    ThinkingEnd,
    TextDelta,
    ToolCallStart,
    ToolCallDelta,
    ToolCallEnd,
}

impl StreamDelta {
    /// Canonical event name (`"thinking_start"` .. `"toolcall_end"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ThinkingStart => "thinking_start",
            Self::ThinkingDelta => "thinking_delta",
            Self::ThinkingEnd => "thinking_end",
            Self::TextDelta => "text_delta",
            Self::ToolCallStart => "toolcall_start",
            Self::ToolCallDelta => "toolcall_delta",
            Self::ToolCallEnd => "toolcall_end",
        }
    }
}

/// One incremental delta emitted during a streaming LLM turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamEvent {
    pub kind: StreamDelta,
    pub text: String,
    pub tool_call_id: String,
    pub tool_name: String,
}

impl StreamEvent {
    #[must_use]
    pub fn thinking_start() -> Self {
        Self {
            kind: StreamDelta::ThinkingStart,
            text: String::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
        }
    }

    #[must_use]
    pub fn thinking_delta(text: impl Into<String>) -> Self {
        Self {
            kind: StreamDelta::ThinkingDelta,
            text: text.into(),
            tool_call_id: String::new(),
            tool_name: String::new(),
        }
    }

    #[must_use]
    pub fn thinking_end() -> Self {
        Self {
            kind: StreamDelta::ThinkingEnd,
            text: String::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
        }
    }

    #[must_use]
    pub fn text_delta(text: impl Into<String>) -> Self {
        Self {
            kind: StreamDelta::TextDelta,
            text: text.into(),
            tool_call_id: String::new(),
            tool_name: String::new(),
        }
    }

    #[must_use]
    pub fn tool_call_start(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            kind: StreamDelta::ToolCallStart,
            text: String::new(),
            tool_call_id: id.into(),
            tool_name: name.into(),
        }
    }

    #[must_use]
    pub fn tool_call_delta(
        args_fragment: impl Into<String>,
        id: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            kind: StreamDelta::ToolCallDelta,
            text: args_fragment.into(),
            tool_call_id: id.into(),
            tool_name: name.into(),
        }
    }

    #[must_use]
    pub fn tool_call_end(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            kind: StreamDelta::ToolCallEnd,
            text: String::new(),
            tool_call_id: id.into(),
            tool_name: name.into(),
        }
    }
}

/// Request parameters for a single LLM generation turn.
#[derive(Debug, Clone)]
pub struct GenerateRequest {
    pub model: String,
    /// OpenAI-style conversation messages (`{role, content, ...}`), supporting opaque
    /// assistant replay keys (`_responses`, `_anthropic`, `_google`, `reasoning_content`, etc.).
    pub messages: Vec<Value>,
    /// Optional OpenAI-style function tool definitions.
    pub tools: Option<Vec<Value>>,
    pub cancel: CancelToken,
    pub session_id: Option<String>,
    pub reasoning_level: Option<String>,
    /// Extra wire options (`temperature`, `max_tokens`, `response_format`, `reasoning_effort`,
    /// `extra_body`, `extra_headers`, `timeout_s`).
    pub options: Value,
}

impl GenerateRequest {
    /// Construct a simple system + user prompt request.
    #[must_use]
    pub fn simple(model: impl Into<String>, system: &str, user: &str) -> Self {
        let mut messages = Vec::new();
        if !system.is_empty() {
            messages.push(json!({ "role": "system", "content": system }));
        }
        messages.push(json!({ "role": "user", "content": user }));
        Self {
            model: model.into(),
            messages,
            tools: None,
            cancel: CancelToken::new(),
            session_id: None,
            reasoning_level: None,
            options: Value::Object(Map::new()),
        }
    }
}

/// Result of one generation turn (streaming or non-streaming).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextResult {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    /// Assistant message ready to replay verbatim on the next tool round.
    pub assistant_message: Value,
    pub usage: Option<LlmUsage>,
    pub finish_reason: String,
}

/// Options controlling streaming turn semantics.
#[derive(Debug, Clone, Copy, Default)]
pub struct StreamOptions {
    /// When `true`, an output-limit cutoff (`length` / `max_tokens` / `MAX_TOKENS`) settles as a
    /// normal result with `finish_reason = "length"` instead of raising an incomplete-output error.
    pub settle_length_stop: bool,
}

/// Prepared HTTP wire request produced by [`build_wire_request`].
#[derive(Debug, Clone)]
pub struct WireRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
    pub protocol: LlmProtocol,
    pub timeout_s: Option<f64>,
}

fn percent_encode_model_id(model: &str) -> String {
    let mut out = String::with_capacity(model.len());
    for b in model.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Build the exact HTTP request (URL, auth headers, attribution headers, JSON body) for a
/// generation turn according to `spec.protocol`.
pub fn build_wire_request(
    profile: &TextLlmProfile,
    spec: &TextModelSpec,
    api_key: &str,
    request: &GenerateRequest,
    stream: bool,
) -> AiResult<WireRequest> {
    if request.tools.as_ref().is_some_and(|t| !t.is_empty()) && !spec.tools {
        return Err(AiError::Generation(
            "This model does not support tool calls.".to_owned(),
        ));
    }

    let base = profile.effective_base_url().trim_end_matches('/');
    let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    headers.extend(provider_headers(profile, request.session_id.as_deref()));

    // Merge user extra_headers if provided.
    if let Some(extra) = request
        .options
        .get("extra_headers")
        .and_then(Value::as_object)
    {
        for (k, v) in extra {
            if let Some(vs) = v.as_str() {
                headers.push((k.clone(), vs.to_owned()));
            }
        }
    }

    let timeout_s = request
        .options
        .get("timeout")
        .or_else(|| request.options.get("timeout_s"))
        .and_then(Value::as_f64);

    match spec.protocol {
        LlmProtocol::Chat => {
            if !api_key.is_empty() {
                headers.push(("Authorization".to_owned(), format!("Bearer {api_key}")));
            }
            let sanitized_messages: Vec<Value> = request
                .messages
                .iter()
                .map(|m| {
                    if let Some(obj) = m.as_object() {
                        let cleaned: Map<String, Value> = obj
                            .iter()
                            .filter(|(k, _)| !k.starts_with('_'))
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect();
                        Value::Object(cleaned)
                    } else {
                        m.clone()
                    }
                })
                .collect();
            let mut body = Map::new();
            body.insert("model".to_owned(), Value::String(request.model.clone()));
            body.insert("messages".to_owned(), Value::Array(sanitized_messages));
            if let Some(tools) = &request.tools
                && !tools.is_empty()
            {
                body.insert("tools".to_owned(), Value::Array(tools.clone()));
            }
            copy_chat_options(&request.options, &mut body);
            if matches!(
                profile.kind.as_str(),
                "opencode_go" | "opencode_zen" | "groq"
            ) {
                body.remove("temperature");
                body.remove("reasoning_effort");
                body.entry("max_tokens")
                    .or_insert_with(|| json!(spec.max_output_tokens));
            }
            if let Some(level) = wire_effort(request, spec) {
                if spec.reasoning_format == crate::llm::catalog::ReasoningFormat::DeepSeek {
                    body.insert("thinking".to_owned(), json!({ "type": "enabled" }));
                    if level == "high" || level == "max" {
                        body.insert("reasoning_effort".to_owned(), json!(level));
                    }
                    body.remove("temperature");
                } else if profile.kind == "openrouter" {
                    body.insert("reasoning".to_owned(), json!({ "effort": level }));
                    if level != "none" {
                        body.remove("temperature");
                    }
                } else if spec.reasoning_format == crate::llm::catalog::ReasoningFormat::OpenAi {
                    if level != "none" {
                        body.remove("temperature");
                    }
                    body.insert("reasoning_effort".to_owned(), json!(level));
                }
            }
            if stream {
                body.insert("stream".to_owned(), Value::Bool(true));
                body.insert(
                    "stream_options".to_owned(),
                    json!({ "include_usage": true }),
                );
            }
            Ok(WireRequest {
                method: "POST".to_owned(),
                url: format!("{base}/chat/completions"),
                headers,
                body: Value::Object(body),
                protocol: LlmProtocol::Chat,
                timeout_s,
            })
        }
        LlmProtocol::Responses => {
            if !api_key.is_empty() {
                headers.push(("Authorization".to_owned(), format!("Bearer {api_key}")));
            }
            let mut body = build_responses_body(request, spec, stream);
            if let Some(extra) = request.options.get("extra_body").and_then(Value::as_object) {
                for (k, v) in extra {
                    body.insert(k.clone(), v.clone());
                }
            }
            Ok(WireRequest {
                method: "POST".to_owned(),
                url: format!("{base}/responses"),
                headers,
                body: Value::Object(body),
                protocol: LlmProtocol::Responses,
                timeout_s,
            })
        }
        LlmProtocol::Anthropic => {
            if !api_key.is_empty()
                && matches!(profile.kind.as_str(), "opencode_go" | "opencode_zen")
            {
                headers.push(("Authorization".to_owned(), format!("Bearer {api_key}")));
            } else if !api_key.is_empty() {
                headers.push(("x-api-key".to_owned(), api_key.to_owned()));
            }
            headers.push(("anthropic-version".to_owned(), "2023-06-01".to_owned()));
            let body = build_anthropic_body(request, spec, stream);
            Ok(WireRequest {
                method: "POST".to_owned(),
                url: format!("{base}/messages"),
                headers,
                body: Value::Object(body),
                protocol: LlmProtocol::Anthropic,
                timeout_s,
            })
        }
        LlmProtocol::Google => {
            if !api_key.is_empty() && profile.kind == "opencode_zen" {
                headers.push(("Authorization".to_owned(), format!("Bearer {api_key}")));
            } else if !api_key.is_empty() {
                headers.push(("x-goog-api-key".to_owned(), api_key.to_owned()));
            }
            let encoded_model = percent_encode_model_id(&request.model);
            let url = if stream {
                format!("{base}/models/{encoded_model}:streamGenerateContent?alt=sse")
            } else {
                format!("{base}/models/{encoded_model}:generateContent")
            };
            let body = build_google_body(request, spec);
            Ok(WireRequest {
                method: "POST".to_owned(),
                url,
                headers,
                body: Value::Object(body),
                protocol: LlmProtocol::Google,
                timeout_s,
            })
        }
    }
}

fn copy_chat_options(options: &Value, body: &mut Map<String, Value>) {
    let Some(obj) = options.as_object() else {
        return;
    };
    for (k, v) in obj {
        match k.as_str() {
            "timeout" | "timeout_s" | "extra_headers" => {}
            "extra_body" => {
                if let Some(extra) = v.as_object() {
                    for (ek, ev) in extra {
                        body.insert(ek.clone(), ev.clone());
                    }
                }
            }
            _ => {
                body.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Explicit overrides take precedence over the shared level, including a
/// provider's wire value for Off (omitting effort can enable thinking).
fn wire_effort<'a>(request: &'a GenerateRequest, spec: &'a TextModelSpec) -> Option<&'a str> {
    let raw = request
        .reasoning_level
        .as_deref()
        .or_else(|| request.options.get("reasoning_effort")?.as_str())?;
    let level = match spec
        .thinking_levels
        .as_ref()
        .and_then(|levels| levels.get(raw))
    {
        Some(Value::Null) => return None,
        Some(Value::String(wire)) => wire,
        _ => raw,
    };
    (!level.is_empty() && level != "off").then_some(level)
}

fn build_responses_body(
    request: &GenerateRequest,
    spec: &TextModelSpec,
    stream: bool,
) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("model".to_owned(), Value::String(request.model.clone()));
    body.insert("store".to_owned(), Value::Bool(false));

    let mut instructions = Vec::new();
    let mut input_items = Vec::new();

    for msg in &request.messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "system" || role == "developer" {
            if let Some(text) = msg.get("content").and_then(Value::as_str)
                && !text.is_empty()
            {
                instructions.push(text.to_owned());
            }
        } else if role == "assistant" {
            if let Some(opaque) = msg.get("_responses").and_then(Value::as_array) {
                input_items.extend(opaque.iter().cloned());
            } else if let Some(text) = msg.get("content").and_then(Value::as_str) {
                input_items.push(json!({
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": text }]
                }));
            }
        } else if role == "tool" {
            let call_id = msg
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let output = msg.get("content").and_then(Value::as_str).unwrap_or("");
            input_items.push(json!({
                "type": "function_call_output",
                "call_id": call_id,
                "output": output,
            }));
        } else {
            let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
            input_items.push(json!({
                "role": "user",
                "content": [{ "type": "input_text", "text": content }]
            }));
        }
    }

    if !instructions.is_empty() {
        body.insert(
            "instructions".to_owned(),
            Value::String(instructions.join("\n\n")),
        );
    }
    body.insert("input".to_owned(), Value::Array(input_items));

    if let Some(tools) = &request.tools
        && !tools.is_empty()
    {
        let converted: Vec<Value> = tools
            .iter()
            .map(|t| {
                if let Some(func) = t.get("function").and_then(Value::as_object) {
                    let mut item = Map::new();
                    item.insert("type".to_owned(), Value::String("function".to_owned()));
                    if let Some(name) = func.get("name") {
                        item.insert("name".to_owned(), name.clone());
                    }
                    if let Some(desc) = func.get("description") {
                        item.insert("description".to_owned(), desc.clone());
                    }
                    if let Some(params) = func.get("parameters") {
                        item.insert("parameters".to_owned(), params.clone());
                    }
                    Value::Object(item)
                } else {
                    t.clone()
                }
            })
            .collect();
        body.insert("tools".to_owned(), Value::Array(converted));
    }

    let max_tokens = request
        .options
        .get("max_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(spec.max_output_tokens);
    body.insert("max_output_tokens".to_owned(), json!(max_tokens));
    if let Some(rf) = request
        .options
        .get("response_format")
        .and_then(Value::as_object)
        && rf.get("type").and_then(Value::as_str) == Some("json_object")
    {
        body.insert(
            "text".to_owned(),
            json!({ "format": { "type": "json_object" } }),
        );
    }

    let effort = wire_effort(request, spec);

    if spec.reasoning || effort.is_some() {
        body.insert("include".to_owned(), json!(["reasoning.encrypted_content"]));
        if let Some(level) = effort {
            body.insert("reasoning".to_owned(), json!({ "effort": level }));
        }
    } else if let Some(temp) = request.options.get("temperature") {
        body.insert("temperature".to_owned(), temp.clone());
    }

    if stream {
        body.insert("stream".to_owned(), Value::Bool(true));
    }
    body
}

fn push_anthropic_message(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if let Some(last) = messages.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
    {
        let existing_blocks = match last.get("content") {
            Some(Value::Array(arr)) => arr.clone(),
            Some(Value::String(s)) => vec![json!({ "type": "text", "text": s })],
            _ => Vec::new(),
        };
        let mut merged = existing_blocks;
        merged.extend(blocks);
        if let Some(obj) = last.as_object_mut() {
            obj.insert("content".to_owned(), Value::Array(merged));
        }
        return;
    }
    messages.push(json!({ "role": role, "content": blocks }));
}

fn build_anthropic_body(
    request: &GenerateRequest,
    spec: &TextModelSpec,
    stream: bool,
) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("model".to_owned(), Value::String(request.model.clone()));
    let max_tokens = request
        .options
        .get("max_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(spec.max_output_tokens.max(1024));
    body.insert("max_tokens".to_owned(), json!(max_tokens));

    let mut system_parts = Vec::new();
    let mut messages = Vec::new();

    for msg in &request.messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "system" || role == "developer" {
            if let Some(s) = msg.get("content").and_then(Value::as_str)
                && !s.is_empty()
            {
                system_parts.push(s.to_owned());
            }
        } else if role == "assistant" {
            if let Some(opaque) = msg.get("_anthropic").and_then(Value::as_array) {
                push_anthropic_message(&mut messages, "assistant", opaque.clone());
            } else {
                let text = msg.get("content").and_then(Value::as_str).unwrap_or("");
                push_anthropic_message(
                    &mut messages,
                    "assistant",
                    vec![json!({ "type": "text", "text": text })],
                );
            }
        } else if role == "tool" {
            let tool_use_id = msg
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
            push_anthropic_message(
                &mut messages,
                "user",
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": tool_use_id,
                    "content": content,
                })],
            );
        } else {
            let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
            if messages
                .last()
                .and_then(|m| m.get("role"))
                .and_then(Value::as_str)
                == Some("user")
            {
                push_anthropic_message(
                    &mut messages,
                    "user",
                    vec![json!({ "type": "text", "text": content })],
                );
            } else {
                messages.push(json!({ "role": "user", "content": content }));
            }
        }
    }

    if !system_parts.is_empty() {
        body.insert(
            "system".to_owned(),
            Value::String(system_parts.join("\n\n")),
        );
    }
    body.insert("messages".to_owned(), Value::Array(messages));

    if let Some(tools) = &request.tools
        && !tools.is_empty()
    {
        let converted: Vec<Value> = tools
                .iter()
                .map(|t| {
                    if let Some(func) = t.get("function").and_then(Value::as_object) {
                        json!({
                            "name": func.get("name").cloned().unwrap_or(Value::String(String::new())),
                            "description": func.get("description").cloned().unwrap_or(Value::String(String::new())),
                            "input_schema": func.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                        })
                    } else {
                        t.clone()
                    }
                })
                .collect();
        body.insert("tools".to_owned(), Value::Array(converted));
    }

    if let Some(temp) = request.options.get("temperature") {
        body.insert("temperature".to_owned(), temp.clone());
    }
    if stream {
        body.insert("stream".to_owned(), Value::Bool(true));
    }
    body
}

fn build_google_body(request: &GenerateRequest, _spec: &TextModelSpec) -> Map<String, Value> {
    let mut body = Map::new();
    let mut system_parts = Vec::new();
    let mut contents = Vec::new();

    for msg in &request.messages {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "system" || role == "developer" {
            if let Some(s) = msg.get("content").and_then(Value::as_str)
                && !s.is_empty()
            {
                system_parts.push(json!({ "text": s }));
            }
        } else if role == "assistant" {
            if let Some(opaque) = msg.get("_google") {
                contents.push(json!({ "role": "model", "parts": opaque }));
            } else {
                let text = msg.get("content").and_then(Value::as_str).unwrap_or("");
                contents.push(json!({ "role": "model", "parts": [{ "text": text }] }));
            }
        } else if role == "tool" {
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("tool");
            let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
            let response_val = serde_json::from_str::<Value>(content)
                .unwrap_or_else(|_| json!({ "result": content }));
            contents.push(json!({
                "role": "user",
                "parts": [{
                    "functionResponse": {
                        "name": name,
                        "response": response_val,
                    }
                }]
            }));
        } else {
            let text = msg.get("content").and_then(Value::as_str).unwrap_or("");
            contents.push(json!({ "role": "user", "parts": [{ "text": text }] }));
        }
    }

    if !system_parts.is_empty() {
        body.insert(
            "systemInstruction".to_owned(),
            json!({ "parts": system_parts }),
        );
    }
    body.insert("contents".to_owned(), Value::Array(contents));

    if let Some(tools) = &request.tools
        && !tools.is_empty()
    {
        let decls: Vec<Value> = tools
                .iter()
                .map(|t| {
                    if let Some(func) = t.get("function").and_then(Value::as_object) {
                        json!({
                            "name": func.get("name").cloned().unwrap_or(Value::String(String::new())),
                            "description": func.get("description").cloned().unwrap_or(Value::String(String::new())),
                            "parameters": func.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                        })
                    } else {
                        t.clone()
                    }
                })
                .collect();
        body.insert(
            "tools".to_owned(),
            json!([{ "functionDeclarations": decls }]),
        );
    }

    let mut gen_cfg = Map::new();
    if let Some(temp) = request.options.get("temperature") {
        gen_cfg.insert("temperature".to_owned(), temp.clone());
    }
    if let Some(max_tokens) = request.options.get("max_tokens") {
        gen_cfg.insert("maxOutputTokens".to_owned(), max_tokens.clone());
    }
    if let Some(rf) = request
        .options
        .get("response_format")
        .and_then(Value::as_object)
        && rf.get("type").and_then(Value::as_str) == Some("json_object")
    {
        gen_cfg.insert(
            "responseMimeType".to_owned(),
            Value::String("application/json".to_owned()),
        );
    }
    if !gen_cfg.is_empty() {
        body.insert("generationConfig".to_owned(), Value::Object(gen_cfg));
    }
    body
}

// ---------------------------------------------------------------------------
// Non-streaming response parsing (shared by streaming accumulators!)
// ---------------------------------------------------------------------------

/// Parse a provider's JSON reply into a normalized [`TextResult`].
pub fn parse_wire_response(
    protocol: LlmProtocol,
    reply: &Value,
    options: StreamOptions,
) -> AiResult<TextResult> {
    match protocol {
        LlmProtocol::Chat => parse_chat_response(reply, options),
        LlmProtocol::Responses => parse_responses_response(reply, options),
        LlmProtocol::Anthropic => parse_anthropic_response(reply, options),
        LlmProtocol::Google => parse_google_response(reply, options),
    }
}

fn parse_chat_response(reply: &Value, options: StreamOptions) -> AiResult<TextResult> {
    let usage = reply.get("usage").and_then(LlmUsage::from_json);
    let Some(choice) = reply
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
    else {
        return Ok(TextResult {
            text: String::new(),
            tool_calls: Vec::new(),
            assistant_message: Value::Object(Map::new()),
            usage,
            finish_reason: String::new(),
        });
    };

    let finish_reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let msg = choice
        .get("message")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));

    if let Some(refusal) = msg
        .get("refusal")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Err(AiError::Generation(format!("Model refused: {refusal}")));
    }
    if finish_reason == "content_filter" {
        return Err(AiError::Generation(
            "Model output was blocked by content filter.".to_owned(),
        ));
    }
    if finish_reason == "length" && !options.settle_length_stop {
        return Err(AiError::Generation(
            "Model output was incomplete (length).".to_owned(),
        ));
    }

    let text = msg
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    let mut tool_calls = Vec::new();
    if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
        for (idx, call) in calls.iter().enumerate() {
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{idx}"));
            let func = call.get("function");
            let name = func
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let arguments = match func.and_then(|f| f.get("arguments")) {
                Some(Value::String(s)) => {
                    if s.trim().is_empty() {
                        "{}".to_owned()
                    } else {
                        s.clone()
                    }
                }
                Some(Value::Null) | None => "{}".to_owned(),
                Some(other) => other.to_string(),
            };
            tool_calls.push(ToolCall {
                id,
                function: ToolFunction { name, arguments },
            });
        }
    }

    Ok(TextResult {
        text,
        tool_calls,
        assistant_message: msg,
        usage,
        finish_reason,
    })
}

fn parse_responses_response(reply: &Value, options: StreamOptions) -> AiResult<TextResult> {
    let status = reply
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed");
    if status == "failed"
        || status == "cancelled"
        || reply.get("error").is_some_and(|e| !e.is_null())
    {
        return Err(AiError::Generation(
            "Model output was incomplete or failed.".to_owned(),
        ));
    }

    let mut finish_reason = "stop".to_owned();
    if status == "incomplete" {
        let reason = reply
            .get("incomplete_details")
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if reason == "content_filter" {
            return Err(AiError::Generation(
                "Model output was blocked by content filter.".to_owned(),
            ));
        }
        if !options.settle_length_stop || (!reason.is_empty() && reason != "max_output_tokens") {
            return Err(AiError::Generation(format!(
                "Model output was incomplete ({}).",
                if reason.is_empty() { "length" } else { reason }
            )));
        }
        finish_reason = "length".to_owned();
    }

    let usage = reply.get("usage").and_then(LlmUsage::from_json);
    let output = reply
        .get("output")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut text_parts = Vec::new();
    let mut tool_calls = Vec::new();

    for item in &output {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "message" {
            if let Some(content) = item.get("content").and_then(Value::as_array) {
                for part in content {
                    let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                    if ptype == "refusal" {
                        let refusal = part
                            .get("refusal")
                            .and_then(Value::as_str)
                            .unwrap_or("request refused");
                        return Err(AiError::Generation(format!("Model refused: {refusal}")));
                    }
                    if (ptype == "output_text" || ptype == "text")
                        && let Some(t) = part.get("text").and_then(Value::as_str)
                    {
                        text_parts.push(t.to_owned());
                    }
                }
            }
        } else if kind == "function_call" {
            let id = item
                .get("call_id")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let arguments = item
                .get("arguments")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("{}")
                .to_owned();
            tool_calls.push(ToolCall {
                id,
                function: ToolFunction { name, arguments },
            });
        }
    }

    let text = text_parts.join("");
    let assistant_message = json!({
        "role": "assistant",
        "content": text,
        "_responses": output,
    });
    if !tool_calls.is_empty() && finish_reason == "stop" {
        finish_reason = "tool_calls".to_owned();
    }

    Ok(TextResult {
        text,
        tool_calls,
        assistant_message,
        usage,
        finish_reason,
    })
}

fn parse_anthropic_response(reply: &Value, options: StreamOptions) -> AiResult<TextResult> {
    let stop_reason = reply
        .get("stop_reason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn");

    let finish_reason = match stop_reason {
        "max_tokens" => {
            if !options.settle_length_stop {
                return Err(AiError::Generation(
                    "Model output was incomplete (max_tokens).".to_owned(),
                ));
            }
            "length".to_owned()
        }
        "refusal" => {
            return Err(AiError::Generation("Model refused the request.".to_owned()));
        }
        "pause_turn" => {
            return Err(AiError::Generation(
                "Model paused before finishing the turn.".to_owned(),
            ));
        }
        "tool_use" => "tool_calls".to_owned(),
        _ => "stop".to_owned(),
    };

    let usage = reply.get("usage").and_then(LlmUsage::from_json);
    let content = reply
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut text_parts = Vec::new();
    let mut tool_calls = Vec::new();

    for block in &content {
        let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "text" {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                text_parts.push(t.to_owned());
            }
        } else if kind == "tool_use" {
            let id = block
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let input = block
                .get("input")
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            tool_calls.push(ToolCall {
                id,
                function: ToolFunction {
                    name,
                    arguments: input.to_string(),
                },
            });
        }
    }

    let text = text_parts.join("");
    let assistant_message = json!({
        "role": "assistant",
        "content": text,
        "_anthropic": content,
    });

    Ok(TextResult {
        text,
        tool_calls,
        assistant_message,
        usage,
        finish_reason,
    })
}

fn parse_google_response(reply: &Value, options: StreamOptions) -> AiResult<TextResult> {
    let usage = reply.get("usageMetadata").and_then(LlmUsage::from_json);
    let Some(candidate) = reply
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
    else {
        if let Some(block_reason) = reply
            .get("promptFeedback")
            .and_then(|f| f.get("blockReason"))
            .and_then(Value::as_str)
        {
            return Err(AiError::Generation(format!(
                "Model output was blocked ({block_reason})."
            )));
        }
        return Ok(TextResult {
            text: String::new(),
            tool_calls: Vec::new(),
            assistant_message: Value::Object(Map::new()),
            usage,
            finish_reason: String::new(),
        });
    };

    let raw_finish = candidate
        .get("finishReason")
        .and_then(Value::as_str)
        .unwrap_or("STOP");

    let mut finish_reason = match raw_finish {
        "MAX_TOKENS" => {
            if !options.settle_length_stop {
                return Err(AiError::Generation(
                    "Model output was incomplete (MAX_TOKENS).".to_owned(),
                ));
            }
            "length".to_owned()
        }
        "SAFETY" | "RECITATION" | "PROHIBITED_CONTENT" | "BLOCKLIST" => {
            return Err(AiError::Generation(format!(
                "Model output was blocked ({raw_finish})."
            )));
        }
        "STOP" | "" => "stop".to_owned(),
        other => {
            return Err(AiError::Generation(format!(
                "Model output was incomplete ({other})."
            )));
        }
    };

    let parts = candidate
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut text_parts = Vec::new();
    let mut tool_calls = Vec::new();

    for (idx, part) in parts.iter().enumerate() {
        let is_thought = part
            .get("thought")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(call) = part.get("functionCall").and_then(Value::as_object) {
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{idx}"));
            let name = call
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let args = call
                .get("args")
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            tool_calls.push(ToolCall {
                id,
                function: ToolFunction {
                    name,
                    arguments: args.to_string(),
                },
            });
        } else if !is_thought && let Some(t) = part.get("text").and_then(Value::as_str) {
            text_parts.push(t.to_owned());
        }
    }

    if !tool_calls.is_empty() && finish_reason == "stop" {
        finish_reason = "tool_calls".to_owned();
    }

    let text = text_parts.join("");
    let assistant_message = json!({
        "role": "assistant",
        "content": text,
        "_google": parts,
    });

    Ok(TextResult {
        text,
        tool_calls,
        assistant_message,
        usage,
        finish_reason,
    })
}

// ---------------------------------------------------------------------------
// SSE protocol stream accumulators (Chat, Responses, Anthropic, Google)
// ---------------------------------------------------------------------------

/// Protocol-specific SSE stream accumulator turning raw [`SseEvent`]s into [`StreamEvent`] deltas
/// and a final synthetic JSON reply parsed by [`parse_wire_response`].
pub trait StreamAccumulator: Send {
    fn on_event(&mut self, event: &SseEvent, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<()>;
    fn is_complete(&self) -> bool;
    fn finish_reply(&mut self, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<Value>;
}

/// Construct the appropriate [`StreamAccumulator`] for `protocol`.
#[must_use]
pub fn accumulator_for(protocol: LlmProtocol) -> Box<dyn StreamAccumulator> {
    match protocol {
        LlmProtocol::Chat => Box::new(ChatAccumulator::default()),
        LlmProtocol::Responses => Box::new(ResponsesAccumulator::default()),
        LlmProtocol::Anthropic => Box::new(AnthropicAccumulator::default()),
        LlmProtocol::Google => Box::new(GoogleAccumulator::default()),
    }
}

fn parse_event_json(event: &SseEvent) -> AiResult<Value> {
    serde_json::from_str::<Value>(&event.data).map_err(|_| AiError::Stream {
        message: STREAM_MALFORMED_ERROR.to_owned(),
        status: None,
        transient: false,
        retry_after_s: None,
        output_seen: false,
        provider_message: String::new(),
    })
}

fn stream_failure(status: Option<u16>, payload: &Value) -> AiError {
    AiError::Stream {
        message: STREAM_FAILED_ERROR.to_owned(),
        status,
        transient: status.is_some_and(|s| s == 429 || s >= 500),
        retry_after_s: None,
        output_seen: false,
        provider_message: provider_error_message_json(payload),
    }
}

// ---- Chat Completions SSE accumulator ----

#[derive(Debug, Default)]
struct PendingToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Default)]
struct ChatAccumulator {
    done: bool,
    had_choice: bool,
    thinking: bool,
    finish_reason: Option<Value>,
    usage: Option<Value>,
    content_seen: bool,
    content: String,
    refusal_seen: bool,
    refusal: String,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    reasoning_details: Vec<Value>,
    has_reasoning_details: bool,
    tool_calls: BTreeMap<i64, PendingToolCall>,
    next_fallback_idx: i64,
}

impl ChatAccumulator {
    fn end_thinking(&mut self, emit: &mut dyn FnMut(StreamEvent)) {
        if self.thinking {
            self.thinking = false;
            emit(StreamEvent::thinking_end());
        }
    }

    fn merge_reasoning_detail(&mut self, detail: &Value) -> String {
        self.has_reasoning_details = true;
        let mut text = String::new();
        let Some(obj) = detail.as_object() else {
            self.reasoning_details.push(detail.clone());
            return text;
        };
        for field in ["text", "summary"] {
            if let Some(s) = obj.get(field).and_then(Value::as_str) {
                text.push_str(s);
            }
        }
        let idx_val = obj.get("index");
        let type_val = obj.get("type");
        if let Some(idx) = idx_val.filter(|v| !v.is_null())
            && let Some(existing) = self.reasoning_details.iter_mut().find(|e| {
                e.as_object()
                    .is_some_and(|eo| eo.get("index") == Some(idx) && eo.get("type") == type_val)
            })
        {
            if let Some(target) = existing.as_object_mut() {
                for (k, v) in obj {
                    let is_joined = matches!(k.as_str(), "text" | "summary" | "data");
                    if is_joined
                        && let (Some(new_s), Some(Value::String(old_s))) =
                            (v.as_str(), target.get_mut(k))
                    {
                        old_s.push_str(new_s);
                        continue;
                    }
                    if !v.is_null() || !target.contains_key(k) {
                        target.insert(k.clone(), v.clone());
                    }
                }
            }
            return text;
        }
        self.reasoning_details.push(detail.clone());
        text
    }
}

impl StreamAccumulator for ChatAccumulator {
    fn on_event(&mut self, event: &SseEvent, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<()> {
        if self.done {
            return Ok(());
        }
        if event.data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let chunk = parse_event_json(event)?;
        let Some(obj) = chunk.as_object() else {
            return Ok(());
        };
        if let Some(err) = obj
            .get("error")
            .filter(|v| !v.is_null() && **v != Value::Bool(false))
        {
            let status = err.as_object().and_then(|e| {
                e.get("code").and_then(|c| {
                    c.as_u64()
                        .filter(|&n| (100..=599).contains(&n))
                        .map(|n| n as u16)
                        .or_else(|| c.as_str().and_then(error_type_status))
                })
            });
            return Err(stream_failure(status, &chunk));
        }

        if let Some(u) = obj.get("usage").filter(|v| !v.is_null()) {
            self.usage = Some(u.clone());
        }

        let Some(choice) = obj
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find(|c| {
                    c.as_object()
                        .is_some_and(|co| co.get("index").and_then(Value::as_i64).unwrap_or(0) == 0)
                })
            })
        else {
            return Ok(());
        };

        self.had_choice = true;
        if self.usage.is_none()
            && let Some(u) = choice.get("usage").filter(|v| !v.is_null())
        {
            self.usage = Some(u.clone());
        }
        if let Some(fr) = choice.get("finish_reason").filter(|v| !v.is_null()) {
            self.finish_reason = Some(fr.clone());
        }

        let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
            return Ok(());
        };

        // Reasoning fields
        let mut thought = String::new();
        for key in ["reasoning_content", "reasoning", "reasoning_text"] {
            if let Some(text) = delta.get(key).and_then(Value::as_str) {
                if key == "reasoning_content" {
                    self.reasoning_content
                        .get_or_insert_with(String::new)
                        .push_str(text);
                } else if key == "reasoning" {
                    self.reasoning
                        .get_or_insert_with(String::new)
                        .push_str(text);
                }
                if thought.is_empty() {
                    thought.push_str(text);
                }
            }
        }
        if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
            let from_strings = !thought.is_empty();
            for d in details {
                let piece = self.merge_reasoning_detail(d);
                if !from_strings {
                    thought.push_str(&piece);
                }
            }
        }
        if !thought.is_empty() {
            if !self.thinking {
                self.thinking = true;
                emit(StreamEvent::thinking_start());
            }
            emit(StreamEvent::thinking_delta(thought));
        }

        // Content delta
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            self.content_seen = true;
            self.content.push_str(text);
            if !text.is_empty() {
                self.end_thinking(emit);
                emit(StreamEvent::text_delta(text));
            }
        }

        // Refusal delta
        if let Some(r) = delta.get("refusal").and_then(Value::as_str) {
            self.refusal_seen = true;
            self.refusal.push_str(r);
        }

        // Indexed tool_calls deltas
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let Some(cobj) = call.as_object() else {
                    continue;
                };
                let idx = cobj
                    .get("index")
                    .and_then(Value::as_i64)
                    .unwrap_or_else(|| {
                        let i = self.next_fallback_idx;
                        self.next_fallback_idx += 1;
                        i
                    });
                let id = cobj.get("id").and_then(Value::as_str).unwrap_or("");
                let func = cobj.get("function").and_then(Value::as_object);
                let name = func
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args = match func.and_then(|f| f.get("arguments")) {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Null) | None => String::new(),
                    Some(other) => other.to_string(),
                };

                let started = !self.tool_calls.contains_key(&idx);
                let entry = self.tool_calls.entry(idx).or_default();
                if !id.is_empty() {
                    entry.id = id.to_owned();
                } else if entry.id.is_empty() {
                    entry.id = format!("call_{idx}");
                }
                if !name.is_empty() {
                    entry.name = name.to_owned();
                }
                entry.arguments.push_str(&args);

                let call_id = entry.id.clone();
                let call_name = entry.name.clone();
                if started {
                    self.end_thinking(emit);
                    emit(StreamEvent::tool_call_start(
                        call_id.clone(),
                        call_name.clone(),
                    ));
                }
                if !args.is_empty() {
                    emit(StreamEvent::tool_call_delta(args, call_id, call_name));
                }
            }
        }

        Ok(())
    }

    fn is_complete(&self) -> bool {
        self.finish_reason.is_some() || (self.done && !self.had_choice)
    }

    fn finish_reply(&mut self, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<Value> {
        self.end_thinking(emit);
        for call in self.tool_calls.values() {
            emit(StreamEvent::tool_call_end(
                call.id.clone(),
                call.name.clone(),
            ));
        }

        let mut message = Map::new();
        message.insert("role".to_owned(), Value::String("assistant".to_owned()));
        message.insert(
            "content".to_owned(),
            if self.content_seen {
                Value::String(self.content.clone())
            } else {
                Value::Null
            },
        );
        if self.refusal_seen {
            message.insert("refusal".to_owned(), Value::String(self.refusal.clone()));
        }
        if !self.tool_calls.is_empty() {
            let list: Vec<Value> = self
                .tool_calls
                .values()
                .map(|c| {
                    let args = if c.arguments.trim().is_empty() {
                        "{}".to_owned()
                    } else {
                        c.arguments.clone()
                    };
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {
                            "name": c.name,
                            "arguments": args,
                        }
                    })
                })
                .collect();
            message.insert("tool_calls".to_owned(), Value::Array(list));
        }
        if let Some(rc) = &self.reasoning_content {
            message.insert("reasoning_content".to_owned(), Value::String(rc.clone()));
        }
        if let Some(r) = &self.reasoning {
            message.insert("reasoning".to_owned(), Value::String(r.clone()));
        }
        if self.has_reasoning_details {
            message.insert(
                "reasoning_details".to_owned(),
                Value::Array(self.reasoning_details.clone()),
            );
        }

        let mut reply = Map::new();
        let mut choices = Vec::new();
        if self.had_choice {
            choices.push(json!({
                "index": 0,
                "message": Value::Object(message),
                "finish_reason": self.finish_reason.clone().unwrap_or(Value::Null),
            }));
        }
        reply.insert("choices".to_owned(), Value::Array(choices));
        if let Some(u) = &self.usage {
            reply.insert("usage".to_owned(), u.clone());
        }
        Ok(Value::Object(reply))
    }
}

// ---- Responses API SSE accumulator ----

#[derive(Debug, Default)]
struct ResponsesOpenItem {
    kind: String,
    call_id: String,
    name: String,
    open: bool,
}

#[derive(Debug, Default)]
struct ResponsesAccumulator {
    complete: bool,
    final_response: Option<Value>,
    items: BTreeMap<i64, ResponsesOpenItem>,
}

impl ResponsesAccumulator {
    fn close_item(item: &mut ResponsesOpenItem, emit: &mut dyn FnMut(StreamEvent)) {
        if !item.open {
            return;
        }
        item.open = false;
        if item.kind == "reasoning" {
            emit(StreamEvent::thinking_end());
        } else if item.kind == "function_call" {
            emit(StreamEvent::tool_call_end(
                item.call_id.clone(),
                item.name.clone(),
            ));
        }
    }
}

impl StreamAccumulator for ResponsesAccumulator {
    fn on_event(&mut self, event: &SseEvent, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<()> {
        if self.complete {
            return Ok(());
        }
        let data = parse_event_json(event)?;
        let Some(obj) = data.as_object() else {
            return Ok(());
        };
        let event_type = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(&event.event);
        let index = obj
            .get("output_index")
            .and_then(Value::as_i64)
            .unwrap_or(-1);

        match event_type {
            "response.output_item.added" => {
                let item = obj.get("item").and_then(Value::as_object);
                let kind = item
                    .and_then(|i| i.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let call_id = item
                    .and_then(|i| i.get("call_id").or_else(|| i.get("id")))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let name = item
                    .and_then(|i| i.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let initial_args = item
                    .and_then(|i| i.get("arguments"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                self.items.insert(
                    index,
                    ResponsesOpenItem {
                        kind: kind.clone(),
                        call_id: call_id.clone(),
                        name: name.clone(),
                        open: true,
                    },
                );
                if kind == "reasoning" {
                    emit(StreamEvent::thinking_start());
                } else if kind == "function_call" {
                    emit(StreamEvent::tool_call_start(call_id.clone(), name.clone()));
                    if !initial_args.is_empty() {
                        emit(StreamEvent::tool_call_delta(initial_args, call_id, name));
                    }
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                let open = self.items.entry(index).or_default();
                if open.kind.is_empty() {
                    open.kind = "reasoning".to_owned();
                    open.open = true;
                    emit(StreamEvent::thinking_start());
                }
                let delta = obj.get("delta").and_then(Value::as_str).unwrap_or("");
                emit(StreamEvent::thinking_delta(delta));
            }
            "response.output_text.delta" => {
                let delta = obj.get("delta").and_then(Value::as_str).unwrap_or("");
                if !delta.is_empty() {
                    emit(StreamEvent::text_delta(delta));
                }
            }
            "response.function_call_arguments.delta" => {
                let delta = obj.get("delta").and_then(Value::as_str).unwrap_or("");
                if let Some(open) = self.items.get(&index) {
                    emit(StreamEvent::tool_call_delta(
                        delta,
                        open.call_id.clone(),
                        open.name.clone(),
                    ));
                }
            }
            "response.output_item.done" => {
                if let Some(open) = self.items.get_mut(&index) {
                    Self::close_item(open, emit);
                }
            }
            "response.failed" => {
                let response = obj.get("response").cloned().unwrap_or(Value::Null);
                if let Some(code) = response
                    .get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    && let Some(status) = error_type_status(code)
                {
                    return Err(stream_failure(
                        Some(status),
                        &json!({ "error": response.get("error").cloned().unwrap_or(Value::Null) }),
                    ));
                }
                self.final_response = Some(response);
                self.complete = true;
            }
            "response.completed" | "response.incomplete" => {
                self.final_response = obj.get("response").cloned();
                self.complete = true;
            }
            "error" => {
                let err_obj = obj.get("error").unwrap_or(&data);
                let code = err_obj
                    .get("code")
                    .or_else(|| err_obj.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return Err(stream_failure(error_type_status(code), &data));
            }
            _ => {}
        }
        Ok(())
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn finish_reply(&mut self, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<Value> {
        for item in self.items.values_mut() {
            Self::close_item(item, emit);
        }
        Ok(self
            .final_response
            .clone()
            .unwrap_or_else(|| Value::Object(Map::new())))
    }
}

// ---- Anthropic Messages SSE accumulator ----

#[derive(Debug)]
struct AnthropicBlock {
    content: Value,
    input_json: String,
    has_input_json: bool,
    open: bool,
}

#[derive(Debug, Default)]
struct AnthropicAccumulator {
    stopped: bool,
    message: Map<String, Value>,
    blocks: BTreeMap<i64, AnthropicBlock>,
}

impl AnthropicAccumulator {
    fn stop_block(block: &mut AnthropicBlock, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<()> {
        if !block.open {
            return Ok(());
        }
        block.open = false;
        let kind = block
            .content
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if kind == "thinking" {
            emit(StreamEvent::thinking_end());
        } else if kind == "tool_use" {
            if block.has_input_json {
                let raw = if block.input_json.trim().is_empty() {
                    "{}"
                } else {
                    block.input_json.as_str()
                };
                let parsed = serde_json::from_str::<Value>(raw).map_err(|_| AiError::Stream {
                    message: STREAM_MALFORMED_ERROR.to_owned(),
                    status: None,
                    transient: false,
                    retry_after_s: None,
                    output_seen: false,
                    provider_message: String::new(),
                })?;
                if let Some(obj) = block.content.as_object_mut() {
                    obj.insert("input".to_owned(), parsed);
                }
            }
            let id = block
                .content
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = block
                .content
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            emit(StreamEvent::tool_call_end(id, name));
        }
        Ok(())
    }
}

impl StreamAccumulator for AnthropicAccumulator {
    fn on_event(&mut self, event: &SseEvent, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<()> {
        if self.stopped {
            return Ok(());
        }
        let data = parse_event_json(event)?;
        let Some(obj) = data.as_object() else {
            return Ok(());
        };
        let event_type = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(&event.event);
        let index = obj.get("index").and_then(Value::as_i64).unwrap_or(0);

        match event_type {
            "message_start" => {
                if let Some(msg) = obj.get("message").and_then(Value::as_object) {
                    self.message = msg.clone();
                }
            }
            "content_block_start" => {
                let content = obj
                    .get("content_block")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new()));
                let kind = content
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if kind == "thinking" {
                    emit(StreamEvent::thinking_start());
                    if let Some(t) = content
                        .get("thinking")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        emit(StreamEvent::thinking_delta(t));
                    }
                } else if kind == "tool_use" {
                    let id = content.get("id").and_then(Value::as_str).unwrap_or("");
                    let name = content.get("name").and_then(Value::as_str).unwrap_or("");
                    emit(StreamEvent::tool_call_start(id, name));
                } else if kind == "text"
                    && let Some(t) = content
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                {
                    emit(StreamEvent::text_delta(t));
                }
                self.blocks.insert(
                    index,
                    AnthropicBlock {
                        content,
                        input_json: String::new(),
                        has_input_json: false,
                        open: true,
                    },
                );
            }
            "content_block_delta" => {
                let Some(block) = self.blocks.get_mut(&index) else {
                    return Ok(());
                };
                let Some(delta) = obj.get("delta").and_then(Value::as_object) else {
                    return Ok(());
                };
                let dtype = delta.get("type").and_then(Value::as_str).unwrap_or("");
                match dtype {
                    "text_delta" => {
                        let more = delta.get("text").and_then(Value::as_str).unwrap_or("");
                        if let Some(cobj) = block.content.as_object_mut() {
                            let existing = cobj
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            cobj.insert(
                                "text".to_owned(),
                                Value::String(format!("{existing}{more}")),
                            );
                        }
                        if !more.is_empty() {
                            emit(StreamEvent::text_delta(more));
                        }
                    }
                    "thinking_delta" => {
                        let more = delta.get("thinking").and_then(Value::as_str).unwrap_or("");
                        if let Some(cobj) = block.content.as_object_mut() {
                            let existing = cobj
                                .get("thinking")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            cobj.insert(
                                "thinking".to_owned(),
                                Value::String(format!("{existing}{more}")),
                            );
                        }
                        emit(StreamEvent::thinking_delta(more));
                    }
                    "signature_delta" => {
                        let more = delta.get("signature").and_then(Value::as_str).unwrap_or("");
                        if let Some(cobj) = block.content.as_object_mut() {
                            let existing = cobj
                                .get("signature")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            cobj.insert(
                                "signature".to_owned(),
                                Value::String(format!("{existing}{more}")),
                            );
                        }
                    }
                    "input_json_delta" => {
                        let more = delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        block.input_json.push_str(more);
                        block.has_input_json = true;
                        let id = block
                            .content
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let name = block
                            .content
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        if !more.is_empty() {
                            emit(StreamEvent::tool_call_delta(more, id, name));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(block) = self.blocks.get_mut(&index) {
                    Self::stop_block(block, emit)?;
                }
            }
            "message_delta" => {
                if let Some(delta) = obj.get("delta").and_then(Value::as_object) {
                    for (k, v) in delta {
                        self.message.insert(k.clone(), v.clone());
                    }
                }
                if let Some(usage) = obj.get("usage").and_then(Value::as_object) {
                    let target = self
                        .message
                        .entry("usage".to_owned())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(tobj) = target.as_object_mut() {
                        for (k, v) in usage {
                            if !v.is_null() {
                                tobj.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
            }
            "message_stop" => {
                self.stopped = true;
            }
            "error" => {
                let err_type = obj
                    .get("error")
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return Err(stream_failure(error_type_status(err_type), &data));
            }
            _ => {}
        }
        Ok(())
    }

    fn is_complete(&self) -> bool {
        self.stopped
    }

    fn finish_reply(&mut self, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<Value> {
        let mut content = Vec::new();
        for block in self.blocks.values_mut() {
            Self::stop_block(block, emit)?;
            content.push(block.content.clone());
        }
        let mut reply = self.message.clone();
        reply.insert("content".to_owned(), Value::Array(content));
        Ok(Value::Object(reply))
    }
}

// ---- Google generateContent SSE accumulator ----

#[derive(Debug)]
struct GoogleAccumulator {
    had_candidate: bool,
    finished: bool,
    thinking: bool,
    role: String,
    parts: Vec<Value>,
    fields: Map<String, Value>,
    usage: Option<Value>,
    prompt_feedback: Option<Value>,
}

impl Default for GoogleAccumulator {
    fn default() -> Self {
        Self {
            had_candidate: false,
            finished: false,
            thinking: false,
            role: "model".to_owned(),
            parts: Vec::new(),
            fields: Map::new(),
            usage: None,
            prompt_feedback: None,
        }
    }
}

impl GoogleAccumulator {
    fn is_text_part(part: &Value) -> bool {
        part.as_object().is_some_and(|o| {
            o.get("text").is_some_and(Value::is_string)
                && !o
                    .get("functionCall")
                    .is_some_and(|fc| !fc.is_null() && *fc != Value::Bool(false))
        })
    }

    fn end_thinking(&mut self, emit: &mut dyn FnMut(StreamEvent)) {
        if self.thinking {
            self.thinking = false;
            emit(StreamEvent::thinking_end());
        }
    }

    fn add_part(&mut self, part: &Value, emit: &mut dyn FnMut(StreamEvent)) {
        if Self::is_text_part(part) {
            let thought = part
                .get("thought")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let more = part.get("text").and_then(Value::as_str).unwrap_or("");
            let merged = if let Some(last) = self.parts.last_mut() {
                if Self::is_text_part(last)
                    && last
                        .get("thought")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        == thought
                {
                    if let Some(lobj) = last.as_object_mut() {
                        let existing = lobj
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        lobj.insert(
                            "text".to_owned(),
                            Value::String(format!("{existing}{more}")),
                        );
                        if let Some(sig) = part.get("thoughtSignature").filter(|s| !s.is_null()) {
                            lobj.insert("thoughtSignature".to_owned(), sig.clone());
                        }
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !merged {
                self.parts.push(part.clone());
            }
            if thought {
                if !self.thinking {
                    self.thinking = true;
                    emit(StreamEvent::thinking_start());
                }
                emit(StreamEvent::thinking_delta(more));
            } else {
                self.end_thinking(emit);
                if !more.is_empty() {
                    emit(StreamEvent::text_delta(more));
                }
            }
            return;
        }

        self.parts.push(part.clone());
        if let Some(call) = part.get("functionCall").and_then(Value::as_object) {
            self.end_thinking(emit);
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{}", self.parts.len() - 1));
            let name = call
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let args = call
                .get("args")
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()))
                .to_string();
            emit(StreamEvent::tool_call_start(id.clone(), name.clone()));
            emit(StreamEvent::tool_call_delta(args, id.clone(), name.clone()));
            emit(StreamEvent::tool_call_end(id, name));
        }
    }
}

impl StreamAccumulator for GoogleAccumulator {
    fn on_event(&mut self, event: &SseEvent, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<()> {
        let data = parse_event_json(event)?;
        let Some(obj) = data.as_object() else {
            return Ok(());
        };
        if let Some(err) = obj.get("error").filter(|v| !v.is_null()) {
            let status = err
                .get("code")
                .and_then(Value::as_u64)
                .filter(|&n| (100..=599).contains(&n))
                .map(|n| n as u16);
            return Err(stream_failure(status, &data));
        }
        if let Some(u) = obj.get("usageMetadata").filter(|v| !v.is_null()) {
            self.usage = Some(u.clone());
        }
        if let Some(pf) = obj.get("promptFeedback").filter(|v| !v.is_null()) {
            self.prompt_feedback = Some(pf.clone());
        }
        let Some(candidate) = obj
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_object)
        else {
            return Ok(());
        };
        self.had_candidate = true;
        for (k, v) in candidate {
            if k != "content" {
                self.fields.insert(k.clone(), v.clone());
            }
        }
        if candidate
            .get("finishReason")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            self.finished = true;
        }
        if let Some(content) = candidate.get("content").and_then(Value::as_object) {
            if let Some(role) = content.get("role").and_then(Value::as_str) {
                self.role = role.to_owned();
            }
            if let Some(parts) = content.get("parts").and_then(Value::as_array) {
                for part in parts {
                    self.add_part(part, emit);
                }
            }
        }
        Ok(())
    }

    fn is_complete(&self) -> bool {
        self.finished || (!self.had_candidate && self.prompt_feedback.is_some())
    }

    fn finish_reply(&mut self, emit: &mut dyn FnMut(StreamEvent)) -> AiResult<Value> {
        self.end_thinking(emit);
        let mut reply = Map::new();
        let mut candidates = Vec::new();
        if self.had_candidate {
            let mut cand = self.fields.clone();
            cand.insert(
                "content".to_owned(),
                json!({ "role": self.role, "parts": self.parts }),
            );
            candidates.push(Value::Object(cand));
        }
        reply.insert("candidates".to_owned(), Value::Array(candidates));
        if let Some(pf) = &self.prompt_feedback {
            reply.insert("promptFeedback".to_owned(), pf.clone());
        }
        if let Some(u) = &self.usage {
            reply.insert("usageMetadata".to_owned(), u.clone());
        }
        Ok(Value::Object(reply))
    }
}
