//! Wire protocol constants, framing, PCM16 LE codec, SAS derivation, and address utilities.
//!
//! 100% wire-compatible with Python OpenWhisper 2.8.92 (`services/remote_asr/protocol.py`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::RemoteError;

/// Remote engine wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Default TCP and UDP port for OpenWhisper remote engine (`47821`).
pub const DEFAULT_PORT: u16 = 47821;

/// Required WebSocket upgrade request path.
pub const ENGINE_PATH: &str = "/openwhisper/v1/engine";

/// Exact HTTP 404 body returned when a client requests any path other than [`ENGINE_PATH`].
pub const NOT_FOUND_BODY: &str = "Not an OpenWhisper remote engine endpoint\n";

/// Exact HTTP 404 text without trailing newline.
pub const NOT_FOUND_TEXT: &str = "Not an OpenWhisper remote engine endpoint";

/// UDP LAN discovery query magic prefix (`OWHISPER?1`).
pub const QUERY_MAGIC: &[u8] = b"OWHISPER?1";

/// UDP LAN discovery reply magic prefix (`OWHISPER!1`).
pub const REPLY_MAGIC: &[u8] = b"OWHISPER!1";

/// Minimum/padded size of a UDP discovery query datagram and maximum reply size in bytes.
pub const QUERY_BYTES: usize = 512;

/// Length in bytes of a discovery nonce.
pub const DISCOVERY_NONCE_BYTES: usize = 16;

/// Domain separation prefix for approval pairing commitment (`SHA-256(COMMIT_DOMAIN || host_nonce)`).
pub const COMMIT_DOMAIN: &[u8] = b"openwhisper-pair-commit-v1";

/// Domain separation prefix for approval pairing SAS derivation.
pub const SAS_DOMAIN: &[u8] = b"openwhisper-pair-sas-v1";

/// Number of decimal digits in a pairing short authentication string (SAS).
pub const SAS_DIGITS: usize = 6;

/// Length in bytes of a pairing nonce (32 random bytes, 64 hex characters).
pub const PAIRING_NONCE_BYTES: usize = 32;

/// Expected sample rate in Hz for PCM16 audio frames.
pub const SAMPLE_RATE: u32 = 16_000;

/// Maximum PCM16 audio duration in seconds (`120`).
pub const MAX_AUDIO_SECONDS: usize = 120;

/// Maximum JSON header length in a binary request frame (64 KiB).
pub const MAX_HEADER_BYTES: usize = 65_536;

/// Maximum PCM16 audio payload length (120 seconds at 16 kHz, 2 bytes/sample = 3,840,000 bytes).
pub const MAX_AUDIO_BYTES: usize = MAX_AUDIO_SECONDS * 16_000 * 2;

/// Maximum binary request frame size (`4 + MAX_HEADER_BYTES + MAX_AUDIO_BYTES`).
pub const MAX_REQUEST_BYTES: usize = 4 + MAX_HEADER_BYTES + MAX_AUDIO_BYTES;

/// Maximum WebSocket frame/message size on both host and client (8 MiB).
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum WebSocket reply size (8 MiB, alias of [`MAX_MESSAGE_BYTES`]).
pub const MAX_REPLY_BYTES: usize = MAX_MESSAGE_BYTES;

/// Maximum chunk size for `records_put` and `records_fetch` (1 MiB).
pub const RECORD_CHUNK_BYTES: usize = 1024 * 1024;

/// Maximum length (in Unicode scalar values) of a sanitized host or device name.
pub const MAX_NAME: usize = 60;

/// Shortened name limit used when trimming a discovery reply to fit 512 bytes.
pub const REPLY_SHORT_NAME: usize = 16;

/// Maximum number of recognition hint phrases accepted per request.
pub const MAX_HINT_PHRASES: usize = 50;

/// Maximum character length of each recognition hint phrase.
pub const MAX_HINT_CHARS: usize = 64;

/// Default WebSocket keepalive ping interval and pong timeout (20 seconds).
pub const KEEPALIVE_INTERVAL_S: u64 = 20;

/// Default opening handshake timeout for the first message (10 seconds).
pub const HANDSHAKE_TIMEOUT_S: u64 = 10;

/// Default WebSocket client close timeout (2 seconds).
pub const CLIENT_CLOSE_TIMEOUT_S: u64 = 2;

/// Default maximum time to wait for a single remote transcription request (180 seconds).
pub const DEFAULT_REQUEST_TIMEOUT_S: u64 = 180;

/// Backend transcription request timeout (300 seconds).
pub const BACKEND_REQUEST_TIMEOUT_S: u64 = 300;

/// Model/runtime switch request timeout (240 seconds).
pub const SWITCH_REQUEST_TIMEOUT_S: u64 = 240;

/// Exact refusal text for remote precision (`compute_type`) changes (`a17-no-precision-control`).
pub const PRECISION_REFUSAL: &str = "This engine manages its own precision on the host.";

/// Exact status message while the host speech engine is still loading.
pub const ENGINE_LOADING_MESSAGE: &str = "The host is loading its speech engine.";

/// WebSocket close codes matching OpenWhisper 2.8.92.
pub const CLOSE_NORMAL: u16 = 1000;
pub const CLOSE_GOING_AWAY: u16 = 1001;
pub const CLOSE_BAD_REQUEST: u16 = 4400;
pub const CLOSE_UNAUTHORIZED: u16 = 4401;
pub const CLOSE_TIMEOUT: u16 = 4408;
pub const CLOSE_ENGINE_CHANGED: u16 = 4409;
pub const CLOSE_BUSY: u16 = 4429;

/// Error codes returned in wire replies.
pub const CODE_BAD_REQUEST: &str = "bad_request";
pub const CODE_BUSY: &str = "busy";
pub const CODE_ENGINE_CHANGED: &str = "engine_changed";
pub const CODE_ENGINE_RELOADING: &str = "engine_reloading";
pub const CODE_FORBIDDEN: &str = "forbidden";
pub const CODE_NOT_FOUND: &str = "not_found";
pub const CODE_PROTOCOL: &str = "protocol";
pub const CODE_UNAUTHORIZED: &str = "unauthorized";
pub const CODE_UNSUPPORTED: &str = "unsupported";

/// An unpacked binary request frame (`4-byte BE length + JSON header + raw payload`).
#[derive(Debug, Clone, PartialEq)]
pub struct RequestFrame {
    pub header: Value,
    pub payload: Vec<u8>,
}

/// Summary of an engine model advertised by the host in `ready`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostModelInfo {
    pub family: String,
    pub model: String,
    pub label: String,
}

/// Wire description of the host's active speech engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEngineDescription {
    pub family: String,
    pub model: String,
    pub label: String,
    pub device: String,
    pub streaming: bool,
    pub available: bool,
    pub status: String,
}

/// Encodes bytes as lowercase hexadecimal.
#[must_use]
pub fn hex_encode_lower(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

/// Encodes bytes as uppercase hexadecimal.
#[must_use]
pub fn hex_encode_upper(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decodes a hexadecimal string into bytes. Returns `None` if odd length or non-hex chars exist.
#[must_use]
pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let (pairs, _) = bytes.as_chunks::<2>();
    for pair in pairs {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Constant-time equality comparison on byte slices.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// Escapes all non-ASCII characters in a JSON string as `\uXXXX` (with surrogate pairs for astral
/// characters), matching Python's `json.dumps(..., ensure_ascii=True)`.
#[must_use]
pub fn ensure_ascii_json(json: &str) -> String {
    if json.is_ascii() {
        return json.to_owned();
    }
    let mut out = String::with_capacity(json.len() + 16);
    for ch in json.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for code_unit in ch.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{code_unit:04x}"));
            }
        }
    }
    out
}

/// Serializes JSON using compact Python separators (`","`, `":"`) and `ensure_ascii=True`.
pub fn dumps_compact(value: &Value) -> Result<String, RemoteError> {
    let raw = serde_json::to_string(value)?;
    Ok(ensure_ascii_json(&raw))
}

/// Serializes JSON using default Python separators (`", "`, `": "`) and `ensure_ascii=True`.
pub fn dumps_default(value: &Value) -> Result<String, RemoteError> {
    let mut buf = String::new();
    write_python_default_json(value, &mut buf)?;
    Ok(ensure_ascii_json(&buf))
}

fn write_python_default_json(value: &Value, out: &mut String) -> Result<(), RemoteError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => out.push_str(&serde_json::to_string(s)?),
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                write_python_default_json(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (idx, (k, v)) in map.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                out.push_str(&serde_json::to_string(k)?);
                out.push_str(": ");
                write_python_default_json(v, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

/// Converts a single `f32` sample in `[-1.0, 1.0]` to signed 16-bit PCM using round-half-to-even
/// (`f32::round_ties_even`), matching NumPy's `np.clip(np.rint(x * 32768.0), -32768, 32767)`.
#[must_use]
pub fn float_to_pcm16_sample(sample: f32) -> i16 {
    let scaled = sample * 32768.0_f32;
    if scaled.is_nan() {
        return 0;
    }
    let rounded = scaled.round_ties_even();
    rounded.clamp(-32768.0_f32, 32767.0_f32) as i16
}

/// Encodes mono 16 kHz `f32` PCM samples to signed 16-bit little-endian bytes.
#[must_use]
pub fn encode_audio(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        let pcm = float_to_pcm16_sample(sample);
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

/// Decodes signed 16-bit little-endian PCM bytes into `f32` samples (`int16 / 32768.0`).
pub fn decode_audio(data: &[u8]) -> Result<Vec<f32>, RemoteError> {
    if !data.len().is_multiple_of(2) {
        return Err(RemoteError::Protocol(
            "Audio payload has an odd byte count".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(data.len() / 2);
    let (chunks, _) = data.as_chunks::<2>();
    for &chunk in chunks {
        let sample = i16::from_le_bytes(chunk);
        out.push(f32::from(sample) / 32768.0_f32);
    }
    Ok(out)
}

/// Validates and decodes an audio payload enforcing [`MAX_AUDIO_BYTES`].
pub fn payload_audio(payload: &[u8]) -> Result<Vec<f32>, RemoteError> {
    if payload.len() > MAX_AUDIO_BYTES {
        return Err(RemoteError::Protocol(
            "Request audio is too long".to_owned(),
        ));
    }
    decode_audio(payload)
}

/// Packs a header-only binary request frame (`4-byte BE header_len + compact JSON`).
pub fn pack_request(header: &Value) -> Result<Vec<u8>, RemoteError> {
    pack_payload_request(header, &[])
}

/// Packs a binary request frame with PCM16 LE encoded audio payload.
pub fn pack_audio_request(header: &Value, audio: &[f32]) -> Result<Vec<u8>, RemoteError> {
    let pcm = encode_audio(audio);
    pack_payload_request(header, &pcm)
}

/// Packs a binary request frame with an arbitrary byte payload.
pub fn pack_payload_request(header: &Value, payload: &[u8]) -> Result<Vec<u8>, RemoteError> {
    let body = dumps_compact(header)?;
    if body.len() > MAX_HEADER_BYTES {
        return Err(RemoteError::Protocol(
            "Request header is too large".to_owned(),
        ));
    }
    let header_len = u32::try_from(body.len())
        .map_err(|_| RemoteError::Protocol("Request header is too large".to_owned()))?;
    let mut frame = Vec::with_capacity(4 + body.len() + payload.len());
    frame.extend_from_slice(&header_len.to_be_bytes());
    frame.extend_from_slice(body.as_bytes());
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Unpacks an incoming WebSocket request frame with OpenWhisper's exact error strings.
pub fn unpack_frame(frame: &[u8], is_binary: bool) -> Result<RequestFrame, RemoteError> {
    if !is_binary {
        return Err(RemoteError::Protocol(
            "Requests must be binary frames".to_owned(),
        ));
    }
    if frame.len() < 4 {
        return Err(RemoteError::Protocol(
            "Request frame is truncated".to_owned(),
        ));
    }
    let header_len = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    if header_len > MAX_HEADER_BYTES || 4 + header_len > frame.len() {
        return Err(RemoteError::Protocol(
            "Request header length is invalid".to_owned(),
        ));
    }
    let body = &frame[4..4 + header_len];
    let header: Value = serde_json::from_slice(body)
        .map_err(|_| RemoteError::Protocol("Request header is not JSON".to_owned()))?;
    if !header.is_object() {
        return Err(RemoteError::Protocol(
            "Request header must be an object".to_owned(),
        ));
    }
    let payload = frame[4 + header_len..].to_vec();
    Ok(RequestFrame { header, payload })
}

/// Unpacks a binary audio request frame into `(header, f32_samples)`.
pub fn unpack_request(frame: &[u8], is_binary: bool) -> Result<(Value, Vec<f32>), RemoteError> {
    let unpacked = unpack_frame(frame, is_binary)?;
    let audio = payload_audio(&unpacked.payload)?;
    Ok((unpacked.header, audio))
}

fn is_python_whitespace(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\x1c'..='\x1f')
}

/// Returns `true` when `c` matches Python's `str.isprintable()` semantics for remote names:
/// printable characters plus ASCII space (`U+0020`), excluding control chars, non-ASCII separators,
/// and invisible format code points (such as `U+200B` ZWSP and `U+2028` LS).
fn is_python_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || is_python_whitespace(c) {
        return false;
    }
    !matches!(
        c,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202f}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
    )
}

/// Extracts and sanitizes up to [`MAX_HINT_PHRASES`] vocabulary phrases from a request header.
#[must_use]
pub fn header_phrases(header: &Value) -> Vec<String> {
    let Some(items) = header.get("phrases").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut phrases = Vec::new();
    for item in items {
        let Some(raw) = item.as_str() else {
            continue;
        };
        let collapsed: String = raw
            .split(is_python_whitespace)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !collapsed.is_empty() && collapsed.chars().count() <= MAX_HINT_CHARS {
            phrases.push(collapsed);
            if phrases.len() >= MAX_HINT_PHRASES {
                break;
            }
        }
    }
    phrases
}

/// Computes the uppercase 64-character SHA-256 hex fingerprint of a DER-encoded X.509 certificate.
#[must_use]
pub fn certificate_fingerprint(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    hex_encode_upper(&digest)
}

/// Formats a fingerprint into `groups` hyphen-separated 4-character alphanumeric groups (default 5).
#[must_use]
pub fn short_fingerprint(fingerprint: &str, groups: usize) -> String {
    let clean: Vec<char> = fingerprint
        .to_uppercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(groups.saturating_mul(4))
        .collect();
    clean
        .chunks(4)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// Computes the lowercase SHA-256 hex digest of a bearer/pairing token.
#[must_use]
pub fn token_digest(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    hex_encode_lower(&digest)
}

/// Strips non-printable characters, trims whitespace, and caps to [`MAX_NAME`] characters.
#[must_use]
pub fn clean_name(name: &str) -> String {
    let printable: String = name.chars().filter(|&c| is_python_printable(c)).collect();
    printable.trim().chars().take(MAX_NAME).collect()
}

/// Computes the approval pairing commitment: `sha256("openwhisper-pair-commit-v1" || host_nonce)`
/// as lowercase hex.
#[must_use]
pub fn pairing_commitment(host_nonce: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(COMMIT_DOMAIN);
    hasher.update(host_nonce);
    hex_encode_lower(&hasher.finalize())
}

/// Computes the deterministic 6-digit Short Authentication String (SAS) for approval pairing:
/// `u64::from_be_bytes(sha256("openwhisper-pair-sas-v1" || host_nonce || client_nonce || fp_ascii_upper)[..8]) % 1_000_000`.
#[must_use]
pub fn pairing_sas(host_nonce: &[u8], client_nonce: &[u8], fingerprint: &str) -> String {
    let fp_ascii: String = fingerprint
        .to_uppercase()
        .chars()
        .map(|c| if c.is_ascii() { c } else { '?' })
        .collect();
    let mut hasher = Sha256::new();
    hasher.update(SAS_DOMAIN);
    hasher.update(host_nonce);
    hasher.update(client_nonce);
    hasher.update(fp_ascii.as_bytes());
    let digest = hasher.finalize();
    let number = u64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    format!("{:06}", number % 1_000_000)
}

/// Formats a 6-digit SAS as `"123 456"`. Leaves strings of other lengths unchanged.
#[must_use]
pub fn format_sas(sas: &str) -> String {
    if sas.chars().count() != SAS_DIGITS {
        return sas.to_owned();
    }
    let chars: Vec<char> = sas.chars().collect();
    let left: String = chars[..3].iter().collect();
    let right: String = chars[3..].iter().collect();
    format!("{left} {right}")
}

/// Checks if a JSON protocol field equals [`PROTOCOL_VERSION`] using Python equality (`1`, `1.0`,
/// or `true`).
#[must_use]
pub fn is_protocol_v1(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Number(n)) => {
            if let Some(u) = n.as_u64() {
                u == u64::from(PROTOCOL_VERSION)
            } else if let Some(i) = n.as_i64() {
                i == i64::from(PROTOCOL_VERSION)
            } else if let Some(f) = n.as_f64() {
                f == f64::from(PROTOCOL_VERSION)
            } else {
                false
            }
        }
        Some(Value::Bool(true)) => PROTOCOL_VERSION == 1,
        _ => false,
    }
}

/// Parses a user-entered host address (`host`, `host:port`, `[ipv6]:port`, `wss://host:port/path`).
pub fn parse_address(text: &str, default_port: u16) -> Result<(String, u16), RemoteError> {
    let mut raw = text.trim();
    let lower = raw.to_ascii_lowercase();
    for scheme in ["https://", "http://", "wss://", "ws://"] {
        if lower.starts_with(scheme) {
            raw = &raw[scheme.len()..];
            break;
        }
    }
    if let Some((before_slash, _)) = raw.split_once('/') {
        raw = before_slash;
    }
    raw = raw.trim();
    if raw.is_empty() {
        return Err(RemoteError::InvalidInput(
            "Enter the host's address, such as 192.168.1.20 or devbox.local".to_owned(),
        ));
    }

    let (host, port) = if let Some(rest) = raw.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return Err(RemoteError::InvalidInput(
                "The IPv6 address is missing its closing bracket".to_owned(),
            ));
        };
        let port = if after.is_empty() {
            default_port
        } else if let Some(port_str) = after.strip_prefix(':') {
            parse_port_str(port_str)?
        } else {
            return Err(RemoteError::InvalidInput(
                "Put the port after the bracket, as in [fe80::1]:47821".to_owned(),
            ));
        };
        (inside.trim(), port)
    } else if raw.matches(':').count() == 1 {
        let (h, p) = raw.split_once(':').unwrap();
        (h.trim(), parse_port_str(p)?)
    } else {
        (raw, default_port)
    };

    if host.is_empty() || host.chars().any(is_python_whitespace) {
        return Err(RemoteError::InvalidInput(
            "The host's address is not valid".to_owned(),
        ));
    }
    Ok((host.to_owned(), port))
}

fn decimal_digit_value(c: char) -> Option<u32> {
    match c {
        '0'..='9' => Some((c as u32) - ('0' as u32)),
        // Arabic-Indic, Extended Arabic-Indic, Devanagari, Fullwidth decimal digits
        '\u{0660}'..='\u{0669}' => Some((c as u32) - 0x0660),
        '\u{06f0}'..='\u{06f9}' => Some((c as u32) - 0x06f0),
        '\u{0966}'..='\u{096f}' => Some((c as u32) - 0x0966),
        '\u{ff10}'..='\u{ff19}' => Some((c as u32) - 0xff10),
        _ => None,
    }
}

fn parse_port_str(text: &str) -> Result<u16, RemoteError> {
    const PYTHON_MAX_INT_DIGITS: usize = 4300;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(RemoteError::InvalidInput(
            "The port must be a number".to_owned(),
        ));
    }
    let (negative, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    if rest.is_empty() || rest.starts_with('_') || rest.ends_with('_') {
        return Err(RemoteError::InvalidInput(
            "The port must be a number".to_owned(),
        ));
    }
    let mut digits_count = 0usize;
    let mut prev_underscore = false;
    let mut acc: u64 = 0;
    let mut overflow = false;
    for ch in rest.chars() {
        if ch == '_' {
            if prev_underscore {
                return Err(RemoteError::InvalidInput(
                    "The port must be a number".to_owned(),
                ));
            }
            prev_underscore = true;
            continue;
        }
        prev_underscore = false;
        let Some(d) = decimal_digit_value(ch) else {
            return Err(RemoteError::InvalidInput(
                "The port must be a number".to_owned(),
            ));
        };
        digits_count += 1;
        if digits_count > PYTHON_MAX_INT_DIGITS {
            return Err(RemoteError::InvalidInput(
                "The port must be a number".to_owned(),
            ));
        }
        if !overflow {
            if let Some(next) = acc
                .checked_mul(10)
                .and_then(|v| v.checked_add(u64::from(d)))
            {
                acc = next;
                if acc > 65535 {
                    overflow = true;
                }
            } else {
                overflow = true;
            }
        }
    }
    if digits_count == 0 {
        return Err(RemoteError::InvalidInput(
            "The port must be a number".to_owned(),
        ));
    }
    if negative || overflow || acc == 0 || acc > 65535 {
        return Err(RemoteError::InvalidInput(
            "The port must be between 1 and 65535".to_owned(),
        ));
    }
    Ok(acc as u16)
}

/// Formats `host` and `port` as `host:port` (or `[ipv6]:port` when `host` contains `:`).
#[must_use]
pub fn format_address(host: &str, port: u16) -> String {
    if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Builds the canonical `wss://<host>:<port>/openwhisper/v1/engine` URL.
#[must_use]
pub fn engine_ws_url(host: &str, port: u16) -> String {
    format!("wss://{}{}", format_address(host, port), ENGINE_PATH)
}

/// Returns the local machine hostname, falling back to `"OpenWhisper"`.
#[must_use]
pub fn local_hostname() -> String {
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(var) {
            let clean = clean_name(&val);
            if !clean.is_empty() {
                return clean;
            }
        }
    }
    "OpenWhisper".to_owned()
}

/// Returns `"an <product>"` or `"a <product>"` update hold message matching OpenWhisper.
#[must_use]
pub fn host_update_message(product: &str) -> String {
    let vowel = product
        .chars()
        .next()
        .is_some_and(|c| matches!(c, 'A' | 'E' | 'I' | 'O' | 'U' | 'a' | 'e' | 'i' | 'o' | 'u'));
    let article = if vowel { "an" } else { "a" };
    format!("The host is preparing {article} {product} update. Try again shortly.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pcm16_roundtrip_and_half_to_even_rounding() {
        // Half-to-even edge cases and clamping
        assert_eq!(float_to_pcm16_sample(0.0), 0);
        assert_eq!(float_to_pcm16_sample(1.0), 32767);
        assert_eq!(float_to_pcm16_sample(-1.0), -32768);
        assert_eq!(float_to_pcm16_sample(2.0), 32767);
        assert_eq!(float_to_pcm16_sample(-2.0), -32768);
        assert_eq!(float_to_pcm16_sample(f32::NAN), 0);
        // 0.5 / 32768 -> rounds to 0 (even); 1.5 / 32768 -> rounds to 2 (even)
        assert_eq!(float_to_pcm16_sample(0.5 / 32768.0), 0);
        assert_eq!(float_to_pcm16_sample(1.5 / 32768.0), 2);
        assert_eq!(float_to_pcm16_sample(2.5 / 32768.0), 2);

        let samples = vec![-1.0_f32, -0.5, 0.0, 0.25, 0.9999];
        let encoded = encode_audio(&samples);
        assert_eq!(encoded.len(), samples.len() * 2);
        let decoded = decode_audio(&encoded).expect("decode audio");
        for (a, b) in samples.iter().zip(decoded.iter()) {
            assert!((a - b).abs() < 1e-4, "mismatch {a} vs {b}");
        }
    }

    #[test]
    fn binary_frame_pack_and_unpack_errors() {
        let hdr = json!({"id": 1, "op": "transcribe", "language": "en"});
        let frame = pack_audio_request(&hdr, &[0.5, -0.5]).expect("pack");
        let (decoded_hdr, audio) = unpack_request(&frame, true).expect("unpack");
        assert_eq!(decoded_hdr, hdr);
        assert_eq!(audio.len(), 2);

        assert_eq!(
            unpack_frame(b"{}", false).unwrap_err().to_string(),
            "Requests must be binary frames"
        );
        assert_eq!(
            unpack_frame(&[0, 1], true).unwrap_err().to_string(),
            "Request frame is truncated"
        );
        assert_eq!(
            unpack_frame(&[0, 1, 0, 0, b'{', b'}'], true)
                .unwrap_err()
                .to_string(),
            "Request header length is invalid"
        );
        assert_eq!(
            unpack_frame(&[0, 0, 0, 3, b'a', b'b', b'c'], true)
                .unwrap_err()
                .to_string(),
            "Request header is not JSON"
        );
        assert_eq!(
            unpack_frame(&[0, 0, 0, 2, b'[', b']'], true)
                .unwrap_err()
                .to_string(),
            "Request header must be an object"
        );
        assert_eq!(
            decode_audio(&[0, 1, 2]).unwrap_err().to_string(),
            "Audio payload has an odd byte count"
        );
        let oversized = vec![0u8; MAX_AUDIO_BYTES + 2];
        assert_eq!(
            payload_audio(&oversized).unwrap_err().to_string(),
            "Request audio is too long"
        );
    }

    #[test]
    fn sas_and_commitment_are_deterministic_and_formatted() {
        let host_nonce = [0x11u8; 32];
        let client_nonce = [0x22u8; 32];
        let fp = certificate_fingerprint(b"sample-der-cert");
        assert_eq!(fp.len(), 64);
        assert!(
            fp.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
        );

        let commit = pairing_commitment(&host_nonce);
        assert_eq!(commit.len(), 64);
        assert_eq!(commit, pairing_commitment(&host_nonce));

        let sas_a = pairing_sas(&host_nonce, &client_nonce, &fp);
        let sas_b = pairing_sas(&host_nonce, &client_nonce, &fp.to_lowercase());
        assert_eq!(sas_a, sas_b);
        assert_eq!(sas_a.len(), 6);
        assert!(sas_a.chars().all(|c| c.is_ascii_digit()));
        let formatted = format_sas(&sas_a);
        assert_eq!(formatted.len(), 7);
        assert_eq!(&formatted[3..4], " ");

        let short = short_fingerprint(&fp, 5);
        assert_eq!(short.split('-').count(), 5);
    }

    #[test]
    fn parse_and_format_addresses() {
        assert_eq!(
            parse_address("192.168.1.20", DEFAULT_PORT).unwrap(),
            ("192.168.1.20".to_owned(), 47821)
        );
        assert_eq!(
            parse_address(
                "wss://devbox.local:50000/openwhisper/v1/engine",
                DEFAULT_PORT
            )
            .unwrap(),
            ("devbox.local".to_owned(), 50000)
        );
        assert_eq!(
            parse_address("[fe80::1]:47821", DEFAULT_PORT).unwrap(),
            ("fe80::1".to_owned(), 47821)
        );
        assert_eq!(format_address("fe80::1", 47821), "[fe80::1]:47821");
        assert_eq!(format_address("127.0.0.1", 47821), "127.0.0.1:47821");
        assert_eq!(
            engine_ws_url("127.0.0.1", 47821),
            "wss://127.0.0.1:47821/openwhisper/v1/engine"
        );
        assert!(parse_address("", DEFAULT_PORT).is_err());
        assert!(parse_address("host:0", DEFAULT_PORT).is_err());
        assert!(parse_address("host:70000", DEFAULT_PORT).is_err());
    }

    #[test]
    fn json_serializers_match_python_separators_and_ascii() {
        let val = json!({"a": 1, "b": "caf\u{00e9}"});
        assert_eq!(dumps_compact(&val).unwrap(), r#"{"a":1,"b":"caf\u00e9"}"#);
        assert_eq!(
            dumps_default(&val).unwrap(),
            r#"{"a": 1, "b": "caf\u00e9"}"#
        );
    }

    #[test]
    fn header_phrases_collapses_whitespace_and_enforces_limits() {
        let hdr = json!({
            "phrases": ["  Kubernetes   cluster ", "", "   ", "Parakeet", 123]
        });
        assert_eq!(header_phrases(&hdr), vec!["Kubernetes cluster", "Parakeet"]);
    }
}
