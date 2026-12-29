//! Saved hooks models (`WebhookConfig`, `ProgramHookConfig`, `TextFilterConfig`),
//! URL validation, and private/loopback host classification (`services/automation/models.py`).

use std::collections::HashSet;
use std::net::IpAddr;
use std::path::Path;

use ow_core::AppSettings;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::error::{AutomationError, AutomationResult};
use crate::hooks::event_bus::filter_public_event_types;

pub const MAX_WEBHOOKS: usize = 20;
pub const MAX_PROGRAMS: usize = 20;
pub const MAX_FILTERS: usize = 10;
pub const HOOK_NAME_MAX_CHARS: usize = 80;
pub const MAX_HOOK_ARGS: usize = 32;
pub const HOOK_ARG_MAX_CHARS: usize = 1000;
pub const HOOK_URL_MAX_CHARS: usize = 2000;

pub const PROGRAM_TIMEOUT_DEFAULT_SECS: u32 = 30;
pub const PROGRAM_TIMEOUT_MAX_SECS: u32 = 300;
pub const FILTER_TIMEOUT_DEFAULT_MS: u32 = 1500;
pub const FILTER_TIMEOUT_MIN_MS: u32 = 100;
pub const FILTER_TIMEOUT_MAX_MS: u32 = 5000;

/// Credential key name for a saved webhook's signing secret.
#[must_use]
pub fn webhook_secret_name(hook_id: &str) -> String {
    format!("OPENWHISPER_WEBHOOK_SECRET_{hook_id}")
}

/// Generate a fresh 12-hex-character hook identifier.
#[must_use]
pub fn new_hook_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    hex[..12].to_owned()
}

/// Pipeline stage where a text filter executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum FilterStage {
    BeforeCleanup,
    AfterCleanup,
}

impl FilterStage {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BeforeCleanup => "before_cleanup",
            Self::AfterCleanup => "after_cleanup",
        }
    }

    pub fn parse(raw: &str) -> AutomationResult<Self> {
        match raw.trim() {
            "before_cleanup" => Ok(Self::BeforeCleanup),
            "after_cleanup" => Ok(Self::AfterCleanup),
            _ => Err(AutomationError::validation(
                "Use the stage before_cleanup or after_cleanup.",
            )),
        }
    }
}

/// Kind of saved text filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum FilterKind {
    Http,
    Program,
}

/// A saved webhook subscription (Settings > Hooks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct WebhookConfig {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// A saved program hook (Settings > Hooks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ProgramHookConfig {
    pub id: String,
    pub name: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_program_timeout")]
    pub timeout_s: u32,
}

/// A saved text filter (Settings > Hooks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct TextFilterConfig {
    pub id: String,
    pub name: String,
    pub kind: FilterKind,
    pub stage: FilterStage,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_filter_timeout")]
    pub timeout_ms: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

const fn default_program_timeout() -> u32 {
    PROGRAM_TIMEOUT_DEFAULT_SECS
}

const fn default_filter_timeout() -> u32 {
    FILTER_TIMEOUT_DEFAULT_MS
}

/// Validate an HTTP(S) destination URL with OpenWhisper's user-facing copy.
pub fn validate_url(raw: &str) -> AutomationResult<Url> {
    if raw.is_empty() || raw.chars().count() > HOOK_URL_MAX_CHARS {
        return Err(AutomationError::validation("Enter the address to send to."));
    }
    if raw.chars().any(char::is_whitespace) {
        return Err(AutomationError::validation(
            "Addresses can't contain spaces.",
        ));
    }
    // Reject missing-authority forms like `http:///path` or `https:///path` that WHATWG `url::Url`
    // would otherwise coerce into host `"path"`.
    let lower = raw.to_ascii_lowercase();
    let after_scheme = if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else {
        return Err(AutomationError::validation(
            "Use an address that starts with http:// or https://.",
        ));
    };
    if after_scheme.is_empty()
        || after_scheme.starts_with('/')
        || after_scheme.starts_with('?')
        || after_scheme.starts_with('#')
    {
        return Err(AutomationError::validation("That address isn't valid."));
    }
    let parsed =
        Url::parse(raw).map_err(|_| AutomationError::validation("That address isn't valid."))?;
    let scheme = parsed.scheme();
    if (scheme != "http" && scheme != "https") || parsed.host_str().is_none() {
        return Err(AutomationError::validation(
            "Use an address that starts with http:// or https://.",
        ));
    }
    Ok(parsed)
}

/// Returns `true` for loopback hosts (`localhost`, `127.0.0.0/8`, `::1`, `::ffff:127.x`).
#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Ok(ip) = trimmed.parse::<IpAddr>() else {
        return false;
    };
    is_loopback_ip(ip)
}

/// Returns `true` if `ip` is a loopback address (handling IPv4-mapped IPv6).
#[must_use]
pub fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                mapped.is_loopback()
            } else {
                v6.is_loopback()
            }
        }
    }
}

/// Warn for a finished plain HTTP address outside the user's private network.
#[must_use]
pub fn hook_needs_https(raw: &str) -> bool {
    let raw = raw.trim();
    validate_url(raw).is_ok_and(|url| url.scheme() == "http" && !url_is_private(raw))
}

/// Returns `true` for loopback, link-local, RFC1918 private, CGNAT, reserved, or local domain URLs
/// (private addresses bypass system proxies and do not require TLS warnings).
#[must_use]
pub fn url_is_private(raw: &str) -> bool {
    if let Ok(parsed) = Url::parse(raw)
        && let Some(host) = parsed.host_str()
    {
        return host_is_private(host);
    }
    // Handle RFC 6874 IPv6 zone IDs (`http://[fe80::1%25eth0]/`) rejected by WHATWG `url::Url`.
    if let Some((_, rest)) = raw.split_once("://")
        && let Some(after_bracket) = rest.strip_prefix('[')
        && let Some((inside, _)) = after_bracket.split_once(']')
        && let Some((addr_part, scope)) = inside.split_once("%25")
        && !scope.is_empty()
    {
        return host_is_private(addr_part);
    }
    false
}

/// Returns `true` if `host` is a local domain or private/loopback/link-local IP.
#[must_use]
pub fn host_is_private(host: &str) -> bool {
    let lower = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
    {
        return true;
    }
    let ip_str = lower.split('%').next().unwrap_or(&lower);
    let Ok(ip) = ip_str.parse::<IpAddr>() else {
        return false;
    };
    ip_is_private_or_local(ip)
}

/// Returns `true` for loopback, private, link-local, CGNAT, benchmark, reserved, unspecified,
/// multicast, or unique-local IP addresses.
#[must_use]
pub fn ip_is_private_or_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, d] = v4.octets();
            let is_cgnat = a == 100 && (64..=127).contains(&b);
            let is_benchmark = a == 198 && (b == 18 || b == 19);
            let is_ietf_non_global = a == 192 && b == 0 && c == 0 && d != 9 && d != 10;
            let is_reserved = a >= 240;
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || is_cgnat
                || is_benchmark
                || is_ietf_non_global
                || is_reserved
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return ip_is_private_or_local(IpAddr::V4(mapped));
            }
            let segs = v6.segments();
            let seg0 = segs[0];
            let is_ula = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8;
            let is_nat64_local = segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001;
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ula
                || is_link_local
                || is_doc
                || is_nat64_local
        }
    }
}

/// Returns `true` if `ip` is a Tailscale CGNAT (`100.64.0.0/10`) or Tailscale IPv6 (`fd7a:115c:a1e0::/48`) peer,
/// excluding Tailscale's local service addresses (`100.100.100.100`, `fd7a:115c:a1e0::53`) and `100.64.0.0/16` shared infra.
#[must_use]
pub fn is_tailscale_service_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.octets() == [100, 100, 100, 100],
        IpAddr::V6(v6) => v6.segments() == [0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x0053],
    }
}

/// Returns `true` if `ip` is in the Tailscale CGNAT peer range (`100.64.0.0/10`) excluding
/// local service address `100.100.100.100` and `100.64.0.x`.
#[must_use]
pub fn is_tailscale_peer_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            if is_tailscale_service_ip(ip) {
                return false;
            }
            a == 100 && (64..=127).contains(&b) && !(b == 64 && c == 0)
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_tailscale_peer_ip(IpAddr::V4(mapped));
            }
            if is_tailscale_service_ip(ip) {
                return false;
            }
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// Load saved webhooks from `AppSettings`, skipping malformed rows and duplicates.
#[must_use]
pub fn load_webhooks(settings: &AppSettings) -> Vec<WebhookConfig> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in &settings.automation.automation_webhooks {
        let Ok(mut hook) = serde_json::from_value::<WebhookConfig>(raw.clone()) else {
            continue;
        };
        hook.id = hook.id.trim().to_owned();
        hook.name = hook.name.trim().to_owned();
        hook.url = hook.url.trim().to_owned();
        if hook.id.is_empty() || hook.name.is_empty() || hook.url.is_empty() {
            continue;
        }
        if !seen.insert(hook.id.clone()) {
            continue;
        }
        hook.events = filter_public_event_types(hook.events.iter().map(String::as_str));
        out.push(hook);
        if out.len() >= MAX_WEBHOOKS {
            break;
        }
    }
    out
}

/// Validate a webhook against existing saved webhooks.
pub fn validate_webhook(hook: &WebhookConfig, existing: &[WebhookConfig]) -> AutomationResult<()> {
    if hook.id.trim().is_empty() {
        return Err(AutomationError::validation("This webhook has no id."));
    }
    check_hook_name(
        &hook.name,
        &hook.id,
        existing.iter().map(|h| (h.id.as_str(), h.name.as_str())),
        "webhook",
    )?;
    validate_url(hook.url.trim())?;
    let valid_events = filter_public_event_types(hook.events.iter().map(String::as_str));
    if valid_events.is_empty() {
        return Err(AutomationError::validation("Choose at least one event."));
    }
    let is_new = existing.iter().all(|h| h.id != hook.id);
    if is_new && existing.len() >= MAX_WEBHOOKS {
        return Err(AutomationError::validation(format!(
            "You can keep up to {MAX_WEBHOOKS} webhooks. Delete one to add another."
        )));
    }
    Ok(())
}

/// Load saved program hooks from `AppSettings`.
#[must_use]
pub fn load_program_hooks(settings: &AppSettings) -> Vec<ProgramHookConfig> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in &settings.automation.automation_programs {
        let Ok(mut prog) = serde_json::from_value::<ProgramHookConfig>(raw.clone()) else {
            continue;
        };
        prog.id = prog.id.trim().to_owned();
        prog.name = prog.name.trim().to_owned();
        prog.program = prog.program.trim().to_owned();
        if prog.id.is_empty() || prog.name.is_empty() || prog.program.is_empty() {
            continue;
        }
        if !seen.insert(prog.id.clone()) {
            continue;
        }
        prog.args.truncate(MAX_HOOK_ARGS);
        prog.events = filter_public_event_types(prog.events.iter().map(String::as_str));
        prog.timeout_s = prog.timeout_s.clamp(1, PROGRAM_TIMEOUT_MAX_SECS);
        out.push(prog);
        if out.len() >= MAX_PROGRAMS {
            break;
        }
    }
    out
}

/// Validate a program hook against existing saved program hooks.
pub fn validate_program_hook(
    program: &ProgramHookConfig,
    existing: &[ProgramHookConfig],
) -> AutomationResult<()> {
    if program.id.trim().is_empty() {
        return Err(AutomationError::validation("This program has no id."));
    }
    check_hook_name(
        &program.name,
        &program.id,
        existing.iter().map(|p| (p.id.as_str(), p.name.as_str())),
        "program",
    )?;
    check_program_path_and_args(&program.program, &program.args)?;
    let valid_events = filter_public_event_types(program.events.iter().map(String::as_str));
    if valid_events.is_empty() {
        return Err(AutomationError::validation("Choose at least one event."));
    }
    if !(1..=PROGRAM_TIMEOUT_MAX_SECS).contains(&program.timeout_s) {
        return Err(AutomationError::validation(format!(
            "Use a time limit from 1 to {PROGRAM_TIMEOUT_MAX_SECS} seconds."
        )));
    }
    let is_new = existing.iter().all(|p| p.id != program.id);
    if is_new && existing.len() >= MAX_PROGRAMS {
        return Err(AutomationError::validation(format!(
            "You can keep up to {MAX_PROGRAMS} programs. Delete one to add another."
        )));
    }
    Ok(())
}

/// Load saved text filters from `AppSettings`.
#[must_use]
pub fn load_text_filters(settings: &AppSettings) -> Vec<TextFilterConfig> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in &settings.automation.automation_filters {
        let Ok(mut filter) = serde_json::from_value::<TextFilterConfig>(raw.clone()) else {
            continue;
        };
        filter.id = filter.id.trim().to_owned();
        filter.name = filter.name.trim().to_owned();
        filter.url = filter.url.trim().to_owned();
        filter.program = filter.program.trim().to_owned();
        if filter.id.is_empty() || filter.name.is_empty() {
            continue;
        }
        if (filter.kind == FilterKind::Http && filter.url.is_empty())
            || (filter.kind == FilterKind::Program && filter.program.is_empty())
        {
            continue;
        }
        if !seen.insert(filter.id.clone()) {
            continue;
        }
        filter.args.truncate(MAX_HOOK_ARGS);
        filter.timeout_ms = filter
            .timeout_ms
            .clamp(FILTER_TIMEOUT_MIN_MS, FILTER_TIMEOUT_MAX_MS);
        out.push(filter);
        if out.len() >= MAX_FILTERS {
            break;
        }
    }
    out
}

/// Validate a text filter against existing saved filters.
pub fn validate_text_filter(
    filter: &TextFilterConfig,
    existing: &[TextFilterConfig],
) -> AutomationResult<()> {
    if filter.id.trim().is_empty() {
        return Err(AutomationError::validation("This filter has no id."));
    }
    check_hook_name(
        &filter.name,
        &filter.id,
        existing.iter().map(|f| (f.id.as_str(), f.name.as_str())),
        "filter",
    )?;
    match filter.kind {
        FilterKind::Http => {
            validate_url(filter.url.trim())?;
        }
        FilterKind::Program => {
            check_program_path_and_args(&filter.program, &filter.args)?;
        }
    }
    if !(FILTER_TIMEOUT_MIN_MS..=FILTER_TIMEOUT_MAX_MS).contains(&filter.timeout_ms) {
        return Err(AutomationError::validation(format!(
            "Use a time limit from {FILTER_TIMEOUT_MIN_MS} to {FILTER_TIMEOUT_MAX_MS} ms."
        )));
    }
    let is_new = existing.iter().all(|f| f.id != filter.id);
    if is_new && existing.len() >= MAX_FILTERS {
        return Err(AutomationError::validation(format!(
            "You can keep up to {MAX_FILTERS} filters. Delete one to add another."
        )));
    }
    Ok(())
}

/// Validate a program's absolute path and argument limits.
pub fn check_program_path_and_args(program: &str, args: &[String]) -> AutomationResult<()> {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return Err(AutomationError::validation("Choose the program to run."));
    }
    if !is_absolute_program_path(trimmed) {
        return Err(AutomationError::validation(
            "Choose the program with its full path.",
        ));
    }
    if args.len() > MAX_HOOK_ARGS || args.iter().any(|a| a.chars().count() > HOOK_ARG_MAX_CHARS) {
        return Err(AutomationError::validation(format!(
            "Use at most {MAX_HOOK_ARGS} arguments of {HOOK_ARG_MAX_CHARS} characters."
        )));
    }
    Ok(())
}

/// Cross-platform absolute path check (recognizes POSIX `/...` and Windows `C:\...` / `\\server\...`).
#[must_use]
pub fn is_absolute_program_path(path: &str) -> bool {
    if Path::new(path).is_absolute() {
        return true;
    }
    if path.starts_with('/') || path.starts_with("\\\\") {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn check_hook_name<'a>(
    raw_name: &str,
    item_id: &str,
    existing: impl IntoIterator<Item = (&'a str, &'a str)>,
    noun: &str,
) -> AutomationResult<()> {
    let name = raw_name.trim();
    if name.is_empty() {
        return Err(AutomationError::validation(format!(
            "Give the {noun} a name."
        )));
    }
    if name.chars().count() > HOOK_NAME_MAX_CHARS {
        return Err(AutomationError::validation(format!(
            "Use a name with {HOOK_NAME_MAX_CHARS} characters or fewer."
        )));
    }
    let lower = name.to_lowercase();
    for (other_id, other_name) in existing {
        if other_id != item_id && other_name.trim().to_lowercase() == lower {
            return Err(AutomationError::validation(format!(
                "A {noun} with that name already exists."
            )));
        }
    }
    Ok(())
}
