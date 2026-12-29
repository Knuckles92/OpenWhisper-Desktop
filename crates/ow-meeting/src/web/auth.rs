//! Capability token authentication, query parsing, and strict parameter validation
//! matching OpenWhisper's FastAPI dashboard contract (`meeting_api.py` & `meeting_ws.py`).

use serde::{Deserialize, Serialize};

/// Authenticated role derived from a dashboard capability token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthRole {
    Host,
    Guest,
}

impl AuthRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Guest => "guest",
        }
    }
}

/// Active host and guest capability tokens for a dashboard session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenPair {
    pub host: String,
    pub guest: String,
}

impl TokenPair {
    /// Authenticate a presented token using constant-time byte comparison.
    #[must_use]
    pub fn authenticate(&self, presented: &str) -> Option<AuthRole> {
        Self::authenticate_pair(&self.host, &self.guest, presented)
    }

    pub(super) fn authenticate_pair(host: &str, guest: &str, presented: &str) -> Option<AuthRole> {
        if !host.is_empty() && constant_time_eq(host.as_bytes(), presented.as_bytes()) {
            return Some(AuthRole::Host);
        }
        if !guest.is_empty() && constant_time_eq(guest.as_bytes(), presented.as_bytes()) {
            return Some(AuthRole::Guest);
        }
        None
    }
}

/// Constant-time byte slice comparison to prevent timing side channels on capability tokens.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Parse a URL query string and return the LAST value for `key` (matching Starlette/FastAPI
/// query parameter semantics verified in `meeting_api.py` and `meeting_ws.py`).
#[must_use]
pub fn parse_query_last(query: Option<&str>, key: &str) -> Option<String> {
    let raw = query?;
    let mut found: Option<String> = None;
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(pair), String::new()),
        };
        if k == key {
            found = Some(v);
        }
    }
    found
}

/// Percent-decode a query parameter component (`+` -> space, `%XX` -> UTF-8 bytes).
#[must_use]
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strictly parse an integer query parameter (accepts surrounding ASCII spaces, rejects
/// underscores like `1_0`, decimals like `2.0`, empty strings, and out-of-range overflow).
pub fn parse_strict_i64(raw: &str) -> Result<i64, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('_') {
        return Err("invalid integer parameter");
    }
    trimmed
        .parse::<i64>()
        .map_err(|_| "invalid integer parameter")
}

/// Strictly parse a boolean query parameter matching FastAPI/Pydantic truthy/falsy values.
pub fn parse_strict_bool(raw: &str) -> Result<bool, &'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "t" | "y" => Ok(true),
        "0" | "false" | "no" | "off" | "f" | "n" => Ok(false),
        _ => Err("invalid boolean parameter"),
    }
}
