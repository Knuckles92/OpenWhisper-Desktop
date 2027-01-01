//! Domain-specific Settings, Automation (Actions / Hooks / Plugins / MCP),
//! Personalize (Transforms / Dictionary / AI Runner / Profile Trial),
//! Storage & Backups, and Usage/Stats deep UI state.

use chrono::{Datelike as _, Local};
use ow_ai::text::profiles::CleanupProfile;
use ow_ai::text::transforms::TextTransform;
use ow_app::controller::{ApiKeyVerifyResult, AppController, TestAutomationActionResult};
use ow_app::controller_hooks::{HookItem, HookKind};
use ow_automation::actions::desktop::{ActionEdit, ActionLibrary};
use ow_automation::actions::{Action, ActionKind, ActionShaping};
use ow_automation::hooks::models::{FilterKind, FilterStage};
use ow_automation::mcp::setup::McpSetupKind;
use ow_automation::plugins::{Plugin, PluginOption};
use ow_core::{AppInfo, AppPaths};
use ow_db::backup::BackupArchiveInfo;
use ow_db::host_stats::HostStatsSummary;
use ow_db::import::ImportFolders;
use ow_db::usage::UsageSummary;
use ow_platform::hotkeys::ConflictKind;
use rune::TextEdit;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum StatsScope {
    #[default]
    Local,
    Host,
    Paired,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum StatsPeriod {
    #[default]
    Week,
    Month,
    All,
}

impl StatsPeriod {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Week => "week",
            Self::Month => "month",
            Self::All => "all",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Week => "Week",
            Self::Month => "Month",
            Self::All => "All time",
        }
    }

    #[must_use]
    pub const fn span_caption(self) -> &'static str {
        match self {
            Self::Week => "last 7 days",
            Self::Month => "last 30 days",
            Self::All => "all time",
        }
    }
}

/// Which MCP client setup format is currently selected in the preview/copy pane.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum McpClientFormat {
    GenericJson,
    ClaudeCode,
    Chatgpt,
    #[default]
    Prompt,
}

impl McpClientFormat {
    pub const ALL: [Self; 4] = [
        Self::GenericJson,
        Self::ClaudeCode,
        Self::Chatgpt,
        Self::Prompt,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::GenericJson => "Claude / Cursor / Windsurf JSON",
            Self::ClaudeCode => "Claude Code CLI",
            Self::Chatgpt => "ChatGPT / Codex",
            Self::Prompt => "Setup Prompt",
        }
    }

    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::GenericJson => "JSON (Desktop/IDE)",
            Self::ClaudeCode => "Claude Code",
            Self::Chatgpt => "ChatGPT",
            Self::Prompt => "Prompt",
        }
    }

    #[must_use]
    pub const fn copy_label(self) -> &'static str {
        match self {
            Self::GenericJson => "Copy JSON Config",
            Self::ClaudeCode => "Copy Claude Command",
            Self::Chatgpt => "Copy ChatGPT Config",
            Self::Prompt => "Copy Setup Prompt",
        }
    }

    #[must_use]
    pub const fn setup_kind(self) -> McpSetupKind {
        match self {
            Self::GenericJson => McpSetupKind::Cursor,
            Self::ClaudeCode => McpSetupKind::Claude,
            Self::Chatgpt => McpSetupKind::Chatgpt,
            Self::Prompt => McpSetupKind::Prompt,
        }
    }
}

/// Destination for a native folder picker dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderPickTarget {
    SaveFolder {
        kind: String,
        label: String,
    },
    /// Where automatic backups go, and how often from now on when that was just chosen.
    BackupDestination(Option<ow_db::BackupFrequency>),
    ActionWorkingFolder,
    ProfileImportSource,
    MeetingKnowledge,
    ProfileImportCustom(String),
}

/// Destination for a native file / program picker dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgramPickTarget {
    ActionEditor,
    HookEditor,
    BackupArchive,
    PluginLocalFile,
}

type TrialCancelFn = Arc<dyn Fn(&AppController) + Send + Sync>;
type TrialRunFn = Arc<
    dyn Fn(
            Arc<AppController>,
            ActionEdit,
            String,
        )
            -> Pin<Box<dyn Future<Output = Result<TestAutomationActionResult, String>> + Send>>
        + Send
        + Sync,
>;

/// Opaque handle to a reserved `ActionRuntime` trial so the UI can run or cancel it
/// without needing `uuid` as a direct dependency of `ow-rune`.
#[derive(Clone)]
pub struct ActionTrialHandle {
    pub id_label: String,
    cancel_fn: TrialCancelFn,
    run_fn: TrialRunFn,
}

impl ActionTrialHandle {
    #[must_use]
    pub fn new(id_label: String, cancel_fn: TrialCancelFn, run_fn: TrialRunFn) -> Self {
        Self {
            id_label,
            cancel_fn,
            run_fn,
        }
    }

    pub fn cancel(&self, ctrl: &AppController) {
        (self.cancel_fn)(ctrl);
    }

    pub fn run(
        &self,
        ctrl: Arc<AppController>,
        edit: ActionEdit,
        sample_text: String,
    ) -> Pin<Box<dyn Future<Output = Result<TestAutomationActionResult, String>> + Send>> {
        (self.run_fn)(ctrl, edit, sample_text)
    }
}

/// Rich Action editor modal state backed directly by `ActionEdit`.
pub struct ActionEditModalState {
    pub baseline: Option<Action>,
    pub id: String,
    pub kind: ActionKind,
    pub enabled: bool,
    pub name: TextEdit,
    pub description: TextEdit,
    pub hotkey: TextEdit,
    pub spoken_names: TextEdit,
    pub shaping_mode: String,
    pub shaping_target_id: String,
    pub template: TextEdit,
    pub url: TextEdit,
    pub program: TextEdit,
    pub args: TextEdit,
    pub timeout_s: TextEdit,
    pub output: String,
    pub agent: String,
    pub agent_mode: String,
    pub agent_surface: String,
    pub agent_model: TextEdit,
    pub agent_folder: TextEdit,
    pub agent_new_folder: bool,
    pub agent_include_selection: bool,
    pub sample_text: TextEdit,
    pub trial_status: Option<String>,
    pub trial_error: Option<String>,
    pub trial_busy: bool,
    pub save_error: Option<String>,
    pub saving: bool,
    pub confirm_rotate_secret: bool,
}

impl ActionEditModalState {
    #[must_use]
    pub fn from_action(action: Action, baseline: Option<Action>) -> Self {
        let (shaping_mode, shaping_target_id) = match &action.shaping {
            ActionShaping::Raw => ("raw".to_string(), String::new()),
            ActionShaping::Cleanup => ("cleanup".to_string(), String::new()),
            ActionShaping::Profile(id) => ("profile".to_string(), id.clone()),
            ActionShaping::Transform(id) => ("transform".to_string(), id.clone()),
        };
        let output = {
            let raw = action.param_str("output");
            if raw.is_empty() {
                if action.kind == ActionKind::InstalledAgent {
                    "scratchpad".to_string()
                } else {
                    "none".to_string()
                }
            } else {
                raw
            }
        };
        let timeout_val = action.param_u32("timeout_s");
        let timeout_str = if timeout_val == 0 {
            "30".to_string()
        } else {
            timeout_val.to_string()
        };
        let agent_val = action.param_str("agent");
        let agent_mode_val = action.param_str("mode");
        let agent_surface_val = action.param_str("surface");
        let default_sample = if action.kind == ActionKind::InstalledAgent {
            "Say hello in one short sentence."
        } else {
            "What's on my calendar tomorrow?"
        };

        Self {
            baseline,
            id: action.id.clone(),
            kind: action.kind,
            enabled: action.enabled,
            name: TextEdit::new(&action.name),
            description: TextEdit::new(&action.description),
            hotkey: TextEdit::new(&action.hotkey),
            spoken_names: TextEdit::new(action.spoken_names.join(", ")),
            shaping_mode,
            shaping_target_id,
            template: TextEdit::new(action.param_str("template")),
            url: TextEdit::new(action.param_str("url")),
            program: TextEdit::new(action.param_str("program")),
            args: TextEdit::new(action.param_str_list("args").join("\n")),
            timeout_s: TextEdit::new(timeout_str),
            output,
            agent: if agent_val.is_empty() {
                "claude_code".to_string()
            } else {
                agent_val
            },
            agent_mode: if agent_mode_val.is_empty() {
                "handoff".to_string()
            } else {
                agent_mode_val
            },
            agent_surface: if agent_surface_val.is_empty() {
                "auto".to_string()
            } else {
                agent_surface_val
            },
            agent_model: TextEdit::new(action.param_str("model")),
            agent_folder: TextEdit::new(action.param_str("folder")),
            agent_new_folder: action.param_bool("new_folder"),
            agent_include_selection: action.param_bool("include_selection"),
            sample_text: TextEdit::new(default_sample),
            trial_status: None,
            trial_error: None,
            trial_busy: false,
            save_error: None,
            saving: false,
            confirm_rotate_secret: false,
        }
    }

    #[must_use]
    pub fn to_action_edit(&self) -> ActionEdit {
        let mut params = BTreeMap::new();
        match self.kind {
            ActionKind::OpenUrl => {
                params.insert(
                    "template".into(),
                    Value::String(self.template.text.trim().to_string()),
                );
            }
            ActionKind::Webhook => {
                params.insert(
                    "url".into(),
                    Value::String(self.url.text.trim().to_string()),
                );
                params.insert("output".into(), Value::String(self.output.clone()));
            }
            ActionKind::RunProgram => {
                params.insert(
                    "program".into(),
                    Value::String(self.program.text.trim().to_string()),
                );
                let args: Vec<Value> = self
                    .args
                    .text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(|l| Value::String(l.to_string()))
                    .collect();
                params.insert("args".into(), Value::Array(args));
                params.insert("output".into(), Value::String(self.output.clone()));
                let timeout = self
                    .timeout_s
                    .text
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(30)
                    .clamp(1, 300);
                params.insert("timeout_s".into(), Value::from(timeout));
            }
            ActionKind::InstalledAgent => {
                let is_remote = self.agent == "remote_host";
                let mode = if is_remote {
                    "ask".to_string()
                } else {
                    self.agent_mode.clone()
                };
                let surface =
                    if is_remote || (self.agent == "opencode_cli" && self.agent_surface == "app") {
                        "auto".to_string()
                    } else {
                        self.agent_surface.clone()
                    };
                let output = if is_remote && (self.output.is_empty() || self.output == "none") {
                    "scratchpad".to_string()
                } else {
                    self.output.clone()
                };
                params.insert("agent".into(), Value::String(self.agent.clone()));
                params.insert("mode".into(), Value::String(mode));
                params.insert("surface".into(), Value::String(surface));
                params.insert("output".into(), Value::String(output));
                if !self.agent_model.text.trim().is_empty() {
                    params.insert(
                        "model".into(),
                        Value::String(self.agent_model.text.trim().to_string()),
                    );
                }
                if !self.agent_folder.text.trim().is_empty() {
                    params.insert(
                        "folder".into(),
                        Value::String(self.agent_folder.text.trim().to_string()),
                    );
                }
                params.insert("new_folder".into(), Value::Bool(self.agent_new_folder));
                params.insert(
                    "include_selection".into(),
                    Value::Bool(self.agent_include_selection),
                );
            }
            ActionKind::CopyOnly | ActionKind::ClaudeChannel | ActionKind::Scripts => {}
        }

        let shaping = match self.shaping_mode.as_str() {
            "raw" => ActionShaping::Raw,
            "profile" if !self.shaping_target_id.is_empty() => {
                ActionShaping::Profile(self.shaping_target_id.clone())
            }
            "transform" if !self.shaping_target_id.is_empty() => {
                ActionShaping::Transform(self.shaping_target_id.clone())
            }
            _ => ActionShaping::Cleanup,
        };

        let spoken_names: Vec<String> = self
            .spoken_names
            .text
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();

        let draft = Action {
            id: self.id.clone(),
            name: self.name.text.trim().to_string(),
            kind: self.kind,
            params,
            hotkey: self.hotkey.text.trim().to_string(),
            shaping,
            spoken_names,
            description: self.description.text.trim().to_string(),
            enabled: self.enabled,
        };
        ActionEdit {
            baseline: self.baseline.clone(),
            draft,
        }
    }
}

/// Hook editor modal state covering Webhooks, Program hooks, and Text filters.
pub struct HookEditorState {
    pub kind: HookKind,
    pub id: String,
    pub name: TextEdit,
    pub url: TextEdit,
    pub program: TextEdit,
    pub args: TextEdit,
    pub timeout: TextEdit,
    pub filter_kind: FilterKind,
    pub filter_stage: FilterStage,
    pub events: Vec<String>,
    pub enabled: bool,
    pub error: Option<String>,
    pub saving: bool,
    pub confirm_rotate_secret: bool,
}

impl HookEditorState {
    #[must_use]
    pub fn new_blank(kind: HookKind) -> Self {
        Self {
            kind,
            id: String::new(),
            name: TextEdit::new(""),
            url: TextEdit::new(""),
            program: TextEdit::new(""),
            args: TextEdit::new(""),
            timeout: TextEdit::new(match kind {
                HookKind::Filter => "1500",
                _ => "30",
            }),
            filter_kind: FilterKind::Http,
            filter_stage: FilterStage::AfterCleanup,
            events: vec!["transcription.completed".to_string()],
            enabled: true,
            error: None,
            saving: false,
            confirm_rotate_secret: false,
        }
    }

    /// The editor filled in from a saved hook.
    #[must_use]
    pub fn from_item(item: &HookItem) -> Self {
        match item {
            HookItem::Webhook(hook) => Self {
                id: hook.id.clone(),
                name: TextEdit::new(&hook.name),
                url: TextEdit::new(&hook.url),
                events: hook.events.clone(),
                enabled: hook.enabled,
                ..Self::new_blank(HookKind::Webhook)
            },
            HookItem::Program(hook) => Self {
                id: hook.id.clone(),
                name: TextEdit::new(&hook.name),
                program: TextEdit::new(&hook.program),
                args: TextEdit::new(hook.args.join("\n")),
                timeout: TextEdit::new(hook.timeout_s.to_string()),
                filter_kind: FilterKind::Program,
                events: hook.events.clone(),
                enabled: hook.enabled,
                ..Self::new_blank(HookKind::Program)
            },
            HookItem::Filter(hook) => Self {
                id: hook.id.clone(),
                name: TextEdit::new(&hook.name),
                url: TextEdit::new(&hook.url),
                program: TextEdit::new(&hook.program),
                args: TextEdit::new(hook.args.join("\n")),
                timeout: TextEdit::new(hook.timeout_ms.to_string()),
                filter_kind: hook.kind,
                filter_stage: hook.stage,
                events: Vec::new(),
                enabled: hook.enabled,
                ..Self::new_blank(HookKind::Filter)
            },
        }
    }
}

/// Editable draft value for a plugin option (bool, i64, or text).
pub enum PluginOptionDraft {
    Switch(bool),
    Number(TextEdit),
    Text(TextEdit),
}

impl PluginOptionDraft {
    #[must_use]
    pub fn from_option(opt: &PluginOption) -> Self {
        match opt {
            PluginOption::Switch(b) => Self::Switch(*b),
            PluginOption::Number(n) => Self::Number(TextEdit::new(n.to_string())),
            PluginOption::Text(s) => Self::Text(TextEdit::new(s)),
        }
    }

    #[must_use]
    pub fn to_option(&self) -> PluginOption {
        match self {
            Self::Switch(b) => PluginOption::Switch(*b),
            Self::Number(ed) => PluginOption::Number(ed.text.trim().parse::<i64>().unwrap_or(0)),
            Self::Text(ed) => PluginOption::Text(ed.text.clone()),
        }
    }
}

/// Populate plugin option editor drafts from an installed plugin.
#[must_use]
pub fn plugin_option_drafts(plugin: &Plugin) -> BTreeMap<String, PluginOptionDraft> {
    plugin
        .options
        .iter()
        .map(|(k, v)| (k.clone(), PluginOptionDraft::from_option(v)))
        .collect()
}

/// Named-destination consent prompt for switching AI cleanup to an installed CLI agent.
#[derive(Clone, Debug)]
pub struct CleanupRunnerConsent {
    pub destination_label: String,
    pub provider: String,
    pub model: String,
    pub agent_id: Option<String>,
}

/// Live tester modal for a CleanupProfile (`try_cleanup_profile`).
pub struct ProfileTrialState {
    pub profile: CleanupProfile,
    pub sample_words: TextEdit,
    pub output: Option<String>,
    pub error: Option<String>,
    pub busy: bool,
}

impl ProfileTrialState {
    #[must_use]
    pub fn new(profile: CleanupProfile) -> Self {
        Self {
            profile,
            sample_words: TextEdit::new(
                "um hey can we like push the release to thursday because uh the audio pipeline still needs one more pass",
            ),
            output: None,
            error: None,
            busy: false,
        }
    }
}

/// Modal for editing a Profile / Transform / Action shortcut via `set_binding_hotkey`.
pub struct BindingHotkeyModalState {
    pub kind: ConflictKind,
    pub id: String,
    pub label: String,
    pub input: TextEdit,
    pub error: Option<String>,
    pub saving: bool,
}

/// Pending save-folder move confirmation (`Move them` vs `Leave them`).
#[derive(Clone, Debug)]
pub struct PendingFolderChange {
    pub kind: String,
    pub label: String,
    pub path: String,
}

/// Snapshot of `get_app_info` (`AppInfo`) plus architecture and resolved `AppPaths`
/// for Storage & Updates → About & Diagnostics.
#[derive(Clone, Debug)]
pub struct AppInfoDiagnostics {
    pub info: AppInfo,
    pub arch: String,
    pub paths: Option<AppPaths>,
    pub loaded: bool,
}

impl Default for AppInfoDiagnostics {
    fn default() -> Self {
        Self {
            info: AppInfo::current(),
            arch: std::env::consts::ARCH.to_string(),
            paths: None,
            loaded: false,
        }
    }
}

impl AppInfoDiagnostics {
    /// Human-readable diagnostic summary for clipboard export.
    #[must_use]
    pub fn report_text(&self) -> String {
        let mut out = format!(
            "{} v{} ({}/{})",
            self.info.name, self.info.version, self.info.platform, self.arch
        );
        if let Some(p) = &self.paths {
            out.push_str(&format!(
                "\nData: {}\nConfig: {}\nLogs: {}\nBackups: {}\nModels: {}\nRuntimes: {}",
                p.data_dir.display(),
                p.config_dir.display(),
                p.log_dir.display(),
                p.backups_dir.display(),
                p.models_dir.display(),
                p.runtimes_dir.display(),
            ));
        }
        out
    }
}

/// Unified Settings, Automation, Storage/Backups, and Stats deep UI state.
pub struct SettingsDeepState {
    // Sync & top-level navigation
    /// The chapters unfolded in the list of pages. All are folded when Settings opens, except
    /// the one that holds the open page.
    pub expanded_chapters: std::collections::HashSet<&'static str>,
    /// The page the list of pages last scrolled to.
    pub revealed_page: Option<crate::state::SettingsPage>,
    /// The number fields being typed in, by key. The saved value shows when there is none.
    pub number_drafts: BTreeMap<&'static str, TextEdit>,
    pub excluded_app_input: TextEdit,
    pub walkthrough_title_input: TextEdit,
    pub walkthrough_instructions_input: TextEdit,
    pub review_consent_open: bool,
    pub meeting_model_input: TextEdit,
    pub meeting_agent_model_input: TextEdit,
    pub meeting_backup_model_input: TextEdit,
    pub whats_new_dismissed: bool,

    // Core settings JSON map (`get_core_settings` / `patch_core_settings`)
    pub core: Map<String, Value>,

    // Actions library, editor & live trials
    pub action_library: Option<ActionLibrary>,
    pub action_gallery_open: bool,
    pub action_draft: Option<ActionEditModalState>,
    pub active_action_trial: Option<ActionTrialHandle>,
    pub action_delete_confirm: Option<(String, String)>,
    pub action_secret_notice: Option<String>,
    pub selected_agent_choice: String,
    pub agent_card_message: Option<String>,

    // Hooks editor & live test
    pub hook_editor: Option<HookEditorState>,
    pub hook_testing_id: Option<String>,

    // Plugins manager
    pub plugin_github_url: TextEdit,
    pub plugin_local_path: TextEdit,
    pub plugin_busy: bool,
    pub plugin_error: Option<String>,
    pub plugin_details_id: Option<String>,
    pub plugin_option_drafts: BTreeMap<String, PluginOptionDraft>,
    pub plugin_trust_confirm: Option<(String, String, String)>,
    pub plugin_remove_confirm: Option<(String, String, String)>,

    // Text Transforms CRUD
    pub transforms: Vec<TextTransform>,
    pub transform_name_input: TextEdit,
    pub transform_inst_input: TextEdit,
    pub transform_editing_id: Option<String>,

    // Personalize & AI deep controls
    pub dict_search: TextEdit,
    pub dict_notes_input: TextEdit,
    pub api_key_base_url: TextEdit,
    pub api_key_verifying: Option<String>,
    pub api_key_verify_results: BTreeMap<String, ApiKeyVerifyResult>,
    pub staged_cleanup_provider: String,
    pub staged_cleanup_agent_id: Option<String>,
    pub staged_cleanup_model: TextEdit,
    pub cleanup_runner_busy: bool,
    pub cleanup_runner_consent: Option<CleanupRunnerConsent>,
    pub profile_trial: Option<ProfileTrialState>,
    pub binding_hotkey_modal: Option<BindingHotkeyModalState>,
    pub api_key_masked: bool,
    pub style_custom_inst_input: TextEdit,

    // Custom Text/LLM endpoints & Fast Judge (`origin/main` parity)
    pub text_endpoints: Vec<ow_ai::llm::endpoints::TextEndpoint>,
    pub text_ep_name: TextEdit,
    pub text_ep_url: TextEdit,
    pub text_ep_key_env: TextEdit,
    pub detected_text_servers: BTreeMap<String, String>,
    pub detecting_text_servers: bool,
    pub fast_judge_opts: Option<ow_ai::judge::JudgeOptions>,
    pub fast_judge_verify: Option<ow_ai::judge::JudgeVerifyResult>,
    pub fast_judge_verifying: bool,

    // Custom Speech Models & Download Profiles (`origin/main` parity)
    pub custom_speech_models: Vec<ow_core::custom_speech::CustomSpeechModel>,
    pub custom_speech_inspect: Option<ow_engine::custom_speech::ModelInspection>,
    pub download_profiles: Vec<ow_core::download_profiles::DownloadProfile>,

    // Personalize rule dictation/polish, spelling rules & snippet hints
    /// What the list of models shows: `all`, `installed`, `components` or `in:` a group.
    pub models_shown: String,
    pub models_by_engine: bool,
    pub models_search: TextEdit,
    pub models_status: &'static str,
    pub models_order: &'static str,
    /// The snippet in the fields, or none for a new one.
    pub snippet_editing_id: Option<String>,
    pub snippet_formatted: bool,
    pub snippet_clipboard: bool,
    pub snippet_enabled: bool,
    pub rule_editing_id: Option<String>,
    pub mcp_preferences_open: bool,
    pub rule_dictating: bool,
    pub rule_dictate_req_id: Option<String>,
    pub rule_polishing: bool,
    pub spelling_rules_count: Option<usize>,

    // Live MCP connections & subscriptions
    pub mcp_connections: Option<ow_automation::mcp::setup::McpConnections>,

    // MCP setup preview, copy & confirmation
    pub mcp_format: McpClientFormat,
    pub mcp_preview_text: String,
    pub mcp_preview_open: bool,
    pub mcp_confirm_start_open: bool,
    pub mcp_advanced_open: bool,
    pub mcp_busy: bool,

    // Storage, Save Folders, Backups, Restore, Import & Logs
    pub backup_include_recordings: bool,
    pub backup_busy: bool,
    pub backup_schedule_error: Option<String>,
    pub backup_cal_year: i32,
    pub backup_cal_month: u32,
    pub restore_path_input: TextEdit,
    pub inspected_backup: Option<BackupArchiveInfo>,
    pub restore_confirm_open: bool,
    pub restore_staged_message: Option<String>,
    pub pending_folder_change: Option<PendingFolderChange>,
    pub folder_busy: bool,
    pub reset_settings_confirm_open: bool,
    pub last_exported_log_path: Option<PathBuf>,
    pub app_info: AppInfoDiagnostics,
    pub profile_import_path: TextEdit,
    pub profile_import_entries: Option<u64>,
    pub profile_import_suggested: Option<ImportFolders>,
    pub profile_import_selected: ImportFolders,
    pub profile_import_status: Option<String>,
    pub profile_import_busy: bool,

    // Usage & Host Stats (`StatsModal` + `StatsCharts`)
    pub stats_scope: StatsScope,
    pub stats_period: StatsPeriod,
    pub usage: Option<UsageSummary>,
    pub host_stats: Option<HostStatsSummary>,
    pub paired_host_stats: Option<HostStatsSummary>,
    pub stats_error: Option<String>,
    pub stats_loading: bool,
    pub stats_confirm_reset: bool,
}

impl Default for SettingsDeepState {
    fn default() -> Self {
        let today = Local::now().date_naive();
        Self {
            number_drafts: BTreeMap::new(),
            excluded_app_input: TextEdit::new(""),
            walkthrough_title_input: TextEdit::new(""),
            walkthrough_instructions_input: TextEdit::new(""),
            review_consent_open: false,
            meeting_model_input: TextEdit::new(""),
            meeting_agent_model_input: TextEdit::new(""),
            meeting_backup_model_input: TextEdit::new(""),
            expanded_chapters: std::collections::HashSet::new(),
            revealed_page: None,
            whats_new_dismissed: false,
            core: Map::new(),
            action_library: None,
            action_gallery_open: false,
            action_draft: None,
            active_action_trial: None,
            action_delete_confirm: None,
            action_secret_notice: None,
            selected_agent_choice: "claude_code".to_string(),
            agent_card_message: None,
            hook_editor: None,
            hook_testing_id: None,
            plugin_github_url: TextEdit::new(""),
            plugin_local_path: TextEdit::new(""),
            plugin_busy: false,
            plugin_error: None,
            plugin_details_id: None,
            plugin_option_drafts: BTreeMap::new(),
            plugin_trust_confirm: None,
            plugin_remove_confirm: None,
            transforms: ow_ai::text::transforms::starter_transforms(),
            transform_name_input: TextEdit::new(""),
            transform_inst_input: TextEdit::new(""),
            transform_editing_id: None,
            dict_search: TextEdit::new(""),
            dict_notes_input: TextEdit::new(""),
            api_key_base_url: TextEdit::new(""),
            api_key_verifying: None,
            api_key_verify_results: BTreeMap::new(),
            staged_cleanup_provider: "openai".to_string(),
            staged_cleanup_agent_id: None,
            staged_cleanup_model: TextEdit::new(""),
            cleanup_runner_busy: false,
            cleanup_runner_consent: None,
            profile_trial: None,
            binding_hotkey_modal: None,
            mcp_format: McpClientFormat::default(),
            mcp_preview_text: String::new(),
            mcp_preview_open: false,
            mcp_confirm_start_open: false,
            mcp_advanced_open: false,
            mcp_busy: false,
            api_key_masked: true,
            style_custom_inst_input: TextEdit::new(""),
            text_endpoints: Vec::new(),
            text_ep_name: TextEdit::new(""),
            text_ep_url: TextEdit::new(""),
            text_ep_key_env: TextEdit::new(""),
            detected_text_servers: BTreeMap::new(),
            detecting_text_servers: false,
            fast_judge_opts: None,
            fast_judge_verify: None,
            fast_judge_verifying: false,
            custom_speech_models: Vec::new(),
            custom_speech_inspect: None,
            download_profiles: Vec::new(),
            models_shown: "all".into(),
            models_by_engine: false,
            models_search: TextEdit::new(""),
            models_status: "",
            models_order: "",
            snippet_editing_id: None,
            snippet_formatted: false,
            snippet_clipboard: false,
            snippet_enabled: true,
            rule_editing_id: None,
            mcp_preferences_open: false,
            rule_dictating: false,
            rule_dictate_req_id: None,
            rule_polishing: false,
            spelling_rules_count: None,
            mcp_connections: None,
            backup_include_recordings: true,
            backup_busy: false,
            backup_schedule_error: None,
            backup_cal_year: today.year(),
            backup_cal_month: today.month(),
            restore_path_input: TextEdit::new(""),
            inspected_backup: None,
            restore_confirm_open: false,
            restore_staged_message: None,
            pending_folder_change: None,
            folder_busy: false,
            reset_settings_confirm_open: false,
            last_exported_log_path: None,
            app_info: AppInfoDiagnostics::default(),
            profile_import_path: TextEdit::new(""),
            profile_import_entries: None,
            profile_import_suggested: None,
            profile_import_selected: ImportFolders::default(),
            profile_import_status: None,
            profile_import_busy: false,
            stats_scope: StatsScope::Local,
            stats_period: StatsPeriod::Week,
            usage: None,
            host_stats: None,
            paired_host_stats: None,
            stats_error: None,
            stats_loading: false,
            stats_confirm_reset: false,
        }
    }
}

impl SettingsDeepState {
    #[must_use]
    pub fn core_bool(&self, key: &str, default: bool) -> bool {
        self.core
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    /// The saved core setting `key`, or what it is before anyone changes it.
    #[must_use]
    pub fn core_value(&self, key: &str) -> &Value {
        static DEFAULTS: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
            serde_json::to_value(ow_core::settings::AppSettings::default()).unwrap_or_default()
        });
        self.core.get(key).unwrap_or(&DEFAULTS[key])
    }

    #[must_use]
    pub fn core_on(&self, key: &str) -> bool {
        self.core_value(key).as_bool().unwrap_or_default()
    }

    #[must_use]
    pub fn core_str(&self, key: &str) -> &str {
        self.core_value(key).as_str().unwrap_or_default()
    }

    pub fn sync_runner_from_settings(&mut self, provider: &str, model: &str) {
        if let Some(agent_id) = provider.strip_prefix("installed-agent:") {
            self.staged_cleanup_provider = "installed-agent".to_string();
            self.staged_cleanup_agent_id = (!agent_id.is_empty()).then(|| agent_id.to_string());
        } else {
            self.staged_cleanup_provider = provider.to_string();
            self.staged_cleanup_agent_id = None;
        }
        self.staged_cleanup_model = TextEdit::new(model);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_edit_modal_round_trips_webhook_and_shaping() {
        let mut params = BTreeMap::new();
        params.insert(
            "url".into(),
            Value::String("https://hooks.example.com/ow".into()),
        );
        params.insert("output".into(), Value::String("notice".into()));
        let orig = Action {
            id: "wh-1".into(),
            name: "Notify Team".into(),
            kind: ActionKind::Webhook,
            params,
            hotkey: "Ctrl+Alt+N".into(),
            shaping: ActionShaping::Transform("polish".into()),
            spoken_names: vec!["notify".into(), "team".into()],
            description: "Send transcript to webhook".into(),
            enabled: true,
        };
        let state = ActionEditModalState::from_action(orig.clone(), Some(orig.clone()));
        let edit = state.to_action_edit();
        assert_eq!(edit.baseline, Some(orig));
        assert_eq!(edit.draft.name, "Notify Team");
        assert_eq!(edit.draft.param_str("url"), "https://hooks.example.com/ow");
        assert_eq!(edit.draft.param_str("output"), "notice");
        assert_eq!(
            edit.draft.shaping,
            ActionShaping::Transform("polish".into())
        );
        assert_eq!(edit.draft.spoken_names, vec!["notify", "team"]);
    }

    #[test]
    fn plugin_option_draft_preserves_variants() {
        let sw = PluginOptionDraft::from_option(&PluginOption::Switch(true));
        assert_eq!(sw.to_option(), PluginOption::Switch(true));

        let num = PluginOptionDraft::from_option(&PluginOption::Number(42));
        assert_eq!(num.to_option(), PluginOption::Number(42));

        let txt = PluginOptionDraft::from_option(&PluginOption::Text("hello".into()));
        assert_eq!(txt.to_option(), PluginOption::Text("hello".into()));
    }

    #[test]
    fn sync_runner_splits_installed_agent_prefix() {
        let mut deep = SettingsDeepState::default();
        deep.sync_runner_from_settings("installed-agent:claude_code", "sonnet");
        assert_eq!(deep.staged_cleanup_provider, "installed-agent");
        assert_eq!(deep.staged_cleanup_agent_id.as_deref(), Some("claude_code"));
        assert_eq!(deep.staged_cleanup_model.text, "sonnet");

        deep.sync_runner_from_settings("openai", "gpt-4o-mini");
        assert_eq!(deep.staged_cleanup_provider, "openai");
        assert_eq!(deep.staged_cleanup_agent_id, None);
        assert_eq!(deep.staged_cleanup_model.text, "gpt-4o-mini");
    }

    #[test]
    fn app_info_diagnostics_formats_version_platform_and_paths() {
        let diag = AppInfoDiagnostics::default();
        let report = diag.report_text();
        assert!(report.contains(&diag.info.name));
        assert!(report.contains(&diag.info.version));
        assert!(report.contains(&diag.info.platform));
        assert!(report.contains(&diag.arch));
    }
}
