//! Saved actions and shortcut conflicts.

use super::*;

use ow_automation::actions::desktop::{ActionEdit, desktop_actions, edit_saved_action};
use ow_automation::actions::runtime::{ActionExecutionContext, ActionRun, BackgroundAction};
use ow_automation::actions::{Action, ActionKind, ActionShaping};
use ow_core::{JobId, JobSource};
use ow_platform::hotkeys::{
    ConflictBinding, ConflictKind, Vocabulary, detect_conflict, normalize_hotkey, parse_hotkey,
};
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

const RESERVED_SYSTEM_SHORTCUTS: &[&str] = &[
    "ctrl+c",
    "ctrl+v",
    "ctrl+x",
    "ctrl+a",
    "ctrl+z",
    "alt+f4",
    "ctrl+alt+delete",
    "cmd+c",
    "cmd+v",
    "cmd+x",
    "cmd+a",
    "cmd+z",
    "cmd+q",
];

impl AppController {
    /// Check a candidate hotkey against reserved OS shortcuts and all OpenWhisper bindings
    /// (dictation, command mode, meeting, walkthrough, cleanup profiles, transforms, actions).
    #[must_use]
    pub fn detect_hotkey_conflicts(
        &self,
        hotkey: &str,
        binding_id: Option<&str>,
    ) -> HotkeyConflictResult {
        let trimmed = hotkey.trim();
        if trimmed.is_empty() {
            return HotkeyConflictResult {
                normalized: String::new(),
                valid: false,
                conflicts: vec![HotkeyConflictItem {
                    severity: "error".to_owned(),
                    message: "Shortcut cannot be empty.".to_owned(),
                    conflicts_with: None,
                }],
            };
        }

        let vocab = Vocabulary::platform_default();
        let normalized = normalize_hotkey(trimmed, vocab);
        let parsed = parse_hotkey(&normalized, vocab);
        if parsed.is_empty() {
            return HotkeyConflictResult {
                normalized: trimmed.to_owned(),
                valid: false,
                conflicts: vec![HotkeyConflictItem {
                    severity: "error".to_owned(),
                    message: format!("Unrecognized shortcut: {trimmed}"),
                    conflicts_with: None,
                }],
            };
        }

        let mut conflicts = Vec::new();
        let lower_norm = normalized.to_ascii_lowercase();
        let lower_raw = trimmed.to_ascii_lowercase();
        if RESERVED_SYSTEM_SHORTCUTS.contains(&lower_norm.as_str())
            || RESERVED_SYSTEM_SHORTCUTS.contains(&lower_raw.as_str())
        {
            conflicts.push(HotkeyConflictItem {
                severity: "error".to_owned(),
                message: format!("Conflicts with reserved system shortcut ({trimmed})."),
                conflicts_with: Some("System".to_owned()),
            });
        }

        let ui = self.get_settings();
        let core = self.core_settings_snapshot();
        let mut existing = vec![
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "recordToggleHotkey".to_owned(),
                label: "Dictation Record Toggle".to_owned(),
                hotkey: ui.record_toggle_hotkey,
            },
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "commandModeHotkey".to_owned(),
                label: "Command Mode".to_owned(),
                hotkey: ui.command_mode_hotkey,
            },
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "meetingToggleHotkey".to_owned(),
                label: "Start / Stop Meeting Mode".to_owned(),
                hotkey: ui.meeting_toggle_hotkey,
            },
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "walkthroughHotkey".to_owned(),
                label: "Start / finish walkthrough".to_owned(),
                hotkey: ui.walkthrough_hotkey,
            },
        ];

        for (id, label, hotkey) in [
            (
                "pasteWalkthroughHotkey",
                "Paste latest walkthrough",
                ui.paste_walkthrough_hotkey,
            ),
            ("cancelHotkey", "Cancel", ui.cancel_hotkey),
            (
                "toggleHotkey",
                "Enable or disable hotkeys",
                ui.toggle_hotkey,
            ),
            (
                "minimizeTrayHotkey",
                "Minimize to tray",
                ui.minimize_tray_hotkey,
            ),
            ("scratchpadHotkey", "Scratchpad", ui.scratchpad_hotkey),
            (
                "routeByVoiceHotkey",
                "Route by voice",
                ui.route_by_voice_hotkey,
            ),
            (
                "pasteOriginalHotkey",
                "Paste original of last dictation",
                ui.paste_original_hotkey,
            ),
            (
                "switchLanguageHotkey",
                "Switch language",
                ui.switch_language_hotkey,
            ),
            ("screenshotHotkey", "Screenshot", ui.screenshot_hotkey),
        ] {
            existing.push(ConflictBinding {
                kind: ConflictKind::Standard,
                id: id.into(),
                label: label.into(),
                hotkey,
            });
        }

        for p in ow_ai::text::profiles::load_cleanup_profiles(&core) {
            if !p.hotkey.is_empty() {
                existing.push(ConflictBinding {
                    kind: ConflictKind::Profile,
                    id: p.id,
                    label: format!("Cleanup Profile: {}", p.name),
                    hotkey: p.hotkey,
                });
            }
        }
        for t in ow_ai::text::transforms::load_transforms(&core) {
            if !t.hotkey.is_empty() {
                existing.push(ConflictBinding {
                    kind: ConflictKind::Transform,
                    id: t.id,
                    label: format!("Text Transform: {}", t.name),
                    hotkey: t.hotkey,
                });
            }
        }

        for act in self.list_automation_actions() {
            if let Some(hk) = act.hotkey
                && !hk.trim().is_empty()
            {
                existing.push(ConflictBinding {
                    kind: ConflictKind::Action,
                    id: act.id,
                    label: format!("Action: {}", act.name),
                    hotkey: hk,
                });
            }
        }

        let exclude = binding_id.map(|bid| {
            // Imported libraries may reuse an ID across profiles, transforms and actions.
            if let Some((group, id)) = bid.split_once(':') {
                match group {
                    "profile" => return (ConflictKind::Profile, id),
                    "transform" => return (ConflictKind::Transform, id),
                    "action" => return (ConflictKind::Action, id),
                    _ => {}
                }
            }
            let kind = existing
                .iter()
                .find(|b| b.id == bid)
                .map(|b| b.kind)
                .unwrap_or(ConflictKind::Standard);
            (kind, bid)
        });

        if let Some(hit) = detect_conflict(&normalized, &existing, exclude, vocab) {
            conflicts.push(HotkeyConflictItem {
                severity: "error".to_owned(),
                message: format!("Already assigned to \"{}\".", hit.label),
                conflicts_with: Some(hit.label),
            });
        }

        if matches!(lower_raw.as_str(), "mouse4" | "mouse5" | "x1" | "x2")
            || matches!(lower_norm.as_str(), "mouse4" | "mouse5" | "x1" | "x2")
        {
            conflicts.push(HotkeyConflictItem {
                severity: "warning".to_owned(),
                message: format!(
                    "{trimmed} normally triggers browser/explorer Back or Forward navigation."
                ),
                conflicts_with: None,
            });
        }

        let valid = !conflicts.iter().any(|c| c.severity == "error");
        HotkeyConflictResult {
            normalized,
            valid,
            conflicts,
        }
    }

    fn actions_file(&self) -> PathBuf {
        self.paths.data_dir.join("automation_actions.json")
    }

    fn save_actions_locked(&self, items: &[AutomationActionItem]) {
        if !self.persist_settings {
            return;
        }
        let path = self.actions_file();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json_text) = serde_json::to_string_pretty(items) {
            let _ = fs::write(path, json_text);
        }
    }

    #[must_use]
    pub fn list_automation_actions(&self) -> Vec<AutomationActionItem> {
        let local = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        desktop_actions(&settings, local)
    }

    /// Resolve the current item so shortcut edits keep its instructions and private parameters.
    pub fn set_binding_hotkey(
        &self,
        kind: ConflictKind,
        id: &str,
        hotkey: &str,
    ) -> ControllerResult<()> {
        use ow_ai::text::{profiles, transforms};
        let group = match kind {
            ConflictKind::Profile => "profile",
            ConflictKind::Transform => "transform",
            ConflictKind::Action => {
                let base = self
                    .list_automation_actions()
                    .into_iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| ControllerError::NotFound("Action no longer exists.".into()))?
                    .to_action()
                    .normalized();
                let draft = Action {
                    hotkey: hotkey.trim().to_owned(),
                    ..base.clone()
                };
                self.save_action_edit(ActionEdit {
                    baseline: Some(base),
                    draft,
                })?;
                return Ok(());
            }
            ConflictKind::Standard => {
                return Err(ControllerError::InvalidInput(
                    "Change standard shortcuts in recording settings.".into(),
                ));
            }
        };
        let hotkey = if hotkey.trim().is_empty() {
            String::new()
        } else {
            let check = self.detect_hotkey_conflicts(hotkey, Some(&format!("{group}:{id}")));
            if let Some(problem) = check.conflicts.iter().find(|c| c.severity == "error") {
                return Err(ControllerError::InvalidInput(problem.message.clone()));
            }
            check.normalized
        };
        self.edit_settings(|settings| {
            if kind == ConflictKind::Profile {
                let mut profile =
                    profiles::find_cleanup_profile(settings, id).ok_or_else(|| {
                        ow_ai::error::AiError::Validation("Profile no longer exists.".into())
                    })?;
                profile.hotkey = hotkey;
                profiles::save_cleanup_profile(settings, &profile)
            } else {
                let mut transform = transforms::find_transform(settings, id).ok_or_else(|| {
                    ow_ai::error::AiError::Validation("Transform no longer exists.".into())
                })?;
                transform.hotkey = hotkey;
                transforms::save_transform(settings, &transform)
            }
        })
    }

    pub fn save_action_edit(&self, mut edit: ActionEdit) -> ControllerResult<Action> {
        if !edit.draft.hotkey.trim().is_empty() {
            let owner = edit.baseline.as_ref().map(|a| format!("action:{}", a.id));
            let check = self.detect_hotkey_conflicts(&edit.draft.hotkey, owner.as_deref());
            if let Some(problem) = check.conflicts.iter().find(|c| c.severity == "error") {
                return Err(ControllerError::InvalidInput(problem.message.clone()));
            }
            edit.draft.hotkey = check.normalized;
        }
        if edit.draft.kind == ActionKind::OpenUrl {
            ow_platform::launch::validate_action_link(&edit.draft.param_str("template"))
                .map_err(ControllerError::InvalidInput)?;
        }
        let mut local = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut saved = None;
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            let action = edit
                .save(&mut next, &local)
                .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
            match &action.shaping {
                ActionShaping::Profile(id)
                    if ow_ai::text::profiles::find_cleanup_profile(&next, id).is_none() =>
                {
                    return Err(ControllerError::InvalidInput(
                        "That cleanup profile no longer exists. Choose another.".into(),
                    ));
                }
                ActionShaping::Transform(id)
                    if ow_ai::text::transforms::find_transform(&next, id).is_none() =>
                {
                    return Err(ControllerError::InvalidInput(
                        "That transform no longer exists. Choose another.".into(),
                    ));
                }
                _ => {}
            }
            saved = Some(action);
            Ok(next)
        })?;
        let action = saved.expect("commit applied the edit");
        // Only retire the old desktop row once its full replacement is on disk.
        if local.iter().any(|item| item.id == action.id) {
            local.retain(|item| item.id != action.id);
            self.save_actions_locked(&local);
        }
        drop(local);
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        Ok(action)
    }

    pub fn action_signing_secret(&self, id: &str, rotate: bool) -> ControllerResult<String> {
        if !self
            .list_automation_actions()
            .iter()
            .any(|a| a.id == id && a.kind == "webhook")
        {
            return Err(ControllerError::NotFound(
                "Save the webhook action first.".into(),
            ));
        }
        self.action_runtime
            .signing_secret(id, rotate)
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))
    }

    fn edit_settings_action(&self, id: &str, enabled: Option<bool>) -> ControllerResult<()> {
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            if !edit_saved_action(&mut next, id, enabled) {
                return Err(ControllerError::NotFound(format!(
                    "Action `{id}` not found"
                )));
            }
            Ok(next)
        })?;
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        Ok(())
    }

    pub fn set_action_enabled(&self, id: &str, enabled: bool) -> ControllerResult<()> {
        let mut local = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(row) = local.iter_mut().find(|a| a.id == id) {
            row.enabled = enabled;
            self.save_actions_locked(&local);
            drop(local);
            if self.hotkey_runtime.is_running() {
                self.hotkey_runtime.sync_bindings(self);
            }
            Ok(())
        } else {
            drop(local);
            self.edit_settings_action(id, Some(enabled))
        }
    }

    pub fn upsert_automation_action(
        &self,
        input: AutomationActionInput,
    ) -> ControllerResult<AutomationActionItem> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Action name cannot be empty.".to_owned(),
            ));
        }
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("act-{}", Uuid::new_v4()));
        if let Some(mut saved) = self
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == id && a.saved.is_some())
        {
            self.edit_settings_action(&id, Some(input.enabled))?;
            saved.enabled = input.enabled;
            if let Some(original) = &mut saved.saved {
                original.enabled = input.enabled;
            }
            return Ok(saved);
        }
        let kind = input.kind.trim().to_ascii_lowercase();
        if !matches!(
            kind.as_str(),
            "copy"
                | "copy_only"
                | "clipboard"
                | "open_url"
                | "open_link"
                | "link"
                | "run_program"
                | "program"
                | "webhook"
        ) {
            return Err(ControllerError::InvalidInput(
                "Unsupported action type.".into(),
            ));
        }
        let item = AutomationActionItem {
            saved: None,
            id: id.clone(),
            name,
            kind,
            target: input.target.trim().to_owned(),
            voice_trigger: input.voice_trigger.trim().to_owned(),
            hotkey: input
                .hotkey
                .map(|h| h.trim().to_owned())
                .filter(|h| !h.is_empty()),
            require_confirmation: input.require_confirmation,
            enabled: input.enabled,
        };
        let mut guard = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.iter_mut().find(|a| a.id == id) {
            *existing = item.clone();
        } else {
            guard.insert(0, item.clone());
        }
        self.save_actions_locked(&guard);
        drop(guard);
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        Ok(item)
    }

    pub fn delete_automation_action(&self, id: &str) -> bool {
        let webhook = self
            .list_automation_actions()
            .iter()
            .any(|a| a.id == id && a.kind == "webhook");
        let removed = self.remove_action_row(id);
        if removed && webhook {
            let _ = self.action_runtime.forget_signing_secret(id);
        }
        removed
    }

    fn remove_action_row(&self, id: &str) -> bool {
        if self
            .list_automation_actions()
            .iter()
            .any(|a| a.id == id && a.saved.is_some())
        {
            return self.edit_settings_action(id, None).is_ok();
        }
        let mut guard = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = guard.len();
        guard.retain(|a| a.id != id);
        let removed = guard.len() < before;
        if removed {
            self.save_actions_locked(&guard);
        }
        drop(guard);
        if removed && self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        removed
    }

    /// Execute an action via `ActionRuntime` with `a19-confirmed-actions` desktop consent.
    pub async fn test_automation_action(
        &self,
        id: &str,
        sample_text: &str,
    ) -> ControllerResult<TestAutomationActionResult> {
        let item = self
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| ControllerError::NotFound(format!("Action `{id}` not found")))?;

        let trial = self.action_trial(&item.name, None)?;
        self.try_action(item.to_action(), sample_text, &trial.run)
            .await
    }

    fn action_trial(
        &self,
        name: &str,
        trial_id: Option<Uuid>,
    ) -> ControllerResult<BackgroundAction> {
        let id = match trial_id {
            Some(id) => id,
            None => self
                .action_runtime
                .reserve_trial(name)
                .map_err(|e| ControllerError::InvalidInput(e.into()))?,
        };
        self.action_runtime
            .begin_trial(id)
            .ok_or_else(|| ControllerError::InvalidInput("Action canceled.".into()))
    }

    pub async fn try_action_edit(
        &self,
        edit: ActionEdit,
        sample_text: &str,
        trial_id: Option<Uuid>,
    ) -> ControllerResult<TestAutomationActionResult> {
        let trial = self.action_trial(&edit.draft.name, trial_id)?;
        let original = edit.baseline.as_ref().map(|a| a.id.as_str()).unwrap_or("");
        let temporary = edit.draft.kind == ActionKind::Webhook
            && (edit.draft.id != original
                || !self
                    .list_automation_actions()
                    .iter()
                    .any(|a| a.id == original && a.kind == "webhook"));
        let mut action = edit
            .probe()
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        if temporary {
            action.id = ow_automation::actions::new_action_id();
        }
        let id = action.id.clone();
        let result = self.try_action(action, sample_text, &trial.run).await;
        if temporary {
            let _ = self.action_runtime.forget_signing_secret(&id);
        }
        result
    }

    async fn try_action(
        &self,
        mut action: Action,
        sample_text: &str,
        run: &ActionRun,
    ) -> ControllerResult<TestAutomationActionResult> {
        action.enabled = true;
        let text = if sample_text.trim().is_empty() {
            "RustyWhisper action test payload"
        } else {
            sample_text.trim()
        };
        let ctx = ActionExecutionContext {
            job_id: JobId::from(format!("act-test-{}", Uuid::new_v4())),
            source: JobSource::Ui,
            text: text.to_owned(),
            raw_text: None,
            language: String::new(),
            html: None,
            selection: None,
            app: None,
            program_words: false,
        };
        let settings = self.core_settings_snapshot();
        let outcome = self
            .action_runtime
            .execute_controlled(&action, &ctx, &settings, None, run)
            .await;

        Ok(TestAutomationActionResult {
            ok: outcome.ok,
            message: if outcome.message.is_empty() {
                if outcome.ok {
                    "Action completed.".to_owned()
                } else {
                    "Action failed.".to_owned()
                }
            } else {
                outcome.message
            },
            output: outcome.output,
            canceled: outcome.stopped,
        })
    }
}
