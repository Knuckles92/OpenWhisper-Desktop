//! Sanitized provider error formatting (`a27-provider-error-text`) and HTTP status/retry helpers.
//!
//! Never quotes raw provider response bodies. Extracts `error.message` (or `message`), first line
//! only, removes `Bearer <token>`, `sk-...` tokens, 20+ base64+digit key-shaped runs, and URL
//! query parameters, and truncates to 200 Unicode code points.

use serde_json::Value;

use crate::error::AiError;

/// Standard transport/stream error sentences (matching `fv_llm::streaming`).
pub const STREAM_CONNECTION_ERROR: &str = "Connection error.";
pub const STREAM_TIMEOUT_ERROR: &str = "Request timed out.";
pub const STREAM_DROPPED_ERROR: &str = "Model stream ended before the reply was complete.";
pub const STREAM_FAILED_ERROR: &str = "Model stream reported an error.";
pub const STREAM_MALFORMED_ERROR: &str = "Model stream was malformed.";
/// Fixed sentence preserved for Gemini's corrupted thought signature retry path.
pub const CORRUPTED_SIGNATURE_SENTENCE: &str = "Corrupted thought signature.";

/// Result of testing/verifying a provider API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCheckResult {
    pub ok: bool,
    pub detail: String,
}

fn is_base64_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'_' | b'-' | b'=')
}

fn is_key_shaped(run: &str) -> bool {
    run.len() >= 20 && run.bytes().any(|b| b.is_ascii_digit())
}

/// Sanitize a provider error message string:
/// - First line only (stops at `\r` or `\n`).
/// - Strips `Bearer <token>` pairs (case-insensitive).
/// - Strips `sk-...` (optionally quoted) words.
/// - Strips query strings (`?...`) from URLs (`://`).
/// - Removes any embedded 20+ char base64 run containing at least one digit.
/// - Truncates to at most 200 Unicode scalar values.
#[must_use]
pub fn clean_provider_message(raw: &str) -> String {
    let first_line = raw.split(['\r', '\n']).next().unwrap_or("");
    let words: Vec<&str> = first_line
        .split([' ', '\t'])
        .filter(|w| !w.is_empty())
        .collect();

    let mut kept = String::new();
    let mut i = 0;
    while i < words.len() {
        let mut word = words[i].to_owned();
        if word.eq_ignore_ascii_case("bearer") {
            // Skip both "Bearer" and the token following it.
            i += 2;
            continue;
        }
        if word.starts_with("sk-") || word.starts_with("\"sk-") || word.starts_with("'sk-") {
            i += 1;
            continue;
        }
        if word.contains("://")
            && let Some(q) = word.find('?')
        {
            word.truncate(q);
        }

        // Remove any key-shaped base64+digit run inside what remains of the word.
        let mut cleaned = String::with_capacity(word.len());
        let bytes = word.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            if !is_base64_char(bytes[at]) {
                let ch = word[at..].chars().next().unwrap_or(' ');
                cleaned.push(ch);
                at += ch.len_utf8();
                continue;
            }
            let mut stop = at;
            while stop < bytes.len() && is_base64_char(bytes[stop]) {
                stop += 1;
            }
            let run = &word[at..stop];
            if !is_key_shaped(run) {
                cleaned.push_str(run);
            }
            at = stop;
        }

        if !cleaned.is_empty() {
            if !kept.is_empty() {
                kept.push(' ');
            }
            kept.push_str(&cleaned);
        }
        i += 1;
    }

    // Cap to 200 Unicode scalar values.
    let truncated: String = kept.chars().take(200).collect();
    truncated.trim_end().to_owned()
}

/// Extract and sanitize a provider error message from a parsed JSON body.
/// Supports `{error: {message}}`, `{message}`, and Google's one-element error array `[{error: {message}}]`.
#[must_use]
pub fn provider_error_message_json(body: &Value) -> String {
    let source = match body.as_array() {
        Some(arr) if !arr.is_empty() => &arr[0],
        _ => body,
    };
    let Some(obj) = source.as_object() else {
        return String::new();
    };
    let raw = obj
        .get("error")
        .and_then(Value::as_object)
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| obj.get("message").and_then(Value::as_str))
        .unwrap_or("");
    clean_provider_message(raw)
}

/// Extract and sanitize a provider error message from raw response text.
/// Returns `""` when the body is not valid JSON or names no message (never returns raw body).
#[must_use]
pub fn provider_error_message(body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(val) => provider_error_message_json(&val),
        Err(_) => String::new(),
    }
}

/// Returns `true` when an HTTP 400 body names a corrupted thought signature.
#[must_use]
pub fn names_corrupted_signature(body: &str) -> bool {
    body.to_lowercase().contains("corrupted thought signature")
}

/// Format a model turn failure according to `a27-provider-error-text`:
/// `"{profile_name} model turn failed (HTTP {status})"` followed by `": {cleaned_message}"`
/// when a sanitized message is available.
#[must_use]
pub fn format_model_turn_error(
    profile_name: &str,
    status: u16,
    sanitized_provider_message: &str,
) -> String {
    let cleaned = clean_provider_message(sanitized_provider_message);
    if cleaned.is_empty() {
        format!("{profile_name} model turn failed (HTTP {status})")
    } else {
        format!("{profile_name} model turn failed (HTTP {status}): {cleaned}")
    }
}

/// Map provider stream error type strings to approximate HTTP status codes.
#[must_use]
pub fn error_type_status(error_type: &str) -> Option<u16> {
    match error_type {
        "invalid_request_error" => Some(400),
        "authentication_error" => Some(401),
        "permission_error" => Some(403),
        "not_found_error" => Some(404),
        "request_too_large" => Some(413),
        "rate_limit_error" | "rate_limit_exceeded" => Some(429),
        "api_error" | "server_error" | "internal_error" | "internal_server_error" => Some(500),
        "service_unavailable" => Some(503),
        "overloaded_error" => Some(529),
        _ => None,
    }
}

/// Parse `retry-after-ms` or numeric `retry-after` headers into seconds (`>= 0.0`).
#[must_use]
pub fn parse_retry_after(headers: &[(String, String)]) -> Option<f64> {
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("retry-after-ms")
            && let Ok(ms) = v.trim().parse::<f64>()
            && ms.is_finite()
            && ms >= 0.0
        {
            return Some(ms / 1000.0);
        }
    }
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("retry-after")
            && let Ok(secs) = v.trim().parse::<f64>()
            && secs.is_finite()
            && secs >= 0.0
        {
            return Some(secs);
        }
    }
    None
}

/// Build an [`AiError::Stream`] from an HTTP status, headers, and raw body (never quoting raw body).
#[must_use]
pub fn status_stream_error(
    profile_name: &str,
    status: u16,
    headers: &[(String, String)],
    body: &str,
    output_seen: bool,
) -> AiError {
    let is_corrupted_sig = status == 400 && names_corrupted_signature(body);
    let provider_msg = if is_corrupted_sig {
        CORRUPTED_SIGNATURE_SENTENCE.to_owned()
    } else {
        provider_error_message(body)
    };
    let message = if is_corrupted_sig {
        CORRUPTED_SIGNATURE_SENTENCE.to_owned()
    } else {
        format_model_turn_error(profile_name, status, &provider_msg)
    };
    AiError::Stream {
        message,
        status: Some(status),
        transient: status == 429 || status >= 500,
        retry_after_s: parse_retry_after(headers),
        output_seen,
        provider_message: provider_msg,
    }
}
