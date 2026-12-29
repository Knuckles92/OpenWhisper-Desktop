//! Named, on-demand AI cleanup profiles (e.g. Support ticket, Email) with optional shortcuts.
//!
//! Mirrors OpenWhisper's `services/cleanup/cleanup_profiles.py` and `fv_text::cleanup_profiles`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{AiError, AiResult};
use crate::text::prompts::{SENTENCE_GUARD, SENTENCE_LANGUAGE, SENTENCE_SPOKEN_CORRECTIONS};
use crate::text::transforms::load_transforms;

pub(super) mod targets;

/// Maximum profile name length in code points.
pub const PROFILE_NAME_MAX_CHARS: usize = 80;

/// A named on-demand dictation formatting profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupProfile {
    pub id: String,
    pub name: String,
    pub instructions: String,
    #[serde(default)]
    pub hotkey: String,
    #[serde(default = "default_true")]
    pub use_learned_rules: bool,
    /// Apps and sites whose dictations use this profile by themselves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// Tile colour and icon names, kept for the Python app's profile tiles.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
}

/// Formatting chosen for one recording. Standard uses the configured cleanup
/// prompt without inheriting a named profile from Start or the focused app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingProfile {
    /// Only an explicit one-time request can override a disabled cleanup switch.
    Standard {
        explicit: bool,
    },
    Named(CleanupProfile),
}

impl RecordingProfile {
    #[must_use]
    pub fn resolve(settings: &Value, id: &str) -> Option<Self> {
        if id == "standard-cleanup" {
            Some(Self::Standard { explicit: true })
        } else {
            find_cleanup_profile(settings, id).map(Self::Named)
        }
    }

    #[must_use]
    pub fn named(&self) -> Option<&CleanupProfile> {
        match self {
            Self::Standard { .. } => None,
            Self::Named(p) => Some(p),
        }
    }

    #[must_use]
    pub fn enabled(&self, standard_cleanup: bool) -> bool {
        standard_cleanup || !matches!(self, Self::Standard { explicit: false })
    }
}

/// Trimmed target names without case-insensitive repeats.
fn clean_targets<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .map(str::trim)
        .filter(|v| !v.is_empty() && seen.insert(targets::key(v)))
        .map(str::to_owned)
        .collect()
}

/// The profile whose targets name the focused site or app. A site beats its browser, and our own
/// window never picks one.
#[must_use]
pub fn automatic_profile<'a>(
    profiles: &'a [CleanupProfile],
    app_id: &str,
    app_name: &str,
    site: Option<&str>,
    is_self: bool,
) -> Option<&'a CleanupProfile> {
    if is_self {
        return None;
    }
    let site = site.map(targets::key).unwrap_or_default();
    let apps = targets::focused_app(app_id, app_name);
    let mut fallback = None;
    for profile in profiles {
        for target in &profile.targets {
            let key = targets::key(target);
            if !site.is_empty() && key == site {
                return Some(profile);
            }
            if fallback.is_none() && apps.contains(&key) {
                fallback = Some(profile);
            }
        }
    }
    fallback
}

const fn default_true() -> bool {
    true
}

/// Serialize a [`CleanupProfile`] to settings JSON.
#[must_use]
pub fn profile_to_json(profile: &CleanupProfile) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_owned(), Value::String(profile.id.clone()));
    obj.insert("name".to_owned(), Value::String(profile.name.clone()));
    obj.insert(
        "instructions".to_owned(),
        Value::String(profile.instructions.clone()),
    );
    obj.insert("hotkey".to_owned(), Value::String(profile.hotkey.clone()));
    obj.insert(
        "use_learned_rules".to_owned(),
        Value::Bool(profile.use_learned_rules),
    );
    if !profile.targets.is_empty() {
        obj.insert("targets".to_owned(), Value::from(profile.targets.clone()));
    }
    for (key, value) in [("color", &profile.color), ("icon", &profile.icon)] {
        if !value.is_empty() {
            obj.insert(key.to_owned(), Value::String(value.clone()));
        }
    }
    Value::Object(obj)
}

/// Built-in starter profiles shown until a custom library is saved.
#[must_use]
pub fn starter_profiles() -> Vec<CleanupProfile> {
    vec![
        CleanupProfile {
            id: "support-ticket".to_owned(),
            name: "Support ticket".to_owned(),
            instructions: "Format the dictation as a clear support ticket with a short Title, Summary, Steps to reproduce, Expected behavior, Actual behavior, and Environment. Use numbered steps when provided. Omit sections whose information was not spoken. Keep error messages and technical details exact.".to_owned(),
            hotkey: String::new(),
            use_learned_rules: true,
            targets: Vec::new(),
            color: String::new(),
            icon: String::new(),
        },
        CleanupProfile {
            id: "email".to_owned(),
            name: "Email".to_owned(),
            instructions: "Turn the dictation into a concise, professional email with a Subject line and a readable body. Preserve the speaker's intent and requests. Use short paragraphs. Include a recipient, greeting, or signature only when supplied; do not invent names or commitments.".to_owned(),
            hotkey: String::new(),
            use_learned_rules: true,
            targets: Vec::new(),
            color: String::new(),
            icon: String::new(),
        },
    ]
}

/// Canonicalize a hotkey string (`kp_` -> `kp `, lowercase tokens, modifiers in canonical order).
#[must_use]
pub fn normalize_hotkey(hotkey: &str) -> String {
    let trimmed = hotkey.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let replaced = trimmed.replace("kp_", "kp ");
    let mut modifiers: Vec<&str> = Vec::new();
    let mut keys: Vec<String> = Vec::new();

    for part in replaced.split('+') {
        let token = part.trim().to_lowercase();
        if token.is_empty() {
            continue;
        }
        match token.as_str() {
            "ctrl" | "control" => {
                if !modifiers.contains(&"ctrl") {
                    modifiers.push("ctrl");
                }
            }
            "alt" | "option" => {
                if !modifiers.contains(&"alt") {
                    modifiers.push("alt");
                }
            }
            "shift" => {
                if !modifiers.contains(&"shift") {
                    modifiers.push("shift");
                }
            }
            "cmd" | "meta" | "super" | "win" | "windows" => {
                if !modifiers.contains(&"win") {
                    modifiers.push("win");
                }
            }
            _ => keys.push(token),
        }
    }

    const MOD_ORDER: &[&str] = &["ctrl", "alt", "shift", "win"];
    let mut ordered: Vec<String> = MOD_ORDER
        .iter()
        .filter(|m| modifiers.contains(m))
        .map(|m| (*m).to_owned())
        .collect();
    ordered.extend(keys);
    ordered.join("+")
}

fn text_field(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .map(|v| v.trim().to_owned())
        .unwrap_or_default()
}

/// Load cleanup profiles from settings (`transcript_cleanup_profiles`).
/// Absent (`None` / `null`) returns [`starter_profiles`]; a non-array returns empty.
#[must_use]
pub fn load_cleanup_profiles(settings: &Value) -> Vec<CleanupProfile> {
    let raw = settings.get("transcript_cleanup_profiles");
    if raw.is_none() || raw.is_some_and(Value::is_null) {
        return starter_profiles();
    }
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();

    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(instructions) = obj
            .get("instructions")
            .and_then(Value::as_str)
            .map(str::trim)
        else {
            continue;
        };
        if id.is_empty() || name.is_empty() || instructions.is_empty() {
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
        let use_learned_rules = obj
            .get("use_learned_rules")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        out.push(CleanupProfile {
            id: id.to_owned(),
            name: name.to_owned(),
            instructions: instructions.to_owned(),
            hotkey,
            use_learned_rules,
            targets: clean_targets(
                obj.get("targets")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            ),
            color: text_field(obj, "color"),
            icon: text_field(obj, "icon"),
        });
    }
    out
}

/// Find a cleanup profile by ID.
#[must_use]
pub fn find_cleanup_profile(settings: &Value, profile_id: &str) -> Option<CleanupProfile> {
    let id = profile_id.trim();
    if id.is_empty() {
        return None;
    }
    load_cleanup_profiles(settings)
        .into_iter()
        .find(|p| p.id == id)
}

/// Select the Start button's format in one settings edit. A named profile
/// leaves the default for unprofiled files unchanged, as in OpenWhisper.
pub fn choose_start_profile(settings: &mut Value, id: &str) -> AiResult<()> {
    let profile = match id {
        "" | "standard-cleanup" => {
            settings["transcript_cleanup_enabled"] = Value::Bool(!id.is_empty());
            ""
        }
        _ if find_cleanup_profile(settings, id).is_some() => id,
        _ => {
            return Err(AiError::Validation(
                "Cleanup profile no longer exists.".into(),
            ));
        }
    };
    settings["quick_record_profile"] = Value::String(profile.to_owned());
    Ok(())
}

/// Returns `true` if any feature in `settings` can invoke the AI cleanup model:
/// - `transcript_cleanup_enabled` is `true`,
/// - `quick_record_profile` selects an existing profile,
/// - any profile has a non-empty shortcut,
/// - Command Mode has a shortcut, or
/// - any text transform has a shortcut.
#[must_use]
pub fn cleanup_may_run(settings: &Value) -> bool {
    if settings
        .get("transcript_cleanup_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    let profiles = load_cleanup_profiles(settings);
    if let Some(qr) = settings
        .get("quick_record_profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && profiles.iter().any(|p| p.id == qr)
    {
        return true;
    }
    if profiles.iter().any(|p| !p.hotkey.is_empty()) {
        return true;
    }
    if settings
        .get("hotkeys")
        .and_then(Value::as_object)
        .and_then(|h| h.get("command_mode"))
        .and_then(Value::as_str)
        .is_some_and(|k| !k.trim().is_empty())
    {
        return true;
    }
    if load_transforms(settings)
        .iter()
        .any(|t| !t.hotkey.is_empty())
    {
        return true;
    }
    false
}

/// Both editors check the full set of bindings. IDs can match across kinds.
#[must_use]
pub fn profile_hotkey_conflict(hotkey: &str, settings: &Value, exclude_id: &str) -> String {
    shortcut_conflict(hotkey, settings, ShortcutOwner::Profile(exclude_id))
}

pub(super) enum ShortcutOwner<'a> {
    Profile(&'a str),
    Transform(&'a str),
}

pub(super) fn shortcut_conflict(
    hotkey: &str,
    settings: &Value,
    owner: ShortcutOwner<'_>,
) -> String {
    let norm = normalize_hotkey(hotkey);
    if norm.is_empty() {
        return String::new();
    }
    let mut bindings = ow_core::settings::default_hotkeys(ow_core::identity::TargetOs::current());
    if let Some(saved) = settings.get("hotkeys").and_then(Value::as_object) {
        // An empty saved value explicitly releases a platform default.
        for (action, key) in saved {
            if let Some(key) = key.as_str() {
                bindings.insert(action.clone(), key.to_owned());
            }
        }
    }
    for (action, key) in bindings {
        if normalize_hotkey(&key) == norm {
            return action;
        }
    }
    for p in load_cleanup_profiles(settings) {
        if !matches!(owner, ShortcutOwner::Profile(id) if id == p.id)
            && normalize_hotkey(&p.hotkey) == norm
        {
            return format!("Profile: {}", p.name);
        }
    }
    for t in load_transforms(settings) {
        if !matches!(owner, ShortcutOwner::Transform(id) if id == t.id)
            && normalize_hotkey(&t.hotkey) == norm
        {
            return format!("Transform: {}", t.name);
        }
    }
    // Disabled actions reserve their key too. Only read the public binding fields.
    for action in settings["actions"].as_array().into_iter().flatten() {
        if let (Some(id), Some(name), Some(key)) = (
            action["id"].as_str(),
            action["name"].as_str(),
            action["hotkey"].as_str(),
        ) && !id.trim().is_empty()
            && !name.trim().is_empty()
            && normalize_hotkey(key) == norm
        {
            return format!("Action: {}", name.trim());
        }
    }
    String::new()
}

/// Validate a cleanup profile before saving.
pub fn validate_profile(profile: &CleanupProfile, settings: &Value) -> AiResult<()> {
    let name = profile.name.trim();
    if name.is_empty() {
        return Err(AiError::Validation("Give the profile a name.".to_owned()));
    }
    if name.chars().count() > PROFILE_NAME_MAX_CHARS {
        return Err(AiError::Validation(format!(
            "Use a name with {PROFILE_NAME_MAX_CHARS} characters or fewer."
        )));
    }
    if profile.instructions.trim().is_empty() {
        return Err(AiError::Validation(
            "Add instructions for the output you want.".to_owned(),
        ));
    }
    let id = profile.id.trim();
    let name = targets::key(name);
    let existing = load_cleanup_profiles(settings);
    let others = existing.iter().filter(|other| other.id != id);
    if name == "standard cleanup" || others.clone().any(|p| targets::key(&p.name) == name) {
        return Err(AiError::Validation(
            "A profile with that name already exists.".to_owned(),
        ));
    }
    let conflicts = targets::overlapping(&profile.targets, others.clone().flat_map(|p| &p.targets));
    for other in others {
        for target in &other.targets {
            if conflicts.contains(&targets::key(target)) {
                return Err(AiError::Validation(format!(
                    "{target} already uses {}. Remove it there first.",
                    other.name
                )));
            }
        }
    }
    let conflict = profile_hotkey_conflict(&profile.hotkey, settings, id);
    if !conflict.is_empty() {
        return Err(AiError::Validation(format!(
            "That shortcut is already used by {conflict}. Choose another."
        )));
    }
    Ok(())
}

/// Apply a profile edit to the latest settings in the caller's write transaction.
/// An existing editor supplies the original shortcut, including an empty one.
/// A new profile has no previous shortcut and can be inserted.
pub fn save_profile_edit(
    doc: &mut Value,
    profile: &CleanupProfile,
    use_for_start: Option<bool>,
    expected_hotkey: Option<&str>,
) -> AiResult<()> {
    let mut profile = profile.clone();
    if let Some(expected) = expected_hotkey {
        let current = find_cleanup_profile(doc, &profile.id).ok_or_else(|| {
            AiError::Validation("This profile was deleted in another window.".into())
        })?;
        if profile.hotkey == expected {
            profile.hotkey = current.hotkey;
        } else if current.hotkey != expected && profile.hotkey != current.hotkey {
            return Err(AiError::Validation(
                "The recording shortcut changed in another window. Review it before saving.".into(),
            ));
        }
    }
    save_cleanup_profile(doc, &profile)?;
    // A profile edit must not toggle general cleanup or clear another profile's choice.
    match use_for_start {
        Some(true) if !profile.id.trim().is_empty() => {
            doc["quick_record_profile"] = Value::from(profile.id.trim());
        }
        Some(false) if doc["quick_record_profile"] == profile.id.trim() => {
            doc["quick_record_profile"] = Value::from("");
        }
        _ => {}
    }
    Ok(())
}

/// Add or replace (in place by ID) a cleanup profile in settings.
pub fn save_cleanup_profile(settings: &mut Value, profile: &CleanupProfile) -> AiResult<()> {
    validate_profile(profile, settings)?;
    let mut existing = load_cleanup_profiles(settings);
    let cleaned = CleanupProfile {
        id: if profile.id.trim().is_empty() {
            Uuid::new_v4().simple().to_string()
        } else {
            profile.id.trim().to_owned()
        },
        name: profile.name.trim().to_owned(),
        instructions: profile.instructions.trim().to_owned(),
        hotkey: normalize_hotkey(&profile.hotkey),
        use_learned_rules: profile.use_learned_rules,
        targets: clean_targets(profile.targets.iter().map(String::as_str)),
        color: profile.color.trim().to_owned(),
        icon: profile.icon.trim().to_owned(),
    };
    if let Some(slot) = existing.iter_mut().find(|p| p.id == cleaned.id) {
        *slot = cleaned;
    } else {
        existing.push(cleaned);
    }
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "transcript_cleanup_profiles".to_owned(),
            Value::Array(existing.iter().map(profile_to_json).collect()),
        );
    }
    Ok(())
}

/// Remove a cleanup profile by ID; clears `quick_record_profile` if it referenced the deleted ID.
pub fn delete_cleanup_profile(settings: &mut Value, profile_id: &str) {
    let mut existing = load_cleanup_profiles(settings);
    existing.retain(|p| p.id != profile_id);
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "transcript_cleanup_profiles".to_owned(),
            Value::Array(existing.iter().map(profile_to_json).collect()),
        );
        if obj
            .get("quick_record_profile")
            .and_then(Value::as_str)
            .is_some_and(|v| v == profile_id)
        {
            obj.insert(
                "quick_record_profile".to_owned(),
                Value::String(String::new()),
            );
        }
    }
}

/// Compose the full system prompt for a cleanup profile pass.
#[must_use]
pub fn compose_profile_prompt(profile: &CleanupProfile, rules: &[String]) -> String {
    let mut out = format!(
        "You clean up and format speech-to-text transcripts according to the requested profile. \
         Fix punctuation, capitalization, filler words, and obvious speech recognition errors. \
         {SENTENCE_SPOKEN_CORRECTIONS} {SENTENCE_LANGUAGE} {SENTENCE_GUARD}\n\n\
         Formatting instructions ({name}):\n{instructions}",
        name = profile.name,
        instructions = profile.instructions,
    );
    if profile.use_learned_rules && !rules.is_empty() {
        out.push_str("\n\nAdditional user-taught rules (if a rule conflicts with the formatting instructions above, follow the formatting instructions):\n");
        for (idx, rule) in rules.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(&format!("{}. {rule}", idx + 1));
        }
    }
    out
}
