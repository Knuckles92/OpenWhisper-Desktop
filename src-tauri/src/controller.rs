//! Headless-testable desktop composition root (`AppController`) wiring all 10 `ow-*` crates.
//!
//! `AppController` intentionally has **zero** dependency on Tauri window handles so every
//! desktop workflow (dictation, personalization, history/stats, meetings, walkthroughs,
//! backup/restore, updates, remote host, and bounded shutdown) can be exercised deterministically
//! in integration tests with fakes.

mod actions;
mod backups;
mod cleanup;
mod clipboard;
mod components;
mod credentials;
mod dictation;
mod dtos;
mod history;
mod meeting_edits;
mod meeting_notes;
mod meeting_screenshots;
mod meetings;
mod original;
mod pairing_save;
mod personalization;
mod playback;
mod ports;
mod profiles;
mod quick_record;
mod quit;
mod remote;
mod restore;
mod rules;
mod servers;
mod settings;
mod speech;
mod styles;
mod updates;
mod uploads;
mod walkthrough_capture;
mod walkthrough_history;
mod walkthrough_paste;
mod walkthrough_send;
mod walkthrough_writing;
mod walkthroughs;

pub use backups::UiBackupStatus;
use cleanup::build_fast_judge_from;
pub(crate) use cleanup::{
    CleanupJob, approved_cleanup_agent, build_local_fast_judge_from, cleanup_is_an_agent,
};
use components::directory_size_bytes;
pub(crate) use components::input_preferences;
pub(crate) use credentials::{resolve_provider_api_key_from_store, speech_environment_key};
use dictation::ActiveDictation;
pub(crate) use dictation::Dictation;
pub use dtos::*;
pub(crate) use history::db_history_to_ui;
pub(crate) use meetings::Meetings;
pub(crate) use personalization::Personalization;
use personalization::PersonalizeUiMeta;
pub use ports::{
    DynClipboard, DynSyntheticKeys, EventEmitter, NoopEventEmitter, RecordingEventEmitter,
};
pub use quick_record::UiRecordingProfile;
pub(crate) use remote::PeerSessions;
pub(crate) use remote::lan_interfaces;
pub use rules::RuleProgress;
pub(crate) use settings::meeting_mode_notice;
#[cfg(windows)]
pub(crate) use settings::parse_recording_overlay_look;
use settings::{core_settings_to_ui, overlay_look};
use speech::{build_recorder_config, map_core_backend_to_ui};
pub(crate) use updates::Updates;
pub(crate) use walkthroughs::Walkthroughs;
use walkthroughs::number_walkthroughs;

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
use ow_ai::text::app_styles::{self as ai_styles, FocusSnapshot as AiFocusSnapshot};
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
    CpalAudioBackend, CpalPlaybackBackend, RecorderCallbacks, RecorderConfig, RecordingResult,
    recover_recordings,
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
    CheckpointMode, CleanupRuleUpdate, Database, DictionaryTerm, DictionaryTermUpdate,
    ExportFormat, ExportOptions, HistoryEntry as DbHistory, HistoryFilter, HistoryRepository,
    HistoryUpdate, Meeting as DbMeeting, MeetingsRepository, NewCleanupRule, NewDictionaryTerm,
    NewHistoryEntry, NewSnippet, PersonalizeRepository, RecordAnnotation, Snippet as DbSnippet,
    SnippetUpdate, StatRecordInput, StatsRepository, export_entries,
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

pub use ow_walkthrough::desktop::{
    UiWalkthroughDetail, UiWalkthroughShot, UiWalkthroughSummary, WalkthroughDocumentAction,
    WalkthroughExportOutcome,
};
pub use ow_walkthrough::write_up::WalkthroughWriting;
pub use walkthrough_paste::WalkthroughReady;

const fn default_true() -> bool {
    true
}

pub use ow_remote::nearby::NearbyHost as UiRemoteDiscoveredHost;

// ---------------------------------------------------------------------------
// Internal active workflow states
// ---------------------------------------------------------------------------

pub(crate) struct LiveSnippets<'a> {
    pub(crate) focus: Option<&'a FocusSnapshot>,
    pub(crate) personal_dictation: bool,
}

pub(crate) struct WalkthroughObserver {
    _monitor: ow_platform::hotkeys::WalkthroughObservation,
    pub(crate) timer: ow_walkthrough::session::AutoCapture,
    _clicks: Arc<ow_platform::hotkeys::WalkthroughClick>,
}

pub(crate) struct StoredWalkthrough {
    pub(crate) narration: Option<ow_core::host_jobs::NarrationTarget>,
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

// ---------------------------------------------------------------------------
// AppController Dependency Bundle & Core Struct
// ---------------------------------------------------------------------------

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
    pub(crate) scratchpad: ow_db::scratchpad::Scratchpad,
    pub(crate) paths: AppPaths,
    pub(crate) settings: Arc<RwLock<AppSettings>>,
    pub(crate) runtime_change: Mutex<()>,
    runtime_validation_error: Mutex<Option<String>>,
    pub(crate) persist_settings: bool,
    pub(crate) database: Database,
    pub(crate) history_repo: HistoryRepository,
    pub(crate) stats_repo: StatsRepository,
    pub(crate) audio_backend: Arc<dyn AudioBackend>,
    capture_owner: std::sync::OnceLock<std::sync::Weak<Self>>,
    pub(crate) mic_test_stream: Mutex<Option<Box<dyn CaptureStream>>>,
    pub(crate) audio_player: AudioPlayer,
    pub(crate) playback_backend: Arc<dyn AudioPlaybackBackend>,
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
    pub(crate) activity_state: Mutex<ActivityState>,
    event_bus: EventBus,
    pub(crate) action_runtime: Arc<ActionRuntime>,
    pub(crate) link_opener: Arc<dyn LinkOpener>,
    pub(crate) automation_actions: Mutex<Vec<AutomationActionItem>>,
    pub(crate) hooks: RwLock<Arc<crate::controller_hooks::HookEngines>>,
    desktop_consent_gate: Arc<DesktopConsentGate>,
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
    pub(crate) remote_host_record_store: Arc<HostRecordStore>,
    pub(crate) manual_record_sync: Arc<ManualRecordSync>,
    pub(crate) pairing_saves: Mutex<pairing_save::PairingSaves>,
    pub(crate) backup_gate: Arc<BackupLockGate>,
    backups: Mutex<ow_db::BackupManager>,
    pub(crate) component_store: ComponentStore,
    pub(crate) model_jobs: Arc<ow_remote::models::ModelJobs>,
    pub(crate) hub_downloads: ow_platform::speech_hub::HubDownloads,
    single_instance_guard: Mutex<Option<SingleInstanceGuard>>,
    single_instance_server: Mutex<Option<SingleInstanceServer>>,
    bootstrap_report: BootstrapReport,
    pub(crate) event_emitter: Arc<dyn EventEmitter>,
    pub(crate) root_cancel_flag: Arc<AtomicBool>,
    pub(crate) root_speech_cancel: CancellationSource,
    pub(crate) root_platform_cancel: PlatformCancelToken,
    shutdown_plan: Mutex<ShutdownPlan>,
    quit_request: tokio::sync::Mutex<()>,
    pub(crate) dictation: Dictation,
    pub(crate) meetings: Meetings,
    pub(crate) walkthroughs: Walkthroughs,
    pub(crate) peers: PeerSessions,
    pub(crate) updates: Updates,
    pub(crate) personalization: Personalization,
}

impl AppController {
    /// Attach the profile's writer only after this process owns the desktop.
    #[must_use]
    pub fn with_diagnostics(mut self, diagnostics: Diagnostics) -> Self {
        self.dictation.context = self.dictation.context.with_diagnostics(diagnostics.clone());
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
        let speech_backend: Arc<dyn SpeechBackend> =
            Arc::new(ParakeetBackend::isolated_current_exe());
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
        ctrl.meetings.cpal_port = Some(cpal_meeting_port);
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

    fn with_servers(mut deps: AppControllerDeps, servers: BackgroundServers) -> Self {
        if deps.bootstrap_report.client_only {
            deps.settings.use_client_edition();
        }
        let history_repo = HistoryRepository::new(deps.database.clone());
        let stats_repo = StatsRepository::new(deps.database.clone());
        let personalize_repo = PersonalizeRepository::new(deps.database.clone());
        let lists = &deps.settings.personalize;
        if !lists.transcript_cleanup_rules.is_empty() {
            let rules: Vec<_> = lists
                .transcript_cleanup_rules
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(ow_core::domain::MAX_CLEANUP_RULES)
                .map(str::to_owned)
                .collect();
            if let Err(err) = personalize_repo.import_python_rules(&rules) {
                warn!("Could not import the Python cleanup rules: {err}");
            }
        }
        if !lists.dictation_dictionary.is_empty() || !lists.dictation_snippets.is_empty() {
            let words = ai_dict::load_dictionary(&deps.settings);
            let snippets = ai_snippets::load_snippets(&deps.settings);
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

        let speech_router = Arc::new(
            SwitchableSpeechBackend::new(Arc::clone(&deps.speech_backend))
                .with_settings(Arc::clone(&settings_arc)),
        );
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

        let switch_emitter = deps.event_emitter.clone();
        let switch_settings = settings_arc.clone();
        let recorder_callbacks = RecorderCallbacks {
            on_level: Some(on_level),
            on_pcm_16k: Some(on_pcm_16k),
            on_vad_event: None,
            on_error: None,
            on_device_switch: Some(Arc::new(move |old, new| {
                let name = if new.is_empty() {
                    "the system default microphone"
                } else {
                    &new
                };
                let look = overlay_look(
                    &switch_settings
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                )
                .to_owned();
                switch_emitter.emit(
                    "toast",
                    json!({
                        "message": format!("{old} disconnected. Recording continues on {name}."),
                        "tone": "info"
                    }),
                );
                switch_emitter.emit("overlay:state", json!({
                    "state": "MomentNotice", "noticeText": format!("Switched to {name}"), "look": look
                }));
            })),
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
        desktop_consent_gate.use_routing_settings(&settings_arc);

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
            &deps.paths.data_dir,
            servers.mcp_running_probe(),
        );
        let action_runtime = Arc::new(ActionRuntime::new(
            transport,
            launcher,
            secrets,
            Arc::clone(&links),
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
        let client_only = deps.bootstrap_report.client_only;
        let online_diarizer = Some(Arc::new(OnlineDiarizer::new(Arc::new(
            crate::remote_ai::RoutedEmbedder {
                own: if client_only {
                    None
                } else {
                    Some(speaker_embedder.clone())
                },
                remote: Arc::clone(&remote_ai),
                settings: Arc::clone(&settings_arc),
            },
        ))));
        let saved_asr = MeetingAsrWorker::new(
            speech_router.local_backend(),
            MeetingAsrConfig {
                preview_enabled: false,
                ..Default::default()
            },
        );
        let saved_asr = if client_only {
            saved_asr
        } else {
            saved_asr.with_local_speakers(speaker_embedder.clone())
        };

        let meeting_events = ow_automation::hooks::meeting_events::MeetingEventForwarder::new();
        let meeting_bus = event_bus.clone();
        let meeting_emitter = Arc::clone(&deps.event_emitter);
        let agent_events = event_bus.clone();
        let agent_emitter = Arc::clone(&deps.event_emitter);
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
            .with_event_listener(Arc::new(move |event| {
                agent_emitter.emit(
                    "openwhisper://event",
                    agent_events.publish_app_event(event).to_wire_value(),
                );
            }))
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
            .with_saved_asr(Arc::new(saved_asr)),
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
            dictation: Dictation {
                recorder: Mutex::new(recorder),
                recorder_callbacks,
                preview: streaming_preview,
                recording_id: active_recording_id,
                preview_options: active_preview_options,
                state: Mutex::new(DictationStateMachine::new()),
                active: Mutex::default(),
                rule_take: Mutex::default(),
                recent: Default::default(),
                context: ContextCapture::default(),
                corrections: Arc::default(),
                auto_paste: Arc::new(Mutex::new(auto_paste)),
            },
            meetings: Meetings {
                repo: meetings_repo,
                setup: Mutex::new(None),
                speech: crate::meeting_runtime::MeetingSpeechState {
                    speech: meeting_speech,
                    swapped: Mutex::new(false),
                    starting: tokio::sync::Mutex::new(()),
                },
                engine: meeting_engine,
                audio_port: deps.meeting_audio_port,
                cpal_port: None,
                consent: deps.meeting_consent_gate,
                refinalize: Arc::new(RefinalizeCoordinator::new()),
                insights: Mutex::new(HashMap::new()),
                engine_lease: Mutex::new(None),
                level_task: Mutex::new(None),
            },
            walkthroughs: Walkthroughs {
                library: Mutex::new(persisted_walkthroughs),
                publish: Mutex::new(()),
                paste: Arc::new(ow_platform::walkthrough_paste::WalkthroughPaste::new(
                    deps.clipboard.clone(),
                    deps.synthetic_keys.clone(),
                    deps.focus_context.clone(),
                )),
                ready: Arc::default(),
                writer: Default::default(),
            },
            peers: PeerSessions {
                history_source: peer_history_source,
                history: peer_history_store,
                history_expiry: Mutex::new(None),
                mcp: peer_mcp_manager,
                mcp_expiry: Mutex::new(None),
            },
            updates: Updates {
                schedule: UpdateSchedule::default(),
                delivery: Arc::default(),
                launcher: RwLock::new(None),
            },
            personalization: Personalization {
                repo: personalize_repo,
                snippet_clipboard: Mutex::new(persisted_ui_meta.snippet_clipboard),
                style_labels: Mutex::new(persisted_ui_meta.app_style_labels),
                rule_sources: Mutex::new(persisted_ui_meta.cleanup_rule_sources),
            },
            diagnostics: Diagnostics::default(),
            scratchpad: ow_db::scratchpad::Scratchpad::new(deps.paths.scratchpad_file()),
            paths: deps.paths,
            settings: settings_arc,
            runtime_change: Mutex::new(()),
            runtime_validation_error: Mutex::new(None),
            persist_settings: deps.persist_settings,
            database: deps.database,
            history_repo,
            stats_repo,
            audio_backend: deps.audio_backend,
            capture_owner: Default::default(),
            mic_test_stream: Mutex::new(None),
            audio_player,
            playback_backend: deps.playback_backend,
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
            activity_state: Mutex::new(activity),
            event_bus,
            action_runtime,
            link_opener: links,
            automation_actions: Mutex::new(persisted_actions),
            hooks: RwLock::new(Arc::new(hooks)),
            desktop_consent_gate,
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
            remote_host_record_store,
            manual_record_sync,
            pairing_saves: Mutex::default(),
            backup_gate: Arc::new(backup_gate),
            backups: Mutex::new(backups),
            component_store: deps.component_store,
            model_jobs: Arc::default(),
            hub_downloads: Default::default(),
            single_instance_guard: Mutex::new(deps.single_instance_guard),
            single_instance_server: Mutex::new(None),
            bootstrap_report: deps.bootstrap_report,
            event_emitter: deps.event_emitter,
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
        use ow_platform::command::{LinuxSessionKind, SystemCommandRunner, detect_linux_session};
        let mut info = AppInfo::current();
        info.wayland = cfg!(target_os = "linux")
            && matches!(
                detect_linux_session(&SystemCommandRunner),
                LinuxSessionKind::Wayland | LinuxSessionKind::Hyprland
            );
        if self.client_only() {
            info.name = ow_platform::edition::Edition::Client.label().into();
            info.client_only = true;
        }
        info
    }

    #[must_use]
    pub fn client_only(&self) -> bool {
        self.bootstrap_report.client_only
    }

    pub(crate) fn require_local_models(&self) -> ControllerResult<()> {
        if self.client_only() {
            return Err(ControllerError::InvalidInput(
                "Local models require the full edition of OpenWhisper.".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn check_edition_settings(
        &self,
        old: &AppSettings,
        next: &AppSettings,
    ) -> ControllerResult<()> {
        if self.client_only() {
            old.validate_client_change(next)
                .map_err(ControllerError::InvalidInput)?;
        }
        Ok(())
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
        &self.meetings.engine
    }

    #[must_use]
    pub fn refinalize_coordinator(&self) -> &Arc<RefinalizeCoordinator> {
        &self.meetings.refinalize
    }

    #[must_use]
    pub fn remote_host_record_store(&self) -> &Arc<HostRecordStore> {
        &self.remote_host_record_store
    }

    #[must_use]
    pub fn peer_mcp_manager(&self) -> &Arc<PeerMcpSessionManager> {
        &self.peers.mcp
    }

    #[must_use]
    pub fn streaming_preview(&self) -> &Arc<Mutex<StreamingPreviewMachine>> {
        &self.dictation.preview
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
            .updates
            .launcher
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
        &self.personalization.repo
    }

    #[must_use]
    pub fn database(&self) -> &Database {
        &self.database
    }

    #[must_use]
    pub fn meetings_repo(&self) -> &Arc<MeetingsRepository> {
        &self.meetings.repo
    }

    #[must_use]
    pub fn meeting_consent_gate(&self) -> &Arc<dyn MeetingConsentGate> {
        &self.meetings.consent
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

    // Moving the window must not republish settings and refresh every settings page.
    pub(crate) fn remember_geometry(
        &self,
        kind: ow_core::window_layout::WindowKind,
        rect: ow_core::window_layout::Geometry,
    ) -> ControllerResult<()> {
        let mut guard = self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next = guard.clone();
        kind.remember(&mut next.general, rect);
        if next.general != guard.general {
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &next)?;
            }
            *guard = next;
        }
        Ok(())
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

    /// Launch post-startup background discovery (NeMo-Speech.cpp + .gguf models), recover
    /// unacknowledged dictation journals (`A04-35`), and check for a previous-session GPU crash
    /// offer (`a03-cpu-runtime-offer-after-crash`).
    ///
    /// Called by desktop startup in `lib.rs` (NOT during headless unit tests).
    pub fn start_background_runtime_tasks(self: &Arc<Self>) {
        self.enable_capture_recovery();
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
                if !ctrl.client_only() {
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

    #[must_use]
    pub fn is_shutting_down(&self) -> bool {
        self.root_cancel_flag.load(Ordering::Acquire)
    }

    /// Expose a root cancellation token canceled when `shutdown()` runs (`a03-quit-aborts-http`).
    #[must_use]
    pub fn root_cancel_token(&self) -> PlatformCancelToken {
        self.root_platform_cancel.clone()
    }

    /// Lists work and unsaved edits that would be interrupted by Quit.
    #[must_use]
    pub fn busy_reasons(&self) -> Vec<&'static str> {
        self.quit_review().reasons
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
    // Bounded Shutdown (`a03-quit-aborts-http`)
    // -----------------------------------------------------------------------

    /// Execute the ordered [`ShutdownPlan`] once, canceling in-flight tasks, stopping
    /// recorder/hotkeys/speech/meeting/remote subsystems, and cleanly checkpointing & closing SQLite.
    pub fn shutdown(&self) -> ShutdownReport {
        let started = Instant::now();
        if let Err(error) = self.scratchpad.flush(None) {
            warn!(%error, "Could not save Scratchpad during shutdown");
        }
        self.cancel_meeting_setup();
        self.walkthroughs.paste.shutdown();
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
                    self.discard_rule_take();
                    if let Some(job) = self.walkthrough_writing() {
                        self.cancel_walkthrough_writeup(&job.id, &job.operation);
                    }
                    self.updates.schedule.stop();
                    self.updates.delivery.stop(None);
                    self.root_speech_cancel.cancel();
                    self.root_platform_cancel.cancel();
                    self.hub_downloads.cancel();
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
                    if self.meetings.engine.is_active() {
                        let engine = Arc::clone(&self.meetings.engine);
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
                        .dictation
                        .recording_id
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                    let mut recorder = self
                        .dictation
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
                        .dictation
                        .preview
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(rec_id) = preview.active_recording_id().map(ToOwned::to_owned) {
                        preview.cancel_recording(&rec_id);
                    }
                    Ok(())
                }
                ShutdownStep::RemoteEngine => {
                    self.peers.history.close_session();
                    self.peers.mcp.revoke();
                    self.servers.stop_all_sync();
                    Ok(())
                }
                ShutdownStep::Persistence => {
                    self.dictation
                        .auto_paste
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
