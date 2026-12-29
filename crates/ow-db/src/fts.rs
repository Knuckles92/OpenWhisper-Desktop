//! Shared FTS5 query escaping, text validation, and CJK-aware counting helpers.

use chrono::{DateTime, NaiveDateTime, Utc};

use crate::error::{DbError, DbResult};

/// Maximum length of a record or meeting title, in Unicode scalar values.
pub const MAX_TITLE_CHARS: usize = 200;

/// Escape arbitrary user text into a safe SQLite FTS5 `MATCH` expression.
///
/// Every whitespace-delimited token that contains at least one Unicode
/// alphanumeric character is wrapped in double quotes (with internal `"` doubled
/// to `""`). This neutralizes FTS5 operators (`AND`, `OR`, `NOT`, `NEAR`),
/// column filters (`col:term`), wildcards, parentheses, and stray punctuation
/// so user input can never cause an FTS5 syntax error.
///
/// When `prefix_last` is `true`, the final token receives a trailing `*` for
/// search-as-you-type prefix matching.
///
/// Returns `None` when the input has no searchable alphanumeric tokens.
#[must_use]
pub fn escape_fts5_query(query: &str, prefix_last: bool) -> Option<String> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .filter(|tok| tok.chars().any(char::is_alphanumeric))
        .map(|tok| {
            let escaped = tok.replace('"', "\"\"");
            format!("\"{escaped}\"")
        })
        .collect();

    if tokens.is_empty() {
        return None;
    }

    if prefix_last {
        let mut out = String::new();
        let last_idx = tokens.len() - 1;
        for (idx, tok) in tokens.iter().enumerate() {
            if idx > 0 {
                out.push(' ');
            }
            out.push_str(tok);
            if idx == last_idx {
                out.push('*');
            }
        }
        Some(out)
    } else {
        Some(tokens.join(" "))
    }
}

/// Validate and normalize a history or meeting title.
///
/// Matches OpenWhisper's title contract: non-blank after trimming, at most 200
/// characters, and free of ASCII control characters (`< 0x20` or `0x7F`).
pub fn validate_title(title: &str) -> DbResult<String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(DbError::Validation(
            "title must be 1-200 characters without control characters".to_owned(),
        ));
    }
    if trimmed.chars().count() > MAX_TITLE_CHARS {
        return Err(DbError::Validation(format!(
            "title exceeds maximum length of {MAX_TITLE_CHARS} characters"
        )));
    }
    if has_disallowed_control(trimmed, false) {
        return Err(DbError::Validation(
            "title must not contain control characters".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Returns `true` if `text` contains disallowed control characters.
#[must_use]
pub fn has_disallowed_control(text: &str, allow_newlines: bool) -> bool {
    text.chars().any(|ch| {
        let code = ch as u32;
        if code == 0 || code == 0x7F {
            return true;
        }
        if code < 0x20 {
            if allow_newlines && matches!(ch, '\n' | '\r' | '\t') {
                return false;
            }
            return true;
        }
        false
    })
}

pub use ow_core::words::{count_words, is_cjk_char};

/// Count non-control display characters (Unicode scalar values) in `text`.
#[must_use]
pub fn count_chars(text: &str) -> i64 {
    text.chars().count() as i64
}

/// Build OpenWhisper's 100-character preview text (UTF-32 / Unicode scalar code-point
/// boundary truncation at the last ASCII space U+0020 inside the first 100 code points).
#[must_use]
pub fn preview_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "Empty transcript".to_owned();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 100 {
        return trimmed.to_owned();
    }
    let prefix: String = chars[..100].iter().collect();
    if let Some(pos) = prefix.rfind(' ') {
        format!("{}...", &prefix[..pos])
    } else {
        format!("{prefix}...")
    }
}

/// Nullable variant of [`preview_text`] matching `TranscriptionHistory(text=None).preview_text`.
#[must_use]
pub fn preview_text_opt(text: Option<&str>) -> String {
    preview_text(text.unwrap_or(""))
}

/// Allowlisted history context column names (`services/models.py::HISTORY_CONTEXT_COLUMNS`).
pub const HISTORY_CONTEXT_COLUMNS: &[&str] = &[
    "app_id",
    "app_name",
    "app_category",
    "cleanup_level",
    "entry_kind",
    "cleaned_text",
    "language",
];

/// Filter a JSON object to only known [`HISTORY_CONTEXT_COLUMNS`] with non-null values
/// (`services/models.py::history_context`).
#[must_use]
pub fn history_context(
    values: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    for (key, value) in values {
        if !value.is_null() && HISTORY_CONTEXT_COLUMNS.contains(&key.as_str()) {
            out.insert(key.clone(), value.clone());
        }
    }
    out
}

/// Format a UTC timestamp in canonical RFC 3339 format with millisecond precision.
#[must_use]
pub fn format_utc(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Parse an ISO-8601 / RFC 3339 timestamp string into UTC.
///
/// Accepts aware timestamps (`Z` or explicit offset) as well as naive ISO
/// timestamps (assumed UTC, for compatibility with legacy Python records).
#[must_use]
pub fn parse_utc(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    // Try common naive ISO-8601 formats produced by Python datetime.isoformat().
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(naive.and_utc());
        }
    }
    None
}
