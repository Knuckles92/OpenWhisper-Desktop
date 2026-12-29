//! Installed coding-agent handoff/ask helpers (`services/actions/agents.py`).
//!
//! Pure deterministic parsers and URI/argv builders for Claude Code, Codex, and OpenCode:
//! deep links (`app_links`), terminal command lines (`terminal_argv`), npm `.cmd` shim resolution
//! (`npm_shim_command`), Claude JSON result parsing, Codex JSONL event parsing, OpenCode ACP
//! notification & permission refusal handling, and Codex feature-flag parsing.

use std::path::{Path, PathBuf};

use ow_core::error::LinkOpenError;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::actions::catalog::{CLAUDE_APP_TEXT_MAX, LINK_MAX_CHARS, agent_display_name};

const CLAUDE_CLI_TEXT_MAX: usize = 5_000;

const URI_UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

const MAX_FAILURE_CHARS: usize = 200;

/// Parsed result of running a headless installed-agent `ask` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAskResult {
    pub ok: bool,
    pub message: String,
    pub output: String,
    pub stopped: bool,
}

/// Start a visible session without interpreting any of the prompt as shell syntax.
/// Handler lookup and both OS operations are injected so tests never launch a real agent.
pub fn handoff(
    action: &super::Action,
    text: &str,
    home: &Path,
    handler_available: impl Fn(&str) -> Option<bool>,
    open: impl Fn(&str) -> Result<(), LinkOpenError>,
    terminal: impl Fn(&str, &[String], &Path) -> Result<(), String>,
) -> Result<String, String> {
    let agent = action.param_str("agent");
    let surface = action.param_str("surface");
    if !matches!(agent.as_str(), "claude_code" | "codex" | "opencode_cli") {
        return Err("Choose Claude Code, Codex or OpenCode for this action.".into());
    }
    if !matches!(surface.as_str(), "auto" | "app" | "terminal") {
        return Err("Choose where the agent opens: app, terminal or automatic.".into());
    }
    let name = agent_display_name(&agent);
    if text.trim().is_empty() {
        return Err(format!("There's nothing to send to {name}."));
    }
    if text.contains('\0') {
        return Err("Those words can't be passed to a program.".into());
    }
    let configured = action.param_str("folder");
    let fresh = action.param_bool("new_folder");
    let folder = if fresh {
        const CREATE_FAILED: &str = "Couldn't create a new working folder. Check that ~/OpenWhisper Agent Tasks is writable.";
        let root = home.join("OpenWhisper Agent Tasks");
        std::fs::create_dir_all(&root).map_err(|_| CREATE_FAILED)?;
        let task = root.join(format!(
            "task-{}-{}",
            chrono::Local::now().format("%Y-%m-%d-%H%M%S"),
            super::new_action_id()
        ));
        std::fs::create_dir(&task).map_err(|_| CREATE_FAILED)?;
        task
    } else if configured.is_empty() {
        home.to_owned()
    } else {
        PathBuf::from(&configured)
    };
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(
            "This action's working folder doesn't exist anymore. Choose another in Settings."
                .into(),
        );
    }
    if surface != "terminal" {
        let cwd = if configured.is_empty() && !fresh {
            ""
        } else {
            folder.to_str().ok_or("Invalid working folder.")?
        };
        let mut failure = None;
        for (scheme, uri) in app_links(&agent, text, cwd, &home.to_string_lossy()) {
            match handler_available(&scheme) {
                Some(false) => continue,
                None if surface != "app" => continue,
                _ => {}
            }
            match open(&uri) {
                Ok(()) => return Ok(format!("Opened {name}")),
                Err(LinkOpenError::NoAnswer(message)) => return Err(message),
                Err(LinkOpenError::Failed(message)) => failure = Some(message),
            }
        }
        if surface == "app" {
            return Err(failure.unwrap_or_else(|| match agent.as_str() {
                "claude_code" if text.chars().count() > CLAUDE_APP_TEXT_MAX =>
                    "That's too long for the Claude app. Choose Terminal for long requests.".into(),
                "claude_code" =>
                    "Claude Code can't open in an app here. Install the Claude app, or choose Terminal.".into(),
                "codex" =>
                    "Codex can't open in an app here. Install the ChatGPT app, or choose Terminal.".into(),
                _ => "OpenCode has no app link. Choose Terminal instead.".into(),
            }));
        }
    }
    terminal(&agent, &terminal_argv(&agent, &[], text), &folder)?;
    Ok(format!("Opened {name} in a terminal"))
}

/// Build desktop deep-link `(scheme, uri)` candidates for an installed coding agent handoff.
#[must_use]
pub fn app_links(agent_id: &str, text: &str, folder: &str, home: &str) -> Vec<(String, String)> {
    let words = utf8_percent_encode(text, URI_UNRESERVED);
    let place = utf8_percent_encode(folder, URI_UNRESERVED);
    let mut links = Vec::new();
    match agent_id {
        "claude_code" => {
            let chars = text.chars().count();
            if chars <= CLAUDE_APP_TEXT_MAX {
                // The desktop app asks for access. Never supply a default folder here.
                let mut uri = format!("claude://code/new?q={words}");
                if !folder.is_empty() {
                    uri.push_str(&format!("&folder={place}"));
                }
                links.push(("claude".to_owned(), uri));
            }
            if chars <= CLAUDE_CLI_TEXT_MAX {
                let cwd = if folder.is_empty() {
                    utf8_percent_encode(home, URI_UNRESERVED)
                } else {
                    place
                };
                links.push((
                    "claude-cli".to_owned(),
                    format!("claude-cli://open?q={words}&cwd={cwd}"),
                ));
            }
        }
        "codex" => {
            let mut uri = format!("codex://new?prompt={words}");
            if !folder.is_empty() {
                uri.push_str(&format!("&path={place}"));
            }
            links.push(("codex".to_owned(), uri));
        }
        _ => {}
    }
    links.retain(|(_, uri)| uri.len() <= LINK_MAX_CHARS);
    links
}

/// Build the argv launched in a terminal handoff for `agent_id`.
#[must_use]
pub fn terminal_argv(agent_id: &str, program: &[&str], text: &str) -> Vec<String> {
    let mut argv: Vec<String> = program.iter().map(|s| (*s).to_owned()).collect();
    if text.is_empty() {
        return argv;
    }
    match agent_id {
        "claude_code" => {
            // Claude still treats lone words like "purge" as subcommands after "--".
            argv.push("--".to_owned());
            argv.push(if text.chars().any(char::is_whitespace) {
                text.to_owned()
            } else {
                format!("{text} ")
            });
        }
        "codex" => {
            argv.push("--".to_owned());
            argv.push(text.to_owned());
        }
        "opencode_cli" => {
            argv.push(format!("--prompt={text}"));
        }
        _ => {
            argv.push(text.to_owned());
        }
    }
    argv
}

/// Prefer a working native install over an npm shim, even if the shim is
/// newer. Each group still needs a version probe before it can be selected.
#[must_use]
pub fn terminal_candidates(candidates: Vec<PathBuf>) -> [Vec<PathBuf>; 2] {
    let (native, shims) = candidates.into_iter().partition(|path| {
        !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    });
    [native, shims]
}

/// Resolve a Windows npm `.cmd` shim directly to `[node.exe, script.js]` (or native `.exe` inside
/// the package) without launching `cmd.exe` (`services/actions/agents.py:npm_shim_command`).
#[must_use]
pub fn npm_shim_command(shim_path: &Path, node_on_path: Option<&Path>) -> Option<Vec<PathBuf>> {
    let source = std::fs::read_to_string(shim_path).ok()?;
    let shim_dir = shim_path.parent()?;
    // Only trust standard npm node shims (never arbitrary powershell/sh scripts).
    let lower = source.to_ascii_lowercase();
    if !lower.contains("node.exe") && !lower.contains("\"_prog=node\"") {
        return None;
    }
    let marker = "%dp0%\\";
    // A normal npm wrapper tests for node.exe before naming its entry point.
    let rel_script = source
        .split(marker)
        .skip(1)
        .filter_map(|rest| rest.split_once('"').map(|(script, _)| script))
        .find(|s| !s.eq_ignore_ascii_case("node.exe") && !s.contains(['%', '\n']))?;
    if rel_script.is_empty() {
        return None;
    }
    let script_path = join_normalized(shim_dir, rel_script);
    if !script_path.is_file() {
        return None;
    }

    // Prefer colocated node.exe, then node_on_path; otherwise look for vendored native exe beside package.json.
    let local_node = shim_dir.join("node.exe");
    if local_node.is_file() {
        return Some(vec![local_node, script_path]);
    }
    if let Some(node) = node_on_path
        && node.is_file()
    {
        return Some(vec![node.to_path_buf(), script_path]);
    }

    // Search for a vendored native binary under `<pkg>/node_modules/<non-hidden>/**/bin/*.exe`
    // only when `package.json` exists in the parent package directory.
    let pkg_dir = script_path.parent()?.parent()?;
    if !pkg_dir.join("package.json").is_file() {
        return None;
    }
    let nm_dir = pkg_dir.join("node_modules");
    let stem = shim_path
        .file_stem()?
        .to_string_lossy()
        .to_ascii_lowercase();
    let wanted_exe = format!("{stem}.exe");
    find_vendored_exe(&nm_dir, &wanted_exe).map(|exe| vec![exe])
}

fn join_normalized(base: &Path, rel_win: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for seg in rel_win.split(['\\', '/']) {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

fn find_vendored_exe(dir: &Path, wanted_lower: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name()?.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if let Some(found) = find_vendored_exe(&path, wanted_lower) {
                return Some(found);
            }
        } else if name.to_ascii_lowercase() == wanted_lower {
            return Some(path);
        }
    }
    None
}

/// Extract the final `"result"` JSON object from Claude Code `--output-format json` stdout.
#[must_use]
pub fn parse_claude_result(stdout: &str) -> Option<Value> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && let Some(found) = find_claude_result_value(&val)
    {
        return Some(found);
    }
    let mut last: Option<Value> = None;
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line)
            && let Some(found) = find_claude_result_value(&val)
        {
            last = Some(found);
        }
    }
    last
}

fn find_claude_result_value(val: &Value) -> Option<Value> {
    match val {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("result") {
                Some(val.clone())
            } else {
                None
            }
        }
        Value::Array(items) => {
            let mut found = None;
            for item in items {
                if let Some(obj) = item.as_object()
                    && obj.get("type").and_then(Value::as_str) == Some("result")
                {
                    found = Some(item.clone());
                }
            }
            found
        }
        _ => None,
    }
}

/// Interpret a completed Claude Code `ask` run's `(stdout, stderr)` into an [`AgentAskResult`].
#[must_use]
pub fn parse_claude_answer(stdout: &str, stderr: &str) -> AgentAskResult {
    if let Some(result_obj) = parse_claude_result(stdout) {
        let is_error = result_obj.get("is_error").is_some_and(json_truthy);
        let subtype = result_obj
            .get("subtype")
            .and_then(Value::as_str)
            .unwrap_or("");
        let text = result_obj
            .get("result")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if is_error || (!subtype.is_empty() && subtype != "success") {
            let detail = if !text.is_empty() { text } else { subtype };
            return AgentAskResult {
                ok: false,
                message: format_agent_failure("claude_code", detail),
                output: String::new(),
                stopped: false,
            };
        }
        if !text.is_empty() {
            return AgentAskResult {
                ok: true,
                message: String::new(),
                output: text.to_owned(),
                stopped: false,
            };
        }
    }
    AgentAskResult {
        ok: false,
        message: stopped_message("claude_code", stderr),
        output: String::new(),
        stopped: false,
    }
}

/// Parse newline-delimited JSON objects from Codex `--json` stdout.
#[must_use]
pub fn parse_codex_events(stdout: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line)
            && val.is_object()
        {
            out.push(val);
        }
    }
    out
}

/// Unwrap nested JSON `{"error": {"message": "..."}}` strings from Codex error messages.
#[must_use]
pub fn extract_codex_message(raw: &str) -> String {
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

/// Interpret a completed Codex `ask` run's `(stdout, stderr)` into an [`AgentAskResult`].
#[must_use]
pub fn parse_codex_answer(stdout: &str, stderr: &str) -> AgentAskResult {
    let events = parse_codex_events(stdout);
    let mut answer = String::new();
    let mut completed = false;
    let mut failed_msg = String::new();
    let mut last_err = String::new();

    for ev in &events {
        let kind = ev.get("type").and_then(Value::as_str).unwrap_or("");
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
            }
            "turn.failed" => {
                if let Some(msg) = ev
                    .get("error")
                    .and_then(Value::as_object)
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                {
                    failed_msg = extract_codex_message(msg);
                } else if failed_msg.is_empty() {
                    failed_msg = "Codex couldn't finish.".to_owned();
                }
            }
            "error" => {
                if let Some(msg) = ev.get("message").and_then(Value::as_str) {
                    last_err = extract_codex_message(msg);
                }
            }
            _ => {}
        }
    }

    if !failed_msg.is_empty() {
        return AgentAskResult {
            ok: false,
            message: format_agent_failure("codex", &failed_msg),
            output: String::new(),
            stopped: false,
        };
    }
    if completed && !answer.is_empty() {
        return AgentAskResult {
            ok: true,
            message: String::new(),
            output: answer,
            stopped: false,
        };
    }
    if !last_err.is_empty() {
        return AgentAskResult {
            ok: false,
            message: format_agent_failure("codex", &last_err),
            output: String::new(),
            stopped: false,
        };
    }
    AgentAskResult {
        ok: false,
        message: stopped_message("codex", stderr),
        output: String::new(),
        stopped: false,
    }
}

/// Sign-in hint copy for a signed-out installed coding agent.
#[must_use]
pub fn signed_out_message(agent_id: &str) -> String {
    let name = agent_display_name(agent_id);
    format!("{name} isn't signed in. Sign in to {name}, then try again.")
}

fn looks_signed_out(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged in",
        "log in",
        "login required",
        "unauthorized",
        "401",
        "invalid api key",
        "authentication failed",
        "auth required",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Normalize an installed-agent failure detail into concise single-line user copy.
#[must_use]
pub fn format_agent_failure(agent_id: &str, detail: &str) -> String {
    let collapsed: String = detail.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return format!("{} couldn't answer.", agent_display_name(agent_id));
    }
    if looks_signed_out(&collapsed) {
        return signed_out_message(agent_id);
    }
    if collapsed.chars().count() <= MAX_FAILURE_CHARS {
        collapsed
    } else {
        let prefix: String = collapsed.chars().take(MAX_FAILURE_CHARS - 1).collect();
        format!("{prefix}\u{2026}")
    }
}

/// Format an error message from stderr when an agent process exited without a structured answer.
#[must_use]
pub fn stopped_message(agent_id: &str, stderr: &str) -> String {
    let first_non_empty = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>();
    let joined = first_non_empty.join(" ");
    if looks_signed_out(&joined) {
        return signed_out_message(agent_id);
    }
    let last_line = first_non_empty.last().copied().unwrap_or("");
    format_agent_failure(agent_id, last_line)
}

/// Interpret an OpenCode ACP prompt result and collected `session/update` notifications.
#[must_use]
pub fn parse_opencode_result(
    result: Option<&Value>,
    notifications: &[(&str, Value)],
) -> AgentAskResult {
    let mut chunks = String::new();
    for (method, params) in notifications {
        if *method != "session/update" {
            continue;
        }
        let Some(update) = params.get("update").and_then(Value::as_object) else {
            continue;
        };
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        if kind == "agent_message_chunk"
            && let Some(text) = update
                .get("content")
                .and_then(Value::as_object)
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
        {
            chunks.push_str(text);
        }
    }
    let stop_reason = result
        .and_then(Value::as_object)
        .and_then(|m| m.get("stopReason"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if stop_reason == "cancelled" {
        return AgentAskResult {
            ok: false,
            message: "OpenCode was canceled.".to_owned(),
            output: String::new(),
            stopped: true,
        };
    }
    if stop_reason == "refusal" {
        return AgentAskResult {
            ok: false,
            message: "OpenCode declined to answer.".to_owned(),
            output: String::new(),
            stopped: false,
        };
    }
    let trimmed = chunks.trim();
    if !trimmed.is_empty() {
        return AgentAskResult {
            ok: true,
            message: String::new(),
            output: trimmed.to_owned(),
            stopped: false,
        };
    }
    AgentAskResult {
        ok: false,
        message: "OpenCode didn't return an answer.".to_owned(),
        output: String::new(),
        stopped: false,
    }
}

/// Build the refusal reply for an unexpected ACP tool/permission request during read-only `ask`.
#[must_use]
pub fn refuse_acp_request(method: &str, params: &Value) -> Value {
    if method == "session/request_permission" {
        let mut reject_id: Option<String> = None;
        if let Some(options) = params.get("options").and_then(Value::as_array) {
            for kind_pref in ["reject_once", "reject_always"] {
                if let Some(id) = options.iter().find_map(|opt| {
                    let obj = opt.as_object()?;
                    if obj.get("kind").and_then(Value::as_str) == Some(kind_pref) {
                        obj.get("optionId")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    } else {
                        None
                    }
                }) {
                    reject_id = Some(id);
                    break;
                }
            }
        }
        return match reject_id {
            Some(option_id) => json!({
                "outcome": { "outcome": "selected", "optionId": option_id }
            }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        };
    }
    json!({
        "error": {
            "code": -32601,
            "message": format!("Method not allowed in ask mode: {method}")
        }
    })
}

/// Select an OpenCode session model from advertised `configOptions` or legacy `models.availableModels`.
#[must_use]
pub fn pick_opencode_model(
    session: &Value,
    requested: &str,
    configured_default: &str,
) -> Option<String> {
    let candidate = if !requested.trim().is_empty() {
        requested.trim()
    } else if !configured_default.trim().is_empty() {
        configured_default.trim()
    } else {
        return None;
    };

    let mut available: Vec<&str> = Vec::new();
    if let Some(opts) = session.get("configOptions").and_then(Value::as_array) {
        for opt in opts {
            if opt.get("id").and_then(Value::as_str) == Some("model")
                && let Some(choices) = opt.get("options").and_then(Value::as_array)
            {
                for choice in choices {
                    if let Some(val) = choice.get("value").and_then(Value::as_str) {
                        available.push(val);
                    }
                }
            }
        }
    }
    if let Some(models) = session
        .get("models")
        .and_then(|m| m.get("availableModels"))
        .and_then(Value::as_array)
    {
        for m in models {
            if let Some(id) = m.get("modelId").and_then(Value::as_str) {
                available.push(id);
            }
        }
    }

    if available.contains(&candidate) {
        Some(candidate.to_owned())
    } else {
        None
    }
}

/// Parse `codex features list` output to identify known tool-enabling feature flags that should be
/// disabled during read-only `ask` mode.
#[must_use]
pub fn parse_codex_tool_features(listing: &str) -> Vec<String> {
    const KNOWN_TOOL_FEATURES: &[&str] = &[
        "shell_tool",
        "unified_exec",
        "apps",
        "code_mode_host",
        "js_repl",
        "hooks",
        "plugins",
        "memories",
        "goals",
    ];
    let mut out = Vec::new();
    for line in listing.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let stage = parts.next().unwrap_or("");
        if stage == "removed" {
            continue;
        }
        if KNOWN_TOOL_FEATURES.contains(&name) && !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    out
}

fn json_truthy(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
