//! The desktop permission editor and MCP share this finite list of preferences.
//! Do not derive agent permissions from the full settings schema.
use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::settings::AppSettings;

#[derive(Debug, Deserialize, Serialize)]
pub struct Preference {
    pub key: String,
    pub label: String,
    group: String,
    #[serde(rename = "type")]
    kind: String,
    effect: String,
    #[serde(flatten)]
    constraints: BTreeMap<String, Value>,
}

pub static CONTROLS: LazyLock<Vec<Preference>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("mcp_preferences.json")).expect("bundled preference schema")
});

fn control(key: &str) -> Result<&'static Preference, String> {
    CONTROLS
        .iter()
        .find(|item| item.key == key)
        .ok_or_else(|| format!("Setting '{key}' cannot be modified over MCP."))
}

pub fn validate_setting_control(key: &str, value: &Value) -> Result<Value, String> {
    let item = control(key)?;
    let rules = &item.constraints;
    if value.is_null() && rules.get("resettable") == Some(&Value::Bool(true)) {
        return Ok(Value::Null);
    }
    let valid = match item.kind.as_str() {
        "boolean" => value.is_boolean(),
        "integer" => value.as_i64().is_some_and(|n| {
            rules
                .get("minimum")
                .and_then(Value::as_i64)
                .is_none_or(|min| n >= min)
                && rules
                    .get("maximum")
                    .and_then(Value::as_i64)
                    .is_none_or(|max| n <= max)
        }),
        "string" => value.as_str().is_some_and(|s| {
            rules
                .get("max_length")
                .and_then(Value::as_u64)
                .is_some_and(|max| s.chars().count() as u64 <= max)
        }),
        _ => false,
    };
    if !valid
        || rules
            .get("choices")
            .and_then(Value::as_array)
            .is_some_and(|list| !list.contains(value))
    {
        return Err(format!("invalid_value: Invalid value for {key}."));
    }
    Ok(value.clone())
}

pub(crate) fn patch_grants(settings: &AppSettings, patch: &Value) -> Result<Value, String> {
    let mut grants = settings.automation.mcp_writable_settings.clone();
    for (key, value) in patch
        .as_object()
        .ok_or("Expected a map of preference permissions.")?
    {
        control(key)?;
        if value
            .as_bool()
            .ok_or("Each preference permission must be true or false.")?
        {
            grants.insert(key.clone(), Value::Bool(true));
        } else {
            grants.remove(key);
        }
    }
    Ok(json!(grants))
}

pub fn writable(settings: &AppSettings) -> Vec<&str> {
    if !settings.automation.mcp_settings_access {
        return vec![];
    }
    settings
        .automation
        .mcp_writable_settings
        .iter()
        .filter(|(key, granted)| granted.as_bool() == Some(true) && control(key).is_ok())
        .map(|(key, _)| key.as_str())
        .collect()
}

fn effective_key(key: &str) -> &str {
    match key {
        // Matching an ordinary dictation still requires a local confirmation.
        "voice_routing_on_dictation" => "voice_routing_confirm_on_dictation",
        _ => key,
    }
}

pub fn describe(settings: &AppSettings) -> Value {
    let values = json!(settings);
    let grants = writable(settings);
    let rows: Vec<_> = CONTROLS
        .iter()
        .map(|control| {
            let mut row = json!(control);
            row["value"] = values[effective_key(&control.key)].clone();
            row["writable"] = Value::Bool(grants.contains(&control.key.as_str()));
            if control.key == "ui_theme" {
                row["inherited"] = Value::Bool(settings.appearance.ui_theme_inherited);
            }
            row
        })
        .collect();
    json!({"settings": rows})
}

/// The caller holds the same settings lock from permission check through save.
pub fn change(
    settings: &AppSettings,
    changes: &BTreeMap<String, Value>,
) -> Result<AppSettings, String> {
    if changes.is_empty() || changes.len() > CONTROLS.len() {
        return Err("Provide a nonempty object of supported settings.".into());
    }
    let mut next = json!(settings);
    let grants = writable(settings);
    for (key, value) in changes {
        let clean = validate_setting_control(key, value)?;
        if !grants.contains(&key.as_str()) {
            return Err(format!(
                "Setting '{key}' is not marked writable in RustyWhisper Settings > API & MCP."
            ));
        }
        if key == "ui_theme" {
            next["ui_theme_inherited"] = Value::Bool(clean.is_null());
            if clean.is_null() {
                next[key] = json!(crate::settings::UiTheme::default());
                continue;
            }
        }
        next[effective_key(key)] = clean;
    }
    let mut result: AppSettings = serde_json::from_value(next).map_err(|err| err.to_string())?;
    if changes.contains_key("streaming_enabled") {
        result.extra.remove("streaming_overlay_enabled");
        result.extra.remove("streaming_paste_enabled");
    }
    if changes.contains_key("meeting_speech_separate") {
        result.pin_meeting_host();
    }
    result.validate().map_err(|err| err.to_string())?;
    Ok(result)
}

pub fn receipt(
    before: &AppSettings,
    after: &AppSettings,
    changes: &BTreeMap<String, Value>,
) -> Value {
    let old = json!(before);
    let new = json!(after);
    let mut receipt = json!({"previous": {}, "restore": {}, "updated": {}});
    for key in changes.keys() {
        let field = effective_key(key);
        receipt["previous"][key] = old[field].clone();
        receipt["updated"][key] = new[field].clone();
        receipt["restore"][key] = if key == "ui_theme" && before.appearance.ui_theme_inherited {
            Value::Null
        } else {
            old[field].clone()
        };
    }
    receipt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_preferences_are_real_fields_and_support_the_advertised_choices() {
        let mut settings = AppSettings::default();
        settings.automation.mcp_settings_access = true;
        for pref in CONTROLS.iter() {
            assert!(
                settings
                    .automation
                    .mcp_writable_settings
                    .insert(pref.key.clone(), json!(true))
                    .is_none()
            );
        }
        let listing = describe(&settings);
        let rows = listing["settings"].as_array().unwrap();
        assert_eq!(rows.len(), 62);
        for row in rows {
            let key = row["key"].as_str().unwrap();
            assert!(row["writable"].as_bool().unwrap());
            let mut values = vec![row["value"].clone()];
            if let Some(options) = row["choices"].as_array() {
                values.extend(options.iter().cloned());
            } else if row["type"] == "boolean" {
                values.extend([json!(true), json!(false)]);
            }
            for value in values {
                let changes = BTreeMap::from([(key.to_owned(), value.clone())]);
                let new =
                    change(&settings, &changes).unwrap_or_else(|e| panic!("{key} {value} {e}"));
                assert_eq!(
                    receipt(&settings, &new, &changes)["updated"][key],
                    value,
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn imported_theme_is_an_override_only_if_it_is_valid() {
        for (raw, inherited) in [
            ("{}", true),
            (r#"{"ui_theme":"dark"}"#, false),
            (r#"{"ui_theme":"light"}"#, false),
            (r#"{"ui_theme":"invalid","ui_theme_inherited":false}"#, true),
        ] {
            let s = AppSettings::from_json_str(raw).unwrap();
            assert_eq!(s.appearance.ui_theme_inherited, inherited);
            assert_eq!(
                AppSettings::from_json_str(&json!(s).to_string()).unwrap(),
                s
            );
        }
    }

    #[test]
    fn grants_are_individual_and_an_agent_cannot_expand_them() {
        let mut settings = AppSettings::default();
        assert!(patch_grants(&settings, &json!({"mcp_enabled":true})).is_err());
        assert!(patch_grants(&settings, &json!({"ui_theme":1})).is_err());
        settings
            .automation
            .mcp_writable_settings
            .insert("ui_theme".into(), json!(true));
        let edits = BTreeMap::from([("ui_theme".into(), json!("light"))]);
        assert!(change(&settings, &edits).is_err());
        settings.automation.mcp_settings_access = true;
        let updated = change(&settings, &edits).unwrap();
        let result = receipt(&settings, &updated, &edits);
        assert_eq!(result["previous"]["ui_theme"], "dark");
        assert_eq!(result["updated"]["ui_theme"], "light");
        assert!(result["restore"]["ui_theme"].is_null());
        let restored = change(
            &updated,
            &serde_json::from_value(result["restore"].clone()).unwrap(),
        )
        .unwrap();
        assert_eq!(restored, settings);
        let mut bad = edits;
        bad.insert("auto_paste".into(), json!(false));
        assert!(change(&settings, &bad).is_err());
        settings.sanitize_for_restore();
        assert!(!settings.automation.mcp_settings_access);
        assert!(settings.automation.mcp_writable_settings.is_empty());
    }
}
