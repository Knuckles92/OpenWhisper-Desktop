//! Combine the Rust desktop action list with OpenWhisper settings without
//! migrating or re-serializing private parameters through the webview.
use std::collections::{BTreeMap, HashSet};

use ow_core::AppSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::catalog::{
    AGENT_ACTION_ID, Action, ActionKind, ActionPreset, ActionShaping, action_presets, load_actions,
    new_action_id, sanitize_params, save_action, validate_action,
};
use crate::error::{AutomationError, AutomationResult};

/// Mirrors `AutomationActionItem` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct DesktopAction {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub target: String,
    pub voice_trigger: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub hotkey: Option<String>,
    pub require_confirmation: bool,
    pub enabled: bool,
    /// A full Python-format action must never round-trip through the simpler
    /// editor. Keep its parameters, aliases, shaping, and output routing.
    #[serde(skip)]
    pub saved: Option<Box<Action>>,
}

impl DesktopAction {
    /// Only the agent's public name belongs on the recording overlay.
    #[must_use]
    pub fn recording_destination(&self) -> Option<String> {
        if self.kind != "agent" {
            return None;
        }
        Some(
            if super::INSTALLED_AGENTS.contains(&self.target.as_str())
                || self.target == ow_core::host_jobs::REMOTE_HOST
            {
                format!("Agent · {}", super::agent_display_name(&self.target))
            } else {
                "Agent".to_owned()
            },
        )
    }

    fn from_saved(action: Action) -> Self {
        let (kind, target) = match action.kind {
            ActionKind::CopyOnly => ("copy", String::new()),
            ActionKind::OpenUrl => ("open_url", action.param_str("template")),
            ActionKind::RunProgram => ("run_program", action.param_str("program")),
            ActionKind::Webhook => ("webhook", action.param_str("url")),
            ActionKind::InstalledAgent => ("agent", action.param_str("agent")),
            ActionKind::ClaudeChannel => ("channel", String::new()),
            ActionKind::Scripts => ("scripts", String::new()),
        };
        Self {
            id: action.id.clone(),
            name: action.name.clone(),
            kind: kind.to_owned(),
            target,
            voice_trigger: action.spoken_names.first().cloned().unwrap_or_default(),
            hotkey: (!action.hotkey.is_empty()).then(|| action.hotkey.clone()),
            require_confirmation: action.kind != ActionKind::CopyOnly,
            enabled: action.enabled,
            saved: Some(Box::new(action)),
        }
    }

    #[must_use]
    pub fn to_action(&self) -> Action {
        if let Some(saved) = &self.saved {
            return saved.as_ref().clone();
        }
        let mut params = BTreeMap::new();
        let kind = match self.kind.as_str() {
            "copy" | "copy_only" | "clipboard" => ActionKind::CopyOnly,
            "open_url" | "open_link" | "link" => {
                // Older desktop presets used double braces.
                params.insert(
                    "template".into(),
                    Value::String(self.target.replace("{{text}}", "{text}")),
                );
                ActionKind::OpenUrl
            }
            "run_program" | "program" => {
                params.insert("program".into(), Value::String(self.target.clone()));
                ActionKind::RunProgram
            }
            _ => {
                params.insert("url".into(), Value::String(self.target.clone()));
                ActionKind::Webhook
            }
        };
        params.insert(
            "require_confirmation".into(),
            Value::Bool(self.require_confirmation),
        );
        Action {
            id: self.id.clone(),
            name: self.name.clone(),
            kind,
            params,
            hotkey: self.hotkey.clone().unwrap_or_default(),
            shaping: ActionShaping::default(),
            spoken_names: (!self.voice_trigger.is_empty())
                .then(|| self.voice_trigger.clone())
                .into_iter()
                .collect(),
            description: self.voice_trigger.clone(),
            enabled: self.enabled,
        }
    }
}

/// Existing Rust overrides take precedence, including disabled entries.
#[must_use]
pub fn desktop_actions(
    settings: &AppSettings,
    mut local: Vec<DesktopAction>,
) -> Vec<DesktopAction> {
    let ids: HashSet<_> = local.iter().map(|a| a.id.clone()).collect();
    local.extend(
        load_actions(settings)
            .into_iter()
            .filter(|a| !ids.contains(&a.id))
            .map(DesktopAction::from_saved),
    );
    local
}

/// Private to the local settings editor. Public API clients only get Action::public_view().
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ActionLibrary {
    pub actions: Vec<Action>,
    pub presets: Vec<ActionPreset>,
}

impl ActionLibrary {
    pub fn new(items: &[DesktopAction]) -> Self {
        let actions = items.iter().map(|a| a.to_action().normalized()).collect();
        let mut presets = action_presets();
        for preset in &mut presets {
            preset.params = sanitize_params(preset.kind, &preset.params);
        }
        Self { actions, presets }
    }
}

/// Only fields changed by the editor replace their saved values. The list switch owns enabled.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ActionEdit {
    pub baseline: Option<Action>,
    pub draft: Action,
}

impl ActionEdit {
    pub fn probe(mut self) -> AutomationResult<Action> {
        let a = &mut self.draft;
        if a.id.is_empty() {
            a.id = new_action_id();
        }
        if a.name.trim().is_empty() {
            a.name = "Untitled action".into();
        }
        a.enabled = true;
        a.spoken_names.clear();
        a.hotkey.clear();
        validate_action(a, &[])?;
        Ok(a.normalized())
    }

    pub fn save(
        self,
        settings: &mut AppSettings,
        local: &[DesktopAction],
    ) -> AutomationResult<Action> {
        let current = desktop_actions(settings, local.to_vec());
        let existing: Vec<_> = current.iter().map(|a| a.to_action().normalized()).collect();
        let mut draft = self.draft;
        if let Some(base) = self.baseline {
            let Some(saved) = existing.iter().find(|a| a.id == base.id) else {
                return Err(AutomationError::validation(format!(
                    "{} no longer exists, so there's nothing to save these changes to.",
                    base.name
                )));
            };
            if draft.id != saved.id || draft.kind != saved.kind || base.kind != saved.kind {
                return Err(AutomationError::validation(
                    "The action changed. Reopen it and try again.",
                ));
            }
            if local.iter().any(|a| a.id == saved.id)
                && settings
                    .automation
                    .actions
                    .iter()
                    .any(|row| row["id"].as_str().map(str::trim) == Some(&saved.id))
            {
                return Err(AutomationError::validation(
                    "Two action files have this ID. Resolve the duplicate before editing.",
                ));
            }
            draft.enabled = saved.enabled;
            if draft.name == base.name {
                draft.name.clone_from(&saved.name);
            }
            if draft.description == base.description {
                draft.description.clone_from(&saved.description);
            }
            if draft.hotkey == base.hotkey {
                draft.hotkey.clone_from(&saved.hotkey);
            }
            if draft.shaping == base.shaping {
                draft.shaping.clone_from(&saved.shaping);
            }
            if draft.spoken_names == base.spoken_names {
                draft.spoken_names.clone_from(&saved.spoken_names);
            }
            for (key, value) in &saved.params {
                if draft.params.get(key) == base.params.get(key) {
                    draft.params.insert(key.clone(), value.clone());
                }
            }
        } else {
            if draft.kind != ActionKind::InstalledAgent || draft.id != AGENT_ACTION_ID {
                draft.id = new_action_id();
            }
            if existing.iter().any(|a| a.id == draft.id) {
                return Err(AutomationError::validation(
                    "This action already exists. Open it again.",
                ));
            }
        }
        validate_action(&draft, &existing)?;
        save_action(settings, draft)
    }
}

/// Only touch the flag for a toggle, leaving all original fields intact.
/// Remove all rows with a deleted ID so a duplicate cannot become active.
pub fn edit_saved_action(settings: &mut AppSettings, id: &str, enabled: Option<bool>) -> bool {
    let rows = &mut settings.automation.actions;
    let matches = |row: &Value| row["id"].as_str().map(str::trim) == Some(id);
    if let Some(enabled) = enabled {
        let Some(row) = rows.iter_mut().find(|row| {
            matches(row)
                && serde_json::from_value::<Action>((**row).clone())
                    .is_ok_and(|a| !a.name.trim().is_empty())
        }) else {
            return false;
        };
        row["enabled"] = Value::Bool(enabled);
        true
    } else {
        let len = rows.len();
        rows.retain(|row| !matches(row));
        rows.len() != len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::catalog::expand_link_template;
    use serde_json::json;

    #[test]
    fn saved_actions_keep_private_options_and_aliases_when_toggled() {
        let mut settings = AppSettings::default();
        settings.automation.actions = vec![json!({
            "id":"demo", "kind":"program", "name":"Publish", "hotkey":"ctrl+9",
            "spoken_names":["publish","post"], "shaping":"profile:brief",
            "params":{"program":"C:/private/demo.exe","args":["private"],"timeout_s":60},
            "future_field":123
        })];
        let entries = desktop_actions(&settings, vec![]);
        let action = entries[0].to_action();
        assert_eq!(action.spoken_names, ["publish", "post"]);
        assert_eq!(action.shaping.to_wire(), "profile:brief");
        assert_eq!(action.param_str_list("args"), ["private"]);
        assert!(
            !serde_json::to_string(&action.public_view())
                .unwrap()
                .contains("private")
        );
        assert!(edit_saved_action(&mut settings, "demo", Some(false)));
        assert!(!desktop_actions(&settings, vec![])[0].to_action().enabled);
        assert_eq!(settings.automation.actions[0]["future_field"], 123);
        assert!(edit_saved_action(&mut settings, "demo", None));
        assert!(desktop_actions(&settings, vec![]).is_empty());
    }

    #[test]
    fn only_a_recognized_agent_name_reaches_the_recording_badge() {
        let mut entry: DesktopAction = serde_json::from_value(json!({
            "id":"a", "name":"Ask", "kind":"agent", "target":"codex",
            "voiceTrigger":"ask", "enabled":true, "requireConfirmation":true
        }))
        .unwrap();
        assert_eq!(
            entry.recording_destination().as_deref(),
            Some("Agent · Codex")
        );
        entry.target = "private argument".into();
        assert_eq!(entry.recording_destination().as_deref(), Some("Agent"));
        entry.kind = "run_program".into();
        assert!(entry.recording_destination().is_none());
    }

    #[test]
    fn old_link_presets_expand_without_publishing_the_destination() {
        let entry: DesktopAction = serde_json::from_value(json!({
            "id":"local", "name":"Find", "kind":"open_url", "target":"https://example.com/?q={{text}}",
            "voiceTrigger":"find", "enabled":true, "requireConfirmation":true
        })).unwrap();
        let action = entry.to_action();
        assert_eq!(
            expand_link_template(&action.param_str("template"), "a b").unwrap(),
            "https://example.com/?q=a%20b"
        );
        assert!(
            !serde_json::to_string(&action.public_view())
                .unwrap()
                .contains("example.com")
        );
    }
}
