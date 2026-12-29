//! Built-in and custom text-LLM provider profiles, credentials metadata, and settings resolvers.
//!
//! Mirrors OpenWhisper's `services/text_llm.py`, `fv_llm::profiles`, `fv_llm::credentials`,
//! and `fv_llm::cleanup_settings`. Attribution headers always identify `OpenWhisper`.

use std::collections::HashSet;

use ow_core::host_jobs::REMOTE_HOST;
use ow_core::{AppIdentity, ReasoningEffort};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;
use uuid::Uuid;

use crate::error::{AiError, AiResult};

/// Placeholder key passed when an endpoint requires no authentication.
pub const AUTH_FREE_API_KEY: &str = "dummy";
/// Maximum profile display name length in code points.
pub const MAX_PROFILE_NAME_LEN: usize = 80;
/// Maximum number of custom OpenAI-compatible endpoints.
pub const MAX_CUSTOM_PROFILES: usize = 50;

pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com/v1";
pub const GOOGLE_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const GROQ_BASE_URL: &str = "https://api.groq.com/openai/v1";
pub const OPENCODE_GO_BASE_URL: &str = "https://opencode.ai/zen/go/v1";
pub const OPENCODE_ZEN_BASE_URL: &str = "https://opencode.ai/zen/v1";

pub const DEFAULT_CLEANUP_PROVIDER: &str = "openrouter";
pub const DEFAULT_CLEANUP_OPENROUTER_MODEL: &str = "openrouter/free";
pub const DEFAULT_CLEANUP_OPENAI_MODEL: &str = "gpt-6-luna";
pub const DEFAULT_CLEANUP_TIMEOUT_S: f64 = 8.0;

/// Built-in local server preset descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalServerPreset {
    pub id: &'static str,
    pub default_url: &'static str,
    pub name: &'static str,
}

/// Built-in local inference servers in canonical display order.
pub const LOCAL_SERVERS: &[LocalServerPreset] = &[
    LocalServerPreset {
        id: "ollama",
        default_url: "http://localhost:11434/v1",
        name: "Ollama",
    },
    LocalServerPreset {
        id: "lm_studio",
        default_url: "http://127.0.0.1:1234/v1",
        name: "LM Studio",
    },
    LocalServerPreset {
        id: "vllm",
        default_url: "http://127.0.0.1:8000/v1",
        name: "vLLM",
    },
    LocalServerPreset {
        id: "llama_cpp",
        default_url: "http://127.0.0.1:9931/v1",
        name: "llama.cpp",
    },
    LocalServerPreset {
        id: "localai",
        default_url: "http://127.0.0.1:8080/v1",
        name: "LocalAI",
    },
];

/// Wire protocol family spoken by a text model endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProtocol {
    #[default]
    Chat,
    Responses,
    Anthropic,
    Google,
}

impl LlmProtocol {
    /// Wire identifier string (`"chat"`, `"responses"`, `"anthropic"`, `"google"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Responses => "responses",
            Self::Anthropic => "anthropic",
            Self::Google => "google",
        }
    }

    /// Parse a protocol identifier string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "chat" => Some(Self::Chat),
            "responses" => Some(Self::Responses),
            "anthropic" => Some(Self::Anthropic),
            "google" => Some(Self::Google),
            _ => None,
        }
    }
}

/// A named text-LLM endpoint profile. Credentials stay outside settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLlmProfile {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: Option<String>,
    pub api_key_env: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub model_metadata: Option<Value>,
    #[serde(default)]
    pub protocol: LlmProtocol,
}

impl TextLlmProfile {
    /// Returns `true` when this endpoint requires an API key.
    #[must_use]
    pub fn requires_api_key(&self) -> bool {
        !self.api_key_env.is_empty()
    }

    /// Returns `true` when the endpoint host resolves to loopback (`127.0.0.1`, `localhost`, `::1`).
    #[must_use]
    pub fn is_local(&self) -> bool {
        is_loopback_url(self.base_url.as_deref())
    }

    /// Returns `true` when this is a local server preset or loopback endpoint.
    #[must_use]
    pub fn self_hosted(&self) -> bool {
        is_local_server_id(&self.kind) || self.is_local()
    }

    /// Returns `true` for APIs that enforce tool support on the server side (OpenAI, OpenRouter).
    #[must_use]
    pub fn refuses_unsupported_tools(&self) -> bool {
        self.kind == "openai" || self.kind == "openrouter"
    }

    /// Effective base URL to send HTTP requests to.
    #[must_use]
    pub fn effective_base_url(&self) -> &str {
        if let Some(url) = self.base_url.as_deref()
            && !url.is_empty()
        {
            return url;
        }
        match self.kind.as_str() {
            "openrouter" => OPENROUTER_BASE_URL,
            "anthropic" => ANTHROPIC_BASE_URL,
            "google" => GOOGLE_BASE_URL,
            "groq" => GROQ_BASE_URL,
            "opencode_go" => OPENCODE_GO_BASE_URL,
            "opencode_zen" => OPENCODE_ZEN_BASE_URL,
            _ => OPENAI_BASE_URL,
        }
    }
}

/// Non-secret connection snapshot persisted alongside meetings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextLlmSnapshot {
    pub profile_id: String,
    pub name: String,
    pub kind: String,
    pub base_url: Option<String>,
    pub api_key_env: String,
    #[serde(default)]
    pub model_metadata: Option<Value>,
    #[serde(default)]
    pub protocol: LlmProtocol,
}

impl TextLlmSnapshot {
    /// Convert back to a live [`TextLlmProfile`].
    #[must_use]
    pub fn to_profile(&self) -> TextLlmProfile {
        let builtin = is_builtin_kind(&self.profile_id) && self.kind == self.profile_id;
        TextLlmProfile {
            id: self.profile_id.clone(),
            name: self.name.clone(),
            kind: if is_profile_kind(&self.kind) {
                self.kind.clone()
            } else {
                "custom".to_owned()
            },
            base_url: self.base_url.clone(),
            api_key_env: self.api_key_env.clone(),
            builtin,
            model_metadata: self.model_metadata.clone(),
            protocol: self.protocol,
        }
    }

    /// Serialize to OpenWhisper's compact snapshot JSON shape.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert(
            "profile_id".to_owned(),
            Value::String(self.profile_id.clone()),
        );
        obj.insert("name".to_owned(), Value::String(self.name.clone()));
        obj.insert("kind".to_owned(), Value::String(self.kind.clone()));
        obj.insert(
            "base_url".to_owned(),
            self.base_url
                .as_ref()
                .map(|s| Value::String(s.clone()))
                .unwrap_or(Value::Null),
        );
        obj.insert(
            "api_key_env".to_owned(),
            Value::String(self.api_key_env.clone()),
        );
        if let Some(meta) = &self.model_metadata
            && !meta.is_null()
        {
            obj.insert("model_metadata".to_owned(), meta.clone());
        }
        if self.protocol != LlmProtocol::Chat {
            obj.insert(
                "protocol".to_owned(),
                Value::String(self.protocol.as_str().to_owned()),
            );
        }
        Value::Object(obj)
    }

    /// Parse a saved snapshot JSON object or JSON-encoded string (`services.text_llm.py`).
    pub fn from_json(raw: &Value) -> AiResult<Option<Self>> {
        let owned_val;
        let obj = match raw {
            Value::Object(map) => map,
            Value::String(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return Ok(None);
                }
                let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                    return Ok(None);
                };
                owned_val = parsed;
                let Some(map) = owned_val.as_object() else {
                    return Ok(None);
                };
                map
            }
            _ => return Ok(None),
        };

        let profile_id = obj
            .get("profile_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                obj.get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        let Some(profile_id) = profile_id else {
            return Ok(None);
        };

        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(profile_id)
            .to_owned();

        let raw_kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("custom");
        let kind = if is_profile_kind(raw_kind) {
            raw_kind.to_owned()
        } else {
            "custom".to_owned()
        };

        let base_url = match obj.get("base_url") {
            Some(Value::String(u)) if !u.trim().is_empty() => match normalize_base_url(u) {
                Ok(n) => Some(n),
                Err(_) => return Ok(None),
            },
            _ => {
                if kind == "openai" || kind == "anthropic" || kind == "google" {
                    None
                } else {
                    return Ok(None);
                }
            }
        };

        let api_key_env = obj
            .get("api_key_env")
            .and_then(Value::as_str)
            .and_then(|s| validate_api_key_env(s).ok())
            .unwrap_or_default();

        let protocol = match obj.get("protocol") {
            None | Some(Value::Null) => LlmProtocol::Chat,
            Some(Value::String(s)) => LlmProtocol::parse(s).ok_or_else(|| {
                AiError::Validation("Unsupported saved text protocol.".to_owned())
            })?,
            _ => {
                return Err(AiError::Validation(
                    "Unsupported saved text protocol.".to_owned(),
                ));
            }
        };

        let model_metadata = match obj.get("model_metadata") {
            None | Some(Value::Null) => None,
            Some(Value::Object(meta_obj)) => {
                let model = meta_obj
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AiError::Validation("Invalid saved text model metadata".to_owned())
                    })?;
                let spec =
                    crate::llm::catalog::spec_from_mapping(&Value::Object(meta_obj.clone()))?;
                Some(model_metadata(model, &spec))
            }
            _ => {
                return Err(AiError::Validation(
                    "Invalid saved text model metadata".to_owned(),
                ));
            }
        };

        Ok(Some(Self {
            profile_id: profile_id.to_owned(),
            name,
            kind,
            base_url,
            api_key_env,
            model_metadata,
            protocol,
        }))
    }
}

/// Built-in provider kinds in canonical order.
pub const BUILTIN_KINDS: &[&str] = &[
    "openai",
    "openrouter",
    "anthropic",
    "google",
    "groq",
    "ollama",
    "lm_studio",
    "vllm",
    "llama_cpp",
    "localai",
    "opencode_go",
    "opencode_zen",
];

/// Returns `true` if `id` is one of the built-in local server presets.
#[must_use]
pub fn is_local_server_id(id: &str) -> bool {
    local_server_default_url(id).is_some()
}

/// Default URL for a built-in local server preset.
#[must_use]
pub fn local_server_default_url(id: &str) -> Option<&'static str> {
    LOCAL_SERVERS
        .iter()
        .find(|s| s.id == id)
        .map(|s| s.default_url)
}

/// Returns `true` if `kind` is a built-in provider kind.
#[must_use]
pub fn is_builtin_kind(kind: &str) -> bool {
    BUILTIN_KINDS.contains(&kind)
}

/// Returns `true` if `kind` is a built-in provider kind or `"custom"`.
#[must_use]
pub fn is_profile_kind(kind: &str) -> bool {
    is_builtin_kind(kind) || kind == "custom"
}

/// Returns `true` if `url` points to a loopback host (`127.0.0.1`, `localhost`, or `::1`).
#[must_use]
pub fn is_loopback_url(url: Option<&str>) -> bool {
    let Some(raw) = url.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let h = host.trim_matches(['[', ']']).to_lowercase();
    h == "127.0.0.1" || h == "localhost" || h == "::1"
}

/// Return all built-in text-LLM provider profiles with default URLs.
#[must_use]
pub fn builtin_profiles() -> Vec<TextLlmProfile> {
    let mut list = vec![
        TextLlmProfile {
            id: "openai".to_owned(),
            name: "OpenAI".to_owned(),
            kind: "openai".to_owned(),
            base_url: None,
            api_key_env: "OPENAI_API_KEY".to_owned(),
            builtin: true,
            model_metadata: None,
            protocol: LlmProtocol::Chat,
        },
        TextLlmProfile {
            id: "openrouter".to_owned(),
            name: "OpenRouter".to_owned(),
            kind: "openrouter".to_owned(),
            base_url: Some(OPENROUTER_BASE_URL.to_owned()),
            api_key_env: "OPENROUTER_API_KEY".to_owned(),
            builtin: true,
            model_metadata: None,
            protocol: LlmProtocol::Chat,
        },
        TextLlmProfile {
            id: "anthropic".to_owned(),
            name: "Anthropic".to_owned(),
            kind: "anthropic".to_owned(),
            base_url: Some(ANTHROPIC_BASE_URL.to_owned()),
            api_key_env: "ANTHROPIC_API_KEY".to_owned(),
            builtin: true,
            model_metadata: None,
            protocol: LlmProtocol::Anthropic,
        },
        TextLlmProfile {
            id: "google".to_owned(),
            name: "Google".to_owned(),
            kind: "google".to_owned(),
            base_url: Some(GOOGLE_BASE_URL.to_owned()),
            api_key_env: "GEMINI_API_KEY".to_owned(),
            builtin: true,
            model_metadata: None,
            protocol: LlmProtocol::Google,
        },
        TextLlmProfile {
            id: "groq".to_owned(),
            name: "Groq".to_owned(),
            kind: "groq".to_owned(),
            base_url: Some(GROQ_BASE_URL.to_owned()),
            api_key_env: "GROQ_API_KEY".to_owned(),
            builtin: true,
            model_metadata: None,
            protocol: LlmProtocol::Chat,
        },
    ];
    for server in LOCAL_SERVERS {
        list.push(TextLlmProfile {
            id: server.id.to_owned(),
            name: server.name.to_owned(),
            kind: server.id.to_owned(),
            base_url: Some(server.default_url.to_owned()),
            api_key_env: String::new(),
            builtin: true,
            model_metadata: None,
            protocol: LlmProtocol::Chat,
        });
    }
    list.push(TextLlmProfile {
        id: "opencode_go".to_owned(),
        name: "OpenCode Go".to_owned(),
        kind: "opencode_go".to_owned(),
        base_url: Some(OPENCODE_GO_BASE_URL.to_owned()),
        api_key_env: "OPENCODE_GO_API_KEY".to_owned(),
        builtin: true,
        model_metadata: None,
        protocol: LlmProtocol::Chat,
    });
    list.push(TextLlmProfile {
        id: "opencode_zen".to_owned(),
        name: "OpenCode Zen".to_owned(),
        kind: "opencode_zen".to_owned(),
        base_url: Some(OPENCODE_ZEN_BASE_URL.to_owned()),
        api_key_env: "OPENCODE_ZEN_API_KEY".to_owned(),
        builtin: true,
        model_metadata: None,
        protocol: LlmProtocol::Chat,
    });
    list
}

/// Look up a built-in profile by ID (without settings overrides).
#[must_use]
pub fn builtin_profile(profile_id: &str) -> Option<TextLlmProfile> {
    if profile_id == REMOTE_HOST {
        // Not in the list people pick from: it needs a paired computer.
        return Some(TextLlmProfile {
            id: REMOTE_HOST.to_owned(),
            name: "Paired computer".to_owned(),
            kind: REMOTE_HOST.to_owned(),
            base_url: None,
            api_key_env: String::new(),
            builtin: true,
            model_metadata: None,
            protocol: LlmProtocol::Chat,
        });
    }
    builtin_profiles().into_iter().find(|p| p.id == profile_id)
}

/// Validate and canonicalize an `http(s)` base URL (strips trailing `/`, drops fragment).
pub fn normalize_base_url(url: &str) -> AiResult<String> {
    let raw = url.trim();
    if raw.is_empty() {
        return Err(AiError::Validation("Base URL is required".to_owned()));
    }
    if raw.chars().any(char::is_control) {
        return Err(AiError::Validation(
            "Base URL must use http or https".to_owned(),
        ));
    }
    if let Some((_, rest)) = raw.split_once("://")
        && (rest.is_empty()
            || rest.starts_with('/')
            || rest.starts_with('?')
            || rest.starts_with('#'))
    {
        return Err(AiError::Validation("Base URL is missing a host".to_owned()));
    }
    let mut parsed = Url::parse(raw)
        .map_err(|_| AiError::Validation("Base URL must use http or https".to_owned()))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(AiError::Validation(
            "Base URL must use http or https".to_owned(),
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(AiError::Validation("Base URL is missing a host".to_owned()));
    }
    parsed.set_fragment(None);
    let mut out = parsed.to_string();
    while out.ends_with('/') {
        out.pop();
    }
    Ok(out)
}

/// Editable and imported servers must not embed credentials in settings or meeting snapshots.
pub(crate) fn normalize_profile_url(url: &str) -> AiResult<String> {
    let normalized = normalize_base_url(url)?;
    let parsed = Url::parse(&normalized)
        .map_err(|_| AiError::Validation("Base URL must use http or https".to_owned()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.query().is_some() {
        return Err(AiError::Validation(
            "Use a server URL without credentials or query parameters.".to_owned(),
        ));
    }
    Ok(normalized)
}

/// Normalize a local server URL: rejects credentials and query params, appends `/v1` to bare host.
pub fn normalize_local_server_url(url: &str) -> AiResult<String> {
    let normalized = normalize_profile_url(url)?;
    let parsed = Url::parse(&normalized)
        .map_err(|_| AiError::Validation("Base URL must use http or https".to_owned()))?;
    if parsed.path().is_empty() || parsed.path() == "/" {
        Ok(format!("{normalized}/v1"))
    } else {
        Ok(normalized)
    }
}

/// Validate a custom endpoint display name.
pub fn validate_profile_name(name: &str) -> AiResult<String> {
    let cleaned = name.trim();
    if cleaned.is_empty() {
        return Err(AiError::Validation("Endpoint name is required".to_owned()));
    }
    if cleaned.chars().count() > MAX_PROFILE_NAME_LEN {
        return Err(AiError::Validation(format!(
            "Endpoint name must be {MAX_PROFILE_NAME_LEN} characters or fewer"
        )));
    }
    Ok(cleaned.to_owned())
}

/// Validate an API key environment variable name (`""` or `[A-Z_][A-Z0-9_]*`).
pub fn validate_api_key_env(name: &str) -> AiResult<String> {
    let cleaned = name.trim();
    if cleaned.is_empty() {
        return Ok(String::new());
    }
    let mut chars = cleaned.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_uppercase() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if !first_ok || !rest_ok {
        return Err(AiError::Validation(
            "API key variable must be empty or an uppercase identifier (A–Z, digits, underscore)"
                .to_owned(),
        ));
    }
    Ok(cleaned.to_owned())
}

/// Validate custom endpoint protocol (`"chat"` or `"responses"`).
pub fn validate_custom_protocol(protocol: &str) -> AiResult<LlmProtocol> {
    match protocol.trim().to_lowercase().as_str() {
        "chat" => Ok(LlmProtocol::Chat),
        "responses" => Ok(LlmProtocol::Responses),
        _ => Err(AiError::Validation(
            "Choose Chat Completions or Responses for this endpoint.".to_owned(),
        )),
    }
}

/// Generate a fresh custom endpoint profile ID (`custom_<8 hex chars>`).
#[must_use]
pub fn new_custom_profile_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("custom_{}", &hex[..8])
}

/// Parse one custom profile JSON object.
#[must_use]
pub fn parse_custom_profile(raw: &Value) -> Option<TextLlmProfile> {
    let obj = raw.as_object()?;
    let id = obj.get("id").and_then(Value::as_str)?.trim();
    if !id.starts_with("custom_") || id.len() <= "custom_".len() {
        return None;
    }
    let name = validate_profile_name(obj.get("name").and_then(Value::as_str)?).ok()?;
    let base_url = normalize_profile_url(obj.get("base_url").and_then(Value::as_str)?).ok()?;
    let api_key_env =
        validate_api_key_env(obj.get("api_key_env").and_then(Value::as_str).unwrap_or("")).ok()?;
    let protocol = match obj.get("protocol") {
        None | Some(Value::Null) => LlmProtocol::Chat,
        Some(Value::String(s)) => validate_custom_protocol(s).ok()?,
        _ => return None,
    };
    Some(TextLlmProfile {
        id: id.to_owned(),
        name,
        kind: "custom".to_owned(),
        base_url: Some(base_url),
        api_key_env,
        builtin: false,
        model_metadata: None,
        protocol,
    })
}

/// List valid custom profiles stored under `text_llm_profiles` (capped at [`MAX_CUSTOM_PROFILES`]).
#[must_use]
pub fn list_custom_profiles(settings: &Value) -> Vec<TextLlmProfile> {
    let Some(arr) = settings.get("text_llm_profiles").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in arr {
        if out.len() >= MAX_CUSTOM_PROFILES {
            break;
        }
        if let Some(profile) = parse_custom_profile(item)
            && seen.insert(profile.id.clone())
        {
            out.push(profile);
        }
    }
    out
}

fn apply_local_overrides(mut profile: TextLlmProfile, settings: &Value) -> TextLlmProfile {
    let Some(default_url) = local_server_default_url(&profile.id) else {
        return profile;
    };
    let url_key = format!("{}_base_url", profile.id);
    let env_key = format!("{}_api_key_env", profile.id);

    profile.api_key_env = settings
        .get(&env_key)
        .and_then(Value::as_str)
        .and_then(|s| validate_api_key_env(s).ok())
        .unwrap_or_default();

    let resolved_url = settings
        .get(&url_key)
        .and_then(Value::as_str)
        .and_then(|s| normalize_profile_url(s).ok())
        .unwrap_or_else(|| {
            normalize_base_url(default_url).unwrap_or_else(|_| default_url.to_owned())
        });
    profile.base_url = Some(resolved_url);
    profile
}

/// List all built-in profiles (with local overrides applied) followed by custom profiles.
#[must_use]
pub fn list_profiles(settings: &Value) -> Vec<TextLlmProfile> {
    let mut all: Vec<TextLlmProfile> = builtin_profiles()
        .into_iter()
        .map(|p| apply_local_overrides(p, settings))
        .collect();
    all.extend(list_custom_profiles(settings));
    all
}

/// Look up a built-in or custom profile by ID.
#[must_use]
pub fn get_profile(profile_id: Option<&str>, settings: &Value) -> Option<TextLlmProfile> {
    let id = profile_id?.trim();
    if id.is_empty() {
        return None;
    }
    if let Some(builtin) = builtin_profile(id) {
        return Some(apply_local_overrides(builtin, settings));
    }
    list_custom_profiles(settings)
        .into_iter()
        .find(|p| p.id == id)
}

/// Save a built-in local server's custom URL and optional API key env var into settings.
pub fn save_local_server(
    settings: &mut Value,
    profile_id: &str,
    url: &str,
    api_key_env: &str,
) -> AiResult<()> {
    if !is_local_server_id(profile_id) {
        return Err(AiError::Validation(format!(
            "'{profile_id}' is not a built-in local server."
        )));
    }
    let normalized_url = normalize_local_server_url(url)?;
    let validated_env = validate_api_key_env(api_key_env)?;

    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            format!("{profile_id}_base_url"),
            Value::String(normalized_url),
        );
        obj.insert(
            format!("{profile_id}_api_key_env"),
            Value::String(validated_env),
        );
    }
    Ok(())
}

/// Serialize custom profiles to settings array payload.
#[must_use]
pub fn custom_profiles_payload(profiles: &[TextLlmProfile]) -> Value {
    let arr: Vec<Value> = profiles
        .iter()
        .filter(|p| !p.builtin && p.id.starts_with("custom_"))
        .take(MAX_CUSTOM_PROFILES)
        .map(|p| {
            let mut obj = Map::new();
            obj.insert("id".to_owned(), Value::String(p.id.clone()));
            obj.insert("name".to_owned(), Value::String(p.name.clone()));
            obj.insert(
                "base_url".to_owned(),
                Value::String(p.base_url.clone().unwrap_or_default()),
            );
            obj.insert(
                "api_key_env".to_owned(),
                Value::String(p.api_key_env.clone()),
            );
            obj.insert(
                "protocol".to_owned(),
                Value::String(p.protocol.as_str().to_owned()),
            );
            Value::Object(obj)
        })
        .collect();
    Value::Array(arr)
}

/// Create or update a custom OpenAI-compatible endpoint in settings.
pub fn upsert_custom_profile(
    settings: &mut Value,
    name: &str,
    base_url: &str,
    api_key_env: &str,
    profile_id: Option<&str>,
    protocol: Option<LlmProtocol>,
) -> AiResult<TextLlmProfile> {
    let valid_name = validate_profile_name(name)?;
    let valid_url = normalize_profile_url(base_url)?;
    let valid_env = validate_api_key_env(api_key_env)?;

    if let Some(pid) = profile_id
        && is_builtin_kind(pid)
    {
        return Err(AiError::Validation(
            "Cannot edit a built-in endpoint".to_owned(),
        ));
    }

    let mut customs = list_custom_profiles(settings);
    let existing_pos = profile_id.and_then(|pid| customs.iter().position(|p| p.id == pid));

    let chosen_protocol = match protocol {
        Some(LlmProtocol::Chat) => LlmProtocol::Chat,
        Some(LlmProtocol::Responses) => LlmProtocol::Responses,
        Some(_) => {
            return Err(AiError::Validation(
                "Choose Chat Completions or Responses for this endpoint.".to_owned(),
            ));
        }
        None => existing_pos
            .map(|i| customs[i].protocol)
            .unwrap_or(LlmProtocol::Chat),
    };

    let saved = if let Some(pos) = existing_pos {
        let updated = TextLlmProfile {
            id: customs[pos].id.clone(),
            name: valid_name,
            kind: "custom".to_owned(),
            base_url: Some(valid_url),
            api_key_env: valid_env,
            builtin: false,
            model_metadata: None,
            protocol: chosen_protocol,
        };
        customs[pos] = updated.clone();
        updated
    } else {
        if customs.len() >= MAX_CUSTOM_PROFILES {
            return Err(AiError::Validation(format!(
                "At most {MAX_CUSTOM_PROFILES} custom endpoints can be saved"
            )));
        }
        let id = profile_id
            .filter(|pid| pid.starts_with("custom_") && pid.len() > "custom_".len())
            .map(str::to_owned)
            .unwrap_or_else(new_custom_profile_id);
        let created = TextLlmProfile {
            id,
            name: valid_name,
            kind: "custom".to_owned(),
            base_url: Some(valid_url),
            api_key_env: valid_env,
            builtin: false,
            model_metadata: None,
            protocol: chosen_protocol,
        };
        customs.push(created.clone());
        created
    };

    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "text_llm_profiles".to_owned(),
            custom_profiles_payload(&customs),
        );
    }
    Ok(saved)
}

/// Remove a custom profile from settings. Returns `true` if removed.
pub fn remove_custom_profile(settings: &mut Value, profile_id: &str) -> AiResult<bool> {
    if is_builtin_kind(profile_id) {
        return Err(AiError::Validation(
            "Built-in endpoints cannot be deleted".to_owned(),
        ));
    }
    let mut customs = list_custom_profiles(settings);
    let before = customs.len();
    customs.retain(|p| p.id != profile_id);
    let removed = customs.len() != before;
    if removed {
        if !settings.is_object() {
            *settings = Value::Object(Map::new());
        }
        if let Some(obj) = settings.as_object_mut() {
            obj.insert(
                "text_llm_profiles".to_owned(),
                custom_profiles_payload(&customs),
            );
        }
    }
    Ok(removed)
}

/// Attribution headers sent to providers. Always identifies `OpenWhisper`, never FioriVoce.
#[must_use]
pub fn provider_headers(
    profile: &TextLlmProfile,
    session_id: Option<&str>,
) -> Vec<(String, String)> {
    let product = AppIdentity::openwhisper().product;
    match profile.kind.as_str() {
        "openrouter" => vec![
            ("X-Title".to_owned(), product.to_owned()),
            (
                "HTTP-Referer".to_owned(),
                "https://github.com/Knuckles92/OpenWhisper".to_owned(),
            ),
        ],
        "opencode_go" => {
            let mut headers = vec![("User-Agent".to_owned(), product.to_owned())];
            if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
                headers.push(("x-opencode-session".to_owned(), sid.to_owned()));
            }
            headers
        }
        "opencode_zen" => vec![("User-Agent".to_owned(), product.to_owned())],
        _ => Vec::new(),
    }
}

/// Human-friendly credential label for UI copy.
#[must_use]
pub fn credential_label(profile: &TextLlmProfile) -> String {
    if profile.id == "openai" {
        return "OpenAI API key".to_owned();
    }
    if profile.id == "openrouter" {
        return "OpenRouter API key".to_owned();
    }
    if profile.builtin {
        return if profile.api_key_env.is_empty() {
            String::new()
        } else {
            format!("{} API key", profile.name)
        };
    }
    profile.api_key_env.clone()
}

/// Credential availability summary for a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStatus {
    pub available: bool,
    pub text: String,
}

/// Compute user-visible credential status given an optional resolved key value.
#[must_use]
pub fn credential_status(profile: &TextLlmProfile, resolved_key: Option<&str>) -> KeyStatus {
    if profile.api_key_env.is_empty() {
        return KeyStatus {
            available: true,
            text: "No API key required".to_owned(),
        };
    }
    let label = credential_label(profile);
    if resolved_key.is_some_and(|k| !k.trim().is_empty()) {
        KeyStatus {
            available: true,
            text: format!("{label} found"),
        }
    } else {
        KeyStatus {
            available: false,
            text: format!("Requires {label} — add it in Settings → App → API keys"),
        }
    }
}

/// Extract host string from a URL for consent and verification copy.
#[must_use]
pub fn url_host(url: Option<&str>) -> String {
    url.and_then(|u| Url::parse(u).ok())
        .and_then(|p| p.host_str().map(str::to_owned))
        .unwrap_or_else(|| "api.openai.com".to_owned())
}

/// Human-readable destination description shown in consent prompts.
#[must_use]
pub fn consent_destination(profile: &TextLlmProfile) -> String {
    let host = url_host(profile.base_url.as_deref());
    if profile.is_local() {
        format!("your local server at {host}")
    } else if profile.id == "openrouter" {
        "OpenRouter (openrouter.ai)".to_owned()
    } else if profile.kind == REMOTE_HOST {
        "your paired computer".to_owned()
    } else if profile.id == "openai" {
        "OpenAI (api.openai.com)".to_owned()
    } else {
        format!("{} ({host})", profile.name)
    }
}

/// Returns `true` when sending text to `profile` leaves this computer.
#[must_use]
pub fn destination_is_remote(profile: &TextLlmProfile) -> bool {
    !profile.is_local()
}

/// Default cleanup model for built-in hosted endpoints (`""` for others).
#[must_use]
pub fn default_model_for_profile(profile: &TextLlmProfile) -> &'static str {
    match profile.id.as_str() {
        "openrouter" => DEFAULT_CLEANUP_OPENROUTER_MODEL,
        "openai" => DEFAULT_CLEANUP_OPENAI_MODEL,
        _ => "",
    }
}

/// Build per-request options for cleanup-style chat calls.
#[must_use]
pub fn chat_request_options(profile: &TextLlmProfile, reasoning: ReasoningEffort) -> Value {
    if reasoning == ReasoningEffort::Off
        || !matches!(profile.kind.as_str(), "openrouter" | "openai")
    {
        return serde_json::json!({ "temperature": 0 });
    }
    let level = reasoning_effort_str(reasoning);
    if profile.kind == "openrouter" {
        serde_json::json!({
            "extra_body": { "reasoning": { "effort": level } }
        })
    } else {
        serde_json::json!({
            "reasoning_effort": level
        })
    }
}

/// Canonical wire string for [`ReasoningEffort`].
#[must_use]
pub const fn reasoning_effort_str(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Off => "off",
        ReasoningEffort::Minimal => "minimal",
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::Xhigh => "xhigh",
        ReasoningEffort::Max => "max",
        ReasoningEffort::Ultra => "ultra",
    }
}

/// Parse a [`ReasoningEffort`] string (case-insensitive).
#[must_use]
pub fn parse_reasoning_effort(value: &str) -> Option<ReasoningEffort> {
    match value.trim().to_lowercase().as_str() {
        "off" => Some(ReasoningEffort::Off),
        "minimal" => Some(ReasoningEffort::Minimal),
        "low" => Some(ReasoningEffort::Low),
        "medium" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        "xhigh" => Some(ReasoningEffort::Xhigh),
        "max" => Some(ReasoningEffort::Max),
        "ultra" => Some(ReasoningEffort::Ultra),
        _ => None,
    }
}

/// Resolve the active cleanup provider ID from settings (falling back to `"openrouter"`).
#[must_use]
pub fn resolve_transcript_cleanup_provider(settings: &Value) -> String {
    let raw = settings
        .get("transcript_cleanup_provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if crate::agents::is_installed_cleanup_agent(raw) || raw == REMOTE_HOST {
        return raw.to_owned();
    }
    let model = settings
        .get("transcript_cleanup_model")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !raw.is_empty() && get_profile(Some(raw), settings).is_some() && !model.is_empty() {
        return raw.to_owned();
    }
    DEFAULT_CLEANUP_PROVIDER.to_owned()
}

/// Resolve the active cleanup model ID from settings.
/// Maps OpenAI's retired `"gpt-4o-mini"` to `"gpt-6-luna"` without mutating settings.
#[must_use]
pub fn resolve_transcript_cleanup_model(settings: &Value) -> String {
    let provider = resolve_transcript_cleanup_provider(settings);
    let raw = settings
        .get("transcript_cleanup_model")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if crate::agents::is_installed_cleanup_agent(&provider) || provider == REMOTE_HOST {
        return raw.to_owned();
    }
    if raw.is_empty() {
        return DEFAULT_CLEANUP_OPENROUTER_MODEL.to_owned();
    }
    if provider == "openai" && raw == "gpt-4o-mini" {
        return DEFAULT_CLEANUP_OPENAI_MODEL.to_owned();
    }
    raw.to_owned()
}

/// Resolve the active cleanup reasoning effort from settings (`Off` on unknown/missing).
#[must_use]
pub fn resolve_transcript_cleanup_reasoning(settings: &Value) -> ReasoningEffort {
    settings
        .get("transcript_cleanup_reasoning")
        .and_then(Value::as_str)
        .and_then(parse_reasoning_effort)
        .unwrap_or(ReasoningEffort::Off)
}

/// Resolve the active meeting LLM provider ID from settings.
#[must_use]
pub fn resolve_meeting_llm_provider(settings: &Value) -> String {
    let raw = settings
        .get("meeting_llm_provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let model = settings
        .get("meeting_llm_model")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !raw.is_empty() && get_profile(Some(raw), settings).is_some() && !model.is_empty() {
        return raw.to_owned();
    }
    DEFAULT_CLEANUP_PROVIDER.to_owned()
}

/// Meeting and cleanup model histories are independent, even for the same endpoint.
pub fn select_meeting_model(
    settings: &mut ow_core::settings::MeetingSettings,
    provider: Option<String>,
    model: Option<String>,
) {
    let memory = &mut settings.meeting_model_memory;
    let current = &settings.meeting_llm_provider;
    if !current.is_empty() && !settings.meeting_llm_model.trim().is_empty() {
        memory.insert(
            current.clone(),
            Value::String(settings.meeting_llm_model.clone()),
        );
    }
    if let Some(provider) = provider.filter(|id| id != current) {
        settings.meeting_llm_model = memory
            .get(&provider)
            .and_then(Value::as_str)
            .or_else(|| {
                builtin_profile(&provider)
                    .as_ref()
                    .map(default_model_for_profile)
            })
            .unwrap_or_default()
            .to_string();
        settings.meeting_llm_provider = provider;
    }
    if let Some(model) = model {
        settings.meeting_llm_model = model;
    }
    let provider = &settings.meeting_llm_provider;
    if !provider.is_empty() {
        memory.insert(
            provider.clone(),
            Value::String(settings.meeting_llm_model.clone()),
        );
    }
}

/// Resolve the active meeting LLM [`TextLlmProfile`] from settings.
#[must_use]
pub fn resolve_meeting_llm_profile(settings: &Value) -> TextLlmProfile {
    let provider = resolve_meeting_llm_provider(settings);
    get_profile(Some(&provider), settings)
        .or_else(|| builtin_profile(DEFAULT_CLEANUP_PROVIDER))
        .expect("openrouter builtin profile always exists")
}

/// Resolve the active meeting LLM model ID from settings.
#[must_use]
pub fn resolve_meeting_llm_model(settings: &Value) -> String {
    let raw = settings
        .get("meeting_llm_model")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        DEFAULT_CLEANUP_OPENROUTER_MODEL.to_owned()
    } else {
        raw.to_owned()
    }
}

/// Return all known profile IDs (built-ins followed by custom profiles in settings order).
#[must_use]
pub fn known_profile_ids(settings: &Value) -> Vec<String> {
    list_profiles(settings).into_iter().map(|p| p.id).collect()
}

/// User-facing display name for a provider ID (endpoint profile or installed coding agent).
#[must_use]
pub fn profile_display_name(profile_id: Option<&str>, settings: &Value) -> String {
    let Some(raw) = profile_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    if let Some(spec) = crate::agents::find_agent_spec(raw) {
        return spec.name.to_owned();
    }
    if let Some(profile) = get_profile(Some(raw), settings) {
        return profile.name;
    }
    raw.to_owned()
}

/// Resolve the effective API key for `profile`: returns `"dummy"` when no key variable is set,
/// otherwise returns the trimmed credential when present and non-empty.
#[must_use]
pub fn resolve_api_key(profile: &TextLlmProfile, resolved_key: Option<&str>) -> Option<String> {
    if !profile.requires_api_key() {
        return Some(AUTH_FREE_API_KEY.to_owned());
    }
    resolved_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Build a non-secret [`TextLlmSnapshot`] from a live [`TextLlmProfile`].
#[must_use]
pub fn snapshot_for_model(profile: &TextLlmProfile, model: &str) -> TextLlmSnapshot {
    let mut snapshot = snapshot_from_profile(profile);
    if let Ok(spec) = super::catalog::model_spec(profile, model) {
        snapshot.model_metadata = Some(model_metadata(model, &spec));
    }
    snapshot
}

fn model_metadata(model: &str, spec: &super::catalog::TextModelSpec) -> Value {
    use super::catalog::ReasoningFormat;
    let format = match spec.reasoning_format {
        ReasoningFormat::OpenAi => "openai",
        ReasoningFormat::DeepSeek => "deepseek",
        ReasoningFormat::Qwen => "qwen",
        ReasoningFormat::Anthropic => "anthropic",
        ReasoningFormat::Google => "google",
        ReasoningFormat::None => "",
    };
    serde_json::json!({
        "model": model,
        "protocol": spec.protocol.as_str(),
        "tools": spec.tools,
        "context_window": spec.context_window,
        "max_output_tokens": spec.max_output_tokens,
        "reasoning": spec.reasoning,
        "reasoning_format": format,
        "thinking_levels": spec.thinking_levels,
    })
}

/// Freeze just the connection, for records without a known model.
#[must_use]
pub fn snapshot_from_profile(profile: &TextLlmProfile) -> TextLlmSnapshot {
    TextLlmSnapshot {
        profile_id: profile.id.clone(),
        name: profile.name.clone(),
        kind: profile.kind.clone(),
        base_url: profile.base_url.clone(),
        api_key_env: profile.api_key_env.clone(),
        model_metadata: profile.model_metadata.clone(),
        protocol: profile.protocol,
    }
}

/// Resolve a profile by ID or fall back to the user's configured meeting endpoint (never a fixed cloud one).
#[must_use]
fn profile_or_meeting_default(profile_id: Option<&str>, settings: &Value) -> TextLlmProfile {
    if let Some(p) = get_profile(profile_id, settings) {
        return p;
    }
    resolve_meeting_llm_profile(settings)
}

/// Resolve a meeting's [`TextLlmSnapshot`], preferring `agent_endpoint_json`, then `agent_provider`,
/// then `fallback_provider`, and finally the user's configured meeting LLM endpoint.
#[must_use]
pub fn snapshot_from_meeting(
    meeting: Option<&Value>,
    settings: &Value,
    fallback_provider: &str,
) -> TextLlmSnapshot {
    if let Some(obj) = meeting.and_then(Value::as_object) {
        if let Some(raw_ep) = obj.get("agent_endpoint_json")
            && let Ok(Some(snap)) = TextLlmSnapshot::from_json(raw_ep)
        {
            return snap;
        }
        if let Some(prov) = obj
            .get("agent_provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return snapshot_from_profile(&profile_or_meeting_default(Some(prov), settings));
        }
    }
    let fb = fallback_provider.trim();
    snapshot_from_profile(&profile_or_meeting_default(
        (!fb.is_empty()).then_some(fb),
        settings,
    ))
}

/// Resolve a live [`TextLlmProfile`] from a saved agent config (`provider` + optional `endpoint` snapshot).
#[must_use]
pub fn profile_from_agent_config(
    provider: &str,
    endpoint: Option<&Value>,
    settings: &Value,
) -> TextLlmProfile {
    if let Some(raw_ep) = endpoint
        && let Ok(Some(snap)) = TextLlmSnapshot::from_json(raw_ep)
    {
        return snap.to_profile();
    }
    profile_or_meeting_default(Some(provider), settings)
}
