//! BackendBridge extensions and event hooks for Settings, Actions, Hooks, Plugins,
//! Transforms, Personalize/AI, MCP Setup, Storage/Backups, Logs, and Usage/Stats.
//!
//! Every command runs off the UI thread via `self.run_blocking` or `self.run_async`.

use crate::bridge::BackendBridge;
use crate::state::{AppState, ToastTone};
use crate::state_settings::{
    ActionTrialHandle, CleanupRunnerConsent, FolderPickTarget, PendingFolderChange,
    ProgramPickTarget, plugin_option_drafts,
};
use ow_ai::text::profiles::CleanupProfile;
use ow_ai::text::transforms::TextTransform;
use ow_app::controller_hooks::{HookItem, HookKind};
use ow_app::controller_plugins::PluginChange;
use ow_automation::actions::desktop::{ActionEdit, ActionLibrary};
use ow_automation::mcp::setup::McpSetupKind;
use ow_automation::plugins::MAX_PLUGIN_BYTES;
use ow_db::BackupFrequency;
use ow_db::import::ImportFolders;
use ow_platform::hotkeys::ConflictKind;
use rune::TextEdit;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) fn initialize(s: &mut AppState, bridge: &Arc<BackendBridge>) {
    s.set_deep
        .sync_runner_from_settings(&s.settings.cleanup_provider, &s.settings.cleanup_model);
    s.set_deep.mcp_port_input = TextEdit::new(s.settings.mcp_port.to_string());
    if let Some(b) = &s.backup_status {
        s.set_deep.backup_retention_input = TextEdit::new(b.retention_count.to_string());
    }
    bridge.refresh_settings_deep_all(s.set_deep.mcp_format.setup_kind());
}

pub fn on_event(s: &mut AppState, event_name: &str, _payload: &Value, _tx: &mut rune::Tx) {
    let Some(bridge) = s.backend.clone() else {
        return;
    };
    match event_name {
        "history:changed" | "meeting:updated" | "walkthrough:updated" => {
            bridge.get_usage();
        }
        "openwhisper://settings-updated" => {
            bridge.refresh_core_settings();
            bridge.list_transforms();
            bridge.action_library();
            bridge.get_hooks();
            bridge.get_plugins();
            bridge.preview_mcp_setup(s.set_deep.mcp_format.setup_kind());
        }
        "backup:changed" => {
            bridge.refresh_backup_deep();
        }
        "remote:status_changed" => {
            bridge.get_host_stats();
        }
        _ => {}
    }
}

impl BackendBridge {
    /// Batch-refresh deep Settings / Automation / Storage / Usage state off the UI thread.
    pub fn refresh_settings_deep_all(self: &Arc<Self>, mcp_kind: McpSetupKind) {
        self.get_app_info();
        self.action_library();
        self.get_hooks();
        self.get_plugins();
        self.list_transforms();
        self.refresh_core_settings();
        self.preview_mcp_setup(mcp_kind);
        self.refresh_save_folders();
        self.get_usage();
        self.get_host_stats();
    }

    // -------------------------------------------------------------------------
    // App Info & Diagnostics (`get_app_info`)
    // -------------------------------------------------------------------------

    pub fn get_app_info(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| (ctrl.app_info(), ctrl.paths().clone()),
            |s, _, (info, paths)| {
                s.set_deep.app_info.info = info;
                s.set_deep.app_info.arch = std::env::consts::ARCH.to_string();
                s.set_deep.app_info.paths = Some(paths);
                s.set_deep.app_info.loaded = true;
            },
        );
    }

    // -------------------------------------------------------------------------
    // Core Settings (`get_core_settings` / `patch_core_settings`)
    // -------------------------------------------------------------------------

    pub fn refresh_core_settings(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.get_core_settings(),
            |s, _, map| {
                s.set_deep.core = map;
            },
        );
    }

    pub fn patch_core_bool(self: &Arc<Self>, key: &'static str, value: bool) {
        self.patch_core(Map::from_iter([(key.to_string(), Value::Bool(value))]));
    }

    pub fn patch_core(self: &Arc<Self>, patch: Map<String, Value>) {
        self.run_blocking(
            move |ctrl| ctrl.patch_core_settings(&patch).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(map) => {
                    s.set_deep.core = map;
                    if let Some(b) = s.backend.clone() {
                        b.refresh_voice_routing_status();
                        b.refresh_fast_judge();
                    }
                }
                Err(err) => {
                    s.toast(err, ToastTone::Danger, tx);
                    if let Some(b) = s.backend.clone() {
                        b.refresh_core_settings();
                    }
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Actions (`action_library`, `save_action_edit`, `reserve_action_trial`,
    // `cancel_action_trial`, `try_action_edit`, `pick_action_program`,
    // `action_signing_secret`)
    // -------------------------------------------------------------------------

    pub fn action_library(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let items = ctrl.list_automation_actions();
                let library = ActionLibrary::new(&items);
                let agents = ctrl.list_installed_agents();
                (items, library, agents)
            },
            |s, _, (items, library, agents)| {
                s.automation_actions = items;
                s.set_deep.action_library = Some(library);
                s.installed_agents = agents;
                if let Some(first_avail) = s
                    .installed_agents
                    .iter()
                    .find(|a| a.available)
                    .map(|a| a.id.replace("-cli", ""))
                    && s.set_deep.selected_agent_choice.is_empty()
                {
                    s.set_deep.selected_agent_choice = first_avail;
                }
            },
        );
    }

    pub fn save_action_edit(self: &Arc<Self>, edit: ActionEdit) {
        self.run_blocking(
            move |ctrl| {
                let saved = ctrl.save_action_edit(edit).map_err(|e| e.to_string())?;
                let items = ctrl.list_automation_actions();
                let library = ActionLibrary::new(&items);
                Ok::<_, String>((saved, items, library))
            },
            |s, tx, res| match res {
                Ok((saved, items, library)) => {
                    s.automation_actions = items;
                    s.set_deep.action_library = Some(library);
                    s.set_deep.action_draft = None;
                    s.set_deep.active_action_trial = None;
                    let note = if saved.hotkey.is_empty() {
                        format!("Saved action \"{}\"", saved.name)
                    } else {
                        format!("Saved \"{}\" ({})", saved.name, saved.hotkey)
                    };
                    s.toast(note, ToastTone::Success, tx);
                }
                Err(err) => {
                    if let Some(draft) = &mut s.set_deep.action_draft {
                        draft.saving = false;
                        draft.save_error = Some(err.clone());
                    }
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn reserve_action_trial(self: &Arc<Self>, name: String) {
        self.run_blocking(
            move |ctrl| {
                let id = ctrl
                    .action_runtime()
                    .reserve_trial(&name)
                    .map_err(str::to_owned)?;
                let id_label = id.to_string();
                let cancel_fn = Arc::new(move |c: &ow_app::controller::AppController| {
                    c.action_runtime().cancel_trial(id);
                });
                let run_fn = Arc::new(
                    move |c: Arc<ow_app::controller::AppController>,
                          edit: ActionEdit,
                          sample: String| {
                        Box::pin(async move {
                            c.try_action_edit(edit, &sample, Some(id))
                                .await
                                .map_err(|e| e.to_string())
                        })
                            as std::pin::Pin<
                                Box<
                                    dyn std::future::Future<
                                            Output = Result<
                                                ow_app::controller::TestAutomationActionResult,
                                                String,
                                            >,
                                        > + Send,
                                >,
                            >
                    },
                );
                Ok::<_, String>(ActionTrialHandle::new(id_label, cancel_fn, run_fn))
            },
            |s, tx, res| match res {
                Ok(handle) => {
                    s.set_deep.active_action_trial = Some(handle);
                }
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn cancel_action_trial(self: &Arc<Self>, handle: ActionTrialHandle) {
        self.run_blocking(
            move |ctrl| {
                handle.cancel(&ctrl);
            },
            |s, tx, ()| {
                s.set_deep.active_action_trial = None;
                if let Some(draft) = &mut s.set_deep.action_draft {
                    draft.trial_busy = false;
                    draft.trial_status = Some("Test stopped.".into());
                }
                s.set_deep.agent_card_message = Some("Test stopped.".into());
                s.toast("Action test canceled", ToastTone::Info, tx);
            },
        );
    }

    pub fn try_action_edit(
        self: &Arc<Self>,
        edit: ActionEdit,
        sample_text: String,
        existing_trial: Option<ActionTrialHandle>,
    ) {
        let ctrl = Arc::clone(self.controller());
        let bridge = Arc::clone(self);
        self.run_async(
            async move {
                let handle = if let Some(h) = existing_trial {
                    h
                } else {
                    let id = ctrl
                        .action_runtime()
                        .reserve_trial(&edit.draft.name)
                        .map_err(str::to_owned)?;
                    let id_label = id.to_string();
                    let cancel_fn = Arc::new(move |c: &ow_app::controller::AppController| {
                        c.action_runtime().cancel_trial(id);
                    });
                    let run_fn = Arc::new(
                        move |c: Arc<ow_app::controller::AppController>,
                              ed: ActionEdit,
                              sample: String| {
                            Box::pin(async move {
                                c.try_action_edit(ed, &sample, Some(id))
                                    .await
                                    .map_err(|e| e.to_string())
                            })
                                as std::pin::Pin<
                                    Box<
                                        dyn std::future::Future<
                                                Output = Result<
                                                    ow_app::controller::TestAutomationActionResult,
                                                    String,
                                                >,
                                            > + Send,
                                    >,
                                >
                        },
                    );
                    let h = ActionTrialHandle::new(id_label, cancel_fn, run_fn);
                    let h_for_ui = h.clone();
                    bridge.update_ui(move |s, _| {
                        s.set_deep.active_action_trial = Some(h_for_ui);
                    });
                    h
                };
                handle.run(ctrl, edit, sample_text).await
            },
            |s, tx, res| {
                s.set_deep.active_action_trial = None;
                match res {
                    Ok(out) => {
                        let summary = match out.output.as_deref() {
                            Some(body) if !body.trim().is_empty() => {
                                format!("{}\n{}", out.message, body.trim())
                            }
                            _ => out.message.clone(),
                        };
                        let clipped: String = summary.chars().take(500).collect();
                        if let Some(draft) = &mut s.set_deep.action_draft {
                            draft.trial_busy = false;
                            if out.ok {
                                draft.trial_status = Some(clipped.clone());
                                draft.trial_error = None;
                            } else {
                                draft.trial_status = None;
                                draft.trial_error = Some(clipped.clone());
                            }
                        } else {
                            s.set_deep.agent_card_message = Some(clipped.clone());
                        }
                        let tone = if out.ok {
                            ToastTone::Success
                        } else if out.canceled {
                            ToastTone::Info
                        } else {
                            ToastTone::Warning
                        };
                        s.toast(out.message, tone, tx);
                    }
                    Err(err) => {
                        if let Some(draft) = &mut s.set_deep.action_draft {
                            draft.trial_busy = false;
                            draft.trial_status = None;
                            draft.trial_error = Some(err.clone());
                        } else {
                            s.set_deep.agent_card_message = Some(err.clone());
                        }
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn pick_action_program(self: &Arc<Self>, target: ProgramPickTarget) {
        let pick_target = target.clone();
        self.run_blocking(
            move |_ctrl| match pick_target {
                ProgramPickTarget::PluginLocalFile => ow_app::adapters::pick_plugin_file(),
                ProgramPickTarget::BackupArchive => ow_app::adapters::pick_backup_archive(),
                ProgramPickTarget::ActionEditor | ProgramPickTarget::HookEditor => {
                    ow_app::adapters::pick_action_program()
                }
            },
            move |s, tx, res| match res {
                Ok(Some(path)) => match target {
                    ProgramPickTarget::ActionEditor => {
                        if let Some(draft) = &mut s.set_deep.action_draft {
                            draft.program = TextEdit::new(&path);
                        }
                    }
                    ProgramPickTarget::HookEditor => {
                        if let Some(ed) = &mut s.set_deep.hook_editor {
                            ed.program = TextEdit::new(&path);
                        }
                    }
                    ProgramPickTarget::BackupArchive => {
                        s.set_deep.restore_path_input = TextEdit::new(&path);
                        if let Some(b) = s.backend.clone() {
                            b.inspect_backup(path);
                        }
                    }
                    ProgramPickTarget::PluginLocalFile => {
                        s.set_deep.plugin_local_path = TextEdit::new(&path);
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.plugin_busy = true;
                            b.add_plugin_from_file(path);
                        }
                    }
                },
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn action_signing_secret(self: &Arc<Self>, id: String, rotate: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.action_signing_secret(&id, rotate)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                if let Some(draft) = &mut s.set_deep.action_draft {
                    draft.confirm_rotate_secret = false;
                }
                match res {
                    Ok(secret) => {
                        tx.copy(secret);
                        let msg = if rotate {
                            "New signing secret copied to clipboard. Update your receiver."
                        } else {
                            "Signing secret copied to clipboard."
                        };
                        s.set_deep.action_secret_notice = Some(msg.to_string());
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Hooks (`get_hooks`, `save_hook`, `delete_hook`, `test_hook`, `webhook_secret`)
    // -------------------------------------------------------------------------

    pub fn get_hooks(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.hooks_state(),
            |s, _, state| {
                s.hooks_state = Some(state);
            },
        );
    }

    pub fn save_hook(self: &Arc<Self>, item: HookItem) {
        self.run_blocking(
            move |ctrl| ctrl.save_hook(item).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(state) => {
                    s.hooks_state = Some(state);
                    s.set_deep.hook_editor = None;
                    s.toast("Hook saved", ToastTone::Success, tx);
                }
                Err(err) => {
                    if let Some(ed) = &mut s.set_deep.hook_editor {
                        ed.saving = false;
                        ed.error = Some(err.clone());
                    }
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn delete_hook(self: &Arc<Self>, kind: HookKind, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.delete_hook(kind, &id).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(state) => {
                    s.hooks_state = Some(state);
                    s.set_deep.hook_editor = None;
                    s.toast("Hook deleted", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn test_hook(self: &Arc<Self>, kind: HookKind, id: String) {
        let ctrl = Arc::clone(self.controller());
        let check_id = id.clone();
        self.run_async(
            async move { ctrl.test_hook(kind, &id).await.map_err(|e| e.to_string()) },
            move |s, tx, res| {
                s.set_deep.hook_testing_id = None;
                match res {
                    Ok(state) => {
                        let last = state
                            .recent
                            .get(&check_id)
                            .and_then(|rows| rows.first())
                            .cloned();
                        s.hooks_state = Some(state);
                        if let Some(r) = last {
                            s.toast(
                                r.message,
                                if r.ok {
                                    ToastTone::Success
                                } else {
                                    ToastTone::Warning
                                },
                                tx,
                            );
                        } else {
                            s.toast("Hook test completed", ToastTone::Info, tx);
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn webhook_secret(self: &Arc<Self>, id: String, make_new: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.webhook_secret(&id, make_new)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                if let Some(ed) = &mut s.set_deep.hook_editor {
                    ed.confirm_rotate_secret = false;
                }
                match res {
                    Ok(secret) => {
                        tx.copy(secret);
                        s.toast(
                            if make_new {
                                "New webhook signing secret copied"
                            } else {
                                "Webhook signing secret copied"
                            },
                            ToastTone::Success,
                            tx,
                        );
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Plugins (`get_plugins`, `add_plugin`, `add_plugin_from_github`,
    // `change_plugin`, `disable_plugins`)
    // -------------------------------------------------------------------------

    pub fn get_plugins(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.plugins_state(),
            |s, _, state| {
                s.plugins_state = Some(state);
            },
        );
    }

    pub fn add_plugin(self: &Arc<Self>, source: String) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move { ctrl.add_plugin(&source).await.map_err(|e| e.to_string()) },
            |s, tx, res| {
                s.set_deep.plugin_busy = false;
                match res {
                    Ok(state) => {
                        let added = state.plugins.last().cloned();
                        s.plugins_state = Some(state);
                        s.set_deep.plugin_local_path = TextEdit::new("");
                        s.set_deep.plugin_error = None;
                        if let Some(p) = added {
                            s.set_deep.plugin_option_drafts = plugin_option_drafts(&p.plugin);
                            s.set_deep.plugin_details_id = Some(p.plugin.id.clone());
                            s.toast(
                                format!(
                                    "Added plugin \"{}\". Review details before turning it on.",
                                    p.plugin.name
                                ),
                                ToastTone::Success,
                                tx,
                            );
                        }
                    }
                    Err(err) => {
                        s.set_deep.plugin_error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn add_plugin_from_file(self: &Arc<Self>, path: String) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let p = PathBuf::from(path.trim());
                let is_py = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("py"));
                if !is_py {
                    return Err("Choose a .py plugin file.".to_string());
                }
                let bytes = tokio::task::spawn_blocking(move || std::fs::read(&p))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| format!("Could not read plugin file: {e}"))?;
                if bytes.len() > MAX_PLUGIN_BYTES {
                    return Err("Choose a plugin file no larger than 32 KB.".to_string());
                }
                let source = String::from_utf8(bytes)
                    .map_err(|_| "Plugin file must be valid UTF-8 text.".to_string())?;
                ctrl.add_plugin(&source).await.map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.plugin_busy = false;
                match res {
                    Ok(state) => {
                        let added = state.plugins.last().cloned();
                        s.plugins_state = Some(state);
                        s.set_deep.plugin_local_path = TextEdit::new("");
                        s.set_deep.plugin_error = None;
                        if let Some(p) = added {
                            s.set_deep.plugin_option_drafts = plugin_option_drafts(&p.plugin);
                            s.set_deep.plugin_details_id = Some(p.plugin.id.clone());
                            s.toast(
                                format!(
                                    "Added plugin \"{}\". Review details before turning it on.",
                                    p.plugin.name
                                ),
                                ToastTone::Success,
                                tx,
                            );
                        }
                    }
                    Err(err) => {
                        s.set_deep.plugin_error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn add_plugin_from_github(self: &Arc<Self>, url: String) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.add_plugin_from_github(&url)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.plugin_busy = false;
                match res {
                    Ok(state) => {
                        let added = state.plugins.last().cloned();
                        s.plugins_state = Some(state);
                        s.set_deep.plugin_github_url = TextEdit::new("");
                        s.set_deep.plugin_error = None;
                        if let Some(p) = added {
                            s.set_deep.plugin_option_drafts = plugin_option_drafts(&p.plugin);
                            s.set_deep.plugin_details_id = Some(p.plugin.id.clone());
                            s.toast(
                                format!(
                                    "Added \"{}\" from GitHub. Review details before turning it on.",
                                    p.plugin.name
                                ),
                                ToastTone::Success,
                                tx,
                            );
                        }
                    }
                    Err(err) => {
                        s.set_deep.plugin_error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn change_plugin(self: &Arc<Self>, id: String, digest: String, change: PluginChange) {
        let removed = matches!(change, PluginChange::Remove);
        let saved_opts = matches!(change, PluginChange::Options { .. });
        let turned_on = matches!(change, PluginChange::TurnOn);
        let id_check = id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.change_plugin(&id, &digest, change)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| match res {
                Ok(state) => {
                    s.plugins_state = Some(state);
                    s.set_deep.plugin_trust_confirm = None;
                    s.set_deep.plugin_remove_confirm = None;
                    if removed && s.set_deep.plugin_details_id.as_deref() == Some(id_check.as_str())
                    {
                        s.set_deep.plugin_details_id = None;
                    }
                    let msg = if removed {
                        "Plugin removed"
                    } else if saved_opts {
                        "Plugin options saved"
                    } else if turned_on {
                        "Plugin enabled"
                    } else {
                        "Plugin disabled"
                    };
                    s.toast(msg, ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn disable_plugins(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.disable_plugins().map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(state) => {
                    s.plugins_state = Some(state);
                    s.toast("All plugins turned off", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    // -------------------------------------------------------------------------
    // Text Transforms (`list_transforms`, `save_transform`, `delete_transform`)
    // -------------------------------------------------------------------------

    pub fn list_transforms(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.list_transforms(),
            |s, _, items| {
                s.set_deep.transforms = items;
            },
        );
    }

    pub fn save_transform(self: &Arc<Self>, transform: TextTransform) {
        self.run_blocking(
            move |ctrl| ctrl.save_transform(&transform).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(items) => {
                    s.set_deep.transforms = items;
                    s.set_deep.transform_editing_id = None;
                    s.set_deep.transform_name_input = TextEdit::new("");
                    s.set_deep.transform_inst_input = TextEdit::new("");
                    s.set_deep.transform_hotkey_input = TextEdit::new("");
                    s.toast("Text transform saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_transform(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.delete_transform(&id).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(items) => {
                    s.set_deep.transforms = items;
                    s.toast("Transform removed", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    // -------------------------------------------------------------------------
    // Personalize & AI (`set_dictionary_starred`, `try_cleanup_profile`,
    // `apply_cleanup_runner`, `verify_api_key`, `set_binding_hotkey`,
    // `set_hotkey_capture`)
    // -------------------------------------------------------------------------

    pub fn set_dictionary_starred(self: &Arc<Self>, id: String, starred: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.set_dictionary_starred(&id, starred)
                    .and_then(|_| ctrl.list_dictionary())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => s.dictionary = list,
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn try_cleanup_profile(self: &Arc<Self>, words: String, profile: CleanupProfile) {
        self.run_blocking(
            move |ctrl| {
                ctrl.try_cleanup_profile(&words, &profile)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                if let Some(trial) = &mut s.set_deep.profile_trial {
                    trial.busy = false;
                    match res {
                        Ok(out) => {
                            trial.output = Some(out);
                            trial.error = None;
                        }
                        Err(err) => {
                            trial.error = Some(err.clone());
                            s.toast(err, ToastTone::Danger, tx);
                        }
                    }
                }
            },
        );
    }

    pub fn apply_cleanup_runner(
        self: &Arc<Self>,
        provider: String,
        model: String,
        agent_id: Option<String>,
        consent_approved: bool,
    ) {
        let prov_clone = provider.clone();
        let model_clone = model.clone();
        let agent_clone = agent_id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.apply_cleanup_runner(provider, model, agent_id, consent_approved)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.set_deep.cleanup_runner_busy = false;
                match res {
                    Ok(out) => {
                        if out.requires_consent && !consent_approved {
                            s.set_deep.cleanup_runner_consent = Some(CleanupRunnerConsent {
                                destination_label: out.destination_label,
                                provider: prov_clone,
                                model: model_clone,
                                agent_id: agent_clone,
                            });
                            return;
                        }
                        s.set_deep.cleanup_runner_consent = None;
                        if out.applied {
                            s.settings = out.settings;
                            s.set_deep.sync_runner_from_settings(
                                &s.settings.cleanup_provider,
                                &s.settings.cleanup_model,
                            );
                            s.toast(
                                format!("Applied cleanup runner: {}", out.destination_label),
                                ToastTone::Success,
                                tx,
                            );
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn verify_api_key(self: &Arc<Self>, provider: String, base_url: Option<String>) {
        let ctrl = Arc::clone(self.controller());
        let prov_key = provider.clone();
        self.run_async(
            async move { ctrl.verify_api_key(&provider, base_url).await },
            move |s, tx, result| {
                s.set_deep.api_key_verifying = None;
                let ok = result.valid;
                let msg = result.message.clone();
                s.set_deep
                    .api_key_verify_results
                    .insert(prov_key.clone(), result);
                s.toast(
                    format!("{prov_key}: {msg}"),
                    if ok {
                        ToastTone::Success
                    } else {
                        ToastTone::Danger
                    },
                    tx,
                );
            },
        );
    }

    pub fn set_binding_hotkey(self: &Arc<Self>, kind: ConflictKind, id: String, hotkey: String) {
        let hk_display = hotkey.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.set_binding_hotkey(kind, &id, &hotkey)
                    .map_err(|e| e.to_string())?;
                let profiles = ctrl.list_cleanup_profiles();
                let transforms = ctrl.list_transforms();
                let actions = ctrl.list_automation_actions();
                let library = ActionLibrary::new(&actions);
                Ok::<_, String>((profiles, transforms, actions, library))
            },
            move |s, tx, res| {
                if let Some(b) = s.backend.clone() {
                    b.set_hotkey_capture(false);
                }
                match res {
                    Ok((profiles, transforms, actions, library)) => {
                        s.profiles = profiles.profiles;
                        s.selected_profile_id = profiles.selected_id;
                        s.set_deep.transforms = transforms;
                        s.automation_actions = actions;
                        s.set_deep.action_library = Some(library);
                        s.set_deep.binding_hotkey_modal = None;
                        let msg = if hk_display.trim().is_empty() {
                            "Shortcut cleared".to_string()
                        } else {
                            format!("Shortcut set to {hk_display}")
                        };
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => {
                        if let Some(m) = &mut s.set_deep.binding_hotkey_modal {
                            m.saving = false;
                            m.error = Some(err.clone());
                        }
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn set_hotkey_capture(self: &Arc<Self>, capturing: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.hotkey_backend().set_capturing(capturing);
            },
            |_, _, ()| {},
        );
    }

    // -------------------------------------------------------------------------
    // MCP (`preview_mcp_setup`, `copy_mcp_setup`)
    // -------------------------------------------------------------------------

    pub fn preview_mcp_setup(self: &Arc<Self>, kind: McpSetupKind) {
        self.run_blocking(
            move |ctrl| {
                let local = ctrl
                    .servers()
                    .meeting_agent_access(&ctrl.core_settings_snapshot());
                kind.preview(&local.url, &ow_remote::wire::local_hostname())
            },
            |s, _, preview| {
                s.set_deep.mcp_preview_text = preview;
            },
        );
    }

    pub fn copy_mcp_setup(self: &Arc<Self>, kind: McpSetupKind, expected_url: String) {
        self.run_blocking(
            move |ctrl| ctrl.copy_mcp_setup(kind, &expected_url),
            move |s, tx, res| {
                s.set_deep.mcp_busy = false;
                match res {
                    Ok(()) => {
                        let msg = if kind == McpSetupKind::Token {
                            "MCP access token copied to clipboard."
                        } else {
                            "MCP setup copied with your access token."
                        };
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Storage, Backups, Restore, Save Folders, Reset & Logs
    // (`create_backup`, `inspect_backup`, `set_backup_schedule`,
    // `stage_backup_restore`, `stage_restore`, `pick_folder`,
    // `set_save_folder`, `reset_settings`, `open_logs_folder`, `reveal_log_export`)
    // -------------------------------------------------------------------------

    pub fn refresh_backup_deep(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.backup_status().ok(),
            |s, _, status| {
                if let Some(st) = &status {
                    s.set_deep.backup_retention_input =
                        TextEdit::new(st.retention_count.to_string());
                }
                s.backup_status = status;
            },
        );
    }

    pub fn create_backup(
        self: &Arc<Self>,
        destination: Option<String>,
        include_recordings: Option<bool>,
        include_audio: Option<bool>,
    ) {
        self.run_blocking(
            move |ctrl| {
                let dest = destination
                    .filter(|p| !p.trim().is_empty())
                    .map(PathBuf::from);
                let include = include_recordings.or(include_audio).unwrap_or(true);
                let info = ctrl
                    .create_backup_info(dest, include)
                    .map_err(|e| e.to_string())?;
                let status = ctrl.backup_status().ok();
                Ok::<_, String>((info, status))
            },
            |s, tx, res| {
                s.set_deep.backup_busy = false;
                match res {
                    Ok((info, status)) => {
                        if let Some(st) = &status {
                            s.set_deep.backup_retention_input =
                                TextEdit::new(st.retention_count.to_string());
                        }
                        s.backup_status = status;
                        s.set_deep.restore_path_input =
                            TextEdit::new(if info.file_path.is_empty() {
                                info.file_name.clone()
                            } else {
                                info.file_path.clone()
                            });
                        let fname = info.file_name.clone();
                        s.set_deep.inspected_backup = Some(info);
                        s.toast(format!("Created backup {fname}"), ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn save_backup_archive_dialog(self: &Arc<Self>, include_recordings: bool) {
        self.run_blocking(
            move |ctrl| {
                let created = ctrl
                    .save_backup_archive(include_recordings)
                    .map_err(|e| e.to_string())?;
                let status = ctrl.backup_status().ok();
                Ok::<_, String>((created, status))
            },
            |s, tx, res| {
                s.set_deep.backup_busy = false;
                match res {
                    Ok((Some(info), status)) => {
                        s.backup_status = status;
                        s.set_deep.restore_path_input =
                            TextEdit::new(if info.file_path.is_empty() {
                                info.file_name.clone()
                            } else {
                                info.file_path.clone()
                            });
                        let fname = info.file_name.clone();
                        s.set_deep.inspected_backup = Some(info);
                        s.toast(format!("Saved backup {fname}"), ToastTone::Success, tx);
                    }
                    Ok((None, status)) => {
                        if status.is_some() {
                            s.backup_status = status;
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn inspect_backup(self: &Arc<Self>, path: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.inspect_backup_info(Path::new(path.trim()))
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(info) => {
                    s.set_deep.inspected_backup = Some(info);
                    s.set_deep.restore_staged_message = None;
                }
                Err(err) => {
                    s.set_deep.inspected_backup = None;
                    s.toast(format!("Inspect failed: {err}"), ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn set_backup_schedule(
        self: &Arc<Self>,
        frequency: BackupFrequency,
        retention_count: usize,
        destination: String,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.set_backup_schedule(frequency, retention_count, destination.trim().into())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(status) => {
                    s.set_deep.backup_retention_input =
                        TextEdit::new(status.retention_count.to_string());
                    s.set_deep.backup_schedule_error = None;
                    s.backup_status = Some(status);
                    s.toast("Backup schedule saved", ToastTone::Success, tx);
                }
                Err(err) => {
                    s.set_deep.backup_schedule_error = Some(err.clone());
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn stage_backup_restore(self: &Arc<Self>, path: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.stage_backup_restore(Path::new(path.trim()))
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.restore_confirm_open = false;
                match res {
                    Ok(out) => {
                        s.set_deep.restore_staged_message = Some(out.message.clone());
                        s.toast(
                            "Sanitized restore staged for next restart",
                            ToastTone::Success,
                            tx,
                        );
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn stage_restore(self: &Arc<Self>, path: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.stage_restore(Path::new(path.trim()))
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.restore_confirm_open = false;
                match res {
                    Ok(outcome) => {
                        let msg = format!(
                            "Staged restore '{}' into {}. Restart RustyWhisper to apply.",
                            outcome.stage_name, outcome.stage_dir
                        );
                        s.set_deep.restore_staged_message = Some(msg.clone());
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn pick_folder(self: &Arc<Self>, target: FolderPickTarget) {
        self.run_blocking(
            |ctrl| ctrl.pick_folder().map_err(|e| e.to_string()),
            move |s, tx, res| match res {
                Ok(Some(path)) => match target {
                    FolderPickTarget::SaveFolder { kind, label } => {
                        s.set_deep.pending_folder_change =
                            Some(PendingFolderChange { kind, label, path });
                    }
                    FolderPickTarget::BackupDestination => {
                        let freq = s
                            .backup_status
                            .as_ref()
                            .map_or(BackupFrequency::Daily, |b| b.frequency);
                        let retention = s
                            .set_deep
                            .backup_retention_input
                            .text
                            .trim()
                            .parse::<usize>()
                            .unwrap_or_else(|_| {
                                s.backup_status.as_ref().map_or(7, |b| b.retention_count)
                            })
                            .clamp(1, 100);
                        if let Some(b) = s.backend.clone() {
                            b.set_backup_schedule(freq, retention, path);
                        }
                    }
                    FolderPickTarget::BackupManualDestination => {
                        let dest = PathBuf::from(&path)
                            .join("RustyWhisper-backup.owbackup")
                            .display()
                            .to_string();
                        s.set_deep.backup_custom_dest = TextEdit::new(dest);
                    }
                    FolderPickTarget::ActionWorkingFolder => {
                        if let Some(draft) = &mut s.set_deep.action_draft {
                            draft.agent_folder = TextEdit::new(&path);
                        }
                    }
                    FolderPickTarget::MeetingKnowledge => s.save_core_all([
                        ("meeting_context_folder_enabled", true.into()),
                        ("meeting_context_folder_path", path.into()),
                    ]),
                    FolderPickTarget::ProfileImportSource => {
                        s.set_deep.profile_import_path = TextEdit::new(&path);
                        s.set_deep.profile_import_entries = None;
                        s.set_deep.profile_import_status = None;
                        if let Some(b) = s.backend.clone() {
                            b.inspect_profile_import(path);
                        }
                    }
                    FolderPickTarget::ProfileImportCustom(kind) => match kind.as_str() {
                        "meetings" => {
                            s.set_deep.profile_import_selected.meetings = Some(PathBuf::from(path))
                        }
                        "recordings" => {
                            s.set_deep.profile_import_selected.recordings =
                                Some(PathBuf::from(path))
                        }
                        "captures" => {
                            s.set_deep.profile_import_selected.captures = Some(PathBuf::from(path))
                        }
                        _ => {}
                    },
                },
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn refresh_save_folders(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.describe_save_folders(),
            |s, _, folders| {
                s.save_folders = Some(folders);
            },
        );
    }

    pub fn set_save_folder(self: &Arc<Self>, kind: String, path: String, move_existing: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.set_save_folder(&kind, &path, move_existing)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.folder_busy = false;
                s.set_deep.pending_folder_change = None;
                match res {
                    Ok(state) => {
                        let moved =
                            state.moved.recordings + state.moved.meetings + state.moved.captures;
                        s.save_folders = Some(state);
                        let msg = if moved > 0 {
                            format!("Save folder updated. Moved {moved} item(s).")
                        } else {
                            "Save folder updated.".to_string()
                        };
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn reset_settings(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let next = ctrl.reset_settings().map_err(|e| e.to_string())?;
                let core = ctrl.get_core_settings();
                let profiles = ctrl.list_cleanup_profiles();
                let transforms = ctrl.list_transforms();
                Ok::<_, String>((next, core, profiles, transforms))
            },
            |s, tx, res| {
                s.set_deep.reset_settings_confirm_open = false;
                match res {
                    Ok((next, core, profiles, transforms)) => {
                        s.look =
                            ow_app::controller::parse_recording_overlay_look(&next.overlay_look);
                        s.settings = next;
                        s.apply_theme_from_settings();
                        s.custom_prompt_input = TextEdit::new(&s.settings.cleanup_custom_prompt);
                        s.set_deep.sync_runner_from_settings(
                            &s.settings.cleanup_provider,
                            &s.settings.cleanup_model,
                        );
                        s.set_deep.core = core;
                        s.profiles = profiles.profiles;
                        s.selected_profile_id = profiles.selected_id;
                        s.set_deep.transforms = transforms;
                        s.toast("Settings restored to defaults", ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn open_logs_folder(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let file = ow_app::logging::log_file(ctrl.paths());
                ow_app::logging::reveal(&file)
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn reveal_log_export(self: &Arc<Self>, exported_path: Option<PathBuf>) {
        self.run_blocking(
            move |ctrl| {
                let target = exported_path
                    .filter(|p| p.exists())
                    .unwrap_or_else(|| ow_app::logging::log_file(ctrl.paths()));
                ow_app::logging::reveal(&target)
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn inspect_profile_import(self: &Arc<Self>, source_path: String) {
        self.run_blocking(
            move |_ctrl| {
                let source =
                    ow_db::inspect_import_source(&source_path, ow_core::AppIdentity::openwhisper())
                        .ok_or_else(|| {
                            "Choose a folder containing OpenWhisper data.".to_string()
                        })?;
                Ok::<_, String>((source.history_entries, source.suggested_folders))
            },
            |s, tx, res| {
                s.set_deep.profile_import_busy = false;
                match res {
                    Ok((entries, folders)) => {
                        s.set_deep.profile_import_entries = Some(entries);
                        s.set_deep.profile_import_suggested = Some(folders);
                        s.set_deep.profile_import_status =
                            Some(format!("Found {entries} transcript(s) ready to import."));
                    }
                    Err(err) => {
                        s.set_deep.profile_import_entries = None;
                        s.set_deep.profile_import_status = Some(err.clone());
                        s.toast(err, ToastTone::Warning, tx);
                    }
                }
            },
        );
    }

    pub fn run_profile_import(self: &Arc<Self>, source_path: String, folders: ImportFolders) {
        self.run_blocking(
            move |ctrl| {
                ctrl.import_openwhisper_data(Path::new(source_path.trim()), folders)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.profile_import_busy = false;
                match res {
                    Ok(out) => {
                        let msg = format!(
                            "Ready on restart: {} transcript(s), {} meeting(s), {} dictionary word(s).",
                            out.imported_entries, out.imported_meetings, out.imported_dictionary
                        );
                        s.set_deep.profile_import_status = Some(msg.clone());
                        s.toast(
                            "Import staged. Restart RustyWhisper to apply.",
                            ToastTone::Success,
                            tx,
                        );
                    }
                    Err(err) => {
                        s.set_deep.profile_import_status = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Usage & Stats (`get_usage`, `reset_usage`; host stats live on `bridge_remote`)
    // -------------------------------------------------------------------------

    pub fn get_usage(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let usage = ctrl.get_usage().map_err(|e| e.to_string())?;
                let stats = ctrl.get_stats_summary().ok();
                let breakdown = ctrl.get_app_breakdown_stats().unwrap_or_default();
                Ok::<_, String>((usage, stats, breakdown))
            },
            |s, _tx, res| {
                s.set_deep.stats_loading = false;
                match res {
                    Ok((usage, stats, breakdown)) => {
                        s.set_deep.usage = Some(usage);
                        s.set_deep.stats_error = None;
                        if let Some(st) = stats {
                            s.stats = st;
                        }
                        s.app_breakdown = breakdown;
                    }
                    Err(err) => {
                        s.set_deep.stats_error = Some(err);
                    }
                }
            },
        );
    }

    pub fn reset_usage(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let usage = ctrl.reset_usage().map_err(|e| e.to_string())?;
                let stats = ctrl.get_stats_summary().ok();
                let breakdown = ctrl.get_app_breakdown_stats().unwrap_or_default();
                Ok::<_, String>((usage, stats, breakdown))
            },
            |s, tx, res| {
                s.set_deep.stats_confirm_reset = false;
                match res {
                    Ok((usage, stats, breakdown)) => {
                        s.set_deep.usage = Some(usage);
                        if let Some(st) = stats {
                            s.stats = st;
                        }
                        s.app_breakdown = breakdown;
                        s.toast(
                            "Stats reset. History and recordings were kept.",
                            ToastTone::Info,
                            tx,
                        );
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Phase 5: Custom Text Endpoints, Fast Judge, Custom Speech, Rule Dictation,
    // Dictionary Corrections, Snippet Hints, MCP Connections & Hotkey Reset
    // -------------------------------------------------------------------------

    pub fn list_text_endpoints(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.list_text_endpoints(),
            |s, _, list| s.set_deep.text_endpoints = list,
        );
    }

    pub fn save_text_endpoint(self: &Arc<Self>, edit: ow_ai::llm::endpoints::TextEndpointEdit) {
        self.run_blocking(
            move |ctrl| ctrl.save_text_endpoint(edit).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(ep) => {
                    s.set_deep.text_ep_name = TextEdit::new("");
                    s.set_deep.text_ep_url = TextEdit::new("");
                    s.set_deep.text_ep_key_env = TextEdit::new("");
                    s.toast(
                        format!("Saved endpoint {}", ep.name),
                        ToastTone::Success,
                        tx,
                    );
                    if let Some(b) = s.backend.clone() {
                        b.list_text_endpoints();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_text_endpoint(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.delete_text_endpoint(&id).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(_) => {
                    s.toast("Deleted text endpoint", ToastTone::Info, tx);
                    if let Some(b) = s.backend.clone() {
                        b.list_text_endpoints();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn detect_local_text_servers(self: &Arc<Self>) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.detect_local_text_servers()
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.detecting_text_servers = false;
                match res {
                    Ok(map) => {
                        let count = map.len();
                        s.set_deep.detected_text_servers = map;
                        s.toast(
                            if count == 0 {
                                "No local LLM servers detected (Ollama / LM Studio)".to_string()
                            } else {
                                format!("Detected {count} local LLM server(s)")
                            },
                            ToastTone::Info,
                            tx,
                        );
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn refresh_fast_judge(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.fast_judge_options(),
            |s, _, opts| s.set_deep.fast_judge_opts = Some(opts),
        );
    }

    pub fn verify_fast_judge(self: &Arc<Self>, expected: ow_ai::judge::JudgeDestination) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move { ctrl.verify_fast_judge(expected).await },
            |s, tx, res| {
                s.set_deep.fast_judge_verifying = false;
                match res {
                    Ok(vr) => {
                        let ok = vr.ok;
                        let msg = vr.message.clone();
                        s.set_deep.fast_judge_verify = Some(vr);
                        s.toast(
                            msg,
                            if ok {
                                ToastTone::Success
                            } else {
                                ToastTone::Warning
                            },
                            tx,
                        );
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn list_custom_speech_models(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                if ctrl.client_only() {
                    Vec::new()
                } else {
                    ow_core::custom_speech::registered(&ctrl.core_settings_snapshot()).collect()
                }
            },
            |s, _, list| s.set_deep.custom_speech_models = list,
        );
    }

    pub fn pick_and_inspect_custom_speech_model(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| -> Result<Option<ow_engine::custom_speech::ModelInspection>, String> {
                ctrl.require_local_models().map_err(|e| e.to_string())?;
                let Some(path) = ow_app::adapters::pick_speech_model_file()? else {
                    return Ok(None);
                };
                ow_engine::custom_speech::inspect(std::path::Path::new(&path), true).map(Some)
            },
            |s, tx, res| match res {
                Ok(Some(insp)) => {
                    s.toast(
                        format!("Inspected {} ({})", insp.label, insp.architecture),
                        ToastTone::Info,
                        tx,
                    );
                    s.set_deep.custom_speech_inspect = Some(insp);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn register_custom_speech_model(
        self: &Arc<Self>,
        model: ow_core::custom_speech::CustomSpeechModel,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.register_custom_speech_model(model)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(key) => {
                    s.set_deep.custom_speech_inspect = None;
                    s.toast(
                        format!("Registered custom speech model ({key})"),
                        ToastTone::Success,
                        tx,
                    );
                    if let Some(b) = s.backend.clone() {
                        b.list_custom_speech_models();
                        b.refresh_models_and_runtime();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn forget_custom_speech_model(self: &Arc<Self>, key: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.forget_custom_speech_model(&key)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(()) => {
                    s.toast("Removed custom speech model", ToastTone::Info, tx);
                    if let Some(b) = s.backend.clone() {
                        b.list_custom_speech_models();
                        b.refresh_models_and_runtime();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn refresh_download_profiles(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.download_profiles(),
            |s, _, list| s.set_deep.download_profiles = list,
        );
    }

    pub fn dictate_cleanup_rule(self: &Arc<Self>, request_id: String) {
        let req_id = request_id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.dictate_cleanup_rule(req_id, |_progress| true)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.rule_dictating = false;
                s.set_deep.rule_dictate_req_id = None;
                match res {
                    Ok(Some(text)) if !text.trim().is_empty() => {
                        s.rule_inst_input = TextEdit::new(text.trim());
                        s.toast("Dictated cleanup rule", ToastTone::Success, tx);
                    }
                    Ok(_) => {}
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn stop_cleanup_rule(self: &Arc<Self>, request_id: String, discard: bool) {
        self.run_blocking(
            move |ctrl| ctrl.stop_cleanup_rule(&request_id, discard),
            |s, _, _| {
                s.set_deep.rule_dictating = false;
                s.set_deep.rule_dictate_req_id = None;
            },
        );
    }

    pub fn polish_cleanup_rule(
        self: &Arc<Self>,
        instruction: String,
        provider: String,
        model: String,
    ) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.polish_cleanup_rule(&instruction, &provider, &model)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.set_deep.rule_polishing = false;
                match res {
                    Ok(Some(polished)) if !polished.trim().is_empty() => {
                        s.rule_inst_input = TextEdit::new(polished.trim());
                        s.toast("Polished rule instruction", ToastTone::Success, tx);
                    }
                    Ok(_) => s.toast("No polish changes returned", ToastTone::Info, tx),
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn keep_dictionary_corrections(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let n = ctrl
                    .keep_dictionary_corrections()
                    .map_err(|e| e.to_string())?;
                let list = ctrl.list_dictionary().map_err(|e| e.to_string())?;
                Ok::<_, String>((n, list))
            },
            |s, tx, res| match res {
                Ok((n, list)) => {
                    s.dictionary = list;
                    s.toast(
                        format!("Kept {n} learned correction(s)"),
                        ToastTone::Success,
                        tx,
                    );
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn undo_dictionary_correction(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.undo_dictionary_correction(&id)
                    .map_err(|e| e.to_string())?;
                ctrl.list_dictionary().map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => {
                    s.dictionary = list;
                    s.toast("Undid learned correction", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn apply_dictionary_spelling_rules(self: &Arc<Self>, apply: bool) {
        self.run_blocking(
            move |ctrl| {
                let n = ctrl
                    .dictionary_spelling_rules(apply)
                    .map_err(|e| e.to_string())?;
                let list = ctrl.list_dictionary().map_err(|e| e.to_string())?;
                Ok::<_, String>((n, list))
            },
            move |s, tx, res| match res {
                Ok((n, list)) => {
                    s.set_deep.spelling_rules_count = Some(n);
                    s.dictionary = list;
                    if apply {
                        s.toast(
                            format!("Applied {n} spelling rule(s) to dictionary"),
                            ToastTone::Success,
                            tx,
                        );
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn refresh_snippet_hints(self: &Arc<Self>, trigger: String, expansion: String) {
        self.run_blocking(
            move |ctrl| {
                let draft = ow_core::SnippetEntry {
                    id: String::new(),
                    trigger,
                    text: expansion,
                    formatted: false,
                };
                ctrl.snippet_hints(&draft).map_err(|e| e.to_string())
            },
            |s, _, res| {
                if let Ok(hints) = res {
                    let mut list = Vec::new();
                    if !hints.note.trim().is_empty() {
                        list.push(hints.note);
                    }
                    if hints.duplicate {
                        list.push("Duplicate trigger".into());
                    }
                    if hints.characters > 0 {
                        list.push(format!("{} chars", hints.characters));
                    }
                    s.set_deep.snippet_hints = list;
                }
            },
        );
    }

    pub fn refresh_mcp_connections(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.mcp_connections(),
            |s, _, res| {
                if let Ok(conn) = res {
                    s.set_deep.mcp_connections = Some(conn);
                }
            },
        );
    }

    pub fn clear_mcp_subscriptions(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.clear_mcp_subscriptions(),
            |s, tx, res| match res {
                Ok(n) => {
                    s.toast(
                        format!("Cleared {n} MCP event subscription(s)"),
                        ToastTone::Info,
                        tx,
                    );
                    if let Some(b) = s.backend.clone() {
                        b.refresh_mcp_connections();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn reset_hotkeys_to_defaults(self: &Arc<Self>) {
        let def = crate::state::default_ui_settings();
        self.update_settings(ow_app::controller::UiAppSettingsPatch {
            record_toggle_hotkey: Some(def.record_toggle_hotkey),
            cancel_hotkey: Some(def.cancel_hotkey),
            minimize_tray_hotkey: Some(def.minimize_tray_hotkey),
            command_mode_hotkey: Some(def.command_mode_hotkey),
            route_by_voice_hotkey: Some(def.route_by_voice_hotkey),
            paste_original_hotkey: Some(def.paste_original_hotkey),
            switch_language_hotkey: Some(def.switch_language_hotkey),
            meeting_toggle_hotkey: Some(def.meeting_toggle_hotkey),
            walkthrough_hotkey: Some(def.walkthrough_hotkey),
            screenshot_hotkey: Some(def.screenshot_hotkey),
            paste_walkthrough_hotkey: Some(def.paste_walkthrough_hotkey),
            scratchpad_hotkey: Some(def.scratchpad_hotkey),
            ..Default::default()
        });
    }
}
