//! Bearer token authentication (constant-time compare), DNS-rebinding Host allowlist,
//! browser Origin rejection, and `X-OpenWhisper-Client` header handling.

use std::collections::HashSet;

use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, HOST, ORIGIN};

use crate::api::errors::ApiError;
use crate::error::{AutomationError, AutomationResult};
use crate::hooks::signing::constant_time_eq;

/// Minimum Bearer token length matching OpenWhisper's `_TOKEN_MIN_CHARS`.
pub const TOKEN_MIN_CHARS: usize = 32;
/// Maximum Bearer token length matching OpenWhisper's `_TOKEN_MAX_CHARS`.
pub const TOKEN_MAX_CHARS: usize = 512;

/// Client identification header (`X-OpenWhisper-Client`).
pub const CLIENT_HEADER: &str = "x-openwhisper-client";
/// Client header value identifying Claude Code channel SSE listeners.
pub const CHANNEL_CLIENT_NAME: &str = "claude-channel";
/// Maximum length for `X-OpenWhisper-Client`.
pub const MAX_CLIENT_HEADER_CHARS: usize = 64;

/// Validate an API/MCP bearer token (`32..=512` printable ASCII characters without whitespace).
pub fn validate_api_token(token: &str) -> AutomationResult<()> {
    let valid = (TOKEN_MIN_CHARS..=TOKEN_MAX_CHARS).contains(&token.len())
        && token.is_ascii()
        && !token
            .bytes()
            .any(|b| b.is_ascii_whitespace() || !(0x21..=0x7e).contains(&b));
    if !valid {
        return Err(AutomationError::validation(
            "OPENWHISPER_API_TOKEN must be 32\u{2013}512 printable ASCII characters without whitespace.",
        ));
    }
    Ok(())
}

/// Authentication & host-allowlist configuration for the HTTP API and MCP listener.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub token: String,
    pub allowed_hosts: HashSet<String>,
}

impl AuthConfig {
    /// Construct loopback-only `AuthConfig` (`127.0.0.1`, `localhost`, `[::1]`, `::1`).
    pub fn loopback(token: impl Into<String>) -> AutomationResult<Self> {
        let token = token.into();
        validate_api_token(&token)?;
        let mut allowed_hosts = HashSet::new();
        for host in ["127.0.0.1", "localhost", "::1", "[::1]"] {
            allowed_hosts.insert(host.to_owned());
        }
        Ok(Self {
            token,
            allowed_hosts,
        })
    }

    /// Add additional explicitly allowed `Host` header values (e.g. Tailscale IP/DNS name).
    #[must_use]
    pub fn with_allowed_hosts(mut self, hosts: impl IntoIterator<Item = String>) -> Self {
        for h in hosts {
            let norm = normalize_host_header(&h);
            if !norm.is_empty() {
                self.allowed_hosts.insert(norm);
            }
        }
        self
    }

    /// Verify `Host`, reject browser `Origin`, and verify constant-time `Authorization: Bearer`.
    pub fn verify_headers(&self, headers: &HeaderMap) -> Result<(), ApiError> {
        // Reject browser CORS/fetch attempts.
        if headers.contains_key(ORIGIN) {
            return Err(ApiError::forbidden(
                "Only configured, non-browser clients are supported.",
            ));
        }

        // Verify Host allowlist (protects against DNS rebinding).
        let raw_host = headers
            .get(HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let normalized_host = normalize_host_header(raw_host);
        if !self.allowed_hosts.contains(&normalized_host) {
            return Err(ApiError::forbidden(
                "Only configured, non-browser clients are supported.",
            ));
        }

        // Verify Authorization: Bearer <token> in constant time.
        let auth_val = headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let Some((scheme, supplied)) = auth_val.split_once(' ') else {
            return Err(ApiError::unauthorized());
        };
        if !scheme.eq_ignore_ascii_case("bearer")
            || !constant_time_eq(supplied.as_bytes(), self.token.as_bytes())
        {
            return Err(ApiError::unauthorized());
        }
        Ok(())
    }
}

/// Extract and validate the optional `X-OpenWhisper-Client` header.
pub fn parse_client_header(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(raw) = headers.get(CLIENT_HEADER) else {
        return Ok(None);
    };
    let val = raw
        .to_str()
        .map_err(|_| ApiError::default_invalid_parameters())?;
    if val.chars().count() > MAX_CLIENT_HEADER_CHARS {
        return Err(ApiError::default_invalid_parameters());
    }
    Ok(Some(val.trim().to_owned()))
}

/// Normalize a `Host` header value by stripping optional port and lowercasing.
#[must_use]
pub fn normalize_host_header(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((v6, port_part)) = rest.split_once(']')
            && (port_part.is_empty() || port_part.starts_with(':'))
        {
            if let Some(port_str) = port_part.strip_prefix(':')
                && (port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()))
            {
                return String::new();
            }
            return format!("[{}]", v6.to_ascii_lowercase());
        }
        return String::new();
    }
    if let Some((host, port)) = trimmed.split_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return String::new();
        }
        return host.to_ascii_lowercase();
    }
    trimmed.to_ascii_lowercase()
}

/// Returns `true` when `host` is a strict loopback IP literal (`127.0.0.0/8`, `::1`,
/// `::1%scope`, or IPv4-mapped `::ffff:127.x.y.z`), matching `services/automation/api.py:peer_is_local`.
///
/// Rejects hostnames (`"localhost"`, `"testclient"`), empty strings, unspecified (`0.0.0.0`, `::`),
/// link-local (`fe80::1%3`), and private LAN/Tailscale addresses.
#[must_use]
pub fn peer_is_local(host: &str) -> bool {
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return false;
    }
    let ip: std::net::IpAddr = if let Some((addr_part, scope)) = host.split_once('%') {
        if !addr_part.contains(':') || scope.is_empty() || scope.contains('%') {
            return false;
        }
        let Ok(v6) = addr_part.parse::<std::net::Ipv6Addr>() else {
            return false;
        };
        std::net::IpAddr::V6(v6)
    } else {
        let Ok(parsed) = host.parse::<std::net::IpAddr>() else {
            return false;
        };
        parsed
    };
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback(),
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                mapped.is_loopback()
            } else {
                v6.is_loopback()
            }
        }
    }
}
