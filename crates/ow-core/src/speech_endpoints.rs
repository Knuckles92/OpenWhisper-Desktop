//! Cloud and self-hosted HTTP speech transcription endpoint configuration and helpers.
//!
//! Pure settings logic mirroring `services/speech_endpoints.py` (A12-46, A12-78) and
//! the shared URL/env validators from `services/text_llm.py`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Default OpenAI transcription model (`config.DEFAULT_API_MODEL`).
pub const DEFAULT_API_MODEL: &str = "gpt-transcribe";

/// Hosted endpoint HTTP timeout in seconds.
pub const HOSTED_TIMEOUT_S: u64 = 120;

/// Self-hosted endpoint HTTP timeout in seconds.
pub const SELF_HOSTED_TIMEOUT_S: u64 = 600;

/// ISO-8601 date on which legacy OpenAI speech models are retired (`2027-02-26`).
pub const OPENAI_RETIREMENT_DATE: &str = "2027-02-26";

/// OpenAI speech models retiring on [`OPENAI_RETIREMENT_DATE`].
pub const OPENAI_RETIRING_MODELS: &[&str] =
    &["gpt-4o-transcribe", "gpt-4o-mini-transcribe", "whisper-1"];

/// Configured speech transcription endpoint (`services/speech_endpoints.py::SpeechEndpoint`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechEndpoint {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: Option<String>,
    pub api_key_env: String,
    pub builtin: bool,
    pub default_model: String,
    pub configurable: bool,
    pub description: String,
    pub models_path: Option<String>,
    pub known_models: Vec<String>,
    pub auto_language: Option<String>,
}

impl SpeechEndpoint {
    /// Returns `true` for the built-in OpenAI preset.
    #[must_use]
    pub fn is_openai(&self) -> bool {
        self.id == "openai"
    }

    /// Returns `true` when this endpoint targets a loopback host (`127.0.0.1`, `localhost`, `::1`).
    #[must_use]
    pub fn is_local(&self) -> bool {
        is_loopback_url(self.base_url.as_deref())
    }

    /// Returns `true` when this endpoint has enough connection information to be selected.
    #[must_use]
    pub fn is_configured(&self) -> bool {
        self.is_openai() || self.base_url.as_deref().is_some_and(|u| !u.is_empty())
    }

    /// Returns `true` for self-hosted presets (configurable non-custom preset or loopback address).
    ///
    /// Custom endpoints are decided by their configured address alone (A12-78).
    #[must_use]
    pub fn self_hosted(&self) -> bool {
        if self.id == "custom" {
            self.is_local()
        } else {
            self.configurable || self.is_local()
        }
    }

    /// Request timeout in seconds (`600` for self-hosted, `120` for hosted).
    #[must_use]
    pub fn timeout_s(&self) -> u64 {
        if self.self_hosted() {
            SELF_HOSTED_TIMEOUT_S
        } else {
            HOSTED_TIMEOUT_S
        }
    }
}

/// Ordered preset IDs matching `services/speech_endpoints.py::ENDPOINTS`.
pub const SPEECH_ENDPOINT_IDS: &[&str] = &[
    "openai",
    "groq",
    "assemblyai",
    "cohere",
    "gemini",
    "speaches",
    "localai",
    "vllm",
    "whisper_cpp",
    "custom",
];

fn preset_endpoint(id: &str) -> Option<SpeechEndpoint> {
    let ep = match id {
        "assemblyai" | "cohere" | "gemini" => {
            let preset = crate::catalog::find_cloud_endpoint(id)?;
            SpeechEndpoint {
                id: id.into(),
                name: preset.name.into(),
                kind: id.into(),
                base_url: preset.base_url.map(str::to_owned),
                api_key_env: preset.api_key_env.into(),
                builtin: true,
                default_model: preset.default_model.into(),
                configurable: false,
                description: preset.description.into(),
                models_path: None,
                known_models: preset.known_models.iter().map(|s| (*s).to_owned()).collect(),
                auto_language: None,
            }
        }
        "openai" => SpeechEndpoint {
            id: "openai".to_owned(),
            name: "OpenAI".to_owned(),
            kind: "openai".to_owned(),
            base_url: None,
            api_key_env: "OPENAI_API_KEY".to_owned(),
            builtin: true,
            default_model: DEFAULT_API_MODEL.to_owned(),
            configurable: false,
            description: "OpenAI's transcription models. Needs an OpenAI API key.".to_owned(),
            models_path: None,
            known_models: vec![
                "gpt-transcribe".to_owned(),
                "gpt-4o-transcribe".to_owned(),
                "gpt-4o-mini-transcribe".to_owned(),
                "whisper-1".to_owned(),
                "gpt-6.3-astra".to_owned(),
            ],
            auto_language: None,
        },
        "groq" => SpeechEndpoint {
            id: "groq".to_owned(),
            name: "Groq".to_owned(),
            kind: "groq".to_owned(),
            base_url: Some("https://api.groq.com/openai/v1".to_owned()),
            api_key_env: "GROQ_API_KEY".to_owned(),
            builtin: true,
            default_model: "whisper-large-v3-turbo".to_owned(),
            configurable: false,
            description: "Open-weights Whisper models hosted by Groq. Needs a Groq API key."
                .to_owned(),
            models_path: None,
            known_models: vec![
                "whisper-large-v3-turbo".to_owned(),
                "whisper-large-v3".to_owned(),
            ],
            auto_language: None,
        },
        "speaches" => SpeechEndpoint {
            id: "speaches".to_owned(),
            name: "Speaches".to_owned(),
            kind: "speaches".to_owned(),
            base_url: Some("http://127.0.0.1:8000/v1".to_owned()),
            api_key_env: String::new(),
            builtin: true,
            default_model: "Systran/faster-whisper-small".to_owned(),
            configurable: true,
            description: "A Speaches server. Lists the models it has downloaded.".to_owned(),
            models_path: Some("/models".to_owned()),
            known_models: Vec::new(),
            auto_language: None,
        },
        "localai" => SpeechEndpoint {
            id: "localai".to_owned(),
            name: "LocalAI".to_owned(),
            kind: "localai".to_owned(),
            base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
            api_key_env: String::new(),
            builtin: true,
            default_model: "whisper-1".to_owned(),
            configurable: true,
            description: "A LocalAI server with a transcription model installed.".to_owned(),
            models_path: Some("/models/capabilities".to_owned()),
            known_models: Vec::new(),
            auto_language: None,
        },
        "vllm" => SpeechEndpoint {
            id: "vllm".to_owned(),
            name: "vLLM".to_owned(),
            kind: "vllm".to_owned(),
            base_url: Some("http://127.0.0.1:8000/v1".to_owned()),
            api_key_env: String::new(),
            builtin: true,
            default_model: "openai/whisper-large-v3-turbo".to_owned(),
            configurable: true,
            description: "A vLLM server running a Whisper model (vllm serve).".to_owned(),
            models_path: Some("/models".to_owned()),
            known_models: Vec::new(),
            auto_language: None,
        },
        "whisper_cpp" => SpeechEndpoint {
            id: "whisper_cpp".to_owned(),
            name: "whisper.cpp".to_owned(),
            kind: "whisper_cpp".to_owned(),
            base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
            api_key_env: String::new(),
            builtin: true,
            default_model: "whisper-1".to_owned(),
            configurable: true,
            description: "whisper.cpp's whisper-server, started with --inference-path /v1/audio/transcriptions.".to_owned(),
            models_path: None,
            known_models: Vec::new(),
            auto_language: Some("auto".to_owned()),
        },
        "custom" => SpeechEndpoint {
            id: "custom".to_owned(),
            name: "Custom server".to_owned(),
            kind: "custom".to_owned(),
            base_url: None,
            api_key_env: String::new(),
            builtin: false,
            default_model: "whisper-1".to_owned(),
            configurable: true,
            description: "Any server with an OpenAI-compatible /audio/transcriptions route."
                .to_owned(),
            models_path: Some("/models".to_owned()),
            known_models: Vec::new(),
            auto_language: None,
        },
        _ => return None,
    };
    Some(ep)
}

// ---------------------------------------------------------------------------
// URL & environment variable validation (matching services/text_llm.py)
// ---------------------------------------------------------------------------

struct ParsedUrl<'a> {
    scheme_lower: String,
    authority: &'a str,
    host: &'a str,
    path: &'a str,
    has_userinfo: bool,
    has_query: bool,
    has_fragment: bool,
    has_params: bool,
}

fn parse_http_url(raw: &str) -> Result<ParsedUrl<'_>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Base URL is required.".to_owned());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Base URL must use http or https.".to_owned());
    }
    let Some((scheme_raw, after_scheme)) = trimmed.split_once("://") else {
        return Err("Base URL must use http or https.".to_owned());
    };
    let scheme_lower = scheme_raw.to_ascii_lowercase();
    if scheme_lower != "http" && scheme_lower != "https" {
        return Err("Base URL must use http or https.".to_owned());
    }

    let (before_frag, has_fragment) = match after_scheme.split_once('#') {
        Some((l, _)) => (l, true),
        None => (after_scheme, false),
    };
    let (before_query, has_query) = match before_frag.split_once('?') {
        Some((l, _)) => (l, true),
        None => (before_frag, false),
    };
    let (authority, path) = match before_query.find('/') {
        Some(idx) => (&before_query[..idx], &before_query[idx..]),
        None => (before_query, ""),
    };
    let has_params = path.contains(';');

    if authority.is_empty() {
        return Err("Base URL is missing a host.".to_owned());
    }
    let (has_userinfo, hostport) = match authority.rsplit_once('@') {
        Some((_, hp)) => (true, hp),
        None => (false, authority),
    };
    if hostport.is_empty() {
        return Err("Base URL is missing a host.".to_owned());
    }

    let host = if let Some(rest) = hostport.strip_prefix('[') {
        let Some((ipv6, after_bracket)) = rest.split_once(']') else {
            return Err("Base URL has an invalid IPv6 host.".to_owned());
        };
        if ipv6.is_empty() {
            return Err("Base URL is missing a host.".to_owned());
        }
        if let Some(port_str) = after_bracket.strip_prefix(':') {
            validate_port(port_str)?;
        } else if !after_bracket.is_empty() {
            return Err("Base URL has an invalid host.".to_owned());
        }
        ipv6
    } else {
        if hostport.contains('[') || hostport.contains(']') {
            return Err("Base URL has an invalid host.".to_owned());
        }
        if let Some((h, port_str)) = hostport.rsplit_once(':') {
            validate_port(port_str)?;
            h
        } else {
            hostport
        }
    };

    if host.is_empty() {
        return Err("Base URL is missing a host.".to_owned());
    }

    Ok(ParsedUrl {
        scheme_lower,
        authority,
        host,
        path,
        has_userinfo,
        has_query,
        has_fragment,
        has_params,
    })
}

fn validate_port(port_str: &str) -> Result<u16, String> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Base URL has an invalid port.".to_owned());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "Base URL has an invalid port.".to_owned())?;
    if port == 0 {
        return Err("Base URL has an invalid port.".to_owned());
    }
    Ok(port)
}

/// Validate and normalize an `http(s)` base URL (`services/text_llm.py::normalize_base_url`).
///
/// Rejects empty strings, non-`http(s)` schemes, missing hosts, credentials (`user:pw@`),
/// query strings (`?`), fragments (`#`), path params (`;`), malformed IPv6 brackets,
/// and control/whitespace characters. Lowercases the scheme and strips trailing `/`.
pub fn normalize_base_url(url: &str) -> Result<String, String> {
    let parsed = parse_http_url(url)?;
    if parsed.has_userinfo {
        return Err("Use a server URL without credentials.".to_owned());
    }
    if parsed.has_query || parsed.has_fragment || parsed.has_params {
        return Err("Use a server URL without query parameters or fragments.".to_owned());
    }
    let path_trimmed = parsed.path.trim_end_matches('/');
    Ok(format!(
        "{}://{}{}",
        parsed.scheme_lower, parsed.authority, path_trimmed
    ))
}

/// Validate a speech server URL (`services/speech_endpoints.py::valid_server_url`).
pub fn valid_server_url(url: &str) -> Result<String, String> {
    normalize_base_url(url)
}

/// Validate an API key environment variable name (`""` or `[A-Z_][A-Z0-9_]*`).
pub fn validate_api_key_env(name: &str) -> Result<String, String> {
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
        return Err(
            "API key variable must be empty or an uppercase identifier (A-Z, digits, underscore)."
                .to_owned(),
        );
    }
    Ok(cleaned.to_owned())
}

/// Configurable servers do not share accounts with hosted providers, text
/// servers or other deployments using the same environment variable name.
pub const SERVER_KEY_PREFIX: &str = "speech_server_";

#[must_use]
pub fn credential_account(ep: &SpeechEndpoint) -> Option<String> {
    if !ep.configurable || ep.api_key_env.is_empty() {
        return None;
    }
    let url = valid_server_url(ep.base_url.as_deref()?).ok()?;
    let scope = serde_json::json!([ep.id, url, ep.api_key_env]);
    Some(format!(
        "{SERVER_KEY_PREFIX}{}",
        crate::identity::sha256_hex(scope.to_string().as_bytes())
    ))
}

/// A user-named process variable is a fallback for self-hosted servers.
/// Never forward a built-in credential just because an imported setting
/// happens to reference its name. An explicit server-specific save is safe.
#[must_use]
pub fn server_environment_name(name: &str) -> Option<&str> {
    if name.is_empty()
        || name.starts_with("OPENWHISPER_")
        || matches!(
            name,
            "OPENAI_API_KEY"
                | "OPENROUTER_API_KEY"
                | "ANTHROPIC_API_KEY"
                | "GEMINI_API_KEY"
                | "GOOGLE_API_KEY"
                | "GROQ_API_KEY"
                | "OPENCODE_GO_API_KEY"
                | "OPENCODE_ZEN_API_KEY"
                | "ASSEMBLYAI_API_KEY"
                | "COHERE_API_KEY"
                | "TYPESAFE_API_KEY"
                | "HF_TOKEN"
        )
    {
        return None;
    }
    Some(name)
}

#[must_use]
pub fn keyed_servers(s: &crate::settings::SpeechSettings) -> Vec<(String, SpeechEndpoint)> {
    let doc = speech_values(s);
    SPEECH_ENDPOINT_IDS
        .iter()
        .filter_map(|id| {
            let ep = configured_endpoint(id, &doc);
            Some((credential_account(&ep)?, ep))
        })
        .collect()
}

/// Returns `true` if `url` points to a loopback host (`127.0.0.1`, `localhost`, or `::1`).
#[must_use]
pub fn is_loopback_url(url: Option<&str>) -> bool {
    let Some(raw) = url else {
        return false;
    };
    let Ok(parsed) = parse_http_url(raw) else {
        return false;
    };
    let host_lower = parsed.host.to_ascii_lowercase();
    host_lower == "127.0.0.1" || host_lower == "localhost" || host_lower == "::1"
}

// ---------------------------------------------------------------------------
// Endpoint resolution, destinations, credentials, and settings mutators
// ---------------------------------------------------------------------------

fn saved_server_entry<'a>(
    settings: &'a Value,
    endpoint_id: &str,
) -> Option<&'a Map<String, Value>> {
    settings
        .as_object()?
        .get("api_transcription_servers")?
        .as_object()?
        .get(endpoint_id)?
        .as_object()
}

/// Build the configured [`SpeechEndpoint`] for `endpoint_id` from a settings JSON object.
///
/// Unknown IDs fall back to `"openai"`; invalid saved URLs or env var names fall back to the
/// preset defaults (`services/speech_endpoints.py::configured_endpoint`).
#[must_use]
pub fn configured_endpoint(endpoint_id: &str, settings: &Value) -> SpeechEndpoint {
    let mut ep = preset_endpoint(endpoint_id)
        .unwrap_or_else(|| preset_endpoint("openai").expect("openai preset exists"));
    if !ep.configurable {
        return ep;
    }
    let Some(saved) = saved_server_entry(settings, &ep.id) else {
        return ep;
    };
    if let Some(raw_url) = saved.get("base_url").and_then(Value::as_str)
        && let Ok(valid) = valid_server_url(raw_url)
    {
        ep.base_url = Some(valid);
    }
    if let Some(raw_env) = saved.get("api_key_env").and_then(Value::as_str)
        && let Ok(valid) = validate_api_key_env(raw_env)
    {
        ep.api_key_env = valid;
    }
    ep
}

/// Resolve the currently selected [`SpeechEndpoint`] from settings.
///
/// Falls back to `"openai"` when the saved ID is unknown or unconfigured (e.g. `"custom"` with no URL).
#[must_use]
pub fn selected_endpoint(settings: &Value) -> SpeechEndpoint {
    let id = settings
        .as_object()
        .and_then(|obj| obj.get("api_transcription_endpoint"))
        .and_then(Value::as_str)
        .unwrap_or("openai");
    let ep = configured_endpoint(id, settings);
    if ep.is_configured() {
        ep
    } else {
        configured_endpoint("openai", settings)
    }
}

/// Returns `true` if `model` is a retiring OpenAI model on or after `today` (`YYYY-MM-DD`).
#[must_use]
pub fn is_openai_model_retired(model: &str, today: &str) -> bool {
    today >= OPENAI_RETIREMENT_DATE && OPENAI_RETIRING_MODELS.contains(&model)
}

/// Resolve the active model name for `endpoint` given `settings` and ISO date `today` (`YYYY-MM-DD`).
#[must_use]
pub fn endpoint_model(endpoint: &SpeechEndpoint, settings: &Value, today: &str) -> String {
    if endpoint.is_openai() {
        if let Some(raw) = settings
            .as_object()
            .and_then(|o| o.get("api_transcription_model"))
            .and_then(Value::as_str)
        {
            let trimmed = raw.trim();
            if endpoint.known_models.iter().any(|m| m == trimmed) {
                return if is_openai_model_retired(trimmed, today) {
                    endpoint.default_model.clone()
                } else {
                    trimmed.to_owned()
                };
            }
        }
        if let Some(legacy) = settings
            .as_object()
            .and_then(|o| o.get("selected_model"))
            .and_then(Value::as_str)
        {
            let mapped = match legacy {
                "api_whisper" => Some("whisper-1"),
                "api_gpt4o" => Some("gpt-4o-transcribe"),
                "api_gpt4o_mini" => Some("gpt-4o-mini-transcribe"),
                _ => None,
            };
            if let Some(model) = mapped {
                return if is_openai_model_retired(model, today) {
                    endpoint.default_model.clone()
                } else {
                    model.to_owned()
                };
            }
        }
        return endpoint.default_model.clone();
    }

    if let Some(saved) = saved_server_entry(settings, &endpoint.id)
        && let Some(raw) = saved.get("model").and_then(Value::as_str)
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && (endpoint.configurable || endpoint.known_models.iter().any(|m| m == trimmed))
        {
            return trimmed.to_owned();
        }
    }
    endpoint.default_model.clone()
}

/// Resolve the active transcription model for the selected endpoint on `today` (`YYYY-MM-DD`).
#[must_use]
pub fn selected_model(settings: &Value, today: &str) -> String {
    let ep = selected_endpoint(settings);
    endpoint_model(&ep, settings, today)
}

/// Human-readable destination label for `endpoint` (`services/speech_endpoints.py::destination`).
#[must_use]
pub fn destination(endpoint: &SpeechEndpoint) -> String {
    if endpoint.is_openai() {
        return "OpenAI".to_owned();
    }
    if !endpoint.configurable {
        return endpoint.name.clone();
    }
    let Some(url) = endpoint.base_url.as_deref() else {
        return endpoint.name.clone();
    };
    let host_display = parse_http_url(url)
        .map(|p| p.authority.to_owned())
        .unwrap_or_else(|_| url.to_owned());
    if endpoint.id == "custom" {
        host_display
    } else {
        format!("{} ({host_display})", endpoint.name)
    }
}

/// Privacy-disclosure sentence explaining where audio is sent
/// (`services/speech_endpoints.py::audio_destination_sentence`).
#[must_use]
pub fn audio_destination_sentence(endpoint: &SpeechEndpoint) -> String {
    let dest = destination(endpoint);
    if endpoint.is_local() {
        format!("Audio stays on this computer: it goes to {dest}.")
    } else {
        format!("Audio is uploaded to {dest}.")
    }
}

/// Return `(api_key_env, endpoint_name)` pairs for all configured speech endpoints that use an API key
/// (`services/speech_endpoints.py::credential_owners`).
#[must_use]
pub fn credential_owners(settings: &Value) -> Vec<(String, String)> {
    let mut owners = Vec::new();
    for &id in SPEECH_ENDPOINT_IDS {
        let ep = configured_endpoint(id, settings);
        if !ep.api_key_env.is_empty() {
            owners.push((ep.api_key_env, ep.name));
        }
    }
    owners
}

/// Filter predicate for `/models` or `/models/capabilities` JSON items
/// (`services/speech_endpoints.py::_is_speech_model`).
#[must_use]
pub fn is_speech_model(item: &Value) -> bool {
    let Some(obj) = item.as_object() else {
        return true;
    };
    if let Some(task) = obj.get("task").and_then(Value::as_str)
        && !task.is_empty()
    {
        return task == "automatic-speech-recognition";
    }
    if let Some(caps) = obj.get("capabilities").and_then(Value::as_array)
        && !caps.is_empty()
    {
        return caps.iter().any(|c| c.as_str() == Some("transcript"));
    }
    true
}

/// Offline model list for endpoints that answer without an HTTP request
/// (`services/speech_endpoints.py::list_models`).
#[must_use]
pub fn list_models(endpoint: &SpeechEndpoint, today: &str) -> Vec<String> {
    if endpoint.is_openai() {
        return endpoint
            .known_models
            .iter()
            .filter(|m| !is_openai_model_retired(m, today))
            .cloned()
            .collect();
    }
    endpoint.known_models.clone()
}

/// Persist the selected speech transcription endpoint ID into `settings`
/// (`services/speech_endpoints.py::save_selection`).
pub fn save_selection(settings: &mut Value, endpoint_id: &str) -> Result<(), String> {
    if preset_endpoint(endpoint_id).is_none() {
        return Err(format!("Unknown transcription server: {endpoint_id}"));
    }
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "api_transcription_endpoint".to_owned(),
            Value::String(endpoint_id.to_owned()),
        );
    }
    Ok(())
}

/// Persist the selected transcription model for `endpoint_id` into `settings`
/// (`services/speech_endpoints.py::save_model`).
pub fn save_model(settings: &mut Value, endpoint_id: &str, model: &str) -> Result<(), String> {
    let Some(preset) = preset_endpoint(endpoint_id) else {
        return Err(format!("Unknown transcription server: {endpoint_id}"));
    };
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Err("Enter a model id.".to_owned());
    }
    if preset.is_openai() {
        if !preset.known_models.iter().any(|m| m == trimmed) {
            return Err(format!("OpenAI has no transcription model {trimmed}."));
        }
        if !settings.is_object() {
            *settings = Value::Object(Map::new());
        }
        if let Some(obj) = settings.as_object_mut() {
            obj.insert(
                "api_transcription_model".to_owned(),
                Value::String(trimmed.to_owned()),
            );
        }
        return Ok(());
    }
    if !preset.configurable && !preset.known_models.iter().any(|m| m == trimmed) {
        return Err(format!("{} can't be edited.", preset.name));
    }

    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    let root = settings.as_object_mut().expect("settings is object");
    if !root
        .get("api_transcription_servers")
        .is_some_and(Value::is_object)
    {
        root.insert(
            "api_transcription_servers".to_owned(),
            Value::Object(Map::new()),
        );
    }
    let servers = root
        .get_mut("api_transcription_servers")
        .and_then(Value::as_object_mut)
        .expect("servers is object");
    if !servers.get(endpoint_id).is_some_and(Value::is_object) {
        servers.insert(endpoint_id.to_owned(), Value::Object(Map::new()));
    }
    let entry = servers
        .get_mut(endpoint_id)
        .and_then(Value::as_object_mut)
        .expect("server entry is object");
    entry.insert("model".to_owned(), Value::String(trimmed.to_owned()));
    Ok(())
}

/// Non-secret destination information for the speech picker. Keys stay in
/// the operating system store or the configured environment variable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SpeechChoice {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key_env: String,
    pub credential_provider: Option<String>,
    pub model: String,
    pub models: Vec<String>,
    pub configurable: bool,
    pub destination: String,
    pub discovery: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SpeechServerEdit {
    pub id: String,
    pub model: String,
    pub base_url: String,
    pub api_key_env: String,
}

fn speech_values(s: &crate::settings::SpeechSettings) -> Value {
    // Older Rust versions kept the selected API model in local_asr_models.
    let legacy = s
        .local_asr_models
        .get("api")
        .filter(|_| s.api_transcription_endpoint == "openai");
    serde_json::json!({
        "api_transcription_endpoint":s.api_transcription_endpoint,
        "api_transcription_model":legacy.unwrap_or(&s.api_transcription_model),
        "api_transcription_servers":s.api_transcription_servers,
    })
}

#[must_use]
pub fn choices(s: &crate::settings::SpeechSettings, today: &str) -> Vec<SpeechChoice> {
    let doc = speech_values(s);
    SPEECH_ENDPOINT_IDS
        .iter()
        .map(|id| {
            let ep = configured_endpoint(id, &doc);
            SpeechChoice {
                credential_provider: credential_account(&ep),
                model: endpoint_model(&ep, &doc, today),
                models: list_models(&ep, today),
                destination: audio_destination_sentence(&ep),
                discovery: ep.models_path.is_some(),
                id: ep.id,
                name: ep.name,
                configurable: ep.configurable,
                base_url: ep.base_url.unwrap_or_default(),
                api_key_env: ep.api_key_env,
            }
        })
        .collect()
}

#[must_use]
pub fn current(s: &crate::settings::SpeechSettings, today: &str) -> (SpeechEndpoint, String) {
    let doc = speech_values(s);
    let ep = selected_endpoint(&doc);
    let model = endpoint_model(&ep, &doc, today);
    (ep, model)
}

pub fn apply_choice(
    s: &mut crate::settings::SpeechSettings,
    id: &str,
    model: Option<&str>,
    server: Option<&SpeechServerEdit>,
    today: &str,
) -> Result<(), String> {
    let mut doc = speech_values(s);
    save_selection(&mut doc, id)?;
    if let Some(edit) = server {
        if id != edit.id {
            return Err("The selected speech server changed.".into());
        }
        save_server(&mut doc, id, &edit.base_url, &edit.api_key_env, &edit.model)?;
    } else if let Some(model) = model {
        save_model(&mut doc, id, model)?;
    }
    let endpoint = configured_endpoint(id, &doc);
    if !endpoint.is_configured() {
        return Err("Enter a transcription server URL.".into());
    }
    let active = endpoint_model(&endpoint, &doc, today);
    if active.is_empty() {
        return Err("Enter a model ID.".into());
    }
    s.api_transcription_endpoint = id.into();
    if id == "openai" {
        s.api_transcription_model = active;
    } else if let Some(saved) = doc["api_transcription_model"].as_str() {
        s.api_transcription_model = saved.to_owned();
    }
    s.api_transcription_servers = serde_json::from_value(doc["api_transcription_servers"].take())
        .map_err(|e| e.to_string())?;
    s.local_asr_models.remove("api");
    Ok(())
}

/// Validate and persist self-hosted/custom server settings for `endpoint_id` into `settings`
/// (`services/speech_endpoints.py::save_server`).
pub fn save_server(
    settings: &mut Value,
    endpoint_id: &str,
    base_url: &str,
    api_key_env: &str,
    model: &str,
) -> Result<(), String> {
    let Some(preset) = preset_endpoint(endpoint_id) else {
        return Err(format!("Unknown transcription server: {endpoint_id}"));
    };
    if !preset.configurable {
        return Err(format!("{} can't be edited.", preset.name));
    }
    let normalized_url = valid_server_url(base_url)?;
    let valid_env = validate_api_key_env(api_key_env)?;
    let trimmed_model = model.trim();
    if trimmed_model.is_empty() {
        return Err("Enter a model id.".to_owned());
    }

    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    let root = settings.as_object_mut().expect("settings is object");
    if !root
        .get("api_transcription_servers")
        .is_some_and(Value::is_object)
    {
        root.insert(
            "api_transcription_servers".to_owned(),
            Value::Object(Map::new()),
        );
    }
    let servers = root
        .get_mut("api_transcription_servers")
        .and_then(Value::as_object_mut)
        .expect("servers is object");
    let mut entry = Map::new();
    entry.insert("base_url".to_owned(), Value::String(normalized_url));
    if !valid_env.is_empty() {
        entry.insert("api_key_env".to_owned(), Value::String(valid_env));
    }
    entry.insert("model".to_owned(), Value::String(trimmed_model.to_owned()));
    servers.insert(endpoint_id.to_owned(), Value::Object(entry));
    Ok(())
}
