//! Cloud speech transcription backend trait, OpenAI-compatible multipart request builder,
//! response parser, and mockable transport layer.

use std::collections::VecDeque;
mod inline_audio;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backend::{
    BackendCapabilities, ModelLoadConfig, ProgressCallback, ProgressUpdate, ReadyState,
    RecognitionSupport, RuntimeInfo, SpeechBackend, SplitProgress, TranscribeOptions,
};
use crate::{
    CancellationToken, DevicePreference, EngineError, EngineKind, TARGET_SAMPLE_RATE, Transcript,
    TranscriptSegment, WordTimestamp, segments_from_words,
};

/// Default OpenAI API base URL.
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// Default file size split limit (MiB) matching `cloud_backend.h`.
pub const DEFAULT_CLOUD_SPLIT_OVER_MB: f64 = 23.0;

/// Maximum vocabulary keywords sent to `gpt-transcribe` models.
pub const OPENAI_MAX_KEYWORDS: usize = 50;

/// Maximum characters per keyword phrase.
pub const MAX_PHRASE_CHARS: usize = 64;

/// Maximum characters in a Whisper-style vocabulary prompt.
pub const OPENAI_PROMPT_MAX_CHARS: usize = 600;

/// Readiness message returned when no API key is configured.
pub const NEEDS_API_KEY_MESSAGE: &str =
    "The selected API transcription engine needs a valid API key";

/// Wire response format requested from an OpenAI-compatible `/audio/transcriptions` endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudResponseFormat {
    #[default]
    Json,
    Text,
}

impl CloudResponseFormat {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Text => "text",
        }
    }
}

/// Connection and model configuration for an OpenAI-compatible transcription endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudEndpointConfig {
    pub name: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub timeout_s: f64,
    pub response_format: CloudResponseFormat,
    /// Optional explicit auto-detect language token required by certain compatible servers.
    pub auto_language: Option<String>,
    /// Cohere's clean transcript mode. False leaves its default verbatim mode intact.
    #[serde(default)]
    pub clean_transcript: bool,
}

impl Default for CloudEndpointConfig {
    fn default() -> Self {
        Self {
            name: "OpenAI".to_owned(),
            base_url: DEFAULT_OPENAI_BASE_URL.to_owned(),
            api_key: None,
            model: "gpt-4o-transcribe".to_owned(),
            timeout_s: 120.0,
            response_format: CloudResponseFormat::Json,
            auto_language: None,
            clean_transcript: true,
        }
    }
}

/// Optional recognition hints attached to a cloud transcription multipart request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudTranscriptionHints {
    pub keywords: Vec<String>,
    pub languages: Vec<String>,
    pub prompt: Option<String>,
    pub language: Option<String>,
}

impl CloudTranscriptionHints {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keywords.is_empty()
            && self.languages.is_empty()
            && self.prompt.is_none()
            && self.language.is_none()
    }
}

/// Default replacement OpenAI transcription model (`services/openai_retirement.py`).
pub const DEFAULT_OPENAI_TRANSCRIPTION_MODEL: &str = "gpt-transcribe";

/// Shutdown date (`YYYY, MM, DD`) for retiring OpenAI transcription models (`2027-02-26`).
pub const OPENAI_RETIREMENT_DATE: (i32, u32, u32) = (2027, 2, 26);

/// Maximum sanitized cloud error message length in characters before truncation.
const MAX_SANITIZED_ERROR_CHARS: usize = 500;

/// Returns `true` on or after the OpenAI model retirement date (`2027-02-26`, `A14-58`).
#[must_use]
pub const fn is_openai_model_retired(year: i32, month: u32, day: u32) -> bool {
    let (ry, rm, rd) = OPENAI_RETIREMENT_DATE;
    year > ry || (year == ry && (month > rm || (month == rm && day >= rd)))
}

/// Returns `true` when `model` is one of OpenAI's retiring transcription models (`A14-58`).
#[must_use]
pub fn is_retiring_openai_model(model: &str) -> bool {
    matches!(
        model.trim(),
        "gpt-4o-transcribe" | "gpt-4o-mini-transcribe" | "whisper-1"
    )
}

/// Returns `true` when a cloud API error indicates a missing/retired model (`status == 404` or
/// exact `code == "model_not_found"`, matching `services/openai_retirement.py::is_model_gone_error`).
#[must_use]
pub fn is_model_gone_error(status: Option<u16>, code: Option<&str>) -> bool {
    status == Some(404) || code == Some("model_not_found")
}

/// Returns `true` when `base_url` points at OpenAI's hosted API (or is empty).
#[must_use]
pub fn is_openai_endpoint(base_url: &str) -> bool {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return true;
    }
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, h)| h)
        .split(':')
        .next()
        .unwrap_or("");
    host.eq_ignore_ascii_case("api.openai.com")
}

/// Selects the OpenAI-compatible wire `response_format` for `(is_openai, model)`
/// (`transcriber/openai_backend.py::response_format`, `A14-56`).
///
/// OpenAI models other than `"gpt-transcribe"` request `"text"`; `"gpt-transcribe"` and all
/// non-OpenAI compatible endpoints request `"json"`.
#[must_use]
pub fn response_format_for_endpoint(is_openai: bool, model: &str) -> CloudResponseFormat {
    if is_openai && model != DEFAULT_OPENAI_TRANSCRIPTION_MODEL {
        CloudResponseFormat::Text
    } else {
        CloudResponseFormat::Json
    }
}

fn collapse_py_whitespace(phrase: &str) -> String {
    let mut out = String::new();
    let mut in_word = false;
    for ch in phrase.chars() {
        if crate::is_py_whitespace(ch) {
            in_word = false;
        } else {
            if !in_word && !out.is_empty() {
                out.push(' ');
            }
            out.push(ch);
            in_word = true;
        }
    }
    out
}

/// Normalizes a locale tag (e.g. `"de-DE"`, `"de_DE"`, `"sr-Latn-RS"`) into a lowercase primary
/// language code (`"de"`, `"sr"`). Returns `None` for empty, leading-separator, or `"auto"`.
#[must_use]
pub fn normalize_language_code(language: &str) -> Option<String> {
    let trimmed = crate::trim_py(language);
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    let primary = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or(trimmed)
        .trim_matches(crate::is_py_whitespace)
        .to_lowercase();
    if primary.is_empty() || primary == "auto" {
        None
    } else {
        Some(primary)
    }
}

/// Sanitizes vocabulary phrases into `gpt-transcribe` keywords (up to 50 items, whitespace
/// collapsed, dropping empty phrases or phrases exceeding [`MAX_PHRASE_CHARS`] code points),
/// matching `services/recognition_context.py::keywords`.
#[must_use]
pub fn build_keywords(phrases: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for phrase in phrases {
        if out.len() >= OPENAI_MAX_KEYWORDS {
            break;
        }
        let collapsed = collapse_py_whitespace(phrase);
        if collapsed.is_empty() || collapsed.chars().count() > MAX_PHRASE_CHARS {
            continue;
        }
        out.push(collapsed);
    }
    out
}

/// Builds a Whisper-style comma-separated vocabulary prompt capped at `max_chars` code points,
/// dropping empty phrases or phrases exceeding [`MAX_PHRASE_CHARS`] code points, matching
/// `services/recognition_context.py::vocabulary_prompt`.
#[must_use]
pub fn build_vocabulary_prompt(phrases: &[String], max_chars: usize) -> Option<String> {
    if max_chars < 2 {
        return None;
    }
    let mut joined = String::new();
    let mut joined_chars = 0usize;
    for phrase in phrases {
        let collapsed = collapse_py_whitespace(phrase);
        let len = collapsed.chars().count();
        if collapsed.is_empty() || len > MAX_PHRASE_CHARS {
            continue;
        }
        let sep_len = if joined.is_empty() { 0 } else { 2 };
        if joined_chars + sep_len + len + 1 > max_chars {
            break;
        }
        if !joined.is_empty() {
            joined.push_str(", ");
        }
        joined.push_str(&collapsed);
        joined_chars += sep_len + len;
    }
    if joined.is_empty() {
        None
    } else {
        joined.push('.');
        Some(joined)
    }
}

/// Selects OpenAI-compatible transcription hints for `(is_openai, model)`
/// (`transcriber/openai_backend.py::transcription_hints`, `A14-56`).
#[must_use]
pub fn build_transcription_hints_for_endpoint(
    is_openai: bool,
    model: &str,
    language: Option<&str>,
    phrases: &[String],
    auto_language: Option<&str>,
) -> CloudTranscriptionHints {
    let norm_lang = language.and_then(normalize_language_code);
    let is_openai_gpt_transcribe = is_openai && model == DEFAULT_OPENAI_TRANSCRIPTION_MODEL;

    if is_openai_gpt_transcribe {
        let keywords = build_keywords(phrases);
        let languages = norm_lang.into_iter().collect();
        CloudTranscriptionHints {
            keywords,
            languages,
            prompt: None,
            language: None,
        }
    } else {
        let prompt = build_vocabulary_prompt(phrases, OPENAI_PROMPT_MAX_CHARS);
        let lang = norm_lang.or_else(|| {
            auto_language
                .map(crate::trim_py)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        });
        CloudTranscriptionHints {
            keywords: Vec::new(),
            languages: Vec::new(),
            prompt,
            language: lang,
        }
    }
}

/// Selects appropriate OpenAI-compatible hints for `model` (assuming an OpenAI endpoint when
/// `model == "gpt-transcribe"`).
#[must_use]
pub fn build_transcription_hints(
    model: &str,
    language: Option<&str>,
    phrases: &[String],
    auto_language: Option<&str>,
) -> CloudTranscriptionHints {
    build_transcription_hints_for_endpoint(true, model, language, phrases, auto_language)
}

/// Serialized HTTP request produced by the cloud request builder and passed to [`CloudTransport`].
#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_s: f64,
}

impl HttpRequest {
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Raw HTTP response returned by a [`CloudTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    #[must_use]
    pub fn json(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: body.into(),
        }
    }

    #[must_use]
    pub fn text(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![(
                "Content-Type".to_owned(),
                "text/plain; charset=utf-8".to_owned(),
            )],
            body: body.into(),
        }
    }

    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Infers an audio MIME type from a filename extension.
#[must_use]
pub fn content_type_for_filename(filename: &str) -> &'static str {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("m4a") | Some("mp4") => "audio/mp4",
        Some("flac") => "audio/flac",
        Some("ogg" | "oga") => "audio/ogg",
        Some("webm") => "audio/webm",
        _ => "application/octet-stream",
    }
}

/// Encodes mono float32 PCM samples in `[-1.0, 1.0]` as a 16-bit PCM RIFF/WAVE buffer.
#[must_use]
pub fn encode_pcm16_wav(pcm: &[f32], sample_rate: u32) -> Vec<u8> {
    let num_channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let byte_rate: u32 = sample_rate * u32::from(num_channels) * u32::from(bits_per_sample) / 8;
    let block_align: u16 = num_channels * bits_per_sample / 8;
    let data_bytes: u32 = (pcm.len() * 2) as u32;
    let riff_size: u32 = 36 + data_bytes;

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&num_channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &sample in pcm {
        let clamped = sample.clamp(-1.0, 1.0);
        let scaled = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&scaled.to_le_bytes());
    }
    out
}

fn push_form_field(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(b"\"\r\n\r\n");
    body.extend_from_slice(value.as_bytes());
    body.extend_from_slice(b"\r\n");
}

fn sanitize_header_filename(filename: &str) -> String {
    filename
        .chars()
        .filter(|&c| c != '"' && c != '\r' && c != '\n')
        .collect()
}

fn sanitize_header_value(value: &str) -> String {
    value
        .chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect()
}

/// Sanitizes a cloud API error message so echoed API keys, bearer tokens, control characters,
/// or giant HTML error pages are never surfaced verbatim in UI status lines or logs.
#[must_use]
pub fn sanitize_cloud_error_message(raw: &str, api_key: Option<&str>) -> String {
    let mut text = raw.to_owned();
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        text = text.replace(key, "[redacted]");
    }
    // Redact any `Bearer <token>` sequences echoed back by upstream proxies.
    text = redact_bearer_tokens(&text);

    // Strip control characters and collapse runs of whitespace into single spaces.
    let mut collapsed = String::with_capacity(text.len().min(MAX_SANITIZED_ERROR_CHARS + 4));
    let mut prev_space = false;
    for ch in text.chars() {
        if ch.is_control() || crate::is_py_whitespace(ch) {
            if !collapsed.is_empty() && !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim_end();
    if trimmed.chars().count() > MAX_SANITIZED_ERROR_CHARS {
        let mut out: String = trimmed.chars().take(MAX_SANITIZED_ERROR_CHARS).collect();
        out.push_str("...");
        out
    } else {
        trimmed.to_owned()
    }
}

fn redact_bearer_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.to_ascii_lowercase().find("bearer ") {
        out.push_str(&rest[..pos]);
        out.push_str("Bearer [redacted]");
        let after_prefix = &rest[pos + "bearer ".len()..];
        let token_len = after_prefix
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']' | '}'))
            .unwrap_or(after_prefix.len());
        rest = &after_prefix[token_len..];
    }
    out.push_str(rest);
    out
}

/// Sample count limits for silence-aware cloud upload chunking (`services/audio_processor.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudChunkLimits {
    pub max_samples: usize,
    pub overlap_samples: usize,
}

/// Computes maximum PCM16 mono samples and clamped overlap samples for a cloud upload chunk
/// (`services/audio_processor.py::_chunk_limits`, `M2.4`).
#[must_use]
pub fn cloud_chunk_limits(
    sample_rate: u32,
    max_file_size_mb: f64,
    overlap_s: f64,
) -> CloudChunkLimits {
    let max_bytes = (max_file_size_mb * 1024.0 * 1024.0).floor();
    let payload_bytes = (max_bytes - 44.0).max(2.0);
    let max_samples = ((payload_bytes / 2.0).floor() as usize).max(1);
    let raw_overlap = if overlap_s > 0.0 {
        (overlap_s * f64::from(sample_rate)).floor() as usize
    } else {
        0
    };
    let overlap_samples = raw_overlap.min(max_samples / 4);
    CloudChunkLimits {
        max_samples,
        overlap_samples,
    }
}

/// Computes a centered moving average matching `numpy.convolve(x, ones(w) / w, mode="same")`
/// (`services/audio_processor.py::_moving_average`).
#[must_use]
pub fn moving_average(samples: &[f32], window: usize) -> Vec<f32> {
    if samples.is_empty() || window <= 1 {
        return samples.to_vec();
    }
    let n = samples.len();
    let left = (window - 1) / 2;
    let right = window - 1 - left;
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(0.0_f64);
    for &s in samples {
        let prev = *prefix.last().expect("non-empty prefix");
        prefix.push(prev + f64::from(s));
    }
    let inv_w = 1.0 / (window as f64);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let lo = i.saturating_sub(left);
        let hi = (i + right + 1).min(n);
        out.push(((prefix[hi] - prefix[lo]) * inv_w) as f32);
    }
    out
}

/// Combines chunk transcripts for split cloud uploads (`services/audio_processor.py::combine_transcriptions`).
#[must_use]
pub fn combine_transcriptions(parts: &[String]) -> String {
    crate::join_texts(parts)
}

/// Splits mono PCM audio into `(start, end)` sample ranges suitable for cloud uploads under
/// `max_file_size_mb`, searching backwards for quietest silence (`0.5 s` below `0.01` amplitude in
/// `0.1 s` steps at least `min_chunk_s` in) and prepending `overlap_s` to subsequent chunks
/// (`services/audio_processor.py` / `M2.4`).
#[must_use]
pub fn split_pcm_for_cloud_upload(
    pcm: &[f32],
    sample_rate: u32,
    max_file_size_mb: f64,
    overlap_s: f64,
    min_chunk_s: f64,
    silence_s: f64,
) -> Vec<(usize, usize)> {
    if pcm.is_empty() {
        return Vec::new();
    }
    let limits = cloud_chunk_limits(sample_rate, max_file_size_mb, overlap_s);
    if pcm.len() <= limits.max_samples {
        return vec![(0, pcm.len())];
    }

    let rate = sample_rate.max(1) as usize;
    let step = (rate / 10).max(1);
    let silence_samples = ((silence_s * rate as f64).round() as usize).max(1);
    let min_chunk_samples =
        ((min_chunk_s * rate as f64).round() as usize).min(limits.max_samples.saturating_sub(1));

    let abs_samples: Vec<f32> = pcm.iter().map(|&s| s.abs()).collect();
    let smooth = moving_average(&abs_samples, step);

    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < pcm.len() {
        let hard_end = (start + limits.max_samples).min(pcm.len());
        if hard_end == pcm.len() {
            chunks.push((start, hard_end));
            break;
        }
        let search_lo = (start + min_chunk_samples).min(hard_end);
        let cut = find_best_silence_cut(&smooth, search_lo, hard_end, silence_samples, step)
            .unwrap_or(hard_end);
        let end = cut.max(start + 1).min(hard_end);
        chunks.push((start, end));
        if end >= pcm.len() {
            break;
        }
        let next_start = end.saturating_sub(limits.overlap_samples);
        start = if next_start <= start { end } else { next_start };
    }
    chunks
}

fn find_best_silence_cut(
    smooth: &[f32],
    start: usize,
    end: usize,
    silence_samples: usize,
    step: usize,
) -> Option<usize> {
    if end <= start || end.saturating_sub(start) < silence_samples {
        return None;
    }
    const SILENCE_THRESHOLD: f32 = 0.01;
    let mut pos = end.saturating_sub(silence_samples);
    loop {
        let slice = &smooth[pos..pos + silence_samples];
        if slice.iter().all(|&v| v < SILENCE_THRESHOLD) {
            return Some(pos + silence_samples / 2);
        }
        if pos <= start {
            break;
        }
        pos = pos.saturating_sub(step).max(start);
        if pos == start {
            let slice = &smooth[pos..pos + silence_samples];
            if slice.iter().all(|&v| v < SILENCE_THRESHOLD) {
                return Some(pos + silence_samples / 2);
            }
            break;
        }
    }
    None
}

/// Builds an OpenAI-compatible `POST /audio/transcriptions` `multipart/form-data` request.
///
/// Field ordering matches the OpenAI SDK and `D:\coding\fiorivoce_cpp\src\speech\cloud_backend.cpp`:
/// `model`, `keywords[]`, `language`, `languages[]`, `prompt`, `response_format`, then `file`.
#[must_use]
pub fn build_openai_transcription_request(
    endpoint: &CloudEndpointConfig,
    audio_bytes: &[u8],
    filename: &str,
    content_type: &str,
    hints: &CloudTranscriptionHints,
    boundary: &str,
) -> HttpRequest {
    let base = endpoint.base_url.trim_end_matches('/');
    let url = format!("{base}/audio/transcriptions");

    let mut headers = Vec::new();
    if let Some(key) = endpoint.api_key.as_deref().filter(|k| !k.is_empty()) {
        headers.push(("Authorization".to_owned(), format!("Bearer {key}")));
    }
    headers.push(("Accept".to_owned(), "application/json".to_owned()));
    headers.push((
        "Content-Type".to_owned(),
        format!("multipart/form-data; boundary={boundary}"),
    ));

    let mut body = Vec::with_capacity(audio_bytes.len() + 512);
    push_form_field(&mut body, boundary, "model", &endpoint.model);

    for keyword in &hints.keywords {
        push_form_field(&mut body, boundary, "keywords[]", keyword);
    }
    if let Some(lang) = &hints.language {
        push_form_field(&mut body, boundary, "language", lang);
    }
    for lang in &hints.languages {
        push_form_field(&mut body, boundary, "languages[]", lang);
    }
    if let Some(prompt) = &hints.prompt {
        push_form_field(&mut body, boundary, "prompt", prompt);
    }
    push_form_field(
        &mut body,
        boundary,
        "response_format",
        endpoint.response_format.as_str(),
    );

    let safe_filename = sanitize_header_filename(filename);
    let safe_content_type = sanitize_header_value(content_type);
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"file\"; filename=\"");
    body.extend_from_slice(safe_filename.as_bytes());
    body.extend_from_slice(b"\"\r\nContent-Type: ");
    body.extend_from_slice(safe_content_type.as_bytes());
    body.extend_from_slice(b"\r\n\r\n");
    body.extend_from_slice(audio_bytes);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");

    HttpRequest {
        method: "POST".to_owned(),
        url,
        headers,
        body,
        timeout_s: endpoint.timeout_s,
    }
}

/// Parses an OpenAI-compatible `/audio/transcriptions` HTTP response into a [`Transcript`] or
/// a structured [`EngineError::CloudApi`] error.
pub fn parse_openai_transcription_response(
    response: &HttpResponse,
    response_format: CloudResponseFormat,
) -> Result<Transcript, EngineError> {
    parse_openai_transcription_response_with_redaction(response, response_format, None)
}

fn parse_openai_transcription_response_with_redaction(
    response: &HttpResponse,
    response_format: CloudResponseFormat,
    api_key: Option<&str>,
) -> Result<Transcript, EngineError> {
    let raw_body = String::from_utf8_lossy(&response.body);

    if !(200..300).contains(&response.status) {
        let trimmed = raw_body.trim();
        let (code, message) = parse_error_envelope(response.status, trimmed, api_key);
        return Err(EngineError::CloudApi {
            status: Some(response.status),
            code,
            message,
        });
    }

    if response_format == CloudResponseFormat::Text {
        let text = crate::trim_py(&raw_body).to_owned();
        let segments = segments_from_words(&text, &[], 0.0);
        return Ok(Transcript {
            text,
            words: Vec::new(),
            segments,
            audio_processed_s: 0.0,
        });
    }

    let content_type = response
        .header("Content-Type")
        .unwrap_or("*")
        .split(';')
        .next()
        .unwrap_or("*")
        .trim()
        .to_ascii_lowercase();

    if !content_type.ends_with("json") {
        // Non-JSON content types are still parsed if valid JSON; otherwise treated as raw text
        // matching `parse_transcription_reply` in `cloud_backend.cpp`.
        if let Ok(value) = serde_json::from_str::<Value>(&raw_body) {
            return transcript_from_json(&value);
        }
        let text = crate::trim_py(&raw_body).to_owned();
        let segments = segments_from_words(&text, &[], 0.0);
        return Ok(Transcript {
            text,
            words: Vec::new(),
            segments,
            audio_processed_s: 0.0,
        });
    }

    let value: Value = serde_json::from_str(&raw_body).map_err(|err| {
        EngineError::Inference(format!("Invalid JSON in transcription response: {err}"))
    })?;
    transcript_from_json(&value)
}

fn parse_error_envelope(
    status: u16,
    trimmed_body: &str,
    api_key: Option<&str>,
) -> (Option<String>, String) {
    if let Ok(value) = serde_json::from_str::<Value>(trimmed_body) {
        let err_obj = value.get("error").unwrap_or(&value);
        let code = err_obj
            .get("code")
            .and_then(Value::as_str)
            .or_else(|| err_obj.get("status").and_then(Value::as_str))
            .map(ToOwned::to_owned);
        let detail = err_obj
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| value.get("error").and_then(Value::as_str))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| value.to_string());
        let safe_detail = sanitize_cloud_error_message(&detail, api_key);
        return (code, format!("Error code: {status} - {safe_detail}"));
    }
    let message = if trimmed_body.is_empty() {
        format!("Error code: {status}")
    } else {
        sanitize_cloud_error_message(trimmed_body, api_key)
    };
    (None, message)
}

fn transcript_from_json(value: &Value) -> Result<Transcript, EngineError> {
    let Some(obj) = value.as_object() else {
        return Err(EngineError::Inference(
            "Transcription JSON response is not an object.".to_owned(),
        ));
    };
    let Some(text_val) = obj.get("text") else {
        return Err(EngineError::Inference(
            "Transcription JSON response is missing 'text'.".to_owned(),
        ));
    };
    let Some(raw_text) = text_val.as_str() else {
        return Err(EngineError::Inference(
            "Transcription JSON 'text' field is not a string.".to_owned(),
        ));
    };
    let text = raw_text.trim().to_owned();

    let words: Vec<WordTimestamp> = obj
        .get("words")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let word = item.get("word").or_else(|| item.get("text"))?.as_str()?;
                    let start_s = item.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                    let end_s = item.get("end").and_then(Value::as_f64).unwrap_or(start_s);
                    Some(WordTimestamp {
                        text: word.to_owned(),
                        start_s,
                        end_s,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let duration_s = obj.get("duration").and_then(Value::as_f64).unwrap_or(0.0);

    let segments: Vec<TranscriptSegment> = obj
        .get("segments")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let seg_text = item.get("text")?.as_str()?.trim();
                    if seg_text.is_empty() {
                        return None;
                    }
                    let start_s = item.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                    let end_s = item.get("end").and_then(Value::as_f64).unwrap_or(start_s);
                    Some(TranscriptSegment {
                        text: seg_text.to_owned(),
                        start_s,
                        end_s,
                    })
                })
                .collect()
        })
        .filter(|segs: &Vec<TranscriptSegment>| !segs.is_empty())
        .unwrap_or_else(|| segments_from_words(&text, &words, duration_s));

    Ok(Transcript {
        text,
        words,
        segments,
        audio_processed_s: duration_s,
    })
}

/// Wire protocol spoken by a cloud speech endpoint (`ow-core/src/catalog.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudSpeechProtocol {
    #[default]
    OpenAi,
    AssemblyAiDictation,
    Cohere,
    Gemini,
    Responses,
    GeminiTranscribe,
}

impl CloudSpeechProtocol {
    /// Parses a catalog protocol string (`"openai"`, `"assemblyai_dictation"`, `"cohere"`,
    /// `"gemini"`).
    #[must_use]
    pub fn from_protocol_str(protocol: &str) -> Option<Self> {
        match protocol.trim().to_ascii_lowercase().as_str() {
            "openai" => Some(Self::OpenAi),
            "assemblyai_dictation" | "assemblyai" => Some(Self::AssemblyAiDictation),
            "cohere" => Some(Self::Cohere),
            "gemini" | "google" => Some(Self::Gemini),
            "responses" => Some(Self::Responses),
            "gemini_transcribe" => Some(Self::GeminiTranscribe),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::AssemblyAiDictation => "assemblyai_dictation",
            Self::Cohere => "cohere",
            Self::Gemini => "gemini",
            Self::Responses => "responses",
            Self::GeminiTranscribe => "gemini_transcribe",
        }
    }

    /// A model name on an OpenAI-compatible server must never change its protocol.
    #[must_use]
    pub fn for_destination(id: &str, model: &str) -> Self {
        match (id, model) {
            ("openai", "gpt-6.3-astra") => Self::Responses,
            ("assemblyai", _) => Self::AssemblyAiDictation,
            ("cohere", _) => Self::Cohere,
            ("gemini", "gemini-transcribe-1") => Self::GeminiTranscribe,
            ("gemini", _) => Self::Gemini,
            _ => Self::OpenAi,
        }
    }

    fn inline_audio(self) -> bool {
        matches!(
            self,
            Self::Responses | Self::Gemini | Self::GeminiTranscribe
        )
    }

    /// Inline requests carry a 16-bit mono WAV inside JSON. Python limits
    /// these to five minutes and avoids transcribing an overlap twice.
    fn upload_limits(self, sample_rate: u32) -> (f64, f64) {
        if self.inline_audio() {
            let wav_bytes = 300.0 * f64::from(sample_rate) * 2.0 + 44.0;
            (wav_bytes / (1024.0 * 1024.0), 0.0)
        } else {
            (DEFAULT_CLOUD_SPLIT_OVER_MB, 2.0)
        }
    }
}

/// Infers a [`CloudSpeechProtocol`] from endpoint URL, provider name, or model name.
#[must_use]
pub fn detect_cloud_protocol(base_url: &str, name: &str, model: &str) -> CloudSpeechProtocol {
    if is_openai_endpoint(base_url) && model == "gpt-6.3-astra" {
        return CloudSpeechProtocol::Responses;
    }
    let url_lower = base_url.to_ascii_lowercase();
    let name_lower = name.to_ascii_lowercase();
    let model_lower = model.to_ascii_lowercase();

    if url_lower.contains("assemblyai.com") || name_lower.contains("assemblyai") {
        return CloudSpeechProtocol::AssemblyAiDictation;
    }
    if url_lower.contains("cohere.com")
        || name_lower.contains("cohere")
        || model_lower.starts_with("cohere-transcribe")
    {
        return CloudSpeechProtocol::Cohere;
    }
    if url_lower.contains("generativelanguage.googleapis.com")
        || name_lower.contains("gemini")
        || model_lower.starts_with("gemini-")
    {
        return CloudSpeechProtocol::for_destination("gemini", model);
    }
    CloudSpeechProtocol::OpenAi
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Builds an AssemblyAI Dictation API (`POST {base}/transcribe`) multipart request.
///
/// Uses raw `Authorization: <api_key>` header (per AssemblyAI auth spec), sends `mode`
/// (`"cleaned"` or `"verbatim"`), optional `language_code` and `keyterms_prompt` hints,
/// and the uploaded audio file.
#[must_use]
pub fn build_assemblyai_dictation_request(
    endpoint: &CloudEndpointConfig,
    audio_bytes: &[u8],
    filename: &str,
    content_type: &str,
    hints: &CloudTranscriptionHints,
    boundary: &str,
) -> HttpRequest {
    let base = endpoint.base_url.trim_end_matches('/');
    let url = if base.ends_with("/transcribe") {
        base.to_owned()
    } else {
        format!("{base}/transcribe")
    };

    let mut headers = Vec::new();
    if let Some(key) = endpoint.api_key.as_deref().filter(|k| !k.is_empty()) {
        headers.push(("Authorization".to_owned(), key.to_owned()));
    }
    headers.push(("Accept".to_owned(), "application/json".to_owned()));
    headers.push((
        "Content-Type".to_owned(),
        format!("multipart/form-data; boundary={boundary}"),
    ));

    let mode = if endpoint.model.trim().eq_ignore_ascii_case("verbatim") {
        "verbatim"
    } else {
        "cleaned"
    };

    let mut body = Vec::with_capacity(audio_bytes.len() + 512);
    push_form_field(&mut body, boundary, "mode", mode);
    if let Some(lang) = hints
        .language
        .as_deref()
        .or_else(|| hints.languages.first().map(String::as_str))
    {
        push_form_field(&mut body, boundary, "language_code", lang);
    }
    if !hints.keywords.is_empty() {
        let joined = hints.keywords.join(", ");
        push_form_field(&mut body, boundary, "keyterms_prompt", &joined);
    } else if let Some(prompt) = &hints.prompt {
        push_form_field(&mut body, boundary, "keyterms_prompt", prompt);
    }

    let safe_filename = sanitize_header_filename(filename);
    let safe_content_type = sanitize_header_value(content_type);
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"file\"; filename=\"");
    body.extend_from_slice(safe_filename.as_bytes());
    body.extend_from_slice(b"\"\r\nContent-Type: ");
    body.extend_from_slice(safe_content_type.as_bytes());
    body.extend_from_slice(b"\r\n\r\n");
    body.extend_from_slice(audio_bytes);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");

    HttpRequest {
        method: "POST".to_owned(),
        url,
        headers,
        body,
        timeout_s: endpoint.timeout_s,
    }
}

/// Parses an AssemblyAI Dictation API response (`cleaned_text` / `verbatim_text` / `text`).
pub fn parse_assemblyai_dictation_response(
    response: &HttpResponse,
    model: &str,
    api_key: Option<&str>,
) -> Result<Transcript, EngineError> {
    let raw_body = String::from_utf8_lossy(&response.body);
    if !(200..300).contains(&response.status) {
        let (code, message) = parse_error_envelope(response.status, raw_body.trim(), api_key);
        return Err(EngineError::CloudApi {
            status: Some(response.status),
            code,
            message,
        });
    }
    let value: Value = serde_json::from_str(&raw_body).map_err(|err| {
        EngineError::Inference(format!(
            "Invalid JSON in AssemblyAI transcription response: {err}"
        ))
    })?;
    let Some(obj) = value.as_object() else {
        return Err(EngineError::Inference(
            "AssemblyAI transcription JSON response is not an object.".to_owned(),
        ));
    };
    let prefer_verbatim = model.trim().eq_ignore_ascii_case("verbatim");
    let raw_text = if prefer_verbatim {
        obj.get("verbatim_text")
            .or_else(|| obj.get("text"))
            .or_else(|| obj.get("cleaned_text"))
    } else {
        obj.get("cleaned_text")
            .or_else(|| obj.get("text"))
            .or_else(|| obj.get("verbatim_text"))
    }
    .and_then(Value::as_str)
    .ok_or_else(|| {
        EngineError::Inference(
            "AssemblyAI transcription JSON response is missing transcript text.".to_owned(),
        )
    })?;
    let text = raw_text.trim().to_owned();
    let duration_s = obj
        .get("audio_duration")
        .or_else(|| obj.get("duration"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let words: Vec<WordTimestamp> = obj
        .get("words")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let word = item.get("text").or_else(|| item.get("word"))?.as_str()?;
                    let start_raw = item.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                    let end_raw = item.get("end").and_then(Value::as_f64).unwrap_or(start_raw);
                    // AssemblyAI word timings are milliseconds when integer-like >= 10 and duration is smaller.
                    let (start_s, end_s) = if obj.get("audio_duration").is_some()
                        && (end_raw > duration_s.max(1.0) * 10.0)
                    {
                        (start_raw / 1000.0, end_raw / 1000.0)
                    } else {
                        (start_raw, end_raw)
                    };
                    Some(WordTimestamp {
                        text: word.to_owned(),
                        start_s,
                        end_s,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let segments = segments_from_words(&text, &words, duration_s);
    Ok(Transcript {
        text,
        words,
        segments,
        audio_processed_s: duration_s,
    })
}

/// Builds a Cohere Transcribe (`POST {base}/audio/transcriptions`) multipart request.
#[must_use]
pub fn build_cohere_transcription_request(
    endpoint: &CloudEndpointConfig,
    audio_bytes: &[u8],
    filename: &str,
    content_type: &str,
    hints: &CloudTranscriptionHints,
    boundary: &str,
) -> HttpRequest {
    let base = endpoint.base_url.trim_end_matches('/');
    let url = format!("{base}/audio/transcriptions");

    let mut headers = Vec::new();
    if let Some(key) = endpoint.api_key.as_deref().filter(|k| !k.is_empty()) {
        headers.push(("Authorization".to_owned(), format!("Bearer {key}")));
    }
    headers.push(("Accept".to_owned(), "application/json".to_owned()));
    headers.push((
        "Content-Type".to_owned(),
        format!("multipart/form-data; boundary={boundary}"),
    ));

    let mut body = Vec::with_capacity(audio_bytes.len() + 512);
    push_form_field(&mut body, boundary, "model", &endpoint.model);
    // Cohere requires a language from its 14-language set, or "auto".
    // Neither the language nor the requested style is a droppable vocabulary hint.
    let language = hints
        .language
        .as_deref()
        .or_else(|| hints.languages.first().map(String::as_str))
        .and_then(normalize_language_code)
        .filter(|code| {
            ow_core::catalog::accepted_languages("cohere_transcribe", None).contains(&code.as_str())
        });
    push_form_field(
        &mut body,
        boundary,
        "language",
        language.as_deref().unwrap_or("auto"),
    );
    if endpoint.clean_transcript {
        push_form_field(&mut body, boundary, "transcript_mode", "clean");
    }

    let safe_filename = sanitize_header_filename(filename);
    let safe_content_type = sanitize_header_value(content_type);
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"file\"; filename=\"");
    body.extend_from_slice(safe_filename.as_bytes());
    body.extend_from_slice(b"\"\r\nContent-Type: ");
    body.extend_from_slice(safe_content_type.as_bytes());
    body.extend_from_slice(b"\r\n\r\n");
    body.extend_from_slice(audio_bytes);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");

    HttpRequest {
        method: "POST".to_owned(),
        url,
        headers,
        body,
        timeout_s: endpoint.timeout_s,
    }
}

/// Parses a Cohere `/audio/transcriptions` JSON response (`text` or `transcript`).
pub fn parse_cohere_transcription_response(
    response: &HttpResponse,
    api_key: Option<&str>,
) -> Result<Transcript, EngineError> {
    // The provider may include part of the rejected key in its error body.
    if matches!(response.status, 401 | 403) {
        return Err(EngineError::CloudApi {
            status: Some(response.status),
            code: None,
            message: format!("Cohere rejected the API key (HTTP {}).", response.status),
        });
    }
    let raw_body = String::from_utf8_lossy(&response.body);
    if !(200..300).contains(&response.status) {
        let (code, message) = parse_error_envelope(response.status, raw_body.trim(), api_key);
        return Err(EngineError::CloudApi {
            status: Some(response.status),
            code,
            message,
        });
    }
    let value: Value = serde_json::from_str(&raw_body).map_err(|err| {
        EngineError::Inference(format!(
            "Invalid JSON in Cohere transcription response: {err}"
        ))
    })?;
    if value.get("text").is_some() {
        return transcript_from_json(&value);
    }
    let text = value
        .get("transcript")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            EngineError::Inference(
                "Cohere transcription JSON response is missing 'text' or 'transcript'.".to_owned(),
            )
        })?
        .trim()
        .to_owned();
    let duration_s = value.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    let segments = segments_from_words(&text, &[], duration_s);
    Ok(Transcript {
        text,
        words: Vec::new(),
        segments,
        audio_processed_s: duration_s,
    })
}

/// Builds a Google Gemini (`POST {base}/models/{model}:generateContent`) JSON request with
/// base64-encoded `inline_data` audio and `x-goog-api-key` header auth.
#[must_use]
pub fn build_gemini_transcription_request(
    endpoint: &CloudEndpointConfig,
    audio_bytes: &[u8],
    content_type: &str,
    hints: &CloudTranscriptionHints,
) -> HttpRequest {
    inline_audio::request(
        CloudSpeechProtocol::Gemini,
        endpoint,
        audio_bytes,
        content_type,
        hints,
    )
}

pub fn parse_gemini_transcription_response(
    response: &HttpResponse,
    _api_key: Option<&str>,
) -> Result<Transcript, EngineError> {
    inline_audio::parse(CloudSpeechProtocol::Gemini, response)
}

/// Dispatches request building for any supported [`CloudSpeechProtocol`].
#[must_use]
pub fn build_cloud_transcription_request(
    protocol: CloudSpeechProtocol,
    endpoint: &CloudEndpointConfig,
    audio_bytes: &[u8],
    filename: &str,
    content_type: &str,
    hints: &CloudTranscriptionHints,
    boundary: &str,
) -> HttpRequest {
    match protocol {
        CloudSpeechProtocol::OpenAi => build_openai_transcription_request(
            endpoint,
            audio_bytes,
            filename,
            content_type,
            hints,
            boundary,
        ),
        CloudSpeechProtocol::AssemblyAiDictation => build_assemblyai_dictation_request(
            endpoint,
            audio_bytes,
            filename,
            content_type,
            hints,
            boundary,
        ),
        CloudSpeechProtocol::Cohere => build_cohere_transcription_request(
            endpoint,
            audio_bytes,
            filename,
            content_type,
            hints,
            boundary,
        ),
        CloudSpeechProtocol::Gemini => {
            build_gemini_transcription_request(endpoint, audio_bytes, content_type, hints)
        }
        CloudSpeechProtocol::Responses | CloudSpeechProtocol::GeminiTranscribe => {
            inline_audio::request(protocol, endpoint, audio_bytes, content_type, hints)
        }
    }
}

/// Dispatches response parsing for any supported [`CloudSpeechProtocol`].
pub fn parse_cloud_transcription_response(
    protocol: CloudSpeechProtocol,
    response: &HttpResponse,
    response_format: CloudResponseFormat,
    model: &str,
    api_key: Option<&str>,
) -> Result<Transcript, EngineError> {
    match protocol {
        CloudSpeechProtocol::OpenAi => {
            parse_openai_transcription_response_with_redaction(response, response_format, api_key)
        }
        CloudSpeechProtocol::AssemblyAiDictation => {
            parse_assemblyai_dictation_response(response, model, api_key)
        }
        CloudSpeechProtocol::Cohere => parse_cohere_transcription_response(response, api_key),
        CloudSpeechProtocol::Gemini => parse_gemini_transcription_response(response, api_key),
        CloudSpeechProtocol::Responses | CloudSpeechProtocol::GeminiTranscribe => {
            inline_audio::parse(protocol, response)
        }
    }
}

/// Abstract HTTP transport used by [`OpenAiCompatibleBackend`] so all cloud request/response
/// behavior can be tested deterministically without live network calls.
pub trait CloudTransport: Send + Sync {
    fn send(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, EngineError>;
}

/// Check speech-only hosted keys without sending a recording. Only fixed
/// provider routes may receive these credentials, and response bodies can
/// contain an echoed key so callers only get a status-derived message.
pub fn verify_hosted_speech_key(
    provider: &str,
    key: &str,
    transport: &impl CloudTransport,
) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Save an API key first.".into());
    }
    let (method, url, authorization) = match provider {
        "assemblyai" => (
            "POST",
            "https://dictation.assemblyai.com/v1/transcribe",
            key.to_owned(),
        ),
        "cohere" => (
            "GET",
            "https://api.cohere.com/v1/models?page_size=1",
            format!("Bearer {key}"),
        ),
        _ => return Err("Unsupported speech key verification service.".into()),
    };
    let response = transport
        .send(
            &HttpRequest {
                method: method.into(),
                url: url.into(),
                headers: vec![("Authorization".into(), authorization)],
                timeout_s: 5.0,
                body: Vec::new(),
            },
            &CancellationToken::none(),
        )
        .map_err(|_| "Could not reach the speech service.".to_owned())?;
    match response.status {
        200 => Ok(()),
        // AssemblyAI authenticates before validating the empty audio payload.
        400 | 415 | 422 if provider == "assemblyai" => Ok(()),
        401 => Err("The speech service rejected the key (HTTP 401).".into()),
        403 => Err("The speech service denied access (HTTP 403).".into()),
        status => Err(format!("The speech service returned HTTP {status}.")),
    }
}

/// Query the catalog of the explicitly selected self-hosted speech service.
/// Its model endpoint shares the same origin and credential as transcription.
pub fn list_server_models(
    endpoint: &ow_core::speech_endpoints::SpeechEndpoint,
    api_key: Option<&str>,
    transport: &impl CloudTransport,
) -> Result<Vec<String>, String> {
    use ow_core::speech_endpoints::{is_speech_model, valid_server_url};
    let Some(path) = endpoint
        .models_path
        .as_deref()
        .filter(|_| endpoint.configurable)
    else {
        return Err("This speech service does not offer model discovery.".into());
    };
    let url = valid_server_url(endpoint.base_url.as_deref().unwrap_or_default())?;
    let mut headers = Vec::new();
    if !endpoint.api_key_env.is_empty() {
        let key = api_key
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| format!("Set {} before listing models.", endpoint.api_key_env))?;
        headers.push(("Authorization".into(), format!("Bearer {key}")));
    }
    let response = transport
        .send(
            &HttpRequest {
                method: "GET".into(),
                url: format!("{url}{path}"),
                headers,
                timeout_s: 5.0,
                body: Vec::new(),
            },
            &CancellationToken::none(),
        )
        .map_err(|_| "Could not reach the speech server.".to_owned())?;
    if response.status == 404 {
        return Ok(Vec::new());
    }
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "Could not list speech models (HTTP {}).",
            response.status
        ));
    }
    let body: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|_| "The speech server returned an invalid model list.".to_owned())?;
    let mut ids = body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| is_speech_model(item))
        .filter_map(|item| item["id"].as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Cloud-specific transcription interface supporting direct encoded audio uploads.
pub trait CloudTranscriptionBackend: SpeechBackend {
    fn endpoint_config(&self) -> CloudEndpointConfig;

    fn is_configured(&self) -> bool;

    fn transcribe_audio_bytes(
        &self,
        audio_bytes: &[u8],
        filename: &str,
        options: &TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError>;
}

/// Cloud transcription backend supporting OpenAI-compatible servers as well as AssemblyAI
/// Dictation, Cohere Transcribe, and Google Gemini speech protocols.
pub struct OpenAiCompatibleBackend<T: CloudTransport> {
    transport: T,
    key_optional: bool,
    config: Mutex<CloudEndpointConfig>,
    protocol: Mutex<Option<CloudSpeechProtocol>>,
    boundary: String,
}

impl<T: CloudTransport> OpenAiCompatibleBackend<T> {
    #[must_use]
    pub fn new(transport: T, config: CloudEndpointConfig) -> Self {
        Self {
            transport,
            key_optional: false,
            config: Mutex::new(config),
            protocol: Mutex::new(None),
            boundary: "----OpenWhisperFormBoundary7MA4YWxkTrZu0gW".to_owned(),
        }
    }

    #[must_use]
    pub fn with_optional_key(mut self, optional: bool) -> Self {
        self.key_optional = optional;
        self
    }

    /// Overrides the wire protocol instead of auto-detecting from `CloudEndpointConfig`.
    #[must_use]
    pub fn with_protocol(self, protocol: CloudSpeechProtocol) -> Self {
        *self
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(protocol);
        self
    }

    /// Updates the explicit wire protocol override (`None` restores auto-detection).
    pub fn set_protocol(&self, protocol: Option<CloudSpeechProtocol>) {
        *self
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = protocol;
    }

    /// Returns the active [`CloudSpeechProtocol`] (explicit override or detected from config).
    #[must_use]
    pub fn protocol(&self) -> CloudSpeechProtocol {
        if let Some(explicit) = *self
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return explicit;
        }
        let cfg = self.endpoint_config();
        detect_cloud_protocol(&cfg.base_url, &cfg.name, &cfg.model)
    }

    /// Overrides the multipart boundary (useful for deterministic snapshot tests).
    #[must_use]
    pub fn with_boundary(mut self, boundary: impl Into<String>) -> Self {
        self.boundary = boundary.into();
        self
    }

    /// Updates endpoint settings (e.g. after saving a new API key or model).
    pub fn set_endpoint_config(&self, config: CloudEndpointConfig) {
        *self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
    }

    /// Gives access to the underlying transport (primarily for test inspection).
    #[must_use]
    pub fn transport(&self) -> &T {
        &self.transport
    }

    fn resolved_protocol(&self, cfg: &CloudEndpointConfig) -> CloudSpeechProtocol {
        if let Some(explicit) = *self
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            explicit
        } else {
            detect_cloud_protocol(&cfg.base_url, &cfg.name, &cfg.model)
        }
    }

    fn send_with_hints(
        &self,
        cfg: &CloudEndpointConfig,
        audio_bytes: &[u8],
        filename: &str,
        hints: &CloudTranscriptionHints,
        cancel: &CancellationToken,
    ) -> Result<Transcript, EngineError> {
        cancel.check()?;
        let protocol = self.resolved_protocol(cfg);
        let content_type = content_type_for_filename(filename);
        let request = build_cloud_transcription_request(
            protocol,
            cfg,
            audio_bytes,
            filename,
            content_type,
            hints,
            &self.boundary,
        );
        let response = self.transport.send(&request, cancel)?;
        cancel.check()?;
        parse_cloud_transcription_response(
            protocol,
            &response,
            cfg.response_format,
            &cfg.model,
            cfg.api_key.as_deref(),
        )
    }

    fn send_with_hint_fallback(
        &self,
        cfg: &CloudEndpointConfig,
        audio_bytes: &[u8],
        filename: &str,
        hints: &CloudTranscriptionHints,
        cancel: &CancellationToken,
    ) -> Result<Transcript, EngineError> {
        match self.send_with_hints(cfg, audio_bytes, filename, hints, cancel) {
            Ok(transcript) => Ok(transcript),
            Err(err)
                if !hints.is_empty()
                    && self.resolved_protocol(cfg) != CloudSpeechProtocol::Cohere
                    && !is_model_gone_engine_error(&err)
                    && matches!(
                        err,
                        EngineError::CloudApi {
                            status: Some(400 | 422),
                            ..
                        }
                    ) =>
            {
                // Matches `cloud_backend.cpp`: hints must never cost a dictation — retry once
                // without hints when a compatible server rejects them with HTTP 400 or 422.
                self.send_with_hints(
                    cfg,
                    audio_bytes,
                    filename,
                    &CloudTranscriptionHints::default(),
                    cancel,
                )
            }
            Err(err) => Err(err),
        }
    }
}

fn is_model_gone_engine_error(err: &EngineError) -> bool {
    match err {
        EngineError::CloudApi { status, code, .. } => is_model_gone_error(*status, code.as_deref()),
        _ => false,
    }
}

impl<T: CloudTransport> CloudTranscriptionBackend for OpenAiCompatibleBackend<T> {
    fn endpoint_config(&self) -> CloudEndpointConfig {
        self.config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn is_configured(&self) -> bool {
        self.endpoint_config()
            .api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
    }

    fn transcribe_audio_bytes(
        &self,
        audio_bytes: &[u8],
        filename: &str,
        options: &TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        options.cancel.check()?;
        let cfg = self.endpoint_config();
        if !self.key_optional && cfg.api_key.as_deref().is_none_or(|k| k.trim().is_empty()) {
            return Err(EngineError::NotLoaded(NEEDS_API_KEY_MESSAGE.to_owned()));
        }

        if let Some(cb) = &progress_cb {
            cb(ProgressUpdate {
                message: format!("Uploading audio to {}...", cfg.name),
                fraction: Some(0.1),
                transcribing: true,
                split: None,
            });
        }

        let is_openai = is_openai_endpoint(&cfg.base_url);
        let mut hints = build_transcription_hints_for_endpoint(
            is_openai,
            &cfg.model,
            options.language.as_deref(),
            &options.phrases,
            cfg.auto_language.as_deref(),
        );
        if self.resolved_protocol(&cfg).inline_audio() {
            hints.keywords = build_keywords(&options.phrases);
            hints.prompt = None;
        }

        let result = match self.send_with_hint_fallback(
            &cfg,
            audio_bytes,
            filename,
            &hints,
            &options.cancel,
        ) {
            Ok(transcript) => Ok(transcript),
            Err(err)
                if is_openai
                    && is_retiring_openai_model(&cfg.model)
                    && is_model_gone_engine_error(&err) =>
            {
                // `A14-56` / `services/openai_retirement.py`: if a retiring OpenAI model returns
                // 404 or `model_not_found`, retry once with `gpt-transcribe` and its own hints.
                let mut fallback_cfg = cfg.clone();
                fallback_cfg.model = DEFAULT_OPENAI_TRANSCRIPTION_MODEL.to_owned();
                fallback_cfg.response_format =
                    response_format_for_endpoint(true, DEFAULT_OPENAI_TRANSCRIPTION_MODEL);
                let fallback_hints = build_transcription_hints_for_endpoint(
                    true,
                    &fallback_cfg.model,
                    options.language.as_deref(),
                    &options.phrases,
                    fallback_cfg.auto_language.as_deref(),
                );
                self.send_with_hint_fallback(
                    &fallback_cfg,
                    audio_bytes,
                    filename,
                    &fallback_hints,
                    &options.cancel,
                )
            }
            Err(err) => Err(err),
        };

        if result.is_ok()
            && let Some(cb) = &progress_cb
        {
            cb(ProgressUpdate {
                message: "Transcription complete".to_owned(),
                fraction: Some(1.0),
                transcribing: false,
                split: None,
            });
        }

        result
    }
}

impl<T: CloudTransport> SpeechBackend for OpenAiCompatibleBackend<T> {
    fn load_model(&self, config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        {
            let mut cfg = self
                .config
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !config.model_key.is_empty() {
                cfg.model = config.model_key;
            }
        }
        Ok(self.runtime_info())
    }

    fn transcribe(
        &self,
        pcm_16k: &[f32],
        options: &TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        options.cancel.check()?;
        let (limit_mb, overlap_s) = self.protocol().upload_limits(TARGET_SAMPLE_RATE);
        let limits = cloud_chunk_limits(TARGET_SAMPLE_RATE, limit_mb, overlap_s);
        if pcm_16k.len() <= limits.max_samples {
            let wav = encode_pcm16_wav(pcm_16k, TARGET_SAMPLE_RATE);
            let mut transcript =
                self.transcribe_audio_bytes(&wav, "dictation.wav", options, progress_cb)?;
            if transcript.audio_processed_s == 0.0 {
                transcript.audio_processed_s = pcm_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE);
            }
            return Ok(transcript);
        }

        let size_mb = (pcm_16k.len() as f64 * 2.0 + 44.0) / (1024.0 * 1024.0);
        if let Some(cb) = &progress_cb {
            cb(ProgressUpdate {
                message: format!("Splitting large file ({size_mb:.1} MB)..."),
                fraction: Some(0.0),
                transcribing: false,
                split: Some(SplitProgress {
                    size_mb,
                    chunks: None,
                }),
            });
            options.cancel.check()?;
        }
        let chunks =
            split_pcm_for_cloud_upload(pcm_16k, TARGET_SAMPLE_RATE, limit_mb, overlap_s, 30.0, 0.5);
        let total_chunks = chunks.len();
        let split = Some(SplitProgress {
            size_mb,
            chunks: Some(total_chunks),
        });
        if let Some(cb) = &progress_cb {
            cb(ProgressUpdate {
                message: format!("Transcribing {total_chunks} chunks..."),
                fraction: Some(0.0),
                transcribing: true,
                split,
            });
        }

        let mut texts = Vec::with_capacity(total_chunks);
        let mut all_words = Vec::new();
        let mut all_segments = Vec::new();
        for (idx, (start, end)) in chunks.into_iter().enumerate() {
            options.cancel.check()?;
            let wav = encode_pcm16_wav(&pcm_16k[start..end], TARGET_SAMPLE_RATE);
            let filename = format!("chunk_{idx}.wav");
            let piece = self.transcribe_audio_bytes(&wav, &filename, options, None)?;
            let shift_s = start as f64 / f64::from(TARGET_SAMPLE_RATE);
            texts.push(piece.text);
            for mut w in piece.words {
                w.start_s += shift_s;
                w.end_s += shift_s;
                all_words.push(w);
            }
            for mut s in piece.segments {
                s.start_s += shift_s;
                s.end_s += shift_s;
                all_segments.push(s);
            }
            if let Some(cb) = &progress_cb {
                cb(ProgressUpdate {
                    message: format!("Transcribing {total_chunks} chunks..."),
                    fraction: Some((idx + 1) as f32 / total_chunks as f32),
                    transcribing: idx + 1 < total_chunks,
                    split,
                });
            }
        }

        let text = combine_transcriptions(&texts);
        let duration_s = pcm_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE);
        let segments = if all_segments.is_empty() {
            segments_from_words(&text, &all_words, duration_s)
        } else {
            all_segments
        };
        Ok(Transcript {
            text,
            words: all_words,
            segments,
            audio_processed_s: duration_s,
        })
    }

    fn unload(&self) -> Result<(), EngineError> {
        Ok(())
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            windows: false,
            live_preview: false,
            accepts_files: true,
            native_streaming: false,
            max_window_s: 0.0,
            recognition_support: RecognitionSupport::Model,
            languages: vec!["auto".to_owned()],
            split_over_mb: Some(self.protocol().upload_limits(TARGET_SAMPLE_RATE).0),
        }
    }

    fn runtime_info(&self) -> RuntimeInfo {
        let cfg = self.endpoint_config();
        let configured =
            self.key_optional || cfg.api_key.as_deref().is_some_and(|k| !k.trim().is_empty());
        let label = format!("{} ({})", cfg.name, cfg.model);
        RuntimeInfo {
            backend_id: "api".to_owned(),
            engine: EngineKind::Cloud,
            state: if configured {
                ReadyState::Ready
            } else {
                ReadyState::NeedsKey
            },
            model_key: Some(cfg.model),
            model_label: Some(label.clone()),
            requested_device: DevicePreference::Auto,
            active_device: None,
            device_info: if configured {
                label
            } else {
                NEEDS_API_KEY_MESSAGE.to_owned()
            },
            cpu_fallback_note: None,
            runtime_version: None,
            generation: 1,
        }
    }
}

/// Production blocking HTTP transport backed by `reqwest::blocking::Client`.
///
/// Shared directly by `ow-cli` and `src-tauri` for cloud speech uploads.
#[derive(Clone, Debug)]
pub struct ReqwestCloudTransport {
    client: reqwest::blocking::Client,
}

impl ReqwestCloudTransport {
    /// Builds a transport with a default pooled `reqwest::blocking::Client`.
    pub fn new() -> Result<Self, EngineError> {
        let client = reqwest::blocking::Client::builder()
            .user_agent("OpenWhisper/1.0")
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| EngineError::CloudApi {
                status: None,
                code: None,
                message: format!("Failed to initialize HTTP client: {err}"),
            })?;
        Ok(Self { client })
    }

    /// Wraps an existing `reqwest::blocking::Client`.
    #[must_use]
    pub fn with_client(client: reqwest::blocking::Client) -> Self {
        Self { client }
    }

    #[must_use]
    pub fn client(&self) -> &reqwest::blocking::Client {
        &self.client
    }
}

impl Default for ReqwestCloudTransport {
    fn default() -> Self {
        Self::new().unwrap_or_else(|_| Self {
            client: reqwest::blocking::Client::new(),
        })
    }
}

/// Changing a speech route can run on an async runtime. Only create the
/// blocking HTTP pool on the speech worker that sends the first request.
#[derive(Default)]
pub struct DeferredCloudTransport(std::sync::OnceLock<ReqwestCloudTransport>);

impl CloudTransport for DeferredCloudTransport {
    fn send(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, EngineError> {
        cancel.check()?;
        if self.0.get().is_none() {
            let _ = self.0.set(ReqwestCloudTransport::new()?);
        }
        self.0
            .get()
            .expect("initialized transport")
            .send(request, cancel)
    }
}

impl CloudTransport for ReqwestCloudTransport {
    fn send(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, EngineError> {
        cancel.check()?;
        let method = reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|err| {
            EngineError::InvalidInput(format!("Invalid HTTP method '{}': {err}", request.method))
        })?;
        let timeout_s = if request.timeout_s.is_finite() && request.timeout_s > 0.0 {
            request.timeout_s
        } else {
            120.0
        };

        let mut builder = self
            .client
            .request(method, &request.url)
            .timeout(std::time::Duration::from_secs_f64(timeout_s));

        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        builder = builder.body(request.body.clone());

        let resp = builder.send().map_err(|err| {
            let status = err.status().map(|s| s.as_u16());
            let raw = if err.is_timeout() {
                format!("Cloud transcription request timed out after {timeout_s:.0}s")
            } else {
                err.to_string()
            };
            EngineError::CloudApi {
                status,
                code: None,
                message: sanitize_cloud_error_message(&raw, None),
            }
        })?;
        cancel.check()?;

        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|val| (k.as_str().to_owned(), val.to_owned()))
            })
            .collect();
        let body = resp
            .bytes()
            .map_err(|err| EngineError::CloudApi {
                status: Some(status),
                code: None,
                message: format!("Failed to read cloud response body: {err}"),
            })?
            .to_vec();
        cancel.check()?;

        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// Deterministic in-memory mock [`CloudTransport`] for unit tests (zero live network calls).
#[derive(Default)]
pub struct MockCloudTransport {
    responses: Mutex<VecDeque<Result<HttpResponse, EngineError>>>,
    captured: Mutex<Vec<HttpRequest>>,
}

impl MockCloudTransport {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_response(&self, response: Result<HttpResponse, EngineError>) {
        self.responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(response);
    }

    #[must_use]
    pub fn captured_requests(&self) -> Vec<HttpRequest> {
        self.captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl CloudTransport for MockCloudTransport {
    fn send(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, EngineError> {
        cancel.check()?;
        self.captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        self.responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| {
                Err(EngineError::CloudApi {
                    status: None,
                    code: None,
                    message: "MockCloudTransport has no queued response".to_owned(),
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CancellationSource;

    #[test]
    fn inline_requests_stop_at_five_minutes_without_duplicating_audio() {
        for protocol in [
            CloudSpeechProtocol::Responses,
            CloudSpeechProtocol::Gemini,
            CloudSpeechProtocol::GeminiTranscribe,
        ] {
            let (limit, overlap) = protocol.upload_limits(16_000);
            let limits = cloud_chunk_limits(16_000, limit, overlap);
            assert_eq!(limits.max_samples, 300 * 16_000);
            assert_eq!(limits.overlap_samples, 0);
            // Exercise the same boundary logic at a reduced fixture sample rate.
            let (limit, overlap) = protocol.upload_limits(100);
            let chunks =
                split_pcm_for_cloud_upload(&vec![0.3; 60_001], 100, limit, overlap, 30.0, 0.5);
            assert_eq!(chunks, [(0, 30_000), (30_000, 60_000), (60_000, 60_001)]);
        }
        assert_eq!(
            CloudSpeechProtocol::OpenAi.upload_limits(16_000),
            (23.0, 2.0)
        );
    }

    #[test]
    fn hosted_speech_key_checks_use_no_audio_and_hide_provider_errors() {
        let mock = MockCloudTransport::new();
        for (provider, method, url, auth) in [
            (
                "assemblyai",
                "POST",
                "https://dictation.assemblyai.com/v1/transcribe",
                "fake-key",
            ),
            (
                "cohere",
                "GET",
                "https://api.cohere.com/v1/models?page_size=1",
                "Bearer fake-key",
            ),
        ] {
            for status in [200, 400, 401, 403, 415, 422, 500] {
                mock.push_response(Ok(HttpResponse::text(status, "echo fake-key")));
                let result = verify_hosted_speech_key(provider, "fake-key", &mock);
                let accepted = status == 200
                    || (provider == "assemblyai" && matches!(status, 400 | 415 | 422));
                assert_eq!(result.is_ok(), accepted);
                if let Err(error) = result {
                    assert!(error.contains(&status.to_string()));
                    assert!(!error.contains("fake-key"));
                }
                let sent = mock.captured_requests().pop().unwrap();
                assert_eq!(sent.url, url);
                assert_eq!(sent.method, method);
                assert!(sent.body.is_empty());
                assert_eq!(sent.header("authorization"), Some(auth));
            }
        }
        assert!(verify_hosted_speech_key("custom", "fake-key", &mock).is_err());
        assert!(verify_hosted_speech_key("cohere", "", &mock).is_err());
        assert_eq!(mock.captured_requests().len(), 14);
    }

    #[test]
    fn server_catalog_uses_only_the_selected_origin_and_speech_capabilities() {
        use ow_core::speech_endpoints::configured_endpoint;
        let mock = MockCloudTransport::new();
        let ep = configured_endpoint("localai", &serde_json::json!({}));
        mock.push_response(Ok(HttpResponse::json(
            200,
            br#"{"data":[
            {"id":"whisper","capabilities":["transcript"]},
            {"id":"text","capabilities":["chat"]},
            {"id":"tts","task":"text-to-speech"},
            {"id":"asr","task":"automatic-speech-recognition"},
            {"id":"whisper"}, {"name":"other"}]}"#
                .to_vec(),
        )));
        assert_eq!(
            list_server_models(&ep, Some("unrelated"), &mock).unwrap(),
            ["asr", "whisper"]
        );
        let sent = &mock.captured_requests()[0];
        assert_eq!(sent.url, "http://127.0.0.1:8080/v1/models/capabilities");
        assert_eq!(sent.method, "GET");
        assert_eq!(sent.header("authorization"), None);
        let mut ep = configured_endpoint("speaches", &serde_json::json!({}));
        ep.api_key_env = "TEST_SPEECH_TOKEN".into();
        assert!(list_server_models(&ep, None, &mock).is_err());
        mock.push_response(Ok(HttpResponse::text(404, "missing")));
        assert!(
            list_server_models(&ep, Some("fake"), &mock)
                .unwrap()
                .is_empty()
        );
        let sent = &mock.captured_requests()[1];
        assert_eq!(sent.url, "http://127.0.0.1:8000/v1/models");
        assert_eq!(sent.header("authorization"), Some("Bearer fake"));
        mock.push_response(Ok(HttpResponse::text(500, "sensitive server error")));
        let error = list_server_models(&ep, Some("fake"), &mock).unwrap_err();
        assert!(error.contains("500"));
        assert!(!error.contains("sensitive"));
    }

    #[test]
    fn multipart_builder_formats_openai_fields_headers_and_file() {
        let cfg = CloudEndpointConfig {
            name: "Groq".to_owned(),
            base_url: "https://api.groq.com/openai/v1/".to_owned(),
            api_key: Some("gsk_test_123".to_owned()),
            model: "whisper-large-v3-turbo".to_owned(),
            timeout_s: 45.0,
            response_format: CloudResponseFormat::Json,
            auto_language: None,
            clean_transcript: true,
        };
        let hints = build_transcription_hints(
            &cfg.model,
            Some("de-DE"),
            &["OpenWhisper".to_owned(), "Parakeet".to_owned()],
            None,
        );
        let req = build_openai_transcription_request(
            &cfg,
            b"RIFFdata",
            "clip.wav",
            "audio/wav",
            &hints,
            "BOUNDARY123",
        );

        assert_eq!(req.method, "POST");
        assert_eq!(
            req.url,
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
        assert_eq!(req.header("Authorization"), Some("Bearer gsk_test_123"));
        assert_eq!(
            req.header("Content-Type"),
            Some("multipart/form-data; boundary=BOUNDARY123")
        );

        let body_str = String::from_utf8(req.body).expect("utf8 test body");
        assert!(body_str.contains("name=\"model\"\r\n\r\nwhisper-large-v3-turbo\r\n"));
        assert!(body_str.contains("name=\"language\"\r\n\r\nde\r\n"));
        assert!(body_str.contains("name=\"prompt\"\r\n\r\nOpenWhisper, Parakeet.\r\n"));
        assert!(body_str.contains("name=\"response_format\"\r\n\r\njson\r\n"));
        assert!(body_str.contains(
            "name=\"file\"; filename=\"clip.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFFdata\r\n--BOUNDARY123--\r\n"
        ));
    }

    #[test]
    fn response_parser_handles_json_verbose_text_and_errors() {
        let verbose = HttpResponse::json(
            200,
            br#"{"text":"Hello world.","duration":1.5,"words":[{"word":"Hello","start":0.0,"end":0.5},{"word":"world.","start":0.6,"end":1.2}]}"#,
        );
        let parsed = parse_openai_transcription_response(&verbose, CloudResponseFormat::Json)
            .expect("parse verbose json");
        assert_eq!(parsed.text, "Hello world.");
        assert_eq!(parsed.words.len(), 2);
        assert_eq!(parsed.segments.len(), 1);
        assert!((parsed.audio_processed_s - 1.5).abs() < 1e-6);

        let plain = HttpResponse::text(200, b"  Plain reply \n");
        let parsed_text = parse_openai_transcription_response(&plain, CloudResponseFormat::Text)
            .expect("parse text");
        assert_eq!(parsed_text.text, "Plain reply");

        let api_err = HttpResponse::json(
            401,
            br#"{"error":{"message":"Incorrect API key","code":"invalid_api_key"}}"#,
        );
        let err = parse_openai_transcription_response(&api_err, CloudResponseFormat::Json)
            .expect_err("401 must error");
        match err {
            EngineError::CloudApi {
                status,
                code,
                message,
            } => {
                assert_eq!(status, Some(401));
                assert_eq!(code.as_deref(), Some("invalid_api_key"));
                assert!(message.contains("Incorrect API key"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn only_audio_over_the_upload_limit_reports_its_size_and_chunks() {
        let transport = MockCloudTransport::new();
        for _ in 0..3 {
            transport.push_response(Ok(HttpResponse::json(200, br#"{"text":"part"}"#)));
        }
        let backend = OpenAiCompatibleBackend::new(
            transport,
            CloudEndpointConfig {
                api_key: Some("sk-test".to_owned()),
                ..CloudEndpointConfig::default()
            },
        );
        let splits = |samples: usize| {
            let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
            let sink = std::sync::Arc::clone(&seen);
            backend
                .transcribe(
                    &vec![0.1; samples],
                    &TranscribeOptions::default(),
                    Some(std::sync::Arc::new(move |update| {
                        sink.lock().unwrap().extend(update.split);
                    })),
                )
                .unwrap();
            seen.lock().unwrap().clone()
        };
        assert!(splits(16_000).is_empty());
        let limit = cloud_chunk_limits(TARGET_SAMPLE_RATE, DEFAULT_CLOUD_SPLIT_OVER_MB, 2.0);
        let reports = splits(limit.max_samples + 16_000);
        assert!((reports[0].size_mb - 23.0).abs() < 0.1);
        let chunks: Vec<_> = reports.iter().map(|split| split.chunks).collect();
        assert_eq!(chunks, [None, Some(2), Some(2), Some(2)]);
    }

    #[test]
    fn cloud_backend_retries_once_without_hints_on_400_and_enforces_api_key() {
        let transport = MockCloudTransport::new();
        let backend = OpenAiCompatibleBackend::new(
            transport,
            CloudEndpointConfig {
                api_key: None,
                ..CloudEndpointConfig::default()
            },
        );
        assert_eq!(backend.runtime_info().state, ReadyState::NeedsKey);
        let err = backend
            .transcribe(&vec![0.1; 1600], &TranscribeOptions::default(), None)
            .expect_err("missing key must fail");
        assert!(matches!(err, EngineError::NotLoaded(_)));

        // Configure key, push 400 on hinted request followed by 200 on hintless retry.
        backend.set_endpoint_config(CloudEndpointConfig {
            api_key: Some("sk-test".to_owned()),
            model: "gpt-transcribe".to_owned(),
            ..CloudEndpointConfig::default()
        });
        assert_eq!(backend.runtime_info().state, ReadyState::Ready);

        backend.transport().push_response(Ok(HttpResponse::json(
            400,
            br#"{"error":{"message":"keywords unsupported","code":"invalid_request"}}"#,
        )));
        backend
            .transport()
            .push_response(Ok(HttpResponse::json(200, br#"{"text":"Recovered text"}"#)));

        let res = backend
            .transcribe(
                &vec![0.1; 1600],
                &TranscribeOptions {
                    language: Some("en-US".to_owned()),
                    phrases: vec!["Kubernetes".to_owned()],
                    cancel: CancellationToken::none(),
                },
                None,
            )
            .expect("retry without hints must succeed");
        assert_eq!(res.text, "Recovered text");

        let captured = backend.transport().captured_requests();
        assert_eq!(captured.len(), 2);
        let first_body = String::from_utf8_lossy(&captured[0].body);
        let second_body = String::from_utf8_lossy(&captured[1].body);
        assert!(first_body.contains("keywords[]"));
        assert!(first_body.contains("Kubernetes"));
        assert!(!second_body.contains("keywords[]"));

        // Verify cancellation short-circuits before hitting transport.
        let cancel_src = CancellationSource::new();
        cancel_src.cancel();
        let canceled = backend
            .transcribe(
                &vec![0.1; 1600],
                &TranscribeOptions {
                    cancel: cancel_src.token(),
                    ..TranscribeOptions::default()
                },
                None,
            )
            .expect_err("canceled must error");
        assert!(matches!(canceled, EngineError::Canceled));
        assert_eq!(backend.transport().captured_requests().len(), 2);
    }

    #[test]
    fn wav_encoder_and_hint_budgets_enforce_bounds() {
        let wav = encode_pcm16_wav(&[-1.5, 0.0, 0.5, 1.5], 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + 4 * 2);

        let many: Vec<String> = (0..80).map(|i| format!("  term_{i}   extra  ")).collect();
        let keywords = build_keywords(&many);
        assert_eq!(keywords.len(), OPENAI_MAX_KEYWORDS);
        assert_eq!(keywords[0], "term_0 extra");

        let prompt = build_vocabulary_prompt(&["Alpha".into(), "Beta".into(), "Gamma".into()], 13)
            .expect("prompt");
        assert_eq!(prompt, "Alpha, Beta.");

        // Non-JSON text body with non-json content type returns raw text gracefully.
        let fallback = parse_openai_transcription_response(
            &HttpResponse::text(200, b"fallback raw text"),
            CloudResponseFormat::Json,
        )
        .expect("non-json fallback");
        assert_eq!(fallback.text, "fallback raw text");
    }

    #[test]
    fn assemblyai_dictation_protocol_builds_request_and_parses_cleaned_or_verbatim() {
        let transport = MockCloudTransport::new();
        transport.push_response(Ok(HttpResponse::json(
            200,
            br#"{"cleaned_text":"Hello cleaned world.","verbatim_text":"uh hello verbatim world","audio_duration":2.0,"words":[{"text":"Hello","start":0,"end":400},{"text":"cleaned","start":500,"end":1000}]}"#,
        )));
        transport.push_response(Ok(HttpResponse::json(
            200,
            br#"{"cleaned_text":"Hello cleaned world.","verbatim_text":"uh hello verbatim world","audio_duration":2.0}"#,
        )));

        let backend = OpenAiCompatibleBackend::new(
            transport,
            CloudEndpointConfig {
                name: "AssemblyAI".to_owned(),
                base_url: "https://dictation.assemblyai.com/v1".to_owned(),
                api_key: Some("aai_secret_key".to_owned()),
                model: "cleaned".to_owned(),
                timeout_s: 60.0,
                response_format: CloudResponseFormat::Json,
                auto_language: None,
                clean_transcript: true,
            },
        )
        .with_boundary("AAI_BOUND");

        assert_eq!(backend.protocol(), CloudSpeechProtocol::AssemblyAiDictation);
        let cleaned = backend
            .transcribe_audio_bytes(
                b"WAVBYTES",
                "clip.wav",
                &TranscribeOptions {
                    language: Some("en-US".to_owned()),
                    phrases: vec!["OpenWhisper".to_owned()],
                    cancel: CancellationToken::none(),
                },
                None,
            )
            .expect("assemblyai cleaned");
        assert_eq!(cleaned.text, "Hello cleaned world.");
        assert_eq!(cleaned.words.len(), 2);
        assert!((cleaned.words[1].start_s - 0.5).abs() < 1e-6);

        let mut cfg = backend.endpoint_config();
        cfg.model = "verbatim".to_owned();
        backend.set_endpoint_config(cfg);
        let verbatim = backend
            .transcribe_audio_bytes(b"WAVBYTES", "clip.wav", &TranscribeOptions::default(), None)
            .expect("assemblyai verbatim");
        assert_eq!(verbatim.text, "uh hello verbatim world");

        let captured = backend.transport().captured_requests();
        assert_eq!(
            captured[0].url,
            "https://dictation.assemblyai.com/v1/transcribe"
        );
        // Raw API key without Bearer prefix
        assert_eq!(captured[0].header("Authorization"), Some("aai_secret_key"));
        let body0 = String::from_utf8_lossy(&captured[0].body);
        assert!(body0.contains("name=\"mode\"\r\n\r\ncleaned\r\n"));
        assert!(body0.contains("name=\"language_code\"\r\n\r\nen\r\n"));
        assert!(body0.contains("name=\"keyterms_prompt\"\r\n\r\nOpenWhisper.\r\n"));
        let body1 = String::from_utf8_lossy(&captured[1].body);
        assert!(body1.contains("name=\"mode\"\r\n\r\nverbatim\r\n"));
    }

    #[test]
    fn cohere_protocol_builds_v2_multipart_and_parses_text_or_transcript() {
        let transport = MockCloudTransport::new();
        transport.push_response(Ok(HttpResponse::json(
            200,
            br#"{"text":"Cohere says hello."}"#,
        )));
        transport.push_response(Ok(HttpResponse::json(
            200,
            br#"{"transcript":"Cohere alt transcript.","duration":1.25}"#,
        )));

        let backend = OpenAiCompatibleBackend::new(
            transport,
            CloudEndpointConfig {
                name: "Cohere".to_owned(),
                base_url: "https://api.cohere.com/v2".to_owned(),
                api_key: Some("co_test_key".to_owned()),
                model: "cohere-transcribe-2.0".to_owned(),
                timeout_s: 60.0,
                response_format: CloudResponseFormat::Json,
                auto_language: None,
                clean_transcript: true,
            },
        )
        .with_boundary("COHERE_BOUND");

        assert_eq!(backend.protocol(), CloudSpeechProtocol::Cohere);
        let r1 = backend
            .transcribe_audio_bytes(
                b"AUDIO",
                "sample.flac",
                &TranscribeOptions {
                    language: Some("fr-FR".to_owned()),
                    phrases: vec!["Bonjour".to_owned()],
                    cancel: CancellationToken::none(),
                },
                None,
            )
            .expect("cohere r1");
        assert_eq!(r1.text, "Cohere says hello.");

        let r2 = backend
            .transcribe_audio_bytes(b"AUDIO", "sample.flac", &TranscribeOptions::default(), None)
            .expect("cohere r2");
        assert_eq!(r2.text, "Cohere alt transcript.");
        assert!((r2.audio_processed_s - 1.25).abs() < 1e-6);

        let captured = backend.transport().captured_requests();
        assert_eq!(
            captured[0].url,
            "https://api.cohere.com/v2/audio/transcriptions"
        );
        assert_eq!(
            captured[0].header("Authorization"),
            Some("Bearer co_test_key")
        );
        let body = String::from_utf8_lossy(&captured[0].body);
        assert!(body.contains("name=\"model\"\r\n\r\ncohere-transcribe-2.0\r\n"));
        assert!(body.contains("name=\"language\"\r\n\r\nfr\r\n"));
        assert!(body.contains("name=\"transcript_mode\"\r\n\r\nclean\r\n"));
        assert!(!body.contains("Bonjour"));
        assert!(!body.contains("name=\"prompt\""));
        assert!(
            String::from_utf8_lossy(&captured[1].body)
                .contains("name=\"language\"\r\n\r\nauto\r\n")
        );
        assert!(body.contains("Content-Type: audio/flac"));
    }

    #[test]
    fn cohere_required_fields_survive_unsupported_languages_and_do_not_retry_bad_requests() {
        for (language, expected) in [
            ("de-DE", "de"),
            ("ja", "ja"),
            ("ru", "auto"),
            ("auto", "auto"),
        ] {
            let transport = MockCloudTransport::new();
            transport.push_response(Ok(HttpResponse::json(422, br#"{"message":"bad file"}"#)));
            let backend = OpenAiCompatibleBackend::new(
                transport,
                CloudEndpointConfig {
                    name: "Cohere".into(),
                    base_url: "https://api.cohere.com/v2".into(),
                    api_key: Some("fake-only".into()),
                    model: "cohere-transcribe-2.0-nano".into(),
                    clean_transcript: false,
                    ..Default::default()
                },
            );
            let result = backend.transcribe_audio_bytes(
                b"AUDIO",
                "input.wav",
                &TranscribeOptions {
                    language: Some(language.into()),
                    phrases: vec!["Private word".into()],
                    ..Default::default()
                },
                None,
            );
            assert!(matches!(
                result,
                Err(EngineError::CloudApi {
                    status: Some(422),
                    ..
                })
            ));
            let requests = backend.transport().captured_requests();
            assert_eq!(requests.len(), 1);
            let body = String::from_utf8_lossy(&requests[0].body);
            assert!(body.contains(&format!("name=\"language\"\r\n\r\n{expected}\r\n")));
            assert!(!body.contains("transcript_mode"));
            assert!(!body.contains("Private word"));
        }
        for status in [401, 403] {
            let error = parse_cohere_transcription_response(
                &HttpResponse::json(status, br#"{"message":"rejected key ending in EXAMPLE"}"#),
                Some("fake-EXAMPLE"),
            )
            .unwrap_err()
            .to_string();
            assert!(!error.contains("EXAMPLE"));
            assert!(error.contains("rejected"));
        }
    }

    #[test]
    fn gemini_protocol_encodes_inline_base64_and_parses_candidates_and_errors() {
        let transport = MockCloudTransport::new();
        transport.push_response(Ok(HttpResponse::json(
            200,
            br#"{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"Gemini transcribed "},{"text":"this clip."}]}}]}"#,
        )));
        transport.push_response(Ok(HttpResponse::json(
            403,
            br#"{"error":{"code":403,"message":"API key AIzaSecret123 denied","status":"PERMISSION_DENIED"}}"#,
        )));

        let backend = OpenAiCompatibleBackend::new(
            transport,
            CloudEndpointConfig {
                name: "Google Gemini".to_owned(),
                base_url: "https://generativelanguage.googleapis.com/v1beta".to_owned(),
                api_key: Some("AIzaSecret123".to_owned()),
                model: "gemini-4-hydrogen".to_owned(),
                timeout_s: 60.0,
                response_format: CloudResponseFormat::Json,
                auto_language: None,
                clean_transcript: true,
            },
        );

        assert_eq!(backend.protocol(), CloudSpeechProtocol::Gemini);
        let ok = backend
            .transcribe_audio_bytes(
                b"hello",
                "clip.wav",
                &TranscribeOptions {
                    language: Some("es-ES".to_owned()),
                    phrases: vec!["Madrid".to_owned()],
                    cancel: CancellationToken::none(),
                },
                None,
            )
            .expect("gemini ok");
        assert_eq!(ok.text, "Gemini transcribed this clip.");

        let captured = backend.transport().captured_requests();
        assert_eq!(
            captured[0].url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-4-hydrogen:generateContent"
        );
        assert_eq!(captured[0].header("x-goog-api-key"), Some("AIzaSecret123"));
        assert!(!captured[0].url.contains("AIzaSecret123"));
        let payload: Value = serde_json::from_slice(&captured[0].body).expect("valid json");
        assert_eq!(
            payload["contents"][0]["parts"][0]["inline_data"]["mime_type"],
            "audio/wav"
        );
        assert_eq!(
            payload["contents"][0]["parts"][0]["inline_data"]["data"],
            "aGVsbG8="
        );

        let err = backend
            .transcribe_audio_bytes(b"hello", "clip.wav", &TranscribeOptions::default(), None)
            .expect_err("403 must fail");
        match err {
            EngineError::CloudApi {
                status,
                code,
                message,
            } => {
                assert_eq!(status, Some(403));
                assert!(code.is_none());
                assert!(!message.contains("AIzaSecret123"));
                assert!(!message.contains("denied"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn reqwest_cloud_transport_completes_loopback_roundtrip_and_respects_cancel() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = vec![0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = r#"{"text":"Loopback ok."}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).expect("write response");
        });

        let transport = ReqwestCloudTransport::new().expect("reqwest transport");
        let backend = OpenAiCompatibleBackend::new(
            transport,
            CloudEndpointConfig {
                name: "Loopback".to_owned(),
                base_url: format!("http://{addr}/v1"),
                api_key: Some("sk-loopback".to_owned()),
                model: "whisper-1".to_owned(),
                timeout_s: 5.0,
                response_format: CloudResponseFormat::Json,
                auto_language: None,
                clean_transcript: true,
            },
        );
        let transcript = backend
            .transcribe(&vec![0.1_f32; 1600], &TranscribeOptions::default(), None)
            .expect("loopback transcription");
        assert_eq!(transcript.text, "Loopback ok.");
        server.join().expect("server thread");

        let cancel_src = CancellationSource::new();
        cancel_src.cancel();
        let canceled = backend
            .transcribe(
                &vec![0.1_f32; 1600],
                &TranscribeOptions {
                    cancel: cancel_src.token(),
                    ..TranscribeOptions::default()
                },
                None,
            )
            .expect_err("canceled must error");
        assert!(matches!(canceled, EngineError::Canceled));
    }
}
