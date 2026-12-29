//! Headless-testable desktop composition root (`AppController`) wiring all 10 `ow-*` crates.
//!
//! `AppController` intentionally has **zero** dependency on Tauri window handles so every
//! desktop workflow (dictation, personalization, history/stats, meetings, walkthroughs,
//! backup/restore, updates, remote host, and bounded shutdown) can be exercised deterministically
//! in integration tests with fakes.

mod backups;
mod clipboard;
mod meeting_screenshots;
mod original;
mod pairing_save;
mod quick_record;
mod quit;
mod walkthrough_paste;
mod walkthrough_send;
mod walkthrough_writing;

pub use backups::UiBackupStatus;
pub use quick_record::UiRecordingProfile;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::controller_hooks::{FILTER_HANDLED_MESSAGE, FilterSet, Filtered};
use chrono::{DateTime, Utc};
use ow_ai::agents::{CliAgentRunner, InstalledAgentRunner, PassRequest};
use ow_ai::command::CommandPipeline;
use ow_ai::error::CancelToken as AiCancelToken;
use ow_ai::judge::FastJudge;
use ow_ai::llm::client::{ReqwestLlmClient, TextLlmClient, TranscriptCleanupClient};
use ow_ai::llm::profiles as llm_profiles;
use ow_ai::text::app_styles::{self as ai_styles, FocusIdentity, FocusSnapshot as AiFocusSnapshot};
use ow_ai::text::profiles::{
    CleanupProfile, RecordingProfile, automatic_profile, compose_profile_prompt,
    find_cleanup_profile, load_cleanup_profiles,
};
use ow_ai::text::prompts as ai_prompts;
use ow_ai::text::transforms::{TextTransform, load_transforms};
use ow_ai::text::{dictionary as ai_dict, snippets as ai_snippets};
use ow_audio::cues::{Cue, CuePlayer};
use ow_audio::{
    AudioBackend, AudioPlaybackBackend, AudioPlayer, AudioRecorder, CaptureStream,
    CpalAudioBackend, CpalPlaybackBackend, DeviceKey, RecorderCallbacks, RecorderConfig,
    RecordingResult, recover_recordings,
};
use ow_automation::actions::consent::{ActionConsentGate, FailClosedConsentGate};
use ow_automation::actions::runtime::{
    ActionRun, ActionRuntime, AgentDispatcher, ClipboardSink, FakeAgentDispatcher,
    FakeClipboardSink, FakeLinkOpener, LinkOpener,
};
use ow_automation::hooks::event_bus::EventBus;
use ow_automation::hooks::filters::FilterContext;
use ow_automation::hooks::models::FilterStage;
use ow_automation::hooks::programs::ProgramLauncher;
use ow_automation::hooks::webhooks::{InMemorySecretStore, ReqwestHttpTransport, SecretStore};
use ow_automation::mcp::tools::validate_setting_control;
use ow_core::host_records::{HostIndexChange, HostedKey, HostedKind};
use ow_core::{
    ActivityState, AppEvent, AppIdentity, AppInfo, AppPaths, AppSettings, CleanupLevel,
    DictationState, DictationStateMachine, DictionaryEntry as CoreDictionaryEntry, EventAppInfo,
    EventCleanupInfo, HfAccessPolicy, JobId, JobSource, MeetingServerBind, RecordingOverlayLook,
    RecordingRetentionMode, RecordingTriggerMode, ShutdownPlan, ShutdownReport, ShutdownStep,
    SnippetEntry as CoreSnippetEntry, StreamingOverlayLayout, UiTheme, WalkthroughCopyFormat,
    catalog, dictation_language::DictationLanguages,
};
use ow_db::backup::{
    ActivityGuard, BackupArchiveInfo, BackupCreateOptions, BackupInspection, BackupLockGate,
    BackupOperation, GateActivity, StagedRestore, inspect_backup as db_inspect_backup,
    stage_restore as db_stage_restore,
};
use ow_db::import::{ImportOptions, stage_import};
use ow_db::refs::{RecordKind, RefRepository};
use ow_db::{
    AnnotationInput, AppStyleOverride, CheckpointMode, CleanupRuleUpdate, Database, DictionaryTerm,
    DictionaryTermUpdate, ExportFormat, ExportOptions, HistoryEntry as DbHistory, HistoryFilter,
    HistoryRepository, HistoryUpdate, Meeting as DbMeeting, MeetingsRepository, NewCleanupRule,
    NewDictionaryTerm, NewHistoryEntry, NewSnippet, PersonalizeRepository, RecordAnnotation,
    Snippet as DbSnippet, SnippetUpdate, StatRecordInput, StatsFilter, StatsRepository,
    UpsertAppStyle, export_entries,
};
use ow_db::{OriginFilter, host_index};
use ow_engine::backend::{ParakeetBackend, ReadyState, SpeechBackend, TranscribeOptions};
use ow_engine::incremental::IncrementalDictation;
use ow_engine::scheduler::{
    ClaimGates, EngineLease, SpeechJob, SpeechLane, SpeechScheduler, StopRecordingOutcome,
};
use ow_engine::streaming::{StreamingConfig, StreamingPreviewMachine};
use ow_engine::{CancellationSource, audible};
use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker};
use ow_meeting::capture::{AudioChannel, MeetingAudioPort, compute_rms};
use ow_meeting::consent::MeetingConsentGate;
use ow_meeting::diarize::{LocalSpeakerModel, OnlineDiarizer, OpenAiSpeakerUploader};
use ow_meeting::engine::{MeetingEngine, MeetingEngineDeps, MeetingStartOptions};
use ow_meeting::refinalize::RefinalizeCoordinator;
use ow_platform::autopaste::{
    AutoPasteConfig, AutoPasteEngine, SyntheticKeysPort, default_synthetic_keys,
};
use ow_platform::capture::{FakeScreenCapture, ScreenCapturePort, default_screen_capture};
use ow_platform::clipboard::{ClipboardPort, ClipboardSnapshot, default_clipboard};
use ow_platform::components::ComponentStore;
use ow_platform::context_capture::{ContextCapture, allows_nearby_text, identity_only};
use ow_platform::credentials::{CredentialStore, default_credential_store};
use ow_platform::diagnostics::Diagnostics;
use ow_platform::focus::{FocusContextPort, FocusSnapshot, TextContext, default_focus_context};
use ow_platform::hotkeys::{HotkeyBackend, default_hotkey_backend};
use ow_platform::process::CancelToken as PlatformCancelToken;
use ow_platform::single_instance::{SingleInstanceGuard, SingleInstanceServer};
use ow_platform::updater::schedule::{UpdateSchedule, record_check, set_beta_track};
use ow_platform::updater::{
    FeedConfig, JournalPaths, ReleaseFeedClient, ReleaseTrack, ReqwestFeedClient,
    UPDATE_FEED_URL_ENV, UpdateJournal, UpdateSource, is_newer_version,
};
use ow_remote::ai_client::RemoteAi;
use ow_remote::history::{InMemoryHistorySource, PeerHistorySessionStore};
use ow_remote::mcp_session::PeerMcpSessionManager;
use ow_remote::records::{HostRecordStore, ManualRecordSync, StorageLimits};
use ow_walkthrough::WalkthroughSession;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tracing::{info, warn};
use uuid::Uuid;

use crate::adapters::{
    CliAgentDispatcher, CpalMeetingAudioPort, FakeFilePicker, FastVoiceRouteJudge, FilePickerPort,
    KeyringSecretStore, OsFilePicker, OsLinkOpener, PlatformCaretContextPort,
    PlatformClipboardSelectionPort, PlatformClipboardSink, default_agent_discovery,
};
use crate::bootstrap::{BootstrapContext, BootstrapReport, save_settings_atomic};
use crate::consent::DesktopConsentGate;
use crate::hotkeys_runtime::HotkeyRuntime;
pub use crate::phase8_dtos::{
    ApplyCleanupRunnerResult, AutomationActionInput, AutomationActionItem,
    BringBackRemoteDictationsResult, CaptureRegionInput, DiagnosticsSummary,
    DownloadAndApplyUpdateResult, HotkeyConflictItem, HotkeyConflictResult, InstalledAgentInfo,
    MeetingCustomReport, MeetingExportOutcome, MeetingQuestionAnswer, MeetingSpeakerRename,
    MeetingUpdatePatch, MicTestStartResult, MicTestStopResult, RecoverableMeeting,
    RemoteConnectedClient, RemoteMcpGrant, RemotePairChallenge, RemotePairCodeResult,
    RemotePendingApproval, RemoteSessionGrant, RemoteStatusSummary, RerunMeetingStepResult,
    ResolveRecoverableMeetingResult, SetMeetingInsightsResult, StagedComponentInfo,
    TestAutomationActionResult, TransferRemoteRecordsResult, UiAppUsageBreakdown,
    UiWalkthroughWriteupVersion, UpdateCheckOutcome,
};
use crate::runtime_discovery::{
    self, AdoptModelsResult, DismissGpuCrashOfferResult, DownloadComponentResult, GpuCrashOffer,
    RemoveComponentResult, UiComponentInfo,
};
use crate::servers::{
    BackgroundServers, LoopbackMcpListener, MeetingDashboardLinks, ServerStatuses,
    SetServerEnabledResult,
};
use crate::speech_router::SwitchableSpeechBackend;

// ---------------------------------------------------------------------------
// Error Type
// ---------------------------------------------------------------------------

/// Typed error returned by [`AppController`] operations and serialized cleanly to IPC strings.
#[derive(Debug, Error)]
pub enum ControllerError {
    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    Busy(String),

    #[error("{0}")]
    NotFound(String),

    #[error("Database error: {0}")]
    Database(#[from] ow_db::DbError),

    #[error("Backup error: {0}")]
    Backup(#[from] ow_db::BackupError),

    #[error("{0}")]
    Remote(#[from] ow_remote::RemoteError),

    #[error("Audio error: {0}")]
    Audio(#[from] ow_audio::AudioError),

    #[error("Speech engine error: {0}")]
    Engine(#[from] ow_engine::EngineError),

    #[error("Meeting error: {0}")]
    Meeting(#[from] ow_meeting::MeetingError),

    #[error("Walkthrough error: {0}")]
    Walkthrough(#[from] ow_walkthrough::WalkthroughError),

    #[error("Transcript saved in History. Clipboard delivery failed: {0}")]
    Delivery(ow_platform::PlatformError),

    #[error("Platform error: {0}")]
    Platform(#[from] ow_platform::PlatformError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type ControllerResult<T> = Result<T, ControllerError>;

// ---------------------------------------------------------------------------
// Event Emitter Abstraction (keeps controller decoupled from Tauri windows)
// ---------------------------------------------------------------------------

/// Receives UI-facing events from [`AppController`].
pub trait EventEmitter: Send + Sync {
    fn emit(&self, event_name: &str, payload: Value);
    fn walkthrough_click(&self, _id: &str, _point: ow_walkthrough::snap::Point) -> bool {
        false
    }
    fn finish_drawing(&self, _id: &str) {}
    fn finish_open_snap(&self, _id: &str) -> bool {
        false
    }
}

/// No-op emitter used in headless tests.
#[derive(Debug, Default)]
pub struct NoopEventEmitter;

impl EventEmitter for NoopEventEmitter {
    fn emit(&self, _event_name: &str, _payload: Value) {}
}

/// Recording emitter useful in unit and integration tests.
#[derive(Debug, Default)]
pub struct RecordingEventEmitter {
    events: Mutex<Vec<(String, Value)>>,
}

impl RecordingEventEmitter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn events(&self) -> Vec<(String, Value)> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl EventEmitter for RecordingEventEmitter {
    fn emit(&self, event_name: &str, payload: Value) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((event_name.to_owned(), payload));
    }
}

// ---------------------------------------------------------------------------
// Object-safe adapters for AutoPasteEngine<C, K>
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct DynClipboard(pub Arc<dyn ClipboardPort>);

impl ClipboardPort for DynClipboard {
    fn read_text(&self) -> ow_platform::PlatformResult<Option<String>> {
        self.0.read_text()
    }

    fn write_files(&self, files: &[PathBuf], text: &str) -> ow_platform::PlatformResult<()> {
        self.0.write_files(files, text)
    }

    fn write_image_file(
        &self,
        path: &std::path::Path,
        png: &[u8],
    ) -> ow_platform::PlatformResult<()> {
        self.0.write_image_file(path, png)
    }

    fn write_rich_text(
        &self,
        text: &str,
        html: Option<&str>,
        marker: Option<&[u8]>,
    ) -> ow_platform::PlatformResult<()> {
        self.0.write_rich_text(text, html, marker)
    }

    fn snapshot(&self) -> ow_platform::PlatformResult<ClipboardSnapshot> {
        self.0.snapshot()
    }

    fn restore_snapshot(&self, snapshot: &ClipboardSnapshot) -> ow_platform::PlatformResult<()> {
        self.0.restore_snapshot(snapshot)
    }

    fn read_marker(&self) -> ow_platform::PlatformResult<Option<Vec<u8>>> {
        self.0.read_marker()
    }

    fn sequence_number(&self) -> Option<u64> {
        self.0.sequence_number()
    }
}

#[derive(Clone)]
pub struct DynSyntheticKeys(pub Arc<dyn SyntheticKeysPort>);

impl SyntheticKeysPort for DynSyntheticKeys {
    fn send_paste(&self) -> ow_platform::PlatformResult<()> {
        self.0.send_paste()
    }

    fn send_copy(&self) -> ow_platform::PlatformResult<()> {
        self.0.send_copy()
    }

    fn send_ctrl_shift_v(&self) -> ow_platform::PlatformResult<()> {
        self.0.send_ctrl_shift_v()
    }

    fn send_shift_insert(&self) -> ow_platform::PlatformResult<()> {
        self.0.send_shift_insert()
    }

    fn type_text(&self, text: &str) -> ow_platform::PlatformResult<()> {
        self.0.type_text(text)
    }

    fn modifiers_held(&self) -> bool {
        self.0.modifiers_held()
    }
}

// ---------------------------------------------------------------------------
// Typed UI IPC DTOs mirroring `ui/src/lib/ipc.ts` 1:1
// ---------------------------------------------------------------------------

/// Mirrors `OverlayLabelPartsConfig` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiOverlayLabelParts {
    pub dot: bool,
    pub status: bool,
    pub timer: bool,
}

/// Mirrors `AppSettings` in `ui/src/lib/ipc.ts` 1:1 (camelCase).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAppSettings {
    /// Derived from the package. Never imported or persisted as a preference.
    #[serde(default)]
    pub client_only: bool,
    // General
    pub auto_paste: bool,
    pub copy_to_clipboard: bool,
    pub restore_clipboard: bool,
    pub minimize_to_tray: bool,
    pub launch_at_login: bool,
    pub retention_mode: String,
    pub retention_max_count: u32,
    pub retention_max_mb: u32,

    // Audio & Mic
    pub audio_input_device_id: Option<String>,
    pub audio_input_priority: Vec<String>,
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub vad_enabled: bool,

    // Speech Engine & Models
    pub selected_backend: String,
    pub selected_model_id: String,
    pub compute_device: String,
    pub language: String,
    pub engine_language: String,
    pub language_options: Vec<String>,
    pub dictation_languages: Vec<String>,
    pub active_language: String,
    pub streaming_enabled: bool,
    pub hf_access_policy: String,

    // Hotkeys & Profiles
    pub record_toggle_hotkey: String,
    pub global_hotkeys_enabled: bool,
    pub hands_free_latch: bool,
    pub cancel_hotkey: String,
    pub toggle_hotkey: String,
    pub minimize_tray_hotkey: String,
    pub scratchpad_hotkey: String,
    pub route_by_voice_hotkey: String,
    pub paste_original_hotkey: String,
    pub switch_language_hotkey: String,
    pub screenshot_hotkey: String,
    pub record_mode: String,
    pub meeting_toggle_hotkey: String,
    pub walkthrough_hotkey: String,
    pub paste_walkthrough_hotkey: String,
    pub command_mode_hotkey: String,

    // Overlays & Appearance
    pub theme_mode: String,
    pub accent_color: String,
    pub font_scale: u16,
    pub last_tab_index: u8,
    pub meeting_mode_notice: Option<ow_core::settings::MeetingModeNotice>,
    pub overlay_look: String,
    pub overlay_visible_look: String,
    pub overlay_show_labels: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay_label_parts: Option<UiOverlayLabelParts>,
    pub preview_layout: String,
    pub preview_font_size_pt: u16,

    // AI & Cleanup
    pub cleanup_enabled: bool,
    pub cleanup_level: String,
    pub cleanup_preset: String,
    pub cleanup_provider: String,
    pub cleanup_model: String,
    pub cleanup_custom_prompt: String,

    // Meetings
    #[serde(default)]
    pub meeting_setup_complete: bool,
    #[serde(default)]
    pub meeting_mode_intro_seen: bool,
    pub meeting_separate_engine: bool,
    pub meeting_auto_notes: bool,
    pub meeting_insights_enabled: bool,
    pub meeting_past_recall_enabled: bool,
    pub meeting_dashboard_bind: String,
    pub meeting_dashboard_port: u16,
    pub meeting_llm_provider: String,
    pub meeting_llm_model: String,

    // Walkthroughs
    pub walkthrough_default_export: String,
    pub walkthrough_ai_writeup: bool,

    // Automation & MCP
    pub mcp_session_active: bool,
    pub mcp_port: u16,
    pub mcp_allow_write_tools: bool,

    // Remote Engine
    pub remote_paired_host: Option<String>,
    pub remote_host_address: String,
    pub remote_connected: bool,

    // Updates
    pub check_for_updates: bool,
    pub notify_updates: bool,
    pub beta_channel: bool,
    pub developer_mode: bool,
}

// An omitted device leaves the preference intact. JSON null clears it.
fn deserialize_device_choice<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Partial patch mirroring `Partial<AppSettings>` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiAppSettingsPatch {
    pub auto_paste: Option<bool>,
    pub copy_to_clipboard: Option<bool>,
    pub restore_clipboard: Option<bool>,
    pub minimize_to_tray: Option<bool>,
    pub launch_at_login: Option<bool>,
    pub retention_mode: Option<String>,
    pub retention_max_count: Option<u32>,
    pub retention_max_mb: Option<u32>,

    #[serde(
        default,
        deserialize_with = "deserialize_device_choice",
        skip_serializing_if = "Option::is_none"
    )]
    pub audio_input_device_id: Option<Option<String>>,
    pub audio_input_priority: Option<Vec<String>>,
    pub echo_cancellation: Option<bool>,
    pub noise_suppression: Option<bool>,
    pub vad_enabled: Option<bool>,

    pub selected_backend: Option<String>,
    pub selected_model_id: Option<String>,
    pub compute_device: Option<String>,
    pub language: Option<String>,
    pub dictation_languages: Option<Vec<String>>,
    pub add_dictation_language: Option<String>,
    pub active_language: Option<String>,
    pub streaming_enabled: Option<bool>,
    pub hf_access_policy: Option<String>,

    pub record_toggle_hotkey: Option<String>,
    pub global_hotkeys_enabled: Option<bool>,
    pub hands_free_latch: Option<bool>,
    pub cancel_hotkey: Option<String>,
    pub toggle_hotkey: Option<String>,
    pub minimize_tray_hotkey: Option<String>,
    pub scratchpad_hotkey: Option<String>,
    pub route_by_voice_hotkey: Option<String>,
    pub paste_original_hotkey: Option<String>,
    pub switch_language_hotkey: Option<String>,
    pub screenshot_hotkey: Option<String>,
    pub record_mode: Option<String>,
    pub meeting_toggle_hotkey: Option<String>,
    pub walkthrough_hotkey: Option<String>,
    pub paste_walkthrough_hotkey: Option<String>,
    pub command_mode_hotkey: Option<String>,

    pub theme_mode: Option<String>,
    pub accent_color: Option<String>,
    pub font_scale: Option<u16>,
    pub last_tab_index: Option<u8>,
    pub acknowledge_meeting_mode: Option<ow_core::settings::MeetingModeNotice>,
    pub overlay_look: Option<String>,
    pub overlay_show_labels: Option<bool>,
    pub overlay_label_parts: Option<UiOverlayLabelParts>,
    pub preview_layout: Option<String>,
    pub preview_font_size_pt: Option<u16>,

    pub cleanup_enabled: Option<bool>,
    pub cleanup_level: Option<String>,
    pub cleanup_provider: Option<String>,
    pub cleanup_model: Option<String>,
    pub cleanup_custom_prompt: Option<String>,

    pub meeting_mode_intro_seen: Option<bool>,
    pub meeting_separate_engine: Option<bool>,
    pub meeting_auto_notes: Option<bool>,
    pub meeting_insights_enabled: Option<bool>,
    pub meeting_past_recall_enabled: Option<bool>,
    pub meeting_dashboard_bind: Option<String>,
    pub meeting_dashboard_port: Option<u16>,
    pub meeting_llm_provider: Option<String>,
    pub meeting_llm_model: Option<String>,

    pub walkthrough_default_export: Option<String>,
    pub walkthrough_ai_writeup: Option<bool>,

    pub mcp_session_active: Option<bool>,
    pub mcp_port: Option<u16>,
    pub mcp_allow_write_tools: Option<bool>,

    pub remote_paired_host: Option<Option<String>>,
    pub remote_host_address: Option<String>,
    pub remote_connected: Option<bool>,

    pub check_for_updates: Option<bool>,
    pub notify_updates: Option<bool>,
    pub beta_channel: Option<bool>,
    pub developer_mode: Option<bool>,
}

/// Mirrors `HistoryEntry` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiHistoryEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// Present only on the live result. Historical records don't retain host timings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation_stats: Option<UiDictationStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_name: Option<String>,
    /// `R-001`, `M-001` or `W-001`.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub text: String,
    pub raw_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<ow_db::history::TranscriptVersion>,
    /// The AI alternative is only sent separately when the original is displayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_text: Option<String>,
    pub created_at: String,
    pub duration_ms: i64,
    pub word_count: i64,
    pub source: String,
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_context: Option<String>,
    pub tags: Vec<String>,
    pub starred: bool,
    pub cleaned_up: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDictationStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<UiRecordingProfile>,
    pub transcription_ms: u64,
    pub cleanup_ms: Option<u64>,
    pub file_size_bytes: Option<u64>,
    pub remote_host: Option<String>,
    pub network_ms: Option<u64>,
    pub host_ms: Option<u64>,
    pub requests: u64,
}

/// Mirrors `HistoryQuery` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiHistoryQuery {
    pub local_only: bool,
    pub search: Option<String>,
    pub source: Option<String>,
    pub tag: Option<String>,
    pub starred_only: Option<bool>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

/// Mirrors `Partial<Pick<HistoryEntry, "title" | "tags" | "starred" | "annotations" | "version">>` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiHistoryEntryPatch {
    pub version: Option<ow_db::history::TranscriptVersion>,
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub starred: Option<bool>,
    pub annotations: Option<String>,
}

/// Mirrors `stop_dictation` return shape `{ state, entry? }` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopDictationResponse {
    pub state: DictationState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<UiHistoryEntry>,
}

/// Mirrors `StatsSummary` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiStatsSummary {
    pub total_dictations: i64,
    pub today_words: i64,
    pub total_words: i64,
    pub average_wpm: f64,
    pub time_saved_minutes: i64,
    pub streak_days: i64,
    pub storage_used_mb: u64,
}

/// Mirrors `MeetingSpeakerSegment` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiMeetingSpeakerSegment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_key: Option<String>,
    #[serde(default)]
    pub channel_label: String,
    pub speaker: String,
    pub speaker_color: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
}

/// Mirrors `MeetingInsight` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiMeetingInsight {
    pub id: String,
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_sec: Option<f64>,
}

/// Mirrors `MeetingSummary` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiMeetingSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_name: Option<String>,
    /// `R-001`, `M-001` or `W-001`.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub started_at: String,
    pub duration_sec: i64,
    pub speaker_count: usize,
    pub word_count: i64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalization_status: Option<String>,
    #[serde(default)]
    pub background_available: bool,
    pub has_notes: bool,
    pub has_insights: bool,
    pub engine_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum MeetingAnnotationEdit {
    Save {
        summary: String,
        notes: String,
        tags: Vec<String>,
    },
    Clear,
}

/// Mirrors `MeetingDetail` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiMeetingDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<ow_meeting::capture::CaptureStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_taker_message: Option<String>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_device_name: Option<String>,
    /// `R-001`, `M-001` or `W-001`.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub started_at: String,
    pub duration_sec: i64,
    pub speaker_count: usize,
    pub word_count: i64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalization_status: Option<String>,
    #[serde(default)]
    pub background_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalization: Option<ow_meeting::state::FinalizationDocument>,
    pub has_notes: bool,
    pub has_insights: bool,
    pub engine_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
    #[serde(default)]
    pub has_audio: bool,
    #[serde(default)]
    pub has_recording_folder: bool,
    #[serde(default)]
    pub reader_revision: String,
    #[serde(default)]
    pub speakers: Vec<ow_meeting::state::reader::ReaderSpeaker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_annotation: Option<RecordAnnotation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_report: Option<ow_meeting::export::ReaderReport>,
    pub summary_markdown: String,
    #[serde(default)]
    pub notes_markdown: String,
    #[serde(default)]
    pub captured_notes_markdown: String,
    pub segments: Vec<UiMeetingSpeakerSegment>,
    pub insights: Vec<UiMeetingInsight>,
}

pub use ow_walkthrough::desktop::{
    UiWalkthroughDetail, UiWalkthroughShot, UiWalkthroughSummary, WalkthroughDocumentAction,
    WalkthroughExportOutcome,
};
pub use ow_walkthrough::write_up::WalkthroughWriting;
pub use walkthrough_paste::WalkthroughReady;

/// Mirrors `DictionaryEntry` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDictionaryEntry {
    pub starred: bool,
    pub learned: bool,
    pub protected: bool,
    pub id: String,
    pub phrase: String,
    pub replacement: String,
    pub case_sensitive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDictionaryEntryInput {
    pub id: Option<String>,
    pub phrase: String,
    pub replacement: String,
    #[serde(default)]
    pub case_sensitive: bool,
    pub notes: Option<String>,
}

/// Mirrors `SnippetEntry` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSnippetEntry {
    pub allow_clipboard: bool,
    pub formatted: bool,
    pub id: String,
    pub trigger: String,
    pub expansion: String,
    pub category: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSnippetEntryInput {
    #[serde(default)]
    pub allow_clipboard: bool,
    #[serde(default)]
    pub formatted: bool,
    pub id: Option<String>,
    pub trigger: String,
    pub expansion: String,
    #[serde(default = "default_snippet_category")]
    pub category: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_snippet_category() -> String {
    "General".to_owned()
}

const fn default_true() -> bool {
    true
}

/// Mirrors `AppStyleRule` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAppStyleRule {
    pub id: String,
    pub app_name: String,
    pub category: String,
    pub tone: String,
    pub custom_instruction: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAppStyleRuleInput {
    pub id: Option<String>,
    pub app_name: String,
    pub category: String,
    pub tone: String,
    #[serde(default)]
    pub custom_instruction: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Mirrors `CleanupRule` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiCleanupRule {
    pub id: String,
    pub name: String,
    pub instruction: String,
    pub source: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiCleanupRuleInput {
    pub id: Option<String>,
    pub name: String,
    pub instruction: String,
    #[serde(default = "default_rule_source")]
    pub source: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_rule_source() -> String {
    "user".to_owned()
}

/// Mirrors `AudioDevice` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAudioDevice {
    pub id: String,
    pub name: String,
    pub host_api: String,
    pub is_default: bool,
    pub is_connected: bool,
    pub sample_rate_hz: u32,
    pub channels: u16,
}

/// Mirrors `SpeechModelInfo` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSpeechModelInfo {
    pub id: String,
    pub name: String,
    pub backend: String,
    pub family: String,
    pub size_mb: u64,
    pub languages: String,
    pub installed: bool,
    pub active: bool,
    pub description: String,
    pub streaming_supported: bool,
    #[serde(default)]
    pub english_only: bool,
}

/// Mirrors `RuntimeStatus` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRuntimeStatus {
    pub recognition_hints: bool,
    pub live_preview_supported: bool,
    pub backend: String,
    pub runtime_name: String,
    pub device_active: String,
    pub loaded_model_id: Option<String>,
    pub loaded_model_name: Option<String>,
    pub ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_mb: Option<u64>,
    pub message: String,
}

pub(crate) enum CleanupJob<'a> {
    Dictation(AiCancelToken),
    Restyle(&'a AppSettings),
    Upload {
        cancel: &'a ow_engine::CancellationToken,
        context: Option<&'a str>,
    },
}

/// Mirrors `UploadJob` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiUploadJob {
    pub id: String,
    pub file_name: String,
    pub file_size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_sec: Option<f64>,
    #[serde(default)]
    pub combined: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_transcript: Option<String>,
    pub status: String,
    pub progress: u8,
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiUploadFileInput {
    /// A fresh client UUID lets progress and cancellation address the row before IPC returns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub file_name: String,
    pub file_size_bytes: u64,
    #[serde(default)]
    pub file_path: Option<String>,
}

/// Result of staging a backup restore for next launch (legacy / detailed form).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreStageOutcome {
    pub stage_name: String,
    pub stage_dir: String,
    pub restart_required: bool,
    pub inspection: BackupInspection,
}

/// Mirrors `stage_backup_restore` return shape `{ staged, message }` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageBackupRestoreResponse {
    pub staged: bool,
    pub message: String,
}

/// Mirrors `import_openwhisper_data` return shape in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOpenWhisperDataResponse {
    pub imported_entries: u64,
    pub imported_meetings: u64,
    pub imported_dictionary: u64,
    pub warnings: Vec<String>,
}

pub use ow_remote::nearby::NearbyHost as UiRemoteDiscoveredHost;

// Phase 7 IPC DTOs (mirroring `ui/src/lib/ipc.ts` 1:1)
// ---------------------------------------------------------------------------

/// Mirrors `ApiKeyStatus` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyStatus {
    pub provider: String,
    pub configured: bool,
    pub source: String,
}

/// Mirrors `ApiKeyMutationResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyMutationResult {
    pub ok: bool,
}

/// Mirrors `ApiKeyVerifyResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyVerifyResult {
    pub valid: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models_count: Option<usize>,
}

/// Mirrors `AudioPlaybackPlayResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPlaybackPlayResult {
    pub playing: bool,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub path: String,
}

/// Mirrors `AudioPlaybackPauseResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPlaybackPauseResult {
    pub playing: bool,
    pub position_ms: u64,
}

/// Mirrors `AudioPlaybackSeekResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPlaybackSeekResult {
    pub position_ms: u64,
}

/// Mirrors `AudioPlaybackStopResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPlaybackStopResult {
    pub stopped: bool,
}

/// Mirrors `AudioPlaybackState` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPlaybackState {
    pub playing: bool,
    pub path: Option<String>,
    pub position_ms: u64,
    pub duration_ms: u64,
}

/// Mirrors `RespondConsentResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RespondConsentResult {
    pub ok: bool,
}

// ---------------------------------------------------------------------------
// Internal active workflow states
// ---------------------------------------------------------------------------

/// Cleanup profiles as Settings and Quick Record show them. Mirrors `CleanupProfileLibrary` in
/// `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupProfileLibrary {
    pub profiles: Vec<CleanupProfile>,
    pub selected_id: String,
}

/// Deliver a reply to the original app only while that target still has focus.
struct DesktopReply {
    emitter: Arc<dyn EventEmitter>,
    target: Option<FocusSnapshot>,
    focus: Arc<dyn FocusContextPort>,
    paste: Arc<Mutex<AutoPasteEngine<DynClipboard, DynSyntheticKeys>>>,
}

impl ow_automation::actions::runtime::ReplySink for DesktopReply {
    fn scratchpad(&self, text: &str) {
        self.emitter.emit(
            "window:control",
            json!({"action":"show_in_scratchpad","text":text}),
        );
    }

    fn paste(&self, answer: &str) -> Result<(), &'static str> {
        let actual = self.focus.capture_focus().ok().flatten();
        let target = self
            .target
            .as_ref()
            .filter(|f| !f.app_id.trim().is_empty())
            .ok_or("couldn't confirm the app")?;
        if !ow_platform::focus::same_target(actual.as_ref(), Some(target)) {
            return Err("the app changed");
        }
        self.paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paste_and_restore_with_delay(answer, None, Some(target), std::thread::sleep)
            .map(|_| ())
            .map_err(|_| "couldn't paste it")
    }
}

enum RoutedDictation {
    Action(Box<AutomationActionItem>, String),
    Paste,
    /// The user declined to send the words to the judge, which cancels the job
    /// (`a19-explicit-routing`).
    Canceled,
    /// Routing could not run; the message says why and the words are pasted.
    Unavailable(String),
}

pub(crate) struct LiveSnippets<'a> {
    pub(crate) focus: Option<&'a FocusSnapshot>,
    pub(crate) personal_dictation: bool,
}

/// Stop transfers ownership of the capture to its worker under the same
/// lock that Cancel uses. Only that worker may clean up the journal.
#[derive(Default)]
struct DictationSlot {
    recording: Option<ActiveDictation>,
    finishing: Option<Arc<FinishingDictation>>,
}

struct FinishingDictation {
    requested_at: Instant,
    cancel_started: std::sync::OnceLock<Instant>,
    job_id: JobId,
    post_roll: Option<ow_audio::recorder::PostRollCancel>,
    speech: CancellationSource,
    cleanup: AiCancelToken,
    action: ActionRun,
    cancel_notice: std::sync::Once,
}

/// Keep meeting audio silent from before the dictation stream opens until it
/// closes, including post-roll. A failed open must also release the mute.
struct PrivateMeetingMic(Arc<dyn MeetingAudioPort>);

impl Drop for PrivateMeetingMic {
    fn drop(&mut self) {
        self.0.set_mic_private(false);
    }
}

struct ActiveDictation {
    job_id: JobId,
    private_mic: Option<PrivateMeetingMic>,
    prefetch: Option<tokio::sync::oneshot::Receiver<ow_platform::clipboard::ClipboardPrefetch>>,
    incremental: Option<IncrementalDictation>,
    remote: Option<ow_remote::backend::RemoteRecording>,
    focus: Option<FocusSnapshot>,
    paste_target: Option<FocusSnapshot>,
    started_at: DateTime<Utc>,
    command_mode: bool,
    route_by_voice: bool,
    target_action_id: Option<String>,
    /// Output format chosen when the recording started.
    profile: Option<RecordingProfile>,
    _activity_guard: ActivityGuard,
}

pub(crate) struct WalkthroughObserver {
    _monitor: ow_platform::hotkeys::WalkthroughObservation,
    pub(crate) timer: ow_walkthrough::session::AutoCapture,
    _clicks: Arc<ow_platform::hotkeys::WalkthroughClick>,
}

pub(crate) struct StoredWalkthrough {
    pub(crate) latest_thumbnail: Option<(String, String)>,
    pub(crate) observer: Option<WalkthroughObserver>,
    pub(crate) writeup_style: Option<String>,
    pub(crate) detail: UiWalkthroughDetail,
    pub(crate) session: Option<WalkthroughSession>,
    pub(crate) recorder: Option<AudioRecorder>,
    pub(crate) recording_guard: Option<ActivityGuard>,
}

pub(crate) struct PendingClientPairState {
    pub(crate) request_id: String,
    pub(crate) host_name: String,
    pub(crate) address: String,
    pub(crate) cancel_tx: Option<tokio::sync::oneshot::Sender<()>>,
    pub(crate) result_rx: Option<
        tokio::sync::oneshot::Receiver<
            Result<ow_remote::client::PairResult, ow_remote::RemoteError>,
        >,
    >,
}

/// Optional injectable updater helper launcher seam for headless tests.
pub type UpdaterHelperLauncher =
    Arc<dyn Fn(&JournalPaths, &UpdateJournal) -> Result<String, String> + Send + Sync>;

/// Dynamic [`ReadSourceProvider`] reading live `AppSettings` on every lookup.
struct DynamicMeetingReadSources {
    settings: Arc<RwLock<AppSettings>>,
    meetings_repo: Arc<MeetingsRepository>,
}

impl ow_meeting::agent::tools::ReadSourceProvider for DynamicMeetingReadSources {
    fn search_past_meetings_for(
        &self,
        current_meeting_id: &str,
        query: &str,
        meeting_id: Option<&str>,
        limit: usize,
    ) -> Value {
        let s = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let recall = s.meetings.meeting_past_recall_enabled.then(|| {
            Arc::new(ow_meeting::intel::recall::MeetingRecallService::new(
                Arc::clone(&self.meetings_repo),
            ))
        });
        let combined = ow_meeting::intel::knowledge::CombinedReadSources::new(
            current_meeting_id,
            recall,
            None,
        );
        combined.search_past_meetings(query, meeting_id, limit)
    }

    fn search_context_files(
        &self,
        query: &str,
        relative_path: Option<&str>,
        limit: usize,
    ) -> Value {
        let s = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let knowledge = Some(s.meetings.meeting_context_folder_path.trim())
            .filter(|path| s.meetings.meeting_context_folder_enabled && !path.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .map(ow_meeting::intel::knowledge::KnowledgeFolderIndex::new);
        let combined = ow_meeting::intel::knowledge::CombinedReadSources::new("", None, knowledge);
        combined.search_context_files(query, relative_path, limit)
    }
}

/// Persisted metadata for UI-friendly app-style labels and cleanup rule sources.
#[derive(Debug, Default, Serialize, Deserialize)]
struct PersonalizeUiMeta {
    /// Local consent attaches to one saved revision. Imported snippets cannot grant it.
    #[serde(default)]
    snippet_clipboard: HashMap<String, i64>,
    #[serde(default)]
    app_style_labels: HashMap<String, (String, String)>,
    #[serde(default)]
    cleanup_rule_sources: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// AppController Dependency Bundle & Core Struct
// ---------------------------------------------------------------------------

pub(crate) fn lan_interfaces() -> Vec<ow_remote::LanInterface> {
    ow_platform::network::ipv4_interfaces()
        .into_iter()
        .map(|i| ow_remote::LanInterface {
            name: i.name,
            description: i.description,
            address: i.address.to_string(),
            prefix: i.prefix,
            if_type: i.if_type,
            point_to_point: i.point_to_point,
        })
        .collect()
}

/// Injectable dependencies for constructing [`AppController`] in production or tests.
pub struct AppControllerDeps {
    pub remote_discovery_targets: Box<dyn Fn() -> Vec<std::net::SocketAddr> + Send + Sync>,
    pub paths: AppPaths,
    pub settings: AppSettings,
    pub database: Database,
    pub audio_backend: Arc<dyn AudioBackend>,
    pub playback_backend: Arc<dyn AudioPlaybackBackend>,
    pub speech_backend: Arc<dyn SpeechBackend>,
    pub llm_client: Option<Arc<dyn TextLlmClient>>,
    pub clipboard: Arc<dyn ClipboardPort>,
    pub synthetic_keys: Arc<dyn SyntheticKeysPort>,
    pub focus_context: Arc<dyn FocusContextPort>,
    pub credential_store: Arc<dyn CredentialStore>,
    pub hotkey_backend: Arc<dyn HotkeyBackend>,
    pub meeting_audio_port: Arc<dyn MeetingAudioPort>,
    pub meeting_consent_gate: Arc<dyn MeetingConsentGate>,
    pub desktop_consent_gate: Option<Arc<DesktopConsentGate>>,
    pub action_secrets: Option<Arc<dyn SecretStore>>,
    pub action_links: Option<Arc<dyn LinkOpener>>,
    pub action_clipboard: Option<Arc<dyn ClipboardSink>>,
    pub action_agents: Option<Arc<dyn AgentDispatcher>>,
    pub action_consent: Option<Arc<dyn ActionConsentGate>>,
    pub component_store: ComponentStore,
    pub single_instance_guard: Option<SingleInstanceGuard>,
    pub bootstrap_report: BootstrapReport,
    pub event_emitter: Arc<dyn EventEmitter>,
    pub persist_settings: bool,
}

/// Thin desktop application controller wiring all OpenWhisper crates.
pub struct AppController {
    diagnostics: Diagnostics,
    pub(crate) paths: AppPaths,
    pub(crate) settings: Arc<RwLock<AppSettings>>,
    pub(crate) runtime_change: Mutex<()>,
    runtime_validation_error: Mutex<Option<String>>,
    pub(crate) persist_settings: bool,
    pub(crate) database: Database,
    pub(crate) history_repo: HistoryRepository,
    pub(crate) stats_repo: StatsRepository,
    pub(crate) personalize_repo: PersonalizeRepository,
    context_capture: ContextCapture,
    corrections: Arc<Mutex<ai_dict::CorrectionTracker>>,
    pub(crate) meetings_repo: Arc<MeetingsRepository>,
    pub(crate) audio_backend: Arc<dyn AudioBackend>,
    recorder: Mutex<AudioRecorder>,
    recorder_callbacks: RecorderCallbacks,
    pub(crate) mic_test_stream: Mutex<Option<Box<dyn CaptureStream>>>,
    pub(crate) audio_player: AudioPlayer,
    pub(crate) playback_backend: Arc<dyn AudioPlaybackBackend>,
    pub(crate) meeting_setup: Mutex<Option<crate::meeting_setup::SetupSession>>,
    cues: Arc<CuePlayer>,
    pub(crate) speech_router: Arc<SwitchableSpeechBackend>,
    pub(crate) speech_backend: Arc<dyn SpeechBackend>,
    pub(crate) speech_scheduler: Arc<SpeechScheduler>,
    pub(crate) llm_client: Option<Arc<dyn TextLlmClient>>,
    /// AI the paired computer does for this one.
    pub(crate) remote_ai: Arc<RemoteAi>,
    pub(crate) remote_options: ow_remote::RemoteConnectOptions,
    pub(crate) speaker_embedder: Arc<LocalSpeakerModel>,
    pub(crate) speaker_files: ow_platform::speaker::SpeakerFiles,
    pub(crate) installed_agent_runner: crate::meeting_runtime::SharedAgentRunner,
    voice_route_judge: RwLock<Option<Arc<dyn FastJudge>>>,
    pub(crate) openai_speaker_uploader: RwLock<Option<Arc<dyn OpenAiSpeakerUploader>>>,
    pub calls: crate::call_watch::CallWatch,
    pub(crate) updater_helper_launcher: RwLock<Option<UpdaterHelperLauncher>>,
    streaming_preview: Arc<Mutex<StreamingPreviewMachine>>,
    active_recording_id: Arc<Mutex<Option<String>>>,
    active_preview_options: Arc<Mutex<TranscribeOptions>>,
    dictation_state: Mutex<DictationStateMachine>,
    active_dictation: Mutex<DictationSlot>,
    pub(crate) recent_dictation: ow_db::last_dictation::RecentDictation,
    pub(crate) activity_state: Mutex<ActivityState>,
    event_bus: EventBus,
    pub(crate) action_runtime: Arc<ActionRuntime>,
    pub(crate) automation_actions: Mutex<Vec<AutomationActionItem>>,
    pub(crate) hooks: RwLock<Arc<crate::controller_hooks::HookEngines>>,
    pub(crate) meeting_speech: crate::meeting_runtime::MeetingSpeechState,
    pub(crate) meeting_engine: Arc<MeetingEngine>,
    pub(crate) meeting_audio_port: Arc<dyn MeetingAudioPort>,
    pub(crate) meeting_cpal_port: Option<Arc<CpalMeetingAudioPort>>,
    pub(crate) meeting_consent_gate: Arc<dyn MeetingConsentGate>,
    desktop_consent_gate: Arc<DesktopConsentGate>,
    pub(crate) refinalize_coordinator: Arc<RefinalizeCoordinator>,
    pub(crate) meeting_insights_flags: Mutex<HashMap<String, bool>>,
    meeting_engine_lease: Mutex<Option<EngineLease>>,
    meeting_level_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub(crate) walkthroughs: Mutex<Vec<StoredWalkthrough>>,
    pub(crate) walkthrough_publish: Mutex<()>,
    walkthrough_paste: Arc<ow_platform::walkthrough_paste::WalkthroughPaste>,
    walkthrough_ready: Arc<Mutex<Option<WalkthroughReady>>>,
    walkthrough_writer: walkthrough_writing::Writer,
    upload_jobs: Mutex<Vec<(UiUploadJob, CancellationSource)>>,
    pub(crate) servers: BackgroundServers,
    pub(crate) hotkey_runtime: Arc<HotkeyRuntime>,
    pending_gpu_crash_offer: Mutex<Option<GpuCrashOffer>>,
    pub(crate) credential_store: Arc<dyn CredentialStore>,
    hotkey_backend: Arc<dyn HotkeyBackend>,
    clipboard: Arc<dyn ClipboardPort>,
    synthetic_keys: Arc<dyn SyntheticKeysPort>,
    pub(crate) focus_context: Arc<dyn FocusContextPort>,
    pub(crate) screen_capture: Arc<dyn ScreenCapturePort>,
    pub(crate) file_picker: Arc<dyn FilePickerPort>,
    pub(crate) peer_history_source: Arc<InMemoryHistorySource>,
    pub(crate) peer_history_store: Arc<PeerHistorySessionStore>,
    pub(crate) peer_history_custom_expiry: Mutex<Option<Instant>>,
    pub(crate) peer_mcp_manager: Arc<PeerMcpSessionManager>,
    pub(crate) peer_mcp_custom_expiry: Mutex<Option<Instant>>,
    pub(crate) remote_host_record_store: Arc<HostRecordStore>,
    pub(crate) manual_record_sync: Arc<ManualRecordSync>,
    pub(crate) pairing_saves: Mutex<pairing_save::PairingSaves>,
    auto_paste: Arc<Mutex<AutoPasteEngine<DynClipboard, DynSyntheticKeys>>>,
    pub(crate) backup_gate: Arc<BackupLockGate>,
    backups: Mutex<ow_db::BackupManager>,
    pub(crate) component_store: ComponentStore,
    update_schedule: UpdateSchedule,
    pub(crate) update_offer: Mutex<Option<ow_platform::updater::ArchiveOffer>>,
    pub(crate) model_jobs: Arc<ow_remote::models::ModelJobs>,
    single_instance_guard: Mutex<Option<SingleInstanceGuard>>,
    single_instance_server: Mutex<Option<SingleInstanceServer>>,
    bootstrap_report: BootstrapReport,
    pub(crate) event_emitter: Arc<dyn EventEmitter>,
    snippet_clipboard: Mutex<HashMap<String, i64>>,
    app_style_labels: Mutex<HashMap<String, (String, String)>>,
    cleanup_rule_sources: Mutex<HashMap<String, String>>,
    pub(crate) root_cancel_flag: Arc<AtomicBool>,
    pub(crate) root_speech_cancel: CancellationSource,
    pub(crate) root_platform_cancel: PlatformCancelToken,
    shutdown_plan: Mutex<ShutdownPlan>,
    quit_request: tokio::sync::Mutex<()>,
}

impl AppController {
    /// Attach the profile's writer only after this process owns the desktop.
    #[must_use]
    pub fn with_diagnostics(mut self, diagnostics: Diagnostics) -> Self {
        self.context_capture = self.context_capture.with_diagnostics(diagnostics.clone());
        self.diagnostics = diagnostics;
        self
    }

    /// Supply an isolated Tailscale service before the host starts.
    #[must_use]
    pub fn with_tailscale_cli(mut self, cli: Arc<dyn ow_remote::TailscaleCli>) -> Self {
        self.servers.tailnet = Arc::new(ow_remote::tailscale::Tailnet::new(cli));
        self
    }

    /// Substitute a deterministic desktop before sharing the controller with the shell.
    #[must_use]
    pub fn with_screen_capture(mut self, capture: Arc<dyn ScreenCapturePort>) -> Self {
        self.screen_capture = capture;
        self
    }

    /// Substitute a file chooser for isolated desktop tests.
    #[must_use]
    pub fn with_file_picker(mut self, picker: Arc<dyn FilePickerPort>) -> Self {
        self.file_picker = picker;
        self
    }

    /// Build a production [`AppController`] from a completed [`BootstrapContext`].
    ///
    /// Wires EVERY real production subsystem:
    /// - OS Credential Store (`default_credential_store`) + `KeyringSecretStore`
    /// - Real `PlatformClipboardSink`, validated `OsLinkOpener`, `CliAgentDispatcher`
    /// - Real `CpalMeetingAudioPort` (mic + system loopback)
    /// - Real ephemeral `DesktopConsentGate` (never persisted across meetings)
    /// - Real `CpalPlaybackBackend` for WAV playback
    /// - Real `ReqwestLlmClient` for AI cleanup & Command Mode
    #[must_use]
    pub fn production(ctx: BootstrapContext, event_emitter: Arc<dyn EventEmitter>) -> Self {
        let audio_backend: Arc<dyn AudioBackend> = Arc::new(CpalAudioBackend::new());
        let playback_backend: Arc<dyn AudioPlaybackBackend> = Arc::new(CpalPlaybackBackend::new());
        let speech_backend: Arc<dyn SpeechBackend> = Arc::new(ParakeetBackend::new());
        let llm_client: Option<Arc<dyn TextLlmClient>> = ReqwestLlmClient::new()
            .ok()
            .map(|c| Arc::new(c) as Arc<dyn TextLlmClient>);
        let clipboard: Arc<dyn ClipboardPort> = Arc::from(default_clipboard());
        let synthetic_keys: Arc<dyn SyntheticKeysPort> = Arc::from(default_synthetic_keys());
        let focus_context: Arc<dyn FocusContextPort> = Arc::from(default_focus_context());
        let credential_store: Arc<dyn CredentialStore> = Arc::from(default_credential_store());
        let hotkey_backend: Arc<dyn HotkeyBackend> = Arc::from(default_hotkey_backend());
        let cpal_meeting_port = Arc::new(CpalMeetingAudioPort::new(Arc::clone(&audio_backend)));
        let meeting_audio_port: Arc<dyn MeetingAudioPort> = cpal_meeting_port.clone();
        let desktop_consent_gate = Arc::new(DesktopConsentGate::new(Arc::clone(&event_emitter)));
        let meeting_consent_gate: Arc<dyn MeetingConsentGate> = desktop_consent_gate.clone();
        let action_consent: Arc<dyn ActionConsentGate> = desktop_consent_gate.clone();
        let action_secrets: Arc<dyn SecretStore> =
            Arc::new(KeyringSecretStore::new(Arc::clone(&credential_store)));
        let action_clipboard: Arc<dyn ClipboardSink> =
            Arc::new(PlatformClipboardSink::new(Arc::clone(&clipboard)));
        let action_links: Arc<dyn LinkOpener> = Arc::new(OsLinkOpener);
        let action_agents: Arc<dyn AgentDispatcher> = Arc::new(CliAgentDispatcher::new());

        let mut ctrl = Self::from_deps(AppControllerDeps {
            paths: ctx.paths,
            settings: ctx.settings,
            database: ctx.database,
            audio_backend,
            playback_backend,
            speech_backend,
            llm_client,
            clipboard,
            synthetic_keys,
            focus_context,
            credential_store,
            hotkey_backend,
            meeting_audio_port,
            meeting_consent_gate,
            desktop_consent_gate: Some(desktop_consent_gate),
            action_secrets: Some(action_secrets),
            action_links: Some(action_links),
            action_clipboard: Some(action_clipboard),
            action_agents: Some(action_agents),
            action_consent: Some(action_consent),
            component_store: ctx.component_store,
            single_instance_guard: ctx.single_instance_guard,
            bootstrap_report: ctx.report,
            event_emitter,
            persist_settings: true,
            remote_discovery_targets: Box::new(|| {
                ow_remote::nearby::pairing_targets(&lan_interfaces())
            }),
        });
        ctrl.meeting_cpal_port = Some(cpal_meeting_port);
        ctrl
    }

    /// Alias for [`AppController::production`].
    #[must_use]
    pub fn new_production(ctx: BootstrapContext, event_emitter: Arc<dyn EventEmitter>) -> Self {
        Self::production(ctx, event_emitter)
    }

    /// Headless harnesses still run real servers, confined to this machine.
    #[must_use]
    pub fn new_with_fakes(deps: AppControllerDeps) -> Self {
        Self::with_servers(deps, BackgroundServers::loopback())
            .with_tailscale_cli(Arc::new(ow_remote::FakeTailscaleCli::default()))
    }

    /// Build an [`AppController`] from explicit dependencies (production or test fakes).
    #[must_use]
    pub fn from_deps(deps: AppControllerDeps) -> Self {
        Self::with_servers(deps, BackgroundServers::new())
    }

    fn with_servers(deps: AppControllerDeps, servers: BackgroundServers) -> Self {
        let history_repo = HistoryRepository::new(deps.database.clone());
        let stats_repo = StatsRepository::new(deps.database.clone());
        let personalize_repo = PersonalizeRepository::new(deps.database.clone());
        let lists = &deps.settings.personalize;
        if !lists.dictation_dictionary.is_empty() || !lists.dictation_snippets.is_empty() {
            let words = ai_dict::parse_terms(&Value::Array(lists.dictation_dictionary.clone()));
            let snippets = ai_snippets::load_snippets(
                &json!({"dictation_snippets": lists.dictation_snippets}),
            );
            if let Err(err) = personalize_repo.import_python_lists(&words, &snippets) {
                warn!("Could not import the Python dictionary and snippets: {err}");
            }
        }
        let meetings_repo = Arc::new(MeetingsRepository::new(deps.database.clone()));
        let settings_arc = Arc::new(RwLock::new(deps.settings));
        let file = deps.persist_settings.then(|| deps.paths.settings_file());
        let routes = ow_remote::HostRoutes::new(
            settings_arc.clone(),
            move |settings| match &file {
                Some(path) => save_settings_atomic(path, settings),
                None => Ok(()),
            },
            deps.remote_discovery_targets,
        );
        let remote_options = ow_remote::RemoteConnectOptions {
            routes: Some(Arc::new(routes)),
            ..Default::default()
        };
        let remote_ai = Arc::new(RemoteAi::with_options(
            crate::remote_ai::pairing_source(
                Arc::clone(&settings_arc),
                Arc::clone(&deps.credential_store),
                ow_remote::pairing::profile_credential(&deps.paths),
            ),
            remote_options.clone(),
        ));
        let llm_client = deps.llm_client.map(|own| {
            Arc::new(crate::remote_ai::RoutedLlm {
                own,
                remote: Arc::clone(&remote_ai),
            }) as Arc<dyn TextLlmClient>
        });

        let speech_router = Arc::new(SwitchableSpeechBackend::new(Arc::clone(
            &deps.speech_backend,
        )));
        speech_router
            .remote_backend()
            .set_connect_options(ow_remote::RemoteConnectOptions {
                reports_recording: true,
                ..remote_options.clone()
            });
        let routed_speech: Arc<dyn SpeechBackend> = speech_router.clone();
        let speech_scheduler = Arc::new(SpeechScheduler::new(Arc::clone(&routed_speech)));
        let streaming_preview = Arc::new(Mutex::new(StreamingPreviewMachine::new(
            StreamingConfig::default(),
        )));
        let active_recording_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let active_preview_options: Arc<Mutex<TranscribeOptions>> =
            Arc::new(Mutex::new(TranscribeOptions::default()));

        // Wire live ~30 Hz audio level streaming & StreamingPreviewMachine into AudioRecorder callbacks.
        let level_emitter = Arc::clone(&deps.event_emitter);
        let last_level_emit = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
        let on_level = Arc::new(move |metrics: ow_audio::LoudnessMetrics| {
            let should_emit = {
                let mut last = last_level_emit
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if last.elapsed() >= Duration::from_millis(33) {
                    *last = Instant::now();
                    true
                } else {
                    false
                }
            };
            if should_emit {
                level_emitter.emit(
                    "audio:level",
                    json!({
                        "level": metrics.normalized_height,
                        "peak": metrics.peak,
                        "rms": metrics.rms,
                        "db": metrics.rms_dbfs,
                        "source": "mic",
                    }),
                );
            }
        });

        let preview_machine_cb = Arc::clone(&streaming_preview);
        let preview_rec_id_cb = Arc::clone(&active_recording_id);
        let preview_options_cb = Arc::clone(&active_preview_options);
        let preview_scheduler_cb = Arc::clone(&speech_scheduler);
        let preview_emitter_cb = Arc::clone(&deps.event_emitter);
        let on_pcm_16k = Arc::new(move |samples_16k: &[f32]| {
            let rec_id = {
                preview_rec_id_cb
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            };
            let Some(rec_id) = rec_id else {
                return;
            };
            let maybe_window = {
                let mut pm = preview_machine_cb
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !pm.is_running() {
                    return;
                }
                pm.push_audio(&rec_id, samples_16k)
            };
            if let Some(window) = maybe_window {
                let scheduler = Arc::clone(&preview_scheduler_cb);
                let pm_arc = Arc::clone(&preview_machine_cb);
                let emitter = Arc::clone(&preview_emitter_cb);
                let options = preview_options_cb
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let session_id = window.session_id;
                let preview_job =
                    scheduler.submit_preview(&window.recording_id, window.samples, options);
                let spawn = std::thread::Builder::new()
                    .name("ow-live-preview".to_owned())
                    .spawn(move || match preview_job.wait() {
                        Ok(transcript) => {
                            let snap = {
                                let mut pm = pm_arc
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                pm.on_window_decoded(session_id, &transcript.text)
                            };
                            if let Some(snapshot) = snap
                                && snapshot.emit_to_ui
                                && !snapshot.full_text.is_empty()
                            {
                                emitter.emit(
                                    "dictation:preview",
                                    json!({
                                        "stable": snapshot.stable_prefix,
                                        "tail": snapshot.hypothesis_tail,
                                        "text": snapshot.full_text,
                                    }),
                                );
                            }
                        }
                        Err(err) => {
                            let mut pm = pm_arc
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if matches!(err, ow_engine::EngineError::Canceled) {
                                pm.on_window_failed(session_id);
                            } else {
                                let _ = pm.on_window_decoded(session_id, "");
                            }
                        }
                    });
                if spawn.is_err() {
                    preview_machine_cb
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .on_window_failed(session_id);
                }
            }
        });

        let recorder_callbacks = RecorderCallbacks {
            on_level: Some(on_level),
            on_pcm_16k: Some(on_pcm_16k),
            on_vad_event: None,
            on_error: None,
        };
        let initial_settings_snap = settings_arc
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let recorder_config = build_recorder_config(&deps.paths, &initial_settings_snap);
        let recorder = AudioRecorder::new(Arc::clone(&deps.audio_backend), recorder_config)
            .with_callbacks(recorder_callbacks.clone());
        let cues = Arc::new(CuePlayer::new(Arc::clone(&deps.playback_backend)));
        let audio_player = AudioPlayer::with_backend(deps.playback_backend.clone());

        let desktop_consent_gate = deps
            .desktop_consent_gate
            .unwrap_or_else(|| Arc::new(DesktopConsentGate::new(Arc::clone(&deps.event_emitter))));

        let event_bus = EventBus::for_app_session();
        let transport: Arc<dyn ow_automation::hooks::webhooks::HttpTransport> =
            Arc::new(ReqwestHttpTransport::new());
        // Hooks, filters and plugins use the same hidden, cancelable child
        // processes as Actions. Each caller supplies its own environment.
        let launcher: Arc<dyn ProgramLauncher> =
            Arc::new(crate::adapters::action_programs::ActionPrograms::default());
        let secrets = deps
            .action_secrets
            .unwrap_or_else(|| Arc::new(InMemorySecretStore::new()));
        let links = deps
            .action_links
            .unwrap_or_else(|| Arc::new(FakeLinkOpener::new()));
        let clip_sink = deps
            .action_clipboard
            .unwrap_or_else(|| Arc::new(FakeClipboardSink::new()));
        let agents: Arc<dyn AgentDispatcher> = Arc::new(crate::remote_ai::RoutedAgents {
            own: deps
                .action_agents
                .unwrap_or_else(|| Arc::new(FakeAgentDispatcher::new())),
            remote: Arc::clone(&remote_ai),
        });
        let action_consent = deps
            .action_consent
            .unwrap_or_else(|| Arc::new(FailClosedConsentGate));
        let hooks = crate::controller_hooks::HookEngines::new(
            Arc::clone(&transport),
            Arc::clone(&launcher),
            Arc::clone(&secrets),
            event_bus.clone(),
            Arc::clone(&settings_arc),
        );
        let action_runtime = Arc::new(ActionRuntime::new(
            transport,
            launcher,
            secrets,
            links,
            clip_sink,
            agents,
            action_consent,
            event_bus.clone(),
        ));

        let meeting_speech = Arc::new(crate::meeting_runtime::MeetingSpeech::new(Arc::clone(
            &speech_router,
        )));
        let meeting_asr = Arc::new(MeetingAsrWorker::new(
            Arc::clone(&meeting_speech) as Arc<dyn SpeechBackend>,
            MeetingAsrConfig::default(),
        ));
        let meeting_read_sources: Arc<dyn ow_meeting::agent::tools::ReadSourceProvider> =
            Arc::new(DynamicMeetingReadSources {
                settings: Arc::clone(&settings_arc),
                meetings_repo: Arc::clone(&meetings_repo),
            });
        let installed_agent_runner = Arc::new(RwLock::new(None));
        let meeting_core_factory = llm_client.as_ref().map(|llm| {
            crate::meeting_runtime::note_taker_factory(
                Arc::clone(llm),
                Arc::clone(&deps.credential_store),
                Arc::clone(&settings_arc),
                Arc::clone(&installed_agent_runner),
                Arc::clone(&remote_ai),
            )
        });

        // Follow the Fast judgments switches live instead of keeping the judge from startup.
        let meeting_judge: Arc<dyn FastJudge> = {
            let (llm, settings) = (llm_client.clone(), Arc::clone(&settings_arc));
            let creds = Arc::clone(&deps.credential_store);
            let remote = Arc::clone(&remote_ai);
            Arc::new(ow_ai::judge::FollowingJudge::new(Arc::new(move || {
                let live = settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                build_fast_judge_from(llm.as_ref(), creds.as_ref(), &remote, &live)
            })))
        };
        let speaker_files = ow_platform::speaker::SpeakerFiles::new(
            &deps.paths.models_dir,
            deps.component_store.clone(),
        );
        let locator = speaker_files.clone();
        let speaker_embedder = Arc::new(LocalSpeakerModel::new(move |pin| locator.resolve(pin)));
        let online_diarizer = Some(Arc::new(OnlineDiarizer::new(Arc::new(
            crate::remote_ai::RoutedEmbedder {
                own: Some(speaker_embedder.clone()),
                remote: Arc::clone(&remote_ai),
                settings: Arc::clone(&settings_arc),
            },
        ))));

        let meeting_events = ow_automation::hooks::meeting_events::MeetingEventForwarder::new();
        let meeting_bus = event_bus.clone();
        let meeting_emitter = Arc::clone(&deps.event_emitter);
        let meeting_engine = Arc::new(
            MeetingEngine::new(MeetingEngineDeps {
                repo: Arc::clone(&meetings_repo),
                audio_port: Arc::clone(&deps.meeting_audio_port),
                asr_worker: meeting_asr,
                diarizer: online_diarizer,
                consent_gate: Arc::clone(&deps.meeting_consent_gate),
                core_factory: meeting_core_factory,
                read_sources: Some(meeting_read_sources),
                fast_judge: Some(meeting_judge),
            })
            .with_segment_listener(Arc::new(move |id, status, added| {
                meeting_events.forward(&meeting_bus, "segments", &json!({ "items": added }), id);
                // The end worker drains the final frames after capture stops.
                // Its progress and completion events own the UI from that point.
                if matches!(status, "active" | "paused") {
                    meeting_emitter.emit(
                        "meeting:updated",
                        json!({
                            "meetingId": id,
                            "status": if status == "paused" { "paused" } else { "live" },
                        }),
                    );
                }
            }))
            .with_saved_asr(Arc::new(
                MeetingAsrWorker::new(
                    speech_router.local_backend(),
                    MeetingAsrConfig {
                        preview_enabled: false,
                        ..Default::default()
                    },
                )
                .with_local_speakers(speaker_embedder.clone()),
            )),
        );
        meeting_engine.set_echo_canceller(Some(Arc::new(crate::meeting_runtime::MeetingEcho)));

        let paste_config = AutoPasteConfig {
            restore_clipboard: initial_settings_snap.paste.restore_clipboard,
            ..AutoPasteConfig::default()
        };
        let auto_paste = AutoPasteEngine::new(
            DynClipboard(Arc::clone(&deps.clipboard)),
            DynSyntheticKeys(Arc::clone(&deps.synthetic_keys)),
            paste_config,
        );

        let mut activity = ActivityState::default();
        activity.update(|snap| {
            snap.startup_ready = true;
        });

        let mut shutdown_plan = ShutdownPlan::new();
        shutdown_plan.add(
            ShutdownStep::CancelRoot,
            "cancel_root_tokens",
            "cancel root tokens",
        );
        shutdown_plan.add(
            ShutdownStep::CancelTranscription,
            "cancel_speech_scheduler",
            "cancel speech scheduler",
        );
        shutdown_plan.add(
            ShutdownStep::MeetingRuntime,
            "stop_active_meeting",
            "stop active meeting",
        );
        shutdown_plan.add(ShutdownStep::HotkeyManager, "stop_hotkeys", "stop hotkeys");
        shutdown_plan.add(ShutdownStep::Recorder, "stop_recorder", "stop recorder");
        shutdown_plan.add(
            ShutdownStep::Streaming,
            "stop_streaming_preview",
            "stop streaming preview",
        );
        shutdown_plan.add(
            ShutdownStep::RemoteEngine,
            "stop_background_servers",
            "stop background servers",
        );
        shutdown_plan.add(
            ShutdownStep::Persistence,
            "checkpoint_database",
            "checkpoint database",
        );
        shutdown_plan.add(ShutdownStep::Database, "close_database", "close database");

        let persisted_actions: Vec<AutomationActionItem> =
            std::fs::read_to_string(deps.paths.data_dir.join("automation_actions.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
        let mut persisted_walkthroughs = Self::load_persisted_walkthroughs(
            &ow_core::identity::SaveFolders::resolve(&deps.paths, &initial_settings_snap.general)
                .captures,
        );
        number_walkthroughs(&deps.database, &mut persisted_walkthroughs);
        let persisted_ui_meta: PersonalizeUiMeta =
            std::fs::read_to_string(deps.paths.data_dir.join("personalize_ui_meta.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();

        let screen_capture: Arc<dyn ScreenCapturePort> = if deps.persist_settings {
            Arc::from(default_screen_capture())
        } else {
            Arc::new(FakeScreenCapture::dual_monitor_default())
        };
        let file_picker: Arc<dyn FilePickerPort> = if deps.persist_settings {
            Arc::new(OsFilePicker)
        } else {
            Arc::new(FakeFilePicker::default())
        };

        let peer_history_source = Arc::new(InMemoryHistorySource::new(Vec::new(), Vec::new()));
        let peer_history_store =
            Arc::new(PeerHistorySessionStore::new(peer_history_source.clone()));
        let peer_mcp_port = if deps.persist_settings { 8768 } else { 0 };
        let peer_mcp_listener = Arc::new(LoopbackMcpListener::new(
            deps.database.clone(),
            event_bus.clone(),
            peer_mcp_port,
        ));
        let peer_mcp_manager = Arc::new(PeerMcpSessionManager::new(peer_mcp_listener));
        let limits = Arc::clone(&settings_arc);
        let folder_settings = Arc::clone(&settings_arc);
        let folder_paths = deps.paths.clone();
        let host_db = deps.database.clone();
        let host_events = Arc::clone(&deps.event_emitter);
        let resolve_folders = move || {
            let settings = folder_settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ow_remote::host_folders::HostFolders::from_settings(&folder_paths, &settings)
        };
        let snapshot = HostIndexChange::Snapshot(resolve_folders().index_files());
        if let Err(err) = host_index::apply(&host_db, snapshot) {
            tracing::warn!(%err,"Could not refresh the paired record index");
        }
        let remote_host_record_store = Arc::new(
            HostRecordStore::on_disk(deps.paths.data_dir.join("remote_records"))
                .with_indexed_folders(resolve_folders, move |change| {
                    let (kind, deleted) = match &change {
                        HostIndexChange::Stored(file) => (file.key.kind, false),
                        HostIndexChange::Removed(key) => (key.kind, true),
                        HostIndexChange::Snapshot(_) => return Ok(()),
                    };
                    if let Some(id) = host_index::apply(&host_db, change).map_err(|err| {
                        tracing::warn!(%err,"Could not index a paired record");
                        ow_remote::RemoteError::InvalidInput(
                            "Could not update the host's record index.".into(),
                        )
                    })? {
                        match kind {
                            HostedKind::Dictation => host_events.emit(
                                "history:changed",
                                json!({"action":if deleted{"deleted"}else{"updated"},"entryId":id}),
                            ),
                            HostedKind::Meeting => host_events.emit(
                                "meeting:updated",
                                json!({"meetingId":id,"status":"completed","deleted":deleted}),
                            ),
                        }
                    }
                    Ok(())
                })
                .with_limits(move || {
                    const GB: u64 = 1024 * 1024 * 1024;
                    let s = limits
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    StorageLimits {
                        total: u64::from(s.remote.remote_host_max_storage_gb) * GB,
                        per_computer: u64::from(s.remote.remote_host_max_client_storage_gb) * GB,
                    }
                }),
        );
        let manual_record_sync = Arc::new(ManualRecordSync::with_options(remote_options.clone()));

        // Restore any saved Remote Engine client pairing + keyring bearer token on startup.
        pairing_save::restore_speech_pairing(
            &speech_router.remote_backend(),
            &initial_settings_snap,
            deps.credential_store.as_ref(),
            &ow_remote::pairing::profile_credential(&deps.paths),
            false,
        );

        let backup_gate = BackupLockGate::new();
        let backups = ow_db::BackupManager::new(&deps.paths.data_dir, backup_gate.clone());
        let ctrl = Self {
            diagnostics: Diagnostics::default(),
            paths: deps.paths,
            settings: settings_arc,
            runtime_change: Mutex::new(()),
            runtime_validation_error: Mutex::new(None),
            persist_settings: deps.persist_settings,
            database: deps.database,
            history_repo,
            stats_repo,
            personalize_repo,
            context_capture: ContextCapture::default(),
            corrections: Arc::default(),
            meetings_repo,
            audio_backend: deps.audio_backend,
            recorder: Mutex::new(recorder),
            recorder_callbacks,
            mic_test_stream: Mutex::new(None),
            audio_player,
            playback_backend: deps.playback_backend,
            meeting_setup: Mutex::new(None),
            cues,
            speech_router,
            speech_backend: routed_speech,
            speech_scheduler,
            llm_client,
            remote_ai,
            remote_options,
            speaker_embedder,
            speaker_files,
            installed_agent_runner,
            voice_route_judge: RwLock::new(None),
            openai_speaker_uploader: RwLock::new(None),
            calls: crate::call_watch::CallWatch::new(Arc::new(crate::call_watch::OsAudioActivity)),
            updater_helper_launcher: RwLock::new(None),
            streaming_preview,
            active_recording_id,
            active_preview_options,
            dictation_state: Mutex::new(DictationStateMachine::new()),
            active_dictation: Mutex::default(),
            recent_dictation: Default::default(),
            activity_state: Mutex::new(activity),
            event_bus,
            action_runtime,
            automation_actions: Mutex::new(persisted_actions),
            hooks: RwLock::new(Arc::new(hooks)),
            meeting_speech: crate::meeting_runtime::MeetingSpeechState {
                speech: meeting_speech,
                swapped: Mutex::new(false),
                starting: tokio::sync::Mutex::new(()),
            },
            meeting_engine,
            meeting_audio_port: deps.meeting_audio_port,
            meeting_cpal_port: None,
            meeting_consent_gate: deps.meeting_consent_gate,
            desktop_consent_gate,
            refinalize_coordinator: Arc::new(RefinalizeCoordinator::new()),
            meeting_insights_flags: Mutex::new(HashMap::new()),
            meeting_engine_lease: Mutex::new(None),
            meeting_level_task: Mutex::new(None),
            walkthroughs: Mutex::new(persisted_walkthroughs),
            walkthrough_publish: Mutex::new(()),
            walkthrough_ready: Arc::default(),
            walkthrough_writer: Default::default(),
            walkthrough_paste: Arc::new(ow_platform::walkthrough_paste::WalkthroughPaste::new(
                deps.clipboard.clone(),
                deps.synthetic_keys.clone(),
                deps.focus_context.clone(),
            )),
            upload_jobs: Mutex::new(Vec::new()),
            servers,
            hotkey_runtime: Arc::new(HotkeyRuntime::new()),
            pending_gpu_crash_offer: Mutex::new(None),
            credential_store: deps.credential_store,
            hotkey_backend: deps.hotkey_backend,
            clipboard: deps.clipboard,
            synthetic_keys: deps.synthetic_keys,
            focus_context: deps.focus_context,
            screen_capture,
            file_picker,
            peer_history_source,
            peer_history_store,
            peer_history_custom_expiry: Mutex::new(None),
            peer_mcp_manager,
            peer_mcp_custom_expiry: Mutex::new(None),
            remote_host_record_store,
            manual_record_sync,
            pairing_saves: Mutex::default(),
            auto_paste: Arc::new(Mutex::new(auto_paste)),
            backup_gate: Arc::new(backup_gate),
            backups: Mutex::new(backups),
            component_store: deps.component_store,
            update_schedule: UpdateSchedule::default(),
            update_offer: Mutex::new(None),
            model_jobs: Arc::default(),
            single_instance_guard: Mutex::new(deps.single_instance_guard),
            single_instance_server: Mutex::new(None),
            bootstrap_report: deps.bootstrap_report,
            event_emitter: deps.event_emitter,
            snippet_clipboard: Mutex::new(persisted_ui_meta.snippet_clipboard),
            app_style_labels: Mutex::new(persisted_ui_meta.app_style_labels),
            cleanup_rule_sources: Mutex::new(persisted_ui_meta.cleanup_rule_sources),
            root_cancel_flag: Arc::new(AtomicBool::new(false)),
            root_speech_cancel: CancellationSource::new(),
            root_platform_cancel: PlatformCancelToken::new(),
            shutdown_plan: Mutex::new(shutdown_plan),
            quit_request: tokio::sync::Mutex::new(()),
        };
        ctrl.sync_speech_route_from_settings(&initial_settings_snap);
        ctrl
    }

    // -----------------------------------------------------------------------
    // Accessors for testing and subsystem wiring
    // -----------------------------------------------------------------------

    #[must_use]
    pub(crate) fn pending_update_error(&self) -> Option<String> {
        self.bootstrap_report.pending_update_error.clone()
    }

    #[must_use]
    pub fn app_info(&self) -> AppInfo {
        let mut info = AppInfo::current();
        if ow_platform::edition::client_only() {
            info.name = "OpenWhisper Client".into();
        }
        info
    }

    #[must_use]
    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    #[must_use]
    pub fn event_bus(&self) -> &EventBus {
        &self.event_bus
    }

    #[must_use]
    pub fn action_runtime(&self) -> &Arc<ActionRuntime> {
        &self.action_runtime
    }

    #[must_use]
    pub fn backup_gate(&self) -> &Arc<BackupLockGate> {
        &self.backup_gate
    }

    #[must_use]
    pub fn speech_backend(&self) -> &Arc<dyn SpeechBackend> {
        &self.speech_backend
    }

    #[must_use]
    pub fn speech_scheduler(&self) -> &Arc<SpeechScheduler> {
        &self.speech_scheduler
    }

    #[must_use]
    pub fn meeting_engine(&self) -> &Arc<MeetingEngine> {
        &self.meeting_engine
    }

    #[must_use]
    pub fn refinalize_coordinator(&self) -> &Arc<RefinalizeCoordinator> {
        &self.refinalize_coordinator
    }

    #[must_use]
    pub fn remote_host_record_store(&self) -> &Arc<HostRecordStore> {
        &self.remote_host_record_store
    }

    #[must_use]
    pub fn peer_mcp_manager(&self) -> &Arc<PeerMcpSessionManager> {
        &self.peer_mcp_manager
    }

    #[must_use]
    pub fn streaming_preview(&self) -> &Arc<Mutex<StreamingPreviewMachine>> {
        &self.streaming_preview
    }

    /// Inject a custom [`InstalledAgentRunner`] (for deterministic E2E tests of `installed-agent` cleanup).
    pub fn set_installed_agent_runner(&self, runner: Option<Arc<dyn InstalledAgentRunner>>) {
        *self
            .installed_agent_runner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = runner;
    }

    /// Inject the Route by voice judge (for deterministic E2E tests).
    pub fn set_voice_route_judge(&self, judge: Option<Arc<dyn FastJudge>>) {
        *self
            .voice_route_judge
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = judge;
    }

    /// Inject a custom [`OpenAiSpeakerUploader`] (for deterministic E2E tests of `openai_speakers`).
    pub fn set_openai_speaker_uploader(&self, uploader: Option<Arc<dyn OpenAiSpeakerUploader>>) {
        *self
            .openai_speaker_uploader
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = uploader;
    }

    /// Inject a custom updater helper launcher (for deterministic E2E tests of `download_and_apply_update`).
    pub fn set_updater_helper_launcher(&self, launcher: Option<UpdaterHelperLauncher>) {
        *self
            .updater_helper_launcher
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = launcher;
    }

    /// Start the single-instance wake IPC listener paired with the active [`SingleInstanceGuard`]
    /// (`a01-single-instance-every-platform`). Returns `true` if started.
    pub fn start_single_instance_wake_server<F>(&self, on_wake: F) -> bool
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        let guard = self
            .single_instance_guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(ref single_guard) = *guard else {
            return false;
        };
        match single_guard.start_wake_server(on_wake) {
            Ok(srv) => {
                *self
                    .single_instance_server
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(srv);
                true
            }
            Err(err) => {
                warn!("Failed to bind single-instance wake server: {err}");
                false
            }
        }
    }

    #[must_use]
    pub fn credential_store(&self) -> &Arc<dyn CredentialStore> {
        &self.credential_store
    }

    #[must_use]
    pub fn hotkey_backend(&self) -> &Arc<dyn HotkeyBackend> {
        &self.hotkey_backend
    }

    #[must_use]
    pub fn personalize_repo(&self) -> &PersonalizeRepository {
        &self.personalize_repo
    }

    #[must_use]
    pub fn database(&self) -> &Database {
        &self.database
    }

    #[must_use]
    pub fn meetings_repo(&self) -> &Arc<MeetingsRepository> {
        &self.meetings_repo
    }

    #[must_use]
    pub fn meeting_consent_gate(&self) -> &Arc<dyn MeetingConsentGate> {
        &self.meeting_consent_gate
    }

    #[must_use]
    pub fn desktop_consent_gate(&self) -> &Arc<DesktopConsentGate> {
        &self.desktop_consent_gate
    }

    #[must_use]
    pub fn servers(&self) -> &BackgroundServers {
        &self.servers
    }

    #[must_use]
    pub fn hotkey_runtime(&self) -> &Arc<HotkeyRuntime> {
        &self.hotkey_runtime
    }

    #[must_use]
    pub fn core_settings_snapshot(&self) -> AppSettings {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn emit_ui_event(&self, event_name: &str, payload: Value) {
        if event_name == "walkthrough:removed"
            && let Some(card) = self.walkthrough_ready()
            && payload["ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(card.id.as_str())))
        {
            self.dismiss_walkthrough_ready(&card.id, card.version);
        }
        self.event_emitter.emit(event_name, payload);
    }

    pub(crate) fn dictation_preferences(&self, s: &AppSettings) -> DictationLanguages {
        let host = if s.speech.selected_model == "remote" {
            self.speech_router.remote_backend().dictation_languages()
        } else {
            None
        };
        DictationLanguages::resolve(s, host.as_ref())
    }

    pub fn cycle_dictation_language(&self) -> String {
        let prefs = self.dictation_preferences(&self.core_settings_snapshot());
        let Some(next) = prefs.next_language() else {
            let message = if prefs.accepted.len() < 2 {
                "Choose a multilingual engine in Settings > Voice model to switch languages."
            } else {
                "Add another language in Settings > Voice model to switch languages."
            };
            self.emit_ui_event("toast", json!({"message": message, "tone": "info"}));
            return prefs.current().to_owned();
        };
        self.set_dictation_language(&next);
        let updated = self.dictation_preferences(&self.core_settings_snapshot());
        if updated.current() == next {
            self.emit_overlay(json!({
                "state":"MomentLanguage", "languageCode":next, "languageName":catalog::language_label(&next)
            }));
            self.emit_ui_event(
                "toast",
                json!({
                    "message": format!("Dictation language: {}", catalog::language_label(&next)),
                    "tone": "info"
                }),
            );
        }
        updated.current().to_owned()
    }

    pub fn set_dictation_language(&self, language: &str) {
        let saved = self.commit_core_settings(|now| {
            let prefs = self.dictation_preferences(now);
            let mut next = now.clone();
            if !prefs.choices().iter().any(|code| code == language) {
                return Err(ControllerError::InvalidInput(
                    "Choose a language in Voice model first.".into(),
                ));
            }
            next.speech.dictation_active_language = language.to_owned();
            Ok(next)
        });
        if let Err(err) = saved {
            warn!("Could not save the dictation language: {err}");
        }
    }

    /// Apply raw key/value setting updates strictly validated against the MCP/Live API allowlist.
    pub fn apply_raw_settings_changes(
        &self,
        changes: BTreeMap<String, Value>,
    ) -> ControllerResult<AppSettings> {
        let mut validated = BTreeMap::new();
        for (k, v) in changes {
            let clean = validate_setting_control(&k, &v).map_err(ControllerError::InvalidInput)?;
            validated.insert(k, clean);
        }

        let (updated, ui) = {
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut val = serde_json::to_value(&*guard)
                .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
            if let Some(obj) = val.as_object_mut() {
                for (k, v) in validated {
                    obj.insert(k, v);
                }
            }
            let updated: AppSettings = serde_json::from_value(val)
                .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
            *guard = updated.clone();
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &guard)?;
            }
            let restore_clip = guard.paste.restore_clipboard;
            let mut paste = self
                .auto_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut cfg = paste.config().clone();
            cfg.restore_clipboard = restore_clip;
            paste.set_config(cfg);
            let ui = self.ui_settings(&guard);
            (updated, ui)
        };
        self.sync_speech_route_from_settings(&updated);
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&ui).unwrap_or(Value::Null),
        );
        Ok(updated)
    }

    /// Recover any unacknowledged dictation recording journals left over from a prior crash
    /// (`A04-35`) and persist them as `failed_recording` history rows ready for Retry.
    pub fn recover_unacknowledged_recordings(&self) -> Vec<UiHistoryEntry> {
        let recovered = match recover_recordings(
            &self.paths.recorded_audio_file(),
            &self.save_folders().recordings,
            None,
        ) {
            Ok(list) => list,
            Err(err) => {
                warn!("Recording journal recovery warning: {err}");
                return Vec::new();
            }
        };
        let mut created = Vec::new();
        for session in recovered {
            let duration_s = if session.format.sample_rate > 0 {
                session.num_frames as f64 / f64::from(session.format.sample_rate)
            } else {
                0.0
            };
            let duration_ms = (duration_s * 1000.0).round() as i64;
            let meta = json!({
                "recovered": true,
                "failed": true,
                "journal_id": session.journal_id,
                "num_frames": session.num_frames,
            });
            match self.history_repo.insert(NewHistoryEntry {
                id: None,
                created_at: Some(Utc::now()),
                raw_text: String::new(),
                cleaned_text: None,
                show_original: false,
                title: Some("Recovered Recording (Retry available)".to_owned()),
                source: Some("failed_recording".to_owned()),
                duration_ms: Some(duration_ms),
                word_count: Some(0),
                engine: None,
                model: None,
                language: None,
                app_name: None,
                window_title: None,
                audio_path: Some(session.wav_path.display().to_string()),
                tags: vec!["recovered".to_owned(), "failed_recording".to_owned()],
                starred: false,
                archived: false,
                metadata_json: Some(meta.to_string()),
            }) {
                Ok(saved) => {
                    let ui_entry = self.history_to_ui(saved);
                    self.event_emitter.emit(
                        "history:changed",
                        json!({ "action": "created", "entryId": ui_entry.id }),
                    );
                    created.push(ui_entry);
                }
                Err(err) => {
                    warn!("Failed to record recovered dictation in history: {err}");
                }
            }
        }
        created
    }

    /// Launch post-startup background discovery (NeMo-Speech.cpp + .gguf models), recover
    /// unacknowledged dictation journals (`A04-35`), and check for a previous-session GPU crash
    /// offer (`a03-cpu-runtime-offer-after-crash`).
    ///
    /// Called by desktop startup in `lib.rs` (NOT during headless unit tests).
    pub fn start_background_runtime_tasks(self: &Arc<Self>) {
        self.start_remote_link_watch();
        self.start_update_schedule();
        let ctrl = Arc::clone(self);
        std::thread::Builder::new()
            .name("ow-runtime-discovery".to_owned())
            .spawn(move || {
                if ctrl.is_shutting_down() {
                    return;
                }
                let _ = ctrl.recover_unacknowledged_recordings();
                if !ow_platform::edition::client_only() {
                    let _ = ctrl.check_gpu_crash_offer();
                }
                ctrl.notify_recoverable_meetings_if_any();
                match ow_audio::recover_recordings(
                    &ctrl.paths.recorded_audio_file(),
                    &ctrl.save_folders().recordings,
                    None,
                ) {
                    Ok(clips) => {
                        for clip in clips {
                            if let Err(err) = ctrl.history_repo.insert(NewHistoryEntry {
                                source: Some("failed_recording".into()),
                                audio_path: Some(clip.wav_path.display().to_string()),
                                duration_ms: Some((clip.num_frames / 16) as i64),
                                ..Default::default()
                            }) {
                                warn!("Recovered recording could not be indexed: {err}");
                            }
                            ctrl.event_emitter
                                .emit("history:changed", json!({"action":"recovered"}));
                        }
                    }
                    Err(err) => warn!("Cannot recover interrupted recordings: {err}"),
                }
                ctrl.recover_walkthrough_audio();
                if !ctrl.is_shutting_down()
                    && let Err(err) = ctrl.prune_walkthroughs(None)
                {
                    warn!("Could not apply walkthrough retention: {err}");
                }
                // Startup already read the credential store. A timed-out
                // Secret Service should only be retried on a user request.
                ctrl.reload_configured_runtime(false);
            })
            .ok();
    }

    /// Discover and load the configured local speech runtime + `.gguf` model on the local backend,
    /// recording any custom `runtime_dir` validation error (`a14-runtime-folder-checked`).
    pub fn reload_local_speech_runtime(&self) {
        let _reload = self.servers.engine_updates.begin_reload();
        let settings = self.core_settings_snapshot();
        let local_backend = self.speech_router.local_backend();
        match runtime_discovery::auto_discover_and_load_runtime(
            &self.paths,
            &self.component_store,
            &settings,
            &local_backend,
        ) {
            Ok(()) => {
                *self
                    .runtime_validation_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            Err(err) => {
                *self
                    .runtime_validation_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(err);
            }
        }
    }

    /// Bridge transport changes to the desktop, independently of visible webviews.
    /// Keep only a weak reference while waiting, including during retry delays.
    pub fn start_remote_link_watch(self: &Arc<Self>) {
        use crate::speech_router::ActiveSpeechRoute;
        let weak = Arc::downgrade(self);
        // Audio changes multiple times per second. Avoid rebuilding the
        // model catalog, pairing details and settings for each speech packet.
        let mut audio = self.speech_router.remote_backend().audio_updates();
        let subscriber = weak.clone();
        tauri::async_runtime::spawn(async move {
            while audio.changed().await.is_ok() {
                let Some(ctrl) = subscriber.upgrade() else {
                    break;
                };
                if ctrl.is_shutting_down() {
                    break;
                }
                let activity = audio.borrow_and_update().activity();
                if ctrl.speech_router.active_route() == ActiveSpeechRoute::Remote {
                    ctrl.emit_ui_event("remote:activity", json!(activity));
                }
            }
        });
        let mut changes = self.speech_router.remote_backend().link_updates();
        tauri::async_runtime::spawn(async move {
            let mut revision = 0;
            loop {
                let Some(ctrl) = weak.upgrade() else {
                    break;
                };
                if ctrl.is_shutting_down() {
                    break;
                }
                let next = *changes.borrow_and_update();
                let selected = ctrl.speech_router.active_route() == ActiveSpeechRoute::Remote;
                if selected {
                    ctrl.emit_remote_status();
                    if revision != next {
                        ctrl.emit_ui_event("speech:status", json!(ctrl.get_runtime_status()));
                        ctrl.emit_ui_event(
                            "openwhisper://settings-updated",
                            json!(ctrl.get_settings()),
                        );
                    }
                }
                revision = next;
                let retry = selected
                    .then(|| ctrl.speech_router.remote_backend().retry_after())
                    .flatten();
                drop(ctrl);
                if let Some(delay) = retry {
                    tokio::select! {
                        result = changes.changed() => if result.is_err() { break; },
                        _ = tokio::time::sleep(delay) => {
                            let Some(ctrl) = weak.upgrade() else { break; };
                            let dispatched = ctrl.retry_remote_link(false);
                            drop(ctrl);
                            if !dispatched {
                                tokio::time::sleep(Duration::from_secs(1)).await;
                            }
                        }
                    }
                } else if changes.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    fn retry_remote_link(&self, immediate: bool) -> bool {
        let Ok(_guard) = self.runtime_change.try_lock() else {
            return false;
        };
        if self.is_shutting_down()
            || self.speech_router.active_route() != crate::speech_router::ActiveSpeechRoute::Remote
        {
            return false;
        }
        // A live remote take can reclaim its host while recording. A final
        // decode coordinates its own bounded reconnect before submitting audio.
        if self.capture_active()
            && !self
                .active_dictation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recording
                .as_ref()
                .is_some_and(|take| take.remote.is_some())
        {
            return false;
        }
        self.speech_router
            .remote_backend()
            .retry_connection(immediate);
        true
    }

    #[must_use]
    pub fn is_shutting_down(&self) -> bool {
        self.root_cancel_flag.load(Ordering::Acquire)
    }

    /// Expose a root cancellation token canceled when `shutdown()` runs (`a03-quit-aborts-http`).
    #[must_use]
    pub fn root_cancel_token(&self) -> PlatformCancelToken {
        self.root_platform_cancel.clone()
    }

    /// Returns whether an active recording, meeting, or transcription would be interrupted by Quit.
    #[must_use]
    pub fn busy_reasons(&self) -> Vec<&'static str> {
        self.quit_review().reasons
    }

    /// Copy the raw (pre-cleanup) text of the last completed dictation to the clipboard.
    /// Falls back to the most recent persisted history entry if the volatile cache is empty.
    pub fn copy_last_raw_dictation(&self) -> ControllerResult<Option<String>> {
        let cached = self.latest_dictation()?.map(|entry| entry.raw);
        let last = match cached {
            Some(raw) if !raw.trim().is_empty() => Some(raw),
            _ => self
                .history_repo
                .list(&HistoryFilter {
                    limit: 1,
                    ..HistoryFilter::default()
                })?
                .entries
                .into_iter()
                .next()
                .map(|e| e.raw_text)
                .filter(|raw| !raw.trim().is_empty()),
        };
        if let Some(ref raw) = last {
            let paste = self
                .auto_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            paste.clipboard().port().write_text(raw)?;
        }
        Ok(last)
    }

    // -----------------------------------------------------------------------
    // Settings
    // -----------------------------------------------------------------------

    pub(crate) fn ui_settings(&self, s: &AppSettings) -> UiAppSettings {
        let mut ui = core_settings_to_ui(s, self.dictation_preferences(s));
        ui.remote_connected =
            ui.remote_paired_host.is_some() && self.speech_router.remote_backend().connected();
        ui
    }

    fn sync_recorder_device_from_settings(&self, s: &AppSettings) {
        let mut recorder = self
            .recorder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if recorder.is_recording() {
            return;
        }
        let cfg = build_recorder_config(&self.paths, s);
        *recorder = AudioRecorder::new(Arc::clone(&self.audio_backend), cfg)
            .with_callbacks(self.recorder_callbacks.clone());
    }

    #[must_use]
    pub fn get_settings(&self) -> UiAppSettings {
        let guard = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ui_settings(&guard)
    }

    pub fn reload_runtime(&self) -> UiRuntimeStatus {
        self.reload_configured_runtime(true)
    }

    fn reload_configured_runtime(&self, refresh_pairing: bool) -> UiRuntimeStatus {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let status = self.reload_runtime_locked(refresh_pairing);
        if status.backend == "remote" {
            self.emit_ui_event("openwhisper://settings-updated", json!(self.get_settings()));
        }
        status
    }

    pub(crate) fn capture_active(&self) -> bool {
        self.setup_open()
            || self
                .upload_jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|(job, _)| matches!(job.status.as_str(), "queued" | "transcribing"))
            || self.get_dictation_state() != DictationState::Idle
            || self.meeting_engine.is_active()
            || self
                .walkthroughs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|w| w.recorder.is_some())
    }

    fn reload_runtime_locked(&self, refresh_pairing: bool) -> UiRuntimeStatus {
        if !self.is_shutting_down()
            && !self.backup_gate.maintenance_active()
            && !self.capture_active()
        {
            let settings = self.core_settings_snapshot();
            if catalog::is_local_backend(&settings.speech.selected_model) {
                self.reload_local_speech_runtime();
            } else {
                if settings.speech.selected_model == "remote" {
                    if refresh_pairing {
                        self.refresh_speech_pairing();
                    }
                    if let Err(err) = self.speech_router.remote_backend().connect() {
                        warn!("Could not connect the paired speech engine: {err}");
                    }
                    self.emit_remote_status();
                }
                *self
                    .runtime_validation_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        }
        let status = self.get_runtime_status();
        self.event_emitter.emit("speech:status", json!(status));
        status
    }

    pub fn update_settings(&self, patch: UiAppSettingsPatch) -> ControllerResult<UiAppSettings> {
        self.update_settings_and_routes(patch, None)
    }

    /// Commit a batch of routes under the same capture gate and settings lock
    /// as the main speech chooser. Reload the speech engine at most once.
    pub(crate) fn update_settings_and_routes(
        &self,
        mut patch: UiAppSettingsPatch,
        routing: Option<(&ow_core::host_jobs::RouteChange, &Value)>,
    ) -> ControllerResult<UiAppSettings> {
        let hotkeys_changed = patch.record_toggle_hotkey.is_some()
            || patch.global_hotkeys_enabled.is_some()
            || patch.cancel_hotkey.is_some()
            || patch.toggle_hotkey.is_some()
            || patch.minimize_tray_hotkey.is_some()
            || patch.scratchpad_hotkey.is_some()
            || patch.route_by_voice_hotkey.is_some()
            || patch.paste_original_hotkey.is_some()
            || patch.switch_language_hotkey.is_some()
            || patch.screenshot_hotkey.is_some()
            || patch.record_mode.is_some()
            || patch.meeting_toggle_hotkey.is_some()
            || patch.walkthrough_hotkey.is_some()
            || patch.paste_walkthrough_hotkey.is_some()
            || patch.command_mode_hotkey.is_some();
        let speech_changed = routing.is_some_and(|(change, _)| change.dictation)
            || patch.selected_backend.is_some()
            || patch.selected_model_id.is_some()
            || patch.compute_device.is_some();
        let audio_changed = patch.audio_input_device_id.is_some()
            || patch.audio_input_priority.is_some()
            || patch.echo_cancellation.is_some()
            || patch.noise_suppression.is_some()
            || patch.vad_enabled.is_some();

        let needs_idle =
            speech_changed || audio_changed || routing.is_some_and(|(change, _)| change.meetings);
        let _change = needs_idle.then(|| {
            self.runtime_change
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if needs_idle {
            self.check_desktop_maintenance()?;
        }
        if needs_idle && self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish recording before changing the microphone or speech engine.".into(),
            ));
        }
        let (ui, core_snapshot, language_changed) = {
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut next = match routing {
                Some((change, offers)) => change
                    .apply(&guard, offers, ow_platform::edition::client_only())
                    .map_err(ControllerError::InvalidInput)?,
                None => guard.clone(),
            };
            let requested = patch
                .selected_model_id
                .as_deref()
                .map(runtime_discovery::normalize_component_id)
                .map(str::to_owned);
            let chosen = patch.dictation_languages.take();
            let add = patch.add_dictation_language.take();
            let active = patch.active_language.take();
            apply_ui_patch(&mut next, patch);
            if let Some(codes) = chosen {
                self.dictation_preferences(&next)
                    .set_chosen(&mut next.speech, &codes);
            }
            if let Some(code) = add
                && !self
                    .dictation_preferences(&next)
                    .add_chosen(&mut next.speech, &code)
            {
                return Err(ControllerError::InvalidInput(format!(
                    "Unsupported dictation language: {code}"
                )));
            }
            if let Some(code) = active
                && !self
                    .dictation_preferences(&next)
                    .select(&mut next.speech, &code)
            {
                return Err(ControllerError::InvalidInput(format!(
                    "Unsupported dictation language: {code}"
                )));
            }
            if speech_changed {
                let backend = next.speech.selected_model.as_str();
                if catalog::is_local_backend(backend) {
                    ow_platform::edition::require_local_speech()
                        .map_err(ControllerError::InvalidInput)?;
                }
                if !catalog::is_local_backend(backend) && !matches!(backend, "remote" | "api") {
                    return Err(ControllerError::InvalidInput(
                        "Unsupported speech provider.".into(),
                    ));
                }
                if catalog::is_local_backend(backend)
                    && let Some(key) = requested
                    && catalog::backend_of_model(&key) != backend
                {
                    return Err(ControllerError::InvalidInput(
                        "Incompatible speech model and engine.".into(),
                    ));
                }
                if catalog::uses_transcribe_cpp(backend) {
                    if !catalog::PlatformTag::current().is_some_and(|platform| {
                        catalog::component_is_published(
                            catalog::component_id::ASR_TRANSCRIBE,
                            platform,
                        )
                    }) {
                        return Err(ControllerError::InvalidInput(
                            "This speech engine is unavailable for this platform.".into(),
                        ));
                    }
                    if catalog::selected_device_for_backend(&next, backend) == "metal" {
                        return Err(ControllerError::InvalidInput(
                            "This speech engine needs a CPU or a Vulkan GPU.".into(),
                        ));
                    }
                }
            }
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &next)?;
            }
            if guard.updates.update_check_enabled != next.updates.update_check_enabled
                || guard.updates.update_beta_track_enabled != next.updates.update_beta_track_enabled
            {
                self.update_schedule.preferences_changed();
            }
            let language_changed =
                guard.speech.local_asr_language != next.speech.local_asr_language;
            *guard = next;
            let restore_clip = guard.paste.restore_clipboard;
            let mut paste = self
                .auto_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut cfg = paste.config().clone();
            cfg.restore_clipboard = restore_clip;
            paste.set_config(cfg);
            (self.ui_settings(&guard), guard.clone(), language_changed)
        };
        if language_changed {
            self.servers.remote_defaults_changed();
        }
        if audio_changed {
            self.sync_recorder_device_from_settings(&core_snapshot);
        }
        let ui = if speech_changed {
            self.sync_speech_route_from_settings(&core_snapshot);
            self.reload_runtime_locked(true);
            // The remote model and language list arrive with the ready frame.
            self.get_settings()
        } else {
            ui
        };
        if hotkeys_changed && self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&ui).unwrap_or(Value::Null),
        );
        Ok(ui)
    }

    /// Settings that pages edit by their schema key (see `UI_SETTING_KEYS`).
    #[must_use]
    pub fn get_core_settings(&self) -> serde_json::Map<String, Value> {
        self.core_settings_snapshot().ui_values()
    }

    pub fn patch_core_settings(
        &self,
        patch: &serde_json::Map<String, Value>,
    ) -> ControllerResult<serde_json::Map<String, Value>> {
        let style_changed = patch.contains_key("transcript_style");
        let _change = style_changed.then(|| {
            self.runtime_change
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if style_changed {
            self.check_desktop_maintenance()?;
        }
        self.commit_core_settings(|current| {
            current
                .with_ui_patch(patch)
                .map_err(|err| ControllerError::InvalidInput(err.to_string()))
        })?;
        if patch.contains_key("remote_host_keep_records")
            || patch.contains_key("remote_host_model_management")
            || patch.contains_key("remote_host_tailscale_trust")
        {
            let remote = self.core_settings_snapshot().remote;
            self.servers
                .set_remote_host_keep_records(remote.remote_host_keep_records);
            self.servers
                .set_remote_host_model_management(remote.remote_host_model_management);
            self.servers
                .set_remote_host_tailscale_trust(remote.remote_host_tailscale_trust);
        }
        if style_changed && !self.capture_active() {
            // The model is told its style when it loads.
            let _reload = self.servers.engine_updates.begin_reload();
            if let Err(err) = self.speech_router.local_backend().unload() {
                warn!("Could not reload the speech model: {err}");
            }
            self.reload_runtime_locked(true);
        }
        Ok(self.get_core_settings())
    }

    /// Save an edited copy of the settings under the write lock, then tell the windows.
    pub(crate) fn commit_core_settings(
        &self,
        edit: impl FnOnce(&AppSettings) -> ControllerResult<AppSettings>,
    ) -> ControllerResult<()> {
        self.commit_and_publish_settings(edit, false)
    }

    fn commit_and_publish_settings(
        &self,
        edit: impl FnOnce(&AppSettings) -> ControllerResult<AppSettings>,
        refresh_bindings: bool,
    ) -> ControllerResult<()> {
        {
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = edit(&guard)?;
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &next)?;
            }
            *guard = next;
        }
        // Quick Record reads the registered stop shortcut as soon as the
        // settings event arrives, including during an active recording.
        if refresh_bindings && self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        let ui = self.get_settings();
        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&ui).unwrap_or(Value::Null),
        );
        Ok(())
    }

    /// Edit the settings document with the `ow-ai` helpers that work on JSON.
    pub(crate) fn commit_settings_json(
        &self,
        edit: impl FnOnce(&mut Value) -> Result<(), ow_ai::error::AiError>,
    ) -> ControllerResult<()> {
        self.commit_and_publish_settings(
            |current| {
                let mut doc = serde_json::to_value(current)
                    .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
                edit(&mut doc).map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
                serde_json::from_value(doc)
                    .map_err(|err| ControllerError::InvalidInput(err.to_string()))
            },
            true,
        )
    }

    /// Command Mode reads a Python-shaped dictionary. Use the live library, including deletions.
    fn command_settings(&self) -> Value {
        let mut doc = self.settings_json();
        doc["dictation_dictionary"] = Value::Array(
            self.dictionary_terms()
                .unwrap_or_default()
                .iter()
                .map(ai_dict::term_to_json)
                .collect(),
        );
        doc
    }

    fn settings_json(&self) -> Value {
        serde_json::to_value(self.core_settings_snapshot()).unwrap_or(Value::Null)
    }

    /// Saved cleanup profiles and the one Start uses ("" for none).
    #[must_use]
    pub fn list_cleanup_profiles(&self) -> CleanupProfileLibrary {
        let settings = self.settings_json();
        let selected_id = settings["quick_record_profile"]
            .as_str()
            .filter(|id| find_cleanup_profile(&settings, id).is_some())
            .unwrap_or_default()
            .to_owned();
        CleanupProfileLibrary {
            profiles: load_cleanup_profiles(&settings),
            selected_id,
        }
    }

    pub fn save_cleanup_profile(
        &self,
        profile: &CleanupProfile,
    ) -> ControllerResult<CleanupProfileLibrary> {
        self.save_cleanup_profile_with_start(profile, None)
    }

    pub fn save_cleanup_profile_with_start(
        &self,
        profile: &CleanupProfile,
        use_for_start: Option<bool>,
    ) -> ControllerResult<CleanupProfileLibrary> {
        self.save_profile_edit(profile, use_for_start, None)
    }

    /// An existing editor supplies its last saved shortcut, including an empty
    /// one. Resolve it against the current profile in the same write transaction.
    pub fn save_profile_edit(
        &self,
        profile: &CleanupProfile,
        use_for_start: Option<bool>,
        expected_hotkey: Option<&str>,
    ) -> ControllerResult<CleanupProfileLibrary> {
        self.commit_settings_json(|doc| {
            ow_ai::text::profiles::save_profile_edit(doc, profile, use_for_start, expected_hotkey)
        })?;
        Ok(self.list_cleanup_profiles())
    }

    pub fn delete_cleanup_profile(&self, id: &str) -> ControllerResult<CleanupProfileLibrary> {
        self.commit_settings_json(|doc| {
            ow_ai::text::profiles::delete_cleanup_profile(doc, id);
            Ok(())
        })?;
        Ok(self.list_cleanup_profiles())
    }

    /// Select plain dictation, standard cleanup, or a saved format.
    pub fn select_cleanup_profile(&self, id: &str) -> ControllerResult<CleanupProfileLibrary> {
        self.commit_settings_json(|doc| ow_ai::text::profiles::choose_start_profile(doc, id))?;
        Ok(self.list_cleanup_profiles())
    }

    #[must_use]
    pub fn list_transforms(&self) -> Vec<TextTransform> {
        load_transforms(&self.settings_json())
    }

    pub fn save_transform(
        &self,
        transform: &TextTransform,
    ) -> ControllerResult<Vec<TextTransform>> {
        self.commit_settings_json(|doc| ow_ai::text::transforms::save_transform(doc, transform))?;
        Ok(self.list_transforms())
    }

    pub fn delete_transform(&self, id: &str) -> ControllerResult<Vec<TextTransform>> {
        self.commit_settings_json(|doc| {
            ow_ai::text::transforms::delete_transform(doc, id);
            Ok(())
        })?;
        Ok(self.list_transforms())
    }

    /// A profile or action shortcut starts a recording and, pressed again, stops it. A transform
    /// shortcut rewrites the selection. Failures reach the user as a toast.
    pub fn run_saved_shortcut(&self, binding: &str) {
        let result = if let Some(id) = binding.strip_prefix("text_transform:") {
            self.run_transform_on_selection(id)
                .inspect_err(|err| self.report_dictation_error(err))
        } else if self.get_dictation_state() == DictationState::Recording {
            self.stop_dictation().map(|_| ())
        } else if let Some(id) = binding.strip_prefix("cleanup_profile:") {
            self.start_profile_dictation(id).map(|_| ())
        } else if let Some(id) = binding.strip_prefix("action:") {
            self.start_action_dictation(id.to_owned()).map(|_| ())
        } else {
            Ok(())
        };
        if let Err(err) = result {
            warn!("Shortcut {binding} failed: {err}");
        }
    }

    /// Record once from a profile tile or shortcut. Leave Start unchanged.
    pub fn start_profile_dictation(&self, profile_id: &str) -> ControllerResult<DictationState> {
        let profile =
            RecordingProfile::resolve(&self.settings_json(), profile_id).ok_or_else(|| {
                ControllerError::NotFound("Cleanup profile no longer exists.".to_owned())
            });
        profile
            .and_then(|p| self.start_dictation_inner(false, false, None, Some(p)))
            .inspect_err(|err| self.report_dictation_error(err))
    }

    /// The profile a plain dictation uses: the chosen one, else the focused app's.
    /// Only an automatic switch needs a badge. Capture its name with the profile.
    fn dictation_profile(
        &self,
        focus: Option<&FocusSnapshot>,
    ) -> (Option<RecordingProfile>, Option<String>) {
        let settings = self.settings_json();
        let chosen = settings["quick_record_profile"]
            .as_str()
            .unwrap_or_default();
        if let Some(profile) = find_cleanup_profile(&settings, chosen) {
            return (Some(RecordingProfile::Named(profile)), None);
        }
        // Plain dictation opts out of automatic app profiles. An explicit
        // profile selection or its shortcut still authorizes that one format.
        if !settings["transcript_cleanup_enabled"]
            .as_bool()
            .unwrap_or(false)
        {
            return (None, None);
        }
        let matched = focus.and_then(|focus| {
            automatic_profile(
                &load_cleanup_profiles(&settings),
                &focus.app_id,
                &focus.app_name,
                focus.site_hint.as_deref(),
                focus.is_self,
            )
            .cloned()
        });
        let destination = matched.as_ref().map(|profile| profile.name.clone());
        let profile = matched.map_or(
            RecordingProfile::Standard { explicit: false },
            RecordingProfile::Named,
        );
        (Some(profile), destination)
    }

    /// Rewrite the selected text with a saved transform and paste the result over it.
    pub fn run_transform_on_selection(&self, transform_id: &str) -> ControllerResult<()> {
        if self.get_dictation_state() != DictationState::Idle {
            return Err(ControllerError::Busy(
                "Finish recording before running a transform.".to_owned(),
            ));
        }
        let focus = self.focus_context.capture_focus().ok().flatten();
        let pipeline = self.command_pipeline();
        let (settings, id) = (self.command_settings(), transform_id.to_owned());
        let result = run_future_sync(async move {
            pipeline
                .run_transform_by_id(&id, &settings, &AiCancelToken::new())
                .await
        })
        .ok_or_else(|| ControllerError::Busy("Async runtime unavailable.".to_owned()))?
        .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        self.auto_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paste_and_restore_with_delay(&result.text, None, focus.as_ref(), std::thread::sleep)?;
        Ok(())
    }

    /// Run a saved transform on `text` and return the result.
    pub fn transform_text(&self, transform_id: &str, text: &str) -> ControllerResult<String> {
        self.transform_cancelable(transform_id, text, AiCancelToken::new())
    }

    fn transform_cancelable(
        &self,
        transform_id: &str,
        text: &str,
        cancel: AiCancelToken,
    ) -> ControllerResult<String> {
        let settings = self.settings_json();
        let transform = ow_ai::text::transforms::find_transform(&settings, transform_id)
            .ok_or_else(|| ControllerError::NotFound("That transform no longer exists.".into()))?;
        let cleaner = self.build_cleanup_client().ok_or_else(|| {
            ControllerError::InvalidInput("Set up an AI cleanup model to use transforms.".into())
        })?;
        let words = text.to_owned();
        run_future_sync(async move {
            cleaner
                .rewrite(&words, &transform.instruction, "", "", &cancel)
                .await
        })
        .ok_or_else(|| ControllerError::Busy("OpenWhisper is shutting down.".to_owned()))?
        .map_err(ControllerError::InvalidInput)
    }

    fn reply_sink(&self, target: Option<FocusSnapshot>) -> DesktopReply {
        DesktopReply {
            emitter: Arc::clone(&self.event_emitter),
            target,
            focus: Arc::clone(&self.focus_context),
            paste: Arc::clone(&self.auto_paste),
        }
    }

    /// Run a saved action on words a program sent. The user still confirms actions that ask first.
    pub fn run_program_action(&self, action_id: &str, text: &str) -> ControllerResult<String> {
        let item = self
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == action_id && a.enabled)
            .ok_or_else(|| ControllerError::NotFound("That action was not found.".into()))?;
        let action = item.to_action();
        let job_id = JobId::from(format!("mcp-{}", Uuid::new_v4()));
        let context = ow_automation::actions::runtime::ActionExecutionContext {
            job_id: job_id.clone(),
            source: JobSource::Mcp,
            text: text.to_owned(),
            selection: None,
            app: None,
            program_words: true,
        };
        let settings = self.core_settings_snapshot();
        let runtime = Arc::clone(&self.action_runtime);
        // Account for the job before returning its ID, even if Cancel arrives
        // before the asynchronous worker receives its first poll.
        let pending = runtime
            .begin_background(&action.name)
            .map_err(|e| ControllerError::InvalidInput(e.into()))?;
        let sink = self.reply_sink(None);
        crate::hotkeys_runtime::spawn_async(async move {
            let done = runtime
                .execute_controlled(&action, &context, &settings, Some(&sink), &pending.run)
                .await;
            drop(pending);
            if done.output_target == ow_automation::actions::ActionOutput::Notice && done.ok {
                sink.emitter
                    .emit("toast", json!({"message":done.message,"tone":"info"}));
            }
            if !done.ok && !done.stopped {
                warn!(
                    "An action a program started did not finish: {}",
                    done.message
                );
            }
        });
        Ok(job_id.as_str().to_owned())
    }

    fn command_pipeline(&self) -> CommandPipeline {
        CommandPipeline::new(
            self.build_cleanup_client().map(Arc::new),
            Arc::new(PlatformCaretContextPort::new(
                Arc::clone(&self.focus_context),
                self.context_capture.clone(),
                self.core_settings_snapshot().paste,
            )),
            Arc::new(PlatformClipboardSelectionPort::new(
                Arc::clone(&self.clipboard),
                Arc::clone(&self.synthetic_keys),
                Arc::clone(&self.focus_context),
                self.core_settings_snapshot().paste,
            )),
        )
    }

    pub fn reset_settings(&self) -> ControllerResult<UiAppSettings> {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_desktop_maintenance()?;
        if self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish recording before resetting settings.".into(),
            ));
        }
        let (ui, core_snapshot) = {
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = crate::bootstrap::desktop_defaults();
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &next)?;
            }
            *guard = next;
            (self.ui_settings(&guard), guard.clone())
        };
        self.update_schedule.preferences_changed();
        self.sync_recorder_device_from_settings(&core_snapshot);
        self.sync_speech_route_from_settings(&core_snapshot);
        self.reload_runtime_locked(true);
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&ui).unwrap_or(Value::Null),
        );
        Ok(ui)
    }

    // -----------------------------------------------------------------------
    // Dictation Pipeline
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn get_dictation_state(&self) -> DictationState {
        self.dictation_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state()
    }

    pub(crate) fn input_priority(&self) -> Vec<ow_audio::DeviceKey> {
        let devices = self.audio_backend.list_input_devices().unwrap_or_default();
        self.input_priority_for(&devices)
    }

    pub(crate) fn input_priority_for(
        &self,
        devices: &[ow_audio::AudioDevice],
    ) -> Vec<ow_audio::DeviceKey> {
        let audio = self.core_settings_snapshot().audio;
        audio
            .audio_input_device
            .iter()
            .chain(&audio.audio_input_priority)
            .filter_map(|value| {
                if let Some(id) = value.as_str() {
                    devices
                        .iter()
                        .find(|d| d.id == id || d.name == id)
                        .map(|d| d.key())
                } else {
                    serde_json::from_value(value.clone()).ok()
                }
            })
            .collect()
    }

    pub fn start_dictation(&self) -> ControllerResult<DictationState> {
        self.start_dictation_inner(false, false, None, None)
            .inspect_err(|err| self.report_dictation_error(err))
    }

    /// Start a Command Mode dictation session (spoken instruction over current selection / cursor).
    pub fn start_command_dictation(&self) -> ControllerResult<DictationState> {
        self.start_dictation_inner(true, false, None, None)
    }

    pub fn voice_routing_status(&self) -> ow_automation::actions::routing::RoutingStatus {
        let settings = self.core_settings_snapshot();
        let enabled = settings.automation.voice_routing_enabled;
        let judge_ready = enabled
            && settings.meetings.typesafe_enabled
            && (self
                .voice_route_judge
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
                || self.build_fast_judge(&settings).is_some());
        let shortcut = settings
            .resolved_hotkeys(ow_core::TargetOs::current())
            .get("route_record")
            .is_some_and(|s| !s.trim().is_empty());
        ow_automation::actions::routing::explicit_routing_status(
            enabled,
            judge_ready,
            self.list_automation_actions().iter().any(|a| a.enabled),
            shortcut,
        )
    }

    /// Start an explicit Route-by-Voice dictation session (`a19-explicit-routing`).
    pub fn start_route_by_voice_dictation(&self) -> ControllerResult<DictationState> {
        let status = self.voice_routing_status();
        if !status.ready {
            self.emit_ui_event("toast", json!({"message":status.message, "tone":"warning"}));
            return Err(ControllerError::InvalidInput(status.message));
        }
        self.start_dictation_inner(false, true, None, None)
            .inspect_err(|err| self.report_dictation_error(err))
    }

    // Tray and global hotkey callers have no command response in the webview.
    fn report_dictation_error(&self, err: &ControllerError) {
        if self.speech_router.active_route() == crate::speech_router::ActiveSpeechRoute::Remote
            && !self.speech_router.remote_backend().connected()
        {
            self.retry_remote_link(true);
            self.emit_remote_status();
            self.emit_ui_event("speech:status", json!(self.get_runtime_status()));
            self.emit_ui_event("openwhisper://settings-updated", json!(self.get_settings()));
        }
        self.emit_ui_event("toast", json!({"message":err.to_string(),"tone":"warning"}));
    }

    /// Start an action-targeted dictation session (`a19-confirmed-actions`).
    pub fn start_action_dictation(&self, action_id: String) -> ControllerResult<DictationState> {
        let target = self
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == action_id && a.enabled)
            .ok_or_else(|| ControllerError::NotFound("That action is unavailable.".into()))?;
        self.start_dictation_inner(false, false, Some(target), None)
            .inspect_err(|err| self.report_dictation_error(err))
    }

    fn start_dictation_inner(
        &self,
        command_mode: bool,
        route_by_voice: bool,
        target_action: Option<AutomationActionItem>,
        profile: Option<RecordingProfile>,
    ) -> ControllerResult<DictationState> {
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "OpenWhisper is shutting down.".to_owned(),
            ));
        }
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_desktop_maintenance()?;
        let _ = self.stop_mic_test();
        // `A04-07`: always stop any active audio playback before recording.
        self.audio_player.stop();
        if self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|w| w.recorder.is_some())
        {
            return Err(ControllerError::Busy(
                "Finish the active walkthrough first.".into(),
            ));
        }
        let status = self.get_runtime_status();
        if !status.ready {
            return Err(ControllerError::Busy(status.message));
        }
        // Activity gate check (blocks during backup/shutdown/etc.)
        {
            let activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(reason) = activity.snapshot().refuse_dictation() {
                return Err(ControllerError::Busy(reason.to_owned()));
            }
        }

        let activity_guard = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;

        // Transition dictation state machine Idle -> Recording
        {
            let mut sm = self
                .dictation_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sm.transition(DictationState::Recording)
                .map_err(|err| ControllerError::Busy(err.to_string()))?;
        }

        let job_id = JobId::from(format!("dict-{}", Uuid::new_v4()));
        // Keep only the target for choosing the paste method when app awareness is off.
        let paste_target = self
            .focus_context
            .capture_focus()
            .ok()
            .flatten()
            .map(identity_only);
        let focus = paste_target
            .clone()
            .filter(|_| self.core_settings_snapshot().paste.app_context_enabled);
        let plain = !command_mode && !route_by_voice && target_action.is_none();
        let (profile, mut destination) = if plain && profile.is_none() {
            self.dictation_profile(focus.as_ref())
        } else {
            (
                profile,
                target_action
                    .as_ref()
                    .and_then(AutomationActionItem::recording_destination),
            )
        };
        let target_action_id = target_action.map(|action| action.id);

        let in_meeting = self.meeting_engine.is_active();
        // Start live preview session if enabled, carrying the active dictation language.
        let (streaming_enabled, preview_lang, echo_enabled, prefetch) = {
            let s = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let lang = self.dictation_preferences(&s).current().to_owned();
            // Only the finalized buffer has had speaker audio removed.
            (
                s.audio.streaming_enabled
                    && status.live_preview_supported
                    && !s.audio.audio_echo_cancellation
                    && !in_meeting,
                Some(lang),
                s.audio.audio_echo_cancellation,
                plain && s.paste.auto_paste && s.paste.restore_clipboard,
            )
        };
        let router = self.speech_router.clone();
        let route = router.route_generation();
        let local = router.local_backend();
        let can_follow = !in_meeting
            && !echo_enabled
            && router.active_route() == crate::speech_router::ActiveSpeechRoute::Local
            && IncrementalDictation::supported(local.as_ref(), streaming_enabled);
        let options = TranscribeOptions {
            language: preview_lang,
            phrases: if streaming_enabled || can_follow {
                self.recognition_phrases()
            } else {
                Vec::new()
            },
            ..Default::default()
        };
        *self
            .active_preview_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = options.clone();
        let remote = (router.active_route() == crate::speech_router::ActiveSpeechRoute::Remote)
            .then(|| {
                let emitter = self.event_emitter.clone();
                router.remote_backend().reserve_recording(move |message| {
                    emitter.emit("toast", json!({"message":message, "tone":"warning"}));
                })
            });
        if streaming_enabled {
            let emitter = Arc::clone(&self.event_emitter);
            StreamingPreviewMachine::start_live(
                &self.streaming_preview,
                job_id.as_str(),
                self.speech_router.preview_backend(),
                move |snapshot| {
                    emitter.emit(
                        "dictation:preview",
                        json!({
                            "stable": snapshot.stable_prefix,
                            "tail": snapshot.hypothesis_tail,
                            "text": snapshot.full_text,
                        }),
                    );
                },
            );
            *self
                .active_recording_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(job_id.as_str().to_owned());
        } else {
            *self
                .active_recording_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }

        let private_mic = (in_meeting
            && self.core_settings_snapshot().meetings.meeting_quick_record != "shared")
            .then(|| {
                self.meeting_audio_port.set_mic_private(true);
                PrivateMeetingMic(Arc::clone(&self.meeting_audio_port))
            });

        if in_meeting {
            destination = Some(
                if private_mic.is_some() {
                    "Quick Record · Private"
                } else {
                    "Quick Record · Shared"
                }
                .to_owned(),
            );
        }

        // Start audio recorder
        let start_res = {
            let mut recorder = self
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            recorder.set_input_priority(self.input_priority());
            recorder.start()
        };
        if let Err(err) = start_res {
            self.streaming_preview
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .release_recording(job_id.as_str());
            *self
                .active_recording_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            let mut sm = self
                .dictation_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sm.cancel();
            return Err(ControllerError::Audio(err));
        }
        self.play_cue(Cue::Start);
        let incremental = if can_follow {
            let reader = self
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recording_pcm();
            let meeting = self.meeting_engine.clone();
            reader.and_then(|pcm| {
                IncrementalDictation::start(
                    local,
                    self.speech_scheduler.clone(),
                    options,
                    streaming_enabled,
                    move || router.route_generation() == route && !meeting.is_active(),
                    move |start, len| pcm.window(start, len),
                )
            })
        } else {
            None
        };

        {
            let mut active = self
                .active_dictation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.recording = Some(ActiveDictation {
                job_id: job_id.clone(),
                private_mic,
                prefetch: prefetch.then(|| self.prefetch_clipboard()),
                incremental,
                remote,
                focus,
                paste_target,
                started_at: Utc::now(),
                command_mode,
                route_by_voice,
                target_action_id,
                profile,
                _activity_guard: activity_guard,
            });
        }

        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.recording = true;
            });
        }

        let mode_str = if command_mode { "command" } else { "dictation" };
        let ev = AppEvent::RecordingStarted {
            job_id,
            mode: mode_str.to_owned(),
            action_id: None,
            source: JobSource::Ui,
            route: mode_str.to_owned(),
        };
        self.publish_event(ev, None);
        self.emit_dictation_state(DictationState::Recording);
        let mut overlay = json!({"state":if command_mode { "CommandMode" } else { "Recording" }});
        if let Some(label) = destination {
            overlay["recordingDestination"] = json!(label);
        }
        self.emit_overlay(overlay);
        Ok(DictationState::Recording)
    }

    pub fn stop_dictation(&self) -> ControllerResult<StopDictationResponse> {
        let requested_at = Instant::now();
        let (active, finish) = {
            let mut slot = self
                .active_dictation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(active) = slot.recording.take() else {
                return Ok(StopDictationResponse {
                    state: self.get_dictation_state(),
                    entry: None,
                });
            };
            let finish = Arc::new(FinishingDictation {
                requested_at,
                cancel_started: Default::default(),
                job_id: active.job_id.clone(),
                post_roll: self
                    .recorder
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .post_roll_cancel(),
                speech: CancellationSource::new(),
                cleanup: AiCancelToken::new(),
                action: ActionRun::default(),
                cancel_notice: std::sync::Once::new(),
            });
            slot.finishing = Some(finish.clone());
            (active, finish)
        };

        self.emit_overlay(json!({"state":"Processing", "processingStage":"processing"}));

        let wav = self
            .save_folders()
            .recordings
            .join(format!("recording_{}.wav", active.job_id.as_str()));
        let job_id = active.job_id.clone();
        let result = self.finalize_dictation(active, &wav, &finish);
        // Errors and early exits also close the cancellation window.
        let result = if self.settle_dictation(&finish).is_err() {
            self.finish_canceled_dictation(&finish)
        } else {
            result
        };
        self.streaming_preview
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release_recording(job_id.as_str());
        if result.is_err() {
            self.recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .preserve_journal_for_recovery()
                .unwrap_or_else(|e| warn!("Recording recovery: {e}"));
        }
        if let Err(err) = self.history_repo.enforce_retention(
            &self.save_folders().recordings,
            &self.core_settings_snapshot().audio,
        ) {
            warn!("Cannot apply recording limits: {err}");
        }
        if result.is_err() {
            self.event_emitter.emit(
                "history:changed",
                json!({"action":"updated","entryId":job_id.as_str()}),
            );
        }
        self.finish_dictation_idle();
        if let Some(started) = finish.cancel_started.get() {
            self.diagnostics
                .record(&[("cancel_s", started.elapsed().as_secs_f64())]);
        }
        result.inspect_err(|err| self.report_dictation_error(err))
    }

    /// After settlement Cancel must leave the decided result alone, including
    /// while a history write commits or the paste is in flight.
    fn settle_dictation(&self, finish: &FinishingDictation) -> ControllerResult<()> {
        let mut slot = self
            .active_dictation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.finishing = None;
        Ok(finish.speech.token().check()?)
    }

    // A fast worker can wake up before the shortcut thread finishes notifying
    // listeners. Whichever arrives first announces cancellation before failure.
    fn announce_dictation_cancel(&self, finish: &FinishingDictation) {
        finish.cancel_notice.call_once(|| {
            self.streaming_preview
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cancel_recording(finish.job_id.as_str());
            self.play_cue(Cue::Cancel);
            self.publish_event(
                AppEvent::RecordingCanceled {
                    job_id: finish.job_id.clone(),
                },
                None,
            );
            self.emit_overlay_moment("MomentCanceled", None, None);
        });
    }

    fn finish_canceled_dictation(
        &self,
        finish: &FinishingDictation,
    ) -> ControllerResult<StopDictationResponse> {
        self.announce_dictation_cancel(finish);
        let job_id = &finish.job_id;
        // As in Python, once decoding has begun, retain the WAV in Recordings
        // but remove the provisional retry row without deleting its audio.
        self.publish_event(
            AppEvent::TranscriptionFailed {
                job_id: job_id.clone(),
                error: ow_core::events::TranscriptionFailureKind::Canceled,
                message: Some("Transcription canceled".into()),
            },
            None,
        );
        if self.history_repo.delete(job_id.as_str())? {
            self.event_emitter.emit(
                "history:changed",
                json!({"action":"deleted","entryId":job_id.as_str()}),
            );
        }
        Ok(StopDictationResponse {
            state: DictationState::Idle,
            entry: None,
        })
    }

    fn fail_dictation(
        &self,
        finish: &FinishingDictation,
        err: ow_engine::EngineError,
    ) -> ControllerResult<StopDictationResponse> {
        self.settle_dictation(finish)?;
        self.publish_event(
            AppEvent::TranscriptionFailed {
                job_id: finish.job_id.clone(),
                error: ow_core::events::TranscriptionFailureKind::Failed,
                message: Some(err.to_string()),
            },
            None,
        );
        self.emit_overlay_moment(
            "Error",
            None,
            Some("Transcription failed. Retry the recording from History."),
        );
        Err(ControllerError::Engine(err))
    }

    fn finalize_dictation(
        &self,
        mut active: ActiveDictation,
        wav: &Path,
        finish: &FinishingDictation,
    ) -> ControllerResult<StopDictationResponse> {
        let cancel = finish.speech.token();
        let processing_at = Instant::now();
        // 1. Stop audio recorder and capture PCM samples.
        self.hotkey_runtime.notify_recording_ended();

        let recording = {
            let mut recorder = self
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            recorder.stop_and_finalize(Some(wav))
        };
        drop(active.private_mic.take());
        *self
            .active_recording_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let recording: RecordingResult = recording?;
        self.diagnostics.record(&[
            ("captured_frames", recording.captured_frames as f64),
            ("dropped_frames", recording.dropped_frames as f64),
        ]);
        if let Some(early) = &active.incremental {
            early.stop();
        }
        if cancel.is_canceled() {
            // Cancellation raced the WAV export, before transcription began.
            if let Some(path) = recording.wav_path {
                let _ = std::fs::remove_file(path);
            }
            self.recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .discard_journal()?;
            return Err(ow_engine::EngineError::Canceled.into());
        }
        let native = self
            .streaming_preview
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_native(active.job_id.as_str());
        self.play_cue(Cue::Finish);
        // Overlap the opt-in accessibility request with speech inference.
        let read = active
            .focus
            .as_ref()
            .filter(|_| !active.command_mode)
            .and_then(|focus| {
                self.context_capture.request(
                    Arc::clone(&self.focus_context),
                    focus,
                    &self.core_settings_snapshot().paste,
                    false,
                )
            });
        if recording.echo_status == ow_audio::echo::EchoStatus::Unavailable {
            self.emit_ui_event(
                "toast",
                json!({
                    "message": "Echo cancellation unavailable. Using microphone audio only.",
                    "tone": "warning"
                }),
            );
        }

        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.recording = false;
                snap.transcribing = true;
            });
        }

        self.publish_event(
            AppEvent::RecordingStopped {
                job_id: active.job_id.clone(),
                duration_s: Some(recording.duration_secs),
            },
            None,
        );

        // Commit a recoverable entry first. A crash or failed transcription
        // leaves the same clip available to retry after restarting.
        let pending = self
            .history_repo
            .insert(NewHistoryEntry {
                id: Some(active.job_id.as_str().to_owned()),
                source: Some("failed_recording".into()),
                duration_ms: Some((recording.duration_secs * 1000.0).round() as i64),
                audio_path: Some(wav.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .inspect_err(|_| {
                // The PCM journal is still intact and will be recovered on startup.
                let _ = std::fs::remove_file(wav);
            })?;
        self.recorder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .acknowledge_recording()
            .unwrap_or_else(|err| warn!("Recording journal cleanup: {err}"));

        cancel.check()?;

        // 2. Claim exclusive Dictation slot on SpeechScheduler & stop live preview.
        // Enforces `a04-refused-stop-ends-preview` and `a04-refused-preview-no-fallback`.
        let claim_gates = ClaimGates {
            backup_in_progress: self.backup_gate.is_backup_active(),
            host_update_active: self.backup_gate.maintenance_active(),
            shutting_down: self.is_shutting_down(),
            recorder_busy: false,
        };
        // A meeting holds the slot for as long as it runs, so its dictations go straight to the
        // recognizer, which takes one request at a time.
        let in_meeting = self.meeting_engine.is_active();
        let (lease, mut preview_outcome) = if in_meeting {
            let stopped = self
                .streaming_preview
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .stop_recording(active.job_id.as_str());
            (None, stopped)
        } else {
            let mut preview = self
                .streaming_preview
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match self.speech_scheduler.stop_recording_and_claim(
                active.job_id.as_str(),
                claim_gates,
                &mut preview,
            ) {
                StopRecordingOutcome::Claimed { lease, preview } => (Some(lease), preview),
                StopRecordingOutcome::RefusedBusy { reason, .. } => {
                    self.settle_dictation(finish)?;
                    self.publish_event(
                        AppEvent::RecordingCanceled {
                            job_id: active.job_id,
                        },
                        None,
                    );
                    return Err(ControllerError::Busy(reason.to_string()));
                }
            }
        };

        // 3. Transition Recording -> Transcribing
        self.transition_dictation(DictationState::Transcribing);
        self.emit_overlay(json!({"state":"Processing", "processingStage":"transcribing"}));

        let mut recovered = false;
        let plain =
            !active.command_mode && !active.route_by_voice && active.target_action_id.is_none();
        let retry_notice = |message: &str| {
            self.emit_ui_event("toast", json!({"message":message, "tone":"info"}));
        };
        if let Some(remote) = &active.remote {
            match remote.prepare_decode(&cancel, plain, retry_notice) {
                Ok(reconnected) => recovered = reconnected,
                Err(err) => {
                    drop(lease);
                    return self.fail_dictation(finish, err);
                }
            }
            cancel.check()?;
        }

        let decoding_started = Instant::now();
        let remote_mark = active
            .remote
            .as_ref()
            .map(|_| self.speech_router.remote_backend().timing_mark());
        let window_preview = native.is_none() && preview_outcome.owned_preview && !in_meeting;
        let streamed = native
            .filter(|_| preview_outcome.owned_preview && !in_meeting)
            .and_then(|preview| preview.finish_cancelable(&cancel))
            .and_then(|finished| {
                if !finished.text().is_empty() {
                    preview_outcome.text_so_far = finished.text().to_owned();
                }
                finished.into_transcript(
                    &self.speech_router.preview_backend()?,
                    &recording.samples_16k,
                    recording.dropped_samples,
                )
            });

        let (language, model_id, auto_paste_enabled, copy_to_clipboard, cleanup_level) = {
            let s = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let lang = self.dictation_preferences(&s).current().to_owned();
            let model = self
                .speech_scheduler
                .runtime_info()
                .model_key
                .unwrap_or_else(|| {
                    core_settings_to_ui(&s, self.dictation_preferences(&s)).selected_model_id
                });
            (
                lang,
                model,
                s.paste.auto_paste,
                s.paste.copy_clipboard,
                s.ai.transcript_cleanup_level,
            )
        };

        cancel.check()?;
        let options = TranscribeOptions {
            language: Some(language.clone()),
            phrases: self.recognition_phrases(),
            cancel: cancel.clone(),
        };
        let early = active.incremental.take().filter(|_| {
            !in_meeting && recording.samples_16k.len() >= ow_engine::backend::MAX_WINDOW_SAMPLES
        });
        let saved = early.as_ref().and_then(|_| {
            recording
                .saved_pcm()
                .inspect_err(|err| warn!("Cannot verify early dictation against WAV: {err}"))
                .ok()
        });
        let verified = match (early, &saved) {
            (Some(session), Some((pcm, true))) => session.finish(pcm, &options),
            _ => None,
        };
        cancel.check()?;
        let raw_text = if let Some(text) = streamed.or(verified) {
            text
        } else {
            let pcm_f32 = match saved {
                Some((samples, _)) => ow_audio::dsp::pcm_i16_to_f32(&samples),
                None if self.speech_router.active_route()
                    == crate::speech_router::ActiveSpeechRoute::Local =>
                {
                    recording.file_pcm()
                }
                None => ow_audio::dsp::pcm_i16_to_f32(&recording.samples_16k),
            };

            if audible(&pcm_f32) {
                let job = SpeechJob {
                    lane: SpeechLane::Dictation,
                    pcm_16k: pcm_f32,
                    options: options.clone(),
                    coalesce_key: None,
                    progress_cb: None,
                };
                let heard = if in_meeting {
                    self.speech_router
                        .transcribe(&job.pcm_16k, &job.options, None)
                } else {
                    self.speech_scheduler.submit(job).wait()
                };
                let heard = heard.or_else(|err| {
                    let Some(remote) = active.remote.as_ref().filter(|_| plain) else {
                        return Err(err);
                    };
                    remote
                        .recover_refused_dictation(
                            err,
                            &options,
                            || ow_audio::dsp::pcm_i16_to_f32(&recording.samples_16k),
                            retry_notice,
                        )
                        .inspect(|_| recovered = true)
                });
                match heard {
                    Ok(transcript) => transcript.text.trim().to_owned(),
                    Err(err) => {
                        drop(lease);
                        return self.fail_dictation(finish, err);
                    }
                }
            } else {
                String::new()
            }
        };

        let transcription_ms = decoding_started.elapsed().as_millis() as u64;
        let remote_timing =
            remote_mark.map(|mark| self.speech_router.remote_backend().timing_since(mark));
        if raw_text.is_empty()
            && window_preview
            && let Some(lease) = &lease
        {
            let mut options = self
                .active_preview_options
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            options.cancel = lease.cancel_token().linked(&finish.speech);
            if let Some(text) = self.speech_scheduler.finish_empty_preview(
                &self.streaming_preview,
                active.job_id.as_str(),
                &options,
            ) {
                preview_outcome.text_so_far = text;
            }
        }
        if let Some(lease) = lease {
            lease.settle();
            lease.release();
        }

        cancel.check()?;
        if raw_text.is_empty() {
            self.diagnostics
                .record(&[("stop_to_result_s", processing_at.elapsed().as_secs_f64())]);
            self.settle_dictation(finish)?;
            // Enforce `a04-refused-preview-no-fallback`: ONLY fall back to preview text when this
            // recording actually owned its live preview session!
            let fallback_preview = preview_outcome
                .owned_preview
                .then_some(preview_outcome.text_so_far.trim())
                .filter(|t| !t.is_empty());
            self.publish_event(
                AppEvent::TranscriptionFailed {
                    job_id: active.job_id.clone(),
                    error: ow_core::events::TranscriptionFailureKind::NoSpeech,
                    message: None,
                },
                None,
            );
            if let Some(text) = fallback_preview {
                // Deliberately separate from live revisions and saved results.
                self.event_emitter
                    .emit("dictation:unsaved-preview", json!({ "text": text }));
            }
            let notice = if fallback_preview.is_some() {
                "No speech detected — showing the live preview (not saved)"
            } else {
                "No speech detected"
            };
            self.emit_overlay(json!({"state":"MomentNotice", "noticeText":notice}));
            self.delete_history_entry(&pending.id)?;

            return Ok(StopDictationResponse {
                state: DictationState::Idle,
                entry: None,
            });
        }

        // 3b. The user's before-cleanup filters, then Route by voice, then filters that programs
        // leased. Leased ones cannot steer where words go, or see words for an action that takes
        // none from programs.
        let prefs = self.core_settings_snapshot().paste;
        if !prefs.app_context_enabled {
            active.focus = None;
        } else if let Some(snapshot) = read.and_then(|pending| pending.finish())
            && allows_nearby_text(&snapshot, &prefs)
            && let Some(focus) = active.focus.as_mut()
        {
            focus.caret_context = snapshot.caret_context;
        }
        cancel.check()?;
        let mut spoken = raw_text.clone();
        let mut program_words = false;
        let mut handled_by_filter = false;
        let mut target = active.target_action_id.as_ref().and_then(|id| {
            self.list_automation_actions()
                .into_iter()
                .find(|a| a.id == *id && a.enabled)
        });
        if active.target_action_id.is_some() && target.is_none() {
            self.settle_dictation(finish)?;
            self.delete_history_entry(&pending.id)?;
            self.emit_overlay_moment("MomentCanceled", Some("That action is unavailable."), None);
            return Ok(StopDictationResponse {
                state: DictationState::Idle,
                entry: None,
            });
        }
        if !active.command_mode {
            let context = self.filter_context(&active, target.as_ref(), &language);
            match self.filter_words(
                FilterStage::BeforeCleanup,
                &spoken,
                context,
                FilterSet::Saved,
            ) {
                Filtered::Words { text, .. } => spoken = text,
                Filtered::Handled => handled_by_filter = true,
            }
            cancel.check()?;
            if active.route_by_voice && !handled_by_filter {
                // Words that no action claims are pasted as a normal dictation.
                let routed = self.resolve_routed_action(&active.job_id, &spoken);
                cancel.check()?;
                match routed {
                    RoutedDictation::Action(item, payload) => {
                        target = Some(*item);
                        if !payload.trim().is_empty() {
                            spoken = payload;
                        }
                    }
                    RoutedDictation::Paste => {}
                    RoutedDictation::Canceled => {
                        self.settle_dictation(finish)?;
                        self.emit_overlay_moment("MomentCanceled", Some("Action canceled."), None);
                        self.delete_history_entry(&pending.id)?;
                        return Ok(StopDictationResponse {
                            state: DictationState::Idle,
                            entry: None,
                        });
                    }
                    RoutedDictation::Unavailable(message) => {
                        self.emit_ui_event("toast", json!({"message": message, "tone": "warning"}));
                    }
                }
            }
            let leased_allowed = target
                .as_ref()
                .is_none_or(|item| self.takes_program_words(item));
            if leased_allowed && !handled_by_filter {
                let context = self.filter_context(&active, target.as_ref(), &language);
                match self.filter_words(
                    FilterStage::BeforeCleanup,
                    &spoken,
                    context,
                    FilterSet::Leased,
                ) {
                    Filtered::Words { text, by_program } => {
                        spoken = text;
                        program_words = by_program;
                    }
                    Filtered::Handled => handled_by_filter = true,
                }
            }
        }

        cancel.check()?;
        // Route first so a spoken alias gets the same preparation as the action shortcut.
        use ow_automation::actions::ActionShaping;
        let action = target.as_ref().map(AutomationActionItem::to_action);
        let shaping = action.as_ref().map(|a| &a.shaping);
        // A default can be switched off while recording or transcribing.
        // Never turn a plain recording into a cleanup request retroactively.
        let cleanup_enabled = self.standard_cleanup_enabled();
        active.profile = active
            .profile
            .take()
            .filter(|profile| profile.enabled(cleanup_enabled));
        let named = match shaping {
            Some(ActionShaping::Profile(id)) => find_cleanup_profile(&self.settings_json(), id),
            _ => None,
        };
        let profile = named
            .as_ref()
            .or_else(|| active.profile.as_ref().and_then(RecordingProfile::named));
        let cleanup_enabled = !handled_by_filter
            && match shaping {
                Some(ActionShaping::Raw) => false,
                Some(ActionShaping::Profile(_)) => profile.is_some(),
                None if !active.command_mode
                    && !active.route_by_voice
                    && active.target_action_id.is_none() =>
                {
                    active.profile.is_some()
                }
                _ => cleanup_enabled || profile.is_some(),
            };
        // Explicit selection sharing is independent from nearby text. Keep the selection
        // out of cleanup prompts and request it only after the destination is known.
        let selected = active
            .focus
            .as_ref()
            .filter(|_| {
                !handled_by_filter
                    && prefs.app_context_enabled
                    && action.as_ref().is_some_and(|a| {
                        a.kind == ow_automation::actions::ActionKind::InstalledAgent
                            && a.param_bool("include_selection")
                    })
            })
            .and_then(|focus| {
                self.context_capture
                    .request(Arc::clone(&self.focus_context), focus, &prefs, true)
            });

        // 4. Transition Transcribing -> CleaningUp: Command Mode or dictionary/snippets + AI cleanup
        self.transition_dictation(DictationState::CleaningUp);
        let mut rich_delivery = None;
        let mut before_ai = None;
        let mut cleanup_ms = None;
        let (final_text, was_cleaned) = if active.command_mode {
            self.emit_overlay(json!({"state":"CleaningUp", "cleaningLabel":"Rewriting..."}));
            let rewrite = self.run_command_mode_rewrite(&raw_text, finish.cleanup.clone());
            cancel.check()?;
            match rewrite {
                Ok(rewritten) => (rewritten, true),
                Err(reason) => {
                    self.settle_dictation(finish)?;
                    // `A04-48/49`: on Command Mode refusal/error, abort and discard instruction
                    // audio WITHOUT falling back to auto-paste or saving instruction to history.
                    warn!("Command Mode rewrite refused/failed: {reason}");
                    {
                        let mut recorder = self
                            .recorder
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let _ = recorder.discard_journal();
                    }
                    if let Some(ref wav) = recording.wav_path {
                        let _ = std::fs::remove_file(wav);
                    }
                    let _ = self.delete_history_entry(&pending.id);
                    self.emit_ui_event(
                        "toast",
                        json!({
                            "message": reason,
                            "tone": "warning",
                        }),
                    );
                    self.emit_overlay_moment("Error", None, Some(&reason));
                    return Ok(StopDictationResponse {
                        state: DictationState::Idle,
                        entry: None,
                    });
                }
            }
        } else if handled_by_filter {
            (spoken.clone(), false)
        } else {
            let prepared = self.prepare_personalized_text(
                &spoken,
                Some(LiveSnippets {
                    focus: active.focus.as_ref(),
                    personal_dictation: active.target_action_id.is_none()
                        && !active.route_by_voice
                        && target.is_none()
                        && !program_words
                        && spoken == raw_text,
                }),
            )?;
            cancel.check()?;
            let cleaned = if cleanup_enabled {
                let started = Instant::now();
                let cleaned = self.try_ai_transcript_cleanup(
                    &prepared,
                    cleanup_level,
                    active.focus.as_ref(),
                    profile,
                    CleanupJob::Dictation(finish.cleanup.clone()),
                );
                cleanup_ms = Some(started.elapsed().as_millis() as u64);
                cleaned
            } else {
                None
            };
            let by_ai = cleaned.is_some();
            let local = prepared.local();
            if cleaned.as_ref().is_some_and(|res| res.plain != local.plain) {
                before_ai = Some(local.plain.clone());
            }
            let output = cleaned.unwrap_or(local);
            if !output.html.is_empty() {
                rich_delivery = Some((output.plain.clone(), output.html));
            }
            let changed = by_ai || output.plain != spoken;
            (output.plain, changed)
        };

        cancel.check()?;
        // 4b. The user's after-cleanup filters, then the action the words are for, if any.
        let mut final_text = final_text;
        if !handled_by_filter && let Some(ActionShaping::Transform(id)) = shaping {
            self.emit_overlay(json!({"state":"CleaningUp", "cleaningLabel":"Rewriting..."}));
            let transformed = self.transform_cancelable(id, &final_text, finish.cleanup.clone());
            cancel.check()?;
            match transformed {
                Ok(text) if !text.trim().is_empty() => final_text = text,
                _ => self.emit_ui_event("toast", json!({"message":"The transform was unavailable. Review the original words before sending.", "tone":"warning"})),
            }
        }
        if !active.command_mode && !handled_by_filter {
            let leased_too = target
                .as_ref()
                .is_none_or(|item| self.takes_program_words(item));
            let set = if leased_too {
                FilterSet::All
            } else {
                FilterSet::Saved
            };
            let context = self.filter_context(&active, target.as_ref(), &language);
            match self.filter_words(FilterStage::AfterCleanup, &final_text, context, set) {
                Filtered::Words { text, by_program } => {
                    final_text = text;
                    program_words |= by_program;
                }
                Filtered::Handled => handled_by_filter = true,
            }
        }
        let result_at = Instant::now();
        self.diagnostics.record(&[(
            "stop_to_result_s",
            (result_at - processing_at).as_secs_f64(),
        )]);
        finish.speech.token().check()?;
        let mut delivered_by_action = false;
        if !handled_by_filter && let Some(action) = action {
            let action_name = action.name.clone();
            let act_ctx = ow_automation::actions::runtime::ActionExecutionContext {
                job_id: active.job_id.clone(),
                source: JobSource::Ui,
                text: final_text.clone(),
                selection: selected
                    .and_then(|p| p.finish())
                    .and_then(|s| s.selected_text),
                app: None,
                program_words,
            };
            let settings_snap = self.core_settings_snapshot();
            let runtime = Arc::clone(&self.action_runtime);
            let sink = self.reply_sink(active.paste_target.clone());
            let run = finish.action.clone();
            let outcome = run_future_sync(async move {
                runtime
                    .execute_controlled(&action, &act_ctx, &settings_snap, Some(&sink), &run)
                    .await
            });
            self.settle_dictation(finish)?;
            if let Some(outcome) = outcome {
                if outcome.stopped {
                    self.emit_overlay_moment("MomentCanceled", Some("Action canceled."), None);
                    self.delete_history_entry(&pending.id)?;
                    return Ok(StopDictationResponse {
                        state: DictationState::Idle,
                        entry: None,
                    });
                }
                self.emit_ui_event(
                    "toast",
                    json!({
                        "message": if outcome.copied_fallback {
                            format!("{} — copied instead",outcome.message)
                        } else if outcome.message.is_empty() {
                            format!("Ran action \"{action_name}\".")
                        } else {
                            outcome.message
                        },
                        "tone": if outcome.ok { "success" } else { "warning" },
                    }),
                );
            }
            // A failed runtime must never fall through to pasting the action's input.
            delivered_by_action = true;
        } else {
            self.settle_dictation(finish)?;
        }

        // A post-cleanup filter may have changed the text. Never paste stale HTML.
        let html = rich_delivery
            .as_ref()
            .filter(|(plain, _)| plain == &final_text)
            .map(|(_, html)| html.as_str());
        // The recording already has a recoverable row. Dispatch before the
        // final database writes and save the text even if delivery fails.
        self.transition_dictation(DictationState::Pasting);
        let delivery = if handled_by_filter {
            self.emit_overlay_moment("MomentNotice", Some(FILTER_HANDLED_MESSAGE), None);
            Ok(())
        } else if delivered_by_action {
            Ok(())
        } else if recovered {
            self.emit_overlay_moment(
                "MomentNotice",
                Some("Transcript recovered. Ready to copy."),
                None,
            );
            Ok(())
        } else if auto_paste_enabled {
            self.paste_dictation(
                &mut active,
                &final_text,
                html,
                before_ai,
                finish.requested_at,
                result_at,
            )
        } else if copy_to_clipboard {
            let result = self
                .auto_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clipboard()
                .port()
                .write_rich_text(&final_text, html, None)
                .map_err(ControllerError::Delivery);
            if result.is_ok() {
                self.emit_overlay_moment("MomentCopied", Some("Copied!"), None);
            }
            result
        } else {
            Ok(())
        };

        // 5. Commit the result and update usage.
        let duration_ms = if recording.duration_secs > 0.0 {
            (recording.duration_secs * 1000.0).round() as i64
        } else {
            (Utc::now() - active.started_at).num_milliseconds().max(0)
        };
        let app_name = active
            .focus
            .as_ref()
            .map(|f| f.app_name.clone())
            .filter(|s| !s.is_empty());
        let window_title = active
            .focus
            .as_ref()
            .map(|f| f.window_title.clone())
            .filter(|s| !s.is_empty());

        let source_name = match &active.profile {
            _ if active.command_mode => "Command Mode".to_owned(),
            Some(RecordingProfile::Named(p)) => format!("Quick Record · {}", p.name),
            _ => "Quick Record".to_owned(),
        };
        let saved = self.history_repo.update(
            &pending.id,
            HistoryUpdate {
                metadata_json: Some(Some(json!({ "source_name": source_name }).to_string())),
                raw_text: Some(raw_text.clone()),
                cleaned_text: Some(
                    (was_cleaned || cleanup_enabled || final_text != raw_text)
                        .then(|| final_text.clone()),
                ),
                source: Some(
                    if active.command_mode {
                        "command"
                    } else {
                        "dictation"
                    }
                    .to_owned(),
                ),
                duration_ms: Some(Some(duration_ms)),
                engine: Some(Some(self.speech_scheduler.runtime_info().backend_id)),
                model: Some(Some(model_id)),
                language: Some(Some(language.clone())),
                app_name: Some(app_name),
                window_title: Some(window_title),
                ..Default::default()
            },
        )?;

        self.recent_dictation.saved(&saved);
        let mut stat_input = StatRecordInput::from_history_entry(&saved);
        if cleanup_enabled {
            stat_input.cleanup_level = Some(cleanup_level_str(cleanup_level).to_owned());
        }
        if let Err(err) = self.stats_repo.record(stat_input) {
            warn!("Cannot update usage statistics: {err}");
        }

        // 6. Publish replayable event tagged with history entry ID so delete can scrub it
        let completed_event = AppEvent::TranscriptionCompleted {
            job_id: active.job_id.clone(),
            mode: if target.is_some() {
                "action"
            } else {
                "dictation"
            }
            .to_owned(),
            routed: active.route_by_voice && target.is_some(),
            action_id: target.map(|item| item.id),
            source: JobSource::Ui,
            text: final_text.clone(),
            raw_text: Some(raw_text),
            language,
            app: active.focus.as_ref().map(|f| EventAppInfo {
                id: f.app_id.clone(),
                name: f.app_name.clone(),
                category: format!("{:?}", f.category).to_ascii_lowercase(),
            }),
            cleanup: cleanup_enabled.then(|| EventCleanupInfo {
                provider: self
                    .settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .ai
                    .transcript_cleanup_provider
                    .clone(),
                model: self
                    .settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .ai
                    .transcript_cleanup_model
                    .clone(),
                level: cleanup_level_str(cleanup_level).to_owned(),
            }),
            audio_s: Some(recording.duration_secs),
        };
        self.publish_event(completed_event, Some(vec![saved.id.clone()]));
        self.publish_event(
            AppEvent::HistorySaved {
                job_id: active.job_id,
                record_id: saved.id.clone(),
                kind: "transcription".to_owned(),
            },
            Some(vec![saved.id.clone()]),
        );

        let mut ui_entry = self.history_to_ui(saved);
        let millis = |seconds: f64| (seconds * 1000.0).round() as u64;
        ui_entry.dictation_stats = Some(UiDictationStats {
            profile: active.profile.as_ref().map(UiRecordingProfile::from),
            transcription_ms,
            cleanup_ms,
            file_size_bytes: wav.metadata().ok().map(|metadata| metadata.len()),
            remote_host: remote_timing.as_ref().map(|t| t.host.clone()),
            network_ms: remote_timing.as_ref().and_then(|t| t.network_s).map(millis),
            host_ms: remote_timing.as_ref().and_then(|t| t.host_s).map(millis),
            requests: remote_timing.as_ref().map_or(0, |t| t.requests),
        });
        let entry_val = serde_json::to_value(&ui_entry).unwrap_or(Value::Null);
        self.event_emitter
            .emit("openwhisper://history-added", entry_val);
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "created", "entryId": ui_entry.id }),
        );

        delivery?;
        Ok(StopDictationResponse {
            state: DictationState::Idle,
            entry: Some(ui_entry),
        })
    }

    pub fn cancel_dictation(&self) -> ControllerResult<DictationState> {
        self.hotkey_runtime.notify_recording_ended();
        self.cancel_capture()
    }

    /// Say what the recording just did, if the user wants to hear it. Silent during a meeting,
    /// which records this computer's sound.
    fn play_cue(&self, cue: Cue) {
        if !self.core_settings_snapshot().audio.recording_sounds || self.meeting_engine.is_active()
        {
            return;
        }
        let cues = Arc::clone(&self.cues);
        std::thread::spawn(move || cues.play(cue));
    }

    // The hold state machine already owns its lock when a short press is discarded.
    pub(crate) fn cancel_capture(&self) -> ControllerResult<DictationState> {
        let started = Instant::now();
        let active = {
            let mut slot = self
                .active_dictation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(finish) = &slot.finishing {
                if !finish.speech.is_canceled() && finish.action.cancel() {
                    let finish = finish.clone();
                    let _ = finish.cancel_started.set(started);
                    finish.speech.cancel();
                    finish.cleanup.cancel();
                    if let Some(capture) = &finish.post_roll {
                        capture.cancel();
                    }
                    drop(slot);
                    self.announce_dictation_cancel(&finish);
                }
                return Ok(self.get_dictation_state());
            }
            let Some(active) = slot.recording.take() else {
                return Ok(self.get_dictation_state());
            };
            active
        };
        *self
            .active_recording_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        {
            let mut recorder = self
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = recorder.cancel();
        }
        drop(active.private_mic);
        self.play_cue(Cue::Cancel);

        self.streaming_preview
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release_recording(active.job_id.as_str());
        self.speech_scheduler
            .cancel_lane(SpeechLane::StreamingPreview);
        self.publish_event(
            AppEvent::RecordingCanceled {
                job_id: active.job_id,
            },
            None,
        );

        drop(active.remote);
        self.emit_overlay_moment("MomentCanceled", None, None);
        self.finish_dictation_idle();
        self.diagnostics
            .record(&[("cancel_s", started.elapsed().as_secs_f64())]);
        Ok(DictationState::Idle)
    }

    /// Schedule only after a successful paste into a field with a known caret.
    fn schedule_correction_check(
        &self,
        target: &FocusSnapshot,
        pasted: String,
        before_ai: Option<String>,
    ) {
        if !self
            .core_settings_snapshot()
            .personalize
            .dictionary_learn_enabled
            || pasted.trim().is_empty()
        {
            return;
        }
        let settings = Arc::downgrade(&self.settings);
        let tracker = Arc::downgrade(&self.corrections);
        let port = Arc::downgrade(&self.focus_context);
        let capture = self.context_capture.clone();
        let target = identity_only(target.clone());
        let repo = self.personalize_repo.dictionary();
        let emitter = Arc::clone(&self.event_emitter);
        crate::hotkeys_runtime::spawn_async(async move {
            tokio::time::sleep(std::time::Duration::from_secs_f64(ai_dict::LEARN_DELAY_S)).await;
            let allowed = || {
                let settings = settings.upgrade()?;
                let s = settings.read().ok()?;
                (s.personalize.dictionary_learn_enabled && allows_nearby_text(&target, &s.paste))
                    .then(|| s.paste.clone())
            };
            let (Some(prefs), Some(port), Some(tracker)) =
                (allowed(), port.upgrade(), tracker.upgrade())
            else {
                return;
            };
            let Some(read) = capture.request(port, &target, &prefs, true) else {
                return;
            };
            let Ok(Some(reread)) = tokio::task::spawn_blocking(move || read.finish()).await else {
                return;
            };
            let Some(context) = TextContext::from_snapshot(&reread).filter(|c| c.caret_known)
            else {
                return;
            };
            if allowed().is_none() {
                return;
            }
            let field = [context.before, context.selected, context.after].concat();
            let found = tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .observe(&pasted, &field, before_ai.as_deref());
            if let Some((word, protected)) = found {
                let saved =
                    tokio::task::spawn_blocking(move || repo.learn_spelling(&word, protected))
                        .await;
                if let Ok(Ok(Some(term))) = saved {
                    emitter.emit("toast", json!({"tone":"info", "message":format!("Learned “{}” from your correction.", term.replacement)}));
                }
            }
        });
    }

    pub(crate) fn prepare_personalized_text(
        &self,
        spoken: &str,
        live: Option<LiveSnippets<'_>>,
    ) -> ControllerResult<ai_snippets::PreparedText> {
        let terms = self.dictionary_terms()?;
        let enabled = live.is_some()
            && self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .personalize
                .snippets_enabled;
        let mut clipboard_ids = std::collections::HashSet::new();
        let snippets = if enabled {
            let items = self.personalize_repo.snippets().list(true)?;
            let allowed = self
                .snippet_clipboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            items
                .into_iter()
                .map(|s| {
                    if allowed.get(&s.id) == Some(&s.updated_at.timestamp_millis()) {
                        clipboard_ids.insert(s.id.clone());
                    }
                    CoreSnippetEntry {
                        id: s.id,
                        trigger: s.trigger,
                        text: s.expansion,
                        formatted: s.formatted,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let rules = self
            .personalize_repo
            .cleanup_rules()
            .list(true)?
            .into_iter()
            .filter_map(|r| r.pattern.zip(r.replacement));
        let mut prepared = ai_snippets::PreparedText::new(spoken, terms, snippets, rules);
        if let Some(live) = live {
            prepared.bind_variables(
                || {
                    let now = chrono::Local::now();
                    let mut values = HashMap::from([
                        ("date".into(), now.date_naive().to_string()),
                        ("time".into(), now.format("%H:%M").to_string()),
                        ("datetime".into(), now.format("%Y-%m-%d %H:%M").to_string()),
                        ("weekday".into(), now.format("%A").to_string()),
                        (
                            "tomorrow".into(),
                            (now.date_naive() + chrono::Days::new(1)).to_string(),
                        ),
                    ]);
                    if let Some(app) = live.focus.filter(|f| !f.is_self) {
                        let name = app.site_hint.as_deref().unwrap_or(&app.app_name);
                        if !name.is_empty() {
                            values.insert("app_name".into(), name.to_owned());
                        }
                    }
                    values
                },
                clipboard_ids,
                || {
                    if !live.personal_dictation {
                        return None;
                    }
                    self.clipboard.read_text().ok().flatten()
                },
            );
        }
        Ok(prepared)
    }

    /// Build a configured [`TranscriptCleanupClient`] when an LLM client and provider key (or
    /// local server profile) are available; returns `None` to fall back gracefully to local rules.
    fn build_cleanup_client(&self) -> Option<TranscriptCleanupClient> {
        self.cleanup_client_from(&self.core_settings_snapshot())
    }

    /// The model `settings` choose for AI cleanup, with its key.
    pub(crate) fn cleanup_client_from(
        &self,
        settings: &AppSettings,
    ) -> Option<TranscriptCleanupClient> {
        let llm = self.llm_client.as_ref()?.clone();
        let provider_id = settings.ai.transcript_cleanup_provider.trim().to_owned();
        if provider_id.is_empty() {
            return None;
        }
        let settings_val = serde_json::to_value(settings).unwrap_or(Value::Null);
        let profile = llm_profiles::get_profile(Some(&provider_id), &settings_val)
            .or_else(|| llm_profiles::builtin_profile(&provider_id))?;

        let api_key = if profile.requires_api_key() {
            self.resolve_provider_api_key(&profile.id, Some(&profile.api_key_env))?
        } else {
            llm_profiles::AUTH_FREE_API_KEY.to_owned()
        };

        let model = if !settings.ai.transcript_cleanup_model.trim().is_empty() {
            settings.ai.transcript_cleanup_model.clone()
        } else {
            llm_profiles::default_model_for_profile(&profile).to_owned()
        };

        Some(TranscriptCleanupClient::new(
            llm,
            profile,
            model,
            api_key,
            settings.ai.transcript_cleanup_reasoning,
        ))
    }

    /// Resolve a provider's API key from the OS credential store first, then environment variables.
    pub(crate) fn resolve_provider_api_key(
        &self,
        provider: &str,
        env_var: Option<&str>,
    ) -> Option<String> {
        resolve_provider_api_key_from_store(self.credential_store.as_ref(), provider, env_var)
    }

    /// What runs the user's installed coding agents.
    pub(crate) fn agent_runner(&self) -> Arc<dyn InstalledAgentRunner> {
        self.installed_agent_runner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| Arc::new(CliAgentRunner::new(Arc::new(default_agent_discovery()))))
    }

    pub(crate) fn try_ai_transcript_cleanup(
        &self,
        prepared: &ai_snippets::PreparedText,
        level: CleanupLevel,
        focus: Option<&FocusSnapshot>,
        profile: Option<&CleanupProfile>,
        job: CleanupJob<'_>,
    ) -> Option<ai_snippets::SnippetExpansion> {
        let live_dictation = matches!(job, CleanupJob::Dictation(_));
        let settings = match &job {
            CleanupJob::Restyle(snapshot) => (*snapshot).clone(),
            _ => self.core_settings_snapshot(),
        };
        let (cancel, upload_cancel, context) = match job {
            CleanupJob::Dictation(cancel) => (cancel, None, None),
            CleanupJob::Restyle(_) => (AiCancelToken::new(), None, None),
            CleanupJob::Upload { cancel, context } => {
                (AiCancelToken::new(), Some(cancel.clone()), context)
            }
        };
        if prepared.plan.whole.is_some() {
            return None;
        }
        let settings_val = serde_json::to_value(&settings).unwrap_or(Value::Null);
        let mut system_prompt = if let Some(profile) = profile {
            // Learned rules are added below, never for an installed agent (`a04-agent-cleanup-scope`).
            compose_profile_prompt(profile, &[])
        } else {
            let eff = match level {
                CleanupLevel::Light => ai_prompts::EffectiveCleanupLevel::Light,
                CleanupLevel::Medium => ai_prompts::EffectiveCleanupLevel::Medium,
                CleanupLevel::High => ai_prompts::EffectiveCleanupLevel::High,
            };
            ai_prompts::base_prompt(&settings_val, eff)
        };

        // Installed CLI agent cleanup path (`a04-agent-cleanup-scope`, `a13-cleanup-agent-apply-and-consent`).
        // MUST branch BEFORE appending focus/caret/selection, DB app_styles, dictionary, or cleanup rules!
        if cleanup_is_an_agent(&settings) {
            if !live_dictation {
                return None;
            }
            let agent_id = approved_cleanup_agent(&settings)?;
            let model = settings.ai.transcript_cleanup_model.clone();
            let plan = prepared.agent_plan();
            if plan.whole.is_some() {
                return None;
            }
            let user_text = plan.text.clone();
            let guard = ai_snippets::prompt_guard(&plan);
            if !guard.is_empty() {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&guard);
            }
            let runner = self.agent_runner();
            self.emit_overlay(json!({"state":"CleaningUp"}));
            let res = run_future_sync(async move {
                runner
                    .run_pass(PassRequest {
                        agent_id,
                        system_prompt,
                        user_prompt: user_text,
                        model,
                        effort: String::new(),
                        timeout_s: 30.0,
                        cancel,
                        tools: Vec::new(),
                    })
                    .await
            })?;
            return if res.ok {
                prepared.finish(&res.text, Some(&plan))
            } else {
                None
            };
        }

        // Built-in LLM cleanup path: apply per-app writing style guidance (settings + DB app_styles),
        // focus/caret context, and enabled DB cleanup_rules instructions.
        if let Some(f) = focus.filter(|f| settings.paste.app_context_enabled && !f.is_self) {
            let ai_focus = AiFocusSnapshot {
                identity: Some(FocusIdentity {
                    app_id: f.app_id.clone(),
                    app_name: f.app_name.clone(),
                    window_title: (!f.window_title.is_empty()).then_some(f.window_title.clone()),
                    is_self: f.is_self,
                }),
                text_before: f
                    .caret_context
                    .as_ref()
                    .and_then(|c| c.before_caret.clone()),
                text_after: f.caret_context.as_ref().and_then(|c| c.after_caret.clone()),
                selected_text: f.selected_text.clone(),
                is_password_field: f
                    .caret_context
                    .as_ref()
                    .is_some_and(|c| c.is_password_field),
                is_excluded_app: !allows_nearby_text(f, &settings.paste),
            };

            // 1. Check persisted DB `app_styles` first (unifies Personalize CRUD with live cleanup).
            // A profile sets the format itself, so no app style is added to it.
            let mut db_style_applied =
                profile.is_some() || !settings.personalize.app_styles_enabled;
            if !db_style_applied
                && let Ok(db_styles) = self.personalize_repo.app_styles().list(true)
            {
                let app_name_l = f.app_name.to_ascii_lowercase();
                let app_id_l = f.app_id.to_ascii_lowercase();
                let title_l = f.window_title.to_ascii_lowercase();
                if let Some(matched) = db_styles.into_iter().find(|rule| {
                    let pat = rule.app_pattern.trim().to_ascii_lowercase();
                    !pat.is_empty()
                        && (app_name_l.contains(&pat)
                            || app_id_l.contains(&pat)
                            || title_l.contains(&pat))
                }) {
                    let mut block = format!(
                        "Writing style for {} ({}, tone: {}):",
                        matched.app_pattern, matched.category, matched.tone
                    );
                    if let Some(instr) = matched
                        .custom_prompt
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        block.push(' ');
                        block.push_str(instr);
                    }
                    system_prompt.push_str("\n\n");
                    system_prompt.push_str(&block);
                    db_style_applied = true;
                }
            }

            if !db_style_applied {
                let style = ai_styles::style_for(Some(&ai_focus), &settings_val);
                let guidance = ai_styles::prompt_block(style.as_ref());
                if !guidance.trim().is_empty() {
                    system_prompt.push_str("\n\n");
                    system_prompt.push_str(&guidance);
                }
            }

            let focus_ctx = if allows_nearby_text(f, &settings.paste) {
                ow_platform::focus::prompt_block_for_snapshot(Some(f))
            } else {
                String::new()
            };
            if !focus_ctx.trim().is_empty() {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&focus_ctx);
            }
        }

        for instructions in [
            ai_dict::prompt_block(&prepared.terms),
            ai_snippets::prompt_guard(&prepared.plan),
        ] {
            if !instructions.is_empty() {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&instructions);
            }
        }

        // Append enabled DB `cleanup_rules` instructions to the built-in LLM system prompt.
        if profile.is_none_or(|p| p.use_learned_rules)
            && let Ok(db_rules) = self.personalize_repo.cleanup_rules().list(true)
        {
            let instructions: Vec<String> = db_rules
                .into_iter()
                .filter_map(|r| {
                    let instr = r.instruction?.trim().to_owned();
                    (!instr.is_empty()).then(|| format!("- {}: {}", r.name, instr))
                })
                .collect();
            if !instructions.is_empty() {
                system_prompt.push_str("\n\nAdditional cleanup rules:\n");
                system_prompt.push_str(&instructions.join("\n"));
                if profile.is_some() {
                    system_prompt.push_str(
                        "\nIf a rule conflicts with the formatting instructions, follow the \
                         formatting instructions.",
                    );
                }
            }
        }

        if let Some(context) = context {
            system_prompt = ow_engine::batch::compose_batch_cleanup_prompt(&system_prompt, context);
        }
        let cleaner = self.cleanup_client_from(&settings)?;
        if live_dictation {
            self.emit_overlay(json!({"state":"CleaningUp"}));
        }
        let text_owned = prepared.plan.text.clone();
        let res = run_future_sync(async move {
            let timeout = upload_cancel.as_ref().map(|_| 120.);
            let cleanup = cleaner.cleanup(&text_owned, &system_prompt, timeout, None, &cancel);
            if let Some(token) = upload_cancel {
                tokio::select! {
                    response = cleanup => Some(response),
                    () = async {
                        while !token.is_canceled() {
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        }
                    } => { cancel.cancel(); None }
                }
            } else {
                Some(cleanup.await)
            }
        })??;
        if let Some(err) = res.error {
            warn!("AI transcript cleanup failed (falling back to local text): {err}");
            return None;
        }
        prepared.finish(&res.text, None)
    }

    fn run_command_mode_rewrite(
        &self,
        spoken_instruction: &str,
        cancel: AiCancelToken,
    ) -> Result<String, String> {
        let pipeline = self.command_pipeline();
        let settings_val = self.command_settings();
        let instruction_owned = spoken_instruction.to_owned();

        let res = run_future_sync(async move {
            pipeline
                .run_command_mode(&instruction_owned, &settings_val, &cancel)
                .await
        })
        .ok_or_else(|| "Async runtime unavailable for Command Mode.".to_owned())?;

        res.map(|r| r.text).map_err(|err| err.to_string())
    }

    fn emit_overlay_moment(
        &self,
        state: &str,
        notice_text: Option<&str>,
        error_message: Option<&str>,
    ) {
        let mut payload = json!({"state":state});
        if let Some(obj) = payload.as_object_mut() {
            if let Some(notice) = notice_text {
                obj.insert("noticeText".to_owned(), json!(notice));
            }
            if let Some(err) = error_message {
                obj.insert("errorMessage".to_owned(), json!(err));
            }
        }
        self.emit_overlay(payload);
    }

    /// Ask the Fast judgments model which enabled action the words are for.
    fn filter_context(
        &self,
        active: &ActiveDictation,
        target: Option<&AutomationActionItem>,
        language: &str,
    ) -> FilterContext {
        FilterContext {
            job_id: active.job_id.as_str().to_owned(),
            mode: if target.is_some() {
                "action"
            } else {
                "dictation"
            }
            .to_owned(),
            action_id: target.map(|item| item.id.clone()),
            language: Some(language.to_owned()),
            app: active.focus.as_ref().map(|f| EventAppInfo {
                id: f.app_id.clone(),
                name: f.app_name.clone(),
                category: format!("{:?}", f.category).to_ascii_lowercase(),
            }),
        }
    }

    fn takes_program_words(&self, item: &AutomationActionItem) -> bool {
        ow_automation::actions::runtime::program_words_allowed(
            &item.to_action(),
            &self.core_settings_snapshot(),
        )
    }

    fn resolve_routed_action(&self, job_id: &JobId, spoken: &str) -> RoutedDictation {
        use ow_automation::actions::routing::{
            ROUTE_TIMEOUT_SECS, RouteTrigger, RoutingFailure, TEXT_MODEL_ROUTE_TIMEOUT_SECS,
            VoiceRouter,
        };
        let items: Vec<AutomationActionItem> = self
            .list_automation_actions()
            .into_iter()
            .filter(|a| a.enabled)
            .collect();
        if items.is_empty() {
            return RoutedDictation::Unavailable(
                "Route by voice has no actions turned on. Your words were pasted.".to_owned(),
            );
        }
        let core = self.core_settings_snapshot();
        if !core.automation.voice_routing_enabled {
            return RoutedDictation::Unavailable(
                "Route by voice is off. Turn it on in Settings > Actions. Your words were pasted."
                    .to_owned(),
            );
        }
        let route =
            ow_ai::judge::route_from_settings(&serde_json::to_value(&core).unwrap_or(Value::Null));
        let injected = self
            .voice_route_judge
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(judge) = injected.or_else(|| self.build_fast_judge(&core)) else {
            return RoutedDictation::Unavailable(
                "Set up Fast judgments to use Route by voice. Your words were pasted.".to_owned(),
            );
        };
        let actions: Vec<_> = items.iter().map(AutomationActionItem::to_action).collect();
        let timeout = if route.profile.is_some() {
            TEXT_MODEL_ROUTE_TIMEOUT_SECS
        } else {
            ROUTE_TIMEOUT_SECS
        };
        let router = VoiceRouter::new(
            Arc::new(FastVoiceRouteJudge::new(judge, route.name)),
            self.desktop_consent_gate.clone(),
            self.event_bus.clone(),
        )
        .with_timeout(Duration::from_secs_f64(timeout));
        let (job_id, spoken) = (job_id.clone(), spoken.to_owned());
        let decision = run_future_sync(async move {
            router
                .decide(&job_id, &spoken, RouteTrigger::Hotkey, &actions)
                .await
        })
        .flatten();
        let Some(decision) = decision else {
            return RoutedDictation::Paste;
        };
        match decision.failure {
            Some(RoutingFailure::Timeout | RoutingFailure::Unreachable) => {
                return RoutedDictation::Unavailable(
                    "Route by voice couldn't choose an action. Your words were pasted.".to_owned(),
                );
            }
            Some(RoutingFailure::ConsentDeclined) => return RoutedDictation::Canceled,
            None => {}
        }
        decision
            .action_id
            .and_then(|id| items.into_iter().find(|a| a.id == id))
            .map_or(RoutedDictation::Paste, |item| {
                RoutedDictation::Action(Box::new(item), decision.payload)
            })
    }

    /// Build the judge chosen in Settings > Fast judgments (cloud or local).
    pub(crate) fn build_fast_judge(&self, settings: &AppSettings) -> Option<Arc<dyn FastJudge>> {
        build_fast_judge_from(
            self.llm_client.as_ref(),
            self.credential_store.as_ref(),
            &self.remote_ai,
            settings,
        )
    }

    fn transition_dictation(&self, next: DictationState) {
        let mut sm = self
            .dictation_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = sm.transition(next);
        drop(sm);
        self.emit_dictation_state(next);
    }

    fn finish_dictation_idle(&self) {
        {
            let mut sm = self
                .dictation_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sm.cancel();
        }
        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.recording = false;
                snap.transcribing = false;
            });
        }
        self.emit_dictation_state(DictationState::Idle);
        self.emit_overlay(json!({"state":"Hidden"}));
    }

    fn emit_dictation_state(&self, state: DictationState) {
        self.meeting_engine
            .set_dictating(state != DictationState::Idle);
        let state_val = serde_json::to_value(state).unwrap_or(Value::Null);
        self.event_emitter
            .emit("openwhisper://dictation-state", state_val.clone());
        let mut payload = json!({ "state": state_val });
        if state == DictationState::Recording {
            payload["profile"] = json!(self.recording_profile());
        }
        self.event_emitter.emit("dictation:state", payload);
    }

    /// Project only the overlay setting. A recording-stage change shouldn't
    /// rebuild all Settings or query the paired host for language options.
    pub(crate) fn emit_overlay(&self, mut payload: Value) {
        let look = {
            let settings = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            overlay_look(&settings).to_owned()
        };
        payload["look"] = json!(look);
        self.event_emitter.emit("overlay:state", payload);
    }

    pub(crate) fn publish_event(&self, event: AppEvent, entry_ids: Option<Vec<String>>) {
        let bus_ev = match entry_ids {
            Some(ids) => self.event_bus.publish_app_event_with_entries(event, ids),
            None => self.event_bus.publish_app_event(event),
        };
        self.event_emitter
            .emit("openwhisper://event", bus_ev.to_wire_value());
    }

    // -----------------------------------------------------------------------
    // History & Stats
    // -----------------------------------------------------------------------

    fn reference(&self, kind: RecordKind, id: &str) -> Option<String> {
        RefRepository::new(self.database.clone())
            .get(kind, id)
            .ok()
            .flatten()
    }

    fn hosted_audio(&self, origin: &host_index::RecordOrigin, kind: HostedKind) -> Option<String> {
        if kind == HostedKind::Dictation && origin.audio.is_none() {
            return None;
        }
        let key = HostedKey {
            kind,
            owner: origin.device.clone(),
            record: origin.record.clone()?,
        };
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folders = ow_remote::host_folders::HostFolders::from_settings(&self.paths, &settings);
        drop(settings);
        folders
            .indexed_audio(&key, origin.audio.as_deref())
            .map(|path| path.display().to_string())
    }

    fn history_to_ui(&self, entry: DbHistory) -> UiHistoryEntry {
        let origin = host_index::origin(entry.metadata_json.as_deref());
        let mut ui = db_history_to_ui(entry);
        if let Some(origin) = origin {
            ui.audio_path = self.hosted_audio(&origin, HostedKind::Dictation);
            ui.origin_device_id = Some(origin.device);
            ui.origin_device_name = Some(origin.name);
        } else {
            ui.reference = self.reference(RecordKind::Transcription, &ui.id);
        }
        ui
    }

    fn load_annotation_map(&self, ids: &[&str]) -> HashMap<String, String> {
        if ids.is_empty() {
            return HashMap::new();
        }
        let Ok(list) = self
            .history_repo
            .list_annotations("transcription", Some(ids))
        else {
            return HashMap::new();
        };
        list.into_iter()
            .filter_map(|ann| {
                let text = ann
                    .notes
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| ann.summary.filter(|s| !s.trim().is_empty()))?;
                Some((ann.record_id, text))
            })
            .collect()
    }

    fn load_single_annotation(&self, id: &str) -> Option<String> {
        let ann = self
            .history_repo
            .get_annotation("transcription", id)
            .ok()??;
        ann.notes
            .filter(|s| !s.trim().is_empty())
            .or_else(|| ann.summary.filter(|s| !s.trim().is_empty()))
    }

    pub fn query_history(&self, query: UiHistoryQuery) -> ControllerResult<Vec<UiHistoryEntry>> {
        let source = query.source.filter(|s| !s.trim().is_empty() && s != "all");
        let filter = HistoryFilter {
            source,
            tag: query.tag.filter(|t| !t.trim().is_empty()),
            from: None,
            to: None,
            starred: query.starred_only.filter(|&b| b),
            archived: Some(false),
            has_audio: None,
            app_name: None,
            limit: query.limit.unwrap_or(100),
            offset: query.offset.unwrap_or(0),
        };

        let search = query.search.unwrap_or_default();
        let origin = if query.local_only {
            OriginFilter::LocalOnly
        } else {
            OriginFilter::All
        };
        let entries = self
            .history_repo
            .list_matching(&filter, origin, &search)?
            .entries;
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        let mut annotations = self.load_annotation_map(&ids);
        Ok(entries
            .into_iter()
            .map(|e| {
                let ann = annotations.remove(&e.id);
                let mut ui = self.history_to_ui(e);
                ui.annotations = ann;
                ui
            })
            .collect())
    }

    pub fn get_history_entry(&self, id: &str) -> ControllerResult<Option<UiHistoryEntry>> {
        let Some(entry) = self.history_repo.get_by_origin(id, OriginFilter::All)? else {
            return Ok(None);
        };
        let mut ui = self.history_to_ui(entry);
        ui.annotations = self.load_single_annotation(id);
        Ok(Some(ui))
    }

    pub fn update_history_entry(
        &self,
        id: &str,
        patch: UiHistoryEntryPatch,
    ) -> ControllerResult<Option<UiHistoryEntry>> {
        if self.history_repo.get(id)?.is_none() {
            return Ok(None);
        }
        let updated = self.history_repo.update(
            id,
            HistoryUpdate {
                version: patch.version,
                title: patch.title.map(Some),
                tags: patch.tags,
                starred: patch.starred,
                ..HistoryUpdate::default()
            },
        )?;
        let mut ui = self.history_to_ui(updated);
        if let Some(notes) = patch.annotations {
            let _ = self.history_repo.save_annotation(
                "transcription",
                id,
                AnnotationInput {
                    summary: None,
                    notes: Some(notes.clone()),
                    tags: Vec::new(),
                    external_refs: Vec::new(),
                    author: Some("user".to_owned()),
                },
            );
            ui.annotations = Some(notes);
        } else {
            ui.annotations = self.load_single_annotation(id);
        }
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "updated", "entryId": id }),
        );
        Ok(Some(ui))
    }

    pub fn retitle_history_entry(
        &self,
        id: &str,
        title: &str,
    ) -> ControllerResult<Option<UiHistoryEntry>> {
        if self.history_repo.get(id)?.is_none() {
            return Ok(None);
        }
        let updated = self.history_repo.retitle(id, title)?;
        let mut ui = self.history_to_ui(updated);
        ui.annotations = self.load_single_annotation(id);
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "updated", "entryId": id }),
        );
        Ok(Some(ui))
    }

    pub fn annotate_history_entry(
        &self,
        id: &str,
        summary: Option<String>,
        notes: Option<String>,
        tags: Option<Vec<String>>,
    ) -> ControllerResult<Option<RecordAnnotation>> {
        if self.history_repo.get(id)?.is_none() {
            return Ok(None);
        }
        let ann = self.history_repo.save_annotation(
            "transcription",
            id,
            AnnotationInput {
                summary,
                notes,
                tags: tags.unwrap_or_default(),
                external_refs: Vec::new(),
                author: Some("user".to_owned()),
            },
        )?;
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "updated", "entryId": id }),
        );
        Ok(ann)
    }

    /// Retry a saved local clip in place. Never paste into whichever app now has focus.
    pub fn retry_recording(&self, id: &str) -> ControllerResult<UiHistoryEntry> {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;
        let entry = self
            .history_repo
            .get(id)?
            .ok_or_else(|| ControllerError::NotFound(id.to_owned()))?;
        if entry.source != "failed_recording" {
            return Err(ControllerError::InvalidInput(
                "This recording has already been transcribed.".into(),
            ));
        }
        let path =
            entry.audio_path.as_deref().map(Path::new).ok_or_else(|| {
                ControllerError::NotFound("Recording is no longer available.".into())
            })?;
        // Recordings stay where they were when a save folder changes, so check the file itself.
        let is_recording = path.symlink_metadata()?.is_file()
            && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with("recording_") && n.to_ascii_lowercase().ends_with(".wav")
            });
        if !is_recording {
            return Err(ControllerError::InvalidInput(
                "Recording is outside this profile.".into(),
            ));
        }
        let runtime = self.get_runtime_status();
        if !runtime.ready {
            return Err(ControllerError::Busy(runtime.message));
        }
        let settings = self.get_settings();
        if !catalog::is_local_backend(&settings.selected_backend) {
            return Err(ControllerError::InvalidInput(
                "Select a local model to retry saved recordings.".into(),
            ));
        }
        let lease = self
            .speech_scheduler
            .try_acquire_lease(
                SpeechLane::Dictation,
                id.to_owned(),
                ClaimGates {
                    recorder_busy: self.get_dictation_state() != DictationState::Idle,
                    host_update_active: self.backup_gate.maintenance_active(),
                    shutting_down: self.is_shutting_down(),
                    ..Default::default()
                },
            )
            .map_err(|e| ControllerError::Busy(e.to_string()))?;
        let transcript = self
            .speech_scheduler
            .submit(SpeechJob {
                lane: SpeechLane::Dictation,
                pcm_16k: ow_audio::read_wav_as_16k_mono_f32(path)?,
                options: TranscribeOptions {
                    language: Some(settings.language.clone()),
                    phrases: self.recognition_phrases(),
                    ..Default::default()
                },
                coalesce_key: None,
                progress_cb: None,
            })
            .wait()?;
        lease.settle();
        let text = transcript.text.trim();
        if text.is_empty() {
            return Err(ControllerError::InvalidInput(
                "No speech detected. Recording kept for retry.".into(),
            ));
        }
        let clean = self.prepare_personalized_text(text, None)?.local().plain;
        let changed = clean != text;
        let saved = self.history_repo.update(
            id,
            HistoryUpdate {
                source: Some("dictation".into()),
                raw_text: Some(text.to_owned()),
                cleaned_text: Some(changed.then_some(clean)),
                language: Some(Some(settings.language)),
                engine: Some(Some(runtime.runtime_name)),
                model: Some(runtime.loaded_model_id),
                ..Default::default()
            },
        )?;
        if let Err(err) = self
            .stats_repo
            .record(StatRecordInput::from_history_entry(&saved))
        {
            warn!("Cannot update usage statistics: {err}");
        }
        let entry = self.history_to_ui(saved);
        self.event_emitter
            .emit("openwhisper://history-added", json!(entry));
        self.event_emitter
            .emit("history:changed", json!({"action":"updated","entryId":id}));
        Ok(entry)
    }

    pub fn delete_history_entry(&self, id: &str) -> ControllerResult<bool> {
        if let Some(key) = host_index::source(&self.database, HostedKind::Dictation, id)? {
            return self
                .remote_host_record_store
                .delete_indexed(&key)
                .map_err(|e| ControllerError::InvalidInput(e.to_string()));
        }
        let Some(entry) = self.history_repo.get(id)? else {
            return Ok(false);
        };
        let audio = entry.audio_path;
        let deleted = self.history_repo.delete(id)?;
        if deleted {
            self.recent_dictation.forget(id);
        }
        if deleted && let Some(path) = audio {
            self.history_repo.remove_unreferenced_recording(
                Path::new(&path).parent().unwrap_or(Path::new("")),
                Path::new(&path),
            )?;
        }
        // Always purge replayable events referencing this history entry from the EventBus.
        self.event_bus.forget_replayable_events(id);
        if deleted {
            self.event_emitter.emit(
                "history:changed",
                json!({ "action": "deleted", "entryId": id }),
            );
        }
        Ok(deleted)
    }

    pub fn export_history(
        &self,
        format: &str,
        ids: Option<Vec<String>>,
    ) -> ControllerResult<String> {
        let fmt = parse_export_format(format)?;
        let entries = if let Some(ids) = ids {
            let mut list = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(entry) = self.history_repo.get(&id)? {
                    list.push(entry);
                }
            }
            list
        } else {
            self.history_repo
                .list(&HistoryFilter {
                    limit: 1000,
                    ..HistoryFilter::default()
                })?
                .entries
        };
        let exported = export_entries(&entries, fmt, &ExportOptions::default())?;
        Ok(exported)
    }

    /// Save a Scratchpad note directly as a persisted history entry and record dictation stats.
    pub fn save_scratchpad_entry(
        &self,
        title: String,
        text: String,
    ) -> ControllerResult<UiHistoryEntry> {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Scratchpad text must not be empty.".to_owned(),
            ));
        }
        let clean_title = title.trim().to_owned();
        let saved = self.history_repo.insert(NewHistoryEntry {
            id: None,
            created_at: Some(Utc::now()),
            raw_text: trimmed.clone(),
            cleaned_text: Some(trimmed),
            show_original: false,
            title: (!clean_title.is_empty()).then_some(clean_title),
            source: Some("dictation".to_owned()),
            duration_ms: Some(0),
            word_count: None,
            engine: None,
            model: Some("scratchpad".to_owned()),
            language: None,
            app_name: Some("OpenWhisper Scratchpad".to_owned()),
            window_title: None,
            audio_path: None,
            tags: vec!["scratchpad".to_owned()],
            starred: false,
            archived: false,
            metadata_json: None,
        })?;
        let _ = self
            .stats_repo
            .record(StatRecordInput::from_history_entry(&saved))?;
        let ui_entry = self.history_to_ui(saved);
        let entry_val = serde_json::to_value(&ui_entry).unwrap_or(Value::Null);
        self.event_emitter
            .emit("openwhisper://history-added", entry_val);
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "created", "entryId": ui_entry.id }),
        );
        Ok(ui_entry)
    }

    pub fn get_stats_summary(&self) -> ControllerResult<UiStatsSummary> {
        let today = Utc::now().date_naive();
        let summary = self
            .stats_repo
            .summary(&StatsFilter::default(), today, 10)?;
        let today_words = summary
            .per_day
            .iter()
            .find(|d| d.date == today)
            .map_or(0, |d| d.words);
        let storage_used_mb = directory_size_bytes(&self.paths.data_dir) / (1024 * 1024);

        Ok(UiStatsSummary {
            total_dictations: summary.total_entries,
            today_words,
            total_words: summary.total_words,
            average_wpm: summary.average_wpm,
            time_saved_minutes: summary.estimated_minutes_saved.round() as i64,
            streak_days: summary.streak.current_days,
            storage_used_mb,
        })
    }

    // -----------------------------------------------------------------------
    // Personalize CRUD (Dictionary, Snippets, App Styles, Cleanup Rules)
    // -----------------------------------------------------------------------

    fn persist_personalize_ui_meta(&self) {
        if !self.persist_settings {
            return;
        }
        let meta = PersonalizeUiMeta {
            snippet_clipboard: self
                .snippet_clipboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            app_style_labels: self
                .app_style_labels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            cleanup_rule_sources: self
                .cleanup_rule_sources
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        };
        let path = self.paths.data_dir.join("personalize_ui_meta.json");
        if let Ok(json_text) = serde_json::to_string_pretty(&meta) {
            let _ = std::fs::write(path, json_text);
        }
    }

    fn dictionary_terms(&self) -> ControllerResult<Vec<CoreDictionaryEntry>> {
        Ok(self
            .personalize_repo
            .dictionary()
            .list()?
            .into_iter()
            .map(|t| CoreDictionaryEntry {
                id: t.id,
                starred: t.starred,
                heard: ai_dict::parse_heard(&t.phrase)
                    .into_iter()
                    .filter(|p| !p.eq_ignore_ascii_case(&t.replacement))
                    .collect(),
                term: t.replacement,
                learned: t.learned,
                new: false,
                protected: t.protected,
            })
            .collect())
    }

    fn supports_recognition_hints(&self) -> bool {
        self.speech_router.capabilities().recognition_support
            == ow_engine::backend::RecognitionSupport::Model
    }

    pub(crate) fn recognition_phrases(&self) -> Vec<String> {
        if !self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .personalize
            .dictionary_steer_recognition
            || !self.supports_recognition_hints()
        {
            return Vec::new();
        }
        self.dictionary_terms()
            .map(|terms| ai_dict::phrases_for_terms(&terms))
            .unwrap_or_default()
    }

    pub fn list_dictionary(&self) -> ControllerResult<Vec<UiDictionaryEntry>> {
        let terms = self.personalize_repo.dictionary().list()?;
        Ok(terms.into_iter().map(db_dict_to_ui).collect())
    }

    pub fn upsert_dictionary_entry(
        &self,
        input: UiDictionaryEntryInput,
    ) -> ControllerResult<UiDictionaryEntry> {
        let repo = self.personalize_repo.dictionary();
        let (replacement, heard) = ai_dict::validate_term_and_heard(
            &input.replacement,
            &ai_dict::parse_heard(&input.phrase),
        )
        .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        let phrase = if heard.is_empty() {
            replacement.to_lowercase()
        } else {
            heard.join(", ")
        };
        let saved = if let Some(id) = input.id.filter(|s| !s.trim().is_empty())
            && repo.get(&id)?.is_some()
        {
            repo.update(
                &id,
                DictionaryTermUpdate {
                    phrase: Some(phrase),
                    replacement: Some(replacement),
                    case_sensitive: Some(input.case_sensitive),
                    notes: Some(input.notes),
                    learned: Some(false),
                    ..Default::default()
                },
            )?
        } else {
            repo.add(NewDictionaryTerm {
                phrase,
                replacement,
                case_sensitive: input.case_sensitive,
                notes: input.notes,
                ..Default::default()
            })?
        };
        Ok(db_dict_to_ui(saved))
    }

    pub fn set_dictionary_starred(
        &self,
        id: &str,
        starred: bool,
    ) -> ControllerResult<UiDictionaryEntry> {
        Ok(db_dict_to_ui(self.personalize_repo.dictionary().update(
            id,
            DictionaryTermUpdate {
                starred: Some(starred),
                ..Default::default()
            },
        )?))
    }

    pub fn delete_dictionary_entry(&self, id: &str) -> ControllerResult<bool> {
        Ok(self.personalize_repo.dictionary().delete(id)?)
    }

    pub fn list_snippets(&self) -> ControllerResult<Vec<UiSnippetEntry>> {
        let items = self.personalize_repo.snippets().list(false)?;
        let allowed = self
            .snippet_clipboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(items
            .into_iter()
            .map(|item| {
                let granted = allowed.get(&item.id) == Some(&item.updated_at.timestamp_millis());
                db_snippet_to_ui(item, granted)
            })
            .collect())
    }

    pub fn upsert_snippet_entry(
        &self,
        input: UiSnippetEntryInput,
    ) -> ControllerResult<UiSnippetEntry> {
        let repo = self.personalize_repo.snippets();
        let notes = Some(input.category);
        let saved = if let Some(id) = input.id.filter(|s| !s.trim().is_empty())
            && repo.get(&id)?.is_some()
        {
            repo.update(
                &id,
                SnippetUpdate {
                    trigger: Some(input.trigger),
                    expansion: Some(input.expansion),
                    enabled: Some(input.enabled),
                    formatted: Some(input.formatted),
                    notes: Some(notes),
                },
            )?
        } else {
            repo.add(NewSnippet {
                trigger: input.trigger,
                expansion: input.expansion,
                enabled: input.enabled,
                formatted: input.formatted,
                notes,
            })?
        };
        let granted = input.allow_clipboard && saved.expansion.contains("{{clipboard}}");
        let dirty = {
            let mut allowed = self
                .snippet_clipboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if granted {
                allowed.insert(saved.id.clone(), saved.updated_at.timestamp_millis());
                true
            } else {
                allowed.remove(&saved.id).is_some()
            }
        };
        if dirty {
            self.persist_personalize_ui_meta();
        }
        Ok(db_snippet_to_ui(saved, granted))
    }

    pub fn delete_snippet_entry(&self, id: &str) -> ControllerResult<bool> {
        let deleted = self.personalize_repo.snippets().delete(id)?;
        let dirty = self
            .snippet_clipboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id)
            .is_some();
        if dirty {
            self.persist_personalize_ui_meta();
        }
        Ok(deleted)
    }

    pub fn list_app_styles(&self) -> ControllerResult<Vec<UiAppStyleRule>> {
        let items = self.personalize_repo.app_styles().list(false)?;
        let labels = self
            .app_style_labels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(items
            .into_iter()
            .map(|row| {
                let label_pair = labels.get(&row.id);
                db_style_to_ui(row, label_pair)
            })
            .collect())
    }

    pub fn upsert_app_style(&self, input: UiAppStyleRuleInput) -> ControllerResult<UiAppStyleRule> {
        let db_category = ui_style_category_to_db(&input.category);
        let db_tone = ui_style_tone_to_db(&input.tone);
        let saved = self.personalize_repo.app_styles().upsert(UpsertAppStyle {
            app_pattern: input.app_name,
            category: db_category.to_owned(),
            tone: db_tone.to_owned(),
            custom_prompt: Some(input.custom_instruction),
            enabled: input.enabled,
        })?;
        let label_pair = {
            let mut labels = self
                .app_style_labels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            labels.insert(saved.id.clone(), (input.category, input.tone));
            labels.get(&saved.id).cloned()
        };
        self.persist_personalize_ui_meta();
        Ok(db_style_to_ui(saved, label_pair.as_ref()))
    }

    pub fn delete_app_style(&self, id: &str) -> ControllerResult<bool> {
        let deleted = self.personalize_repo.app_styles().delete(id)?;
        self.app_style_labels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.persist_personalize_ui_meta();
        Ok(deleted)
    }

    pub fn list_cleanup_rules(&self) -> ControllerResult<Vec<UiCleanupRule>> {
        let items = self.personalize_repo.cleanup_rules().list(false)?;
        let sources = self
            .cleanup_rule_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(items
            .into_iter()
            .map(|r| {
                let source = sources
                    .get(&r.id)
                    .cloned()
                    .unwrap_or_else(|| "user".to_owned());
                UiCleanupRule {
                    id: r.id,
                    name: r.name,
                    instruction: r.instruction.unwrap_or_default(),
                    source,
                    enabled: r.enabled,
                }
            })
            .collect())
    }

    pub fn upsert_cleanup_rule(
        &self,
        input: UiCleanupRuleInput,
    ) -> ControllerResult<UiCleanupRule> {
        let repo = self.personalize_repo.cleanup_rules();
        let saved = if let Some(id) = input.id.filter(|s| !s.trim().is_empty()) {
            if repo.get(&id)?.is_some() {
                repo.update(
                    &id,
                    CleanupRuleUpdate {
                        name: Some(input.name),
                        instruction: Some(Some(input.instruction)),
                        enabled: Some(input.enabled),
                        ..CleanupRuleUpdate::default()
                    },
                )?
            } else {
                repo.add(NewCleanupRule {
                    name: input.name,
                    instruction: Some(input.instruction),
                    enabled: input.enabled,
                    ..NewCleanupRule::default()
                })?
            }
        } else {
            repo.add(NewCleanupRule {
                name: input.name,
                instruction: Some(input.instruction),
                enabled: input.enabled,
                ..NewCleanupRule::default()
            })?
        };
        let source = if input.source == "learned" {
            "learned".to_owned()
        } else {
            "user".to_owned()
        };
        self.cleanup_rule_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(saved.id.clone(), source.clone());
        self.persist_personalize_ui_meta();
        Ok(UiCleanupRule {
            id: saved.id,
            name: saved.name,
            instruction: saved.instruction.unwrap_or_default(),
            source,
            enabled: saved.enabled,
        })
    }

    pub fn delete_cleanup_rule(&self, id: &str) -> ControllerResult<bool> {
        let deleted = self.personalize_repo.cleanup_rules().delete(id)?;
        self.cleanup_rule_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.persist_personalize_ui_meta();
        Ok(deleted)
    }

    // -----------------------------------------------------------------------
    // Audio Devices, Speech Models, Runtime Status
    // -----------------------------------------------------------------------

    pub fn list_audio_devices(&self) -> ControllerResult<Vec<UiAudioDevice>> {
        let devices = self.audio_backend.list_input_devices()?;
        Ok(devices
            .into_iter()
            .map(|d| UiAudioDevice {
                id: d.id,
                name: d.name,
                host_api: d.host_api,
                is_default: d.is_default,
                is_connected: true,
                sample_rate_hz: d.default_sample_rate,
                channels: d.channels,
            })
            .collect())
    }

    #[must_use]
    pub fn list_speech_models(&self) -> Vec<UiSpeechModelInfo> {
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active_model =
            catalog::selected_model_for_backend(&settings, &settings.speech.selected_model)
                .unwrap_or_else(|_| "parakeet-v3".to_owned());

        let mut models: Vec<UiSpeechModelInfo> = catalog::SPEECH_MODELS
            .iter()
            .map(|m| {
                let model_dir = self.paths.models_dir.join(m.key);
                let installed = runtime_discovery::is_model_dir_installed(&model_dir, m);
                let size_mb = m.artifacts.iter().map(|a| a.size_bytes).sum::<u64>() / (1024 * 1024);
                UiSpeechModelInfo {
                    id: m.key.to_owned(),
                    name: m.label.to_owned(),
                    backend: m.backend.to_owned(),
                    family: m.family.to_owned(),
                    size_mb,
                    languages: m.languages_summary.to_owned(),
                    installed,
                    active: settings.speech.selected_model == m.backend && active_model == m.key,
                    description: m.purpose.to_owned(),
                    streaming_supported: m.preview,
                    english_only: m.language_codes == ["en"],
                }
            })
            .collect();

        // Include OpenAI cloud model descriptor expected by the UI catalog
        models.push(UiSpeechModelInfo {
            id: "gpt-4o-transcribe".to_owned(),
            name: "OpenAI gpt-4o-transcribe".to_owned(),
            backend: "openai_api".to_owned(),
            family: "Cloud Speech API".to_owned(),
            size_mb: 0,
            languages: "90+ languages".to_owned(),
            installed: true,
            active: settings.speech.selected_model == "api"
                || settings.speech.selected_model == "openai_api",
            description: "Hosted cloud speech transcription via OpenAI API (requires API key)."
                .to_owned(),
            streaming_supported: false,
            english_only: false,
        });

        models
    }

    #[must_use]
    pub fn get_runtime_status(&self) -> UiRuntimeStatus {
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let info = self.speech_scheduler.runtime_info();
        let backend = map_core_backend_to_ui(&settings.speech.selected_model).to_owned();
        let blocked = catalog::is_local_backend(&settings.speech.selected_model)
            .then(ow_platform::edition::require_local_speech)
            .and_then(Result::err);
        let ready = blocked.is_none() && matches!(info.state, ReadyState::Ready);
        let device_active = match info.active_device {
            Some(device) => device.label().to_owned(),
            None if backend == "remote" => String::new(),
            None => "cpu".to_owned(),
        };
        let loaded_model_id = info.model_key.clone();
        let loaded_model_name = info.model_label.clone().or_else(|| {
            loaded_model_id.as_deref().map(|key| {
                catalog::find_speech_model(key)
                    .map_or_else(|| key.to_owned(), |m| m.label.to_owned())
            })
        });
        let message = if let Some(reason) = blocked {
            reason
        } else if !info.device_info.trim().is_empty() {
            info.device_info.clone()
        } else {
            match info.state {
                ReadyState::Ready => "Speech runtime loaded and ready.".to_owned(),
                ReadyState::Loading | ReadyState::Warming => "Loading speech runtime...".to_owned(),
                ReadyState::ModelMissing => "Selected speech model is not installed.".to_owned(),
                ReadyState::RuntimeMissing => "Speech runtime library is not installed.".to_owned(),
                ReadyState::NeedsKey => "Cloud speech API key required.".to_owned(),
                ReadyState::Offline => "Speech backend is offline.".to_owned(),
                ReadyState::Failed => "Speech runtime error.".to_owned(),
            }
        };

        UiRuntimeStatus {
            recognition_hints: self.supports_recognition_hints(),
            live_preview_supported: self.speech_backend.capabilities().live_preview,
            backend,
            runtime_name: if catalog::uses_transcribe_cpp(&settings.speech.selected_model) {
                "transcribe.cpp".into()
            } else {
                info.backend_id
            },
            device_active,
            loaded_model_id,
            loaded_model_name,
            ready,
            vram_mb: None,
            message,
        }
    }

    // -----------------------------------------------------------------------
    // Meetings Lifecycle (explicit per-meeting consent, never persisted!)
    // -----------------------------------------------------------------------

    pub fn list_meetings(&self) -> ControllerResult<Vec<UiMeetingSummary>> {
        self.meeting_cards(false, 100)
    }

    pub fn meeting_cards(
        &self,
        local_only: bool,
        limit: usize,
    ) -> ControllerResult<Vec<UiMeetingSummary>> {
        let origin = if local_only {
            OriginFilter::LocalOnly
        } else {
            OriginFilter::All
        };
        Ok(self
            .meetings_repo
            .desktop_overviews(limit, origin)?
            .into_iter()
            .map(|card| {
                self.meeting_summary(
                    &card.meeting,
                    card.speakers,
                    card.words,
                    card.has_insights,
                    false,
                )
            })
            .collect())
    }

    pub fn get_meeting_detail(&self, id: &str) -> ControllerResult<Option<UiMeetingDetail>> {
        let Some(meeting) = self.meetings_repo.get_by_origin(id, OriginFilter::All)? else {
            return Ok(None);
        };
        Ok(Some(self.build_meeting_detail(meeting)?))
    }

    /// Agent metadata stays separate from the meeting's report and user notes.
    pub fn annotate_meeting(
        &self,
        id: &str,
        edit: MeetingAnnotationEdit,
    ) -> ControllerResult<Option<RecordAnnotation>> {
        let meeting = self.meetings_repo.get(id)?.ok_or_else(|| {
            ControllerError::NotFound("Local meeting no longer available.".into())
        })?;
        let saved = match edit {
            MeetingAnnotationEdit::Save {
                summary,
                notes,
                tags,
            } => {
                let previous = self.history_repo.get_annotation("meeting", id)?;
                self.history_repo.save_annotation(
                    "meeting",
                    id,
                    AnnotationInput {
                        summary: Some(summary),
                        notes: Some(notes),
                        tags,
                        author: previous
                            .as_ref()
                            .and_then(|a| a.author.clone())
                            .or_else(|| Some("User".into())),
                        external_refs: previous.map(|a| a.external_refs).unwrap_or_default(),
                    },
                )?
            }
            MeetingAnnotationEdit::Clear => {
                self.history_repo.delete_annotation("meeting", id)?;
                None
            }
        };
        let status = self.meeting_summary(&meeting, 0, 0, false, false).status;
        self.event_emitter.emit(
            "meeting:updated",
            json!({ "meetingId": id, "status": status }),
        );
        Ok(saved)
    }

    pub async fn start_meeting(
        &self,
        title: String,
        with_insights: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        self.start_meeting_with_options(title, with_insights, true)
            .await
    }

    pub async fn start_meeting_with_options(
        &self,
        title: String,
        with_insights: bool,
        capture_system_audio: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        self.start_meeting_session(title, with_insights, capture_system_audio, None)
            .await
    }

    /// The desktop can choose a note taker for one meeting without changing
    /// the saved provider used by shortcuts, call detection and other sessions.
    pub async fn start_meeting_session(
        &self,
        title: String,
        with_insights: bool,
        capture_system_audio: bool,
        external_notes: Option<bool>,
    ) -> ControllerResult<UiMeetingDetail> {
        self.start_meeting_capture(
            title,
            with_insights,
            capture_system_audio,
            external_notes,
            false,
        )
        .await
    }

    pub async fn start_meeting_capture(
        &self,
        title: String,
        with_insights: bool,
        capture_system_audio: bool,
        external_notes: Option<bool>,
        capture_only: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        let _starting = self
            .meeting_speech
            .starting
            .try_lock()
            .map_err(|_| ControllerError::Busy("A meeting is already starting.".into()))?;
        self.check_desktop_maintenance()?;
        if external_notes == Some(true) && with_insights {
            return Err(ControllerError::InvalidInput(
                "Choose either OpenWhisper or your own assistant for notes.".into(),
            ));
        }
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "OpenWhisper is shutting down.".to_owned(),
            ));
        }
        // Enforce dictation & backup busy gates (`A04-78` / `A04-98`).
        if self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish the current recording or upload before starting a meeting.".into(),
            ));
        }
        if self.backup_gate.is_backup_active() {
            return Err(ControllerError::Busy(
                "Cannot start a meeting while a backup or restore is running.".to_owned(),
            ));
        }
        {
            let activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let snap = activity.snapshot();
            if snap.meeting_active {
                return Err(ControllerError::Busy(
                    "A meeting is already in progress.".to_owned(),
                ));
            }
            if snap.recording || snap.transcribing {
                return Err(ControllerError::Busy(
                    "Finish the active dictation before starting a meeting.".to_owned(),
                ));
            }
            if snap.backup_in_progress {
                return Err(ControllerError::Busy(
                    "Cannot start a meeting while a backup or restore is running.".to_owned(),
                ));
            }
        }

        // Loading the meeting's own model can take a while, so nothing else is held yet.
        if capture_only {
            let m = self.core_settings_snapshot().meetings;
            if with_insights
                || external_notes == Some(true)
                || (m.meeting_speech_separate
                    && m.meeting_asr_source == ow_core::settings::MeetingAsrSource::Remote)
            {
                return Err(ControllerError::InvalidInput(
                    "Recording without transcription requires local audio and no AI insights."
                        .into(),
                ));
            }
        } else {
            self.prepare_meeting_speech(capture_system_audio).await?;
        }

        // Stop active mic test and audio playback before opening meeting capture (`A04-07`).
        let _ = self.stop_mic_test();
        self.audio_player.stop();

        // Acquire speech scheduler lease cleanly (`A03-13`).
        let claim_gates = ClaimGates {
            backup_in_progress: self.backup_gate.is_backup_active(),
            host_update_active: self.backup_gate.maintenance_active(),
            shutting_down: self.is_shutting_down(),
            recorder_busy: self.get_dictation_state() != DictationState::Idle,
        };
        let lease_id = format!("meeting-{}", Uuid::new_v4());
        let engine_lease = self
            .speech_scheduler
            .try_acquire_lease(SpeechLane::Meeting, lease_id, claim_gates)
            .map_err(|reason| {
                self.release_meeting_speech();
                ControllerError::Busy(reason.to_string())
            })?;
        if let Some(ref cpal_port) = self.meeting_cpal_port {
            cpal_port.set_input_priority(self.input_priority());
            cpal_port.set_capture_system_audio(capture_system_audio);
        }

        let (destination, engine_name) = {
            let s = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let info = self.meeting_speech.speech.runtime_info();
            let engine_name = info.model_label.unwrap_or(info.backend_id);
            (crate::meeting_runtime::notes_destination(&s), engine_name)
        };

        // Per `a04-meeting-insights-per-meeting`: every meeting that requests AI insights
        // builds a fresh ConsentDestination and asks `MeetingConsentGate` — never reuses a
        // stored grant across meetings.
        let insights_destination = with_insights.then_some(destination);

        let options = MeetingStartOptions {
            title: if title.trim().is_empty() {
                "Live Meeting Session".to_owned()
            } else {
                title.trim().to_owned()
            },
            spool_root: self.save_folders().meetings,
            request_ai_insights: with_insights,
            insights_destination,
            capture_only,
            engine_name: if capture_only {
                "Audio only".into()
            } else {
                engine_name
            },
            external_notes: external_notes.unwrap_or_else(|| {
                crate::meeting_runtime::notes_are_external(&self.core_settings_snapshot())
            }),
            ..meeting_options_from_settings(&self.core_settings_snapshot().meetings)
        };

        let outcome = match self
            .meeting_engine
            .start_capturing(options, self.root_speech_cancel.token())
            .await
        {
            Ok(out) => out,
            Err(err) => {
                engine_lease.release();
                self.release_meeting_speech();
                return Err(ControllerError::Meeting(err));
            }
        };

        {
            let mut lease_slot = self
                .meeting_engine_lease
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(prev) = lease_slot.replace(engine_lease) {
                prev.release();
            }
        }
        self.meeting_insights_flags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(outcome.meeting_id.clone(), outcome.cloud_enabled);

        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.meeting_active = true;
            });
        }

        // Meter the microphone and system audio independently of transcript commits.
        self.spawn_meeting_live_monitor(outcome.meeting_id.clone());
        self.call_meeting_started();

        self.publish_event(
            AppEvent::MeetingStarted {
                meeting_id: outcome.meeting_id.clone(),
                title: title.clone(),
            },
            None,
        );
        self.event_emitter.emit(
            "meeting:updated",
            json!({
                "meetingId": outcome.meeting_id,
                "status": "live",
            }),
        );

        let meeting = self
            .meetings_repo
            .get(&outcome.meeting_id)?
            .ok_or_else(|| ControllerError::NotFound(outcome.meeting_id.clone()))?;
        let mut detail = self.build_meeting_detail(meeting)?;
        detail.has_insights = outcome.cloud_enabled;
        Ok(detail)
    }

    fn spawn_meeting_live_monitor(&self, meeting_id: String) {
        self.stop_meeting_live_monitor();
        let Ok(rt_handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut rx = self.meeting_audio_port.subscribe();
        let Some(mut captions) = self.meeting_engine.subscribe_captions(&meeting_id) else {
            return;
        };
        let emitter = Arc::clone(&self.event_emitter);
        let engine = Arc::clone(&self.meeting_engine);
        let cancel_flag = Arc::clone(&self.root_cancel_flag);
        let handle = rt_handle.spawn(async move {
            let mut last_mic_emit = Instant::now() - Duration::from_secs(1);
            let mut last_loop_emit = Instant::now() - Duration::from_secs(1);
            let mut monitor = tokio::time::interval(Duration::from_secs(1));
            monitor.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut previous=None;
            let mut previous_notes = None;

            loop {
                if cancel_flag.load(Ordering::Acquire)
                    || engine.active_meeting_id().as_deref() != Some(meeting_id.as_str())
                {
                    break;
                }
                let frame = tokio::select! {
                    _ = monitor.tick() => {
                        let Some(status)=engine.capture_status(&meeting_id) else {break};
                        let notes = engine.note_taker_message(&meeting_id);
                        if notes != previous_notes {
                            emitter.emit("meeting:notes-status", json!({"meetingId":meeting_id,"message":notes}));
                            previous_notes = notes;
                        }
                        if previous.as_ref()!=Some(&status) {
                            emitter.emit("meeting:capture", json!({"meetingId":meeting_id,"capture":status}));
                            previous=Some(status);
                        }
                        continue;
                    }
                    changed = captions.changed() => {
                        if changed.is_err() {break;}
                        let latest = captions.borrow_and_update().clone();
                        emitter.emit("meeting:captions", json!({
                            "meetingId": meeting_id,
                            "captions": latest.into_iter().flatten().filter(|c|!c.committed && !c.text.is_empty()).collect::<Vec<_>>(),
                        }));
                        continue;
                    }
                    frame = rx.recv() => frame,
                };
                match frame {
                    Ok(frame) => {
                        let (source, last_emit) = match frame.channel {
                            AudioChannel::Me => ("mic", &mut last_mic_emit),
                            AudioChannel::Others => ("loopback", &mut last_loop_emit),
                        };
                        if last_emit.elapsed() >= Duration::from_millis(33) {
                            *last_emit = Instant::now();
                            let rms = compute_rms(&frame.samples_16k);
                            let level = (rms * 3.5).clamp(0.0, 1.0);
                            emitter.emit(
                                "audio:level",
                                json!({
                                    "level": level,
                                    "rms": rms,
                                    "source": source,
                                }),
                            );
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        *self
            .meeting_level_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    }

    fn stop_meeting_live_monitor(&self) {
        if let Some(handle) = self
            .meeting_level_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }

    fn release_meeting_engine_lease(&self) {
        if let Some(lease) = self
            .meeting_engine_lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            lease.settle();
            lease.release();
        }
    }

    fn release_meeting_capture(&self, id: &str, status: &str) {
        self.release_meeting_engine_lease();
        self.release_meeting_speech();
        self.activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(|snap| snap.meeting_active = false);
        self.publish_event(
            AppEvent::MeetingEnded {
                meeting_id: id.to_owned(),
                status: status.to_owned(),
            },
            None,
        );
    }

    pub async fn stop_meeting(&self, id: &str) -> ControllerResult<Option<UiMeetingDetail>> {
        if self.meeting_engine.active_meeting_id().as_deref() == Some(id) {
            // End can arrive from the tab, a shortcut, the tray or an agent.
            // Only the first caller may release the meeting's audio resources.
            let claim = match self.refinalize_coordinator.claim(id) {
                Ok(claim) => claim,
                Err(_) if self.refinalize_coordinator.is_busy(id) => {
                    return self.get_meeting_detail(id);
                }
                Err(err) => return Err(err.into()),
            };
            if self.meeting_engine.active_meeting_id().as_deref() != Some(id) {
                return self.get_meeting_detail(id);
            }
            self.stop_meeting_live_monitor();
            self.call_meeting_stopped();
            self.event_emitter.emit(
                "meeting:updated",
                json!({
                    "meetingId": id, "status": "processing", "backgroundAvailable": false,
                }),
            );
            let cancel = self.root_speech_cancel.token();
            let emitter = self.event_emitter.clone();
            let meeting_id = id.to_owned();
            let on_progress: ow_meeting::finalization::ProgressListener = Arc::new(move |doc| {
                emitter.emit(
                    "meeting:progress",
                    json!({
                        "meetingId": meeting_id,
                        "finalization": doc,
                    }),
                );
            });
            let mut released = false;
            let end_res = self
                .meeting_engine
                .end_with_handoff(&cancel, Some(on_progress), || {
                    self.release_meeting_capture(id, "completed");
                    released = true;
                    self.event_emitter.emit(
                        "meeting:updated",
                        json!({
                            "meetingId": id, "status": "processing", "backgroundAvailable": true,
                        }),
                    );
                })
                .await;
            let (status, finalization) = match end_res {
                Ok(ref outcome) => (
                    if outcome.capture_warning.is_some() {
                        "needs_recovery"
                    } else {
                        "completed"
                    },
                    outcome.finalization.status.as_str(),
                ),
                Err(_) if self.meeting_engine.active_meeting_id().is_none() => {
                    ("needs_recovery", "failed")
                }
                Err(err) => return Err(err.into()),
            };
            if !released {
                self.release_meeting_capture(id, status);
            }
            drop(claim);
            self.publish_event(
                AppEvent::MeetingFinalized {
                    meeting_id: id.to_owned(),
                    status: if finalization == "complete" {
                        "completed"
                    } else {
                        finalization
                    }
                    .to_owned(),
                    ok: finalization == "complete",
                },
                None,
            );
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": status, "finalizationStatus": finalization }),
            );
            if status == "needs_recovery" {
                self.notify_recoverable_meetings_if_any();
            }
            if let Some(warning) = end_res?.capture_warning {
                self.emit_ui_event(
                    "toast",
                    json!({
                        "message": format!("Meeting transcription warning: {warning}"),
                        "tone": "warning",
                    }),
                );
            }
        }
        self.get_meeting_detail(id)
    }

    pub(crate) fn meeting_summary(
        &self,
        m: &DbMeeting,
        speakers: usize,
        word_count: i64,
        has_insights: bool,
        preview: bool,
    ) -> UiMeetingSummary {
        let duration_sec = match m.ended_at {
            Some(end) => {
                ((end - m.started_at)
                    .num_milliseconds()
                    .saturating_sub(m.paused_total_ms)
                    .max(0))
                    / 1000
            }
            None if !preview && matches!(m.status.as_str(), "active" | "paused") => self
                .meeting_engine
                .elapsed_seconds(&m.id)
                .unwrap_or_else(|| (Utc::now() - m.started_at).num_seconds().max(0)),
            None => (Utc::now() - m.started_at).num_seconds().max(0),
        };
        let finishing = self.refinalize_coordinator.is_busy(&m.id);
        let status = match m.status.as_str() {
            "active" | "paused" | "starting" | "ending" | "finalizing" if finishing => {
                "processing".to_owned()
            }
            "needs_recovery" => "needs_recovery".to_owned(),
            "active" | "paused" | "starting" | "ending"
                if !preview
                    && m.spool_dir.is_some()
                    && self.meeting_engine.active_meeting_id().as_deref()
                        != Some(m.id.as_str())
                    && self.meeting_engine.lifecycle_state() != ow_core::MeetingState::Starting
                    && host_index::origin(m.metadata_json.as_deref()).is_none() =>
            {
                "needs_recovery".to_owned()
            }
            "paused" => "paused".to_owned(),
            "active" | "starting" => {
                if self.meeting_engine.active_meeting_id().as_deref() == Some(m.id.as_str())
                    && self.meeting_engine.lifecycle_state() == ow_core::MeetingState::Paused
                {
                    "paused".to_owned()
                } else {
                    "live".to_owned()
                }
            }
            "ending" => "processing".to_owned(),
            _ => "completed".to_owned(),
        };
        let cloud_approved = !preview
            && self
                .meeting_insights_flags
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&m.id)
                .copied()
                .unwrap_or(false);

        let origin = host_index::origin(m.metadata_json.as_deref());
        UiMeetingSummary {
            origin_device_id: origin.as_ref().map(|o| o.device.clone()),
            origin_device_name: origin.as_ref().map(|o| o.name.clone()),
            reference: if !preview && origin.is_none() {
                self.reference(RecordKind::Meeting, &m.id)
            } else {
                None
            },
            id: m.id.clone(),
            title: m.title.clone(),
            started_at: m.started_at.to_rfc3339(),
            duration_sec,
            speaker_count: if preview { speakers } else { speakers.max(1) },
            word_count,
            background_available: status == "processing"
                && m.status == "finalizing"
                && self.meeting_engine.active_meeting_id().as_deref() != Some(m.id.as_str()),
            status,
            finalization_status: ow_meeting::state::saved_finalization_status(m),
            has_notes: !m.summary.trim().is_empty() || !m.notes.trim().is_empty(),
            has_insights: cloud_approved || has_insights,
            engine_label: m.asr_model.clone().unwrap_or_else(|| {
                if preview {
                    String::new()
                } else {
                    self.speech_scheduler.runtime_info().backend_id
                }
            }),
            audio_path: if preview {
                None
            } else {
                self.meeting_audio(m, origin.as_ref())
                    .map(|p| p.display().to_string())
            },
        }
    }

    fn meeting_audio(
        &self,
        meeting: &DbMeeting,
        origin: Option<&host_index::RecordOrigin>,
    ) -> Option<PathBuf> {
        if let Some(origin) = origin {
            return self
                .hosted_audio(origin, HostedKind::Meeting)
                .map(PathBuf::from);
        }
        let root = Path::new(meeting.spool_dir.as_deref()?);
        [
            "meeting-mix.wav",
            "mix.wav",
            "mic.wav",
            "session_mic.wav",
            "session_loopback.wav",
            "mic_session.wav",
            "loopback_session.wav",
            "mix_session.wav",
        ]
        .iter()
        .map(|name| root.join(name))
        .find(|p| p.is_file())
    }

    fn meeting_recording(
        &self,
        meeting: &DbMeeting,
    ) -> Option<ow_core::meeting_audio::MeetingAudio> {
        if let Some(origin) = host_index::origin(meeting.metadata_json.as_deref()) {
            let key = HostedKey {
                kind: HostedKind::Meeting,
                owner: origin.device,
                record: origin.record?,
            };
            let folders = {
                let settings = self
                    .settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                ow_remote::host_folders::HostFolders::from_settings(&self.paths, &settings)
            };
            folders.meeting_audio(&key)
        } else {
            ow_meeting::playback::local_audio(&self.meetings_repo, meeting)
        }
    }

    pub fn play_meeting_audio(&self, id: &str) -> ControllerResult<bool> {
        let meeting = self
            .meetings_repo
            .get_by_origin(id, OriginFilter::All)?
            .ok_or_else(|| ControllerError::NotFound("Meeting no longer available.".into()))?;
        let recording = self
            .meeting_recording(&meeting)
            .ok_or_else(|| ControllerError::NotFound("Meeting audio is unavailable.".into()))?;
        let audio =
            ow_meeting::playback::prepare(recording).map_err(ControllerError::InvalidInput)?;
        let state = self.audio_player.load_and_play(audio, 0)?;
        self.emit_audio_playback(&state);
        Ok(state.playing)
    }

    /// Resolve by saved ID so the webview cannot choose an arbitrary directory.
    pub fn meeting_audio_folder(&self, id: &str) -> ControllerResult<PathBuf> {
        let meeting = self
            .meetings_repo
            .get_by_origin(id, OriginFilter::All)?
            .ok_or_else(|| ControllerError::NotFound("Meeting no longer available.".into()))?;
        if host_index::origin(meeting.metadata_json.as_deref()).is_none()
            && let Some(root) = ow_meeting::playback::local_recording_folder(&meeting)
        {
            return Ok(root.to_owned());
        }
        self.meeting_recording(&meeting)
            .and_then(|audio| audio.folder().map(Path::to_owned))
            .filter(|p| p.is_absolute() && p.is_dir())
            .ok_or_else(|| {
                ControllerError::NotFound("The recording folder is no longer available.".into())
            })
    }

    fn build_meeting_detail(&self, m: DbMeeting) -> ControllerResult<UiMeetingDetail> {
        self.meeting_detail_from(m, &self.meetings_repo, false)
    }

    pub(crate) fn meeting_detail_from(
        &self,
        m: DbMeeting,
        repo: &MeetingsRepository,
        preview: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        let segments = repo.list_segments(&m.id)?;
        let insights = repo.list_insights(&m.id, None)?;
        let speakers = repo.list_speakers(&m.id)?;

        let word_count: i64 = segments
            .iter()
            .map(|s| s.text.split_whitespace().count() as i64)
            .sum();
        let card = self.meeting_summary(
            &m,
            speakers.len(),
            word_count,
            !insights.is_empty(),
            preview,
        );
        let ui_segments = segments
            .into_iter()
            .map(|seg| {
                let channel_label = if seg.channel == "mic" {
                    "You"
                } else {
                    "Others"
                };
                let speaker = seg
                    .speaker_label
                    .unwrap_or_else(|| channel_label.to_owned());
                let speaker_key = seg.speaker_id.as_ref().and_then(|id| {
                    speakers
                        .iter()
                        .find(|s| &s.id == id)
                        .map(|s| s.speaker_key.clone())
                });
                let speaker_color = if seg.channel == "mic" {
                    "var(--ow-accent)".to_owned()
                } else {
                    "var(--ow-success)".to_owned()
                };
                UiMeetingSpeakerSegment {
                    id: seg.id,
                    speaker_key,
                    channel_label: channel_label.to_owned(),
                    speaker,
                    speaker_color,
                    start_sec: seg.start_ms as f64 / 1000.0,
                    end_sec: seg.end_ms as f64 / 1000.0,
                    text: seg.text,
                }
            })
            .collect();

        let ui_insights: Vec<UiMeetingInsight> = insights
            .into_iter()
            .map(|ins| UiMeetingInsight {
                id: ins.id,
                kind: ins.kind,
                text: if ins.content.is_empty() {
                    ins.title
                } else {
                    ins.content
                },
                owner: None,
                timestamp_sec: None,
            })
            .collect();

        let has_audio =
            !preview && (card.audio_path.is_some() || self.meeting_recording(&m).is_some());
        let finalization = ow_meeting::state::saved_finalization(&m);
        let (notes_markdown, captured_notes_markdown) = ow_meeting::state::saved_notes(&m);
        // A paired preview can carry exactly the same ID as a local record.
        let local =
            !preview && card.origin_device_id.is_none() && card.origin_device_name.is_none();
        let agent_annotation = if local {
            // An unreadable optional annotation must not block opening the transcript.
            self.history_repo
                .get_annotation("meeting", &m.id)
                .ok()
                .flatten()
        } else {
            None
        };

        Ok(UiMeetingDetail {
            capture: self.meeting_engine.capture_status(&card.id),
            note_taker_message: self.meeting_engine.note_taker_message(&card.id),
            id: card.id,
            origin_device_id: card.origin_device_id,
            origin_device_name: card.origin_device_name,
            reference: card.reference,
            title: card.title,
            started_at: card.started_at,
            duration_sec: card.duration_sec,
            speaker_count: card.speaker_count,
            word_count: card.word_count,
            status: card.status,
            finalization_status: card.finalization_status,
            background_available: card.background_available,
            finalization,
            has_notes: card.has_notes || !captured_notes_markdown.is_empty(),
            has_insights: card.has_insights,
            engine_label: card.engine_label,
            audio_path: card.audio_path,
            has_audio,
            has_recording_folder: local
                && ow_meeting::playback::local_recording_folder(&m).is_some(),
            agent_annotation,
            reader_revision: m.updated_at.to_rfc3339(),
            speakers: speakers
                .into_iter()
                .map(|s| ow_meeting::state::reader::ReaderSpeaker {
                    key: Some(s.speaker_key),
                    name: s.display_name,
                })
                .collect(),
            reader_report: ow_meeting::export::reader_report(&m),
            summary_markdown: m.summary,
            notes_markdown,
            captured_notes_markdown,
            segments: ui_segments,
            insights: ui_insights,
        })
    }

    // -----------------------------------------------------------------------
    // Walkthroughs Lifecycle & Export (PDF / DOCX / Markdown)
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn list_walkthroughs(&self) -> Vec<UiWalkthroughSummary> {
        let list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        list.iter()
            .map(|w| walkthrough_detail_to_summary(&w.detail))
            .collect()
    }

    #[must_use]
    pub fn get_walkthrough_detail(&self, id: &str) -> Option<UiWalkthroughDetail> {
        let list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        list.iter()
            .find(|w| w.detail.id == id)
            .map(|w| w.detail.clone())
    }

    pub fn walkthrough_writeup_screenshots(
        &self,
        id: &str,
        version: u32,
    ) -> ControllerResult<Vec<ow_walkthrough::desktop::WriteupScreenshot>> {
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        Ok(detail.writeup_previews(
            &self.save_folders().captures,
            version,
            crate::adapters::encode_base64,
        )?)
    }

    pub fn copy_walkthrough_screenshot(
        &self,
        id: &str,
        version: u32,
        shot_id: &str,
    ) -> ControllerResult<()> {
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        let path = detail.saved_screenshot(&self.save_folders().captures, version, shot_id)?;
        let png = ow_walkthrough::desktop::read_screenshot_png(&path)?;
        self.clipboard.write_image_file(&path, &png)?;
        Ok(())
    }

    pub fn start_walkthrough(&self, title: String) -> ControllerResult<UiWalkthroughDetail> {
        self.start_walkthrough_inner(title, None, None, None)
    }

    /// Shared by the tray and global shortcut, including while the main webview is asleep.
    pub fn toggle_walkthrough(self: &Arc<Self>) -> ControllerResult<()> {
        if let Some(active) = self
            .list_walkthroughs()
            .into_iter()
            .find(|w| matches!(w.status.as_str(), "capturing" | "paused"))
        {
            if !self.event_emitter.finish_open_snap(&active.id) {
                self.stop_interactive_walkthrough(&active.id)?;
            }
        } else {
            let prefs = self.core_settings_snapshot().walkthroughs;
            self.start_interactive_walkthrough(
                prefs.walkthrough_title,
                prefs.walkthrough_auto_mode,
                prefs.walkthrough_write_up.then(|| "Walkthrough".to_owned()),
            )?;
        }
        Ok(())
    }

    /// Only the interactive Start action may opt into automatic screen capture.
    pub fn start_interactive_walkthrough(
        self: &Arc<Self>,
        title: String,
        auto_mode: bool,
        writeup_style: Option<String>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let detail = self.start_walkthrough_inner(
            title,
            auto_mode.then(|| Arc::downgrade(self)),
            writeup_style,
            None,
        )?;
        self.show_walkthrough_panel(&detail);
        Ok(detail)
    }

    fn show_walkthrough_panel(&self, detail: &UiWalkthroughDetail) {
        self.emit_ui_event(
            "walkthrough:panel",
            json!({
                "walkthroughId":detail.id,
                "autoMode":detail.auto_mode,
                "minimize": self.core_settings_snapshot().walkthroughs.walkthrough_minimize_to_tray
            }),
        );
    }

    fn start_walkthrough_inner(
        &self,
        title: String,
        auto: Option<std::sync::Weak<Self>>,
        writeup_style: Option<String>,
        resume: Option<&str>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "OpenWhisper is shutting down.".to_owned(),
            ));
        }
        if self.backup_gate.is_backup_active() {
            return Err(ControllerError::Busy(
                "Cannot start a walkthrough while a backup or restore is running.".to_owned(),
            ));
        }
        if self.get_dictation_state() != DictationState::Idle {
            return Err(ControllerError::Busy(
                "Finish the active dictation before starting a walkthrough.".to_owned(),
            ));
        }
        if self.meeting_engine.is_active() {
            return Err(ControllerError::Busy(
                "End the active meeting before starting a walkthrough.".to_owned(),
            ));
        }

        let clean_title = if title.trim().is_empty() {
            self.core_settings_snapshot().walkthroughs.walkthrough_title
        } else {
            title.trim().to_owned()
        };

        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_desktop_maintenance()?;
        if self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish the active recording before starting a walkthrough.".into(),
            ));
        }
        let _ = self.stop_mic_test();
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.walkthrough_writing().is_some() {
            return Err(ControllerError::Busy(
                "Wait for the last walkthrough's write-up, or cancel it".into(),
            ));
        }
        let previous = resume
            .map(|id| self.prepare_walkthrough_audio(id, None))
            .transpose()?;
        let folder = if let Some(detail) = &previous {
            self.walkthrough_folder(&detail.id)
        } else {
            ow_walkthrough::storage::new_capture_folder(
                &self.save_folders().captures,
                chrono::Local::now(),
            )?
        };
        let id = folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        // Auto Mode is optional. A failed observer must not discard a new
        // recording or prevent resuming a recoverable draft.
        let observer = auto.map(|weak| {
            let target = id.clone();
            let delay = self
                .core_settings_snapshot()
                .walkthroughs
                .walkthrough_capture_delay;
            let active = weak.clone();
            let guide = target.clone();
            let (timer, clicks) = ow_walkthrough::session::AutoCapture::start_routed(
                delay,
                move |point| {
                    active
                        .upgrade()
                        .is_some_and(|c| c.event_emitter.walkthrough_click(&guide, point))
                },
                move |point| {
                    let Some(ctrl) = weak.upgrade().filter(|c| !c.is_shutting_down()) else {
                        return;
                    };
                    let Some(bounds) = ctrl
                        .screen_capture
                        .list_monitors()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|m| m.bounds)
                        .find(|r| r.contains_point(point.x, point.y))
                    else {
                        return;
                    };
                    let region = CaptureRegionInput {
                        x: bounds.x,
                        y: bounds.y,
                        width: bounds.width,
                        height: bounds.height,
                    };
                    if let Err(err) = ctrl.capture_live_shot(&target, Some(region))
                        && !matches!(err, ControllerError::Busy(_) | ControllerError::NotFound(_))
                    {
                        ctrl.emit_ui_event("toast", json!({"message": format!("Automatic screenshot failed: {err}"), "tone": "error"}));
                    }
                },
            ).map_err(|error| {
                warn!("Could not start walkthrough capture timer: {error}");
                "Auto Mode couldn't start. Recording continues in manual mode."
            })?;
            let clicks: Arc<ow_platform::hotkeys::WalkthroughClick> = Arc::new(clicks);
            let monitor = self
                .hotkey_backend
                .observe_walkthrough_clicks(Arc::downgrade(&clicks))?;
            if !self.screen_capture.list_monitors().is_ok_and(|monitors| {
                monitors.iter().any(|m| !m.bounds.is_empty())
            }) {
                return Err("Auto Mode couldn't find a screen to capture. Narration is still recording.");
            }
            Ok(WalkthroughObserver {
                _monitor: monitor,
                timer,
                _clicks: clicks,
            })
        });
        let (observer, warning) = match observer.transpose() {
            Ok(observer) => (observer, None),
            Err(message) => (None, Some(message)),
        };
        let auto_mode = observer.is_some();
        let (mut session, prefix) = if previous.is_some() {
            let session = ow_walkthrough::session::recover_session(&folder, true)?;
            let wav = ow_walkthrough::storage::local_file(&folder, &session.audio_name)?;
            let prefix = ow_audio::wav::read_wav_as_16k_mono_i16(&wav)?;
            (session, prefix)
        } else {
            let mut session =
                WalkthroughSession::with_folder(folder.clone(), Utc::now().fixed_offset());
            session.start()?;
            std::fs::create_dir_all(&folder)?;
            (session, Vec::new())
        };
        let mut config = RecorderConfig::new(folder.join(ow_walkthrough::storage::AUDIO_NAME));
        config.device_priority = self.input_priority();
        // Share the throttled meter only. A walkthrough never feeds the
        // dictation preview or its speech worker.
        let mut recorder = AudioRecorder::new(Arc::clone(&self.audio_backend), config)
            .with_callbacks(RecorderCallbacks {
                on_level: self.recorder_callbacks.on_level.clone(),
                on_pcm_16k: None,
                on_vad_event: None,
                on_error: None,
            });

        let detail = if let Some(mut detail) = previous {
            detail.restore_session(&folder, &session);
            detail.status = "capturing".into();
            detail.draft_audio_ready = None;
            detail.notes_enabled = writeup_style.is_some();
            detail.auto_mode = auto_mode;
            detail.duration_sec = (prefix.len() as u64).div_ceil(16_000);
            detail
        } else {
            let export_format = {
                let s = self
                    .settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                walkthrough_format_to_ui(s.walkthroughs.walkthrough_copy_format).to_owned()
            };

            let created_at = Utc::now().to_rfc3339();
            let writeup_markdown = format!("# {clean_title}\n");
            let refs = RefRepository::new(self.database.clone());
            if let Err(err) = refs.assign_walkthrough(&id) {
                warn!("Could not number the walkthrough: {err}");
            }
            UiWalkthroughDetail {
                id: id.clone(),
                reference: self.reference(RecordKind::Walkthrough, &id),
                title: clean_title.clone(),
                created_at: created_at.clone(),
                shot_count: 0,
                duration_sec: 0,
                status: "capturing".to_owned(),
                export_format,
                writeup_markdown: writeup_markdown.clone(),
                writeup_versions: vec![UiWalkthroughWriteupVersion {
                    version: 1,
                    style: "As-spoken".to_owned(),
                    created_at,
                    markdown: writeup_markdown,
                }],
                active_writeup_version: Some(1),
                copied: None,
                draft_audio_ready: None,
                trailing_narration: String::new(),
                trailing_agent_notes: Vec::new(),
                notes_enabled: writeup_style.is_some(),
                auto_mode,
                shots: Vec::new(),
            }
        };

        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let guard = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;
        recorder.start_with_prefix(prefix)?;
        let journal = recorder
            .journal_id()
            .ok_or_else(|| ControllerError::Busy("No recording journal".into()))?;
        if let Err(err) = session.checkpoint_recording(journal) {
            let _ = recorder.cancel();
            return Err(err.into());
        }
        list.retain(|w| w.detail.id != id);
        list.insert(
            0,
            StoredWalkthrough {
                latest_thumbnail: None,
                observer,
                writeup_style,
                detail: detail.clone(),
                session: Some(session),
                recorder: Some(recorder),
                recording_guard: Some(guard),
            },
        );
        self.persist_walkthrough_detail(&detail);
        drop(list);
        if let Some(message) = warning {
            self.emit_ui_event("toast", json!({"message":message, "tone":"warning"}));
        }
        self.publish_event(
            AppEvent::WalkthroughStarted {
                job_id: JobId::from(detail.id.clone()),
                source: JobSource::Ui,
                auto_mode,
            },
            None,
        );
        self.event_emitter.emit(
            "walkthrough:updated",
            json!({
                "walkthroughId": detail.id,
                "shotCount": detail.shot_count,
                "status": detail.status,
            }),
        );
        Ok(detail)
    }

    // The publish lock serializes recovery with delete, resume and finish.
    fn prepare_walkthrough_audio(
        &self,
        id: &str,
        source: Option<&Path>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        use ow_walkthrough::{session, storage};
        let current = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        let folder = self.walkthrough_folder(&current.id);
        current.ensure_draft(&folder)?;
        if let Some(source) = source {
            session::attach_draft_audio(&folder, source)?;
        } else if !session::draft_has_audio(&folder) {
            let draft = session::read_draft(&folder)?;
            let recordings = self.save_folders().recordings;
            let wav = folder.join(storage::AUDIO_NAME);
            // Rust journals are private to this capture. Python journals may
            // already have been exported into the global recordings folder.
            if !draft.journal_id.is_empty() {
                recover_recordings(&wav, &recordings, Some(&draft.journal_id))?;
                recover_recordings(
                    &self.paths.recorded_audio_file(),
                    &recordings,
                    Some(&draft.journal_id),
                )?;
            }
            let _ = std::fs::remove_dir(ow_audio::journal::recovery_directory(&wav));
            session::find_draft_audio(&folder, &recordings)?;
        }
        let mut detail = UiWalkthroughDetail::load(&folder)?;
        detail.reference.clone_from(&current.reference);
        if detail != current {
            self.replace_guide(&detail);
        }
        Ok(detail)
    }

    fn replace_guide(&self, detail: &UiWalkthroughDetail) {
        if let Some(entry) = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .find(|w| w.detail.id == detail.id)
        {
            entry.latest_thumbnail = None;
            entry.detail.clone_from(detail);
        }
        self.emit_ui_event(
            "walkthrough:updated",
            json!({
                "walkthroughId": detail.id, "shotCount": detail.shot_count, "status": detail.status,
            }),
        );
    }

    /// Link recovered recordings without invoking speech, AI, or the clipboard.
    pub fn recover_walkthrough_audio(&self) {
        for item in self
            .list_walkthroughs()
            .into_iter()
            .filter(|w| w.status == "interrupted")
        {
            if self.is_shutting_down() {
                break;
            }
            let _publish = self
                .walkthrough_publish
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let folder = self.walkthrough_folder(&item.id);
            if folder.join(ow_walkthrough::storage::DRAFT_NAME).is_file()
                && let Err(err) = self.prepare_walkthrough_audio(&item.id, None)
            {
                tracing::debug!("Walkthrough audio unavailable: {err}");
            }
        }
    }

    pub fn attach_walkthrough_audio(
        &self,
        id: &str,
        source: &Path,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.prepare_walkthrough_audio(id, Some(source))
    }

    pub fn resume_walkthrough(
        self: &Arc<Self>,
        id: &str,
        auto: bool,
        style: Option<String>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let detail = self.start_walkthrough_inner(
            String::new(),
            auto.then(|| Arc::downgrade(self)),
            style,
            Some(id),
        )?;
        self.show_walkthrough_panel(&detail);
        Ok(detail)
    }

    pub fn recover_walkthrough(&self, id: &str) -> ControllerResult<Option<UiWalkthroughDetail>> {
        self.finish_guide(id, false, true)
    }

    pub fn stop_walkthrough(&self, id: &str) -> ControllerResult<Option<UiWalkthroughDetail>> {
        self.finish_guide(id, false, false)
    }

    pub fn stop_interactive_walkthrough(
        &self,
        id: &str,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        self.event_emitter.finish_drawing(id);
        self.finish_guide(id, true, false)
    }

    fn finish_guide(
        &self,
        id: &str,
        interactive: bool,
        recovering: bool,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        let publishing = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folder = self.walkthrough_folder(id);
        let (mut detail, mut session, recorder, _guard, writeup_style) = if recovering {
            if self.is_shutting_down() || self.capture_active() {
                return Err(ControllerError::Busy(
                    "Finish the active recording before recovering a walkthrough.".into(),
                ));
            }
            let guard = self
                .backup_gate
                .try_acquire_activity(GateActivity::Dictation)?;
            let mut detail = self.prepare_walkthrough_audio(id, None)?;
            let session = ow_walkthrough::session::recover_session(&folder, false)?;
            detail.restore_session(&folder, &session);
            (detail, session, None, Some(guard), None)
        } else {
            let mut list = self
                .walkthroughs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
                return Ok(None);
            };
            let Some(recorder) = entry.recorder.take() else {
                return Ok(Some(entry.detail.clone()));
            };
            entry.observer = None;
            entry.detail.auto_mode = false;
            let session = entry
                .session
                .take()
                .ok_or_else(|| ControllerError::Busy("No capture session".into()))?;
            (
                entry.detail.clone(),
                session,
                Some(recorder),
                entry.recording_guard.take(),
                entry.writeup_style.take(),
            )
        };
        session.end();
        detail.notes_enabled = false;
        let prefs = self.core_settings_snapshot().walkthroughs;
        let saved = (|| -> ControllerResult<()> {
            let wav = folder.join(&session.audio_name);
            let samples = if let Some(mut recorder) = recorder {
                let audio = recorder.stop_and_finalize(Some(&wav))?;
                recorder.acknowledge_recording()?;
                let _ = std::fs::remove_dir(ow_audio::journal::recovery_directory(
                    &folder.join(ow_walkthrough::storage::AUDIO_NAME),
                ));
                detail.duration_sec = audio.duration_secs.ceil() as u64;
                audio.samples_16k
            } else {
                ow_audio::wav::read_wav_as_16k_mono_i16(&wav)?
            };
            // Narration always stays with the local speech backend.
            let backend = self.speech_router.local_backend();
            let options = TranscribeOptions {
                language: Some(self.get_settings().language),
                ..Default::default()
            };
            let board = session.storyboard();
            let marks = &board.cuts_s;
            let aligned = if !board.notes_s.is_empty() || marks.len() > 1 {
                ow_walkthrough::sections::decode_with_notes(
                    &samples,
                    16_000,
                    marks,
                    &board.notes_s,
                    |clip| {
                        if audible(clip) {
                            backend.transcribe(clip, &options, None).map(|t| t.text)
                        } else {
                            Ok(String::new())
                        }
                    },
                )?
            } else {
                let samples: Vec<_> = samples
                    .into_iter()
                    .map(|s| f32::from(s) / 32768.0)
                    .collect();
                let transcript = if audible(&samples) {
                    backend.transcribe(&samples, &options, None)?
                } else {
                    Default::default()
                };
                use ow_walkthrough::sections::TranscriptSegment;
                let segment = |text, start_s, end_s| TranscriptSegment {
                    text,
                    start_s,
                    end_s,
                    words: Vec::new(),
                };
                let segments: Vec<_> = if transcript.words.is_empty() {
                    transcript
                        .segments
                        .into_iter()
                        .map(|s| segment(s.text, s.start_s, s.end_s))
                        .collect()
                } else {
                    transcript
                        .words
                        .into_iter()
                        .map(|w| segment(w.text, w.start_s, w.end_s))
                        .collect()
                };
                if segments.is_empty() {
                    ow_walkthrough::sections::AlignedTranscript {
                        section_texts: vec![transcript.text],
                        notes: Vec::new(),
                    }
                } else {
                    ow_walkthrough::sections::split_transcript_by_marks(&segments, marks, &[])
                }
            };
            detail.apply_narration(board.arrange(aligned), |text| {
                self.prepare_personalized_text(
                    &text,
                    interactive.then_some(LiveSnippets {
                        focus: None,
                        personal_dictation: false,
                    }),
                )
                .map(|t| t.local().plain)
                .unwrap_or(text)
            });
            let spoken = detail.publish(&folder, &prefs)?;
            detail.refresh_spoken(&spoken)?;
            detail.status = "ready".into();
            detail.draft_audio_ready = None;
            detail.save_metadata(&folder)?;
            session.complete_draft(&folder)?;
            Ok(())
        })();
        if let Err(err) = saved {
            // Preserve the checkpoint on any failure, including local model
            // failures. A failed attempt must never report a successful copy.
            detail.status = "interrupted".into();
            detail.draft_audio_ready = Some(ow_walkthrough::session::draft_has_audio(&folder));
            self.replace_guide(&detail);
            return Err(ControllerError::InvalidInput(format!(
                "Walkthrough saved as a draft. {err}"
            )));
        }
        // The panel needs to distinguish the saved spoken draft from final delivery.
        // Keep the write-up registered through copying, including the spoken fallback.
        let writing = writeup_style
            .filter(|_| {
                self.core_settings_snapshot()
                    .walkthroughs
                    .walkthrough_write_up
                    && !self.is_shutting_down()
            })
            .map(|style| {
                (
                    style,
                    self.begin_writeup(id, uuid::Uuid::new_v4().to_string(), true),
                )
            });
        self.replace_guide(&detail);
        drop(publishing);
        let mut written_up = false;
        let mut write_up_error = None;
        if let Some((style, job)) = &writing {
            let outcome = match job {
                Ok(job) => job.run(id, style.clone(), None),
                Err(err) => Err(ControllerError::Busy(err.to_string())),
            };
            if self.is_shutting_down() {
                return Ok(Some(detail));
            }
            match outcome {
                Ok(Some(updated)) => {
                    detail = updated;
                    written_up = true;
                }
                Ok(None) => return Ok(None),
                Err(err) => {
                    // Cancellation leaves all earlier versions alone. Deliver
                    // the spoken document even if another version was selected.
                    detail.active_writeup_version = Some(1);
                    let reason = err.to_string();
                    let notice = if reason == "canceled" {
                        json!({"message":"AI write-up canceled. Saved the as-spoken walkthrough.", "tone":"info"})
                    } else {
                        json!({"message":format!("Walkthrough saved. Write-up failed: {reason}"), "tone":"warning"})
                    };
                    write_up_error = Some(reason);
                    self.emit_ui_event("toast", notice);
                }
            }
        }
        let mut delivery = None;
        if interactive && !self.is_shutting_down() {
            let mut paste_status = None;
            let settings = self.core_settings_snapshot();
            let format = settings.walkthroughs.walkthrough_copy_format;
            detail.export_format = walkthrough_format_to_ui(format).to_owned();
            if format == WalkthroughCopyFormat::AgentTask && settings.paste.auto_paste {
                // Capture the destination before notifying the desktop that the guide is ready.
                if let Some(target) = self.walkthrough_paste.begin() {
                    match self.walkthrough_for_copy(id, detail.active_writeup_version) {
                        Ok(result) => {
                            // Keep manual instructions available if the target rejects the attachment.
                            let (_, prompt) = result.clipboard(format);
                            detail.copied = Some(self.clipboard.write_text(&prompt).is_ok());
                            delivery = Some((target, result.pdf, prompt));
                        }
                        Err(err) => {
                            detail.copied = Some(false);
                            paste_status =
                                Some(format!("Couldn't open the saved walkthrough. {err}"));
                        }
                    }
                } else {
                    paste_status = Some("Walkthrough saved. Another paste is in progress.".into());
                }
            } else {
                detail.copied = Some(
                    match self.copy_walkthrough(id, format, detail.active_writeup_version) {
                        Ok(()) => true,
                        Err(err) => {
                            self.emit_ui_event("toast", json!({"message":format!("Walkthrough saved. Copy failed: {err}"), "tone":"warning"}));
                            false
                        }
                    },
                );
            }
            if let Some(message) = &paste_status {
                self.walkthrough_paste_warning(message.clone());
            }
            // The earlier ready update describes the saved transcript. Only now do
            // we know the delivered version, copy outcome and paste destination.
            self.present_walkthrough_ready(
                &detail,
                written_up,
                write_up_error,
                delivery.is_some(),
                paste_status,
            );
        }
        let (number, reference) = self.walkthrough_number(id);
        self.publish_event(
            AppEvent::WalkthroughFinished {
                folder: id.to_owned(),
                number,
                reference,
                shots: u32::try_from(detail.shot_count).unwrap_or(u32::MAX),
                duration_s: detail.duration_sec as f64,
                written_up,
            },
            None,
        );
        if let Some((target, file, prompt)) = delivery {
            self.send_walkthrough(target, file, prompt);
        }
        Ok(Some(detail))
    }

    pub fn copy_walkthrough(
        &self,
        id: &str,
        format: WalkthroughCopyFormat,
        version: Option<u32>,
    ) -> ControllerResult<()> {
        let result = self.walkthrough_for_copy(id, version)?;
        let (files, text) = result.clipboard(format);
        if files.is_empty() {
            self.clipboard.write_text(&text)?;
        } else {
            self.clipboard.write_files(&files, &text)?;
        }
        Ok(())
    }

    pub fn walkthrough_document_path(
        &self,
        id: &str,
        version: u32,
        action: WalkthroughDocumentAction,
    ) -> ControllerResult<PathBuf> {
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        Ok(detail.saved_document(&self.save_folders().captures, version, action)?)
    }

    fn walkthrough_for_copy(
        &self,
        id: &str,
        version: Option<u32>,
    ) -> ControllerResult<ow_walkthrough::session::WalkthroughResult> {
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        Ok(detail.result(
            &self.walkthrough_folder(id),
            version,
            &self.core_settings_snapshot().walkthroughs,
        )?)
    }

    pub fn update_walkthrough(
        &self,
        id: &str,
        patch: Value,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut detail) = self.get_walkthrough_detail(id) else {
            return Ok(None);
        };
        detail.require_editable()?;
        let previous = detail.clone();
        let folder = self.walkthrough_folder(id);
        if patch.get("expectedMarkdown").is_some() {
            detail.edit_writeup(&folder, &patch, &self.core_settings_snapshot().walkthroughs)?;
        } else if detail.review(&patch)? && detail.status == "ready" {
            let spoken = detail.publish(&folder, &self.core_settings_snapshot().walkthroughs)?;
            detail.refresh_spoken(&spoken)?;
        }
        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Ok(None);
        };
        if entry.session.is_some()
            && detail
                .shots
                .iter()
                .map(|s| &s.id)
                .ne(previous.shots.iter().map(|s| &s.id))
        {
            return Err(ControllerError::Busy("Use the live walkthrough controls to rearrange or remove screenshots while recording.".into()));
        }
        if entry.detail != previous {
            return Err(ControllerError::Busy(
                "The document changed; reopen Review".into(),
            ));
        }
        detail.save_metadata(&folder)?;
        entry.detail.clone_from(&detail);
        drop(list);
        self.event_emitter.emit(
            "walkthrough:updated",
            json!({
                "walkthroughId": detail.id,
                "shotCount": detail.shot_count,
                "status": detail.status,
            }),
        );
        Ok(Some(detail))
    }

    pub fn export_walkthrough(
        &self,
        id: &str,
        format: &str,
        output_path: Option<String>,
    ) -> ControllerResult<WalkthroughExportOutcome> {
        self.export_walkthrough_aligned(id, format, output_path, None)
    }

    // -----------------------------------------------------------------------
    // Upload File Transcription Queue
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn list_upload_jobs(&self) -> Vec<UiUploadJob> {
        self.upload_jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, cancel)| !cancel.is_canceled())
            .map(|(job, _)| job.clone())
            .collect()
    }

    fn publish_upload(&self, job: &UiUploadJob) {
        let mut queue = self
            .upload_jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((row, cancel)) = queue.iter_mut().find(|(row, _)| row.id == job.id) {
            if cancel.is_canceled() {
                return;
            }
            row.clone_from(job);
        } else {
            return;
        }
        drop(queue);
        self.event_emitter.emit(
            "upload:progress",
            json!({
                "jobId":job.id,"status":job.status,"progress":job.progress,
                "fileName":job.file_name, "durationSec":job.duration_sec,
                "fileSizeBytes":job.file_size_bytes, "combined":job.combined,
                "transcript":job.transcript,"rawTranscript":job.raw_transcript,"error":job.error,
            }),
        );
    }

    pub fn enqueue_upload_files(
        &self,
        files: Vec<UiUploadFileInput>,
        model_id: String,
    ) -> ControllerResult<Vec<UiUploadJob>> {
        self.enqueue_upload_batch(files, model_id, Default::default())
    }

    pub fn enqueue_upload_batch(
        &self,
        files: Vec<UiUploadFileInput>,
        model_id: String,
        options: ow_engine::batch::UploadOptions,
    ) -> ControllerResult<Vec<UiUploadJob>> {
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "OpenWhisper is shutting down.".to_owned(),
            ));
        }
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;
        let profile = match options.profile_id.trim() {
            "" | "standard-cleanup" => None,
            id => Some(
                find_cleanup_profile(&self.settings_json(), id).ok_or_else(|| {
                    ControllerError::NotFound("Cleanup profile no longer exists.".to_owned())
                })?,
            ),
        };
        let request = options.request(files.iter().map(|file| file.file_name.clone()));
        let group_cancel = request.combine().then(CancellationSource::new);
        let mut batch = {
            let _change = self
                .runtime_change
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.check_desktop_maintenance()?;
            let settings = self.get_settings();
            if runtime_discovery::normalize_component_id(&model_id) != settings.selected_model_id {
                return Err(ControllerError::InvalidInput(
                    "The selected speech model changed. Check the provider before uploading."
                        .into(),
                ));
            }
            let status = self.get_runtime_status();
            if !status.ready {
                return Err(ControllerError::Busy(status.message));
            }
            let batch: Vec<_> = files
                .into_iter()
                .map(|file| {
                    let job = UiUploadJob {
                        id: format!(
                            "upl-{}",
                            file.request_id
                                .as_deref()
                                .and_then(|id| Uuid::parse_str(id).ok())
                                .unwrap_or_else(Uuid::new_v4)
                        ),
                        file_name: file.file_name,
                        file_size_bytes: file.file_size_bytes,
                        duration_sec: None,
                        combined: request.combine(),
                        raw_transcript: None,
                        status: "queued".into(),
                        progress: 0,
                        model_id: settings.selected_model_id.clone(),
                        transcript: None,
                        error: None,
                        created_at: Utc::now().to_rfc3339(),
                    };
                    (
                        job,
                        group_cancel.clone().unwrap_or_default(),
                        file.file_path,
                    )
                })
                .collect();
            let mut jobs = self
                .upload_jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut ids: std::collections::HashSet<_> =
                jobs.iter().map(|(job, _)| &job.id).collect();
            if batch.iter().any(|(job, _, _)| !ids.insert(&job.id)) {
                return Err(ControllerError::InvalidInput(
                    "Duplicate upload request.".into(),
                ));
            }
            jobs.splice(
                0..0,
                batch
                    .iter()
                    .map(|(job, cancel, _)| (job.clone(), cancel.clone())),
            );
            batch
        };
        for (job, _, _) in &batch {
            self.publish_upload(job);
        }
        let mut created = Vec::with_capacity(batch.len());
        for group in request.groups() {
            let cancel = self
                .root_speech_cancel
                .token()
                .linked(&batch[group.start].1);
            let last = group.end - 1;
            let result = request
                .transcribe_group(group.clone(), |index| {
                    cancel.check().map_err(|err| err.to_string())?;
                    let (job, _, path) = &mut batch[index];
                    job.status = "transcribing".into();
                    job.progress = 5;
                    self.publish_upload(job);
                    let path = path
                        .as_deref()
                        .map(Path::new)
                        .filter(|p| p.is_file())
                        .ok_or("File unavailable. Browse to select the recording again.")?;
                    if let Ok(meta) = path.metadata() {
                        job.file_size_bytes = meta.len();
                    }
                    let (text, duration_s) = self.transcribe_upload_path(
                        path,
                        &job.id,
                        &cancel,
                        options.decode_on_host,
                    )?;
                    job.duration_sec = Some(duration_s);
                    job.progress = 95;
                    self.publish_upload(job);
                    Ok(ow_engine::batch::DecodedPart {
                        text,
                        duration_s,
                        file_size: job.file_size_bytes,
                    })
                })
                .and_then(|transcript| {
                    let (job, _, path) = &mut batch[last];
                    let (text, entry_id) = self.finish_upload(
                        job,
                        path.as_deref(),
                        &transcript,
                        profile.as_ref(),
                        !options.profile_id.trim().is_empty(),
                        &cancel,
                    )?;
                    if let Some(eid) = entry_id {
                        self.event_emitter
                            .emit("history:changed", json!({"action":"created","entryId":eid}));
                    }
                    // A combined transcript belongs to the batch. Only carry it once over IPC.
                    job.transcript = Some(text);
                    job.raw_transcript = Some(transcript.raw_text);
                    Ok(())
                });
            if cancel.is_canceled() {
                let ids: std::collections::HashSet<_> =
                    batch[group].iter().map(|(job, _, _)| &job.id).collect();
                self.upload_jobs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|(row, _)| !ids.contains(&row.id));
                continue;
            }
            for (job, _, _) in &mut batch[group] {
                match &result {
                    Ok(()) => {
                        job.status = "completed".into();
                        job.progress = 100;
                    }
                    Err(error) => {
                        job.status = "failed".into();
                        job.error = Some(error.clone());
                    }
                }
                self.publish_upload(job);
                created.push(job.clone());
            }
        }
        Ok(created)
    }

    pub fn remove_upload_job(&self, id: &str) -> bool {
        let mut jobs = self
            .upload_jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pos) = jobs.iter().position(|(job, _)| job.id == id) else {
            return false;
        };
        let (job, cancel) = &jobs[pos];
        if matches!(job.status.as_str(), "queued" | "transcribing") {
            // Keep the route pinned until the worker observes cancellation.
            cancel.cancel();
        } else {
            jobs.remove(pos);
        }
        true
    }

    // -----------------------------------------------------------------------
    // Backup, Restore, Updates, Remote Status, Diagnostics
    // -----------------------------------------------------------------------

    pub fn inspect_backup(&self, path: &Path) -> ControllerResult<BackupInspection> {
        Ok(db_inspect_backup(path)?)
    }

    /// UI-facing camelCase `BackupArchiveInfo` wrapper for `create_backup` IPC.
    pub fn create_backup_info(
        &self,
        destination: Option<PathBuf>,
        include_recordings: bool,
    ) -> ControllerResult<BackupArchiveInfo> {
        let inspection = self.create_backup(destination, include_recordings)?;
        Ok(inspection.to_archive_info())
    }

    /// UI-facing camelCase `BackupArchiveInfo` wrapper for `inspect_backup` IPC.
    pub fn inspect_backup_info(&self, path: &Path) -> ControllerResult<BackupArchiveInfo> {
        let inspection = self.inspect_backup(path)?;
        Ok(inspection.to_archive_info())
    }

    pub fn stage_restore(&self, path: &Path) -> ControllerResult<RestoreStageOutcome> {
        let _guard = self
            .backup_gate
            .try_acquire_backup(BackupOperation::Restore)?;
        let StagedRestore {
            stage_dir,
            stage_name,
            inspection,
        } = db_stage_restore(path, &self.paths.data_dir)?;
        Ok(RestoreStageOutcome {
            stage_name,
            stage_dir: stage_dir.display().to_string(),
            restart_required: true,
            inspection,
        })
    }

    /// Stage a sanitized backup restore returning `{ staged, message }` matching `ui/src/lib/ipc.ts`.
    pub fn stage_backup_restore(
        &self,
        path: &Path,
    ) -> ControllerResult<StageBackupRestoreResponse> {
        let outcome = self.stage_restore(path)?;
        Ok(StageBackupRestoreResponse {
            staged: true,
            message: format!(
                "Staged sanitized restore '{}' into {}. Restart OpenWhisper to apply atomically.",
                outcome.stage_name, outcome.stage_dir
            ),
        })
    }

    /// Stage a one-way sanitized import from an existing OpenWhisper data directory.
    pub fn import_openwhisper_data(
        &self,
        source_path: &Path,
        folders: ow_db::import::ImportFolders,
    ) -> ControllerResult<ImportOpenWhisperDataResponse> {
        let _guard = self
            .backup_gate
            .try_acquire_backup(BackupOperation::Import)?;
        let opts = ImportOptions {
            folders,
            cancel: Some(Arc::clone(&self.root_cancel_flag)),
            pid_is_alive: ow_platform::process::pid_is_alive,
            ..ImportOptions::default()
        };
        let report = stage_import(source_path, &self.paths.data_dir, &opts)?;

        // Staging does not change the active profile. Startup switches profiles.
        Ok(ImportOpenWhisperDataResponse {
            imported_entries: report.history_entries,
            imported_meetings: report.meetings,
            imported_dictionary: report.dictionary_terms,
            warnings: report.warnings,
        })
    }

    /// Search on the desktop's actual LAN interfaces and Tailscale in parallel.
    pub async fn scan_remote_hosts(&self, sweep: bool) -> Vec<UiRemoteDiscoveredHost> {
        let own = self.servers.remote_host_info().map(|(_, fp, _, _)| fp);
        let interfaces = tokio::task::spawn_blocking(lan_interfaces)
            .await
            .unwrap_or_default();
        ow_remote::nearby::scan(&self.servers.tailnet, &interfaces, sweep, own.as_deref()).await
    }

    pub(crate) fn update_feed() -> FeedConfig {
        let override_env = std::env::var(UPDATE_FEED_URL_ENV).ok();
        FeedConfig::resolve(UpdateSource::None, override_env.as_deref())
    }

    fn start_update_schedule(self: &Arc<Self>) {
        let settings = Arc::clone(&self.settings);
        let weak = Arc::downgrade(self);
        if let Err(err) = self.update_schedule.start(
            &Self::update_feed(),
            move || {
                settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .updates
                    .clone()
            },
            move || {
                let Some(ctrl) = weak.upgrade().filter(|ctrl| !ctrl.is_shutting_down()) else {
                    return;
                };
                match ctrl.run_update_check() {
                    Ok(result) => ctrl.event_emitter.emit("updates:checked", json!(result)),
                    Err(err) => {
                        warn!("Automatic update check failed: {err}");
                        ctrl.event_emitter.emit("updates:failed", Value::Null);
                    }
                }
            },
        ) {
            warn!("Could not schedule update checks: {err}");
        }
    }

    /// The explicit Check now action always runs, even with automatic checks off.
    pub fn check_for_updates(&self) -> ControllerResult<UpdateCheckOutcome> {
        let result = self.run_update_check();
        self.update_schedule.manual_check_finished();
        result
    }

    fn run_update_check(&self) -> ControllerResult<UpdateCheckOutcome> {
        self.update_offer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let current_version = AppInfo::current().version;
        let beta_channel = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .updates
            .update_beta_track_enabled;
        let track = if beta_channel {
            ReleaseTrack::Beta
        } else {
            ReleaseTrack::Stable
        };
        let channel = match track {
            ReleaseTrack::Stable => "stable",
            ReleaseTrack::Beta => "beta",
        };
        let config = Self::update_feed();
        if !config.has_source() {
            return Ok(UpdateCheckOutcome {
                current_version: current_version.clone(),
                latest_version: current_version,
                update_available: false,
                channel: channel.to_owned(),
                source_configured: false,
                release_notes: "No release update feed configured for this build.".to_owned(),
                checked_at: Utc::now().to_rfc3339(),
                download_url: None,
                sha256: None,
                staged_components: Vec::new(),
            });
        }

        let result = ReqwestFeedClient::new().and_then(|http| {
            let mut client = ReleaseFeedClient::new(&http, config.clone());
            let now_unix_s = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            client.fetch_latest(track, now_unix_s)
        });
        let checked_at = Utc::now();
        if !self.is_shutting_down() {
            // Keep the live schedule even on a read-only profile. Do not hold the
            // settings lock during HTTP or replace edits made while it was pending.
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            record_check(&mut guard.updates, beta_channel, result.is_ok(), checked_at);
            if self.persist_settings
                && let Err(err) = save_settings_atomic(&self.paths.settings_file(), &guard)
            {
                warn!("Could not save update check time: {err}");
            }
        }
        let release = result?;
        let update_available = is_newer_version(&release.version, &current_version);
        let release_notes = if !release.notes.trim().is_empty() {
            release.notes.clone()
        } else if update_available {
            format!("OpenWhisper {} is available.", release.version)
        } else {
            format!("OpenWhisper {current_version} is up to date.")
        };
        // This command installs a verified native ZIP. Never send an installer
        // EXE to the archive extractor, or authorize an unverified URL from IPC.
        let offer =
            ow_platform::updater::ArchiveOffer::checked(config, track, &release, &current_version);
        let (download_url, sha256) = offer
            .as_ref()
            .map(|o| {
                (
                    Some(o.asset().download_url.clone()),
                    o.asset().sha256.clone(),
                )
            })
            .unwrap_or((None, None));
        *self
            .update_offer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = offer;

        Ok(UpdateCheckOutcome {
            current_version,
            latest_version: release.version,
            update_available,
            channel: channel.to_owned(),
            source_configured: true,
            release_notes,
            checked_at: checked_at.to_rfc3339(),
            download_url,
            sha256,
            staged_components: self
                .list_components()
                .into_iter()
                .filter(|c| c.restart_required)
                .map(|c| StagedComponentInfo {
                    id: c.id,
                    name: c.name,
                    version: c.version,
                    requires_restart: c.restart_required,
                })
                .collect(),
        })
    }

    #[must_use]
    pub fn get_diagnostics(&self) -> DiagnosticsSummary {
        let app = AppInfo::current();
        let cred_status = self.credential_store.status();
        let components = self.list_components();
        let installed_components: Vec<String> = components
            .iter()
            .filter(|c| c.status == "installed")
            .map(|c| c.id.clone())
            .collect();
        let staged_restarts_pending = components.iter().filter(|c| c.restart_required).count();
        let db_bytes = std::fs::metadata(self.paths.database_file()).map_or(0, |m| m.len());
        let db_size_mb = ((db_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
        let runtime_ready = self.speech_scheduler.runtime_info().state == ReadyState::Ready;

        DiagnosticsSummary {
            version: app.version,
            platform: app.platform,
            packaged: crate::bootstrap::is_packaged_install(None),
            data_root: self.paths.data_dir.display().to_string(),
            db_size_mb,
            database_open: self.database.is_open(),
            schema_version: self.database.schema_version().unwrap_or(0),
            runtime_ready,
            staged_restarts_pending,
            credential_backend: cred_status.backend_name,
            credential_available: cred_status.available,
            installed_components,
            pending_update_error: self.pending_update_error(),
            bootstrap_warnings: self.bootstrap_report.warnings.clone(),
        }
    }

    // -----------------------------------------------------------------------
    // Phase 7: OS Credential Store API Keys (never persisted in AppSettings!)
    // -----------------------------------------------------------------------

    /// Report configured status (without exposing secret values) for all supported AI providers.
    #[must_use]
    pub fn list_api_key_status(&self) -> Vec<ApiKeyStatus> {
        let service = AppIdentity::openwhisper().credential_service;
        let providers = [
            "openai",
            "openrouter",
            "anthropic",
            "google",
            "groq",
            "typesafe",
        ];
        providers
            .iter()
            .map(|&provider| {
                let cred_name = api_key_credential_name(provider);
                let env_name = default_env_var_for_provider(provider);
                let in_keyring = self
                    .credential_store
                    .has(service, &cred_name)
                    .unwrap_or(false)
                    || env_name
                        .is_some_and(|e| self.credential_store.has(service, e).unwrap_or(false));
                if in_keyring {
                    ApiKeyStatus {
                        provider: provider.to_owned(),
                        configured: true,
                        source: "keyring".to_owned(),
                    }
                } else if env_name
                    .and_then(|e| std::env::var(e).ok())
                    .is_some_and(|v| !v.trim().is_empty())
                {
                    ApiKeyStatus {
                        provider: provider.to_owned(),
                        configured: true,
                        source: "env".to_owned(),
                    }
                } else {
                    ApiKeyStatus {
                        provider: provider.to_owned(),
                        configured: false,
                        source: "none".to_owned(),
                    }
                }
            })
            .collect()
    }

    fn refresh_cloud_credentials(&self) {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let settings = self.core_settings_snapshot();
        if settings.speech.selected_model == "api" {
            self.sync_speech_route_from_settings(&settings);
            self.event_emitter
                .emit("speech:status", json!(self.get_runtime_status()));
        }
    }

    /// Store an API key in the OS credential store (never written to `openwhisper_settings.json`).
    pub fn set_api_key(
        &self,
        provider: &str,
        api_key: &str,
    ) -> ControllerResult<ApiKeyMutationResult> {
        let normalized = normalize_api_provider(provider);
        let trimmed = api_key.trim();
        if normalized.is_empty() || trimmed.is_empty() {
            return Ok(ApiKeyMutationResult { ok: false });
        }
        let service = AppIdentity::openwhisper().credential_service;
        let cred_name = api_key_credential_name(&normalized);
        self.credential_store.set(service, &cred_name, trimmed)?;
        if normalized == "openai" {
            self.refresh_cloud_credentials();
        }
        Ok(ApiKeyMutationResult { ok: true })
    }

    /// Remove a stored API key from the OS credential store.
    pub fn delete_api_key(&self, provider: &str) -> ControllerResult<ApiKeyMutationResult> {
        let normalized = normalize_api_provider(provider);
        if normalized.is_empty() {
            return Ok(ApiKeyMutationResult { ok: false });
        }
        let service = AppIdentity::openwhisper().credential_service;
        let cred_name = api_key_credential_name(&normalized);
        let _ = self.credential_store.remove(service, &cred_name)?;
        if let Some(env_name) = default_env_var_for_provider(&normalized) {
            let _ = self.credential_store.remove(service, env_name);
        }
        if normalized == "openai" {
            self.refresh_cloud_credentials();
        }
        Ok(ApiKeyMutationResult { ok: true })
    }

    /// Verify a stored API key against its provider endpoint via [`TextLlmClient::verify_key`].
    pub async fn verify_api_key(
        &self,
        provider: &str,
        base_url: Option<String>,
    ) -> ApiKeyVerifyResult {
        let normalized = normalize_api_provider(provider);
        if normalized.is_empty() {
            return ApiKeyVerifyResult {
                valid: false,
                message: "Provider name must not be empty.".to_owned(),
                models_count: None,
            };
        }

        let mut profile = llm_profiles::builtin_profile(&normalized).unwrap_or_else(|| {
            llm_profiles::TextLlmProfile {
                id: normalized.clone(),
                name: provider.trim().to_owned(),
                kind: normalized.clone(),
                base_url: base_url.clone(),
                api_key_env: default_env_var_for_provider(&normalized)
                    .unwrap_or("OPENAI_API_KEY")
                    .to_owned(),
                builtin: false,
                model_metadata: None,
                protocol: llm_profiles::LlmProtocol::Chat,
            }
        });
        if let Some(url) = base_url.filter(|u| !u.trim().is_empty()) {
            profile.base_url = Some(url);
        }

        let api_key = match self.resolve_provider_api_key(&normalized, Some(&profile.api_key_env)) {
            Some(k) => k,
            None if !profile.requires_api_key() => llm_profiles::AUTH_FREE_API_KEY.to_owned(),
            None => {
                return ApiKeyVerifyResult {
                    valid: false,
                    message: format!("No API key stored in OS Credential Manager for {provider}."),
                    models_count: None,
                };
            }
        };

        let Some(ref llm) = self.llm_client else {
            return ApiKeyVerifyResult {
                valid: false,
                message: "HTTP LLM client is unavailable.".to_owned(),
                models_count: None,
            };
        };

        let cancel = AiCancelToken::new();
        let check = llm.verify_key(&profile, &api_key, &cancel).await;
        if !check.ok {
            return ApiKeyVerifyResult {
                valid: false,
                message: check.detail,
                models_count: None,
            };
        }
        let models_count = llm
            .list_models(&profile, &api_key, None, &cancel)
            .await
            .ok()
            .map(|m| m.len());
        ApiKeyVerifyResult {
            valid: true,
            message: check.detail,
            models_count,
        }
    }

    // -----------------------------------------------------------------------
    // Phase 7: Component Management, Adoption & GPU Crash Offer
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn list_components(&self) -> Vec<UiComponentInfo> {
        runtime_discovery::list_all_components(&self.paths, &self.component_store)
    }

    pub fn download_component(
        &self,
        component_id: &str,
        hf_consent_accepted: bool,
    ) -> DownloadComponentResult {
        let Some(transfer) = self
            .model_jobs
            .local(runtime_discovery::normalize_component_id(component_id))
        else {
            return DownloadComponentResult {
                started: false,
                status: "busy".into(),
                message: "This item is already being downloaded.".into(),
            };
        };
        self.start_tracked_download(component_id, hf_consent_accepted, transfer)
    }

    pub fn remove_component(&self, component_id: &str) -> RemoveComponentResult {
        let Some(_claim) = self
            .model_jobs
            .local(runtime_discovery::normalize_component_id(component_id))
        else {
            return RemoveComponentResult {
                removed: false,
                restart_required: false,
                message: "Wait for this download to finish before removing it.".into(),
            };
        };
        if self
            .speech_router
            .local_backend()
            .runtime_info()
            .model_key
            .as_deref()
            == Some(runtime_discovery::normalize_component_id(component_id))
        {
            return RemoveComponentResult {
                removed: false,
                restart_required: false,
                message: "Select a different local model before removing the loaded model.".into(),
            };
        }
        runtime_discovery::remove_component_by_id(component_id, &self.paths, &self.component_store)
    }

    pub fn adopt_existing_models(&self, source_dir: &str) -> AdoptModelsResult {
        if let Err(reason) = ow_platform::edition::require_local_speech() {
            return AdoptModelsResult {
                adopted_runtimes: 0,
                adopted_models: 0,
                warnings: vec![reason],
            };
        }
        let Some(_claim) = self.model_jobs.local("adopt-existing-models") else {
            return AdoptModelsResult {
                adopted_runtimes: 0,
                adopted_models: 0,
                warnings: vec!["OpenWhisper is quitting or already importing models.".into()],
            };
        };
        let result = runtime_discovery::adopt_existing_from_dir(
            source_dir,
            &self.paths,
            &self.component_store,
            &self.root_platform_cancel,
        );
        self.reload_runtime();
        result
    }

    /// Inspect crash logs for a previous-session GPU speech runtime crash and emit `"gpu:crash_offer"`
    /// if eligible (`a03-cpu-runtime-offer-after-crash`).
    pub fn check_gpu_crash_offer(&self) -> Option<GpuCrashOffer> {
        let settings = self.core_settings_snapshot();
        let offer = runtime_discovery::detect_gpu_crash_offer(&self.paths, &settings)?;
        self.event_emitter.emit(
            "gpu:crash_offer",
            json!({
                "crashModule": offer.crash_module,
                "crashTime": offer.crash_time,
                "message": offer.message,
            }),
        );
        *self
            .pending_gpu_crash_offer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(offer.clone());
        Some(offer)
    }

    /// Dismiss (or accept) the GPU crash offer, persisting `<crash_log>.offered` so it never re-appears
    /// for the same crash (`a03-cpu-runtime-offer-after-crash`).
    pub fn dismiss_gpu_crash_offer(
        &self,
        switch_to_cpu: bool,
    ) -> ControllerResult<DismissGpuCrashOfferResult> {
        let pending = self
            .pending_gpu_crash_offer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(offer) = pending {
            if let Err(err) = runtime_discovery::mark_gpu_crash_offered(&offer) {
                warn!("Failed to persist GPU crash .offered marker: {err}");
            }
        } else {
            // Even if check_gpu_crash_offer wasn't cached yet, mark any active crash log offered.
            let settings = self.core_settings_snapshot();
            if let Some(offer) = runtime_discovery::detect_gpu_crash_offer(&self.paths, &settings) {
                let _ = runtime_discovery::mark_gpu_crash_offered(&offer);
            }
        }

        if switch_to_cpu {
            let _ = self.update_settings(UiAppSettingsPatch {
                compute_device: Some("cpu".to_owned()),
                ..UiAppSettingsPatch::default()
            })?;
            Ok(DismissGpuCrashOfferResult {
                switched: true,
                runtime: "cpu".to_owned(),
            })
        } else {
            let current = self.get_settings().compute_device;
            Ok(DismissGpuCrashOfferResult {
                switched: false,
                runtime: current,
            })
        }
    }

    // -----------------------------------------------------------------------
    // Phase 7: Real WAV Audio Playback (`ow_audio::AudioPlayer`)
    // -----------------------------------------------------------------------

    fn emit_audio_playback(&self, st: &ow_audio::PlaybackState) {
        self.event_emitter.emit(
            "audio:playback",
            json!({
                "playing": st.playing,
                "path": st.path.as_ref().map(|p| p.display().to_string()),
                "positionMs": st.position_ms,
                "durationMs": st.duration_ms,
            }),
        );
    }

    fn resolve_audio_path(&self, raw_path: &str) -> PathBuf {
        let p = PathBuf::from(raw_path.trim());
        if p.is_absolute() || p.exists() {
            p
        } else {
            self.paths.data_dir.join(p)
        }
    }

    pub fn audio_playback_play(
        &self,
        path: &str,
        start_ms: u64,
    ) -> ControllerResult<AudioPlaybackPlayResult> {
        let resolved = self.resolve_audio_path(path);
        let st = self.audio_player.load_and_play(&resolved, start_ms)?;
        self.emit_audio_playback(&st);
        Ok(AudioPlaybackPlayResult {
            playing: st.playing,
            duration_ms: st.duration_ms,
            position_ms: st.position_ms,
            path: st
                .path
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| path.to_owned()),
        })
    }

    pub fn audio_playback_pause(&self) -> AudioPlaybackPauseResult {
        let st = self.audio_player.pause();
        self.emit_audio_playback(&st);
        AudioPlaybackPauseResult {
            playing: st.playing,
            position_ms: st.position_ms,
        }
    }

    pub fn audio_playback_seek(
        &self,
        position_ms: u64,
    ) -> ControllerResult<AudioPlaybackSeekResult> {
        let st = self.audio_player.seek(position_ms)?;
        self.emit_audio_playback(&st);
        Ok(AudioPlaybackSeekResult {
            position_ms: st.position_ms,
        })
    }

    pub fn audio_playback_stop(&self) -> AudioPlaybackStopResult {
        self.audio_player.stop();
        let st = self.audio_player.state();
        self.emit_audio_playback(&st);
        AudioPlaybackStopResult { stopped: true }
    }

    #[must_use]
    pub fn audio_playback_state(&self) -> AudioPlaybackState {
        let st = self.audio_player.state();
        AudioPlaybackState {
            playing: st.playing,
            path: st.path.map(|p| p.display().to_string()),
            position_ms: st.position_ms,
            duration_ms: st.duration_ms,
        }
    }

    // -----------------------------------------------------------------------
    // Phase 7: Ephemeral Desktop Consent & Background Servers
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn respond_consent(&self, request_id: &str, approved: bool) -> RespondConsentResult {
        let ok = self.desktop_consent_gate.respond(request_id, approved);
        RespondConsentResult { ok }
    }

    #[must_use]
    pub fn get_server_statuses(&self) -> ServerStatuses {
        let settings = self.core_settings_snapshot();
        self.servers.statuses(&settings)
    }

    pub(crate) fn copy_reviewed_log(&self, bytes: &[u8]) -> Result<(), String> {
        self.clipboard
            .write_text(&String::from_utf8_lossy(bytes))
            .map_err(|e| e.to_string())
    }

    pub fn copy_mcp_setup(
        &self,
        kind: ow_automation::mcp::setup::McpSetupKind,
        expected_url: &str,
    ) -> Result<(), String> {
        self.servers
            .copy_mcp_setup(kind, expected_url, self.clipboard.as_ref())
    }

    pub async fn configure_meeting_agent(
        self: &Arc<Self>,
        action: ow_automation::mcp::setup::MeetingAgentAction,
    ) -> Result<ow_automation::mcp::setup::MeetingAgentAccess, String> {
        self.servers
            .configure_meeting_agent(self, action, self.clipboard.as_ref())
            .await
    }

    pub async fn set_server_enabled(
        self: &Arc<Self>,
        server: &str,
        enabled: bool,
    ) -> ControllerResult<SetServerEnabledResult> {
        self.servers
            .set_server_enabled(self, server, enabled)
            .await
            .map_err(ControllerError::InvalidInput)
    }

    pub async fn open_meeting_dashboard(
        self: &Arc<Self>,
        meeting_id: &str,
    ) -> ControllerResult<MeetingDashboardLinks> {
        let mut links = self
            .servers
            .ensure_meeting_dashboard(self)
            .await
            .map_err(ControllerError::InvalidInput)?;
        let trimmed = meeting_id.trim();
        if !trimmed.is_empty()
            && trimmed != "live"
            && self.meeting_engine.active_meeting_id().as_deref() != Some(trimmed)
        {
            let append_query = |url: &str| -> String {
                let Ok(mut url) = tauri::Url::parse(url) else {
                    return String::new();
                };
                url.query_pairs_mut().append_pair("history", trimmed);
                url.into()
            };
            links.host_url = append_query(&links.host_url);
            links.guest_url = append_query(&links.guest_url);
        }
        Ok(links)
    }

    // -----------------------------------------------------------------------
    // Bounded Shutdown (`a03-quit-aborts-http`)
    // -----------------------------------------------------------------------

    /// Execute the ordered [`ShutdownPlan`] once, canceling in-flight tasks, stopping
    /// recorder/hotkeys/speech/meeting/remote subsystems, and cleanly checkpointing & closing SQLite.
    pub fn shutdown(&self) -> ShutdownReport {
        let started = Instant::now();
        self.cancel_meeting_setup();
        self.walkthrough_paste.shutdown();
        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.shutting_down = true;
            });
        }

        let mut plan = self
            .shutdown_plan
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let report = plan.execute_with(|task| {
            info!(step = ?task.step, task = %task.name, "Executing shutdown step");
            match task.step {
                ShutdownStep::CancelRoot => {
                    self.root_cancel_flag.store(true, Ordering::Release);
                    if let Some(job) = self.walkthrough_writing() {
                        self.cancel_walkthrough_writeup(&job.id, &job.operation);
                    }
                    self.update_schedule.stop();
                    self.root_speech_cancel.cancel();
                    self.root_platform_cancel.cancel();
                    self.desktop_consent_gate.cancel_all();
                    let _ = self
                        .single_instance_server
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    Ok(())
                }
                ShutdownStep::CancelTranscription => {
                    let _ = self.speech_scheduler.cancel_active_lease();
                    self.speech_scheduler.cancel_all();
                    Ok(())
                }
                ShutdownStep::MeetingRuntime => {
                    self.stop_meeting_live_monitor();
                    if self.meeting_engine.is_active() {
                        let engine = Arc::clone(&self.meeting_engine);
                        let cancel = self.root_speech_cancel.token();
                        let _ = run_future_sync(async move {
                            let _ =
                                tokio::time::timeout(Duration::from_secs(3), engine.end(&cancel))
                                    .await;
                        });
                    }
                    self.release_meeting_engine_lease();
                    Ok(())
                }
                ShutdownStep::HotkeyManager => {
                    self.hotkey_runtime.stop(self);
                    Ok(())
                }
                ShutdownStep::Recorder => {
                    let _ = self.stop_mic_test();
                    *self
                        .active_recording_id
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                    let mut recorder = self
                        .recorder
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if recorder.is_recording() {
                        let _ = recorder.cancel();
                    }
                    self.audio_player.stop();
                    Ok(())
                }
                ShutdownStep::Streaming => {
                    let mut preview = self
                        .streaming_preview
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(rec_id) = preview.active_recording_id().map(ToOwned::to_owned) {
                        preview.cancel_recording(&rec_id);
                    }
                    Ok(())
                }
                ShutdownStep::RemoteEngine => {
                    self.peer_history_store.close_session();
                    self.peer_mcp_manager.revoke();
                    self.servers.stop_all_sync();
                    Ok(())
                }
                ShutdownStep::Persistence => {
                    self.auto_paste
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .complete_pending_restore();
                    if self.database.is_open()
                        && let Err(err) = self.database.checkpoint(CheckpointMode::Truncate)
                    {
                        warn!("SQLite checkpoint warning on shutdown: {err}");
                    }
                    Ok(())
                }
                ShutdownStep::Database => {
                    if self.database.is_open() {
                        self.database
                            .close()
                            .map_err(|err| format!("database close failed: {err}"))?;
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        });
        drop(plan);
        if !report.executed.is_empty() {
            self.diagnostics
                .record(&[("shutdown_s", started.elapsed().as_secs_f64())]);
            self.diagnostics.close();
        }
        report
    }
}

// ---------------------------------------------------------------------------
// Conversion Helpers (`ow-core` / `ow-db` <-> `ui/src/lib/ipc.ts` 1:1)
// ---------------------------------------------------------------------------

fn meeting_mode_notice(s: &AppSettings) -> Option<ow_core::settings::MeetingModeNotice> {
    #[cfg(target_os = "macos")]
    let major = {
        use ow_audio::backend::{DefaultMacOsLoopbackProbe, MacOsLoopbackProbe};
        static VERSION: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
        *VERSION.get_or_init(|| DefaultMacOsLoopbackProbe.macos_major_version())
    };
    #[cfg(not(target_os = "macos"))]
    let major = None;
    s.meeting_mode_notice(std::env::consts::OS, std::env::consts::ARCH, major)
}

fn core_settings_to_ui(s: &AppSettings, languages: DictationLanguages) -> UiAppSettings {
    let retention_mode = match s.audio.recording_retention_mode {
        RecordingRetentionMode::KeepAll => "unlimited",
        RecordingRetentionMode::Custom => "count",
        RecordingRetentionMode::SizeLimit => "size",
    }
    .to_owned();

    let audio_input_device_id = s
        .audio
        .audio_input_device
        .as_ref()
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let audio_input_priority = s
        .audio
        .audio_input_priority
        .iter()
        .filter_map(Value::as_str)
        .map(ToOwned::to_owned)
        .collect();

    let selected_backend = map_core_backend_to_ui(&s.speech.selected_model).to_owned();
    let selected_model_id = match selected_backend.as_str() {
        "openai_api" => s
            .speech
            .local_asr_models
            .get("api")
            .cloned()
            .unwrap_or_else(|| "gpt-4o-transcribe".to_owned()),
        "remote" => "remote".to_owned(),
        _ => catalog::selected_model_for_backend(s, &s.speech.selected_model)
            .unwrap_or_else(|_| "parakeet-v3".to_owned()),
    };
    let compute_device = catalog::selected_device_for_backend(s, &s.speech.selected_model);

    let hf_access_policy = match s.speech.hf_access_policy {
        HfAccessPolicy::Ask => "ask",
        HfAccessPolicy::Always => "always",
        HfAccessPolicy::Never => "offline",
    }
    .to_owned();

    let hotkeys = s.resolved_hotkeys(ow_core::TargetOs::current());
    let shortcut = |id: &str| hotkeys.get(id).cloned().unwrap_or_default();
    let record_toggle_hotkey = shortcut("record_toggle");
    let command_mode_hotkey = shortcut("command_mode");
    let meeting_toggle_hotkey = shortcut("meeting_toggle");
    let walkthrough_hotkey = shortcut("walkthrough");
    // Early Rust builds used walkthrough_capture only to take a screenshot.
    // Never turn that saved shortcut into a microphone toggle.
    let screenshot_hotkey = s
        .hotkeys
        .hotkeys
        .as_ref()
        .and_then(|keys| {
            keys.get("screenshot")
                .or_else(|| keys.get("walkthrough_capture"))
        })
        .cloned()
        .unwrap_or_else(|| shortcut("screenshot"));

    let record_mode = match s.audio.recording_trigger_mode {
        RecordingTriggerMode::Toggle => "toggle",
        RecordingTriggerMode::PushHold => "hold",
    }
    .to_owned();

    let theme_mode = match s.appearance.ui_theme {
        UiTheme::Light => "light",
        UiTheme::System => "system",
        UiTheme::Dark | UiTheme::Omarchy => "dark",
    }
    .to_owned();

    let accent_color = s
        .extra
        .get("ui_accent_color")
        .and_then(Value::as_str)
        .unwrap_or("blue")
        .to_owned();

    let overlay_visible_look = visible_overlay_look(s).to_owned();
    let overlay_look = overlay_look(s).to_owned();

    let overlay_label_parts = Some(UiOverlayLabelParts {
        dot: s.appearance.recording_overlay_dot,
        status: s.appearance.recording_overlay_text,
        timer: s.appearance.recording_overlay_clock,
    });

    let preview_layout = match s.appearance.streaming_overlay_layout {
        StreamingOverlayLayout::Footer => "bottom_bar".to_owned(),
        StreamingOverlayLayout::Header => "floating_card".to_owned(),
    };

    let cleanup_preset = cleanup_level_str(s.ai.transcript_cleanup_level).to_owned();
    let cleanup_custom_prompt = ai_prompts::custom_prompt(&json!({
        "transcript_cleanup_prompt": s.ai.transcript_cleanup_prompt
    }));
    let cleanup_level = if cleanup_custom_prompt.is_empty() {
        cleanup_preset.clone()
    } else {
        "custom".to_owned()
    };

    let meeting_dashboard_bind = match s.meetings.meeting_server_bind {
        MeetingServerBind::Localhost => "localhost",
        MeetingServerBind::Lan => "lan",
    }
    .to_owned();

    let walkthrough_default_export =
        walkthrough_format_to_ui(s.walkthroughs.walkthrough_copy_format).to_owned();

    let remote_paired_host = s
        .remote
        .remote_engine_client
        .as_ref()
        .and_then(ow_remote::pairing::saved_host_name);
    let remote_host_address = s
        .remote
        .remote_engine_client
        .as_ref()
        .and_then(ow_remote::pairing::saved_address)
        .unwrap_or_default();

    UiAppSettings {
        client_only: ow_platform::edition::client_only(),
        auto_paste: s.paste.auto_paste,
        copy_to_clipboard: s.paste.copy_clipboard,
        restore_clipboard: s.paste.restore_clipboard,
        minimize_to_tray: s.general.minimize_tray,
        launch_at_login: s
            .extra
            .get("launch_at_login")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        retention_mode,
        retention_max_count: s.audio.max_saved_recordings,
        retention_max_mb: s.audio.max_saved_recordings_mb,

        audio_input_device_id,
        audio_input_priority,
        echo_cancellation: s.audio.audio_echo_cancellation,
        noise_suppression: s
            .extra
            .get("noise_suppression")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        vad_enabled: s
            .extra
            .get("vad_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),

        selected_backend,
        selected_model_id,
        compute_device,
        language: languages.current().to_owned(),
        engine_language: languages.engine,
        language_options: languages.accepted,
        dictation_languages: languages.chosen,
        active_language: languages.active.unwrap_or_default(),
        streaming_enabled: s.audio.streaming_enabled,
        hf_access_policy,

        record_toggle_hotkey,
        global_hotkeys_enabled: s
            .extra
            .get("hotkeys_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        hands_free_latch: s.audio.recording_hands_free_latch,
        cancel_hotkey: shortcut("cancel"),
        toggle_hotkey: shortcut("enable_disable"),
        minimize_tray_hotkey: shortcut("minimize_tray"),
        scratchpad_hotkey: shortcut("scratchpad_toggle"),
        route_by_voice_hotkey: shortcut("route_record"),
        paste_original_hotkey: shortcut("paste_last_original"),
        switch_language_hotkey: shortcut("cycle_language"),
        screenshot_hotkey,
        record_mode,
        meeting_toggle_hotkey,
        walkthrough_hotkey,
        paste_walkthrough_hotkey: shortcut("paste_walkthrough"),
        command_mode_hotkey,

        theme_mode,
        accent_color,
        font_scale: s.appearance.ui_font_scale,
        last_tab_index: s.saved_tab(),
        meeting_mode_notice: meeting_mode_notice(s),
        overlay_look,
        overlay_visible_look,
        overlay_show_labels: s.appearance.recording_overlay_text
            || s.appearance.recording_overlay_dot
            || s.appearance.recording_overlay_clock,
        overlay_label_parts,
        preview_layout,
        preview_font_size_pt: s.appearance.streaming_overlay_font_size,

        cleanup_enabled: s.ai.transcript_cleanup_enabled,
        cleanup_level,
        cleanup_preset,
        cleanup_provider: s.ai.transcript_cleanup_provider.clone(),
        cleanup_model: s.ai.transcript_cleanup_model.clone(),
        cleanup_custom_prompt,

        meeting_setup_complete: s.meetings.meeting_setup_complete,
        meeting_mode_intro_seen: s.meetings.meeting_mode_intro_seen,
        meeting_separate_engine: s.meetings.meeting_speech_separate,
        meeting_auto_notes: s.meetings.meeting_end_report,
        meeting_insights_enabled: s.privacy.meeting_cloud_last_enabled,
        meeting_past_recall_enabled: s.meetings.meeting_past_recall_enabled,
        meeting_dashboard_bind,
        meeting_dashboard_port: s.meetings.meeting_server_port,
        meeting_llm_provider: s.meetings.meeting_llm_provider.clone(),
        meeting_llm_model: s.meetings.meeting_llm_model.clone(),

        walkthrough_default_export,
        walkthrough_ai_writeup: s.walkthroughs.walkthrough_write_up,

        mcp_session_active: s.automation.mcp_enabled,
        mcp_port: s.automation.mcp_port,
        mcp_allow_write_tools: s.automation.mcp_settings_access,

        remote_paired_host,
        remote_host_address,
        remote_connected: false,

        check_for_updates: s.updates.update_check_enabled,
        notify_updates: s.updates.update_notify_enabled,
        beta_channel: s.updates.update_beta_track_enabled,
        developer_mode: s.general.developer_mode,
    }
}

fn visible_overlay_look(s: &AppSettings) -> &str {
    // The Python-compatible fields remain authoritative after profile import.
    s.extra
        .get("ui_overlay_look")
        .and_then(Value::as_str)
        .filter(|v| {
            !v.is_empty()
                && *v != "hidden"
                && parse_recording_overlay_look(v) == s.appearance.recording_overlay_look
        })
        .unwrap_or_else(|| recording_overlay_look_to_ui(s.appearance.recording_overlay_look))
}

fn overlay_look(s: &AppSettings) -> &str {
    if s.extra
        .get("ui_overlay_hidden")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "hidden"
    } else {
        visible_overlay_look(s)
    }
}

fn recording_overlay_look_to_ui(look: RecordingOverlayLook) -> &'static str {
    match look {
        RecordingOverlayLook::Ribbon => "ribbon",
        RecordingOverlayLook::Bars => "bars",
        RecordingOverlayLook::Wave => "wave",
        RecordingOverlayLook::Aurora => "aurora",
        RecordingOverlayLook::Pulse => "pulse",
        RecordingOverlayLook::Dots => "dots",
        RecordingOverlayLook::Baitball => "bait_ball",
        RecordingOverlayLook::Fish => "real_fish",
        RecordingOverlayLook::Glow => "glow",
        RecordingOverlayLook::Fizz => "fizz",
        RecordingOverlayLook::Legacy => "classic",
    }
}

pub(crate) fn parse_recording_overlay_look(raw: &str) -> RecordingOverlayLook {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ribbon" | "live" | "waveform" => RecordingOverlayLook::Ribbon,
        "wave" | "mirror_wave" | "waveform_line" | "ocean_wave" => RecordingOverlayLook::Wave,
        "aurora" | "arc" | "tidal" => RecordingOverlayLook::Aurora,
        "pulse" | "orb" | "rings" | "pill" | "circle" => RecordingOverlayLook::Pulse,
        "dots" | "minimal" | "dot_matrix" => RecordingOverlayLook::Dots,
        "baitball" | "bait_ball" | "bubbles" | "ocean" => RecordingOverlayLook::Baitball,
        "fish" | "real_fish" => RecordingOverlayLook::Fish,
        "glow" | "deep_sea_glow" | "jellyfish" => RecordingOverlayLook::Glow,
        "fizz" | "kelp" => RecordingOverlayLook::Fizz,
        "classic" | "legacy" => RecordingOverlayLook::Legacy,
        _ => RecordingOverlayLook::Bars,
    }
}

fn apply_ui_patch(s: &mut AppSettings, p: UiAppSettingsPatch) {
    if let Some(v) = p.auto_paste {
        s.paste.auto_paste = v;
    }
    if let Some(v) = p.copy_to_clipboard {
        s.paste.copy_clipboard = v;
    }
    if let Some(v) = p.restore_clipboard {
        s.paste.restore_clipboard = v;
    }
    if let Some(v) = p.minimize_to_tray {
        s.general.minimize_tray = v;
    }
    if let Some(v) = p.launch_at_login {
        s.extra.insert("launch_at_login".to_owned(), json!(v));
    }
    if let Some(v) = p.retention_mode {
        s.audio.recording_retention_mode = match v.as_str() {
            "unlimited" => RecordingRetentionMode::KeepAll,
            "size" => RecordingRetentionMode::SizeLimit,
            _ => RecordingRetentionMode::Custom,
        };
    }
    if let Some(v) = p.retention_max_count {
        s.audio.max_saved_recordings = v;
    }
    if let Some(v) = p.retention_max_mb {
        s.audio.max_saved_recordings_mb = v;
    }
    if let Some(v) = p.audio_input_device_id {
        s.audio.audio_input_device = v.map(Value::String);
    }
    if let Some(v) = p.audio_input_priority {
        s.audio.audio_input_priority = v.into_iter().map(Value::String).collect();
    }
    if let Some(v) = p.echo_cancellation {
        s.audio.audio_echo_cancellation = v;
    }
    if let Some(v) = p.noise_suppression {
        s.extra.insert("noise_suppression".to_owned(), json!(v));
    }
    if let Some(v) = p.vad_enabled {
        s.extra.insert("vad_enabled".to_owned(), json!(v));
    }
    if let Some(v) = p.selected_backend {
        s.select_dictation_backend(if v == "openai_api" { "api" } else { &v });
    }
    if let Some(v) = p.selected_model_id {
        let backend = s.speech.selected_model.clone();
        let key = runtime_discovery::normalize_component_id(&v);
        if catalog::is_local_backend(&backend)
            && let Some(model) = catalog::find_speech_model(key)
        {
            s.speech.selected_model = model.backend.to_owned();
        }
        s.speech
            .local_asr_models
            .insert(s.speech.selected_model.clone(), key.to_owned());
    }
    if let Some(v) = p.compute_device {
        let backend = s.speech.selected_model.clone();
        s.speech.local_asr_devices.insert(backend, v);
    }
    if let Some(v) = p.language {
        s.speech.dictation_active_language.clear();
        s.speech.local_asr_language = v;
    }
    if let Some(v) = p.streaming_enabled {
        s.audio.streaming_enabled = v;
    }
    if let Some(v) = p.hf_access_policy {
        s.speech.hf_access_policy = match v.as_str() {
            "always" => HfAccessPolicy::Always,
            "offline" | "never" => HfAccessPolicy::Never,
            _ => HfAccessPolicy::Ask,
        };
    }
    if let Some(enabled) = p.global_hotkeys_enabled {
        s.extra
            .insert("hotkeys_enabled".into(), Value::Bool(enabled));
    }
    if let Some(latch) = p.hands_free_latch {
        s.audio.recording_hands_free_latch = latch;
    }
    if p.screenshot_hotkey.is_some()
        && let Some(saved) = &mut s.hotkeys.hotkeys
    {
        saved.remove("walkthrough_capture");
    }
    for (action, key) in [
        ("record_toggle", p.record_toggle_hotkey),
        ("command_mode", p.command_mode_hotkey),
        ("meeting_toggle", p.meeting_toggle_hotkey),
        ("walkthrough", p.walkthrough_hotkey),
        ("paste_walkthrough", p.paste_walkthrough_hotkey),
        ("cancel", p.cancel_hotkey),
        ("enable_disable", p.toggle_hotkey),
        ("minimize_tray", p.minimize_tray_hotkey),
        ("scratchpad_toggle", p.scratchpad_hotkey),
        ("route_record", p.route_by_voice_hotkey),
        ("paste_last_original", p.paste_original_hotkey),
        ("cycle_language", p.switch_language_hotkey),
        ("screenshot", p.screenshot_hotkey),
    ] {
        if let Some(value) = key {
            s.hotkeys
                .hotkeys
                .get_or_insert_with(Default::default)
                .insert(action.into(), value);
        }
    }
    if let Some(v) = p.record_mode {
        s.audio.recording_trigger_mode = match v.as_str() {
            "hold" | "push_hold" => RecordingTriggerMode::PushHold,
            _ => RecordingTriggerMode::Toggle,
        };
    }
    if let Some(v) = p.theme_mode {
        s.appearance.ui_theme = match v.as_str() {
            "light" => UiTheme::Light,
            "system" => UiTheme::System,
            _ => UiTheme::Dark,
        };
    }
    if let Some(v) = p.accent_color {
        s.extra.insert("ui_accent_color".to_owned(), json!(v));
    }
    if let Some(id @ (0 | 2 | 3)) = p.last_tab_index {
        s.general.last_tab_index = Some(json!(id));
    }
    if let Some(notice) = p.acknowledge_meeting_mode
        && meeting_mode_notice(s) == Some(notice)
    {
        s.acknowledge_meeting_mode(notice);
    }
    if let Some(v) = p.font_scale {
        s.appearance.ui_font_scale = v;
    }
    if let Some(v) = p.overlay_look {
        let trimmed = v.trim().to_owned();
        let is_hidden = trimmed.eq_ignore_ascii_case("hidden");
        s.extra
            .insert("ui_overlay_hidden".to_owned(), json!(is_hidden));
        if !is_hidden && !trimmed.is_empty() {
            s.appearance.recording_overlay_look = parse_recording_overlay_look(&trimmed);
            s.extra
                .insert("ui_overlay_look".to_owned(), Value::String(trimmed));
        }
    }
    if let Some(parts) = p.overlay_label_parts {
        s.appearance.recording_overlay_dot = parts.dot;
        s.appearance.recording_overlay_text = parts.status;
        s.appearance.recording_overlay_clock = parts.timer;
    } else if let Some(v) = p.overlay_show_labels {
        s.appearance.recording_overlay_dot = v;
        s.appearance.recording_overlay_text = v;
        s.appearance.recording_overlay_clock = v;
    }
    if let Some(v) = p.preview_layout {
        s.appearance.streaming_overlay_layout = match v.as_str() {
            "bottom_bar" => StreamingOverlayLayout::Footer,
            _ => StreamingOverlayLayout::Header,
        };
        s.extra.remove("ui_preview_layout");
    }
    if let Some(v) = p.preview_font_size_pt {
        s.appearance.streaming_overlay_font_size = v;
    }
    if let Some(v) = p.cleanup_enabled {
        s.ai.transcript_cleanup_enabled = v;
    }
    if p.cleanup_level.is_some() || p.cleanup_custom_prompt.is_some() {
        s.extra.remove("ui_cleanup_custom");
    }
    if let Some(v) = p
        .cleanup_level
        .filter(|v| matches!(v.as_str(), "light" | "medium" | "high"))
    {
        s.ai.transcript_cleanup_prompt.clear();
        s.ai.transcript_cleanup_level = match v.as_str() {
            "light" => CleanupLevel::Light,
            "high" => CleanupLevel::High,
            _ => CleanupLevel::Medium,
        };
    }
    if let Some(v) = p.cleanup_provider {
        s.ai.transcript_cleanup_provider = v;
    }
    if let Some(v) = p.cleanup_model {
        s.ai.transcript_cleanup_model = v;
    }
    if let Some(v) = p.cleanup_custom_prompt {
        s.ai.transcript_cleanup_prompt =
            ai_prompts::custom_prompt(&json!({"transcript_cleanup_prompt": v}));
    }
    if let Some(v) = p.meeting_mode_intro_seen {
        s.meetings.meeting_mode_intro_seen = v;
    }
    if let Some(v) = p.meeting_separate_engine {
        s.meetings.meeting_speech_separate = v;
    }
    if let Some(v) = p.meeting_auto_notes {
        s.meetings.meeting_end_report = v;
    }
    if let Some(v) = p.meeting_insights_enabled {
        // Stored for UI display only; never authorizes cloud insights without per-meeting consent.
        s.privacy.meeting_cloud_last_enabled = v;
    }
    if let Some(v) = p.meeting_past_recall_enabled {
        s.meetings.meeting_past_recall_enabled = v;
    }
    if let Some(v) = p.meeting_dashboard_bind {
        s.meetings.meeting_server_bind = match v.as_str() {
            "lan" => MeetingServerBind::Lan,
            _ => MeetingServerBind::Localhost,
        };
    }
    if let Some(v) = p.meeting_dashboard_port {
        s.meetings.meeting_server_port = v;
    }
    if let Some(v) = p.meeting_llm_provider {
        s.meetings.meeting_llm_provider = v;
    }
    if let Some(v) = p.meeting_llm_model {
        s.meetings.meeting_llm_model = v;
    }
    if let Some(v) = p.walkthrough_default_export {
        s.walkthroughs.walkthrough_copy_format = match v.as_str() {
            "docx" | "word" => WalkthroughCopyFormat::Word,
            "markdown" | "md" | "agent" => WalkthroughCopyFormat::Agent,
            "agent_task" => WalkthroughCopyFormat::AgentTask,
            "both" => WalkthroughCopyFormat::Both,
            _ => WalkthroughCopyFormat::Pdf,
        };
    }
    if let Some(v) = p.walkthrough_ai_writeup {
        s.walkthroughs.walkthrough_write_up = v;
    }
    if let Some(v) = p.mcp_session_active {
        s.automation.mcp_enabled = v;
    }
    if let Some(v) = p.mcp_port {
        s.automation.mcp_port = v;
    }
    if let Some(v) = p.mcp_allow_write_tools {
        s.automation.mcp_settings_access = v;
    }
    if p.remote_paired_host.is_some() || p.remote_host_address.is_some() {
        let map = s
            .remote
            .remote_engine_client
            .get_or_insert_with(Default::default);
        if let Some(host) = p.remote_paired_host {
            match host {
                Some(name) => {
                    map.insert("host_name".to_owned(), Value::String(name));
                }
                None => {
                    map.remove("host_name");
                }
            }
        }
        if let Some(addr) = p.remote_host_address {
            map.insert("address".to_owned(), Value::String(addr));
        }
    }
    if let Some(v) = p.check_for_updates {
        s.updates.update_check_enabled = v;
    }
    if let Some(v) = p.notify_updates {
        s.updates.update_notify_enabled = v;
    }
    if let Some(v) = p.beta_channel {
        set_beta_track(&mut s.updates, v);
    }
    if let Some(v) = p.developer_mode {
        s.general.developer_mode = v;
    }
}

fn map_core_backend_to_ui(selected_model: &str) -> &'static str {
    if let Some(model) = catalog::SPEECH_MODELS
        .iter()
        .find(|m| m.backend == selected_model)
    {
        return model.backend;
    }
    match selected_model {
        "remote" => "remote",
        "api" | "openai_api" => "openai_api",
        _ => "parakeet",
    }
}

const fn cleanup_level_str(level: CleanupLevel) -> &'static str {
    match level {
        CleanupLevel::Light => "light",
        CleanupLevel::Medium => "medium",
        CleanupLevel::High => "high",
    }
}

const fn walkthrough_format_to_ui(fmt: WalkthroughCopyFormat) -> &'static str {
    match fmt {
        WalkthroughCopyFormat::Pdf => "pdf",
        WalkthroughCopyFormat::Word => "docx",
        WalkthroughCopyFormat::Agent => "markdown",
        WalkthroughCopyFormat::AgentTask => "agent_task",
        WalkthroughCopyFormat::Both => "both",
    }
}

/// Give walkthroughs from before there were references their numbers, oldest first.
fn number_walkthroughs(db: &Database, items: &mut [StoredWalkthrough]) {
    let refs = RefRepository::new(db.clone());
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|a, b| {
        items[*a]
            .detail
            .created_at
            .cmp(&items[*b].detail.created_at)
    });
    for i in order {
        let detail = &mut items[i].detail;
        if let Err(err) = refs.assign_walkthrough(&detail.id) {
            warn!("Could not number a walkthrough: {err}");
        }
        detail.reference = refs.get(RecordKind::Walkthrough, &detail.id).ok().flatten();
    }
}

pub(crate) fn db_history_to_ui(e: DbHistory) -> UiHistoryEntry {
    let source_name = e.source_name();
    let text = e.effective_text().to_owned();
    let title = e.title.clone().unwrap_or_else(|| e.preview());
    let version = e.version();
    let cleaned_up = !e.show_original
        && e.cleaned_text
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());
    let ai_text = if e.show_original {
        e.cleaned_text
    } else {
        None
    };
    let source = match e.source.as_str() {
        "upload" | "file" => "upload".to_owned(),
        "meeting" => "meeting".to_owned(),
        "command" => "command".to_owned(),
        "failed_recording" => "failed_recording".to_owned(),
        _ => "dictation".to_owned(),
    };

    UiHistoryEntry {
        dictation_stats: None,
        source_name,
        id: e.id,
        origin_device_id: None,
        origin_device_name: None,
        reference: None,
        title,
        text,
        raw_text: e.raw_text,
        version,
        ai_text,
        created_at: e.created_at.to_rfc3339(),
        duration_ms: e.duration_ms.unwrap_or(0),
        word_count: e.word_count,
        source,
        model_id: e.model.unwrap_or_default(),
        app_context: e.app_name,
        tags: e.tags,
        starred: e.starred,
        cleaned_up,
        annotations: None,
        audio_path: e.audio_path,
    }
}

fn db_dict_to_ui(t: DictionaryTerm) -> UiDictionaryEntry {
    UiDictionaryEntry {
        starred: t.starred,
        learned: t.learned,
        protected: t.protected,
        id: t.id,
        phrase: t.phrase,
        replacement: t.replacement,
        case_sensitive: t.case_sensitive,
        notes: t.notes,
    }
}

fn db_snippet_to_ui(s: DbSnippet, allow_clipboard: bool) -> UiSnippetEntry {
    UiSnippetEntry {
        allow_clipboard,
        formatted: s.formatted,
        id: s.id,
        trigger: s.trigger,
        expansion: s.expansion,
        category: s.notes.unwrap_or_else(|| "General".to_owned()),
        enabled: s.enabled,
    }
}

fn ui_style_category_to_db(cat: &str) -> &'static str {
    match cat.trim().to_ascii_lowercase().as_str() {
        "email" => "email",
        "chat" | "personal" => "personal",
        "code" | "docs" | "work" => "work",
        _ => "other",
    }
}

fn ui_style_tone_to_db(tone: &str) -> &'static str {
    match tone.trim().to_ascii_lowercase().as_str() {
        "casual" => "casual",
        "very_casual" => "very_casual",
        _ => "formal",
    }
}

fn db_style_to_ui(
    row: AppStyleOverride,
    label_override: Option<&(String, String)>,
) -> UiAppStyleRule {
    let (category, tone) = match label_override {
        Some((cat, t)) => (cat.clone(), t.clone()),
        None => {
            let cat = match row.category.as_str() {
                "email" => "email",
                "personal" => "chat",
                "work" => "code",
                _ => "general",
            }
            .to_owned();
            let t = match row.tone.as_str() {
                "casual" | "very_casual" => "casual",
                _ => "professional",
            }
            .to_owned();
            (cat, t)
        }
    };
    UiAppStyleRule {
        id: row.id,
        app_name: row.app_pattern,
        category,
        tone,
        custom_instruction: row.custom_prompt.unwrap_or_default(),
        enabled: row.enabled,
    }
}

fn normalize_api_provider(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn api_key_credential_name(provider: &str) -> String {
    format!("api_key_{provider}")
}

fn default_env_var_for_provider(provider: &str) -> Option<&'static str> {
    match provider {
        "openai" => Some("OPENAI_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "google" => Some("GEMINI_API_KEY"),
        "groq" => Some("GROQ_API_KEY"),
        "typesafe" => Some("TYPESAFE_API_KEY"),
        _ => None,
    }
}

/// Drive an async future from a blocking dictation worker thread cleanly.
pub(crate) fn run_future_sync<F, T>(fut: F) -> Option<T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
            return Some(tokio::task::block_in_place(|| handle.block_on(fut)));
        }
        return std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            Some(rt.block_on(fut))
        })
        .join()
        .ok()
        .flatten();
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    Some(rt.block_on(fut))
}

fn walkthrough_detail_to_summary(d: &UiWalkthroughDetail) -> UiWalkthroughSummary {
    UiWalkthroughSummary {
        id: d.id.clone(),
        reference: d.reference.clone(),
        title: d.title.clone(),
        created_at: d.created_at.clone(),
        shot_count: d.shot_count,
        duration_sec: d.duration_sec,
        status: d.status.clone(),
        export_format: d.export_format.clone(),
        written_up: d.writeup_versions.len() > 1,
    }
}

fn parse_export_format(format: &str) -> ControllerResult<ExportFormat> {
    match format.trim().to_ascii_lowercase().as_str() {
        "txt" | "text" => Ok(ExportFormat::Txt),
        "md" | "markdown" => Ok(ExportFormat::Markdown),
        "json" => Ok(ExportFormat::Json),
        "csv" => Ok(ExportFormat::Csv),
        "srt" => Ok(ExportFormat::Srt),
        "vtt" => Ok(ExportFormat::Vtt),
        other => Err(ControllerError::InvalidInput(format!(
            "Unsupported history export format: {other}"
        ))),
    }
}

fn directory_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(directory_size_bytes(&entry.path()));
        }
    }
    total
}

fn parse_device_key(val: &Value) -> Option<DeviceKey> {
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        return Some(DeviceKey::new(trimmed, ""));
    }
    if let Some(obj) = val.as_object() {
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let host_api = obj
            .get("hostapi")
            .or_else(|| obj.get("host_api"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        return Some(DeviceKey::new(name, host_api));
    }
    None
}

/// What the After a meeting and Fast judgments pages ask of a new meeting.
fn meeting_options_from_settings(m: &ow_core::settings::MeetingSettings) -> MeetingStartOptions {
    use ow_meeting::agent::charter::ReportView;
    let mut report_views: Vec<ReportView> = [
        (m.meeting_report_ribbon, ReportView::Ribbon),
        (m.meeting_report_brief, ReportView::Brief),
        (m.meeting_report_signal, ReportView::Signal),
    ]
    .into_iter()
    .filter_map(|(on, view)| on.then_some(view))
    .collect();
    if report_views.is_empty() {
        report_views.push(ReportView::Ribbon);
    }
    let fast = m.typesafe_enabled;
    MeetingStartOptions {
        redecode_at_end: m.meeting_end_redecode,
        redecode_coverage_guard: m.meeting_redecode_coverage_guard,
        polish_at_end: m.meeting_end_polish,
        report_at_end: m.meeting_end_report,
        citations_enabled: fast && m.typesafe_citations_enabled,
        topic_shift_enabled: fast && m.typesafe_topic_shift_enabled,
        highlights_enabled: fast && m.typesafe_highlights_enabled,
        questions_enabled: fast && m.typesafe_question_radar_enabled,
        speakers_enabled: m.meeting_speaker_id_backend
            != ow_core::settings::MeetingSpeakerIdBackend::Off,
        voice_commands_enabled: fast && m.typesafe_voice_commands_enabled,
        voice_wake_names: m.typesafe_voice_command_names.clone(),
        insight_review_enabled: m.meeting_insight_review,
        insight_review_sensitivity: m.meeting_insight_review_sensitivity,
        report_views,
        ..MeetingStartOptions::default()
    }
}

fn build_recorder_config(paths: &AppPaths, s: &AppSettings) -> RecorderConfig {
    let mut cfg = RecorderConfig::new(paths.recorded_audio_file());
    let mut priority: Vec<DeviceKey> = Vec::new();
    if let Some(ref primary) = s.audio.audio_input_device
        && let Some(key) = parse_device_key(primary)
    {
        priority.push(key);
    }
    for item in &s.audio.audio_input_priority {
        if let Some(key) = parse_device_key(item)
            && !priority
                .iter()
                .any(|existing| existing.name == key.name && existing.host_api == key.host_api)
        {
            priority.push(key);
        }
    }
    cfg.device_priority = priority;
    let vad_enabled = s
        .extra
        .get("vad_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    cfg.vad = vad_enabled.then(ow_audio::VadConfig::default);
    let noise_suppression = s
        .extra
        .get("noise_suppression")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    cfg.echo_cancellation = s.audio.audio_echo_cancellation;
    cfg.remove_dc_offset = noise_suppression;
    cfg
}

pub(crate) fn resolve_provider_api_key_from_store(
    store: &dyn CredentialStore,
    provider: &str,
    env_var: Option<&str>,
) -> Option<String> {
    let normalized = normalize_api_provider(provider);
    let service = AppIdentity::openwhisper().credential_service;
    let cred_name = api_key_credential_name(&normalized);
    if let Ok(Some(val)) = store.get(service, &cred_name)
        && !val.trim().is_empty()
    {
        return Some(val);
    }
    if let Some(env_name) = env_var.or_else(|| default_env_var_for_provider(&normalized)) {
        if let Ok(Some(val)) = store.get(service, env_name)
            && !val.trim().is_empty()
        {
            return Some(val);
        }
        if let Ok(val) = std::env::var(env_name)
            && !val.trim().is_empty()
        {
            return Some(val);
        }
    }
    None
}

/// Whether AI cleanup is set to a coding agent instead of a model.
pub(crate) fn cleanup_is_an_agent(settings: &AppSettings) -> bool {
    let provider = settings.ai.transcript_cleanup_provider.trim();
    provider.eq_ignore_ascii_case("installed-agent")
        || provider.eq_ignore_ascii_case("installed_agent")
}

/// The coding agent the user allowed to clean up text.
pub(crate) fn approved_cleanup_agent(settings: &AppSettings) -> Option<String> {
    let extra = |key: &str| settings.extra.get(key);
    if extra("cleanup_installed_agent_approved") != Some(&Value::Bool(true)) {
        return None;
    }
    let id = extra("cleanup_installed_agent_id").and_then(Value::as_str);
    Some(id.unwrap_or("claude_code").to_owned())
}

/// The Fast judgments model from Settings, wherever it runs. Meeting features check for
/// themselves whether it may see the meeting.
fn build_fast_judge_from(
    llm_client: Option<&Arc<dyn TextLlmClient>>,
    credentials: &dyn CredentialStore,
    remote: &Arc<RemoteAi>,
    s: &AppSettings,
) -> Option<Arc<dyn FastJudge>> {
    if let Some(judge) = crate::remote_ai::judge_for(s, remote) {
        return Some(judge);
    }
    let settings = serde_json::to_value(s).ok()?;
    let transport = Arc::new(ow_ai::llm::client::ReqwestLlmTransport::new().ok()?);
    ow_ai::judge::judge_from_settings(&settings, transport, llm_client.cloned(), &|route| {
        let provider = route.profile.as_ref().map_or(route.id.as_str(), |p| &p.id);
        resolve_provider_api_key_from_store(credentials, provider, Some(&route.credential_env))
    })
}

/// The Fast judgments model from Settings when it runs on this computer, else `None`.
pub(crate) fn build_local_fast_judge_from(
    llm_client: Option<&Arc<dyn TextLlmClient>>,
    credentials: &dyn CredentialStore,
    remote: &Arc<RemoteAi>,
    s: &AppSettings,
) -> Option<Arc<dyn FastJudge>> {
    let settings = serde_json::to_value(s).ok()?;
    if !ow_ai::judge::route_is_local(&settings) {
        return None;
    }
    build_fast_judge_from(llm_client, credentials, remote, s)
}
