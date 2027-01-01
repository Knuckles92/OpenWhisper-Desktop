//! Complete typed OpenWhisper settings schema with forward/backward JSON compatibility.
//!
//! `AppSettings` serializes to and from the flat top-level JSON structure of
//! `openwhisper_settings.json` while organizing settings into strongly-typed category structs
//! in Rust. Unknown, future, or dropped-engine keys are preserved losslessly in `extra`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{CoreError, CoreResult};
use crate::identity::TargetOs;

/// Default local MCP server port (matches OpenWhisper's `MCP_DEFAULT_PORT`).
pub const MCP_DEFAULT_PORT: u16 = 8767;
/// Default local History/Agent HTTP API port.
pub const HISTORY_API_DEFAULT_PORT: u16 = 8766;
/// Default Remote Engine host port (TCP/UDP, matches `REMOTE_HOST_DEFAULT_PORT`).
pub const REMOTE_HOST_DEFAULT_PORT: u16 = 47821;
/// Supported UI font scale percentages.
pub const VALID_UI_FONT_SCALES: &[u16] = &[90, 100, 115, 130];
/// Supported walkthrough screenshot capture delays in seconds.
pub const VALID_WALKTHROUGH_CAPTURE_DELAYS: &[u16] = &[0, 1, 2, 3, 5, 10];
/// Legacy streaming keys dropped when the live-preview toggle is rewritten.
pub const LEGACY_STREAMING_KEYS: &[&str] = &[
    "streaming_overlay_enabled",
    "streaming_paste_enabled",
    "streaming_tiny_model_enabled",
    "live_typing_enabled",
];

/// Keys that Settings pages write with [`AppSettings::with_ui_patch`]. Every key here is read by
/// the running app; add one only together with the code that honors it.
pub const UI_SETTING_KEYS: &[&str] = &[
    "api_agent_prompts",
    "api_control_app",
    "api_control_meetings",
    "api_control_recording",
    "api_control_walkthroughs",
    "api_live_events",
    "api_manage_cleanup_rules",
    "api_manage_personalization",
    "api_meeting_intelligence",
    "api_read_walkthroughs",
    "api_run_actions",
    "api_text_filters",
    "mcp_events_enabled",
    "mcp_manage_annotations",
    "mcp_retitle_meetings",
    "mcp_retitle_transcriptions",
    "mcp_writable_settings",
    "command_mode_insert_without_selection",
    "confirm_history_entry_delete",
    "confirm_meeting_delete",
    "developer_capture_own_windows",
    "app_context_enabled",
    "app_context_read_text",
    "app_context_excluded_apps",
    "app_styles_enabled",
    "app_style_tones",
    "snippets_enabled",
    "dictionary_learn_enabled",
    "dictionary_steer_recognition",
    "transcript_cleanup_reasoning",
    "transcript_batch_relation",
    "transcript_batch_custom_instructions",
    "transcript_batch_custom_combine",
    "meeting_call_auto_stop",
    "meeting_call_detection_policy",
    "meeting_check_in_minutes",
    "meeting_end_redecode",
    "meeting_redecode_coverage_guard",
    "meeting_end_polish",
    "meeting_end_report",
    "meeting_agent_core",
    "meeting_agent_models",
    "meeting_backup_agent",
    "meeting_live_thinking",
    "meeting_final_thinking",
    "meeting_asr_model",
    "meeting_language",
    "meeting_asr_source",
    "meeting_context_folder_enabled",
    "meeting_context_folder_path",
    "meeting_insight_review",
    "meeting_insight_review_consent",
    "meeting_quick_record",
    "meeting_speaker_id_backend",
    "meeting_speech_separate",
    "typesafe_question_radar_enabled",
    "meeting_insight_review_sensitivity",
    "meeting_report_ribbon",
    "meeting_report_brief",
    "meeting_report_signal",
    "transcript_style",
    "recording_sounds",
    "show_transcription_progress",
    "remote_host_agent_ask",
    "remote_host_fast_judgments",
    "remote_host_hide_stats_names",
    "remote_host_keep_records",
    "remote_host_max_client_storage_gb",
    "remote_host_max_storage_gb",
    "remote_host_meeting_ai",
    "remote_host_model_management",
    "remote_host_port",
    "remote_host_tailscale_trust",
    "remote_host_text_cleanup",
    "remote_host_walkthrough_writeup",
    "typesafe_enabled",
    "typesafe_provider",
    "typesafe_text_model",
    "typesafe_citations_enabled",
    "typesafe_semantic_search_enabled",
    "typesafe_highlights_enabled",
    "typesafe_topic_shift_enabled",
    "typesafe_voice_commands_enabled",
    "voice_routing_enabled",
    "voice_routing_confirm_on_dictation",
    "walkthrough_title",
    "walkthrough_page_size",
    "walkthrough_show_details",
    "walkthrough_show_about",
    "walkthrough_show_captions",
    "walkthrough_write_up_agent",
    "walkthrough_write_up_instructions",
    "walkthrough_capture_delay",
    "walkthrough_auto_mode",
    "walkthrough_snap_mode",
    "snap_to_edges",
    "snap_box_infill",
    "snap_redact_style",
    "walkthrough_minimize_to_tray",
    "walkthrough_write_up_notes",
];

// ---------------------------------------------------------------------------
// Constrained Choice Enums
// ---------------------------------------------------------------------------

/// Application color theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum UiTheme {
    #[default]
    Dark,
    Light,
    System,
    Omarchy,
}

/// Recording hotkey activation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingTriggerMode {
    #[default]
    Toggle,
    PushHold,
}

/// Saved audio recording retention strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingRetentionMode {
    KeepAll,
    #[default]
    Custom,
    SizeLimit,
}

/// Visual style of the floating recording overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingOverlayLook {
    #[serde(alias = "live")]
    Ribbon,
    #[default]
    Bars,
    Wave,
    Aurora,
    #[serde(alias = "orb")]
    Pulse,
    Dots,
    #[serde(alias = "bubbles")]
    Baitball,
    Fish,
    Glow,
    Fizz,
    Legacy,
}

/// Layout position of the live-preview overlay visualization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamingOverlayLayout {
    #[default]
    Header,
    Footer,
}

/// Post-ASR AI transcript cleanup aggressiveness preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum CleanupLevel {
    Light,
    #[default]
    Medium,
    High,
}

/// Accepts what OpenWhisper does in a hand-edited file: any letter case, and the levels' labels.
impl TryFrom<String> for CleanupLevel {
    type Error = String;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        match name.trim().to_lowercase().as_str() {
            "light" | "basic" => Ok(Self::Light),
            "medium" | "balanced" => Ok(Self::Medium),
            "high" | "thorough" => Ok(Self::High),
            _ => Err(format!("unknown cleanup level: {name}")),
        }
    }
}

/// Reasoning / thinking effort level for cleanup and meeting AI models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum ReasoningEffort {
    #[default]
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
}

/// Relationship between uploaded files in a multi-file batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchRelation {
    #[default]
    Separate,
    Sequential,
    Custom,
}

/// Policy for accessing Hugging Face Hub when downloading models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HfAccessPolicy {
    #[default]
    Ask,
    Always,
    Never,
}

/// Speech recognition source for Meeting Mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingAsrSource {
    #[default]
    Local,
    Remote,
}

/// Speaker diarization / identification backend for Meeting Mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingSpeakerIdBackend {
    Off,
    #[default]
    Local,
    #[serde(rename = "openai")]
    OpenAi,
    /// The paired host.
    RemoteHost,
}

/// Bind scope for the local Meeting Mode dashboard server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingServerBind {
    #[default]
    Localhost,
    Lan,
}

/// Sensitivity level for meeting insight review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsightReviewSensitivity {
    #[default]
    Normal,
    Thorough,
}

/// Where records are kept when paired with a Remote Engine host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteRecordsLocation {
    #[default]
    Local,
    Host,
    Both,
}

/// Fast-judgment / TypeSafe provider choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypeSafeProvider {
    #[default]
    #[serde(rename = "typesafe")]
    TypeSafe,
    #[serde(rename = "openrouter")]
    OpenRouter,
    /// OpenAI's Decisions API.
    #[serde(rename = "openai")]
    OpenAi,
    TextModel,
    /// The paired host's own choice.
    RemoteHost,
}

/// Which text model profile TypeSafe uses when `provider == TextModel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypeSafeTextModel {
    #[default]
    Meeting,
    Cleanup,
}

/// Page size for walkthrough PDF export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalkthroughPageSize {
    #[default]
    Auto,
    Letter,
    A4,
}

/// Default clipboard/copy output format for finished walkthroughs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum WalkthroughCopyFormat {
    #[default]
    Pdf,
    AgentTask,
    Both,
    Agent,
    Word,
}

/// How the Redact tool permanently covers pixels in a kept screenshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum SnapRedactStyle {
    #[default]
    Blackout,
    Blur,
    Pixelate,
}

/// Screenshot capture mode for walkthroughs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum WalkthroughSnapMode {
    #[default]
    Region,
    Window,
    Screen,
    Delayed,
}

// ---------------------------------------------------------------------------
// Category Sub-Structs (flattened into AppSettings)
// ---------------------------------------------------------------------------

/// General shell, window, tray, and confirmation preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    pub minimize_tray: bool,
    pub compact_mode: bool,
    pub host_mode: bool,
    pub developer_mode: bool,
    /// Let Snap and Walkthroughs target OpenWhisper's own windows while Developer mode is on.
    pub developer_capture_own_windows: bool,
    pub last_tab_index: Option<Value>,
    pub guided_setup_state: String,
    pub whats_new_seen: String,
    pub confirm_history_entry_delete: bool,
    pub confirm_meeting_delete: bool,
    pub window_geometry: Option<Value>,
    pub compact_window_geometry: Option<Value>,
    pub host_window_geometry: Option<Value>,
    pub scratchpad_always_on_top: bool,
    pub scratchpad_geometry: Option<Value>,
    /// Main save folder; empty keeps files in the data folder.
    pub save_directory: String,
    /// Folders that override the main one.
    pub recordings_directory: String,
    pub meetings_directory: String,
    pub captures_directory: String,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            minimize_tray: true,
            compact_mode: false,
            host_mode: false,
            developer_mode: false,
            developer_capture_own_windows: false,
            last_tab_index: None,
            guided_setup_state: String::new(),
            whats_new_seen: String::new(),
            confirm_history_entry_delete: true,
            confirm_meeting_delete: true,
            window_geometry: None,
            compact_window_geometry: None,
            host_window_geometry: None,
            scratchpad_always_on_top: true,
            scratchpad_geometry: None,
            save_directory: String::new(),
            recordings_directory: String::new(),
            meetings_directory: String::new(),
            captures_directory: String::new(),
        }
    }
}

/// Audio input, recording trigger, retention, and live-preview streaming settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub audio_input_device: Option<Value>,
    pub audio_input_priority: Vec<Value>,
    pub recording_trigger_mode: RecordingTriggerMode,
    pub recording_hands_free_latch: bool,
    pub recording_retention_mode: RecordingRetentionMode,
    pub max_saved_recordings: u32,
    pub max_saved_recordings_mb: u32,
    pub audio_echo_cancellation: bool,
    /// Sounds for recording start, stop, cancellation and successful text delivery.
    pub recording_sounds: bool,
    pub streaming_enabled: bool,
    pub streaming_chunk_duration: f64,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            audio_input_device: None,
            audio_input_priority: Vec::new(),
            recording_trigger_mode: RecordingTriggerMode::Toggle,
            recording_hands_free_latch: true,
            recording_retention_mode: RecordingRetentionMode::Custom,
            max_saved_recordings: 20,
            max_saved_recordings_mb: 1024,
            audio_echo_cancellation: false,
            recording_sounds: true,
            streaming_enabled: false,
            streaming_chunk_duration: 3.0,
        }
    }
}

/// Speech engine, model, language, Hugging Face access, and runtime selection settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeechSettings {
    pub selected_model: String,
    pub api_transcription_model: String,
    pub api_transcription_endpoint: String,
    pub api_transcription_servers: Option<BTreeMap<String, Value>>,
    pub local_asr_models: BTreeMap<String, String>,
    pub custom_speech_models: Vec<Value>,
    pub local_asr_devices: BTreeMap<String, String>,
    pub local_asr_language: String,
    pub dictation_languages: Vec<String>,
    pub dictation_active_language: String,
    /// `clean` leaves out filler words and repetitions, on models that offer it; `verbatim` does not.
    pub transcript_style: String,
    pub hf_access_policy: HfAccessPolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hf_hub_offline: Option<Value>,
    /// Selected NeMo runtime build (`""`, `"cpu"`, `"cuda"`).
    #[serde(alias = "fv_speech_runtime")]
    pub speech_runtime: String,
    /// Optional user-chosen runtime directory overriding component runtimes.
    #[serde(alias = "fv_runtime_dir")]
    pub runtime_dir: String,
}

impl Default for SpeechSettings {
    fn default() -> Self {
        Self {
            selected_model: "parakeet".to_owned(),
            api_transcription_model: "gpt-transcribe".to_owned(),
            api_transcription_endpoint: "openai".to_owned(),
            api_transcription_servers: None,
            local_asr_models: BTreeMap::new(),
            custom_speech_models: Vec::new(),
            local_asr_devices: BTreeMap::new(),
            local_asr_language: "en".to_owned(),
            dictation_languages: Vec::new(),
            dictation_active_language: String::new(),
            transcript_style: "clean".to_owned(),
            hf_access_policy: HfAccessPolicy::Ask,
            hf_hub_offline: None,
            speech_runtime: String::new(),
            runtime_dir: String::new(),
        }
    }
}

/// Global hotkey bindings and quick-record profile selection.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeySettings {
    /// Stored hotkey map (`None` when untouched so defaults apply on read).
    pub hotkeys: Option<BTreeMap<String, String>>,
    pub quick_record_profile: String,
}

/// Auto-paste, clipboard behavior, and focused-app context capture settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PasteFocusSettings {
    pub auto_paste: bool,
    pub copy_clipboard: bool,
    pub restore_clipboard: bool,
    pub app_context_enabled: bool,
    pub app_context_read_text: bool,
    pub app_context_excluded_apps: Vec<String>,
    pub macos_accessibility_intro_seen: bool,
    pub macos_accessibility_granted: Option<bool>,
    pub macos_signing_notice_seen: bool,
    pub command_mode_insert_without_selection: bool,
}

impl Default for PasteFocusSettings {
    fn default() -> Self {
        Self {
            auto_paste: true,
            copy_clipboard: true,
            restore_clipboard: false,
            app_context_enabled: true,
            app_context_read_text: false,
            app_context_excluded_apps: Vec::new(),
            macos_accessibility_intro_seen: false,
            macos_accessibility_granted: None,
            macos_signing_notice_seen: false,
            command_mode_insert_without_selection: true,
        }
    }
}

/// Theme, typography scale, and recording/streaming overlay appearance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub ui_theme: UiTheme,
    /// Rust writes defaults to disk, so a reset needs a separate presence bit.
    pub ui_theme_inherited: bool,
    pub ui_font_scale: u16,
    pub recording_overlay_look: RecordingOverlayLook,
    pub recording_overlay_dot: bool,
    pub recording_overlay_text: bool,
    pub recording_overlay_clock: bool,
    pub show_transcription_progress: bool,
    pub streaming_overlay_font_size: u16,
    pub streaming_overlay_layout: StreamingOverlayLayout,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            ui_theme: UiTheme::Dark,
            ui_theme_inherited: true,
            ui_font_scale: 100,
            recording_overlay_look: RecordingOverlayLook::Bars,
            recording_overlay_dot: true,
            recording_overlay_text: true,
            recording_overlay_clock: true,
            show_transcription_progress: true,
            streaming_overlay_font_size: 16,
            streaming_overlay_layout: StreamingOverlayLayout::Header,
        }
    }
}

/// AI transcript cleanup, model providers, batch upload cleanup, and transforms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiCleanupSettings {
    pub transcript_cleanup_enabled: bool,
    pub transcript_cleanup_level: CleanupLevel,
    pub transcript_cleanup_prompt: String,
    pub transcript_cleanup_provider: String,
    pub transcript_cleanup_model: String,
    pub transcript_cleanup_model_sort: String,
    pub transcript_cleanup_reasoning: ReasoningEffort,
    pub cleanup_endpoint_provider: String,
    pub cleanup_agent_offer_answered: bool,
    #[serde(alias = "fv_cleanup_agent_consent")]
    pub cleanup_agent_consent: String,
    pub cleanup_model_memory: BTreeMap<String, Value>,
    pub text_llm_profiles: Vec<Value>,
    pub transcript_cleanup_profiles: Option<Value>,
    pub transcript_batch_relation: BatchRelation,
    pub transcript_batch_custom_instructions: String,
    pub transcript_batch_custom_combine: bool,
    pub text_transforms: Option<Vec<Value>>,
}

impl Default for AiCleanupSettings {
    fn default() -> Self {
        Self {
            transcript_cleanup_enabled: false,
            transcript_cleanup_level: CleanupLevel::Medium,
            transcript_cleanup_prompt: String::new(),
            transcript_cleanup_provider: "openrouter".to_owned(),
            transcript_cleanup_model: "openrouter/free".to_owned(),
            transcript_cleanup_model_sort: "alphabetical".to_owned(),
            transcript_cleanup_reasoning: ReasoningEffort::Off,
            cleanup_endpoint_provider: "openrouter".to_owned(),
            cleanup_agent_offer_answered: false,
            cleanup_agent_consent: String::new(),
            cleanup_model_memory: BTreeMap::new(),
            text_llm_profiles: Vec::new(),
            transcript_cleanup_profiles: None,
            transcript_batch_relation: BatchRelation::Separate,
            transcript_batch_custom_instructions: String::new(),
            transcript_batch_custom_combine: false,
            text_transforms: None,
        }
    }
}

/// Personal dictionary, snippets, app writing styles, and learned cleanup rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonalizeSettings {
    pub dictation_dictionary: Vec<Value>,
    pub dictionary_learn_enabled: bool,
    pub dictionary_steer_recognition: bool,
    pub dictation_snippets: Vec<Value>,
    pub snippets_enabled: bool,
    pub app_styles_enabled: bool,
    pub app_style_tones: Option<BTreeMap<String, String>>,
    pub app_style_overrides: Vec<Value>,
    pub transcript_cleanup_rules: Vec<Value>,
}

impl Default for PersonalizeSettings {
    fn default() -> Self {
        Self {
            dictation_dictionary: Vec::new(),
            dictionary_learn_enabled: true,
            dictionary_steer_recognition: true,
            dictation_snippets: Vec::new(),
            snippets_enabled: true,
            app_styles_enabled: true,
            app_style_tones: None,
            app_style_overrides: Vec::new(),
            transcript_cleanup_rules: Vec::new(),
        }
    }
}

/// Meeting Mode, diarization, post-meeting reports, local web UI, and TypeSafe fast judgments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MeetingSettings {
    pub meeting_setup_complete: bool,
    pub meeting_mode_intro_seen: bool,
    pub meeting_asr_model: String,
    pub meeting_asr_source: MeetingAsrSource,
    pub meeting_speech_separate: bool,
    pub meeting_language: String,
    pub meeting_llm_provider: String,
    pub meeting_llm_model: String,
    pub meeting_agent_core: String,
    pub meeting_builtin_agent_last: String,
    pub meeting_backup_agent: String,
    pub meeting_agent_models: BTreeMap<String, Value>,
    pub meeting_model_memory: BTreeMap<String, Value>,
    pub meeting_live_thinking: ReasoningEffort,
    pub meeting_final_thinking: ReasoningEffort,
    pub meeting_end_redecode: bool,
    pub meeting_redecode_coverage_guard: bool,
    pub meeting_end_polish: bool,
    pub meeting_insight_review: bool,
    pub meeting_insight_review_consent: String,
    pub meeting_insight_review_sensitivity: InsightReviewSensitivity,
    pub meeting_end_report: bool,
    pub meeting_report_ribbon: bool,
    pub meeting_report_brief: bool,
    pub meeting_report_signal: bool,
    pub meeting_speaker_id_backend: MeetingSpeakerIdBackend,
    pub meeting_past_recall_enabled: bool,
    pub meeting_context_folder_enabled: bool,
    /// Dictating during a meeting: `private` keeps those words out of the meeting recording,
    /// `shared` leaves them in.
    pub meeting_quick_record: String,
    pub meeting_context_folder_path: String,
    pub meeting_web_ui_enabled: bool,
    pub meeting_server_bind: MeetingServerBind,
    pub meeting_server_port: u16,
    #[serde(alias = "fv_meeting_remote_fingerprint")]
    pub meeting_remote_fingerprint: String,
    pub meeting_unsupported_platform_ack: bool,
    pub meeting_linux_preview_ack_version: u16,
    /// `ask`, `always_record` or `dont_offer`.
    pub meeting_call_detection_policy: String,
    /// `{app or site: {label, policy}}` for each call app seen or set.
    pub meeting_call_detection_apps: BTreeMap<String, Value>,
    pub meeting_call_auto_stop: bool,
    /// Remind about a running meeting this often; 0 is off.
    pub meeting_check_in_minutes: u32,
    pub typesafe_enabled: bool,
    pub typesafe_provider: TypeSafeProvider,
    pub typesafe_text_model: TypeSafeTextModel,
    pub typesafe_citations_enabled: bool,
    pub typesafe_semantic_search_enabled: bool,
    pub typesafe_question_radar_enabled: bool,
    pub typesafe_highlights_enabled: bool,
    pub typesafe_topic_shift_enabled: bool,
    pub typesafe_voice_commands_enabled: bool,
    pub typesafe_voice_command_names: Option<Vec<String>>,
}

impl MeetingSettings {
    /// Python saves the previous built-in provider when the user switches to
    /// an MCP assistant. Resolve it only for an explicit built-in selection.
    #[must_use]
    pub fn builtin_note_taker(&self) -> Option<&str> {
        let core = match self.meeting_agent_core.as_str() {
            "none" | "external_mcp" => self.meeting_builtin_agent_last.as_str(),
            active => active,
        };
        match core {
            "direct" => Some("pi"),
            "pi" | "opencode" | "claude_code" | "codex" | "opencode_cli" | "remote_host" => {
                Some(core)
            }
            _ => None,
        }
    }
}

impl Default for MeetingSettings {
    fn default() -> Self {
        Self {
            meeting_setup_complete: false,
            meeting_mode_intro_seen: false,
            meeting_asr_model: String::new(),
            meeting_asr_source: MeetingAsrSource::Local,
            meeting_speech_separate: false,
            meeting_language: "auto".to_owned(),
            meeting_llm_provider: "openrouter".to_owned(),
            meeting_llm_model: "openrouter/free".to_owned(),
            meeting_agent_core: "pi".to_owned(),
            meeting_builtin_agent_last: String::new(),
            meeting_backup_agent: String::new(),
            meeting_agent_models: BTreeMap::new(),
            meeting_model_memory: BTreeMap::new(),
            meeting_live_thinking: ReasoningEffort::Low,
            meeting_final_thinking: ReasoningEffort::Medium,
            meeting_end_redecode: false,
            meeting_redecode_coverage_guard: false,
            meeting_end_polish: true,
            meeting_insight_review: false,
            meeting_insight_review_consent: String::new(),
            meeting_insight_review_sensitivity: InsightReviewSensitivity::Normal,
            meeting_end_report: true,
            meeting_report_ribbon: true,
            meeting_report_brief: true,
            meeting_report_signal: true,
            meeting_speaker_id_backend: MeetingSpeakerIdBackend::Local,
            meeting_past_recall_enabled: false,
            meeting_context_folder_enabled: false,
            meeting_quick_record: "private".to_owned(),
            meeting_context_folder_path: String::new(),
            meeting_web_ui_enabled: false,
            meeting_server_bind: MeetingServerBind::Localhost,
            meeting_server_port: 0,
            meeting_remote_fingerprint: String::new(),
            meeting_unsupported_platform_ack: false,
            meeting_linux_preview_ack_version: 0,
            meeting_call_detection_policy: "ask".to_owned(),
            meeting_call_detection_apps: BTreeMap::new(),
            meeting_call_auto_stop: false,
            meeting_check_in_minutes: 0,
            typesafe_enabled: false,
            typesafe_provider: TypeSafeProvider::TypeSafe,
            typesafe_text_model: TypeSafeTextModel::Meeting,
            typesafe_citations_enabled: false,
            typesafe_semantic_search_enabled: false,
            typesafe_question_radar_enabled: false,
            typesafe_highlights_enabled: false,
            typesafe_topic_shift_enabled: true,
            typesafe_voice_commands_enabled: false,
            typesafe_voice_command_names: None,
        }
    }
}

/// Walkthrough capture, screenshot markup, and write-up export settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WalkthroughSettings {
    pub walkthrough_title: String,
    pub walkthrough_show_details: bool,
    pub walkthrough_show_about: bool,
    pub walkthrough_show_captions: bool,
    pub walkthrough_page_size: WalkthroughPageSize,
    pub walkthrough_copy_format: WalkthroughCopyFormat,
    pub walkthrough_intro_seen: bool,
    pub walkthrough_minimize_to_tray: bool,
    pub walkthrough_write_up: bool,
    pub walkthrough_write_up_agent: String,
    pub walkthrough_write_up_instructions: String,
    pub walkthrough_write_up_styles: Option<Vec<Value>>,
    pub walkthrough_send_folders: Vec<String>,
    pub walkthrough_write_up_notes: bool,
    pub walkthrough_snap_mode: WalkthroughSnapMode,
    pub walkthrough_auto_mode: bool,
    pub walkthrough_capture_delay: u16,
    pub walkthrough_keep_marks: bool,
    pub snap_to_edges: bool,
    pub snap_box_infill: bool,
    pub snap_redact_style: SnapRedactStyle,
    pub walkthrough_closed: String,
}

impl Default for WalkthroughSettings {
    fn default() -> Self {
        Self {
            walkthrough_title: "Walkthrough".to_owned(),
            walkthrough_show_details: true,
            walkthrough_show_about: true,
            walkthrough_show_captions: true,
            walkthrough_page_size: WalkthroughPageSize::Auto,
            walkthrough_copy_format: WalkthroughCopyFormat::Pdf,
            walkthrough_intro_seen: false,
            walkthrough_minimize_to_tray: false,
            walkthrough_write_up: false,
            walkthrough_write_up_agent: "claude_code".to_owned(),
            walkthrough_write_up_instructions: String::new(),
            walkthrough_write_up_styles: None,
            walkthrough_send_folders: Vec::new(),
            walkthrough_write_up_notes: false,
            walkthrough_snap_mode: WalkthroughSnapMode::Region,
            walkthrough_auto_mode: false,
            walkthrough_capture_delay: 0,
            walkthrough_keep_marks: false,
            snap_to_edges: true,
            snap_box_infill: false,
            snap_redact_style: SnapRedactStyle::Blackout,
            walkthrough_closed: String::new(),
        }
    }
}

/// Local MCP server, Agent HTTP API, voice actions, webhooks, programs, and text filters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutomationSettings {
    pub mcp_enabled: bool,
    pub mcp_port: u16,
    pub mcp_tailscale_enabled: bool,
    pub mcp_retitle_transcriptions: bool,
    pub mcp_retitle_meetings: bool,
    /// Let assistants attach notes and tags to saved records.
    pub mcp_manage_annotations: bool,
    pub mcp_settings_access: bool,
    pub mcp_writable_settings: BTreeMap<String, Value>,
    pub mcp_events_enabled: bool,
    pub api_live_events: bool,
    pub api_run_actions: bool,
    pub api_control_recording: bool,
    pub api_text_filters: bool,
    pub api_agent_prompts: bool,
    /// Let assistants change the dictionary, snippets and app styles.
    pub api_manage_personalization: bool,
    /// Let assistants start, edit and end meetings.
    pub api_control_meetings: bool,
    /// Let assistants write notes, cards and reports as the meeting agent.
    pub api_meeting_intelligence: bool,
    /// Let assistants read saved walkthroughs.
    pub api_read_walkthroughs: bool,
    /// Let assistants record walkthroughs and take screenshots.
    pub api_control_walkthroughs: bool,
    /// Let assistants change learned cleanup rules.
    pub api_manage_cleanup_rules: bool,
    /// Let assistants choose models and microphones, transcribe files and move windows.
    pub api_control_app: bool,
    pub actions: Vec<Value>,
    pub voice_routing_enabled: bool,
    /// A legacy preference, never permission to send a dictation to the judge.
    pub voice_routing_on_dictation: bool,
    /// Offer a one-time confirmation on this desktop when a dictation begins
    /// with an action name. The confirmation itself is never persisted.
    pub voice_routing_confirm_on_dictation: bool,
    pub automation_webhooks: Vec<Value>,
    pub automation_programs: Vec<Value>,
    pub automation_filters: Vec<Value>,
    /// Installed plugins, each with its code and the approval it needs to run.
    pub automation_plugins: Vec<Value>,
}

impl Default for AutomationSettings {
    fn default() -> Self {
        Self {
            mcp_enabled: false,
            mcp_port: MCP_DEFAULT_PORT,
            mcp_tailscale_enabled: false,
            mcp_retitle_transcriptions: false,
            mcp_retitle_meetings: false,
            mcp_manage_annotations: false,
            mcp_settings_access: false,
            mcp_writable_settings: BTreeMap::new(),
            mcp_events_enabled: false,
            api_live_events: true,
            api_run_actions: false,
            api_control_recording: false,
            api_text_filters: false,
            api_agent_prompts: false,
            api_manage_personalization: false,
            api_control_meetings: false,
            api_meeting_intelligence: false,
            api_read_walkthroughs: false,
            api_control_walkthroughs: false,
            api_manage_cleanup_rules: false,
            api_control_app: false,
            actions: Vec::new(),
            voice_routing_enabled: false,
            voice_routing_on_dictation: false,
            voice_routing_confirm_on_dictation: false,
            automation_webhooks: Vec::new(),
            automation_programs: Vec::new(),
            automation_filters: Vec::new(),
            automation_plugins: Vec::new(),
        }
    }
}

/// Remote Engine client pairing and host sharing configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    pub remote_engine_client: Option<BTreeMap<String, Value>>,
    pub remote_host_enabled: bool,
    pub remote_host_model_management: bool,
    pub remote_host_port: u16,
    pub remote_host_devices: Vec<Value>,
    pub remote_host_tailscale_trust: bool,
    pub remote_host_keep_records: bool,
    /// Gigabytes all paired computers together, and each of them, may keep here. 0 is no limit.
    pub remote_host_max_storage_gb: u32,
    pub remote_host_max_client_storage_gb: u32,
    pub remote_host_manage_mcp: bool,
    /// AI this computer does for paired ones, each its own choice.
    pub remote_host_text_cleanup: bool,
    pub remote_host_fast_judgments: bool,
    pub remote_host_walkthrough_writeup: bool,
    pub remote_host_meeting_ai: bool,
    pub remote_host_agent_ask: bool,
    /// Where the web page that sets another computer up is served, while an invite is open.
    pub remote_host_invite_port: u16,
    /// Leave computers' names out of the statistics paired computers see.
    pub remote_host_hide_stats_names: bool,
    /// What did each job here before the paired host took it.
    pub remote_route_previous: BTreeMap<String, Value>,
    pub remote_records_location: RemoteRecordsLocation,
    pub remote_client_history: bool,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            remote_engine_client: None,
            remote_host_enabled: false,
            remote_host_model_management: false,
            remote_host_port: REMOTE_HOST_DEFAULT_PORT,
            remote_host_devices: Vec::new(),
            remote_host_tailscale_trust: true,
            remote_host_keep_records: false,
            remote_host_max_storage_gb: 0,
            remote_host_max_client_storage_gb: 0,
            remote_host_manage_mcp: false,
            remote_host_text_cleanup: false,
            remote_host_fast_judgments: false,
            remote_host_walkthrough_writeup: false,
            remote_host_meeting_ai: false,
            remote_host_agent_ask: false,
            remote_host_invite_port: 47_822,
            remote_host_hide_stats_names: false,
            remote_route_previous: BTreeMap::new(),
            remote_records_location: RemoteRecordsLocation::Local,
            remote_client_history: false,
        }
    }
}

/// Automatic update check and backup schedule configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatesBackupSettings {
    pub update_check_enabled: bool,
    pub update_notify_enabled: bool,
    pub update_restart_prompt_enabled: bool,
    pub update_beta_track_enabled: bool,
    pub update_last_check_at: Option<Value>,
    pub update_last_failed_check_at: Option<Value>,
    pub update_api_retry_at: Option<Value>,
    pub backup_auto_enabled: bool,
    pub backup_interval_days: u32,
    pub backup_keep_count: u32,
    pub backup_directory: String,
    #[serde(alias = "fv_import")]
    pub import_metadata: Option<BTreeMap<String, Value>>,
}

impl Default for UpdatesBackupSettings {
    fn default() -> Self {
        Self {
            update_check_enabled: true,
            update_notify_enabled: true,
            update_restart_prompt_enabled: true,
            update_beta_track_enabled: false,
            update_last_check_at: None,
            update_last_failed_check_at: None,
            update_api_retry_at: None,
            backup_auto_enabled: false,
            backup_interval_days: 7,
            backup_keep_count: 5,
            backup_directory: String::new(),
            import_metadata: None,
        }
    }
}

/// Stored privacy and cloud consent flags.
///
/// Per `docs/port/differences.md` (`a04-meeting-insights-per-meeting` and
/// `a04-meeting-speaker-pass-desktop-only`), live meeting insights and OpenAI speaker passes
/// still require fresh per-meeting confirmation; these fields are retained for settings-file
/// compatibility with upstream OpenWhisper.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConsentSettings {
    pub meeting_cloud_consent_given: bool,
    pub meeting_cloud_last_enabled: bool,
    pub meeting_audio_upload_consent_given: bool,
}

// ---------------------------------------------------------------------------
// Root AppSettings
// ---------------------------------------------------------------------------

/// Complete OpenWhisper settings document matching `openwhisper_settings.json`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    #[serde(flatten)]
    pub general: GeneralSettings,
    #[serde(flatten)]
    pub audio: AudioSettings,
    #[serde(flatten)]
    pub speech: SpeechSettings,
    #[serde(flatten)]
    pub hotkeys: HotkeySettings,
    #[serde(flatten)]
    pub paste: PasteFocusSettings,
    #[serde(flatten)]
    pub appearance: AppearanceSettings,
    #[serde(flatten)]
    pub ai: AiCleanupSettings,
    #[serde(flatten)]
    pub personalize: PersonalizeSettings,
    #[serde(flatten)]
    pub meetings: MeetingSettings,
    #[serde(flatten)]
    pub walkthroughs: WalkthroughSettings,
    #[serde(flatten)]
    pub automation: AutomationSettings,
    #[serde(flatten)]
    pub remote: RemoteSettings,
    #[serde(flatten)]
    pub updates: UpdatesBackupSettings,
    #[serde(flatten)]
    pub privacy: PrivacyConsentSettings,
    /// Unknown, future, or dropped-engine keys preserved verbatim on round-trip.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Meeting Mode needs a one-time acknowledgement on preview and unsupported desktops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum MeetingModeNotice {
    LinuxPreview,
    Unsupported,
}

const LINUX_PREVIEW_VERSION: u16 = 1;

impl AppSettings {
    /// Rust writes defaults to disk, so remember an explicit selection
    /// separately from the initially populated OpenRouter fields.
    #[must_use]
    pub fn cleanup_agent_offer_pending(&self) -> bool {
        self.ai.transcript_cleanup_enabled
            && !self.ai.cleanup_agent_offer_answered
            && self.ai.transcript_cleanup_provider == "openrouter"
            && self.ai.transcript_cleanup_model == "openrouter/free"
            && !self.ai.cleanup_model_memory.contains_key("openrouter")
    }

    /// Commit an approved runner selection. Each CLI gets independent model
    /// memory, and returning to the built-in picker restores the last endpoint.
    pub fn select_cleanup_runner(&mut self, provider: &str, model: &str, agent_id: Option<&str>) {
        let previous = self.ai.transcript_cleanup_provider.trim();
        let previous_key = if matches!(previous, "installed-agent" | "installed_agent") {
            self.extra
                .get("cleanup_installed_agent_id")
                .and_then(Value::as_str)
        } else {
            self.ai.cleanup_endpoint_provider = previous.to_owned();
            Some(previous)
        };
        if let Some(key) = previous_key.filter(|key| !key.is_empty()) {
            self.ai.cleanup_model_memory.insert(
                key.to_owned(),
                Value::String(self.ai.transcript_cleanup_model.clone()),
            );
        }

        let provider = provider.trim();
        let model = model.trim();
        let key = if let Some(id) = agent_id {
            self.extra.insert(
                "cleanup_installed_agent_id".into(),
                Value::String(id.to_owned()),
            );
            id
        } else {
            self.extra.remove("cleanup_installed_agent_id");
            self.ai.cleanup_endpoint_provider = provider.to_owned();
            provider
        };
        self.extra.insert(
            "cleanup_installed_agent_approved".into(),
            Value::Bool(agent_id.is_some()),
        );
        self.ai
            .cleanup_model_memory
            .insert(key.to_owned(), Value::String(model.to_owned()));
        self.ai.transcript_cleanup_provider = provider.to_owned();
        self.ai.transcript_cleanup_model = model.to_owned();
        self.ai.cleanup_agent_offer_answered = true;
    }

    #[must_use]
    pub fn meeting_mode_notice(
        &self,
        os: &str,
        arch: &str,
        macos_major: Option<u32>,
    ) -> Option<MeetingModeNotice> {
        match os {
            "windows" => None,
            "macos" if macos_major.is_some_and(|major| major >= 13) => None,
            "linux" if matches!(arch, "x86_64" | "aarch64") => {
                (self.meetings.meeting_linux_preview_ack_version != LINUX_PREVIEW_VERSION)
                    .then_some(MeetingModeNotice::LinuxPreview)
            }
            _ => (!self.meetings.meeting_unsupported_platform_ack)
                .then_some(MeetingModeNotice::Unsupported),
        }
    }

    pub fn acknowledge_meeting_mode(&mut self, notice: MeetingModeNotice) {
        match notice {
            MeetingModeNotice::LinuxPreview => {
                self.meetings.meeting_linux_preview_ack_version = LINUX_PREVIEW_VERSION;
                self.meetings.meeting_mode_intro_seen = true;
            }
            MeetingModeNotice::Unsupported => self.meetings.meeting_unsupported_platform_ack = true,
        }
    }

    /// Persisted mode IDs predate the current rail. Upload (1) now lives on Quick Record.
    #[must_use]
    pub fn saved_tab(&self) -> u8 {
        match self.general.last_tab_index.as_ref().and_then(Value::as_u64) {
            Some(2) => 2,
            Some(3) => 3,
            _ => 0,
        }
    }

    /// Parse settings from JSON and apply in-place migrations for legacy values.
    pub fn from_json_str(json: &str) -> CoreResult<Self> {
        let mut raw: Value = serde_json::from_str(json)?;
        if let Some(all) = raw.as_object_mut() {
            let explicit = all
                .get("ui_theme")
                .is_some_and(|v| UiTheme::deserialize(v).is_ok());
            if explicit {
                all.entry("ui_theme_inherited")
                    .or_insert(Value::Bool(false));
            } else {
                all.remove("ui_theme_inherited");
            }
        }
        if let Some(all) = raw.as_object_mut()
            && let Some(legacy) = all.remove("hf_hub_offline")
            && !matches!(
                all.get("hf_access_policy").and_then(Value::as_str),
                Some("ask" | "always" | "never")
            )
        {
            // The old setting is untyped. Match the reference's truth test so
            // old offline profiles do not accidentally start offering downloads.
            let offline = match legacy {
                Value::Null => false,
                Value::Bool(value) => value,
                Value::Number(n) => n.as_f64() != Some(0.0),
                Value::Array(items) => !items.is_empty(),
                Value::Object(items) => !items.is_empty(),
                Value::String(text) => !text.is_empty(),
            };
            all.insert(
                "hf_access_policy".into(),
                Value::from(if offline { "never" } else { "ask" }),
            );
        }
        let mut settings: Self = match serde_json::from_value(raw.clone()) {
            Ok(settings) => settings,
            // One value from another version must not cost the user all the others.
            Err(err) => Self::without_unreadable(raw).ok_or(err)?,
        };
        settings.migrate_in_place();
        Ok(settings)
    }

    /// The settings in `raw` with each value that cannot be read left at its default.
    fn without_unreadable(raw: Value) -> Option<Self> {
        let Value::Object(mut all) = raw else {
            return None;
        };
        // Settings are independent top-level keys, so each can be tried alone.
        all.retain(|key, value| {
            let alone = serde_json::Map::from_iter([(key.clone(), value.clone())]);
            serde_json::from_value::<Self>(Value::Object(alone)).is_ok()
        });
        serde_json::from_value(Value::Object(all)).ok()
    }

    /// Serialize settings as pretty-printed JSON.
    pub fn to_json_string_pretty(&self) -> CoreResult<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Apply forward-compatible migrations for legacy OpenWhisper settings values.
    ///
    /// Returns a list of human-readable notes describing each migration applied.
    pub fn migrate_in_place(&mut self) -> Vec<String> {
        let mut notes = Vec::new();

        // Legacy pre-2.0 API model aliases -> "api" (keys.inc aliases::selected_model)
        match self.speech.selected_model.as_str() {
            "api_whisper" | "api_gpt4o" | "api_gpt4o_mini" => {
                let old = std::mem::replace(&mut self.speech.selected_model, "api".to_owned());
                notes.push(format!("migrated selected_model '{old}' -> 'api'"));
            }
            "" => {
                self.speech.selected_model = "parakeet".to_owned();
                notes.push("populated empty selected_model with 'parakeet'".to_owned());
            }
            _ => {}
        }

        self.migrate_meeting_model();

        // Legacy meeting_agent_core "direct" -> "pi" (both run the native in-process loop)
        if self.meetings.meeting_agent_core == "direct" {
            self.meetings.meeting_agent_core = "pi".to_owned();
            notes.push("migrated meeting_agent_core 'direct' -> 'pi'".to_owned());
        }

        if !matches!(
            self.meetings.meeting_call_detection_policy.as_str(),
            "ask" | "always_record" | "dont_offer"
        ) {
            self.meetings.meeting_call_detection_policy = "ask".to_owned();
            notes.push("reset unknown meeting_call_detection_policy".to_owned());
        }
        self.meetings.meeting_check_in_minutes = self.meetings.meeting_check_in_minutes.min(720);

        // Clamp font size & retention bounds matching keys.inc clamping rules
        let clamped_stream_font = self.appearance.streaming_overlay_font_size.clamp(10, 48);
        if clamped_stream_font != self.appearance.streaming_overlay_font_size {
            self.appearance.streaming_overlay_font_size = clamped_stream_font;
            notes.push(format!(
                "clamped streaming_overlay_font_size to {clamped_stream_font}"
            ));
        }

        if !VALID_UI_FONT_SCALES.contains(&self.appearance.ui_font_scale) {
            let old = self.appearance.ui_font_scale;
            self.appearance.ui_font_scale = 100;
            notes.push(format!("normalized invalid ui_font_scale {old} -> 100"));
        }

        if self.audio.max_saved_recordings < 1 {
            self.audio.max_saved_recordings = 1;
            notes.push("clamped max_saved_recordings to 1".to_owned());
        }

        if self.audio.max_saved_recordings_mb < 1 {
            self.audio.max_saved_recordings_mb = 1;
            notes.push("clamped max_saved_recordings_mb to 1".to_owned());
        }

        if !VALID_WALKTHROUGH_CAPTURE_DELAYS.contains(&self.walkthroughs.walkthrough_capture_delay)
        {
            let old = self.walkthroughs.walkthrough_capture_delay;
            self.walkthroughs.walkthrough_capture_delay = 0;
            notes.push(format!(
                "normalized invalid walkthrough_capture_delay {old} -> 0"
            ));
        }

        // Never forward an unknown imported preference to a speech provider.
        let norm_lang = crate::catalog::find_language(&self.meetings.meeting_language)
            .map_or(crate::catalog::AUTO_LANGUAGE_CODE, |entry| entry.code);
        if norm_lang != self.meetings.meeting_language {
            self.meetings.meeting_language = norm_lang.to_owned();
            notes.push("normalized meeting_language".to_owned());
        }

        // Trim and cap batch custom instructions at 2000 chars (keys.inc line 75)
        let trimmed = self.ai.transcript_batch_custom_instructions.trim();
        if trimmed.len() != self.ai.transcript_batch_custom_instructions.len()
            || trimmed.chars().count() > 2000
        {
            self.ai.transcript_batch_custom_instructions = trimmed.chars().take(2000).collect();
            notes.push("trimmed transcript_batch_custom_instructions".to_owned());
        }

        // Trim walkthrough title and write-up instructions
        let wt_title = self.walkthroughs.walkthrough_title.trim();
        if wt_title.is_empty() {
            self.walkthroughs.walkthrough_title = "Walkthrough".to_owned();
            notes.push("reset empty walkthrough_title to default".to_owned());
        } else if wt_title.len() != self.walkthroughs.walkthrough_title.len() {
            self.walkthroughs.walkthrough_title = wt_title.to_owned();
        }

        let wt_instr = self.walkthroughs.walkthrough_write_up_instructions.trim();
        if wt_instr.len() != self.walkthroughs.walkthrough_write_up_instructions.len() {
            self.walkthroughs.walkthrough_write_up_instructions = wt_instr.to_owned();
        }

        notes
    }

    /// Settings pages edit these keys through [`AppSettings::with_ui_patch`].
    #[must_use]
    pub fn ui_values(&self) -> serde_json::Map<String, Value> {
        let Ok(Value::Object(all)) = serde_json::to_value(self) else {
            return serde_json::Map::new();
        };
        all.into_iter()
            .filter(|(key, _)| UI_SETTING_KEYS.contains(&key.as_str()))
            .collect()
    }

    /// Merge `patch` and return the validated result. Unknown keys, wrong types and values
    /// outside the schema are refused, so a bad write never reaches the settings file.
    pub fn with_ui_patch(&self, patch: &serde_json::Map<String, Value>) -> CoreResult<Self> {
        let mut merged = serde_json::to_value(self)?;
        let Some(all) = merged.as_object_mut() else {
            return Err(CoreError::validation("settings", "must be an object"));
        };
        for (key, value) in patch {
            if !UI_SETTING_KEYS.contains(&key.as_str()) {
                return Err(CoreError::validation(
                    key,
                    "cannot be changed from Settings",
                ));
            }
            if key == "mcp_writable_settings" {
                // Merge only the changed grants. A stale settings window may
                // not restore a write permission just revoked in another one.
                let grants = crate::mcp_preferences::patch_grants(self, value)
                    .map_err(|message| CoreError::validation(key, message))?;
                all.insert(key.clone(), grants);
            } else {
                all.insert(key.clone(), value.clone());
            }
        }
        let mut next: Self = serde_json::from_value(merged)?;
        if patch.contains_key("meeting_agent_core")
            && matches!(
                next.meetings.meeting_agent_core.as_str(),
                "none" | "external_mcp"
            )
            && let Some(previous) = self.meetings.builtin_note_taker()
        {
            next.meetings.meeting_builtin_agent_last = previous.to_owned();
        }
        next.validate_review_choice(patch)?;
        // Python accepts older low ports on disk, but its Settings control only
        // offers unprivileged ports. Preserve the original on unrelated edits.
        if patch.contains_key("remote_host_port") && next.remote.remote_host_port < 1024 {
            return Err(CoreError::validation(
                "remote_host_port",
                "Enter a port between 1024 and 65535.",
            ));
        }
        if patch.contains_key("meeting_language") {
            let language = crate::catalog::find_language(&next.meetings.meeting_language)
                .ok_or_else(|| {
                    CoreError::validation(
                        "meeting_language",
                        "Choose a supported meeting language.",
                    )
                })?;
            next.meetings.meeting_language = language.code.to_owned();
        }
        if patch.contains_key("meeting_asr_model") {
            next.sync_meeting_whisper_choice();
        }
        if patch.contains_key("meeting_asr_source") || patch.contains_key("meeting_speech_separate")
        {
            next.pin_meeting_host();
        }
        if patch.contains_key("walkthrough_write_up_agent")
            && !matches!(
                next.walkthroughs.walkthrough_write_up_agent.as_str(),
                "claude_code" | "codex" | "opencode_cli"
            )
        {
            return Err(CoreError::validation(
                "walkthrough_write_up_agent",
                "Choose a local write-up agent",
            ));
        }
        if patch.contains_key("app_context_excluded_apps") {
            let mut seen = std::collections::HashSet::new();
            // Never silently evict or truncate a privacy exclusion.
            let names: Vec<String> = next
                .paste
                .app_context_excluded_apps
                .iter()
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty() && seen.insert(name.to_lowercase()))
                .collect();
            next.paste.app_context_excluded_apps = names;
        }
        if patch.contains_key("app_style_tones")
            && let Some(tones) = &next.personalize.app_style_tones
            && tones.iter().any(|(category, tone)| {
                !matches!(category.as_str(), "email" | "work" | "personal" | "other")
                    || !matches!(tone.as_str(), "formal" | "casual" | "very_casual")
            })
        {
            return Err(CoreError::validation(
                "app_style_tones",
                "unknown app category or tone",
            ));
        }
        next.validate()?;
        next.migrate_in_place();
        Ok(next)
    }

    /// Drop deprecated legacy streaming keys from `extra` (mirrors `LEGACY_STREAMING_KEYS`).
    pub fn drop_legacy_streaming_keys(&mut self) -> usize {
        let mut removed = 0;
        for key in LEGACY_STREAMING_KEYS {
            if self.extra.remove(*key).is_some() {
                removed += 1;
            }
        }
        removed
    }

    /// Validate settings invariants and return the first structured error if invalid.
    pub fn validate(&self) -> CoreResult<()> {
        if self.automation.mcp_port == 0 {
            return Err(CoreError::validation(
                "mcp_port",
                "must be between 1 and 65535",
            ));
        }
        if self.remote.remote_host_port == 0 {
            return Err(CoreError::validation(
                "remote_host_port",
                "must be between 1 and 65535",
            ));
        }
        if !VALID_UI_FONT_SCALES.contains(&self.appearance.ui_font_scale) {
            return Err(CoreError::validation(
                "ui_font_scale",
                format!(
                    "unsupported font scale {}; expected one of {:?}",
                    self.appearance.ui_font_scale, VALID_UI_FONT_SCALES
                ),
            ));
        }
        if !(10..=48).contains(&self.appearance.streaming_overlay_font_size) {
            return Err(CoreError::validation(
                "streaming_overlay_font_size",
                "must be between 10 and 48",
            ));
        }
        if !self.audio.streaming_chunk_duration.is_finite()
            || self.audio.streaming_chunk_duration <= 0.0
        {
            return Err(CoreError::validation(
                "streaming_chunk_duration",
                "must be a positive finite duration in seconds",
            ));
        }
        if self.audio.max_saved_recordings < 1 {
            return Err(CoreError::validation(
                "max_saved_recordings",
                "must be at least 1",
            ));
        }
        if self.audio.max_saved_recordings_mb < 1 {
            return Err(CoreError::validation(
                "max_saved_recordings_mb",
                "must be at least 1 MiB",
            ));
        }
        if !VALID_WALKTHROUGH_CAPTURE_DELAYS.contains(&self.walkthroughs.walkthrough_capture_delay)
        {
            return Err(CoreError::validation(
                "walkthrough_capture_delay",
                format!(
                    "unsupported delay {}; expected one of {:?}",
                    self.walkthroughs.walkthrough_capture_delay, VALID_WALKTHROUGH_CAPTURE_DELAYS
                ),
            ));
        }
        if !matches!(
            self.meetings.meeting_call_detection_policy.as_str(),
            "ask" | "always_record" | "dont_offer"
        ) {
            return Err(CoreError::validation(
                "meeting_call_detection_policy",
                "must be ask, always_record or dont_offer",
            ));
        }
        if self.meetings.meeting_check_in_minutes > 720 {
            return Err(CoreError::validation(
                "meeting_check_in_minutes",
                "must be 720 or less",
            ));
        }
        if self.speech.selected_model.trim().is_empty() {
            return Err(CoreError::validation(
                "selected_model",
                "speech engine selection must not be empty",
            ));
        }
        if !matches!(self.speech.speech_runtime.as_str(), "" | "cpu" | "cuda") {
            return Err(CoreError::validation(
                "speech_runtime",
                "must be empty, 'cpu', or 'cuda'",
            ));
        }
        Ok(())
    }

    /// Effective meeting speaker identification backend.
    ///
    /// Per `docs/port/differences.md` (`a10-openai-speakers-read-local`), a saved `openai`
    /// backend always reads as `local` for automatic processing; OpenAI speaker passes only
    /// run on explicit per-meeting user confirmation.
    #[must_use]
    pub fn effective_meeting_speaker_id_backend(&self) -> MeetingSpeakerIdBackend {
        match self.meetings.meeting_speaker_id_backend {
            MeetingSpeakerIdBackend::OpenAi => MeetingSpeakerIdBackend::Local,
            other => other,
        }
    }

    /// Return the active hotkey bindings, falling back to platform defaults when unset.
    #[must_use]
    pub fn resolved_hotkeys(&self, os: TargetOs) -> BTreeMap<String, String> {
        let mut bindings = default_hotkeys(os);
        if let Some(saved) = &self.hotkeys.hotkeys {
            // A saved empty string explicitly unbinds the action.
            bindings.extend(saved.clone());
        }
        bindings
    }

    /// Sanitize settings imported from another installation or backup archive.
    ///
    /// Per `docs/port/ARCHITECTURE.md` (amendment 16), turns off automation, MCP, and
    /// remote network opt-ins, and drops machine-specific pairings and local folder paths.
    pub fn sanitize_for_restore(&mut self) {
        self.meetings.meeting_web_ui_enabled = false;
        self.meetings.meeting_server_bind = MeetingServerBind::Localhost;
        self.meetings.meeting_insight_review = false;
        self.meetings.meeting_insight_review_consent.clear();
        self.automation.mcp_enabled = false;
        self.automation.mcp_tailscale_enabled = false;
        self.automation.mcp_events_enabled = false;
        self.automation.mcp_settings_access = false;
        self.automation.mcp_writable_settings.clear();
        self.automation.api_run_actions = false;
        self.automation.api_control_recording = false;
        self.automation.api_text_filters = false;
        self.automation.api_agent_prompts = false;
        self.automation.api_manage_personalization = false;
        self.automation.api_control_meetings = false;
        self.automation.api_meeting_intelligence = false;
        self.automation.api_read_walkthroughs = false;
        self.automation.api_control_walkthroughs = false;
        self.automation.api_manage_cleanup_rules = false;
        self.automation.api_control_app = false;
        self.automation.voice_routing_confirm_on_dictation = false;
        // Plugins stay installed, but the user turns each on again here.
        for plugin in &mut self.automation.automation_plugins {
            plugin["approved_sha256"] = Value::String(String::new());
        }
        self.remote.remote_host_enabled = false;
        self.remote.remote_host_text_cleanup = false;
        self.remote.remote_host_fast_judgments = false;
        self.remote.remote_host_walkthrough_writeup = false;
        self.remote.remote_host_meeting_ai = false;
        self.remote.remote_host_agent_ask = false;
        self.remote.remote_host_devices.clear();
        self.remote.remote_host_keep_records = false;
        for key in [
            "remote_host_save_directory",
            "remote_host_client_directories",
            "rust_previous_host_directories",
            "rust_previous_device_folders",
        ] {
            self.extra.remove(key);
        }
        self.replace_paired_client(None);
        self.remote.remote_host_manage_mcp = false;
        self.remote.remote_client_history = false;
        self.meetings.meeting_context_folder_enabled = false;
        self.meetings.meeting_context_folder_path.clear();
        self.general.save_directory.clear();
        self.general.recordings_directory.clear();
        self.general.meetings_directory.clear();
        self.general.captures_directory.clear();
        self.privacy.meeting_cloud_consent_given = false;
        self.privacy.meeting_audio_upload_consent_given = false;
    }
}

/// Platform default global hotkey map matching OpenWhisper's `config.py`.
#[must_use]
pub fn default_hotkeys(os: TargetOs) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    match os {
        TargetOs::MacOs => {
            map.insert("record_toggle".to_owned(), "ctrl+alt+r".to_owned());
            map.insert("cancel".to_owned(), "ctrl+alt+escape".to_owned());
            map.insert("enable_disable".to_owned(), "ctrl+alt+shift+r".to_owned());
            map.insert("minimize_tray".to_owned(), "ctrl+alt+m".to_owned());
        }
        TargetOs::Windows | TargetOs::Linux => {
            map.insert("record_toggle".to_owned(), "kp *".to_owned());
            map.insert("cancel".to_owned(), "kp -".to_owned());
            map.insert("enable_disable".to_owned(), "ctrl+alt+kp *".to_owned());
            map.insert("minimize_tray".to_owned(), "ctrl+alt+m".to_owned());
        }
    }
    for unbound in [
        "meeting_toggle",
        "command_mode",
        "scratchpad_toggle",
        "cycle_language",
        "paste_last_original",
        "route_record",
        "walkthrough",
        "screenshot",
    ] {
        map.insert(unbound.to_owned(), String::new());
    }
    map.insert("paste_walkthrough".to_owned(), "ctrl+shift+f12".to_owned());
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_offline_preference_respects_an_explicit_new_policy() {
        for (raw, expected) in [
            (json!({"hf_hub_offline":true}), HfAccessPolicy::Never),
            (json!({"hf_hub_offline":false}), HfAccessPolicy::Ask),
            (
                json!({"hf_hub_offline":true, "hf_access_policy":"invalid"}),
                HfAccessPolicy::Never,
            ),
            (
                json!({"hf_hub_offline":true, "hf_access_policy":"always"}),
                HfAccessPolicy::Always,
            ),
        ] {
            let migrated = AppSettings::from_json_str(&raw.to_string()).unwrap();
            assert_eq!(migrated.speech.hf_access_policy, expected);
            assert!(
                serde_json::to_value(migrated)
                    .unwrap()
                    .get("hf_hub_offline")
                    .is_none()
            );
        }
    }

    #[test]
    fn cleanup_offer_requires_unselected_enabled_defaults() {
        let mut settings = AppSettings::default();
        assert!(!settings.cleanup_agent_offer_pending());
        settings.ai.transcript_cleanup_enabled = true;
        assert!(settings.cleanup_agent_offer_pending());
        settings.ai.cleanup_agent_offer_answered = true;
        assert!(!settings.cleanup_agent_offer_pending());
        settings.ai.cleanup_agent_offer_answered = false;
        settings.select_cleanup_runner("openrouter", "openrouter/free", None);
        assert!(!settings.cleanup_agent_offer_pending());
    }

    #[test]
    fn approved_cleanup_runners_keep_separate_models_and_restore_last_endpoint() {
        let mut settings = AppSettings::default();
        settings.ai.transcript_cleanup_provider = "openai".into();
        settings.ai.transcript_cleanup_model = "previous".into();
        settings.select_cleanup_runner("installed-agent", "first", Some("codex"));
        settings.select_cleanup_runner("installed-agent", "second", Some("claude_code"));
        assert_eq!(settings.ai.cleanup_endpoint_provider, "openai");
        assert_eq!(settings.ai.cleanup_model_memory["openai"], "previous");
        assert_eq!(settings.ai.cleanup_model_memory["codex"], "first");
        assert_eq!(settings.extra["cleanup_installed_agent_id"], "claude_code");
        settings.select_cleanup_runner("local-llm", "qwen", None);
        assert_eq!(settings.ai.cleanup_model_memory["claude_code"], "second");
        assert_eq!(settings.ai.cleanup_model_memory["local-llm"], "qwen");
        assert_eq!(settings.ai.cleanup_endpoint_provider, "local-llm");
        assert!(!settings.extra.contains_key("cleanup_installed_agent_id"));
        assert_eq!(settings.extra["cleanup_installed_agent_approved"], false);
    }

    #[test]
    fn saved_modes_keep_legacy_ids_and_platform_acknowledgements_separate() {
        let mut s = AppSettings::default();
        for (raw, id) in [
            (json!(0), 0),
            (json!(1), 0),
            (json!(2), 2),
            (json!(3), 3),
            (json!(4), 0),
            (json!("3"), 0),
            (Value::Null, 0),
        ] {
            s.general.last_tab_index = Some(raw);
            assert_eq!(s.saved_tab(), id);
        }
        assert_eq!(s.meeting_mode_notice("windows", "x86_64", None), None);
        assert_eq!(s.meeting_mode_notice("macos", "aarch64", Some(13)), None);
        assert_eq!(
            s.meeting_mode_notice("macos", "x86_64", Some(12)),
            Some(MeetingModeNotice::Unsupported)
        );
        s.acknowledge_meeting_mode(MeetingModeNotice::Unsupported);
        assert_eq!(s.meeting_mode_notice("linux", "arm", None), None);
        assert_eq!(
            s.meeting_mode_notice("linux", "aarch64", None),
            Some(MeetingModeNotice::LinuxPreview)
        );
        s.acknowledge_meeting_mode(MeetingModeNotice::LinuxPreview);
        assert_eq!(s.meeting_mode_notice("linux", "x86_64", None), None);
    }

    #[test]
    fn one_unknown_value_does_not_reset_the_rest() {
        let raw = r#"{"typesafe_provider": "someone_new", "meeting_check_in_minutes": "soon",
                      "dictation_active_language": "fr", "something_new": [1]}"#;
        let settings = AppSettings::from_json_str(raw).unwrap();
        assert_eq!(settings.speech.dictation_active_language, "fr");
        assert_eq!(
            settings.meetings.typesafe_provider,
            TypeSafeProvider::TypeSafe
        );
        assert!(settings.extra.contains_key("something_new"));
        assert!(AppSettings::from_json_str("not json").is_err());
        assert!(AppSettings::from_json_str("[]").is_err());
    }

    #[test]
    fn host_port_edits_follow_the_picker_while_previous_low_ports_still_load() {
        let old = AppSettings::from_json_str(r#"{"remote_host_port":443}"#).unwrap();
        old.validate().unwrap();
        assert_eq!(
            old.with_ui_patch(json!({"typesafe_enabled": true}).as_object().unwrap())
                .unwrap()
                .remote
                .remote_host_port,
            443
        );
        for (port, accepted) in [(1023, false), (1024, true), (65535, true), (65536, false)] {
            assert_eq!(
                old.with_ui_patch(json!({"remote_host_port":port}).as_object().unwrap())
                    .is_ok(),
                accepted
            );
        }
    }

    #[test]
    fn ui_patch_validates_and_keeps_every_other_key() {
        let settings = AppSettings::from_json_str(r#"{"future_key": 7}"#).expect("parse");
        let patch = |v: Value| match v {
            Value::Object(map) => map,
            _ => unreachable!(),
        };
        let next = settings
            .with_ui_patch(&patch(json!({
                "typesafe_enabled": true,
                "walkthrough_page_size": "a4",
                "walkthrough_capture_delay": 3,
                "snap_box_infill":true,
                "snap_redact_style": "pixelate",
                "walkthrough_minimize_to_tray": true,
                "walkthrough_write_up_notes": true
            })))
            .expect("valid patch");
        assert!(next.meetings.typesafe_enabled);
        assert_eq!(
            next.walkthroughs.walkthrough_page_size,
            WalkthroughPageSize::A4
        );
        assert_eq!(next.extra["future_key"], 7);
        assert_eq!(next.walkthroughs.walkthrough_capture_delay, 3);
        assert!(next.walkthroughs.snap_box_infill);
        assert_eq!(
            next.walkthroughs.snap_redact_style,
            SnapRedactStyle::Pixelate
        );
        assert!(
            next.with_ui_patch(
                serde_json::json!({"snap_redact_style": "transparent"})
                    .as_object()
                    .unwrap()
            )
            .is_err()
        );
        assert!(next.walkthroughs.walkthrough_minimize_to_tray);
        assert!(next.walkthroughs.walkthrough_write_up_notes);
        assert!(!next.ui_values().contains_key("minimize_to_tray"));

        for bad in [
            json!({"typesafe_enabled": "yes"}),
            json!({"walkthrough_page_size": "tabloid"}),
            json!({"mcp_enabled": true}),
            json!({"no_such_key": 1}),
        ] {
            assert!(
                settings.with_ui_patch(&patch(bad.clone())).is_err(),
                "{bad}"
            );
        }
        // Every key offered to the UI is part of the schema.
        assert_eq!(settings.ui_values().len(), UI_SETTING_KEYS.len());
    }

    #[test]
    fn empty_json_object_deserializes_to_defaults_and_validates() {
        let settings = AppSettings::from_json_str("{}").expect("parse empty object");
        assert_eq!(settings.speech.selected_model, "parakeet");
        assert_eq!(settings.appearance.ui_theme, UiTheme::Dark);
        assert_eq!(settings.appearance.ui_font_scale, 100);
        assert_eq!(
            settings.appearance.recording_overlay_look,
            RecordingOverlayLook::Bars
        );
        assert_eq!(settings.automation.mcp_port, 8767);
        assert_eq!(settings.remote.remote_host_port, 47821);
        assert!(settings.paste.auto_paste);
        assert!(settings.general.minimize_tray);
        settings
            .validate()
            .expect("default settings should validate");
    }

    #[test]
    fn preserves_unknown_and_dropped_engine_keys_on_round_trip() {
        let raw = r#"{
            "selected_model": "parakeet",
            "ui_theme": "light",
            "whisper_model": "large-v3",
            "whisper_compute_type": "float16",
            "custom_whisper_models": ["my-model"],
            "future_experimental_flag": { "enabled": true, "threshold": 42 }
        }"#;

        let settings = AppSettings::from_json_str(raw).expect("parse settings");
        assert_eq!(settings.appearance.ui_theme, UiTheme::Light);
        assert_eq!(
            settings.extra.get("whisper_model"),
            Some(&json!("large-v3"))
        );
        assert_eq!(
            settings.extra.get("whisper_compute_type"),
            Some(&json!("float16"))
        );
        assert_eq!(
            settings.extra.get("future_experimental_flag"),
            Some(&json!({"enabled": true, "threshold": 42}))
        );

        let serialized = settings.to_json_string_pretty().expect("serialize");
        let reparsed = AppSettings::from_json_str(&serialized).expect("reparse");
        assert_eq!(settings, reparsed);
        assert_eq!(
            reparsed.extra.get("whisper_model"),
            Some(&json!("large-v3"))
        );
    }

    #[test]
    fn migrates_legacy_aliases_and_clamps_out_of_range_values() {
        let raw = r#"{
            "selected_model": "api_gpt4o_mini",
            "recording_overlay_look": "live",
            "meeting_agent_core": "direct",
            "streaming_overlay_font_size": 99,
            "ui_font_scale": 105,
            "max_saved_recordings": 0,
            "walkthrough_capture_delay": 7,
            "meeting_language": " EN ",
            "streaming_overlay_enabled": true
        }"#;

        let mut settings = AppSettings::from_json_str(raw).expect("parse legacy settings");
        assert_eq!(settings.speech.selected_model, "api");
        assert_eq!(
            settings.appearance.recording_overlay_look,
            RecordingOverlayLook::Ribbon
        );
        assert_eq!(settings.meetings.meeting_agent_core, "pi");
        assert_eq!(settings.appearance.streaming_overlay_font_size, 48);
        assert_eq!(settings.appearance.ui_font_scale, 100);
        assert_eq!(settings.audio.max_saved_recordings, 1);
        assert_eq!(settings.walkthroughs.walkthrough_capture_delay, 0);
        assert_eq!(settings.meetings.meeting_language, "en");
        settings
            .validate()
            .expect("migrated settings should validate");

        let dropped = settings.drop_legacy_streaming_keys();
        assert_eq!(dropped, 1);
        assert!(!settings.extra.contains_key("streaming_overlay_enabled"));
    }

    #[test]
    fn openai_speaker_backend_reads_as_local_per_differences_md() {
        let mut settings = AppSettings::default();
        settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::OpenAi;
        assert_eq!(
            settings.effective_meeting_speaker_id_backend(),
            MeetingSpeakerIdBackend::Local
        );
        settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::Off;
        assert_eq!(
            settings.effective_meeting_speaker_id_backend(),
            MeetingSpeakerIdBackend::Off
        );
    }

    #[test]
    fn validation_catches_invalid_ports_and_scales() {
        let mut settings = AppSettings::default();
        settings.automation.mcp_port = 0;
        assert!(matches!(
            settings.validate(),
            Err(CoreError::Validation { ref field, .. }) if field == "mcp_port"
        ));

        let mut bad_scale = AppSettings::default();
        bad_scale.appearance.ui_font_scale = 200;
        assert!(matches!(
            bad_scale.validate(),
            Err(CoreError::Validation { ref field, .. }) if field == "ui_font_scale"
        ));
    }

    #[test]
    fn sanitize_for_restore_clears_network_opt_ins_and_pairings() {
        let mut settings = AppSettings::default();
        settings.meetings.meeting_web_ui_enabled = true;
        settings.meetings.meeting_server_bind = MeetingServerBind::Lan;
        settings.automation.mcp_enabled = true;
        settings.remote.remote_host_enabled = true;
        settings
            .remote
            .remote_host_devices
            .push(json!({"id": "dev-1"}));
        settings.meetings.meeting_context_folder_enabled = true;
        settings.meetings.meeting_context_folder_path = r"C:\Secrets".to_owned();
        settings.privacy.meeting_cloud_consent_given = true;
        settings.automation.voice_routing_confirm_on_dictation = true;

        settings.sanitize_for_restore();
        assert!(!settings.meetings.meeting_web_ui_enabled);
        assert_eq!(
            settings.meetings.meeting_server_bind,
            MeetingServerBind::Localhost
        );
        assert!(!settings.automation.mcp_enabled);
        assert!(!settings.remote.remote_host_enabled);
        assert!(settings.remote.remote_host_devices.is_empty());
        assert!(!settings.meetings.meeting_context_folder_enabled);
        assert!(settings.meetings.meeting_context_folder_path.is_empty());
        assert!(!settings.privacy.meeting_cloud_consent_given);
        assert!(!settings.automation.voice_routing_confirm_on_dictation);
    }

    #[test]
    fn default_hotkeys_differ_between_windows_and_macos() {
        let win = default_hotkeys(TargetOs::Windows);
        let mac = default_hotkeys(TargetOs::MacOs);
        assert_eq!(win.get("record_toggle").map(String::as_str), Some("kp *"));
        assert_eq!(win.get("cancel").map(String::as_str), Some("kp -"));
        assert_eq!(
            mac.get("record_toggle").map(String::as_str),
            Some("ctrl+alt+r")
        );
        assert_eq!(
            mac.get("cancel").map(String::as_str),
            Some("ctrl+alt+escape")
        );
        assert_eq!(
            win.get("paste_walkthrough").map(String::as_str),
            Some("ctrl+shift+f12")
        );
    }

    #[test]
    fn fiorivoce_legacy_field_aliases_deserialize_cleanly() {
        let raw = r#"{
            "fv_speech_runtime": "cuda",
            "fv_runtime_dir": "C:\\nemo-gpu",
            "fv_meeting_remote_fingerprint": "fp-abc",
            "fv_cleanup_agent_consent": "claude_code",
            "fv_import": { "source": "OpenWhisper", "version": "2.8.92" }
        }"#;
        let settings = AppSettings::from_json_str(raw).expect("parse legacy aliases");
        assert_eq!(settings.speech.speech_runtime, "cuda");
        assert_eq!(settings.speech.runtime_dir, r"C:\nemo-gpu");
        assert_eq!(settings.meetings.meeting_remote_fingerprint, "fp-abc");
        assert_eq!(settings.ai.cleanup_agent_consent, "claude_code");
        assert!(settings.updates.import_metadata.is_some());
        settings.validate().expect("aliased settings validate");
    }
}
