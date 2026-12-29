//! Standard Webhooks HMAC-SHA256 signing and verification (`https://www.standardwebhooks.com`).
//!
//! Uses `webhook-id`, `webhook-timestamp`, and `webhook-signature: v1,<base64 HMAC-SHA256>`
//! over `{msg_id}.{timestamp}.{body}`, keyed by the decoded bytes behind a `whsec_` secret.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::Utc;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use uuid::Uuid;

use crate::error::{AutomationError, AutomationResult};

type HmacSha256 = Hmac<Sha256>;

/// Required prefix for Standard Webhooks signing secrets.
pub const SECRET_PREFIX: &str = "whsec_";

/// Default timestamp freshness window for signature verification (5 minutes).
pub const DEFAULT_TOLERANCE_SECS: i64 = 300;

/// Constant-time byte slice equality (no early exit on mismatch when lengths match).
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

/// Generate a fresh `whsec_` signing secret with 24 random bytes (192 bits of entropy).
#[must_use]
pub fn new_secret() -> String {
    let mut raw = [0u8; 24];
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    raw[..16].copy_from_slice(u1.as_bytes());
    raw[16..24].copy_from_slice(&u2.as_bytes()[..8]);
    format!("{SECRET_PREFIX}{}", BASE64_STANDARD.encode(raw))
}

/// Decode and validate a `whsec_` base64 signing secret.
pub fn decode_secret(secret: &str) -> AutomationResult<Vec<u8>> {
    let Some(encoded) = secret.strip_prefix(SECRET_PREFIX) else {
        return Err(AutomationError::Signing(
            "Webhook secrets start with whsec_.".to_owned(),
        ));
    };
    if encoded.is_empty()
        || encoded.bytes().any(|b| b.is_ascii_whitespace())
        || encoded.len() % 4 != 0
    {
        return Err(AutomationError::Signing(
            "The webhook secret is not valid base64.".to_owned(),
        ));
    }
    let key = BASE64_STANDARD.decode(encoded).map_err(|_| {
        AutomationError::Signing("The webhook secret is not valid base64.".to_owned())
    })?;
    if key.is_empty() {
        return Err(AutomationError::Signing(
            "The webhook secret is empty.".to_owned(),
        ));
    }
    Ok(key)
}

/// Validate a client-supplied `whsec_` secret with an explicit decoded byte-length range
/// (e.g. `24..=64` bytes for MCP Events).
pub fn validate_secret_range(
    secret: &str,
    min_bytes: usize,
    max_bytes: usize,
) -> AutomationResult<Vec<u8>> {
    let key = decode_secret(secret)?;
    if !(min_bytes..=max_bytes).contains(&key.len()) {
        return Err(AutomationError::Signing(format!(
            "The webhook secret must decode to {min_bytes} to {max_bytes} bytes."
        )));
    }
    Ok(key)
}

/// Compute the Standard Webhooks `v1,<base64>` signature over `{msg_id}.{timestamp}.{body}`.
pub fn sign_payload(
    secret: &str,
    msg_id: &str,
    timestamp: i64,
    body: &[u8],
) -> AutomationResult<String> {
    let key = decode_secret(secret)?;
    let mut mac = HmacSha256::new_from_slice(&key)
        .map_err(|_| AutomationError::Signing("Invalid HMAC key length.".to_owned()))?;
    mac.update(msg_id.as_bytes());
    mac.update(b".");
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    let digest = mac.finalize().into_bytes();
    Ok(format!("v1,{}", BASE64_STANDARD.encode(digest)))
}

/// Build the three Standard Webhooks headers (`webhook-id`, `webhook-timestamp`, `webhook-signature`).
pub fn signed_headers(
    secret: &str,
    msg_id: &str,
    body: &[u8],
    timestamp: Option<i64>,
) -> AutomationResult<BTreeMap<String, String>> {
    let ts = timestamp.unwrap_or_else(|| Utc::now().timestamp());
    let sig = sign_payload(secret, msg_id, ts, body)?;
    let mut headers = BTreeMap::new();
    headers.insert("webhook-id".to_owned(), msg_id.to_owned());
    headers.insert("webhook-timestamp".to_owned(), ts.to_string());
    headers.insert("webhook-signature".to_owned(), sig);
    Ok(headers)
}

/// Build Standard Webhooks headers supporting dual-signature secret rotation (primary + previous).
pub fn signed_headers_with_rotation(
    primary_secret: &str,
    previous_secret: Option<&str>,
    msg_id: &str,
    body: &[u8],
    timestamp: Option<i64>,
) -> AutomationResult<BTreeMap<String, String>> {
    let ts = timestamp.unwrap_or_else(|| Utc::now().timestamp());
    let mut sig = sign_payload(primary_secret, msg_id, ts, body)?;
    if let Some(prev) = previous_secret
        && let Ok(prev_sig) = sign_payload(prev, msg_id, ts, body)
    {
        sig.push(' ');
        sig.push_str(&prev_sig);
    }
    let mut headers = BTreeMap::new();
    headers.insert("webhook-id".to_owned(), msg_id.to_owned());
    headers.insert("webhook-timestamp".to_owned(), ts.to_string());
    headers.insert("webhook-signature".to_owned(), sig);
    Ok(headers)
}

/// Verify Standard Webhooks headers against `secret` and `body` within `tolerance_secs`.
///
/// Header lookup is case-insensitive. Supports space-separated signature lists
/// (`v1,<sig1> v1,<sig2>`) for secret rotation.
#[must_use]
pub fn verify_signature(
    secret: &str,
    received_headers: &BTreeMap<String, String>,
    body: &[u8],
    tolerance_secs: i64,
    now: Option<i64>,
) -> bool {
    let lowered: BTreeMap<String, &str> = received_headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.as_str()))
        .collect();

    let msg_id = lowered.get("webhook-id").copied().unwrap_or("");
    if msg_id.is_empty() {
        return false;
    }

    let Ok(ts) = lowered
        .get("webhook-timestamp")
        .copied()
        .unwrap_or("")
        .trim()
        .parse::<i64>()
    else {
        return false;
    };

    let current = now.unwrap_or_else(|| Utc::now().timestamp());
    let max_skew = u64::try_from(tolerance_secs.max(0)).unwrap_or(0);
    if current.abs_diff(ts) > max_skew {
        return false;
    }

    let Ok(expected_full) = sign_payload(secret, msg_id, ts, body) else {
        return false;
    };
    let expected = expected_full
        .strip_prefix("v1,")
        .unwrap_or(expected_full.as_str());

    let sig_header = lowered.get("webhook-signature").copied().unwrap_or("");
    for part in sig_header.split_whitespace() {
        if let Some((version, value)) = part.split_once(',')
            && version == "v1"
            && constant_time_eq(value.as_bytes(), expected.as_bytes())
        {
            return true;
        }
    }
    false
}
