//! Recognition context helpers passed from user dictionary/language settings to speech engines.
//!
//! Mirrors OpenWhisper's `services/recognition_context.py` and `fv_text::recognition`.
//! Carries only the user's chosen language and personal dictionary phrases — never text read
//! from other applications.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::text::dictionary::{collapse_whitespace, recognition_phrases};

/// Engine supports vocabulary phrases directly in the speech model.
pub const SUPPORT_MODEL: &str = "model";
/// Dictionary phrases are applied only in post-ASR replacement/cleanup.
pub const SUPPORT_AFTER: &str = "after";

/// Maximum keywords passed to OpenAI-compatible speech APIs.
pub const OPENAI_MAX_KEYWORDS: usize = 50;
/// Maximum code points per vocabulary phrase.
pub const MAX_PHRASE_CHARS: usize = 64;
/// Maximum code points for Whisper-style initial prompt vocabulary priming.
pub const OPENAI_PROMPT_MAX_CHARS: usize = 600;

/// Speech recognition context built from user settings and personal dictionary.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RecognitionContext {
    /// ISO 639-1 language code (`""` / `None` for auto-detect).
    pub language: Option<String>,
    /// Dictionary phrases ordered starred-first.
    pub phrases: Vec<String>,
}

impl RecognitionContext {
    /// Build recognition context from raw settings JSON and optional active language override.
    #[must_use]
    pub fn from_settings(settings: &Value, active_language: Option<&str>) -> Self {
        let lang = active_language
            .or_else(|| {
                settings
                    .get("dictation_active_language")
                    .and_then(Value::as_str)
            })
            .filter(|s| !s.trim().is_empty())
            .or_else(|| settings.get("local_asr_language").and_then(Value::as_str));
        let normalized_lang = language_code(lang);
        Self {
            language: if normalized_lang.is_empty() {
                None
            } else {
                Some(normalized_lang)
            },
            phrases: recognition_phrases(settings),
        }
    }

    /// Extract bounded keyword hints for cloud transcription APIs.
    #[must_use]
    pub fn keywords(&self) -> Vec<String> {
        keywords(&self.phrases)
    }

    /// Build a Whisper-style vocabulary priming prompt.
    #[must_use]
    pub fn vocabulary_prompt(&self) -> String {
        vocabulary_prompt(&self.phrases, OPENAI_PROMPT_MAX_CHARS)
    }
}

/// Report how a dictation engine family handles vocabulary phrases:
/// `"model"` for cloud API engines, `""` for remote engines (host decides), else `"after"`.
#[must_use]
pub fn engine_support(engine: &str) -> &'static str {
    match engine.trim().to_lowercase().as_str() {
        "api" | "openai" | "groq" | "cloud" => SUPPORT_MODEL,
        "remote" => "",
        _ => SUPPORT_AFTER,
    }
}

/// Normalize a language tag into an ISO 639-1 code (`"pt-BR"` / `"pt_BR"` -> `"pt"`),
/// or `""` for auto-detection (`None`, empty, or `"auto"`).
#[must_use]
pub fn language_code(language: Option<&str>) -> String {
    let Some(raw) = language else {
        return String::new();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return String::new();
    }
    let base = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if base.is_empty() || base == "auto" {
        String::new()
    } else {
        base
    }
}

/// Build `gpt-transcribe` keyword list: up to [`OPENAI_MAX_KEYWORDS`] phrases of at most
/// [`MAX_PHRASE_CHARS`] code points each with collapsed whitespace.
#[must_use]
pub fn keywords(phrases: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for phrase in phrases {
        if out.len() >= OPENAI_MAX_KEYWORDS {
            break;
        }
        let cleaned = collapse_whitespace(phrase);
        if cleaned.is_empty() || cleaned.chars().count() > MAX_PHRASE_CHARS {
            continue;
        }
        out.push(cleaned);
    }
    out
}

/// Format vocabulary phrases into a Whisper-style prompt (`"Term1, Term2."`),
/// staying within `max_chars` code points. Returns `""` when nothing fits.
#[must_use]
pub fn vocabulary_prompt(phrases: &[String], max_chars: usize) -> String {
    if max_chars < 2 {
        return String::new();
    }
    let mut kept = Vec::new();
    let mut used_chars = 0usize;

    for phrase in phrases {
        let cleaned = collapse_whitespace(phrase);
        let len = cleaned.chars().count();
        if cleaned.is_empty() || len > MAX_PHRASE_CHARS {
            continue;
        }
        let separator_len = if kept.is_empty() { 0 } else { 2 }; // ", "
        if used_chars + separator_len + len + 1 > max_chars {
            break;
        }
        used_chars += separator_len + len;
        kept.push(cleaned);
    }

    if kept.is_empty() {
        String::new()
    } else {
        format!("{}.", kept.join(", "))
    }
}
