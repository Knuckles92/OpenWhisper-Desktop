//! Installed coding agents (Claude Code, Codex, OpenCode): discovery & probes,
//! ACP JSON-RPC 2.0 protocol types & runner, headless CLI driver lockdown,
//! `InstalledAgentRunner` trait + `FakeAgentRunner`, and explicit dictation cleanup
//! consent & privacy scoping (`a04-agent-cleanup-scope`, `a13-cleanup-agent-apply-and-consent`).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ow_core::{AppIdentity, JobSource};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::error::{AiError, AiResult, CancelToken};

/// ACP protocol version negotiated with OpenCode.
pub const ACP_PROTOCOL_VERSION: u32 = 1;

const VERSION_TIMEOUT: Duration = Duration::from_secs(6);
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

/// Supported installed coding agent identifiers.
pub const INSTALLED_CLEANUP_AGENTS: &[&str] = &["claude_code", "codex", "opencode_cli"];

/// Built-in agent closing prompt instruction for tool-driven meeting passes.
pub const PASS_CLOSING: &str = "When the work is done, reply with one short sentence.";

/// Supported installed coding agent kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstalledAgentKind {
    ClaudeCode,
    Codex,
    #[serde(rename = "opencode_cli")]
    OpenCode,
}

impl InstalledAgentKind {
    /// Wire/settings identifier (`"claude_code"`, `"codex"`, `"opencode_cli"`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::OpenCode => "opencode_cli",
        }
    }

    /// Parse an agent identifier string.
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        match id.trim() {
            "claude_code" => Some(Self::ClaudeCode),
            "codex" => Some(Self::Codex),
            "opencode_cli" => Some(Self::OpenCode),
            _ => None,
        }
    }
}

/// Static specification for a supported installed coding agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSpec {
    pub kind: InstalledAgentKind,
    pub id: &'static str,
    pub name: &'static str,
    pub vendor: &'static str,
    pub commands: &'static [&'static str],
    pub transport: &'static str,
    pub install_url: &'static str,
    pub install_hint: &'static str,
    pub monogram: &'static str,
    pub accent: &'static str,
    pub min_version: (i64, i64, i64),
    pub update_hint: &'static str,
}

/// All supported installed agents in canonical display order (Claude Code, Codex, OpenCode).
pub const AGENT_SPECS: &[AgentSpec] = &[
    AgentSpec {
        kind: InstalledAgentKind::ClaudeCode,
        id: "claude_code",
        name: "Claude Code",
        vendor: "Anthropic",
        commands: &["claude"],
        transport: "headless",
        install_url: "https://docs.anthropic.com/en/docs/claude-code",
        install_hint: "Install Claude Code CLI and sign in with `claude`.",
        monogram: "CC",
        accent: "#D97757",
        min_version: (2, 0, 0),
        update_hint: "Run `claude update`.",
    },
    AgentSpec {
        kind: InstalledAgentKind::Codex,
        id: "codex",
        name: "Codex",
        vendor: "OpenAI",
        commands: &["codex"],
        transport: "headless",
        install_url: "https://github.com/openai/codex",
        install_hint: "Install OpenAI Codex CLI (`npm i -g @openai/codex`).",
        monogram: "CX",
        accent: "#10A37F",
        min_version: (0, 120, 0),
        update_hint: "Run `npm install -g @openai/codex` or update the Codex app.",
    },
    AgentSpec {
        kind: InstalledAgentKind::OpenCode,
        id: "opencode_cli",
        name: "OpenCode",
        vendor: "OpenCode",
        commands: &["opencode"],
        transport: "acp",
        install_url: "https://opencode.ai",
        install_hint: "Install OpenCode CLI from opencode.ai.",
        monogram: "OC",
        accent: "#6366F1",
        min_version: (2, 0, 0),
        update_hint: "Run `opencode upgrade`.",
    },
];

/// Look up an [`AgentSpec`] by ID.
#[must_use]
pub fn find_agent_spec(id: &str) -> Option<&'static AgentSpec> {
    AGENT_SPECS.iter().find(|s| s.id == id.trim())
}

/// A discovered installed agent on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAgent {
    pub id: String,
    pub path: PathBuf,
    pub version: String,
    pub account: String,
    /// `Some(true)` signed in, `Some(false)` signed out, `None` unknown without starting a service.
    pub signed_in: Option<bool>,
    pub problem: String,
}

impl InstalledAgent {
    /// Returns `true` when the agent can run passes.
    #[must_use]
    pub fn usable(&self) -> bool {
        self.problem.is_empty() && self.signed_in != Some(false)
    }
}

/// Model option offered by an installed agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentModel {
    pub value: String,
    pub label: String,
}

/// Built-in Claude Code model aliases.
#[must_use]
pub fn claude_models() -> Vec<AgentModel> {
    vec![
        AgentModel {
            value: String::new(),
            label: "Agent default".to_owned(),
        },
        AgentModel {
            value: "haiku".to_owned(),
            label: "Haiku".to_owned(),
        },
        AgentModel {
            value: "sonnet".to_owned(),
            label: "Sonnet".to_owned(),
        },
        AgentModel {
            value: "opus".to_owned(),
            label: "Opus".to_owned(),
        },
    ]
}

fn strip_trailing_parenthetical(label: &str) -> String {
    let trimmed = label.trim_end_matches(['\r', '\n']);
    if let Some(without_close) = trimmed.strip_suffix(')')
        && let Some(open_idx) = without_close.rfind('(')
        && !without_close[open_idx + 1..].contains(['(', ')'])
    {
        let before = &without_close[..open_idx];
        if !before.trim().is_empty() && before.ends_with(char::is_whitespace) {
            return before.trim_end().to_owned();
        }
    }
    label.to_owned()
}

/// Short display name for an agent's selected model.
#[must_use]
pub fn model_display_name(agent_id: &str, model: &str, models: &[AgentModel]) -> String {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return "default model".to_owned();
    }
    if let Some(found) = models.iter().find(|m| m.value == trimmed) {
        return strip_trailing_parenthetical(&found.label);
    }
    if agent_id == "claude_code"
        && let Some(found) = claude_models().into_iter().find(|m| m.value == trimmed)
    {
        return strip_trailing_parenthetical(&found.label);
    }
    match trimmed.rsplit('/').next() {
        Some(seg) if !seg.is_empty() => seg.to_owned(),
        _ => trimmed.to_owned(),
    }
}

/// Format `"Claude Code · Haiku"` choice summary, or `""` for an unknown agent ID.
#[must_use]
pub fn describe_choice(agent_id: &str, model: &str) -> String {
    let Some(spec) = find_agent_spec(agent_id) else {
        return String::new();
    };
    format!(
        "{} · {}",
        spec.name,
        model_display_name(agent_id, model, &[])
    )
}

/// Parsed semver key `(major, minor, patch, is_release)` and printed version string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedVersion {
    pub key: Option<(i64, i64, i64, i64)>,
    pub text: String,
}

/// Parse the first ASCII semver-like version string (`major.minor[.patch][-prerelease]`) from probe output.
#[must_use]
pub fn parse_version(text: &str) -> ParsedVersion {
    let re = Regex::new(r"([0-9]+)\.([0-9]+)(?:\.([0-9]+))?(?:(-[0-9A-Za-z][0-9A-Za-z._-]*))?")
        .expect("valid version regex");
    if let Some(caps) = re.captures(text) {
        let major = caps[1].parse::<i64>().unwrap_or(i64::MAX);
        let minor = caps[2].parse::<i64>().unwrap_or(i64::MAX);
        let patch = caps
            .get(3)
            .map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(i64::MAX));
        let is_release = if caps.get(4).is_some() { 0 } else { 1 };
        ParsedVersion {
            key: Some((major, minor, patch, is_release)),
            text: caps[0].to_owned(),
        }
    } else {
        ParsedVersion {
            key: None,
            text: String::new(),
        }
    }
}

fn extract_embedded_json_object(output: &str) -> Option<Value> {
    let trimmed = output.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return val.is_object().then_some(val);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end < start {
        return None;
    }
    serde_json::from_str::<Value>(&trimmed[start..=end])
        .ok()
        .filter(Value::is_object)
}

/// Interpret `claude auth status` exit code and output into `(signed_in, account_label)`.
#[must_use]
pub fn claude_sign_in_from(exit_code: Option<i32>, output: &str) -> (Option<bool>, String) {
    if exit_code.is_none() {
        return (None, String::new());
    }
    if let Some(val) = extract_embedded_json_object(output)
        && let Some(logged_in) = val.get("loggedIn").and_then(Value::as_bool)
    {
        if !logged_in {
            return (Some(false), String::new());
        }
        if let Some(provider) = val.get("apiProvider").and_then(Value::as_str) {
            match provider.to_lowercase().as_str() {
                "bedrock" => return (Some(true), "Amazon Bedrock".to_owned()),
                "vertex" => return (Some(true), "Google Vertex AI".to_owned()),
                "foundry" => return (Some(true), "Microsoft Foundry".to_owned()),
                _ => {}
            }
        }
        if let Some(sub) = val
            .get("subscriptionType")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if sub.eq_ignore_ascii_case("free") {
                return (Some(true), "Claude".to_owned());
            }
            return (Some(true), sub.to_owned());
        }
        if let Some(auth) = val
            .get("authMethod")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if auth.to_lowercase().contains("key") {
                return (Some(true), "API key".to_owned());
            }
            return (Some(true), auth.to_owned());
        }
        if let Some(email) = val
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return (Some(true), email.to_owned());
        }
        return (Some(true), "Claude account".to_owned());
    }
    let lower = output.to_lowercase();
    if lower.contains("not logged in") || lower.contains("logged out") {
        return (Some(false), String::new());
    }
    (None, String::new())
}

/// Interpret `codex login status` exit code and output into `(signed_in, account_label)`.
#[must_use]
pub fn codex_sign_in_from(exit_code: Option<i32>, output: &str) -> (Option<bool>, String) {
    if exit_code.is_none() {
        return (None, String::new());
    }
    let lower = output.to_lowercase();
    if lower.contains("not logged in") || lower.contains("logged out") || exit_code != Some(0) {
        return (Some(false), String::new());
    }
    if lower.contains("chatgpt") {
        return (Some(true), "ChatGPT".to_owned());
    }
    if lower.contains("api key") {
        return (Some(true), "OpenAI API key".to_owned());
    }
    if output.trim().is_empty() {
        return (Some(true), String::new());
    }
    (Some(true), "Signed in".to_owned())
}

/// Instruction shown when an agent reports that the user is signed out.
#[must_use]
pub fn sign_in_hint(agent_id: &str) -> &'static str {
    match agent_id {
        "claude_code" => "Run `claude auth login` in a terminal to sign in.",
        "codex" => "Run `codex login` in a terminal to sign in.",
        "opencode_cli" => "Run `opencode auth login` in a terminal to sign in.",
        _ => "Sign in to the installed agent in a terminal.",
    }
}

// ---------------------------------------------------------------------------
// JSONC / Codex TOML / models_cache config readers (`services.installed_agents.py`)
// ---------------------------------------------------------------------------

/// Strip `//` line comments, `/* ... */` block comments, and trailing commas before `}` or `]`
/// outside JSON string literals (`services.installed_agents.py:_strip_jsonc`).
#[must_use]
pub fn strip_jsonc(text: &str) -> String {
    let stripped_bom = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let chars: Vec<char> = stripped_bom.chars().collect();
    let len = chars.len();
    let mut no_comments = String::with_capacity(stripped_bom.len());
    let mut i = 0;
    let mut in_string = false;

    while i < len {
        let ch = chars[i];
        if in_string {
            no_comments.push(ch);
            if ch == '\\' && i + 1 < len {
                i += 1;
                no_comments.push(chars[i]);
            } else if ch == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            no_comments.push(ch);
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < len && chars[i + 1] == '/' {
            i += 2;
            while i < len && chars[i] != '\n' && chars[i] != '\r' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && i + 1 < len && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            continue;
        }
        no_comments.push(ch);
        i += 1;
    }

    // Second pass: remove trailing commas before `}` or `]` outside strings.
    let c2: Vec<char> = no_comments.chars().collect();
    let len2 = c2.len();
    let mut out = String::with_capacity(no_comments.len());
    let mut j = 0;
    let mut in_str = false;
    while j < len2 {
        let ch = c2[j];
        if in_str {
            out.push(ch);
            if ch == '\\' && j + 1 < len2 {
                j += 1;
                out.push(c2[j]);
            } else if ch == '"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if ch == '"' {
            in_str = true;
            out.push(ch);
            j += 1;
            continue;
        }
        if ch == ',' {
            let mut look = j + 1;
            while look < len2 && c2[look].is_whitespace() {
                look += 1;
            }
            if look < len2 && (c2[look] == '}' || c2[look] == ']') {
                j += 1;
                continue;
            }
        }
        out.push(ch);
        j += 1;
    }
    out
}

fn parse_toml_basic_string(chars: &[char], idx: &mut usize, multiline: bool) -> Option<String> {
    let mut out = String::new();
    if multiline {
        if *idx < chars.len()
            && chars[*idx] == '\r'
            && *idx + 1 < chars.len()
            && chars[*idx + 1] == '\n'
        {
            *idx += 2;
        } else if *idx < chars.len() && chars[*idx] == '\n' {
            *idx += 1;
        }
    }
    while *idx < chars.len() {
        let ch = chars[*idx];
        if multiline
            && ch == '"'
            && *idx + 2 < chars.len()
            && chars[*idx + 1] == '"'
            && chars[*idx + 2] == '"'
        {
            // Up to two extra quotes allowed inside closing delimiter (`"""""` -> two quotes + close).
            let mut quotes = 0;
            while *idx + quotes < chars.len() && chars[*idx + quotes] == '"' {
                quotes += 1;
            }
            if quotes > 5 {
                return None;
            }
            for _ in 0..(quotes - 3) {
                out.push('"');
            }
            *idx += quotes;
            return Some(out);
        }
        if !multiline && ch == '"' {
            *idx += 1;
            return Some(out);
        }
        if !multiline && (ch == '\n' || ch == '\r') {
            return None;
        }
        if (ch as u32) < 0x20 && ch != '\t' && !(multiline && (ch == '\n' || ch == '\r')) {
            return None;
        }
        if ch == '\\' {
            *idx += 1;
            if *idx >= chars.len() {
                return None;
            }
            let esc = chars[*idx];
            match esc {
                'b' => {
                    out.push('\u{0008}');
                    *idx += 1;
                }
                't' => {
                    out.push('\t');
                    *idx += 1;
                }
                'n' => {
                    out.push('\n');
                    *idx += 1;
                }
                'f' => {
                    out.push('\u{000C}');
                    *idx += 1;
                }
                'r' => {
                    out.push('\r');
                    *idx += 1;
                }
                '"' => {
                    out.push('"');
                    *idx += 1;
                }
                '\\' => {
                    out.push('\\');
                    *idx += 1;
                }
                'u' | 'U' => {
                    let digits = if esc == 'u' { 4 } else { 8 };
                    *idx += 1;
                    if *idx + digits > chars.len() {
                        return None;
                    }
                    let hex: String = chars[*idx..*idx + digits].iter().collect();
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    // Reject UTF-16 surrogates (0xD800..=0xDFFF) per TOML spec.
                    let decoded = char::from_u32(code)?;
                    out.push(decoded);
                    *idx += digits;
                }
                ' ' | '\t' | '\n' | '\r' if multiline => {
                    let mut saw_nl = false;
                    while *idx < chars.len() {
                        let w = chars[*idx];
                        if w == '\n' || w == '\r' {
                            saw_nl = true;
                            *idx += 1;
                        } else if w == ' ' || w == '\t' {
                            *idx += 1;
                        } else {
                            break;
                        }
                    }
                    if !saw_nl {
                        return None;
                    }
                }
                _ => return None,
            }
        } else {
            out.push(ch);
            *idx += 1;
        }
    }
    None
}

fn parse_toml_literal_string(chars: &[char], idx: &mut usize, multiline: bool) -> Option<String> {
    let mut out = String::new();
    if multiline {
        if *idx < chars.len()
            && chars[*idx] == '\r'
            && *idx + 1 < chars.len()
            && chars[*idx + 1] == '\n'
        {
            *idx += 2;
        } else if *idx < chars.len() && chars[*idx] == '\n' {
            *idx += 1;
        }
    }
    while *idx < chars.len() {
        let ch = chars[*idx];
        if multiline
            && ch == '\''
            && *idx + 2 < chars.len()
            && chars[*idx + 1] == '\''
            && chars[*idx + 2] == '\''
        {
            let mut quotes = 0;
            while *idx + quotes < chars.len() && chars[*idx + quotes] == '\'' {
                quotes += 1;
            }
            if quotes > 5 {
                return None;
            }
            for _ in 0..(quotes - 3) {
                out.push('\'');
            }
            *idx += quotes;
            return Some(out);
        }
        if !multiline && ch == '\'' {
            *idx += 1;
            return Some(out);
        }
        if !multiline && (ch == '\n' || ch == '\r') {
            return None;
        }
        if (ch as u32) < 0x20 && ch != '\t' && !(multiline && (ch == '\n' || ch == '\r')) {
            return None;
        }
        out.push(ch);
        *idx += 1;
    }
    None
}

fn skip_toml_ws(chars: &[char], idx: &mut usize) {
    while *idx < chars.len() && matches!(chars[*idx], ' ' | '\t') {
        *idx += 1;
    }
}

fn skip_toml_comment_and_nl(chars: &[char], idx: &mut usize) -> bool {
    skip_toml_ws(chars, idx);
    if *idx < chars.len() && chars[*idx] == '#' {
        *idx += 1;
        while *idx < chars.len() && chars[*idx] != '\n' && chars[*idx] != '\r' {
            let c = chars[*idx] as u32;
            if (c < 0x20 && chars[*idx] != '\t') || c == 0x7F {
                return false;
            }
            *idx += 1;
        }
    }
    if *idx >= chars.len() {
        return true;
    }
    if chars[*idx] == '\r' {
        *idx += 1;
        if *idx < chars.len() && chars[*idx] == '\n' {
            *idx += 1;
            return true;
        }
        return false;
    }
    if chars[*idx] == '\n' {
        *idx += 1;
        return true;
    }
    false
}

fn parse_toml_key_segment(chars: &[char], idx: &mut usize) -> Option<String> {
    skip_toml_ws(chars, idx);
    if *idx >= chars.len() {
        return None;
    }
    match chars[*idx] {
        '"' => {
            *idx += 1;
            parse_toml_basic_string(chars, idx, false)
        }
        '\'' => {
            *idx += 1;
            parse_toml_literal_string(chars, idx, false)
        }
        _ => {
            let start = *idx;
            while *idx < chars.len()
                && (chars[*idx].is_ascii_alphanumeric() || matches!(chars[*idx], '_' | '-'))
            {
                *idx += 1;
            }
            if *idx == start {
                None
            } else {
                Some(chars[start..*idx].iter().collect())
            }
        }
    }
}

fn parse_toml_dotted_key(chars: &[char], idx: &mut usize) -> Option<Vec<String>> {
    let mut parts = vec![parse_toml_key_segment(chars, idx)?];
    loop {
        skip_toml_ws(chars, idx);
        if *idx < chars.len() && chars[*idx] == '.' {
            *idx += 1;
            parts.push(parse_toml_key_segment(chars, idx)?);
        } else {
            break;
        }
    }
    Some(parts)
}

#[derive(Debug, Clone)]
enum TomlVal {
    Str(String),
    Other,
}

fn parse_toml_value(chars: &[char], idx: &mut usize) -> Option<TomlVal> {
    skip_toml_ws(chars, idx);
    if *idx >= chars.len() {
        return None;
    }
    match chars[*idx] {
        '"' => {
            if *idx + 2 < chars.len() && chars[*idx + 1] == '"' && chars[*idx + 2] == '"' {
                *idx += 3;
                Some(TomlVal::Str(parse_toml_basic_string(chars, idx, true)?))
            } else {
                *idx += 1;
                Some(TomlVal::Str(parse_toml_basic_string(chars, idx, false)?))
            }
        }
        '\'' => {
            if *idx + 2 < chars.len() && chars[*idx + 1] == '\'' && chars[*idx + 2] == '\'' {
                *idx += 3;
                Some(TomlVal::Str(parse_toml_literal_string(chars, idx, true)?))
            } else {
                *idx += 1;
                Some(TomlVal::Str(parse_toml_literal_string(chars, idx, false)?))
            }
        }
        '[' => {
            *idx += 1;
            loop {
                while *idx < chars.len() {
                    skip_toml_ws(chars, idx);
                    if *idx < chars.len() && chars[*idx] == '#' {
                        if !skip_toml_comment_and_nl(chars, idx) {
                            return None;
                        }
                    } else if *idx < chars.len() && matches!(chars[*idx], '\n' | '\r') {
                        *idx += 1;
                    } else {
                        break;
                    }
                }
                if *idx >= chars.len() {
                    return None;
                }
                if chars[*idx] == ']' {
                    *idx += 1;
                    return Some(TomlVal::Other);
                }
                parse_toml_value(chars, idx)?;
                while *idx < chars.len() {
                    skip_toml_ws(chars, idx);
                    if *idx < chars.len() && chars[*idx] == '#' {
                        if !skip_toml_comment_and_nl(chars, idx) {
                            return None;
                        }
                    } else if *idx < chars.len() && matches!(chars[*idx], '\n' | '\r') {
                        *idx += 1;
                    } else {
                        break;
                    }
                }
                if *idx < chars.len() && chars[*idx] == ',' {
                    *idx += 1;
                    continue;
                }
                if *idx < chars.len() && chars[*idx] == ']' {
                    *idx += 1;
                    return Some(TomlVal::Other);
                }
                return None;
            }
        }
        '{' => {
            *idx += 1;
            loop {
                skip_toml_ws(chars, idx);
                if *idx >= chars.len() {
                    return None;
                }
                if chars[*idx] == '}' {
                    *idx += 1;
                    return Some(TomlVal::Other);
                }
                let _k = parse_toml_dotted_key(chars, idx)?;
                skip_toml_ws(chars, idx);
                if *idx >= chars.len() || chars[*idx] != '=' {
                    return None;
                }
                *idx += 1;
                let _v = parse_toml_value(chars, idx)?;
                skip_toml_ws(chars, idx);
                if *idx < chars.len() && chars[*idx] == ',' {
                    *idx += 1;
                    continue;
                }
                if *idx < chars.len() && chars[*idx] == '}' {
                    *idx += 1;
                    return Some(TomlVal::Other);
                }
                return None;
            }
        }
        _ => {
            // Bare scalar: boolean, number, or RFC 3339 date/time (may contain one space between date and time).
            let start = *idx;
            while *idx < chars.len() && !matches!(chars[*idx], '\n' | '\r' | '#' | ',' | ']' | '}')
            {
                if matches!(chars[*idx], ' ' | '\t') {
                    // Allow single space inside local datetime (e.g. `1979-05-27 07:32:00`).
                    if *idx + 1 < chars.len()
                        && chars[*idx + 1].is_ascii_digit()
                        && chars[start..*idx].contains(&'-')
                    {
                        *idx += 1;
                        continue;
                    }
                    break;
                }
                *idx += 1;
            }
            let token: String = chars[start..*idx].iter().collect();
            if token.is_empty() {
                return None;
            }
            // Minimal validity check for bare tokens (bool, int/float/hex/inf/nan, date/time).
            let valid_scalar = token == "true"
                || token == "false"
                || matches!(
                    token.as_str(),
                    "inf" | "+inf" | "-inf" | "nan" | "+nan" | "-nan"
                )
                || token
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit() || matches!(c, '+' | '-'));
            if !valid_scalar {
                return None;
            }
            Some(TomlVal::Other)
        }
    }
}

/// Parse Codex's `config.toml` and return its trimmed top-level `model` string (`""` if absent,
/// non-string, inside a sub-table, or invalid TOML).
#[must_use]
pub fn parse_codex_config_model(toml_text: &str) -> String {
    // TOML 1.0 forbids UTF-8 BOM at the start of a document.
    if toml_text.starts_with('\u{FEFF}') {
        return String::new();
    }
    let chars: Vec<char> = toml_text.chars().collect();
    let len = chars.len();
    let mut idx = 0;
    let mut current_table: Vec<String> = Vec::new();
    let mut explicit_tables: std::collections::HashSet<Vec<String>> =
        std::collections::HashSet::new();
    let mut array_tables: std::collections::HashSet<Vec<String>> = std::collections::HashSet::new();
    let mut defined_scalars: std::collections::HashSet<Vec<String>> =
        std::collections::HashSet::new();
    let mut top_level_model: Option<String> = None;

    while idx < len {
        skip_toml_ws(&chars, &mut idx);
        if idx >= len {
            break;
        }
        if chars[idx] == '#' || chars[idx] == '\n' || chars[idx] == '\r' {
            if !skip_toml_comment_and_nl(&chars, &mut idx) {
                return String::new();
            }
            continue;
        }
        if chars[idx] == '[' {
            let is_array = idx + 1 < len && chars[idx + 1] == '[';
            idx += if is_array { 2 } else { 1 };
            let Some(path) = parse_toml_dotted_key(&chars, &mut idx) else {
                return String::new();
            };
            skip_toml_ws(&chars, &mut idx);
            if is_array {
                if idx + 1 >= len || chars[idx] != ']' || chars[idx + 1] != ']' {
                    return String::new();
                }
                idx += 2;
                if explicit_tables.contains(&path) || defined_scalars.contains(&path) {
                    return String::new();
                }
                array_tables.insert(path.clone());
            } else {
                if idx >= len || chars[idx] != ']' {
                    return String::new();
                }
                idx += 1;
                if !explicit_tables.insert(path.clone())
                    || array_tables.contains(&path)
                    || defined_scalars.contains(&path)
                {
                    return String::new();
                }
            }
            if !skip_toml_comment_and_nl(&chars, &mut idx) {
                return String::new();
            }
            current_table = path;
            continue;
        }

        let Some(key_parts) = parse_toml_dotted_key(&chars, &mut idx) else {
            return String::new();
        };
        skip_toml_ws(&chars, &mut idx);
        if idx >= len || chars[idx] != '=' {
            return String::new();
        }
        idx += 1;
        let Some(val) = parse_toml_value(&chars, &mut idx) else {
            return String::new();
        };
        if !skip_toml_comment_and_nl(&chars, &mut idx) {
            return String::new();
        }

        let mut full_path = current_table.clone();
        full_path.extend(key_parts.iter().cloned());
        // Check conflicts: prefix was already a scalar, or full_path already defined (when not in array table).
        for prefix_len in 1..full_path.len() {
            if defined_scalars.contains(&full_path[..prefix_len]) {
                return String::new();
            }
        }
        if !array_tables.contains(&current_table) {
            if defined_scalars.contains(&full_path) || explicit_tables.contains(&full_path) {
                return String::new();
            }
            defined_scalars.insert(full_path.clone());
        }

        if current_table.is_empty()
            && key_parts.len() == 1
            && key_parts[0] == "model"
            && let TomlVal::Str(s) = val
        {
            top_level_model = Some(s.trim().to_owned());
        }
    }

    top_level_model.unwrap_or_default()
}

/// Read the configured default model for `agent_id` from explicit config directories
/// (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `XDG_CONFIG_HOME`).
#[must_use]
pub fn configured_default_model_in(
    agent_id: &str,
    claude_dir: &Path,
    codex_dir: &Path,
    xdg_dir: &Path,
) -> String {
    match agent_id {
        "claude_code" => {
            let Ok(raw) = std::fs::read_to_string(claude_dir.join("settings.json")) else {
                return String::new();
            };
            let cleaned = strip_jsonc(&raw);
            serde_json::from_str::<Value>(&cleaned)
                .ok()
                .and_then(|v| {
                    v.as_object()?
                        .get("model")?
                        .as_str()
                        .map(str::trim)
                        .map(str::to_owned)
                })
                .unwrap_or_default()
        }
        "codex" => {
            let Ok(raw) = std::fs::read_to_string(codex_dir.join("config.toml")) else {
                return String::new();
            };
            parse_codex_config_model(&raw)
        }
        "opencode_cli" => {
            let dir = xdg_dir.join("opencode");
            for name in ["opencode.jsonc", "opencode.json", "config.json"] {
                let Ok(raw) = std::fs::read_to_string(dir.join(name)) else {
                    continue;
                };
                let cleaned = strip_jsonc(&raw);
                if let Some(model) = serde_json::from_str::<Value>(&cleaned).ok().and_then(|v| {
                    v.as_object()?
                        .get("model")?
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                }) {
                    return model;
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

/// Build the default-model dropdown label (`"<Agent> default (<configured>)"` or `"<Agent> default"`).
#[must_use]
pub fn default_model_label_in(
    agent_id: &str,
    claude_dir: &Path,
    codex_dir: &Path,
    xdg_dir: &Path,
) -> String {
    let agent_name = find_agent_spec(agent_id).map(|s| s.name).unwrap_or("Agent");
    let configured = configured_default_model_in(agent_id, claude_dir, codex_dir, xdg_dir);
    if configured.is_empty() {
        format!("{agent_name} default")
    } else {
        let short = model_display_name(agent_id, &configured, &[]);
        format!("{agent_name} default ({short})")
    }
}

/// Read visible Codex models from `<codex_dir>/models_cache.json` (deduplicated, preserving order).
#[must_use]
pub fn codex_models_from_cache(codex_dir: &Path) -> Vec<AgentModel> {
    let Ok(raw) = std::fs::read_to_string(codex_dir.join("models_cache.json")) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(models) = val.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in models {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(slug) = obj
            .get("slug")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if let Some(vis) = obj.get("visibility").and_then(Value::as_str)
            && vis != "list"
        {
            continue;
        }
        if !seen.insert(slug.to_owned()) {
            continue;
        }
        let label = obj
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(slug)
            .to_owned();
        out.push(AgentModel {
            value: slug.to_owned(),
            label,
        });
    }
    out
}

/// Read supported reasoning effort levels per Codex model slug from `<codex_dir>/models_cache.json`.
#[must_use]
pub fn codex_model_efforts_from_cache(codex_dir: &Path) -> BTreeMap<String, Vec<String>> {
    let Ok(raw) = std::fs::read_to_string(codex_dir.join("models_cache.json")) else {
        return BTreeMap::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return BTreeMap::new();
    };
    let Some(models) = val.get("models").and_then(Value::as_array) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for entry in models {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(slug) = obj
            .get("slug")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.contains_key(slug) {
            continue;
        }
        let Some(levels) = obj
            .get("supported_reasoning_levels")
            .and_then(Value::as_array)
        else {
            continue;
        };
        let mut efforts = Vec::new();
        for item in levels {
            if let Some(eff) = item
                .as_object()
                .and_then(|m| m.get("effort"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && !efforts.iter().any(|e| e == eff)
            {
                efforts.push(eff.to_owned());
            }
        }
        if !efforts.is_empty() {
            out.insert(slug.to_owned(), efforts);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Process probing abstraction for deterministic agent discovery
// ---------------------------------------------------------------------------

/// Result of running a short CLI probe (`--version`, auth status).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Abstract process probe runner so discovery tests never spawn real CLIs.
#[async_trait]
pub trait ProcessProbe: Send + Sync {
    async fn run(&self, program: &Path, args: &[String], timeout: Duration) -> ProbeOutput;
}

/// Real OS process probe runner (scrubs internal `OPENWHISPER_*` tokens from child env).
#[derive(Debug, Default)]
pub struct OsProcessProbe;

#[async_trait]
impl ProcessProbe for OsProcessProbe {
    async fn run(&self, program: &Path, args: &[String], timeout: Duration) -> ProbeOutput {
        let mut cmd = Command::new(program);
        cmd.args(args).kill_on_drop(true);
        for (k, _) in std::env::vars() {
            if k.starts_with("OPENWHISPER_") {
                cmd.env_remove(k);
            }
        }
        let res = tokio::time::timeout(timeout, cmd.output()).await;
        match res {
            Ok(Ok(output)) => ProbeOutput {
                exit_code: output.status.code(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            },
            _ => ProbeOutput {
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
            },
        }
    }
}

/// Deterministic fake probe runner for unit tests.
#[derive(Default)]
pub struct FakeProcessProbe {
    responses: Mutex<HashMap<(String, Vec<String>), ProbeOutput>>,
}

impl FakeProcessProbe {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, program: impl Into<String>, args: Vec<String>, output: ProbeOutput) {
        if let Ok(mut m) = self.responses.lock() {
            m.insert((program.into(), args), output);
        }
    }
}

#[async_trait]
impl ProcessProbe for FakeProcessProbe {
    async fn run(&self, program: &Path, args: &[String], _timeout: Duration) -> ProbeOutput {
        let key = (program.to_string_lossy().into_owned(), args.to_vec());
        self.responses
            .lock()
            .ok()
            .and_then(|m| m.get(&key).cloned())
            .unwrap_or(ProbeOutput {
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
            })
    }
}

/// Discovers and probes Claude Code, Codex, and OpenCode installs with session caching.
pub struct AgentDiscovery {
    probe: Arc<dyn ProcessProbe>,
    candidates: BTreeMap<String, Vec<PathBuf>>,
    cache: Mutex<Option<BTreeMap<String, Option<InstalledAgent>>>>,
}

impl AgentDiscovery {
    /// Construct discovery with an explicit candidate map (ideal for deterministic tests).
    #[must_use]
    pub fn with_candidates(
        probe: Arc<dyn ProcessProbe>,
        candidates: BTreeMap<String, Vec<PathBuf>>,
    ) -> Self {
        Self {
            probe,
            candidates,
            cache: Mutex::new(None),
        }
    }

    /// Return the last cached scan result without blocking.
    #[must_use]
    pub fn cached_scan(&self) -> Option<BTreeMap<String, Option<InstalledAgent>>> {
        self.cache.lock().ok().and_then(|g| g.clone())
    }

    /// Find the newest working executable without asking for account information.
    pub async fn find_agent(&self, agent_id: &str) -> Option<InstalledAgent> {
        let spec = find_agent_spec(agent_id)?;
        let paths = self.candidates.get(agent_id)?;
        let mut best: Option<((i64, i64, i64, i64), InstalledAgent)> = None;

        for path in paths {
            let ver_out = self
                .probe
                .run(path, &["--version".to_owned()], VERSION_TIMEOUT)
                .await;
            if ver_out.exit_code != Some(0) {
                continue;
            }
            let combined = format!("{}\n{}", ver_out.stdout, ver_out.stderr);
            let parsed = parse_version(&combined);
            let Some(key) = parsed.key else {
                continue;
            };
            let min = (
                spec.min_version.0,
                spec.min_version.1,
                spec.min_version.2,
                0,
            );
            let problem = if key < min {
                format!(
                    "OpenWhisper needs {} {}.{}.{} or newer. {}",
                    spec.name,
                    spec.min_version.0,
                    spec.min_version.1,
                    spec.min_version.2,
                    spec.update_hint
                )
            } else {
                String::new()
            };
            let candidate = InstalledAgent {
                id: spec.id.to_owned(),
                path: path.clone(),
                version: parsed.text,
                account: String::new(),
                signed_in: None,
                problem,
            };
            if best.as_ref().is_none_or(|(k, _)| key > *k) {
                best = Some((key, candidate));
            }
        }

        best.map(|(_, agent)| agent)
    }

    /// Only supported versions are eligible for sign-in checks.
    pub async fn probe_agent(&self, agent_id: &str) -> Option<InstalledAgent> {
        let mut found = self.find_agent(agent_id).await?;
        if !found.problem.is_empty() {
            return Some(found);
        }
        let spec = find_agent_spec(agent_id)?;
        // Probe sign-in for Claude Code and Codex (never starts a background OpenCode service).
        match spec.kind {
            InstalledAgentKind::ClaudeCode => {
                let auth = self
                    .probe
                    .run(
                        &found.path,
                        &["auth".to_owned(), "status".to_owned()],
                        AUTH_TIMEOUT,
                    )
                    .await;
                let (signed_in, account) = claude_sign_in_from(
                    auth.exit_code,
                    &format!("{}\n{}", auth.stdout, auth.stderr),
                );
                found.signed_in = signed_in;
                found.account = account;
            }
            InstalledAgentKind::Codex => {
                let auth = self
                    .probe
                    .run(
                        &found.path,
                        &["login".to_owned(), "status".to_owned()],
                        AUTH_TIMEOUT,
                    )
                    .await;
                let (signed_in, account) = codex_sign_in_from(
                    auth.exit_code,
                    &format!("{}\n{}", auth.stdout, auth.stderr),
                );
                found.signed_in = signed_in;
                found.account = account;
            }
            InstalledAgentKind::OpenCode => {}
        }
        Some(found)
    }

    /// Scan all supported installed agents, caching the result for the session.
    pub async fn scan_all(&self, refresh: bool) -> BTreeMap<String, Option<InstalledAgent>> {
        if !refresh && let Some(cached) = self.cached_scan() {
            return cached;
        }
        let mut results = BTreeMap::new();
        for spec in AGENT_SPECS {
            let probed = self.probe_agent(spec.id).await;
            results.insert(spec.id.to_owned(), probed);
        }
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some(results.clone());
        }
        results
    }
}

// ---------------------------------------------------------------------------
// ACP JSON-RPC 2.0 protocol types & helpers (`meeting/agent/installed/acp.py`)
// ---------------------------------------------------------------------------

/// Client identity sent during ACP `initialize` (always identifies `OpenWhisper`).
#[must_use]
pub fn acp_client_info() -> Value {
    let identity = AppIdentity::openwhisper();
    json!({
        "name": identity.product.to_lowercase(),
        "title": identity.product,
        "version": "1",
    })
}

/// Strict deny-all client capabilities advertised over ACP (agents never touch files or terminals).
#[must_use]
pub fn acp_client_capabilities() -> Value {
    json!({
        "fs": { "readTextFile": false, "writeTextFile": false },
        "terminal": false,
    })
}

/// Outbound JSON-RPC 2.0 ACP request frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl AcpRequest {
    /// Construct a JSON-RPC 2.0 request.
    #[must_use]
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_owned(),
            id,
            method: method.into(),
            params,
        }
    }

    /// Serialize as one NDJSON line (terminated by `\n`).
    pub fn to_ndjson_line(&self) -> AiResult<String> {
        let mut line = serde_json::to_string(self)?;
        line.push('\n');
        Ok(line)
    }
}

/// Outbound JSON-RPC 2.0 ACP notification frame (no `id`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl AcpNotification {
    #[must_use]
    pub fn new(method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_owned(),
            method: method.into(),
            params,
        }
    }

    pub fn to_ndjson_line(&self) -> AiResult<String> {
        let mut line = serde_json::to_string(self)?;
        line.push('\n');
        Ok(line)
    }
}

/// Inbound JSON-RPC 2.0 ACP error payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Value,
}

/// Inbound JSON-RPC 2.0 ACP response frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<AcpRpcError>,
}

/// Parse one NDJSON line received from an ACP agent into a response, notification, or agent request.
#[derive(Debug, Clone, PartialEq)]
pub enum AcpIncoming {
    Response(AcpResponse),
    Notification(AcpNotification),
    AgentRequest(AcpRequest),
}

/// Parse a single NDJSON line emitted by an ACP server.
pub fn parse_acp_line(line: &str) -> AiResult<AcpIncoming> {
    let val: Value = serde_json::from_str(line.trim())?;
    let obj = val.as_object().ok_or_else(|| AiError::Acp {
        message: "ACP frame is not a JSON object".to_owned(),
        code: None,
    })?;
    let has_id = obj.contains_key("id");
    let has_method = obj.contains_key("method");
    if has_id && has_method {
        let req: AcpRequest = serde_json::from_value(val)?;
        Ok(AcpIncoming::AgentRequest(req))
    } else if has_id {
        let resp: AcpResponse = serde_json::from_value(val)?;
        Ok(AcpIncoming::Response(resp))
    } else if has_method {
        let notif: AcpNotification = serde_json::from_value(val)?;
        Ok(AcpIncoming::Notification(notif))
    } else {
        Err(AiError::Acp {
            message: "Unrecognized ACP JSON-RPC frame".to_owned(),
            code: None,
        })
    }
}

/// Extract selectable model choices from an ACP `session/new` result.
#[must_use]
pub fn acp_model_choices(session: &Value) -> Vec<AgentModel> {
    acp_choices(session, "model")
}

fn acp_choices(session: &Value, option_id: &str) -> Vec<AgentModel> {
    let mut out = Vec::new();
    let Some(options) = session.get("configOptions").and_then(Value::as_array) else {
        return out;
    };
    let Some(model_opt) = options
        .iter()
        .find(|o| o.get("id").and_then(Value::as_str) == Some(option_id))
    else {
        return out;
    };
    let Some(raw_opts) = model_opt.get("options").and_then(Value::as_array) else {
        return out;
    };
    for entry in raw_opts {
        if let Some(group) = entry.get("options").and_then(Value::as_array) {
            for item in group {
                if let Some(v) = item.get("value").and_then(Value::as_str) {
                    let label = item
                        .get("name")
                        .or_else(|| item.get("label"))
                        .and_then(Value::as_str)
                        .unwrap_or(v);
                    out.push(AgentModel {
                        value: v.to_owned(),
                        label: label.to_owned(),
                    });
                }
            }
        } else if let Some(v) = entry.get("value").and_then(Value::as_str) {
            let label = entry
                .get("name")
                .or_else(|| entry.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(v);
            out.push(AgentModel {
                value: v.to_owned(),
                label: label.to_owned(),
            });
        }
    }
    out
}

/// Build an ACP JSON-RPC refusal frame for unsolicited agent requests (`fs/*`, `terminal/*`, etc.).
#[must_use]
pub fn acp_refusal_response(id: u64, method: &str) -> String {
    let resp = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32601,
            "message": format!("OpenWhisper refuses agent request '{method}'")
        }
    });
    format!("{resp}\n")
}

// ---------------------------------------------------------------------------
// InstalledAgentRunner trait, CLI lockdown builders & FakeAgentRunner
// ---------------------------------------------------------------------------

/// Activity event kinds reported while an installed agent pass runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentEventKind {
    Start,
    Thinking,
    Writing,
    Tool,
    Turn,
    Retry,
    Settled,
}

/// Loopback MCP server configuration attached to an installed-agent pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub url: String,
    #[serde(default)]
    pub bearer_token: Option<String>,
}

/// Request handed to an [`InstalledAgentRunner`] for a single pass.
#[derive(Debug, Clone)]
pub struct PassRequest {
    pub agent_id: String,
    pub system_prompt: String,
    pub user_prompt: String,
    pub model: String,
    pub effort: String,
    pub timeout_s: f64,
    pub cancel: CancelToken,
    pub tools: Vec<Value>,
}

/// Result returned by an [`InstalledAgentRunner`] after one pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassOutcome {
    pub ok: bool,
    pub text: String,
    pub error: String,
    #[serde(default)]
    pub usage: Value,
    #[serde(default)]
    pub canceled: bool,
}

/// Build the temporary `--mcp-config` JSON payload for Claude Code pointing at `mcp`.
#[must_use]
pub fn build_claude_mcp_config(mcp: &McpServerConfig) -> Value {
    let mut server = Map::new();
    server.insert("type".to_owned(), Value::String("http".to_owned()));
    server.insert("url".to_owned(), Value::String(mcp.url.clone()));
    if let Some(tok) = mcp
        .bearer_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        server.insert(
            "headers".to_owned(),
            json!({ "Authorization": format!("Bearer {tok}") }),
        );
    }
    json!({
        "mcpServers": {
            "openwhisper": Value::Object(server),
        }
    })
}

/// Build the `mcpServers` array passed to OpenCode ACP `session/new`.
#[must_use]
pub fn build_opencode_mcp_servers(mcp: Option<&McpServerConfig>) -> Value {
    let Some(cfg) = mcp.filter(|c| !c.url.trim().is_empty()) else {
        return Value::Array(Vec::new());
    };
    let headers = match cfg
        .bearer_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(tok) => json!([{ "name": "Authorization", "value": format!("Bearer {tok}") }]),
        None => Value::Array(Vec::new()),
    };
    json!([{
        "name": "openwhisper",
        "type": "http",
        "url": cfg.url,
        "headers": headers,
    }])
}

/// Build the exact lockdown CLI argv for a headless Claude Code pass.
/// Disables all built-in tools (`--tools ""`), enforces strict MCP config, and outputs JSON.
#[must_use]
pub fn build_claude_headless_argv(request: &PassRequest) -> Vec<String> {
    build_claude_headless_argv_with_mcp(request, None)
}

/// Build the lockdown CLI argv for a headless Claude Code pass with an optional `--mcp-config` file.
#[must_use]
pub fn build_claude_headless_argv_with_mcp(
    request: &PassRequest,
    mcp_config_path: Option<&Path>,
) -> Vec<String> {
    let mut argv = vec![
        "-p".to_owned(),
        "--output-format".to_owned(),
        "json".to_owned(),
        "--tools".to_owned(),
        String::new(),
        "--strict-mcp-config".to_owned(),
        "--no-session-persistence".to_owned(),
    ];
    if let Some(path) = mcp_config_path {
        argv.push("--mcp-config".to_owned());
        argv.push(path.to_string_lossy().into_owned());
    }
    if !request.system_prompt.trim().is_empty() {
        argv.push("--system-prompt".to_owned());
        argv.push(request.system_prompt.clone());
    }
    if !request.model.trim().is_empty() {
        argv.push("--model".to_owned());
        argv.push(request.model.clone());
    }
    if !request.effort.trim().is_empty() && request.effort != "off" {
        argv.push("--effort".to_owned());
        argv.push(request.effort.clone());
    }
    argv.push(request.user_prompt.clone());
    argv
}

/// Build the exact lockdown CLI argv for a headless Codex pass.
/// Forces `--json` JSONL output and read-only sandbox with shell tools disabled.
#[must_use]
pub fn build_codex_headless_argv(request: &PassRequest) -> Vec<String> {
    build_codex_headless_argv_with_mcp(request, None)
}

/// Build the lockdown CLI argv for a headless Codex pass with optional loopback MCP server config.
#[must_use]
pub fn build_codex_headless_argv_with_mcp(
    request: &PassRequest,
    mcp: Option<&McpServerConfig>,
) -> Vec<String> {
    let mut argv = vec![
        "exec".to_owned(),
        "--json".to_owned(),
        "--sandbox".to_owned(),
        "read-only".to_owned(),
        "--ephemeral".to_owned(),
        "--skip-git-repo-check".to_owned(),
        "-c".to_owned(),
        "shell_tool=false".to_owned(),
    ];
    if let Some(cfg) = mcp.filter(|c| !c.url.trim().is_empty()) {
        let quoted_url = serde_json::to_string(&cfg.url).unwrap_or_else(|_| "\"\"".to_owned());
        argv.push("-c".to_owned());
        argv.push(format!("mcp_servers.openwhisper.url={quoted_url}"));
        if let Some(tok) = cfg
            .bearer_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let bearer = serde_json::to_string(&format!("Bearer {tok}"))
                .unwrap_or_else(|_| "\"\"".to_owned());
            argv.push("-c".to_owned());
            argv.push(format!(
                "mcp_servers.openwhisper.http_headers.Authorization={bearer}"
            ));
        }
    }
    if !request.model.trim().is_empty() {
        argv.push("-m".to_owned());
        argv.push(request.model.clone());
    }
    if !request.effort.trim().is_empty() && request.effort != "off" {
        argv.push("-c".to_owned());
        argv.push(format!("model_reasoning_effort=\"{}\"", request.effort));
    }
    let prompt = if request.system_prompt.trim().is_empty() {
        request.user_prompt.clone()
    } else {
        format!("{}\n\n{}", request.system_prompt, request.user_prompt)
    };
    argv.push(prompt);
    argv
}

fn unwrap_codex_error_message(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
        && let Some(inner) = map
            .get("error")
            .and_then(Value::as_object)
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
        && !inner.trim().is_empty()
    {
        return inner.trim().to_owned();
    }
    trimmed.to_owned()
}

fn normalize_usage_value(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let read_u64 = |keys: &[&str]| -> Option<u64> {
        for &k in keys {
            if let Some(v) = obj.get(k) {
                if let Some(n) = v.as_u64() {
                    return Some(n);
                }
                if let Some(f) = v.as_f64().filter(|f| f.is_finite() && *f >= 0.0) {
                    return Some(f as u64);
                }
                if let Some(s) = v.as_str()
                    && let Ok(n) = s.trim().parse::<u64>()
                {
                    return Some(n);
                }
            }
        }
        None
    };

    let input = read_u64(&["input_tokens", "prompt_tokens", "inputTokens"]).unwrap_or(0);
    let cached = read_u64(&[
        "cached_input_tokens",
        "cache_read_input_tokens",
        "cachedReadTokens",
    ])
    .unwrap_or(0);
    let cache_creation = read_u64(&["cache_creation_input_tokens"]).unwrap_or(0);
    let output = read_u64(&["output_tokens", "completion_tokens", "outputTokens"]).unwrap_or(0);
    let total = read_u64(&["total_tokens", "totalTokens"])
        .filter(|&t| t > 0)
        .unwrap_or_else(|| input.saturating_add(cache_creation).saturating_add(output));

    if input == 0 && cached == 0 && cache_creation == 0 && output == 0 && total == 0 {
        return json!({});
    }
    let mut out = Map::new();
    out.insert("input_tokens".to_owned(), json!(input));
    out.insert("output_tokens".to_owned(), json!(output));
    out.insert("total_tokens".to_owned(), json!(total));
    if cached > 0 {
        out.insert("cached_input_tokens".to_owned(), json!(cached));
    }
    if cache_creation > 0 {
        out.insert(
            "cache_creation_input_tokens".to_owned(),
            json!(cache_creation),
        );
    }
    Value::Object(out)
}

/// Parse Codex `exec --json` NDJSON stdout + stderr into a [`PassOutcome`] with real token usage.
#[must_use]
pub fn parse_codex_answer(stdout: &str, stderr: &str) -> PassOutcome {
    let mut answer = String::new();
    let mut completed = false;
    let mut failed_msg = String::new();
    let mut last_err = String::new();
    let mut usage = json!({});

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(kind) = ev.get("type").and_then(Value::as_str) else {
            continue;
        };
        match kind {
            "item.completed" => {
                if let Some(item) = ev.get("item").and_then(Value::as_object)
                    && item.get("type").and_then(Value::as_str) == Some("agent_message")
                    && let Some(text) = item.get("text").and_then(Value::as_str)
                    && !text.trim().is_empty()
                {
                    answer = text.trim().to_owned();
                }
            }
            "turn.completed" => {
                completed = true;
                if let Some(u) = ev.get("usage") {
                    let norm = normalize_usage_value(u);
                    if norm.as_object().is_some_and(|m| !m.is_empty()) {
                        usage = norm;
                    }
                }
            }
            "turn.failed" => {
                if let Some(msg) = ev
                    .get("error")
                    .and_then(Value::as_object)
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                {
                    failed_msg = unwrap_codex_error_message(msg);
                } else if let Some(msg) = ev.get("error").and_then(Value::as_str) {
                    failed_msg = unwrap_codex_error_message(msg);
                } else if failed_msg.is_empty() {
                    failed_msg = "Codex couldn't finish.".to_owned();
                }
            }
            "error" => {
                if let Some(msg) = ev.get("message").and_then(Value::as_str) {
                    last_err = unwrap_codex_error_message(msg);
                }
            }
            _ => {}
        }
    }

    if !failed_msg.is_empty() {
        return PassOutcome {
            ok: false,
            text: String::new(),
            error: failed_msg,
            usage,
            canceled: false,
        };
    }
    if completed && !answer.is_empty() {
        return PassOutcome {
            ok: true,
            text: answer,
            error: String::new(),
            usage,
            canceled: false,
        };
    }
    if !last_err.is_empty() {
        return PassOutcome {
            ok: false,
            text: String::new(),
            error: last_err,
            usage,
            canceled: false,
        };
    }
    let tail = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("Codex exited without returning a response.");
    PassOutcome {
        ok: false,
        text: String::new(),
        error: tail.to_owned(),
        usage,
        canceled: false,
    }
}

/// Parse Claude Code `--output-format json` stdout + stderr into a [`PassOutcome`] with usage.
#[must_use]
pub fn parse_claude_answer(stdout: &str, stderr: &str) -> PassOutcome {
    let trimmed = stdout.trim();
    let parsed_result = serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| match &v {
            Value::Object(_) => Some(v),
            Value::Array(items) => items
                .iter()
                .rev()
                .find(|item| item.get("type").and_then(Value::as_str) == Some("result"))
                .cloned(),
            _ => None,
        })
        .or_else(|| {
            trimmed
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
                .rfind(|v| v.get("type").and_then(Value::as_str) == Some("result"))
        });

    if let Some(obj) = parsed_result {
        let usage = obj
            .get("usage")
            .map(normalize_usage_value)
            .unwrap_or_else(|| json!({}));
        let is_error = obj
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let subtype = obj.get("subtype").and_then(Value::as_str).unwrap_or("");
        let text = obj
            .get("result")
            .or_else(|| obj.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if is_error || (!subtype.is_empty() && subtype != "success") {
            let err = if !text.is_empty() {
                text
            } else if !subtype.is_empty() {
                subtype.to_owned()
            } else {
                "Claude Code failed.".to_owned()
            };
            return PassOutcome {
                ok: false,
                text: String::new(),
                error: err,
                usage,
                canceled: false,
            };
        }
        return PassOutcome {
            ok: true,
            text,
            error: String::new(),
            usage,
            canceled: false,
        };
    }

    if !trimmed.is_empty() {
        return PassOutcome {
            ok: true,
            text: trimmed.to_owned(),
            error: String::new(),
            usage: json!({}),
            canceled: false,
        };
    }
    let tail = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("Claude Code exited without output.");
    PassOutcome {
        ok: false,
        text: String::new(),
        error: tail.to_owned(),
        usage: json!({}),
        canceled: false,
    }
}

/// Spell out exact prefixed MCP tool names for an installed agent's system prompt.
#[must_use]
pub fn tool_contract(tools: &[Value], agent_name: &str, prefix: &str, closing: &str) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let mut lines = vec![format!(
        "Available OpenWhisper tools for {agent_name} (call these exact tool names):"
    )];
    for tool in tools {
        let name = tool
            .get("name")
            .or_else(|| tool.get("function").and_then(|f| f.get("name")))
            .and_then(Value::as_str)
            .unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let desc = tool
            .get("description")
            .or_else(|| tool.get("function").and_then(|f| f.get("description")))
            .and_then(Value::as_str)
            .unwrap_or("");
        lines.push(format!("- {prefix}{name}: {desc}"));
    }
    if !closing.trim().is_empty() {
        lines.push(closing.to_owned());
    }
    lines.join("\n")
}

fn document_error(reason: impl Into<String>) -> PassOutcome {
    PassOutcome {
        ok: false,
        text: String::new(),
        error: reason.into(),
        usage: json!({}),
        canceled: false,
    }
}

/// Attached PNGs are confined to a dedicated document pass. Neither dictation
/// cleanup nor the tool-enabled agent runner accepts file attachments.
fn image_blocks(images: &[PathBuf], claude: bool) -> std::io::Result<Vec<Value>> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    images.iter().map(|path| {
        let bytes = std::fs::read(path)?;
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Expected a PNG screenshot"));
        }
        let data = STANDARD.encode(bytes);
        Ok(if claude {
            json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}})
        } else {
            json!({"type":"image","mimeType":"image/png","data":data})
        })
    }).collect()
}

fn document_input(
    argv: &mut Vec<String>,
    agent: &str,
    images: &[PathBuf],
) -> std::io::Result<Vec<u8>> {
    // Keep long or sensitive narration off the command line.
    let prompt = argv.pop().unwrap_or_default();
    if agent == "codex" {
        for path in images {
            argv.extend(["--image".to_owned(), path.to_string_lossy().into_owned()]);
        }
        // --image accepts multiple values. A flag must separate the last
        // image from the stdin sentinel, or it becomes another image path.
        // Keep this pass isolated from the user's configured MCP servers.
        argv.extend([
            "--ignore-user-config".into(),
            "--disable".into(),
            "shell_tool".into(),
            "-".into(),
        ]);
        return Ok(prompt.into_bytes());
    }
    let mut content = image_blocks(images, true)?;
    content.push(json!({"type":"text","text":prompt}));
    if let Some(idx) = argv.iter().position(|arg| arg == "--output-format") {
        argv[idx + 1] = "stream-json".to_owned();
    }
    argv.extend([
        "--verbose".into(),
        "--input-format".into(),
        "stream-json".into(),
    ]);
    let mut bytes =
        serde_json::to_vec(&json!({"type":"user","message":{"role":"user","content":content}}))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Paired questions without an explicit agent prefer the host's Walkthrough
/// agent. A host configured to delegate must still answer locally.
pub fn question_candidates(preferred: &str) -> impl Iterator<Item = &'static AgentSpec> {
    let first = find_agent_spec(preferred);
    first.into_iter().chain(
        AGENT_SPECS
            .iter()
            .filter(move |spec| first.is_none_or(|preferred| preferred.id != spec.id)),
    )
}

pub async fn default_question_agent(
    runner: &dyn InstalledAgentRunner,
    preferred: &str,
) -> Option<&'static str> {
    for spec in question_candidates(preferred) {
        if runner
            .probe(spec.id)
            .await
            .is_some_and(|agent| agent.usable())
        {
            return Some(spec.id);
        }
    }
    None
}

/// Local and paired actions share the same tool-free question, deadline and cancellation.
/// Dropping the caller must stop delegated work even when the runner uses another task.
pub async fn quick_answer(
    runner: &dyn InstalledAgentRunner,
    agent_id: &str,
    text: String,
    model: String,
    timeout: Duration,
) -> PassOutcome {
    let Some(spec) = find_agent_spec(agent_id) else {
        return document_error("Choose Claude Code, Codex or OpenCode for this action.");
    };
    if text.trim().is_empty() {
        return document_error(format!("There's nothing to ask {}.", spec.name));
    }
    if model.chars().count() > 200
        || !model
            .chars()
            .all(|ch| ch.is_alphanumeric() || "_.:/@[]+-".contains(ch))
    {
        return document_error("That model name can't be used. Pick another in Settings.");
    }

    struct StopOnDrop(CancelToken);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let stop = StopOnDrop(CancelToken::new());
    let request = PassRequest {
        agent_id: spec.id.to_owned(),
        system_prompt: "Answer briefly in plain text. You can't use tools or files.".into(),
        user_prompt: text,
        model,
        effort: String::new(),
        timeout_s: timeout.as_secs_f64(),
        cancel: stop.0.clone(),
        tools: Vec::new(),
    };
    let mut outcome = tokio::time::timeout(timeout, runner.run_question(request))
        .await
        .unwrap_or_else(|_| document_error(format!("{} didn't answer in time.", spec.name)));
    if outcome.canceled || !outcome.ok {
        outcome.ok = false;
        outcome.text.clear();
    }
    outcome
}

/// Async trait for probing and running passes through installed coding agents.
#[async_trait]
pub trait InstalledAgentRunner: Send + Sync {
    /// Supported efforts for a selected model, shared by Settings and execution.
    fn thinking_levels(&self, agent_id: &str, model: &str) -> Vec<ow_core::ReasoningEffort> {
        crate::llm::catalog::agent_levels(agent_id, model)
    }

    /// Probe whether `agent_id` is installed and usable.
    async fn probe(&self, agent_id: &str) -> Option<InstalledAgent>;

    /// List models available for `agent_id`.
    async fn list_models(&self, agent_id: &str) -> Vec<AgentModel>;

    /// Execute one pass on the installed agent.
    async fn run_pass(&self, request: PassRequest) -> PassOutcome;

    /// Ask a single tool-free question. CLI runners must keep the question off argv.
    async fn run_question(&self, request: PassRequest) -> PassOutcome {
        self.run_pass(request).await
    }

    async fn run_document_pass(&self, _request: PassRequest, _images: Vec<PathBuf>) -> PassOutcome {
        document_error("This agent cannot accept a walkthrough")
    }

    /// Execute one pass on the installed agent with an optional loopback MCP server configuration.
    async fn run_pass_with_mcp(
        &self,
        request: PassRequest,
        mcp: Option<McpServerConfig>,
    ) -> PassOutcome {
        let _ = mcp;
        self.run_pass(request).await
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Production headless CLI / ACP runner over `tokio::process::Command`.
pub struct CliAgentRunner {
    discovery: Arc<AgentDiscovery>,
    codex_dir: Option<PathBuf>,
}

impl CliAgentRunner {
    #[must_use]
    pub fn new(discovery: Arc<AgentDiscovery>) -> Self {
        Self {
            discovery,
            codex_dir: None,
        }
    }

    /// Override the Codex config/cache directory (`CODEX_HOME`) used by [`Self::list_models`].
    #[must_use]
    pub fn with_codex_dir(mut self, codex_dir: impl Into<PathBuf>) -> Self {
        self.codex_dir = Some(codex_dir.into());
        self
    }

    fn resolved_codex_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.codex_dir {
            return Some(dir.clone());
        }
        if let Ok(env_dir) = std::env::var("CODEX_HOME")
            && !env_dir.trim().is_empty()
        {
            return Some(PathBuf::from(env_dir));
        }
        std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .ok()
            .filter(|h| !h.trim().is_empty())
            .map(|home| PathBuf::from(home).join(".codex"))
    }

    async fn probe_opencode_acp_models(&self, binary: &Path) -> Vec<AgentModel> {
        let mut cmd = Command::new(binary);
        cmd.arg("acp")
            .kill_on_drop(true)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        for (k, _) in std::env::vars() {
            if k.starts_with("OPENWHISPER_") {
                cmd.env_remove(k);
            }
        }
        let Ok(mut child) = cmd.spawn() else {
            return Vec::new();
        };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill().await;
            return Vec::new();
        };
        let mut reader = BufReader::new(stdout).lines();
        let cwd = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .to_string_lossy()
            .into_owned();

        let init_req = AcpRequest::new(
            1,
            "initialize",
            json!({
                "protocolVersion": ACP_PROTOCOL_VERSION,
                "clientInfo": acp_client_info(),
                "clientCapabilities": acp_client_capabilities(),
            }),
        );
        let session_req = AcpRequest::new(
            2,
            "session/new",
            json!({
                "cwd": cwd,
                "mcpServers": [],
            }),
        );

        let work = async {
            if let Ok(line) = init_req.to_ndjson_line() {
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    return Vec::new();
                }
                let _ = stdin.flush().await;
            }
            let mut session_sent = false;
            while let Ok(Some(line)) = reader.next_line().await {
                let Ok(incoming) = parse_acp_line(&line) else {
                    continue;
                };
                match incoming {
                    AcpIncoming::AgentRequest(req) => {
                        let refusal = acp_refusal_response(req.id, &req.method);
                        let _ = stdin.write_all(refusal.as_bytes()).await;
                        let _ = stdin.flush().await;
                    }
                    AcpIncoming::Notification(_) => {}
                    AcpIncoming::Response(resp) => {
                        if resp.error.is_some() {
                            return Vec::new();
                        }
                        if resp.id == 1 && !session_sent {
                            session_sent = true;
                            if let Ok(sline) = session_req.to_ndjson_line() {
                                if stdin.write_all(sline.as_bytes()).await.is_err() {
                                    return Vec::new();
                                }
                                let _ = stdin.flush().await;
                            }
                        } else if resp.id == 2 {
                            return resp
                                .result
                                .as_ref()
                                .map(acp_model_choices)
                                .unwrap_or_default();
                        }
                    }
                }
            }
            Vec::new()
        };

        let models = tokio::time::timeout(Duration::from_secs(5), work)
            .await
            .unwrap_or_default();
        let _ = child.kill().await;
        models
    }

    async fn run_opencode_acp(
        &self,
        binary: &Path,
        request: &PassRequest,
        mcp: Option<&McpServerConfig>,
        document: Option<(&Path, &[PathBuf])>,
    ) -> PassOutcome {
        let mut cmd = Command::new(binary);
        if let Some((dir, _)) = document {
            cmd.current_dir(dir)
                .env("OPENCODE_CONFIG_CONTENT", r#"{"permission":{"*":"deny"}}"#);
        }
        cmd.arg("acp")
            .kill_on_drop(true)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        for (k, _) in std::env::vars() {
            if k.starts_with("OPENWHISPER_") {
                cmd.env_remove(k);
            }
        }
        let Ok(mut child) = cmd.spawn() else {
            return PassOutcome {
                ok: false,
                text: String::new(),
                error: "Could not start OpenCode ACP process.".to_owned(),
                usage: json!({}),
                canceled: false,
            };
        };

        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill().await;
            return PassOutcome {
                ok: false,
                text: String::new(),
                error: "OpenCode ACP stdin unavailable.".to_owned(),
                usage: json!({}),
                canceled: false,
            };
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill().await;
            return PassOutcome {
                ok: false,
                text: String::new(),
                error: "OpenCode ACP stdout unavailable.".to_owned(),
                usage: json!({}),
                canceled: false,
            };
        };
        let mut reader = BufReader::new(stdout).lines();

        let cwd = document
            .map(|(dir, _)| dir.to_owned())
            .map_or_else(std::env::current_dir, Ok)
            .unwrap_or_else(|_| PathBuf::from("."))
            .to_string_lossy()
            .into_owned();
        let init_req = AcpRequest::new(
            1,
            "initialize",
            json!({
                "protocolVersion": ACP_PROTOCOL_VERSION,
                "clientInfo": acp_client_info(),
                "clientCapabilities": acp_client_capabilities(),
            }),
        );
        let session_req = AcpRequest::new(
            2,
            "session/new",
            json!({
                "cwd": cwd,
                "mcpServers": build_opencode_mcp_servers(mcp),
            }),
        );
        let combined_prompt = if request.system_prompt.trim().is_empty() {
            request.user_prompt.clone()
        } else {
            format!("{}\n\n{}", request.system_prompt, request.user_prompt)
        };
        let mut prompt = vec![json!({"type":"text","text":combined_prompt})];
        if let Some((_, images)) = document {
            match image_blocks(images, false) {
                Ok(blocks) => prompt.extend(blocks),
                Err(err) => return document_error(err.to_string()),
            }
        }
        let requested_model = request.model.trim().to_owned();
        let has_mcp = mcp.is_some_and(|c| !c.url.trim().is_empty());

        let timeout = Duration::from_secs_f64(request.timeout_s.max(1.0));
        let work = async {
            if let Ok(line) = init_req.to_ndjson_line() {
                let _ = stdin.write_all(line.as_bytes()).await;
                let _ = stdin.flush().await;
            }
            let mut collected_text = String::new();
            let mut session_sent = false;
            let mut supports_effort = false;
            let mut prompt_sent = false;
            let mut session_id: Option<String> = None;

            while let Ok(Some(line)) = reader.next_line().await {
                if request.cancel.is_cancelled() {
                    return PassOutcome {
                        ok: false,
                        text: String::new(),
                        error: "canceled".to_owned(),
                        usage: json!({}),
                        canceled: true,
                    };
                }
                let Ok(incoming) = parse_acp_line(&line) else {
                    continue;
                };
                match incoming {
                    AcpIncoming::AgentRequest(req) => {
                        let reply = if req.method == "session/request_permission" {
                            let tool_name = req
                                .params
                                .get("toolCall")
                                .and_then(Value::as_object)
                                .and_then(|tc| {
                                    tc.get("title").and_then(Value::as_str).or_else(|| {
                                        tc.get("rawInput")
                                            .and_then(Value::as_object)
                                            .and_then(|ri| ri.get("tool"))
                                            .and_then(Value::as_str)
                                    })
                                })
                                .unwrap_or("");
                            let allow_ow = has_mcp && tool_name.starts_with("openwhisper_");
                            let prefs: &[&str] = if allow_ow {
                                &["allow_once", "allow_always"]
                            } else {
                                &["reject_once", "reject_always"]
                            };
                            let chosen = req
                                .params
                                .get("options")
                                .and_then(Value::as_array)
                                .and_then(|opts| {
                                    prefs.iter().find_map(|&wanted| {
                                        opts.iter().find_map(|o| {
                                            let m = o.as_object()?;
                                            if m.get("kind").and_then(Value::as_str) == Some(wanted)
                                            {
                                                m.get("optionId")
                                                    .and_then(Value::as_str)
                                                    .map(str::to_owned)
                                            } else {
                                                None
                                            }
                                        })
                                    })
                                });
                            let outcome = match chosen {
                                Some(option_id) => {
                                    json!({ "outcome": "selected", "optionId": option_id })
                                }
                                None => json!({ "outcome": "cancelled" }),
                            };
                            format!(
                                "{}\n",
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req.id,
                                    "result": { "outcome": outcome },
                                })
                            )
                        } else {
                            acp_refusal_response(req.id, &req.method)
                        };
                        let _ = stdin.write_all(reply.as_bytes()).await;
                        let _ = stdin.flush().await;
                    }
                    AcpIncoming::Notification(notif) => {
                        if notif.method == "session/update"
                            && let Some(update) =
                                notif.params.get("update").and_then(Value::as_object)
                            && update.get("sessionUpdate").and_then(Value::as_str)
                                == Some("agent_message_chunk")
                            && let Some(text) = update
                                .get("content")
                                .and_then(Value::as_object)
                                .and_then(|c| c.get("text"))
                                .and_then(Value::as_str)
                        {
                            collected_text.push_str(text);
                        } else if let Some(delta) = notif
                            .params
                            .get("delta")
                            .or_else(|| notif.params.get("text"))
                            .and_then(Value::as_str)
                        {
                            collected_text.push_str(delta);
                        }
                    }
                    AcpIncoming::Response(resp) => {
                        // An optional effort override may be refused. Use the model default in that case.
                        if let Some(err) = resp.error
                            && resp.id != 5
                        {
                            return PassOutcome {
                                ok: false,
                                text: String::new(),
                                error: err.message,
                                usage: json!({}),
                                canceled: false,
                            };
                        }
                        if resp.id == 1 && !session_sent {
                            session_sent = true;
                            if let Ok(sline) = session_req.to_ndjson_line() {
                                let _ = stdin.write_all(sline.as_bytes()).await;
                                let _ = stdin.flush().await;
                            }
                        } else if resp.id == 2 && session_id.is_none() {
                            let Some(sid) = resp
                                .result
                                .as_ref()
                                .and_then(|r| r.get("sessionId"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                            else {
                                return PassOutcome {
                                    ok: false,
                                    text: String::new(),
                                    error: "OpenCode ACP session/new returned no sessionId."
                                        .to_owned(),
                                    usage: json!({}),
                                    canceled: false,
                                };
                            };
                            session_id = Some(sid.clone());
                            let options = resp.result.as_ref().unwrap_or(&Value::Null);
                            supports_effort = acp_choices(options, "effort")
                                .iter()
                                .any(|item| item.value == request.effort);
                            if !requested_model.is_empty() {
                                let change = if acp_model_choices(options).is_empty() {
                                    AcpRequest::new(
                                        3,
                                        "session/set_model",
                                        json!({"sessionId":sid,"modelId":requested_model}),
                                    )
                                } else {
                                    AcpRequest::new(
                                        3,
                                        "session/set_config_option",
                                        json!({"sessionId":sid,"configId":"model","value":requested_model}),
                                    )
                                };
                                if let Ok(line) = change.to_ndjson_line() {
                                    let _ = stdin.write_all(line.as_bytes()).await;
                                    let _ = stdin.flush().await;
                                }
                                continue;
                            }
                        }
                        if matches!(resp.id, 2 | 3 | 5)
                            && !prompt_sent
                            && let Some(sid) = session_id.as_deref()
                        {
                            if resp.id == 3
                                && let Some(options) = resp
                                    .result
                                    .as_ref()
                                    .filter(|v| v["configOptions"].is_array())
                            {
                                supports_effort = acp_choices(options, "effort")
                                    .iter()
                                    .any(|item| item.value == request.effort);
                            }
                            let next = if resp.id != 5
                                && supports_effort
                                && !request.effort.is_empty()
                            {
                                AcpRequest::new(
                                    5,
                                    "session/set_config_option",
                                    json!({"sessionId":sid, "configId":"effort", "value":request.effort}),
                                )
                            } else {
                                prompt_sent = true;
                                AcpRequest::new(
                                    4,
                                    "session/prompt",
                                    json!({"sessionId":sid,"prompt":prompt}),
                                )
                            };
                            if let Ok(line) = next.to_ndjson_line() {
                                let _ = stdin.write_all(line.as_bytes()).await;
                                let _ = stdin.flush().await;
                            }
                        } else if resp.id == 4 {
                            let usage = resp
                                .result
                                .as_ref()
                                .and_then(|r| r.get("usage"))
                                .map(normalize_usage_value)
                                .unwrap_or_else(|| json!({}));
                            let stop_reason = resp
                                .result
                                .as_ref()
                                .and_then(|r| r.get("stopReason"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if stop_reason == "cancelled" {
                                return PassOutcome {
                                    ok: false,
                                    text: String::new(),
                                    error: "canceled".to_owned(),
                                    usage,
                                    canceled: true,
                                };
                            }
                            if stop_reason == "refusal" {
                                return PassOutcome {
                                    ok: false,
                                    text: String::new(),
                                    error: "OpenCode declined to answer.".to_owned(),
                                    usage,
                                    canceled: false,
                                };
                            }
                            if collected_text.is_empty()
                                && let Some(t) = resp
                                    .result
                                    .as_ref()
                                    .and_then(|r| r.get("text"))
                                    .and_then(Value::as_str)
                            {
                                collected_text.push_str(t);
                            }
                            return PassOutcome {
                                ok: true,
                                text: collected_text,
                                error: String::new(),
                                usage,
                                canceled: false,
                            };
                        }
                    }
                }
            }
            PassOutcome {
                ok: false,
                text: String::new(),
                error: "OpenCode ACP exited before completing the pass.".to_owned(),
                usage: json!({}),
                canceled: false,
            }
        };

        let outcome = tokio::select! {
            _ = request.cancel.cancelled() => PassOutcome {
                ok: false,
                text: String::new(),
                error: "canceled".to_owned(),
                usage: json!({}),
                canceled: true,
            },
            res = tokio::time::timeout(timeout, work) => {
                res.unwrap_or_else(|_| PassOutcome {
                    ok: false,
                    text: String::new(),
                    error: format!("Agent pass timed out after {:.0}s", request.timeout_s),
                    usage: json!({}),
                    canceled: false,
                })
            }
        };
        let _ = child.kill().await;
        outcome
    }
}

#[async_trait]
impl InstalledAgentRunner for CliAgentRunner {
    fn thinking_levels(&self, agent_id: &str, model: &str) -> Vec<ow_core::ReasoningEffort> {
        if agent_id == "codex"
            && let Some(dir) = self.resolved_codex_dir()
        {
            return crate::llm::catalog::codex_levels(model, &dir);
        }
        crate::llm::catalog::agent_levels(agent_id, model)
    }

    async fn probe(&self, agent_id: &str) -> Option<InstalledAgent> {
        self.discovery.probe_agent(agent_id).await
    }

    async fn list_models(&self, agent_id: &str) -> Vec<AgentModel> {
        let default_entry = AgentModel {
            value: String::new(),
            label: "Agent default".to_owned(),
        };
        match agent_id {
            "claude_code" => claude_models(),
            "codex" => {
                let mut models = vec![default_entry];
                if let Some(dir) = self.resolved_codex_dir() {
                    models.extend(codex_models_from_cache(&dir));
                }
                models
            }
            "opencode_cli" => {
                let mut models = vec![default_entry];
                if let Some(agent) = self.discovery.probe_agent("opencode_cli").await
                    && agent.usable()
                {
                    let mut seen = std::collections::HashSet::new();
                    for choice in self.probe_opencode_acp_models(&agent.path).await {
                        if !choice.value.is_empty() && seen.insert(choice.value.clone()) {
                            models.push(choice);
                        }
                    }
                }
                models
            }
            _ => vec![default_entry],
        }
    }

    async fn run_pass(&self, request: PassRequest) -> PassOutcome {
        self.run_pass_with_mcp(request, None).await
    }

    async fn run_pass_with_mcp(
        &self,
        request: PassRequest,
        mcp: Option<McpServerConfig>,
    ) -> PassOutcome {
        self.execute_pass(request, mcp, None).await
    }

    async fn run_question(&self, request: PassRequest) -> PassOutcome {
        // Reuse the isolated temporary directory, stdin/ACP prompt and disabled
        // local tools from document passes. A question has no attached files.
        self.run_document_pass(request, Vec::new()).await
    }

    async fn run_document_pass(&self, request: PassRequest, images: Vec<PathBuf>) -> PassOutcome {
        if !matches!(
            request.agent_id.as_str(),
            "claude_code" | "codex" | "opencode_cli"
        ) || !request.tools.is_empty()
        {
            return document_error("Choose a supported write-up agent");
        }
        let dir = match tempfile::tempdir() {
            Ok(dir) => dir,
            Err(err) => return document_error(err.to_string()),
        };
        self.execute_pass(request, None, Some((dir.path(), &images)))
            .await
    }
}

impl CliAgentRunner {
    async fn execute_pass(
        &self,
        request: PassRequest,
        mcp: Option<McpServerConfig>,
        document: Option<(&Path, &[PathBuf])>,
    ) -> PassOutcome {
        if request.cancel.is_cancelled() {
            return PassOutcome {
                ok: false,
                text: String::new(),
                error: "canceled".to_owned(),
                usage: json!({}),
                canceled: true,
            };
        }
        let Some(agent) = self.discovery.probe_agent(&request.agent_id).await else {
            return PassOutcome {
                ok: false,
                text: String::new(),
                error: format!("Installed agent '{}' was not found.", request.agent_id),
                usage: json!({}),
                canceled: false,
            };
        };
        if !agent.usable() {
            let reason = if !agent.problem.is_empty() {
                agent.problem
            } else {
                sign_in_hint(&request.agent_id).to_owned()
            };
            return PassOutcome {
                ok: false,
                text: String::new(),
                error: reason,
                usage: json!({}),
                canceled: false,
            };
        }

        if request.agent_id == "opencode_cli" {
            return self
                .run_opencode_acp(&agent.path, &request, mcp.as_ref(), document)
                .await;
        }

        let mut _temp_mcp_guard: Option<TempFileGuard> = None;
        let mut argv = if request.agent_id == "claude_code" {
            let mcp_path = if let Some(cfg) = mcp.as_ref().filter(|c| !c.url.trim().is_empty()) {
                let path = std::env::temp_dir().join(format!(
                    "ow-claude-mcp-{}.json",
                    uuid::Uuid::new_v4().simple()
                ));
                let payload = build_claude_mcp_config(cfg);
                match serde_json::to_vec(&payload)
                    .ok()
                    .and_then(|bytes| std::fs::write(&path, bytes).ok())
                {
                    Some(()) => {
                        _temp_mcp_guard = Some(TempFileGuard(path.clone()));
                        Some(path)
                    }
                    None => None,
                }
            } else {
                None
            };
            build_claude_headless_argv_with_mcp(&request, mcp_path.as_deref())
        } else {
            build_codex_headless_argv_with_mcp(&request, mcp.as_ref())
        };

        let mut cmd = Command::new(&agent.path);
        let stdin = if let Some((dir, images)) = document {
            cmd.current_dir(dir).stdin(std::process::Stdio::piped());
            match document_input(&mut argv, &request.agent_id, images) {
                Ok(data) => Some(data),
                Err(err) => return document_error(err.to_string()),
            }
        } else {
            None
        };
        cmd.args(&argv).kill_on_drop(true);
        for (k, _) in std::env::vars() {
            if k.starts_with("OPENWHISPER_") {
                cmd.env_remove(k);
            }
        }
        let timeout = Duration::from_secs_f64(request.timeout_s.max(1.0));
        let output = tokio::select! {
            _ = request.cancel.cancelled() => {
                return PassOutcome {
                    ok: false,
                    text: String::new(),
                    error: "canceled".to_owned(),
                    usage: json!({}),
                    canceled: true,
                };
            }
            res = tokio::time::timeout(timeout, async {
                let Some(data) = stdin else { return cmd.output().await; };
                let mut child = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn()?;
                let mut pipe = child.stdin.take().expect("piped document input");
                // Drain both output streams while sending larger screenshot bundles.
                let (_, output) = tokio::try_join!(async move { pipe.write_all(&data).await }, child.wait_with_output())?;
                Ok(output)
            }) => res,
        };

        match output {
            Ok(Ok(out)) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                if request.agent_id == "codex" {
                    let parsed = parse_codex_answer(&stdout, &stderr);
                    if parsed.ok || !parsed.error.is_empty() {
                        return parsed;
                    }
                    return PassOutcome {
                        ok: false,
                        text: String::new(),
                        error: format!(
                            "Installed agent exited with status {:?}",
                            out.status.code()
                        ),
                        usage: parsed.usage,
                        canceled: false,
                    };
                }
                if out.status.success() {
                    parse_claude_answer(&stdout, &stderr)
                } else {
                    let parsed = parse_claude_answer(&stdout, &stderr);
                    if !parsed.ok && !parsed.error.is_empty() {
                        parsed
                    } else {
                        PassOutcome {
                            ok: false,
                            text: String::new(),
                            error: format!(
                                "Installed agent exited with status {:?}",
                                out.status.code()
                            ),
                            usage: json!({}),
                            canceled: false,
                        }
                    }
                }
            }
            Ok(Err(e)) => PassOutcome {
                ok: false,
                text: String::new(),
                error: format!("Failed to start agent: {e}"),
                usage: json!({}),
                canceled: false,
            },
            Err(_) => PassOutcome {
                ok: false,
                text: String::new(),
                error: format!("Agent pass timed out after {:.0}s", request.timeout_s),
                usage: json!({}),
                canceled: false,
            },
        }
    }
}

/// Deterministic mock [`InstalledAgentRunner`] for unit tests.
#[derive(Default)]
pub struct FakeAgentRunner {
    agents: Mutex<HashMap<String, InstalledAgent>>,
    models: Mutex<HashMap<String, Vec<AgentModel>>>,
    outcomes: Mutex<VecDeque<PassOutcome>>,
    recorded: Mutex<Vec<PassRequest>>,
    pub document_images: Mutex<Vec<Vec<PathBuf>>>,
    recorded_mcp: Mutex<Vec<Option<McpServerConfig>>>,
}

impl FakeAgentRunner {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_agent(&self, agent: InstalledAgent) {
        if let Ok(mut map) = self.agents.lock() {
            map.insert(agent.id.clone(), agent);
        }
    }

    pub fn register_models(&self, agent_id: impl Into<String>, models: Vec<AgentModel>) {
        if let Ok(mut map) = self.models.lock() {
            map.insert(agent_id.into(), models);
        }
    }

    pub fn push_outcome(&self, outcome: PassOutcome) {
        if let Ok(mut q) = self.outcomes.lock() {
            q.push_back(outcome);
        }
    }

    #[must_use]
    pub fn recorded_requests(&self) -> Vec<PassRequest> {
        self.recorded.lock().map(|g| g.clone()).unwrap_or_default()
    }

    #[must_use]
    pub fn recorded_mcp_configs(&self) -> Vec<Option<McpServerConfig>> {
        self.recorded_mcp
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl InstalledAgentRunner for FakeAgentRunner {
    async fn probe(&self, agent_id: &str) -> Option<InstalledAgent> {
        self.agents
            .lock()
            .ok()
            .and_then(|m| m.get(agent_id).cloned())
    }

    async fn list_models(&self, agent_id: &str) -> Vec<AgentModel> {
        self.models
            .lock()
            .ok()
            .and_then(|m| m.get(agent_id).cloned())
            .unwrap_or_else(|| {
                if agent_id == "claude_code" {
                    claude_models()
                } else {
                    vec![AgentModel {
                        value: String::new(),
                        label: "Agent default".to_owned(),
                    }]
                }
            })
    }

    async fn run_document_pass(&self, request: PassRequest, images: Vec<PathBuf>) -> PassOutcome {
        self.document_images.lock().unwrap().push(images);
        self.run_pass(request).await
    }

    async fn run_pass(&self, request: PassRequest) -> PassOutcome {
        self.run_pass_with_mcp(request, None).await
    }

    async fn run_pass_with_mcp(
        &self,
        request: PassRequest,
        mcp: Option<McpServerConfig>,
    ) -> PassOutcome {
        if request.cancel.is_cancelled() {
            return PassOutcome {
                ok: false,
                text: String::new(),
                error: "canceled".to_owned(),
                usage: json!({}),
                canceled: true,
            };
        }
        if let Ok(mut rec) = self.recorded.lock() {
            rec.push(request);
        }
        if let Ok(mut rec_mcp) = self.recorded_mcp.lock() {
            rec_mcp.push(mcp);
        }
        self.outcomes
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or_else(|| PassOutcome {
                ok: false,
                text: String::new(),
                error: "No mock agent outcome queued.".to_owned(),
                usage: json!({}),
                canceled: false,
            })
    }
}

// ---------------------------------------------------------------------------
// Explicit dictation cleanup consent & privacy scope (`a04-agent-cleanup-scope`,
// `a13-cleanup-agent-apply-and-consent`)
// ---------------------------------------------------------------------------

/// Returns `true` if `provider` is one of the installed coding agent IDs.
#[must_use]
pub fn is_installed_cleanup_agent(provider: &str) -> bool {
    INSTALLED_CLEANUP_AGENTS.contains(&provider.trim())
}

/// Returns `true` ONLY when settings record explicit consent naming this exact `provider`.
/// Supports both `cleanup_agent_consent` and legacy `fv_cleanup_agent_consent`.
#[must_use]
pub fn cleanup_agent_authorized(settings: &Value, provider: &str) -> bool {
    let trimmed = provider.trim();
    if !is_installed_cleanup_agent(trimmed) {
        return false;
    }
    let consent = settings
        .get("cleanup_agent_consent")
        .or_else(|| settings.get("fv_cleanup_agent_consent"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    consent == trimmed
}

/// Apply runner selection with explicit named-agent consent (`a13-cleanup-agent-apply-and-consent`).
///
/// - Switching to an installed agent requires `confirmed_agent == Some(provider)` naming that exact agent.
/// - Switching to a built-in API / local model clears `cleanup_agent_consent`.
pub fn apply_cleanup_runner(
    settings: &mut Value,
    provider: &str,
    model: &str,
    confirmed_agent: Option<&str>,
) -> AiResult<()> {
    let trimmed = provider.trim();
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if is_installed_cleanup_agent(trimmed) {
        if confirmed_agent.map(str::trim) != Some(trimmed) {
            let display = find_agent_spec(trimmed).map(|s| s.name).unwrap_or(trimmed);
            return Err(AiError::ConsentRequired(format!(
                "Confirm sending live dictations to {display} before saving it as your cleanup runner."
            )));
        }
        if let Some(obj) = settings.as_object_mut() {
            obj.insert(
                "transcript_cleanup_provider".to_owned(),
                Value::String(trimmed.to_owned()),
            );
            obj.insert(
                "transcript_cleanup_model".to_owned(),
                Value::String(model.trim().to_owned()),
            );
            obj.insert(
                "cleanup_agent_consent".to_owned(),
                Value::String(trimmed.to_owned()),
            );
        }
    } else if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "transcript_cleanup_provider".to_owned(),
            Value::String(trimmed.to_owned()),
        );
        obj.insert(
            "transcript_cleanup_model".to_owned(),
            Value::String(model.trim().to_owned()),
        );
        // Switching back to built-in/API/local endpoint clears prior agent approval.
        obj.insert(
            "cleanup_agent_consent".to_owned(),
            Value::String(String::new()),
        );
        obj.remove("fv_cleanup_agent_consent");
    }
    Ok(())
}

/// Request classification for enforcing `a04-agent-cleanup-scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupOrigin {
    /// Live dictation triggered by local UI or hotkey.
    LocalDictation(JobSource),
    /// Uploaded file or batch transcription.
    Upload,
    /// Command Mode rewrite over selected text.
    CommandMode,
    /// Saved transform over selected text or Scratchpad.
    Transform,
}

/// Decision produced by [`evaluate_agent_cleanup_scope`] enforcing `a04-agent-cleanup-scope`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentScopeDecision {
    /// Approved for installed-agent dictation cleanup.
    /// Callers MUST omit surrounding text, selections, learned rules, and dictionary entries
    /// from the agent prompt (and apply dictionary replacements locally after the agent replies).
    AllowMinimalScope,
    /// Not allowed to send to an installed agent (with reason).
    Deny(&'static str),
}

/// Evaluate whether an installed coding agent may handle this cleanup pass (`a04-agent-cleanup-scope`).
///
/// Rules:
/// - Only live dictations started via local `Ui` or `Hotkey` (and not modified by an external program hook)
///   may use an approved installed agent.
/// - Command Mode, Transforms, Uploads, and API-started jobs NEVER route to an installed agent;
///   Command Mode & Transforms use the selected text-model endpoint instead.
/// - Requires explicit named-agent consent stored in `cleanup_agent_consent`.
#[must_use]
pub fn evaluate_agent_cleanup_scope(
    settings: &Value,
    provider: &str,
    origin: CleanupOrigin,
    changed_by_program: bool,
) -> AgentScopeDecision {
    if !is_installed_cleanup_agent(provider) {
        return AgentScopeDecision::Deny("not an installed agent");
    }
    if changed_by_program {
        return AgentScopeDecision::Deny(
            "dictations modified by external programs are kept off installed agents",
        );
    }
    match origin {
        CleanupOrigin::LocalDictation(source) if source.is_user_started() => {
            if cleanup_agent_authorized(settings, provider) {
                AgentScopeDecision::AllowMinimalScope
            } else {
                AgentScopeDecision::Deny("installed agent cleanup has not been approved")
            }
        }
        CleanupOrigin::LocalDictation(_) => AgentScopeDecision::Deny(
            "only local UI or hotkey dictations may use an installed agent",
        ),
        CleanupOrigin::Upload => AgentScopeDecision::Deny("uploads do not use installed agents"),
        CleanupOrigin::CommandMode | CleanupOrigin::Transform => AgentScopeDecision::Deny(
            "Command Mode and transforms use the selected text-model endpoint",
        ),
    }
}

#[cfg(test)]
mod document_tests {
    use super::*;

    #[test]
    fn quick_answers_keep_private_words_off_the_command_line_without_attachments() {
        for (agent, mut argv) in [
            ("codex", vec!["exec".into()]),
            (
                "claude_code",
                vec!["-p".into(), "--output-format".into(), "json".into()],
            ),
        ] {
            argv.push("private question".into());
            let stdin = document_input(&mut argv, agent, &[]).unwrap();
            assert!(
                String::from_utf8(stdin)
                    .unwrap()
                    .contains("private question")
            );
            assert!(!argv.join(" ").contains("private question"));
            assert!(!argv.iter().any(|a| a == "--image"));
        }
    }

    #[test]
    fn image_inputs_are_attached_in_order_and_narration_uses_stdin() {
        let temp = tempfile::tempdir().unwrap();
        let images: Vec<_> = [2, 1]
            .iter()
            .map(|i| {
                let file = temp.path().join(format!("shot-{i}.png"));
                std::fs::write(&file, format!("\u{89}PNG{i}")).unwrap();
                file
            })
            .collect();
        assert!(image_blocks(&images, false).is_err());
        for (idx, file) in images.iter().enumerate() {
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            png.push(idx as u8);
            std::fs::write(file, png).unwrap();
        }
        let mut args = vec!["exec".into(), "private words".into()];
        assert_eq!(
            document_input(&mut args, "codex", &images).unwrap(),
            b"private words"
        );
        assert_eq!(args[1], "--image");
        assert!(args[2].ends_with("shot-2.png"));
        assert!(args[4].ends_with("shot-1.png"));
        assert_eq!(
            &args[5..],
            &["--ignore-user-config", "--disable", "shell_tool", "-"]
        );
        let mut args = vec![
            "-p".into(),
            "--output-format".into(),
            "json".into(),
            "private words".into(),
        ];
        let stdin = document_input(&mut args, "claude_code", &images).unwrap();
        assert_eq!(args[2], "stream-json");
        assert!(!args.join(" ").contains("private words"));
        let msg: Value = serde_json::from_slice(&stdin).unwrap();
        let content = &msg["message"]["content"];
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(content[2]["text"], "private words");
        let acp = image_blocks(&images, false).unwrap();
        assert_eq!(acp[0]["mimeType"], "image/png");
        assert_eq!(acp[0]["data"], content[0]["source"]["data"]);
        assert_ne!(acp[0]["data"], acp[1]["data"]);
    }
}
