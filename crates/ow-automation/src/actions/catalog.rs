//! OpenWhisper Action catalog, presets, link expansion, parameter validation, and context shaping
//! (`services/actions/model.py`).

use std::collections::{BTreeMap, HashSet};

use ow_core::AppSettings;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::error::{AutomationError, AutomationResult};
use crate::hooks::models::{
    PROGRAM_TIMEOUT_DEFAULT_SECS, PROGRAM_TIMEOUT_MAX_SECS, check_program_path_and_args,
    is_absolute_program_path, validate_url,
};

pub const MAX_ACTIONS: usize = 50;
pub const ACTION_NAME_MAX_CHARS: usize = 80;
pub const ACTION_DESCRIPTION_MAX_CHARS: usize = 300;
pub const MAX_SPOKEN_NAMES: usize = 8;
pub const SPOKEN_NAME_MAX_CHARS: usize = 40;
pub const LINK_TEMPLATE_MAX_CHARS: usize = 2000;
pub const CLAUDE_APP_TEXT_MAX: usize = 14_000;
pub(super) const LINK_MAX_CHARS: usize = 30_000;
pub const AGENT_ACTION_ID: &str = "agent";

/// Fixed frame around selected text passed to an installed coding agent (`<context source="OpenWhisper">`).
pub const CONTEXT_OPEN: &str = r#"<context source="OpenWhisper">"#;
pub const CONTEXT_CLOSE: &str = "</context>";

/// Link schemes an `OpenUrl` action is never permitted to launch.
pub const REFUSED_LINK_SCHEMES: &[&str] =
    &["file", "javascript", "data", "vbscript", "about", "blob"];

/// Supported installed coding agent identifiers.
pub const INSTALLED_AGENTS: &[&str] = &["claude_code", "codex", "opencode_cli"];
pub(crate) const HOST_ASK_ONLY: &str = "Paired host actions only support Quick answer mode.";

/// Human display name for an installed coding agent ID.
#[must_use]
pub fn agent_display_name(agent_id: &str) -> &'static str {
    match agent_id {
        "claude_code" => "Claude Code",
        "codex" => "Codex",
        "opencode_cli" => "OpenCode",
        ow_core::host_jobs::REMOTE_HOST => "Paired host",
        _ => "coding agent",
    }
}

/// Credential key name for a webhook action's signing secret (`OPENWHISPER_ACTION_SECRET_<id>`).
#[must_use]
pub fn action_secret_name(action_id: &str) -> String {
    format!("OPENWHISPER_ACTION_SECRET_{action_id}")
}

/// Generate a fresh 12-hex-character action ID.
#[must_use]
pub fn new_action_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    hex[..12].to_owned()
}

/// Action kinds supported by OpenWhisper.
///
/// Serializes to OpenWhisper's canonical wire strings (`clipboard`, `webhook`, `open_link`,
/// `program`, `agent`, `channel`, `scripts`) while accepting descriptive Rust aliases on input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum ActionKind {
    #[serde(rename = "clipboard", alias = "copy_only")]
    CopyOnly,
    #[serde(rename = "webhook")]
    Webhook,
    #[serde(rename = "open_link", alias = "open_url")]
    OpenUrl,
    #[serde(rename = "program", alias = "run_program")]
    RunProgram,
    #[serde(rename = "agent", alias = "installed_agent")]
    InstalledAgent,
    #[serde(rename = "channel", alias = "claude_channel")]
    ClaudeChannel,
    #[serde(rename = "scripts")]
    Scripts,
}

impl ActionKind {
    /// Canonical wire string matching `services/actions/model.py::ActionKind`.
    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::CopyOnly => "clipboard",
            Self::Webhook => "webhook",
            Self::OpenUrl => "open_link",
            Self::RunProgram => "program",
            Self::InstalledAgent => "agent",
            Self::ClaudeChannel => "channel",
            Self::Scripts => "scripts",
        }
    }

    /// Returns `true` for kinds that send words directly to a coding agent (`agent` or `channel`).
    #[must_use]
    pub const fn is_agent_kind(self) -> bool {
        matches!(self, Self::InstalledAgent | Self::ClaudeChannel)
    }
}

/// Where an action's reply/output should be routed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutput {
    #[default]
    None,
    Paste,
    Scratchpad,
    Notice,
    Clipboard,
}

impl ActionOutput {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Paste => "paste",
            Self::Scratchpad => "scratchpad",
            Self::Notice => "notice",
            Self::Clipboard => "clipboard",
        }
    }

    pub fn parse(raw: &str) -> AutomationResult<Self> {
        match raw.trim() {
            "none" => Ok(Self::None),
            "paste" => Ok(Self::Paste),
            "scratchpad" => Ok(Self::Scratchpad),
            "notice" => Ok(Self::Notice),
            "clipboard" => Ok(Self::Clipboard),
            _ => Err(AutomationError::validation("Choose where the answer goes.")),
        }
    }
}

/// Execution mode for an `InstalledAgent` action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentActionMode {
    #[default]
    Handoff,
    Ask,
}

impl AgentActionMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Handoff => "handoff",
            Self::Ask => "ask",
        }
    }
}

/// Target surface for an `InstalledAgent` handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSurface {
    #[default]
    Auto,
    App,
    Terminal,
}

/// How dictated words are shaped before reaching an action.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum ActionShaping {
    Raw,
    #[default]
    Cleanup,
    Profile(String),
    Transform(String),
}

impl ActionShaping {
    #[must_use]
    pub fn to_wire(&self) -> String {
        match self {
            Self::Raw => "raw".to_owned(),
            Self::Cleanup => "cleanup".to_owned(),
            Self::Profile(id) => format!("profile:{id}"),
            Self::Transform(id) => format!("transform:{id}"),
        }
    }

    pub fn parse(raw: &str) -> AutomationResult<Self> {
        let trimmed = raw.trim();
        if trimmed == "raw" {
            return Ok(Self::Raw);
        }
        if trimmed.is_empty() || trimmed == "cleanup" {
            return Ok(Self::Cleanup);
        }
        if let Some(id) = trimmed.strip_prefix("profile:")
            && !id.trim().is_empty()
        {
            return Ok(Self::Profile(id.trim().to_owned()));
        }
        if let Some(id) = trimmed.strip_prefix("transform:")
            && !id.trim().is_empty()
        {
            return Ok(Self::Transform(id.trim().to_owned()));
        }
        Err(AutomationError::validation(
            "Choose how the words are prepared.",
        ))
    }
}

impl Serialize for ActionShaping {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_wire())
    }
}

impl<'de> Deserialize<'de> for ActionShaping {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::parse(&s).unwrap_or(Self::Cleanup))
    }
}

/// A saved OpenWhisper Action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Action {
    pub id: String,
    pub name: String,
    pub kind: ActionKind,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    #[serde(default)]
    pub hotkey: String,
    #[serde(default)]
    #[cfg_attr(feature = "bindings", specta(type = String))]
    pub shaping: ActionShaping,
    #[serde(default)]
    pub spoken_names: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

impl Action {
    /// Fetch a string parameter with kind-appropriate default.
    #[must_use]
    pub fn param_str(&self, key: &str) -> String {
        if let Some(val) = self.params.get(key).and_then(Value::as_str) {
            return val.trim().to_owned();
        }
        default_param(self.kind, key)
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// Fetch a boolean parameter with kind-appropriate default.
    #[must_use]
    pub fn param_bool(&self, key: &str) -> bool {
        if let Some(val) = self.params.get(key).and_then(Value::as_bool) {
            return val;
        }
        default_param(self.kind, key)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Fetch a `u32` parameter with kind-appropriate default.
    #[must_use]
    pub fn param_u32(&self, key: &str) -> u32 {
        if let Some(val) = self.params.get(key).and_then(Value::as_u64) {
            return u32::try_from(val).unwrap_or(u32::MAX);
        }
        default_param(self.kind, key)
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0)
    }

    /// Fetch a string list parameter (e.g. program `args`).
    #[must_use]
    pub fn param_str_list(&self, key: &str) -> Vec<String> {
        self.params
            .get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .take(32)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Output routing target configured for this action.
    #[must_use]
    pub fn output_target(&self) -> ActionOutput {
        let raw = self.param_str("output");
        ActionOutput::parse(&raw).unwrap_or(ActionOutput::None)
    }

    /// Redacted public view exposed by the Live API and MCP (`Action.public_dict()`).
    ///
    /// Never reveals URLs, local program paths, folders, or arguments.
    #[must_use]
    pub fn public_view(&self) -> PublicAction {
        let (agent, mode) = if self.kind == ActionKind::InstalledAgent {
            (Some(self.param_str("agent")), Some(self.param_str("mode")))
        } else {
            (None, None)
        };
        PublicAction {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind,
            description: self.description.clone(),
            spoken_names: self.spoken_names.clone(),
            hotkey: self.hotkey.clone(),
            shaping: self.shaping.to_wire(),
            enabled: self.enabled,
            agent,
            mode,
        }
    }

    /// Normalize parameters so unknown keys are dropped and types are coerced.
    #[must_use]
    pub fn normalized(&self) -> Self {
        let params = sanitize_params(self.kind, &self.params);
        let spoken_names = normalize_spoken_names(&self.spoken_names);
        let description: String = self
            .description
            .trim()
            .chars()
            .take(ACTION_DESCRIPTION_MAX_CHARS)
            .collect();
        Self {
            id: self.id.trim().to_owned(),
            name: self.name.trim().to_owned(),
            kind: self.kind,
            params,
            hotkey: self.hotkey.trim().to_owned(),
            shaping: self.shaping.clone(),
            spoken_names,
            description,
            enabled: self.enabled,
        }
    }
}

/// Safe public projection of an [`Action`] for HTTP API and MCP responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicAction {
    pub id: String,
    pub name: String,
    pub kind: ActionKind,
    pub description: String,
    pub spoken_names: Vec<String>,
    pub hotkey: String,
    pub shaping: String,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// Built-in action gallery preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ActionPreset {
    pub id: String,
    pub name: String,
    pub kind: ActionKind,
    pub params: BTreeMap<String, Value>,
    pub description: String,
    pub icon: String,
    #[cfg_attr(feature = "bindings", specta(type = String))]
    pub shaping: ActionShaping,
    pub note: String,
}

/// Return OpenWhisper's 10 built-in action presets (`services/actions/model.py::PRESETS`).
#[must_use]
pub fn action_presets() -> Vec<ActionPreset> {
    vec![
        ActionPreset {
            id: "agent".to_owned(),
            name: "Agent hotkey".to_owned(),
            kind: ActionKind::InstalledAgent,
            params: map_of(&[("agent", json!("claude_code")), ("mode", json!("handoff"))]),
            description: "Start a session with your coding agent from what you say.".to_owned(),
            icon: "wand-purple.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
        ActionPreset {
            id: "claude-chat".to_owned(),
            name: "Ask Claude".to_owned(),
            kind: ActionKind::OpenUrl,
            params: map_of(&[("template", json!("claude://claude.ai/new?q={text}"))]),
            description: "Open a new Claude Desktop chat with your words ready to send.".to_owned(),
            icon: "world-blue.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
        ActionPreset {
            id: "chatgpt-app".to_owned(),
            name: "ChatGPT app".to_owned(),
            kind: ActionKind::OpenUrl,
            params: map_of(&[("template", json!("codex://new?prompt={text}"))]),
            description:
                "Open a new chat in the ChatGPT desktop app with your words ready to send."
                    .to_owned(),
            icon: "world-blue.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
        ActionPreset {
            id: "chatgpt-web".to_owned(),
            name: "ChatGPT on the web".to_owned(),
            kind: ActionKind::OpenUrl,
            params: map_of(&[("template", json!("https://chatgpt.com/?q={text}"))]),
            description: "Open chatgpt.com with your words in the message box.".to_owned(),
            icon: "world-blue.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: "ChatGPT doesn't document this link, so it may stop working.".to_owned(),
        },
        ActionPreset {
            id: "quick-answer".to_owned(),
            name: "Quick answer".to_owned(),
            kind: ActionKind::InstalledAgent,
            params: map_of(&[
                ("agent", json!("claude_code")),
                ("mode", json!("ask")),
                ("output", json!("scratchpad")),
            ]),
            description: "Ask your agent a question and read the answer in the Scratchpad."
                .to_owned(),
            icon: "wand-purple.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
        ActionPreset {
            id: "claude-code-session".to_owned(),
            name: "Tell my Claude Code session".to_owned(),
            kind: ActionKind::ClaudeChannel,
            params: BTreeMap::new(),
            description:
                "Send your words into the Claude Code session running the OpenWhisper channel."
                    .to_owned(),
            icon: "notes-blue.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
        ActionPreset {
            id: "webhook".to_owned(),
            name: "Webhook".to_owned(),
            kind: ActionKind::Webhook,
            params: map_of(&[("url", json!(""))]),
            description: "Send your words to a web address, such as n8n or Home Assistant."
                .to_owned(),
            icon: "server-blue.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
        ActionPreset {
            id: "program".to_owned(),
            name: "Run a program".to_owned(),
            kind: ActionKind::RunProgram,
            params: map_of(&[("program", json!(""))]),
            description: "Run a program or script with your words on its input.".to_owned(),
            icon: "cpu-blue.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
        ActionPreset {
            id: "copy".to_owned(),
            name: "Copy only".to_owned(),
            kind: ActionKind::CopyOnly,
            params: BTreeMap::new(),
            description: "Copy your words without pasting them.".to_owned(),
            icon: "copy-gray.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
        ActionPreset {
            id: "scripts".to_owned(),
            name: "Send to my scripts".to_owned(),
            kind: ActionKind::Scripts,
            params: BTreeMap::new(),
            description: "Only tell programs listening to OpenWhisper's events.".to_owned(),
            icon: "bolt-green.svg".to_owned(),
            shaping: ActionShaping::Cleanup,
            note: String::new(),
        },
    ]
}

fn map_of(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn default_param(kind: ActionKind, key: &str) -> Option<Value> {
    let map = default_params_for(kind);
    map.get(key).cloned()
}

/// Default parameter map for `kind`.
#[must_use]
pub fn default_params_for(kind: ActionKind) -> BTreeMap<String, Value> {
    match kind {
        ActionKind::OpenUrl => map_of(&[("template", json!(""))]),
        ActionKind::InstalledAgent => map_of(&[
            ("agent", json!("claude_code")),
            ("mode", json!("handoff")),
            ("surface", json!("auto")),
            ("folder", json!("")),
            ("new_folder", json!(false)),
            ("include_selection", json!(false)),
            ("model", json!("")),
            ("output", json!("scratchpad")),
        ]),
        ActionKind::Webhook => map_of(&[("url", json!("")), ("output", json!("none"))]),
        ActionKind::RunProgram => map_of(&[
            ("program", json!("")),
            ("args", json!([])),
            ("output", json!("none")),
            ("timeout_s", json!(PROGRAM_TIMEOUT_DEFAULT_SECS)),
        ]),
        ActionKind::CopyOnly | ActionKind::ClaudeChannel | ActionKind::Scripts => BTreeMap::new(),
    }
}

/// Keep only known keys for `kind` and coerce each value to its default type.
#[must_use]
pub fn sanitize_params(kind: ActionKind, raw: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    let defaults = default_params_for(kind);
    let mut out = BTreeMap::new();
    for (key, default_val) in defaults {
        let coerced = match raw.get(&key) {
            None => default_val,
            Some(v) => match &default_val {
                Value::Bool(_) => v.as_bool().map(Value::Bool).unwrap_or(default_val),
                Value::Number(_) => v
                    .as_i64()
                    .map(|n| Value::Number(n.into()))
                    .unwrap_or(default_val),
                Value::String(_) => v
                    .as_str()
                    .map(|s| Value::String(s.trim().to_owned()))
                    .unwrap_or(default_val),
                Value::Array(_) => v
                    .as_array()
                    .map(|arr| {
                        Value::Array(
                            arr.iter()
                                .filter_map(|item| {
                                    item.as_str().map(|s| Value::String(s.to_owned()))
                                })
                                .take(32)
                                .collect(),
                        )
                    })
                    .unwrap_or(default_val),
                _ => default_val,
            },
        };
        out.insert(key, coerced);
    }
    out
}

/// Normalize spoken names: collapse whitespace, truncate to 40 chars, deduplicate case-insensitively, cap at 8.
#[must_use]
pub fn normalize_spoken_names(names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in names {
        let collapsed: String = item
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(SPOKEN_NAME_MAX_CHARS)
            .collect();
        if !collapsed.is_empty() && seen.insert(collapsed.to_lowercase()) {
            out.push(collapsed);
            if out.len() >= MAX_SPOKEN_NAMES {
                break;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Link template expansion & context shaping
// ---------------------------------------------------------------------------

/// Extract the RFC 3986 scheme from a link template (lowercased), or `""` if invalid.
#[must_use]
pub fn link_scheme(template: &str) -> String {
    let Some((head, _rest)) = template.split_once(':') else {
        return String::new();
    };
    let mut chars = head.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if !first.is_ascii_alphabetic() {
        return String::new();
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return String::new();
    }
    head.to_ascii_lowercase()
}

const LINK_ENCODE_SET: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Expand `{text}` in `template` using RFC 3986 unreserved percent-encoding (`urllib.parse.quote(..., safe="")`),
/// rejecting missing or unsafe schemes.
pub fn expand_link_template(template: &str, text: &str) -> AutomationResult<String> {
    let scheme = link_scheme(template);
    if scheme.is_empty() {
        return Err(AutomationError::validation(
            "Start the link with a scheme, such as https:// or claude://.",
        ));
    }
    if REFUSED_LINK_SCHEMES.contains(&scheme.as_str()) {
        return Err(AutomationError::validation(format!(
            "Links that start with {scheme}: can't be used."
        )));
    }
    let encoded = utf8_percent_encode(text, LINK_ENCODE_SET).to_string();
    Ok(template.replace("{text}", &encoded))
}

/// Neutralize XML-like frame tags (`context`, `selected_text`, `app`) inside untrusted text
/// so selected screen text or window names cannot break out of `<context source="OpenWhisper">`.
fn neutralize_context_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &raw[i + 1..];
            let trimmed = rest.trim_start();
            let after_slash = trimmed
                .strip_prefix('/')
                .map(str::trim_start)
                .unwrap_or(trimmed);
            let tag_len = after_slash
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            let tag_lower = after_slash[..tag_len].to_ascii_lowercase();
            let next_after = after_slash.as_bytes().get(tag_len).copied();
            let boundary = next_after.is_none_or(|b| {
                b.is_ascii_whitespace() || matches!(b, b'>' | b'/' | b'=' | b'"' | b'\'')
            });
            if boundary && matches!(tag_lower.as_str(), "context" | "selected_text" | "app") {
                out.push_str("&lt;");
                i += 1;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Shape an agent prompt with optional selected text wrapped in `<context source="OpenWhisper">`.
#[must_use]
pub fn shape_agent_prompt(text: &str, selection: Option<&str>) -> String {
    let trimmed_text = text.trim();
    match selection.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sel) => {
            let safe_sel = neutralize_context_tags(sel);
            format!("{CONTEXT_OPEN}\n{safe_sel}\n{CONTEXT_CLOSE}\n\n{trimmed_text}")
        }
        None => trimmed_text.to_owned(),
    }
}

/// Build an agent prompt with structured focus context (`services/actions/runtime.py:prompt_with_context`).
///
/// Omits selection when `selection_known` is false, `blocked` is true, or `selected` is blank,
/// and neutralizes `<context>` / `<selected_text>` / `<app>` tags inside untrusted text.
#[must_use]
pub fn prompt_with_context(
    text: &str,
    app_name: Option<&str>,
    selected: Option<&str>,
    selection_known: bool,
    blocked: bool,
) -> String {
    if !selection_known || blocked {
        return text.to_owned();
    }
    let Some(sel) = selected.filter(|s| !s.trim().is_empty()) else {
        return text.to_owned();
    };
    let safe_sel = neutralize_context_tags(sel);
    let mut block = String::from(CONTEXT_OPEN);
    block.push('\n');
    if let Some(app) = app_name.map(str::trim).filter(|s| !s.is_empty()) {
        let safe_app = neutralize_context_tags(app);
        block.push_str("<app>");
        block.push_str(&safe_app);
        block.push_str("</app>\n");
    }
    block.push_str("<selected_text>\n");
    block.push_str(&safe_sel);
    block.push_str("\n</selected_text>\n");
    block.push_str(CONTEXT_CLOSE);
    if text.is_empty() {
        block
    } else {
        format!("{block}\n\n{text}")
    }
}

/// Build the webhook action JSON payload (`{"v":1,"action":{...},"text":...,"app":...}`).
#[must_use]
pub fn build_webhook_action_payload(
    action: &Action,
    text: &str,
    job_id: &str,
    source: &str,
    app: Option<&ow_core::EventAppInfo>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("v".to_owned(), json!(1));
    obj.insert(
        "action".to_owned(),
        json!({
            "id": action.id,
            "name": action.name,
        }),
    );
    obj.insert("job_id".to_owned(), json!(job_id));
    obj.insert("source".to_owned(), json!(source));
    obj.insert("text".to_owned(), json!(text));
    if let Some(app_info) = app {
        obj.insert("app".to_owned(), json!(app_info));
    } else {
        obj.insert("app".to_owned(), Value::Null);
    }
    Value::Object(obj)
}

/// Concise one-line human summary for an action card.
#[must_use]
pub fn action_summary_copy(action: &Action) -> String {
    match action.kind {
        ActionKind::CopyOnly => "Copy words to clipboard".to_owned(),
        ActionKind::Scripts => "Broadcast to listening scripts".to_owned(),
        ActionKind::ClaudeChannel => "Send to Claude Code channel".to_owned(),
        ActionKind::OpenUrl => {
            let tpl = action.param_str("template");
            if tpl.is_empty() {
                "Open a link".to_owned()
            } else {
                format!("Open {tpl}")
            }
        }
        ActionKind::Webhook => {
            let url = action.param_str("url");
            if url.is_empty() {
                "POST to a webhook".to_owned()
            } else {
                format!("Webhook -> {url}")
            }
        }
        ActionKind::RunProgram => {
            let prog = action.param_str("program");
            if prog.is_empty() {
                "Run a program".to_owned()
            } else {
                format!("Run {prog}")
            }
        }
        ActionKind::InstalledAgent => {
            let agent = agent_display_name(&action.param_str("agent"));
            if action.param_str("mode") == "ask" {
                format!("Ask {agent}")
            } else {
                format!("Hand off to {agent}")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Load / validate / save / delete against AppSettings
// ---------------------------------------------------------------------------

/// Load saved actions from `AppSettings`, skipping malformed entries and duplicates.
#[must_use]
pub fn load_actions(settings: &AppSettings) -> Vec<Action> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in &settings.automation.actions {
        let Ok(action) = serde_json::from_value::<Action>(raw.clone()) else {
            continue;
        };
        let norm = action.normalized();
        if norm.id.is_empty() || norm.name.is_empty() || !seen.insert(norm.id.clone()) {
            continue;
        }
        out.push(norm);
        if out.len() >= MAX_ACTIONS {
            break;
        }
    }
    out
}

/// Find an action by ID in `AppSettings`.
#[must_use]
pub fn find_action(settings: &AppSettings, action_id: &str) -> Option<Action> {
    load_actions(settings)
        .into_iter()
        .find(|a| a.id == action_id)
}

/// Validate `action` against existing actions and OpenWhisper constraints.
pub fn validate_action(action: &Action, existing: &[Action]) -> AutomationResult<()> {
    let norm = action.normalized();
    if norm.id.is_empty() {
        return Err(AutomationError::validation("This action has no id."));
    }
    if norm.name.is_empty() {
        return Err(AutomationError::validation("Give the action a name."));
    }
    if norm.name.chars().count() > ACTION_NAME_MAX_CHARS {
        return Err(AutomationError::validation(format!(
            "Use a name with {ACTION_NAME_MAX_CHARS} characters or fewer."
        )));
    }
    if action.description.chars().count() > ACTION_DESCRIPTION_MAX_CHARS {
        return Err(AutomationError::validation(format!(
            "Use a description of {ACTION_DESCRIPTION_MAX_CHARS} characters or fewer."
        )));
    }

    let others: Vec<&Action> = existing.iter().filter(|a| a.id != norm.id).collect();
    if others
        .iter()
        .any(|a| a.name.to_lowercase() == norm.name.to_lowercase())
    {
        return Err(AutomationError::validation(
            "An action with that name already exists.",
        ));
    }

    let mut taken: BTreeMap<String, &str> = BTreeMap::new();
    for other in &others {
        taken.insert(other.name.to_lowercase(), other.name.as_str());
        for spoken in &other.spoken_names {
            taken.insert(spoken.to_lowercase(), other.name.as_str());
        }
    }
    for spoken in std::iter::once(&norm.name).chain(norm.spoken_names.iter()) {
        if let Some(owner) = taken.get(&spoken.to_lowercase()) {
            return Err(AutomationError::validation(format!(
                "\"{spoken}\" already names {owner}. Choose another name."
            )));
        }
    }

    if others.len() == existing.len() && existing.len() >= MAX_ACTIONS {
        return Err(AutomationError::validation(format!(
            "You can keep up to {MAX_ACTIONS} actions. Delete one to add another."
        )));
    }

    validate_action_params(&norm)?;
    Ok(())
}

fn validate_action_params(action: &Action) -> AutomationResult<()> {
    match action.kind {
        ActionKind::OpenUrl => {
            let tpl = action.param_str("template");
            if tpl.is_empty() {
                return Err(AutomationError::validation("Enter the link to open."));
            }
            if tpl.chars().count() > LINK_TEMPLATE_MAX_CHARS {
                return Err(AutomationError::validation(format!(
                    "Use a link of {LINK_TEMPLATE_MAX_CHARS} characters or fewer."
                )));
            }
            expand_link_template(&tpl, "")?;
        }
        ActionKind::InstalledAgent => {
            let agent = action.param_str("agent");
            let mode = action.param_str("mode");
            if agent == ow_core::host_jobs::REMOTE_HOST {
                if mode != "ask" {
                    return Err(AutomationError::validation(HOST_ASK_ONLY));
                }
            } else if !INSTALLED_AGENTS.contains(&agent.as_str()) {
                return Err(AutomationError::validation(
                    "Choose Claude Code, Codex, OpenCode or a paired host.",
                ));
            }
            if !matches!(mode.as_str(), "handoff" | "ask") {
                return Err(AutomationError::validation(
                    "Choose whether to open a session or ask for an answer.",
                ));
            }
            let surface = action.param_str("surface");
            if !matches!(surface.as_str(), "auto" | "app" | "terminal") {
                return Err(AutomationError::validation(
                    "Choose where the session opens.",
                ));
            }
            let folder = action.param_str("folder");
            if !action.param_bool("new_folder")
                && !folder.is_empty()
                && !is_absolute_program_path(&folder)
            {
                return Err(AutomationError::validation(
                    "Choose the working folder with its full path.",
                ));
            }
            ActionOutput::parse(&action.param_str("output"))?;
        }
        ActionKind::Webhook => {
            validate_url(&action.param_str("url"))?;
            ActionOutput::parse(&action.param_str("output"))
                .map_err(|_| AutomationError::validation("Choose where the reply goes."))?;
        }
        ActionKind::RunProgram => {
            let prog = action.param_str("program");
            let args = action.param_str_list("args");
            check_program_path_and_args(&prog, &args)?;
            ActionOutput::parse(&action.param_str("output")).map_err(|_| {
                AutomationError::validation("Choose where the program's output goes.")
            })?;
            let timeout = action.param_u32("timeout_s");
            if !(1..=PROGRAM_TIMEOUT_MAX_SECS).contains(&timeout) {
                return Err(AutomationError::validation(format!(
                    "Use a time limit from 1 to {PROGRAM_TIMEOUT_MAX_SECS} seconds."
                )));
            }
        }
        ActionKind::CopyOnly | ActionKind::ClaudeChannel | ActionKind::Scripts => {}
    }
    Ok(())
}

/// Validate and save (add or replace) an action into `AppSettings`.
pub fn save_action(settings: &mut AppSettings, action: Action) -> AutomationResult<Action> {
    let existing = load_actions(settings);
    validate_action(&action, &existing)?;
    let norm = action.normalized();
    let mut value = serde_json::to_value(&norm)?;
    let rows = &mut settings.automation.actions;
    if let Some(row) = rows.iter_mut().find(|row| {
        row["id"].as_str().map(str::trim) == Some(norm.id.as_str())
            && serde_json::from_value::<Action>((**row).clone())
                .is_ok_and(|a| !a.name.trim().is_empty())
    }) {
        // Preserve extensions from other versions without exposing them through the editor.
        if serde_json::from_value::<ActionKind>(row["kind"].clone()).ok() == Some(norm.kind)
            && let Some(extra) = row["params"].as_object()
            && let Some(params) = value["params"].as_object_mut()
        {
            for (k, v) in extra {
                params.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        if let (Some(saved), Some(updated)) = (row.as_object_mut(), value.as_object()) {
            saved.extend(updated.clone());
        }
    } else {
        rows.push(value);
    }
    Ok(norm)
}

/// Remove an action by ID from `AppSettings`. Returns `true` if removed.
pub fn delete_action(settings: &mut AppSettings, action_id: &str) -> bool {
    let mut actions = load_actions(settings);
    let before = actions.len();
    actions.retain(|a| a.id != action_id);
    if actions.len() == before {
        return false;
    }
    settings.automation.actions = actions
        .iter()
        .filter_map(|a| serde_json::to_value(a).ok())
        .collect();
    true
}
