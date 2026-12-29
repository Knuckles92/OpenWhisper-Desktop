//! Model capability catalog, thinking-level mapping, OpenAI chat model filtering,
//! and local inference server discovery/describers.
//!
//! Mirrors OpenWhisper's `services/text_model_catalog.py`, `services/thinking_levels.py`,
//! and `services/local_text_servers.py`.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use ow_core::{AppSettings, ReasoningEffort};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::error::{AiError, AiResult};
use crate::llm::profiles::{
    LlmProtocol, TextLlmProfile, parse_reasoning_effort, reasoning_effort_str,
};

/// Minimum clamped context window (tokens).
pub const MIN_CONTEXT_WINDOW: i64 = 1_024;
/// Maximum clamped context window (tokens).
pub const MAX_CONTEXT_WINDOW: i64 = 2_000_000;
/// Minimum clamped max output tokens.
pub const MIN_OUTPUT_TOKENS: i64 = 16;
/// Maximum clamped max output tokens.
pub const MAX_OUTPUT_TOKENS: i64 = 131_072;

/// Reasoning format expected by a model's backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningFormat {
    #[default]
    None,
    OpenAi,
    DeepSeek,
    Qwen,
    Anthropic,
    Google,
}

/// Capabilities and wire routing for a single text model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextModelSpec {
    pub protocol: LlmProtocol,
    pub tools: bool,
    pub context_window: i64,
    pub max_output_tokens: i64,
    pub reasoning: bool,
    pub reasoning_format: ReasoningFormat,
    #[serde(default)]
    pub thinking_levels: Option<Value>,
}

impl Default for TextModelSpec {
    fn default() -> Self {
        Self {
            protocol: LlmProtocol::Chat,
            tools: true,
            context_window: 32_768,
            max_output_tokens: 4_096,
            reasoning: false,
            reasoning_format: ReasoningFormat::None,
            thinking_levels: None,
        }
    }
}

fn server_spec_cache() -> &'static RwLock<HashMap<String, HashMap<String, TextModelSpec>>> {
    static CACHE: OnceLock<RwLock<HashMap<String, HashMap<String, TextModelSpec>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Remember model specs reported by a self-hosted server at `base_url`.
pub fn remember_server_specs(base_url: &str, specs: HashMap<String, TextModelSpec>) {
    if let Ok(mut guard) = server_spec_cache().write() {
        guard.insert(base_url.to_owned(), specs);
    }
}

/// Returns `true` if `base_url` has already been probed during this process lifetime.
#[must_use]
pub fn server_specs_known(base_url: &str) -> bool {
    server_spec_cache()
        .read()
        .is_ok_and(|guard| guard.contains_key(base_url))
}

/// Clear all remembered local server specs (used by tests).
pub fn forget_server_specs() {
    if let Ok(mut guard) = server_spec_cache().write() {
        guard.clear();
    }
}

/// Parse a saved [`TextModelSpec`] mapping (e.g. from a meeting endpoint snapshot),
/// clamping `context_window` to `[1024, 2_000_000]` and `max_output_tokens` to `[16, 131_072]`.
pub fn spec_from_mapping(raw: &Value) -> AiResult<TextModelSpec> {
    let obj = raw
        .as_object()
        .ok_or_else(|| AiError::Validation("Invalid saved text model metadata".to_owned()))?;
    let protocol = match obj.get("protocol") {
        None | Some(Value::Null) => LlmProtocol::Chat,
        Some(Value::String(s)) => LlmProtocol::parse(s)
            .ok_or_else(|| AiError::Validation("Unsupported saved text protocol.".to_owned()))?,
        _ => {
            return Err(AiError::Validation(
                "Unsupported saved text protocol.".to_owned(),
            ));
        }
    };
    let tools = obj.get("tools").and_then(Value::as_bool).unwrap_or(true);
    let context_window = obj
        .get("context_window")
        .and_then(Value::as_i64)
        .unwrap_or(32_768)
        .clamp(MIN_CONTEXT_WINDOW, MAX_CONTEXT_WINDOW);
    let max_output_tokens = obj
        .get("max_output_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(4_096)
        .clamp(MIN_OUTPUT_TOKENS, MAX_OUTPUT_TOKENS);
    let reasoning = obj
        .get("reasoning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let reasoning_format = match obj.get("reasoning_format").and_then(Value::as_str) {
        Some("openai") => ReasoningFormat::OpenAi,
        Some("deepseek") => ReasoningFormat::DeepSeek,
        Some("qwen") => ReasoningFormat::Qwen,
        Some("anthropic") => ReasoningFormat::Anthropic,
        Some("google") => ReasoningFormat::Google,
        _ => ReasoningFormat::None,
    };
    let thinking_levels = obj
        .get("thinking_levels")
        .filter(|v| v.is_object())
        .cloned();
    Ok(TextModelSpec {
        protocol,
        tools,
        context_window,
        max_output_tokens,
        reasoning,
        reasoning_format,
        thinking_levels,
    })
}

fn is_openai_reasoning_model(lower: &str) -> bool {
    lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("gpt-5")
        || lower.starts_with("gpt-6")
}

fn is_openai_responses_model(lower: &str) -> bool {
    lower.contains("codex") || lower.starts_with("o3-pro") || lower.starts_with("gpt-5-pro")
}

/// Resolve the [`TextModelSpec`] for `model` on `profile`.
pub fn model_spec(profile: &TextLlmProfile, model: &str) -> AiResult<TextModelSpec> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Err(AiError::Validation("Choose a text model first.".to_owned()));
    }
    let lower = trimmed.to_lowercase();

    // OpenAI routes are always computed dynamically from model ID conventions.
    if profile.kind == "openai" {
        let reasoning = is_openai_reasoning_model(&lower);
        let protocol =
            if profile.protocol == LlmProtocol::Responses || is_openai_responses_model(&lower) {
                LlmProtocol::Responses
            } else {
                LlmProtocol::Chat
            };
        return Ok(TextModelSpec {
            protocol,
            tools: true,
            context_window: 128_000,
            max_output_tokens: 16_384,
            reasoning,
            reasoning_format: if reasoning {
                ReasoningFormat::OpenAi
            } else {
                ReasoningFormat::None
            },
            thinking_levels: None,
        });
    }

    // Saved meeting metadata wins for non-OpenAI profiles when present.
    if let Some(meta) = &profile.model_metadata {
        return spec_from_mapping(meta);
    }

    if profile.kind == "anthropic" || profile.protocol == LlmProtocol::Anthropic {
        let reasoning = lower.contains("claude-3-7")
            || lower.contains("claude-3.7")
            || lower.contains("claude-sonnet-4")
            || lower.contains("claude-opus-4")
            || lower.contains("claude-haiku-4");
        return Ok(TextModelSpec {
            protocol: LlmProtocol::Anthropic,
            tools: true,
            context_window: 200_000,
            max_output_tokens: 16_384,
            reasoning,
            reasoning_format: if reasoning {
                ReasoningFormat::Anthropic
            } else {
                ReasoningFormat::None
            },
            thinking_levels: None,
        });
    }

    if profile.kind == "google" || profile.protocol == LlmProtocol::Google {
        let reasoning =
            lower.contains("2.5") || lower.contains("thinking") || lower.contains("gemini-3");
        return Ok(TextModelSpec {
            protocol: LlmProtocol::Google,
            tools: true,
            context_window: 1_000_000,
            max_output_tokens: 16_384,
            reasoning,
            reasoning_format: if reasoning {
                ReasoningFormat::Google
            } else {
                ReasoningFormat::None
            },
            thinking_levels: None,
        });
    }

    if profile.kind == "groq" {
        if is_non_chat_model_name(&lower) {
            return Err(AiError::Validation(
                "Choose a Groq text-generation model.".to_owned(),
            ));
        }
        let reasoning =
            lower.contains("deepseek-r1") || lower.contains("qwen-qwq") || lower.contains("qwen3");
        return Ok(TextModelSpec {
            protocol: LlmProtocol::Chat,
            tools: true,
            context_window: 131_072,
            max_output_tokens: 8_192,
            reasoning,
            reasoning_format: if reasoning {
                ReasoningFormat::DeepSeek
            } else {
                ReasoningFormat::None
            },
            thinking_levels: None,
        });
    }

    if profile.kind == "custom" && profile.protocol == LlmProtocol::Responses {
        return Ok(TextModelSpec {
            protocol: LlmProtocol::Responses,
            tools: true,
            context_window: 128_000,
            max_output_tokens: 16_384,
            reasoning: is_openai_reasoning_model(&lower),
            reasoning_format: if is_openai_reasoning_model(&lower) {
                ReasoningFormat::OpenAi
            } else {
                ReasoningFormat::None
            },
            thinking_levels: None,
        });
    }

    // Self-hosted servers: check remembered discovery specs first.
    if profile.self_hosted() {
        if let Some(base) = profile.base_url.as_deref()
            && let Ok(guard) = server_spec_cache().read()
            && let Some(spec) = guard.get(base).and_then(|m| m.get(trimmed))
        {
            return Ok(spec.clone());
        }
        return Ok(spec_by_name(trimmed).unwrap_or_default());
    }

    // Hosted OpenRouter / OpenCode / generic defaults.
    let reasoning = lower.contains("deepseek-r1")
        || lower.contains("o1")
        || lower.contains("o3")
        || lower.contains("o4")
        || lower.contains("thinking")
        || lower.contains("gpt-5")
        || lower.contains("gpt-6");
    Ok(TextModelSpec {
        protocol: profile.protocol,
        tools: true,
        context_window: 128_000,
        max_output_tokens: 16_384,
        reasoning,
        reasoning_format: if reasoning {
            ReasoningFormat::OpenAi
        } else {
            ReasoningFormat::None
        },
        thinking_levels: None,
    })
}

/// Filter OpenAI model IDs down to chat-capable models.
#[must_use]
pub fn filter_openai_chat_models(model_ids: &[String]) -> Vec<String> {
    const ALLOWED_PREFIXES: &[&str] = &["gpt-", "chatgpt-", "o1", "o3", "o4"];
    const EXCLUDED_SUBSTRINGS: &[&str] = &[
        "audio",
        "realtime",
        "tts",
        "whisper",
        "embedding",
        "moderation",
        "dall-e",
        "transcribe",
        "image",
        "search",
        "instruct",
    ];

    let mut filtered: Vec<String> = model_ids
        .iter()
        .filter(|id| {
            let lower = id.to_lowercase();
            ALLOWED_PREFIXES.iter().any(|p| lower.starts_with(p))
                && !EXCLUDED_SUBSTRINGS.iter().any(|s| lower.contains(s))
        })
        .cloned()
        .collect();
    filtered.sort();
    filtered.dedup();
    filtered
}

// ---------------------------------------------------------------------------
// Thinking / reasoning level mapping (`services/thinking_levels.py`)
// ---------------------------------------------------------------------------

/// Canonical ordering of all supported thinking levels.
pub const THINKING_ORDER: &[ReasoningEffort] = &[
    ReasoningEffort::Off,
    ReasoningEffort::Minimal,
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
    ReasoningEffort::Xhigh,
    ReasoningEffort::Max,
    ReasoningEffort::Ultra,
];

/// Display label for a thinking level.
#[must_use]
pub const fn thinking_label(level: ReasoningEffort) -> &'static str {
    match level {
        ReasoningEffort::Off => "Off",
        ReasoningEffort::Minimal => "Minimal",
        ReasoningEffort::Low => "Low",
        ReasoningEffort::Medium => "Medium",
        ReasoningEffort::High => "High",
        ReasoningEffort::Xhigh => "Extra high",
        ReasoningEffort::Max => "Max",
        ReasoningEffort::Ultra => "Ultra",
    }
}

/// Thinking levels supported by an installed coding agent for `model`.
#[must_use]
pub fn agent_levels(agent_id: &str, model: &str) -> Vec<ReasoningEffort> {
    match agent_id {
        "claude_code" => vec![
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Max,
        ],
        "codex" => {
            let lower = model.to_lowercase();
            if lower.contains("mini") {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ]
            } else {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Xhigh,
                ]
            }
        }
        "opencode_cli" => vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
        _ => Vec::new(),
    }
}

/// Thinking levels supported by a text endpoint and model (empty when non-reasoning).
#[must_use]
pub fn endpoint_levels(profile: Option<&TextLlmProfile>, model: &str) -> Vec<ReasoningEffort> {
    let Some(profile) = profile else {
        return Vec::new();
    };
    let Ok(spec) = model_spec(profile, model) else {
        return Vec::new();
    };
    if let Some(map) = spec.thinking_levels.as_ref().and_then(Value::as_object) {
        let mut offered = Vec::new();
        for &level in THINKING_ORDER {
            let key = reasoning_effort_str(level);
            if map.get(key).is_some_and(|v| !v.is_null()) {
                offered.push(level);
            }
        }
        return offered;
    }
    if !spec.reasoning {
        return Vec::new();
    }
    match profile.kind.as_str() {
        "openai" => vec![
            ReasoningEffort::Off,
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
        "openrouter" | "anthropic" | "google" => vec![
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
        _ => vec![
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    }
}

/// Thinking levels offered by a cleanup provider (endpoint profile or installed agent).
#[must_use]
pub fn levels_for(provider: &str, model: &str, settings: &AppSettings) -> Vec<ReasoningEffort> {
    if crate::agents::is_installed_cleanup_agent(provider) {
        return agent_levels(provider, model);
    }
    let profile = crate::llm::profiles::get_profile(Some(provider), settings);
    endpoint_levels(profile.as_ref(), model)
}

fn level_rank(level: ReasoningEffort) -> usize {
    THINKING_ORDER.iter().position(|&l| l == level).unwrap_or(0)
}

/// Return `level` if present in `offered`, otherwise the closest level in `THINKING_ORDER`
/// (preferring the lower level on a tie), or `None` if `offered` is empty.
#[must_use]
pub fn nearest_level(
    level: ReasoningEffort,
    offered: &[ReasoningEffort],
) -> Option<ReasoningEffort> {
    if offered.is_empty() {
        return None;
    }
    if offered.contains(&level) {
        return Some(level);
    }
    let target = level_rank(level);
    offered.iter().copied().min_by_key(|&cand| {
        let r = level_rank(cand);
        (r.abs_diff(target), r)
    })
}

/// Return the effective thinking level to send for a saved level (`Off` when none is offered).
#[must_use]
pub fn effective_level(level: ReasoningEffort, offered: &[ReasoningEffort]) -> ReasoningEffort {
    nearest_level(level, offered).unwrap_or(ReasoningEffort::Off)
}

/// Convenience helper for string-based level lookup.
#[must_use]
pub fn effective_level_str(level: &str, offered: &[ReasoningEffort]) -> ReasoningEffort {
    let parsed = parse_reasoning_effort(level).unwrap_or(ReasoningEffort::Off);
    effective_level(parsed, offered)
}

// ---------------------------------------------------------------------------
// Local inference server discovery & describers (`services/local_text_servers.py`)
// ---------------------------------------------------------------------------

/// Strip trailing `/v1` suffix (and any query/fragment) to obtain the local server root URL.
#[must_use]
pub fn server_root(base_url: &str) -> String {
    let trimmed = base_url.trim();
    if let Ok(mut parsed) = Url::parse(trimmed) {
        parsed.set_query(None);
        parsed.set_fragment(None);
        let p = parsed.path().trim_end_matches('/').to_owned();
        if let Some(stripped) = p.strip_suffix("/v1") {
            parsed.set_path(stripped);
        } else {
            parsed.set_path(&p);
        }
        return parsed.to_string().trim_end_matches('/').to_owned();
    }
    let clean = trimmed.trim_end_matches('/');
    clean.strip_suffix("/v1").unwrap_or(clean).to_owned()
}

/// Build a chat [`TextModelSpec`] from self-hosted server capability metadata.
#[must_use]
pub fn server_spec(
    context: i64,
    tools: bool,
    reasoning: bool,
    effort: Option<Value>,
) -> TextModelSpec {
    let context_window = if context > 0 {
        context.clamp(MIN_CONTEXT_WINDOW, MAX_CONTEXT_WINDOW)
    } else {
        32_768
    };
    let max_output_tokens = if context > 0 {
        (context_window / 2).clamp(MIN_OUTPUT_TOKENS, 4_096)
    } else {
        4_096
    };
    let thinking_levels = effort.filter(|v| v.as_object().is_some_and(|m| !m.is_empty()));
    let reasoning_format = if reasoning || thinking_levels.is_some() {
        ReasoningFormat::OpenAi
    } else {
        ReasoningFormat::None
    };
    TextModelSpec {
        protocol: LlmProtocol::Chat,
        tools,
        context_window,
        max_output_tokens,
        reasoning,
        reasoning_format,
        thinking_levels,
    }
}

fn has_tts_token(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        if &bytes[i..i + 3] == b"tts" {
            let left_ok = i == 0 || matches!(bytes[i - 1], b'-' | b'_' | b'/');
            let right_ok =
                i + 3 == bytes.len() || matches!(bytes[i + 3], b'-' | b'_' | b'.' | b'/');
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_non_chat_model_name(lower: &str) -> bool {
    const NON_CHAT: &[&str] = &[
        "embed",
        "bge-",
        "e5-",
        "nomic-embed",
        "mxbai-embed",
        "rerank",
        "whisper",
        "kokoro",
        "orpheus",
        "moderation",
        "guard",
    ];
    NON_CHAT.iter().any(|needle| lower.contains(needle)) || has_tts_token(lower)
}

/// Judge a model by name when a local server provides no metadata.
/// Returns `None` for embedding, rerank, whisper, and TTS models.
#[must_use]
pub fn spec_by_name(model: &str) -> Option<TextModelSpec> {
    let lower = model.trim().to_lowercase();
    if lower.is_empty() || is_non_chat_model_name(&lower) {
        return None;
    }
    let reasoning = lower.contains("r1")
        || lower.contains("qwq")
        || lower.contains("thinking")
        || lower.contains("qwen3");
    Some(server_spec(0, true, reasoning, None))
}

/// Describe an Ollama model from its `POST /api/show` JSON response.
#[must_use]
pub fn describe_ollama_model(show: &Value) -> Option<TextModelSpec> {
    let obj = show.as_object()?;
    let caps: Vec<&str> = obj
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    if !caps.is_empty() && !caps.contains(&"completion") {
        return None;
    }

    let tools = caps.contains(&"tools");
    let reasoning = caps.contains(&"thinking");
    let mut context = 0i64;
    if let Some(params) = obj.get("parameters").and_then(Value::as_str) {
        for line in params.lines() {
            let mut parts = line.split_whitespace();
            if parts.next() == Some("num_ctx")
                && let Some(val) = parts.next().and_then(|s| s.parse::<i64>().ok())
                && val > 0
            {
                context = val;
                break;
            }
        }
    }
    if context == 0
        && let Some(info) = obj.get("model_info").and_then(Value::as_object)
    {
        for (k, v) in info {
            if k.ends_with(".context_length")
                && let Some(n) = v.as_i64()
            {
                context = n;
                break;
            }
        }
    }
    let effort = reasoning.then(|| serde_json::json!({ "off": "none" }));
    Some(server_spec(context, tools, reasoning, effort))
}

/// Describe a vLLM model from one `/v1/models` row.
#[must_use]
pub fn describe_vllm_model(row: &Value) -> Option<TextModelSpec> {
    let obj = row.as_object()?;
    let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
    if is_non_chat_model_name(&id.to_lowercase()) {
        return None;
    }
    let context = obj
        .get("max_model_len")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let reasoning = id.to_lowercase().contains("r1") || id.to_lowercase().contains("thinking");
    let effort = reasoning.then(|| serde_json::json!({ "off": "none" }));
    Some(server_spec(context, true, reasoning, effort))
}

/// Describe a llama.cpp model from one `/v1/models` row.
#[must_use]
pub fn describe_llama_cpp_model(row: &Value) -> Option<TextModelSpec> {
    let obj = row.as_object()?;
    let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
    if is_non_chat_model_name(&id.to_lowercase()) {
        return None;
    }
    let context = obj
        .get("meta")
        .and_then(|m| m.get("n_ctx").or_else(|| m.get("n_ctx_train")))
        .and_then(Value::as_i64)
        .or_else(|| obj.get("context_length").and_then(Value::as_i64))
        .or_else(|| obj.get("n_ctx").and_then(Value::as_i64))
        .unwrap_or(0);
    Some(server_spec(context, true, false, None))
}

/// Describe LM Studio models from `/api/v1/models` (or legacy `/api/v0/models`).
#[must_use]
pub fn describe_lm_studio(
    model_ids: &[String],
    listing: &Value,
    legacy: bool,
) -> HashMap<String, Option<TextModelSpec>> {
    let mut rows: HashMap<String, &Value> = HashMap::new();
    let arr_opt = if legacy {
        listing.get("data").and_then(Value::as_array)
    } else {
        listing
            .get("models")
            .or_else(|| listing.get("data"))
            .and_then(Value::as_array)
    };
    if let Some(arr) = arr_opt {
        for item in arr {
            if let Some(id) = item
                .get("key")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
            {
                rows.insert(id.to_owned(), item);
            }
        }
    }

    let mut out = HashMap::new();
    for id in model_ids {
        if let Some(row) = rows.get(id) {
            let kind = row
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("llm")
                .to_lowercase();
            if kind == "embeddings" || kind == "embedding" {
                out.insert(id.clone(), None);
                continue;
            }
            let loaded_ctx = row
                .get("loaded_instances")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|inst| inst.get("config"))
                .and_then(|cfg| cfg.get("context_length"))
                .and_then(Value::as_i64);
            let context = loaded_ctx
                .or_else(|| row.get("loaded_context_length").and_then(Value::as_i64))
                .or_else(|| row.get("max_context_length").and_then(Value::as_i64))
                .unwrap_or(0);
            let caps = row.get("capabilities");
            let tools = if let Some(arr) = caps.and_then(Value::as_array) {
                arr.iter()
                    .any(|v| v.as_str().is_some_and(|s| s == "tool_use"))
            } else {
                caps.and_then(|c| {
                    c.get("trained_for_tool_use")
                        .or_else(|| c.get("tool_use"))
                        .and_then(Value::as_bool)
                })
                .unwrap_or(true)
            };
            let (reasoning, effort) = match caps.and_then(|c| c.get("reasoning")) {
                Some(Value::Bool(b)) => (*b, None),
                Some(Value::Object(rmap)) => {
                    let allowed: Vec<&str> = rmap
                        .get("allowed_options")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    let has_reasoning = !allowed.is_empty()
                        || rmap
                            .get("enabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    let mut eff = serde_json::Map::new();
                    if has_reasoning {
                        eff.insert("off".to_owned(), Value::Null);
                        for opt in &allowed {
                            if !opt.eq_ignore_ascii_case("off") {
                                eff.insert(opt.to_lowercase(), Value::String((*opt).to_owned()));
                            }
                        }
                    }
                    (
                        has_reasoning,
                        (!eff.is_empty()).then_some(Value::Object(eff)),
                    )
                }
                _ => (false, None),
            };
            out.insert(
                id.clone(),
                Some(server_spec(context, tools, reasoning, effort)),
            );
        } else {
            out.insert(id.clone(), spec_by_name(id));
        }
    }
    out
}

/// Describe LocalAI models from `/v1/models/capabilities`.
#[must_use]
pub fn describe_localai(
    model_ids: &[String],
    listing: &Value,
) -> HashMap<String, Option<TextModelSpec>> {
    let mut out = HashMap::new();
    let caps_map = listing.as_object();
    for id in model_ids {
        match caps_map.and_then(|m| m.get(id)) {
            Some(Value::Array(caps)) => {
                let names: Vec<&str> = caps.iter().filter_map(Value::as_str).collect();
                if !names.is_empty() && !names.contains(&"chat") && !names.contains(&"completion") {
                    out.insert(id.clone(), None);
                } else {
                    let tools = names.is_empty() || names.contains(&"tools");
                    let reasoning = names.contains(&"thinking");
                    out.insert(id.clone(), Some(server_spec(0, tools, reasoning, None)));
                }
            }
            Some(Value::Object(obj)) => {
                let names: Vec<&str> = obj
                    .get("capabilities")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if !names.is_empty() && !names.contains(&"chat") && !names.contains(&"completion") {
                    out.insert(id.clone(), None);
                } else {
                    let context = obj.get("context_size").and_then(Value::as_i64).unwrap_or(0);
                    let tools = names.is_empty() || names.contains(&"tools");
                    let reasoning = names.contains(&"thinking");
                    out.insert(
                        id.clone(),
                        Some(server_spec(context, tools, reasoning, None)),
                    );
                }
            }
            _ => {
                out.insert(id.clone(), spec_by_name(id));
            }
        }
    }
    out
}
