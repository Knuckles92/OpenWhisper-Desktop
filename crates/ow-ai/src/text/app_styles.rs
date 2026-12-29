//! Per-application writing styles, tone overrides, and focus context prompt blocks.
//!
//! Mirrors OpenWhisper's `services/app_styles.py` and `fv_text::app_styles`.
//! The style prompt names a kind of writing (never the app name), keeping app identity
//! off the wire unless caret text context is separately enabled.

use std::collections::BTreeMap;

use ow_core::{AppCategory, AppSurface, WritingTone};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{AiError, AiResult};

/// Maximum length in code points for an app-override match pattern.
pub const MAX_STYLE_MATCH_CHARS: usize = 80;
/// Maximum number of per-app style overrides stored.
pub const MAX_STYLE_OVERRIDES: usize = 100;

/// Identity of the currently focused desktop application or browser site.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FocusIdentity {
    /// Executable or bundle name (e.g. `"slack.exe"`, `"Code.exe"`, `"msedge.exe"`).
    pub app_id: String,
    /// Human-readable application name (e.g. `"Slack"`, `"Outlook"`, `"Visual Studio Code"`).
    pub app_name: String,
    /// Optional window title (used to recognize web apps like Gmail or Slack in browsers).
    pub window_title: Option<String>,
    /// True when the focused window belongs to OpenWhisper itself.
    pub is_self: bool,
}

/// Snapshot of focused application identity and optional text read near the caret.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FocusSnapshot {
    pub identity: Option<FocusIdentity>,
    /// Text immediately before the caret (if `app_context_read_text` is enabled and permitted).
    pub text_before: Option<String>,
    /// Text immediately after the caret.
    pub text_after: Option<String>,
    /// Currently selected text read via accessibility (UI Automation), if known.
    pub selected_text: Option<String>,
    /// True when the focused control is a password / sensitive field.
    pub is_password_field: bool,
    /// True when the focused app is in `app_context_excluded_apps`.
    pub is_excluded_app: bool,
}

/// Resolved writing style for a focused application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStyle {
    pub category: AppCategory,
    pub tone: WritingTone,
    pub app_name: String,
    pub surface: AppSurface,
}

/// A saved per-app category override (`{"match": "...", "category": "..."}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStyleOverride {
    pub match_pattern: String,
    pub category: AppCategory,
}

/// Built-in app catalog entry classifying common apps and web apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinAppEntry {
    pub pattern: &'static str,
    pub display_name: &'static str,
    pub category: AppCategory,
    pub surface: AppSurface,
}

/// Built-in catalog of common email, work chat, personal chat, code editors, and terminals.
pub const BUILTIN_APP_CATALOG: &[BuiltinAppEntry] = &[
    // Email
    BuiltinAppEntry {
        pattern: "outlook",
        display_name: "Outlook",
        category: AppCategory::Email,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "thunderbird",
        display_name: "Thunderbird",
        category: AppCategory::Email,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "gmail",
        display_name: "Gmail",
        category: AppCategory::Email,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "apple mail",
        display_name: "Mail",
        category: AppCategory::Email,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "superhuman",
        display_name: "Superhuman",
        category: AppCategory::Email,
        surface: AppSurface::Text,
    },
    // Work messaging
    BuiltinAppEntry {
        pattern: "slack",
        display_name: "Slack",
        category: AppCategory::Work,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "teams",
        display_name: "Microsoft Teams",
        category: AppCategory::Work,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "linear",
        display_name: "Linear",
        category: AppCategory::Work,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "jira",
        display_name: "Jira",
        category: AppCategory::Work,
        surface: AppSurface::Text,
    },
    // Personal messaging
    BuiltinAppEntry {
        pattern: "discord",
        display_name: "Discord",
        category: AppCategory::Personal,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "whatsapp",
        display_name: "WhatsApp",
        category: AppCategory::Personal,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "telegram",
        display_name: "Telegram",
        category: AppCategory::Personal,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "signal",
        display_name: "Signal",
        category: AppCategory::Personal,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "imessage",
        display_name: "Messages",
        category: AppCategory::Personal,
        surface: AppSurface::Text,
    },
    // Code editors
    BuiltinAppEntry {
        pattern: "code",
        display_name: "Visual Studio Code",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    BuiltinAppEntry {
        pattern: "visual studio",
        display_name: "Visual Studio",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    BuiltinAppEntry {
        pattern: "cursor",
        display_name: "Cursor",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    BuiltinAppEntry {
        pattern: "zed",
        display_name: "Zed",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    BuiltinAppEntry {
        pattern: "sublime",
        display_name: "Sublime Text",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    BuiltinAppEntry {
        pattern: "jetbrains",
        display_name: "JetBrains IDE",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    BuiltinAppEntry {
        pattern: "idea",
        display_name: "IntelliJ IDEA",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    BuiltinAppEntry {
        pattern: "pycharm",
        display_name: "PyCharm",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    BuiltinAppEntry {
        pattern: "rustrover",
        display_name: "RustRover",
        category: AppCategory::Work,
        surface: AppSurface::Code,
    },
    // Terminals
    BuiltinAppEntry {
        pattern: "windowsterminal",
        display_name: "Windows Terminal",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    BuiltinAppEntry {
        pattern: "powershell",
        display_name: "PowerShell",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    BuiltinAppEntry {
        pattern: "pwsh",
        display_name: "PowerShell",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    BuiltinAppEntry {
        pattern: "cmd.exe",
        display_name: "Command Prompt",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    BuiltinAppEntry {
        pattern: "wezterm",
        display_name: "WezTerm",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    BuiltinAppEntry {
        pattern: "alacritty",
        display_name: "Alacritty",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    BuiltinAppEntry {
        pattern: "iterm",
        display_name: "iTerm2",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    BuiltinAppEntry {
        pattern: "kitty",
        display_name: "kitty",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    BuiltinAppEntry {
        pattern: "terminal",
        display_name: "Terminal",
        category: AppCategory::Work,
        surface: AppSurface::Terminal,
    },
    // Documents / Notes (Other)
    BuiltinAppEntry {
        pattern: "notepad",
        display_name: "Notepad",
        category: AppCategory::Other,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "notion",
        display_name: "Notion",
        category: AppCategory::Other,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "obsidian",
        display_name: "Obsidian",
        category: AppCategory::Other,
        surface: AppSurface::Text,
    },
    BuiltinAppEntry {
        pattern: "word",
        display_name: "Microsoft Word",
        category: AppCategory::Other,
        surface: AppSurface::Text,
    },
];

/// Category serialization string matching OpenWhisper settings.
#[must_use]
pub fn category_str(category: AppCategory) -> &'static str {
    match category {
        AppCategory::Email => "email",
        AppCategory::Work => "work",
        AppCategory::Personal => "personal",
        AppCategory::Other => "other",
    }
}

/// Parse an `AppCategory` from string.
#[must_use]
pub fn parse_category(value: &str) -> Option<AppCategory> {
    match value.trim().to_lowercase().as_str() {
        "email" => Some(AppCategory::Email),
        "work" => Some(AppCategory::Work),
        "personal" => Some(AppCategory::Personal),
        "other" => Some(AppCategory::Other),
        _ => None,
    }
}

/// Tone serialization string matching OpenWhisper settings.
#[must_use]
pub fn tone_str(tone: WritingTone) -> &'static str {
    match tone {
        WritingTone::Formal => "formal",
        WritingTone::Casual => "casual",
        WritingTone::VeryCasual => "very_casual",
    }
}

/// Parse a `WritingTone` from string.
#[must_use]
pub fn parse_tone(value: &str) -> Option<WritingTone> {
    match value.trim().to_lowercase().as_str() {
        "formal" => Some(WritingTone::Formal),
        "casual" => Some(WritingTone::Casual),
        "very_casual" => Some(WritingTone::VeryCasual),
        _ => None,
    }
}

fn strip_exe_suffix(s: &str) -> &str {
    s.strip_suffix(".exe")
        .or_else(|| s.strip_suffix(".app"))
        .unwrap_or(s)
}

fn matches_identity(identity: &FocusIdentity, pattern: &str) -> bool {
    let needle = pattern.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }
    let app_id = identity.app_id.trim().to_lowercase();
    let app_id_stem = strip_exe_suffix(&app_id);
    let app_name = identity.app_name.trim().to_lowercase();
    let title = identity
        .window_title
        .as_deref()
        .unwrap_or("")
        .to_lowercase();

    app_id == needle
        || app_id_stem == needle
        || app_name == needle
        || app_name.contains(&needle)
        || title.contains(&needle)
}

/// Look up the built-in category for an app name/pattern, if recognized.
#[must_use]
pub fn builtin_category(name: &str) -> Option<AppCategory> {
    let lower = name.trim().to_lowercase();
    let stem = strip_exe_suffix(&lower);
    BUILTIN_APP_CATALOG
        .iter()
        .find(|entry| {
            entry.pattern == lower
                || entry.pattern == stem
                || entry.display_name.to_lowercase() == lower
        })
        .map(|entry| entry.category)
}

/// Classify a focused app into `(display_name, category, surface)`.
#[must_use]
pub fn classify_app(
    identity: &FocusIdentity,
    overrides: &[AppStyleOverride],
) -> Option<(String, AppCategory, AppSurface)> {
    if identity.is_self {
        return None;
    }
    let builtin = BUILTIN_APP_CATALOG
        .iter()
        .find(|entry| matches_identity(identity, entry.pattern));
    let surface = builtin.map(|b| b.surface).unwrap_or(AppSurface::Text);

    // User override wins over built-in category.
    for ov in overrides {
        if matches_identity(identity, &ov.match_pattern) {
            let name = if !identity.app_name.trim().is_empty() {
                identity.app_name.trim().to_owned()
            } else {
                ov.match_pattern.clone()
            };
            return Some((name, ov.category, surface));
        }
    }

    builtin.map(|entry| (entry.display_name.to_owned(), entry.category, entry.surface))
}

/// Returns `true` if `identity` represents a terminal application.
#[must_use]
pub fn is_terminal_app(identity: &FocusIdentity) -> bool {
    BUILTIN_APP_CATALOG.iter().any(|entry| {
        entry.surface == AppSurface::Terminal && matches_identity(identity, entry.pattern)
    })
}

/// Returns `true` if `identity` is an editor that copies the whole line when Ctrl+C is pressed
/// with no selection (VS Code, Visual Studio, JetBrains IDEs, Sublime Text, Zed, Cursor).
#[must_use]
pub fn is_copy_line_editor(identity: &FocusIdentity) -> bool {
    BUILTIN_APP_CATALOG
        .iter()
        .any(|entry| entry.surface == AppSurface::Code && matches_identity(identity, entry.pattern))
}

/// Resolve per-category writing tones from settings.
/// Missing or invalid entries default to [`WritingTone::Formal`].
#[must_use]
pub fn resolve_tones(settings: &Value) -> BTreeMap<String, WritingTone> {
    let stored = settings.get("app_style_tones").and_then(Value::as_object);
    let mut tones = BTreeMap::new();
    for category in [
        AppCategory::Email,
        AppCategory::Work,
        AppCategory::Personal,
        AppCategory::Other,
    ] {
        let key = category_str(category);
        let tone = stored
            .and_then(|obj| obj.get(key))
            .and_then(Value::as_str)
            .and_then(parse_tone)
            .unwrap_or(WritingTone::Formal);
        tones.insert(key.to_owned(), tone);
    }
    tones
}

/// Parse user per-app category overrides from settings (`app_style_overrides`).
/// First override per case-folded app match wins.
#[must_use]
pub fn resolve_overrides(settings: &Value) -> Vec<AppStyleOverride> {
    let Some(arr) = settings
        .get("app_style_overrides")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in arr {
        if out.len() >= MAX_STYLE_OVERRIDES {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(match_raw) = obj.get("match").and_then(Value::as_str) else {
            continue;
        };
        let Some(cat_raw) = obj.get("category").and_then(Value::as_str) else {
            continue;
        };
        let match_pattern: String = match_raw
            .trim()
            .chars()
            .take(MAX_STYLE_MATCH_CHARS)
            .collect();
        let Some(category) = parse_category(cat_raw) else {
            continue;
        };
        if match_pattern.is_empty() {
            continue;
        }
        if seen.insert(match_pattern.to_lowercase()) {
            out.push(AppStyleOverride {
                match_pattern,
                category,
            });
        }
    }
    out
}

/// Resolve the category for `snapshot`, regardless of whether `app_styles_enabled` is on.
#[must_use]
pub fn category_for(snapshot: Option<&FocusSnapshot>, settings: &Value) -> Option<AppCategory> {
    let identity = snapshot?.identity.as_ref()?;
    if identity.is_self {
        return None;
    }
    let overrides = resolve_overrides(settings);
    classify_app(identity, &overrides).map(|(_, cat, _)| cat)
}

/// Resolve the active [`AppStyle`] for `snapshot`, or `None` if styles are disabled,
/// there is no identity, it is our own window, or the app is unrecognized.
#[must_use]
pub fn style_for(snapshot: Option<&FocusSnapshot>, settings: &Value) -> Option<AppStyle> {
    let enabled = settings
        .get("app_styles_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !enabled {
        return None;
    }
    let identity = snapshot?.identity.as_ref()?;
    if identity.is_self {
        return None;
    }
    let overrides = resolve_overrides(settings);
    let (app_name, category, surface) = classify_app(identity, &overrides)?;
    let tones = resolve_tones(settings);
    let tone = tones
        .get(category_str(category))
        .copied()
        .unwrap_or(WritingTone::Formal);
    Some(AppStyle {
        category,
        tone,
        app_name,
        surface,
    })
}

/// Build the AI cleanup prompt block for `style`.
/// `Formal` is the base prompt's own voice so it adds no tone sentence; terminals and code editors
/// always emit their surface rule regardless of tone.
#[must_use]
pub fn prompt_block(style: Option<&AppStyle>) -> String {
    let Some(style) = style else {
        return String::new();
    };
    let writing = match style.category {
        AppCategory::Email => "an email",
        AppCategory::Work => "a work chat message",
        AppCategory::Personal => "a personal message",
        AppCategory::Other => "a note",
    };

    let mut lines = Vec::new();
    match style.tone {
        WritingTone::Formal => {}
        WritingTone::Casual => {
            lines.push(format!(
                "Tone: casual and conversational, as in {writing}. Use sentence case and light punctuation; contractions are fine. Leave off the final period when the whole text is one short sentence. Keep the speaker's words, and add no greeting or sign-off."
            ));
        }
        WritingTone::VeryCasual => {
            lines.push(format!(
                "Tone: very casual, as in {writing} to a friend. All lowercase is fine, keep punctuation minimal and never end with a period. Keep the speaker's words and slang as spoken, and add no greeting, sign-off or emoji."
            ));
        }
    }

    match style.surface {
        AppSurface::Text => {}
        AppSurface::Terminal => {
            lines.push(
                "The text goes into a terminal: never insert line breaks, and keep any list items inline on one line."
                    .to_owned(),
            );
        }
        AppSurface::Code => {
            lines.push(
                "The text goes into a code editor: keep identifiers, file names, paths and their casing (snake_case, camelCase) exactly as written."
                    .to_owned(),
            );
        }
    }

    lines.join("\n")
}

/// Store one category's writing tone in settings, persisting all four categories.
/// Returns `true` if the tone changed or the key was newly written.
pub fn set_tone(settings: &mut Value, category: AppCategory, tone: WritingTone) -> AiResult<bool> {
    let mut tones = resolve_tones(settings);
    let key = category_str(category);
    let had_key = settings
        .as_object()
        .is_some_and(|obj| obj.contains_key("app_style_tones"));
    let changed = tones.get(key).copied() != Some(tone) || !had_key;
    tones.insert(key.to_owned(), tone);

    let mut map = Map::new();
    for (k, v) in tones {
        map.insert(k, Value::String(tone_str(v).to_owned()));
    }
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert("app_style_tones".to_owned(), Value::Object(map));
    }
    Ok(changed)
}

/// Store a per-app category override (newest first). If `category` equals the app's built-in
/// category, the override is dropped instead of stored.
pub fn set_override(
    settings: &mut Value,
    match_pattern: &str,
    category: AppCategory,
) -> AiResult<()> {
    let name: String = match_pattern
        .trim()
        .chars()
        .take(MAX_STYLE_MATCH_CHARS)
        .collect();
    if name.is_empty() {
        return Err(AiError::Validation("Choose an app and a style".to_owned()));
    }
    let folded = name.to_lowercase();
    let mut kept: Vec<AppStyleOverride> = resolve_overrides(settings)
        .into_iter()
        .filter(|ov| ov.match_pattern.to_lowercase() != folded)
        .collect();

    if builtin_category(&name) != Some(category) {
        kept.insert(
            0,
            AppStyleOverride {
                match_pattern: name,
                category,
            },
        );
    }
    kept.truncate(MAX_STYLE_OVERRIDES);

    let arr: Vec<Value> = kept
        .into_iter()
        .map(|ov| {
            let mut row = Map::new();
            row.insert("match".to_owned(), Value::String(ov.match_pattern));
            row.insert(
                "category".to_owned(),
                Value::String(category_str(ov.category).to_owned()),
            );
            Value::Object(row)
        })
        .collect();

    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert("app_style_overrides".to_owned(), Value::Array(arr));
    }
    Ok(())
}

/// Remove any saved override matching `match_pattern` (case-insensitive).
pub fn remove_override(settings: &mut Value, match_pattern: &str) {
    let key = match_pattern.trim().to_lowercase();
    let kept: Vec<Value> = resolve_overrides(settings)
        .into_iter()
        .filter(|ov| ov.match_pattern.to_lowercase() != key)
        .map(|ov| {
            let mut row = Map::new();
            row.insert("match".to_owned(), Value::String(ov.match_pattern));
            row.insert(
                "category".to_owned(),
                Value::String(category_str(ov.category).to_owned()),
            );
            Value::Object(row)
        })
        .collect();

    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert("app_style_overrides".to_owned(), Value::Array(kept));
    }
}

/// Build the surrounding caret-text context block for AI cleanup / rewrite prompts.
/// Returns `""` when no usable surrounding text is present, or when the field is a password
/// field or an excluded app.
#[must_use]
pub fn focus_prompt_block(snapshot: Option<&FocusSnapshot>) -> String {
    let Some(snap) = snapshot else {
        return String::new();
    };
    if snap.is_password_field || snap.is_excluded_app {
        return String::new();
    }
    let before = snap
        .text_before
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let after = snap
        .text_after
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (before, after) {
        (None, None) => String::new(),
        (Some(b), None) => format!(
            "Surrounding text immediately before the cursor (context only, do not repeat it):\n{b}"
        ),
        (None, Some(a)) => format!(
            "Surrounding text immediately after the cursor (context only, do not repeat it):\n{a}"
        ),
        (Some(b), Some(a)) => format!(
            "Surrounding text around the cursor (context only, do not repeat it):\nBefore cursor: {b}\nAfter cursor: {a}"
        ),
    }
}
