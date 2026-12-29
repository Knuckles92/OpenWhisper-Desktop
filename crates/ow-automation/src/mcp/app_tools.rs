//! Tools that need the running app: Meeting Mode, walkthroughs, models, devices, windows and
//! personalization.
//!
//! `app_tools.json` holds OpenWhisper's own names, descriptions and argument schemas. The desktop
//! app carries each one out through [`AppControlPort::call_app_tool`], after the permission named
//! there has been checked.

use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

use crate::permissions::Permission;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppTool {
    pub name: String,
    pub description: String,
    /// The switch in Settings > API & MCP this tool needs; reading lists needs none.
    pub permission: Option<Permission>,
    pub input_schema: Value,
    pub annotations: Value,
}

impl AppTool {
    #[must_use]
    pub fn is_write(&self) -> bool {
        self.annotations["readOnlyHint"] != true
    }
}

#[must_use]
pub fn app_tools() -> &'static [AppTool] {
    static TOOLS: OnceLock<Vec<AppTool>> = OnceLock::new();
    TOOLS.get_or_init(|| {
        serde_json::from_str(include_str!("app_tools.json")).expect("generated tool definitions")
    })
}

#[must_use]
pub fn find_app_tool(name: &str) -> Option<&'static AppTool> {
    app_tools().iter().find(|t| t.name == name)
}

/// Check `args` against the parts of JSON Schema the definitions use, and fill in defaults.
pub fn check_arguments(
    tool: &AppTool,
    args: &Value,
) -> Result<serde_json::Map<String, Value>, String> {
    let schema = &tool.input_schema;
    let given = args
        .as_object()
        .ok_or_else(|| "arguments must be a JSON object.".to_owned())?;
    let properties = schema["properties"].as_object();
    let known = |key: &str| properties.is_some_and(|p| p.contains_key(key));
    if let Some(unknown) = given.keys().find(|k| !known(k)) {
        return Err(format!("Unknown argument: {unknown}."));
    }
    for required in schema["required"].as_array().into_iter().flatten() {
        let key = required.as_str().unwrap_or_default();
        if !given.contains_key(key) {
            return Err(format!("{key} is required."));
        }
    }
    let mut out = serde_json::Map::new();
    for (key, rule) in properties.into_iter().flatten() {
        let value = match given.get(key) {
            Some(value) => {
                check(value, rule, schema).map_err(|why| format!("{key} {why}."))?;
                value.clone()
            }
            None => rule.get("default").cloned().unwrap_or(Value::Null),
        };
        out.insert(key.clone(), value);
    }
    Ok(out)
}

fn check(value: &Value, rule: &Value, root: &Value) -> Result<(), String> {
    if let Some(name) = rule["$ref"].as_str().and_then(|r| r.rsplit('/').next()) {
        return check(value, &root["$defs"][name], root);
    }
    if let Some(options) = rule["anyOf"].as_array() {
        let mut first = None;
        for option in options {
            match check(value, option, root) {
                Ok(()) => return Ok(()),
                Err(why) => first = first.or(Some(why)),
            }
        }
        return Err(first.unwrap_or_else(|| "has the wrong type".to_owned()));
    }
    let right_type = match rule["type"].as_str() {
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("boolean") => value.is_boolean(),
        Some("array") => value.is_array(),
        Some("object") => value.is_object(),
        Some("null") => value.is_null(),
        _ => true,
    };
    if !right_type {
        return Err(format!(
            "must be {}",
            rule["type"].as_str().unwrap_or("another type")
        ));
    }
    if let Some(choices) = rule["enum"].as_array()
        && !choices.contains(value)
    {
        let names: Vec<_> = choices.iter().filter_map(Value::as_str).collect();
        return Err(format!("must be one of: {}", names.join(", ")));
    }
    let within = |size: f64, low: &str, high: &str| {
        rule[low].as_f64().is_none_or(|min| size >= min)
            && rule[high].as_f64().is_none_or(|max| size <= max)
    };
    if let Some(text) = value.as_str()
        && !within(text.chars().count() as f64, "minLength", "maxLength")
    {
        return Err("has the wrong length".to_owned());
    }
    if let Some(number) = value.as_f64()
        && !within(number, "minimum", "maximum")
    {
        return Err("is out of range".to_owned());
    }
    if let Some(items) = value.as_array() {
        if !within(items.len() as f64, "minItems", "maxItems") {
            return Err("has the wrong number of items".to_owned());
        }
        for item in items {
            check(item, &rule["items"], root).map_err(|why| format!("has an item that {why}"))?;
        }
    }
    if let (Some(fields), Some(object)) = (rule["properties"].as_object(), value.as_object()) {
        for required in rule["required"].as_array().into_iter().flatten() {
            let key = required.as_str().unwrap_or_default();
            if !object.contains_key(key) {
                return Err(format!("needs {key}"));
            }
        }
        for (key, field) in object {
            if let Some(rule) = fields.get(key) {
                check(field, rule, root).map_err(|why| format!("{key} {why}"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_definition_loads_and_every_tool_that_changes_something_is_gated() {
        let tools = app_tools();
        assert_eq!(tools.len(), 73);
        for tool in tools {
            assert_eq!(tool.input_schema["type"], "object", "{}", tool.name);
            // Notes and tags have their own switch, checked where the tool runs.
            let annotation = tool.name.contains("annotation") || tool.name == "organize_records";
            assert!(
                !tool.is_write() || tool.permission.is_some() || annotation,
                "{} changes something without a permission",
                tool.name
            );
        }
    }

    #[test]
    fn arguments_are_checked_and_defaults_filled() {
        let check = |name: &str, args: Value| check_arguments(find_app_tool(name).unwrap(), &args);
        assert_eq!(check("list_walkthroughs", json!({})).unwrap()["limit"], 20);
        for (name, bad) in [
            ("list_walkthroughs", json!({"limit": 0})),
            ("list_walkthroughs", json!({"limit": "9"})),
            ("list_walkthroughs", json!({"what": 1})),
            ("select_model", json!({})),
            ("control_window", json!({"action": "format_disk"})),
            (
                "bulk_upsert_snippets",
                json!({"snippets": [{"trigger": "a"}]}),
            ),
        ] {
            assert!(check(name, bad.clone()).is_err(), "{name} {bad}");
        }
    }
}
