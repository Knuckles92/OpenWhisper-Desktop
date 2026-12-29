//! Saved rewrite instructions (Transforms) applied to selected text or the Scratchpad.
//!
//! Mirrors OpenWhisper's `services/text_transforms.py` and `fv_text::transforms`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{AiError, AiResult};
use crate::text::profiles::{ShortcutOwner, normalize_hotkey, shortcut_conflict};

/// Maximum number of saved transforms (`config.MAX_TEXT_TRANSFORMS`).
pub const MAX_TRANSFORMS: usize = 50;
/// Maximum transform name length in code points.
pub const TRANSFORM_NAME_MAX_CHARS: usize = 80;

/// A saved rewrite transform instruction with an optional global shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextTransform {
    pub id: String,
    pub name: String,
    pub instruction: String,
    #[serde(default)]
    pub hotkey: String,
}

/// Serialize a [`TextTransform`] to settings JSON.
#[must_use]
pub fn transform_to_json(transform: &TextTransform) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_owned(), Value::String(transform.id.clone()));
    obj.insert("name".to_owned(), Value::String(transform.name.clone()));
    obj.insert(
        "instruction".to_owned(),
        Value::String(transform.instruction.clone()),
    );
    obj.insert("hotkey".to_owned(), Value::String(transform.hotkey.clone()));
    Value::Object(obj)
}

/// Built-in starter transforms (`Polish`, `Make concise`, `Fix grammar`, `Prompt engineer`).
#[must_use]
pub fn starter_transforms() -> Vec<TextTransform> {
    vec![
        TextTransform {
            id: "polish".to_owned(),
            name: "Polish".to_owned(),
            instruction: "Improve the flow and clarity of the text while keeping its meaning, tone, and length about the same. Fix grammar and punctuation.".to_owned(),
            hotkey: String::new(),
        },
        TextTransform {
            id: "make-concise".to_owned(),
            name: "Make concise".to_owned(),
            instruction: "Make the text shorter and more direct. Keep every fact, request, and name; remove filler, repetition, and hedging.".to_owned(),
            hotkey: String::new(),
        },
        TextTransform {
            id: "fix-grammar".to_owned(),
            name: "Fix grammar".to_owned(),
            instruction: "Fix spelling, grammar, and punctuation only. Do not change wording, tone, or structure beyond what a correction needs.".to_owned(),
            hotkey: String::new(),
        },
        TextTransform {
            id: "prompt-engineer".to_owned(),
            name: "Prompt engineer".to_owned(),
            instruction: "Rewrite the text as a clear, well-structured prompt for an AI assistant: state the goal, the relevant context, constraints, and the expected output format. Do not answer the prompt.".to_owned(),
            hotkey: String::new(),
        },
    ]
}

/// Load saved transforms from settings (`text_transforms`).
/// Absent (`None` / `null`) returns [`starter_transforms`]; an empty list returns empty.
#[must_use]
pub fn load_transforms(settings: &Value) -> Vec<TextTransform> {
    let raw = settings.get("text_transforms");
    if raw.is_none() || raw.is_some_and(Value::is_null) {
        return starter_transforms();
    }
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();

    for item in arr {
        if out.len() >= MAX_TRANSFORMS {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(instruction) = obj
            .get("instruction")
            .and_then(Value::as_str)
            .map(str::trim)
        else {
            continue;
        };
        if id.is_empty() || name.is_empty() || instruction.is_empty() {
            continue;
        }
        if !seen_ids.insert(id.to_owned()) {
            continue;
        }
        let hotkey = obj
            .get("hotkey")
            .and_then(Value::as_str)
            .map(normalize_hotkey)
            .unwrap_or_default();
        out.push(TextTransform {
            id: id.to_owned(),
            name: name.to_owned(),
            instruction: instruction.to_owned(),
            hotkey,
        });
    }
    out
}

/// Find a transform by ID.
#[must_use]
pub fn find_transform(settings: &Value, transform_id: &str) -> Option<TextTransform> {
    let id = transform_id.trim();
    if id.is_empty() {
        return None;
    }
    load_transforms(settings).into_iter().find(|t| t.id == id)
}

#[must_use]
pub fn transform_hotkey_conflict(hotkey: &str, settings: &Value, exclude_id: &str) -> String {
    shortcut_conflict(hotkey, settings, ShortcutOwner::Transform(exclude_id))
}

/// Validate a transform before saving.
pub fn validate_transform(transform: &TextTransform, settings: &Value) -> AiResult<()> {
    let name = transform.name.trim();
    if name.is_empty() {
        return Err(AiError::Validation(
            "Give this transform a name.".to_owned(),
        ));
    }
    if name.chars().count() > TRANSFORM_NAME_MAX_CHARS {
        return Err(AiError::Validation(format!(
            "Keep transform names under {TRANSFORM_NAME_MAX_CHARS} characters."
        )));
    }
    if transform.instruction.trim().is_empty() {
        return Err(AiError::Validation(
            "Add an instruction for this transform.".to_owned(),
        ));
    }
    let conflict = transform_hotkey_conflict(&transform.hotkey, settings, &transform.id);
    if !conflict.is_empty() {
        return Err(AiError::Validation(format!(
            "That shortcut is already used by {conflict}."
        )));
    }
    let existing = load_transforms(settings);
    let is_update = existing.iter().any(|t| t.id == transform.id);
    if !is_update && existing.len() >= MAX_TRANSFORMS {
        return Err(AiError::Validation(format!(
            "You can save up to {MAX_TRANSFORMS} transforms."
        )));
    }
    Ok(())
}

/// Add or replace (by ID) a transform in settings.
pub fn save_transform(settings: &mut Value, transform: &TextTransform) -> AiResult<()> {
    if transform.id.trim().is_empty() {
        return Err(AiError::Validation("This transform has no id.".to_owned()));
    }
    validate_transform(transform, settings)?;
    let mut existing = load_transforms(settings);
    let cleaned = TextTransform {
        id: transform.id.trim().to_owned(),
        name: transform.name.trim().to_owned(),
        instruction: transform.instruction.trim().to_owned(),
        hotkey: normalize_hotkey(&transform.hotkey),
    };
    if let Some(slot) = existing.iter_mut().find(|t| t.id == cleaned.id) {
        *slot = cleaned;
    } else {
        existing.push(cleaned);
    }
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "text_transforms".to_owned(),
            Value::Array(existing.iter().map(transform_to_json).collect()),
        );
    }
    Ok(())
}

/// Remove a transform by ID and rewrite `text_transforms`.
pub fn delete_transform(settings: &mut Value, transform_id: &str) {
    let mut existing = load_transforms(settings);
    existing.retain(|t| t.id != transform_id);
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "text_transforms".to_owned(),
            Value::Array(existing.iter().map(transform_to_json).collect()),
        );
    }
}
