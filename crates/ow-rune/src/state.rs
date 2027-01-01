//! Centralized UI state for the OpenWhisper Rune desktop app, synced live from `ow-app`'s
//! `AppController` via `RuneEventEmitter` and background Tokio commands.

use crate::app_models::{
    ActionEditorState, AppUpdateModalState, CallCardUiState, HistoryCalendarState,
    HistoryExportState, HotkeyCaptureState, LogReviewUiState, MeetingExtraState,
    ProfileEditorState, QuickRecordExtra, RemoteExtraState, SetupWizardState, SnapSessionState,
    WalkthroughReadyUiState, WalkthroughUiState, WindowMode,
};
use crate::bridge::{BackendBridge, InitialBackendSnapshot};
use crate::looks::{listen, smooth, tidy, verdict, work};
use crate::media::{MediaCache, make_demo_screenshot};
use crate::state_meeting::MeetingDeepState;
use crate::state_remote::RemoteDeepState;
use crate::state_settings::SettingsDeepState;
use crate::state_walkthrough::WalkthroughDeepState;
use crate::theme::theme;
use crate::voice::{self, Voice};
use chrono::Datelike as _;
use ow_ai::text::profiles::CleanupProfile;
use ow_app::call_watch::CallAppRule;
use ow_app::controller::{
    ApiKeyStatus, AudioPlaybackState, AutomationActionItem, CleanupProfileLibrary, UiAppSettings,
    UiAppStyleRule, UiAudioDevice, UiBackupStatus, UiCleanupRule, UiDictionaryEntry,
    UiHistoryEntry, UiMeetingDetail, UiMeetingSummary, UiRuntimeStatus, UiSnippetEntry,
    UiSpeechModelInfo, UiStatsSummary, UiUploadJob,
};
use ow_app::controller_hooks::HooksState;
use ow_app::controller_plugins::PluginsState;
use ow_app::controller_storage::SaveFoldersState;
use ow_app::phase8_dtos::{
    DiagnosticsSummary, InstalledAgentInfo, RemoteStatusSummary, UiAppUsageBreakdown,
    UpdateCheckOutcome,
};
use ow_app::servers::{MeetingDashboardLinks, ServerStatuses};
use ow_core::{DictationState, RecordingOverlayLook};
use ow_walkthrough::desktop::{UiWalkthroughDetail, UiWalkthroughSummary};
use rune::{LiveRev, LiveShape, Shape, TextEdit, Tx};
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const OVERLAY_PILL_W: f32 = 300.0;
/// The overlay's right end, which cancels a dictation being worked on.
pub const CANCEL_STRIP: f32 = 44.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    QuickRecord,
    Walkthrough,
    Meeting,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OverlayPhase {
    Idle,
    Recording,
    Transcribing,
    Cleaning,
    Done,
    Canceled,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DropdownMenu {
    Mic,
    Lang,
    Look,
    MeetingMic,
    Model,
    Restyle,
    Profile,
    MeetingMore,
    MeetingReader,
    /// `☰` on the History panel.
    History,
    /// Right-click on a History entry.
    HistoryEntry,
    /// `☰` on the Past Meetings panel.
    PastMeetings,
    WalkthroughDelay,
    WalkthroughAgent,
    WalkthroughStyle,
    WalkthroughCopy,
    ReviewCopy,
    ReviewMore,
    ReviewVersion,
    File,
    View,
    Help,
    /// The list in `AppState::choice_menu`.
    Choice,
}

/// A page of Settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SettingsPage {
    #[default]
    Home,
    Recording,
    VoiceModel,
    Cleanup,
    RemoteEngine,
    Walkthroughs,
    Dictionary,
    Snippets,
    Styles,
    Rules,
    Profiles,
    Commands,
    Actions,
    Hooks,
    Plugins,
    Mcp,
    MeetingVoice,
    MeetingCalls,
    MeetingInsights,
    MeetingJudge,
    MeetingAfter,
    MeetingDashboard,
    Models,
    Folders,
    HostMode,
    Backup,
    General,
    Appearance,
    Hotkeys,
    ApiKeys,
    About,
    Developer,
}

/// What picking a value in a list does.
pub type Pick = std::rc::Rc<dyn Fn(&mut AppState, &str)>;

/// The open list of a drop-down that carries its own values: what they are and what picking does.
#[derive(Clone)]
pub struct ChoiceMenu {
    pub anchor: String,
    pub title: String,
    /// Each value and the words it is shown as.
    pub options: Vec<(String, String)>,
    pub current: String,
    pub pick: Pick,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MeetingReaderTab {
    Transcript,
    Notes,
    Insights,
    Summary,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastTone {
    Info,
    Success,
    Warning,
    Danger,
}

#[derive(Clone, Debug)]
pub struct ToastNotice {
    pub message: String,
    pub tone: ToastTone,
    pub remaining: f32,
}

pub use ow_app::consent::ConsentRequestPayload as ConsentDialogState;

#[derive(Clone, Debug)]
pub struct QuitConfirmState {
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum SavedRecordingAction {
    Retry { queued: bool },
    RetryAll { remaining: VecDeque<String> },
    Transcribe { scope: Option<String> },
}

pub struct RetryBatch {
    pub total: usize,
    pub remaining: VecDeque<String>,
    pub canceled: bool,
    pub failed: usize,
    pub destination: ow_app::controller::RecordingDestination,
}

/// Action executed when the user confirms the unified confirmation dialog (`useConfirm` parity).
#[derive(Clone, Debug)]
pub enum ConfirmAction {
    SavedRecording {
        id: String,
        action: SavedRecordingAction,
        destination: Box<ow_app::controller::RecordingDestination>,
    },
    DownloadComponentWithHfConsent {
        id: String,
    },
    ForgetRemoteHost,
    GrantPeerMcpSession {
        peer_id: Option<String>,
        minutes: u64,
    },
    DeleteHistoryEntry {
        id: String,
        delete_audio: Option<bool>,
        failed_only: bool,
    },
    ClearLocalHistory {
        delete_audio: bool,
    },
    ClearPastMeetings,
    DiscardWalkthroughEdits {
        next_page: Option<Page>,
        close_after: bool,
    },
}

/// Unified confirmation dialog with solid-red destructive CTA (`c438e1d`).
#[derive(Clone, Debug)]
pub struct ConfirmDialogState {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub danger: bool,
    pub action: ConfirmAction,
}

#[derive(Clone, Debug)]
pub struct LogEntryRow {
    pub level: String,
    pub line: String,
}

pub struct AppState {
    // Live backend bridge (None while booting or in pure offline --demo/--snap mode)
    pub backend: Option<Arc<BackendBridge>>,
    pub demo_mode: bool,
    pub booting: bool,
    pub boot_error: Option<String>,
    pub last_poll_instant: Option<Instant>,

    // Navigation & layout
    pub page: Page,
    pub window_mode: WindowMode,
    pub dark_override: Option<bool>,
    pub painted_dark: Cell<bool>,
    pub menu: Option<DropdownMenu>,
    /// Key of the control the open menu hangs from.
    pub menu_anchor: &'static str,
    pub about_open: bool,
    /// The cleanup profile whose tile was right-clicked, and where.
    pub profile_menu: (String, [f32; 2]),
    pub history_open: bool,
    pub settings_open: bool,
    pub settings_page: SettingsPage,
    pub choice_menu: Option<ChoiceMenu>,
    pub settings_query: TextEdit,
    pub stats_open: bool,
    pub scratchpad_open: bool,
    pub logs_open: bool,
    pub setup_wizard_open: bool,
    pub quit_confirm: Option<QuitConfirmState>,
    pub consent_queue: VecDeque<ConsentDialogState>,
    pub confirm_dialog: Option<ConfirmDialogState>,
    pub desktop_palette: Option<ow_platform::desktop_theme::DesktopPalette>,
    pub last_window_layout: Option<(WindowMode, u16)>,
    pub main_handle: Option<rune::AppHandle<AppState>>,
    pub away_for_walkthrough: Option<crate::windows::main_window::Away>,
    pub tray: Option<Arc<Mutex<rune::tray::Tray>>>,
    pub last_tray_sig: String,
    pub file_drag_hover: bool,
    pub client_only: bool,
    pub update_needs_restart: bool,
    pub mcp_token_revealed: bool,
    pub last_color_scheme_applied: Option<u8>,

    // GPU Texture & Screenshot Cache
    pub media: MediaCache,

    // Secondary Native Windows
    pub walkthrough_column_window: Option<rune::WindowHandle>,
    pub walkthrough_ready_window: Option<rune::WindowHandle>,
    pub snap_window: Option<rune::WindowHandle>,
    pub ink_windows: crate::windows::ink::InkWindows,
    pub call_card_window: Option<rune::WindowHandle>,
    pub scratchpad_window: Option<rune::WindowHandle>,

    // Secondary Surface & Advanced Feature States
    pub walkthrough_ui: WalkthroughUiState,
    pub walkthrough_ready: Option<WalkthroughReadyUiState>,
    pub snap_session: Option<SnapSessionState>,
    pub ink_session: Option<crate::live_ink::InkSession>,
    pub call_card: Option<CallCardUiState>,
    pub call_app_rules: Vec<CallAppRule>,
    pub profile_editor: Option<ProfileEditorState>,
    pub automation_actions: Vec<AutomationActionItem>,
    pub action_editor: Option<ActionEditorState>,
    pub hotkey_capture: Option<HotkeyCaptureState>,
    pub log_review: Option<LogReviewUiState>,
    pub(crate) archive: Option<Result<crate::history_archive::Archive, String>>,
    pub(crate) archive_generation: u64,
    pub history_calendar: Option<HistoryCalendarState>,
    pub history_day_filter: Option<(i32, u32, u32)>,
    pub history_export: Option<HistoryExportState>,
    pub update_modal: AppUpdateModalState,
    pub setup_wizard: SetupWizardState,
    pub quick_extra: QuickRecordExtra,
    pub meeting_extra: MeetingExtraState,
    pub remote_extra: RemoteExtraState,
    pub wt_deep: WalkthroughDeepState,
    pub mtg_deep: MeetingDeepState,
    pub set_deep: SettingsDeepState,
    pub rem_deep: RemoteDeepState,
    pub headless_surface_preview: Option<&'static str>,

    // Real backend snapshots
    pub settings: UiAppSettings,
    pub profiles: Vec<CleanupProfile>,
    pub selected_profile_id: String,
    pub devices: Vec<UiAudioDevice>,
    pub models: Vec<UiSpeechModelInfo>,
    pub runtime_status: UiRuntimeStatus,
    pub installed_agents: Vec<InstalledAgentInfo>,

    // Live Dictation & Overlay
    pub dictation_state: DictationState,
    pub overlay_phase: OverlayPhase,
    pub overlay_age: f32,
    pub recording_secs: u64,
    pub hands_free_active: bool,
    pub overlay_notice: Option<String>,
    pub transcription_percent: Option<u8>,
    pub overlay_error_text: Option<String>,
    pub overlay_destination: Option<String>,
    pub live_preview_text: String,
    pub live_audio_level: f32,
    pub mic_test_active: bool,
    pub last_result: Option<UiHistoryEntry>,
    pub pill_hover: bool,
    pub look: RecordingOverlayLook,
    pub voice: Voice,
    pub clock: f64,
    pub band: LiveShape,
    pub demo_band: LiveShape,
    pub demo_voice: Voice,
    pub meter_voice: Arc<Mutex<Voice>>,
    pub meter_rev: LiveRev,
    pub overlay_window: Option<rune::WindowHandle>,
    pub(crate) overlay_visibility: crate::overlay::Visibility,
    /// Where the overlay was last put, and when that was last checked.
    pub overlay_spot: Option<((i32, i32), std::time::Instant)>,
    pub tray_available: bool,

    // Quick Record uploads
    pub upload_jobs: Vec<UiUploadJob>,

    // History & Transcript Viewer
    pub history: Vec<UiHistoryEntry>,
    pub retry_queue: Vec<UiHistoryEntry>,
    pub retry_batch: Option<RetryBatch>,
    pub history_query: TextEdit,
    pub history_last_query: String,
    pub history_pending_query: String,
    pub history_search_debounce_secs: f32,
    pub history_starred_only: bool,
    pub history_source_filter: Option<String>,
    pub walkthrough_query: TextEdit,
    pub meeting_query: TextEdit,
    /// The History entry its right-click menu is about, and where that opened.
    pub entry_menu: (String, [f32; 2]),
    /// The main window's content size in points, once the system has reported it.
    pub window_size: Option<(f32, f32)>,
    pub viewing_entry: Option<UiHistoryEntry>,
    pub viewing_raw_tab: bool,
    pub viewer_part: crate::pages::history::ViewerPart,
    pub viewer_find_open: bool,
    pub viewer_find_query: TextEdit,
    pub viewer_zoom_pct: u16,
    pub viewer_wide: bool,
    pub viewer_annotation: Option<ow_db::history::RecordAnnotation>,
    pub viewer_notes_status: Option<Result<(), String>>,
    pub editing_title: TextEdit,
    pub editing_notes: TextEdit,
    pub editing_summary: TextEdit,
    pub editing_tags: TextEdit,
    pub copied_key: Option<(String, f32)>,
    pub playback: AudioPlaybackState,

    // Meetings
    pub meetings: Vec<UiMeetingSummary>,
    pub selected_meeting: Option<UiMeetingDetail>,
    pub(crate) pending_meeting: Option<String>,
    pub active_meeting_id: Option<String>,
    pub meeting_recording: bool,
    pub meeting_paused: bool,
    pub meeting_elapsed_secs: u64,
    pub meeting_tick: f32,
    playback_tick: f32,
    pub playback_polling: bool,
    pub scrubbing: bool,
    pub meeting_tab: MeetingReaderTab,
    pub meeting_title_input: TextEdit,
    pub meeting_question_input: TextEdit,
    pub meeting_last_answer: Option<String>,
    pub meeting_dashboard_links: Option<MeetingDashboardLinks>,
    pub meeting_play_head: Arc<AtomicU32>,
    pub meeting_head_rev: LiveRev,
    pub meeting_busy: bool,

    // Walkthroughs
    pub walkthroughs: Vec<UiWalkthroughSummary>,
    pub active_walkthrough: Option<UiWalkthroughDetail>,
    pub selected_walkthrough: Option<UiWalkthroughDetail>,
    pub walkthrough_recording: bool,
    pub walkthrough_paused: bool,
    pub walkthrough_writing: bool,
    pub walkthrough_title_input: TextEdit,

    // Personalization (Settings -> Personalize)
    pub dictionary: Vec<UiDictionaryEntry>,
    pub snippets: Vec<UiSnippetEntry>,
    pub app_styles: Vec<UiAppStyleRule>,
    pub cleanup_rules: Vec<UiCleanupRule>,
    pub dict_phrase_input: TextEdit,
    pub dict_replace_input: TextEdit,
    pub snippet_trigger_input: TextEdit,
    pub snippet_expand_input: TextEdit,
    pub style_app_input: TextEdit,
    pub style_tone_input: TextEdit,
    pub rule_inst_input: TextEdit,

    // AI keys & custom prompt
    pub api_keys: Vec<ApiKeyStatus>,
    pub api_key_provider: String,
    pub api_key_input: TextEdit,
    pub custom_prompt_input: TextEdit,

    // Stats
    pub stats: UiStatsSummary,
    pub app_breakdown: Vec<UiAppUsageBreakdown>,

    // Storage, Backups, Updates, Servers, Automation, Remote
    pub backup_status: Option<UiBackupStatus>,
    pub save_folders: Option<SaveFoldersState>,
    pub server_statuses: Option<ServerStatuses>,
    pub hooks_state: Option<HooksState>,
    pub plugins_state: Option<PluginsState>,
    pub remote_status: Option<RemoteStatusSummary>,
    pub remote_pair_host_input: TextEdit,
    pub remote_pair_code_input: TextEdit,
    pub update_outcome: Option<UpdateCheckOutcome>,
    pub update_checking: bool,
    pub diagnostics: Option<DiagnosticsSummary>,

    // Scratchpad & Logs
    pub scratchpad_text: TextEdit,
    pub scratchpad_undo_snapshot: Option<String>,
    pub scratchpad_last_synced: String,
    pub scratchpad_save_debounce: f32,
    pub scratchpad_revision: Option<u64>,
    pub scratchpad_save_failed: bool,
    pub scratchpad_transforms_open: bool,
    pub scratchpad_transform_busy: bool,
    pub log_lines: Vec<LogEntryRow>,
    pub log_page: Option<ow_platform::logs::LogPage>,
    pub log_selected_day: String,
    pub log_crash_tab: bool,
    pub log_filter: TextEdit,
    pub log_level_filter: Option<String>,

    // Toasts
    pub toast: Option<ToastNotice>,
}

impl AppState {
    #[must_use]
    pub fn new_booting() -> Self {
        Self::new_internal(None, false, true)
    }

    #[must_use]
    pub fn new_with_backend(backend: Option<Arc<BackendBridge>>, demo_mode: bool) -> Self {
        Self::new_internal(backend, demo_mode, false)
    }

    fn new_internal(backend: Option<Arc<BackendBridge>>, demo_mode: bool, booting: bool) -> Self {
        let mut s = Self {
            backend,
            demo_mode,
            booting,
            boot_error: None,
            last_poll_instant: None,
            page: Page::QuickRecord,
            window_mode: WindowMode::Normal,
            dark_override: None,
            painted_dark: Cell::new(true),
            menu: None,
            menu_anchor: "",
            about_open: false,
            profile_menu: (String::new(), [0.0; 2]),
            history_open: false,
            settings_open: false,
            settings_page: SettingsPage::Home,
            choice_menu: None,
            settings_query: TextEdit::new(""),
            stats_open: false,
            scratchpad_open: false,
            logs_open: false,
            setup_wizard_open: false,
            quit_confirm: None,
            consent_queue: VecDeque::new(),
            confirm_dialog: None,
            desktop_palette: None,
            last_window_layout: None,
            main_handle: None,
            away_for_walkthrough: None,
            tray: None,
            last_tray_sig: String::new(),
            file_drag_hover: false,
            client_only: false,
            update_needs_restart: false,
            mcp_token_revealed: false,
            last_color_scheme_applied: None,
            media: MediaCache::new(),
            walkthrough_column_window: None,
            walkthrough_ready_window: None,
            snap_window: None,
            ink_windows: crate::windows::ink::InkWindows::default(),
            call_card_window: None,
            scratchpad_window: None,
            walkthrough_ui: WalkthroughUiState::default(),
            walkthrough_ready: None,
            snap_session: None,
            ink_session: None,
            call_card: None,
            call_app_rules: Vec::new(),
            profile_editor: None,
            automation_actions: Vec::new(),
            action_editor: None,
            hotkey_capture: None,
            log_review: None,
            archive: None,
            archive_generation: 0,
            history_calendar: None,
            history_day_filter: None,
            history_export: None,
            update_modal: AppUpdateModalState::default(),
            setup_wizard: SetupWizardState::default(),
            quick_extra: QuickRecordExtra::default(),
            meeting_extra: MeetingExtraState::default(),
            remote_extra: RemoteExtraState::default(),
            wt_deep: WalkthroughDeepState::default(),
            mtg_deep: MeetingDeepState::default(),
            set_deep: SettingsDeepState::default(),
            rem_deep: RemoteDeepState::default(),
            headless_surface_preview: None,
            settings: default_ui_settings(),
            profiles: Vec::new(),
            selected_profile_id: String::new(),
            devices: Vec::new(),
            models: Vec::new(),
            runtime_status: UiRuntimeStatus {
                recognition_hints: false,
                live_preview_supported: true,
                backend: "local".into(),
                runtime_name: "Starting…".into(),
                device_active: "CPU".into(),
                loaded_model_id: None,
                loaded_model_name: None,
                ready: false,
                vram_mb: None,
                message: "Initializing speech engine…".into(),
            },
            installed_agents: Vec::new(),
            dictation_state: DictationState::Idle,
            overlay_phase: OverlayPhase::Idle,
            overlay_age: 0.0,
            recording_secs: 0,
            hands_free_active: false,
            overlay_notice: None,
            transcription_percent: None,
            overlay_error_text: None,
            overlay_destination: None,
            live_preview_text: String::new(),
            live_audio_level: 0.0,
            mic_test_active: false,
            last_result: None,
            pill_hover: false,
            look: RecordingOverlayLook::Bars,
            voice: Voice::new(),
            clock: 0.0,
            band: LiveShape::new(Shape::new()),
            demo_band: LiveShape::new(Shape::new()),
            demo_voice: Voice::sample(),
            meter_voice: Arc::new(Mutex::new(Voice::new())),
            meter_rev: LiveRev::new(),
            overlay_window: None,
            overlay_visibility: crate::overlay::Visibility::Hidden,
            overlay_spot: None,
            tray_available: false,
            upload_jobs: Vec::new(),
            history: Vec::new(),
            retry_queue: Vec::new(),
            retry_batch: None,
            history_query: TextEdit::new(""),
            history_last_query: String::new(),
            history_pending_query: String::new(),
            history_search_debounce_secs: 0.0,
            history_starred_only: false,
            history_source_filter: None,
            walkthrough_query: TextEdit::new(""),
            meeting_query: TextEdit::new(""),
            entry_menu: (String::new(), [0.0; 2]),
            window_size: None,
            viewing_entry: None,
            viewing_raw_tab: false,
            viewer_part: Default::default(),
            viewer_find_open: false,
            viewer_find_query: TextEdit::new(""),
            viewer_zoom_pct: 100,
            viewer_wide: false,
            viewer_annotation: None,
            viewer_notes_status: None,
            editing_title: TextEdit::new(""),
            editing_notes: TextEdit::new(""),
            editing_summary: TextEdit::new(""),
            editing_tags: TextEdit::new(""),
            copied_key: None,
            playback: AudioPlaybackState {
                playing: false,
                path: None,
                position_ms: 0,
                duration_ms: 0,
            },
            meetings: Vec::new(),
            selected_meeting: None,
            pending_meeting: None,
            active_meeting_id: None,
            meeting_recording: false,
            meeting_paused: false,
            meeting_elapsed_secs: 0,
            meeting_tick: 0.0,
            playback_tick: 0.0,
            playback_polling: false,
            scrubbing: false,
            meeting_tab: MeetingReaderTab::Transcript,
            meeting_title_input: TextEdit::new(""),
            meeting_question_input: TextEdit::new(""),
            meeting_last_answer: None,
            meeting_dashboard_links: None,
            meeting_play_head: Arc::new(AtomicU32::new(0.0_f32.to_bits())),
            meeting_head_rev: LiveRev::new(),
            meeting_busy: false,
            walkthroughs: Vec::new(),
            active_walkthrough: None,
            selected_walkthrough: None,
            walkthrough_recording: false,
            walkthrough_paused: false,
            walkthrough_writing: false,
            walkthrough_title_input: TextEdit::new(""),
            dictionary: Vec::new(),
            snippets: Vec::new(),
            app_styles: Vec::new(),
            cleanup_rules: Vec::new(),
            dict_phrase_input: TextEdit::new(""),
            dict_replace_input: TextEdit::new(""),
            snippet_trigger_input: TextEdit::new(""),
            snippet_expand_input: TextEdit::new(""),
            style_app_input: TextEdit::new(""),
            style_tone_input: TextEdit::new(""),
            rule_inst_input: TextEdit::new(""),
            api_keys: Vec::new(),
            api_key_provider: "openai".into(),
            api_key_input: TextEdit::new(""),
            custom_prompt_input: TextEdit::new(""),
            stats: UiStatsSummary {
                total_dictations: 0,
                today_words: 0,
                total_words: 0,
                average_wpm: 0.0,
                time_saved_minutes: 0,
                streak_days: 0,
                storage_used_mb: 0,
            },
            app_breakdown: Vec::new(),
            backup_status: None,
            save_folders: None,
            server_statuses: None,
            hooks_state: None,
            plugins_state: None,
            remote_status: None,
            remote_pair_host_input: TextEdit::new(""),
            remote_pair_code_input: TextEdit::new(""),
            update_outcome: None,
            update_checking: false,
            diagnostics: None,
            scratchpad_text: TextEdit::new(""),
            scratchpad_undo_snapshot: None,
            scratchpad_last_synced: String::new(),
            scratchpad_save_debounce: 0.0,
            scratchpad_revision: None,
            scratchpad_save_failed: false,
            scratchpad_transforms_open: false,
            scratchpad_transform_busy: false,
            log_lines: Vec::new(),
            log_page: None,
            log_selected_day: "latest".into(),
            log_crash_tab: false,
            log_filter: TextEdit::new(""),
            log_level_filter: None,
            toast: None,
        };
        if s.backend.is_some() {
            s.sync_initial_from_backend();
        } else if !s.booting {
            s.seed_snapshot_samples();
        }
        s
    }

    pub fn apply_initial_snapshot(
        &mut self,
        bridge: Arc<BackendBridge>,
        snap: InitialBackendSnapshot,
        tx: &mut Tx,
    ) {
        self.backend = Some(bridge);
        self.booting = false;
        self.boot_error = None;
        self.client_only = snap.client_only;
        if let Some(reason) = snap.pending_update_error {
            self.update_modal.open = true;
            self.update_modal.rollback_error = Some(reason);
        }
        self.desktop_palette = Some(snap.desktop_palette);
        self.settings = snap.settings;
        self.page = match self.settings.last_tab_index {
            1 => Page::Walkthrough,
            2 => Page::Meeting,
            _ => Page::QuickRecord,
        };
        self.window_mode = match self.settings.desktop_mode {
            ow_core::window_layout::DesktopMode::Compact => WindowMode::Compact,
            ow_core::window_layout::DesktopMode::Host => WindowMode::Host,
            ow_core::window_layout::DesktopMode::Normal => WindowMode::Normal,
        };
        if self.settings.guided_setup_state == ow_core::window_layout::GuidedSetup::Pending {
            self.setup_wizard_open = true;
        }
        self.apply_theme_from_settings();
        self.look = ow_app::controller::parse_recording_overlay_look(&self.settings.overlay_look);
        self.custom_prompt_input = TextEdit::new(&self.settings.cleanup_custom_prompt);
        self.profiles = snap.profiles;
        self.selected_profile_id = snap.selected_profile_id;
        self.devices = snap.devices;
        self.models = snap.models;
        self.runtime_status = snap.runtime_status;
        self.dictation_state = snap.dictation_state;
        self.history = snap.history;
        self.retry_queue = snap.retry_queue;
        self.set_deep.transforms = snap.transforms;
        if let Some(draft) = snap.scratchpad_draft {
            self.scratchpad_text = TextEdit::new(&draft);
            self.scratchpad_last_synced = draft;
        }
        self.meetings = snap.meetings;
        self.selected_meeting = snap.selected_meeting;
        self.walkthroughs = snap.walkthroughs;
        self.selected_walkthrough = snap.selected_walkthrough;
        if let Some(detail) = &self.selected_walkthrough {
            self.wt_deep.sync_from_detail(detail, true);
        }
        self.dictionary = snap.dictionary;
        self.snippets = snap.snippets;
        self.app_styles = snap.app_styles;
        self.cleanup_rules = snap.cleanup_rules;
        self.api_keys = snap.api_keys;
        if let Some(stats) = snap.stats {
            self.stats = stats;
        }
        self.app_breakdown = snap.app_breakdown;
        self.backup_status = snap.backup_status;
        self.save_folders = Some(snap.save_folders);
        self.server_statuses = Some(snap.server_statuses);
        self.hooks_state = Some(snap.hooks_state);
        self.plugins_state = Some(snap.plugins_state);
        self.set_remote_status(snap.remote_status);
        self.diagnostics = Some(snap.diagnostics);
        self.installed_agents = snap.installed_agents;
        self.upload_jobs = snap.upload_jobs;
        self.playback = snap.playback;
        self.automation_actions = snap.automation_actions;
        self.call_app_rules = snap.call_app_rules;
        self.remote_extra.components = snap.components;
        self.remote_extra.gpu_crash_offer_message = snap.gpu_crash_offer_message;
        self.quick_extra.voice_routing = Some(snap.voice_routing);
        self.quick_extra.recording_profile = snap.recording_profile;
        self.walkthrough_ui.auto_mode = snap.walkthrough_auto_mode;
        self.walkthrough_ui.capture_delay_secs = snap.walkthrough_capture_delay_secs;
        self.walkthrough_ui.minimize_to_tray = snap.walkthrough_minimize_to_tray;
        self.walkthrough_ui.follow_notes = snap.walkthrough_follow_notes;
        self.walkthrough_ui.writer_agent = snap.walkthrough_writer_agent;
        self.walkthrough_ui.writeup_prompt = TextEdit::new(&snap.walkthrough_writeup_instructions);
        self.walkthrough_ui.snap_mode = snap.walkthrough_snap_mode;
        self.log_lines = snap.log_lines;
        // An idle profile may not emit any further events until the first edit.
        // Initialize these controls before a user can act on placeholder defaults.
        if let Some(b) = self.backend.clone() {
            crate::bridge_settings::initialize(self, &b);
            b.sync_meeting_tab_state();
            b.walkthrough_styles();
            if let Some(detail) = &self.selected_walkthrough {
                b.load_walkthrough_annotation(detail.id.clone());
                let version = crate::state_walkthrough::active_writeup_version(detail);
                if version > 1 {
                    b.get_walkthrough_writeup_screenshots(detail.id.clone(), version);
                }
                b.load_walkthrough_shot_thumbnails(
                    detail.id.clone(),
                    detail.shots.iter().map(|shot| shot.id.clone()).collect(),
                );
            }
            if self.window_mode == WindowMode::Host {
                b.refresh_host_dashboard_bundle();
            } else {
                b.take_startup_invite();
            }
        }
        crate::overlay::prepare_overlay(self, tx);
        if let Some(card) = snap.walkthrough_ready {
            self.walkthrough_ready = Some(WalkthroughReadyUiState::from_card(card));
            crate::windows::walkthrough_ready::open(self, tx);
        }
        if let Some(card) = snap.call_card {
            self.call_card = Some(CallCardUiState::new(card));
            crate::windows::call_card::open(self, tx);
        }
        tx.wake_after(Duration::ZERO);
    }

    pub fn sync_initial_from_backend(&mut self) {
        let Some(bridge) = self.backend.as_ref().cloned() else {
            return;
        };
        let ctrl = bridge.controller();
        self.settings = ctrl.get_settings();
        self.apply_theme_from_settings();
        self.look = ow_app::controller::parse_recording_overlay_look(&self.settings.overlay_look);
        self.custom_prompt_input = TextEdit::new(&self.settings.cleanup_custom_prompt);
        let profile_lib: CleanupProfileLibrary = ctrl.list_cleanup_profiles();
        self.profiles = profile_lib.profiles;
        self.selected_profile_id = profile_lib.selected_id;
        self.devices = ctrl.list_audio_devices().unwrap_or_default();
        self.models = ctrl.list_speech_models();
        self.runtime_status = ctrl.get_runtime_status();
        self.dictation_state = ctrl.get_dictation_state();
        self.history = ctrl
            .query_history(ow_app::controller::UiHistoryQuery {
                limit: Some(150),
                ..Default::default()
            })
            .unwrap_or_default();
        self.retry_queue = ctrl.recording_retry_queue().unwrap_or_default();
        self.set_deep.transforms = ctrl.list_transforms();
        if let Ok(Some(draft)) = ctrl.scratchpad.load() {
            self.scratchpad_text = TextEdit::new(&draft);
            self.scratchpad_last_synced = draft;
        }
        self.meetings = ctrl.list_meetings().unwrap_or_default();
        if let Some(first) = self.meetings.first() {
            self.selected_meeting = ctrl.get_meeting_detail(&first.id).ok().flatten();
        }
        self.walkthroughs = ctrl.list_walkthroughs();
        if let Some(first) = self.walkthroughs.first() {
            self.selected_walkthrough = ctrl.get_walkthrough_detail(&first.id);
        }
        self.dictionary = ctrl.list_dictionary().unwrap_or_default();
        self.snippets = ctrl.list_snippets().unwrap_or_default();
        self.app_styles = ctrl.list_app_styles().unwrap_or_default();
        self.cleanup_rules = ctrl.list_cleanup_rules().unwrap_or_default();
        self.api_keys = ctrl.list_api_key_status();
        self.stats = ctrl.get_stats_summary().unwrap_or(self.stats.clone());
        self.app_breakdown = ctrl.get_app_breakdown_stats().unwrap_or_default();
        self.backup_status = ctrl.backup_status().ok();
        self.save_folders = Some(ctrl.describe_save_folders());
        self.server_statuses = Some(ctrl.get_server_statuses());
        self.hooks_state = Some(ctrl.hooks_state());
        self.plugins_state = Some(ctrl.plugins_state());
        self.set_remote_status(ctrl.get_remote_status());
        self.diagnostics = Some(ctrl.get_diagnostics());
        self.installed_agents = ctrl.list_installed_agents();
        self.upload_jobs = ctrl.list_upload_jobs();
        self.playback = ctrl.audio_playback_state();
        self.automation_actions = ctrl.list_automation_actions();
        self.call_app_rules = ctrl.list_call_apps();
        self.remote_extra.components = ctrl.list_components();
        if let Some(offer) = ctrl.check_gpu_crash_offer() {
            self.remote_extra.gpu_crash_offer_message = Some(offer.message);
        }
        let core = ctrl.core_settings_snapshot();
        self.walkthrough_ui.auto_mode = core.walkthroughs.walkthrough_auto_mode;
        self.walkthrough_ui.capture_delay_secs =
            core.walkthroughs.walkthrough_capture_delay.min(30) as u8;
        self.walkthrough_ui.minimize_to_tray = core.walkthroughs.walkthrough_minimize_to_tray;
        self.walkthrough_ui.follow_notes = core.walkthroughs.walkthrough_write_up_notes;
        self.walkthrough_ui.writer_agent = core.walkthroughs.walkthrough_write_up_agent.clone();
        self.walkthrough_ui.writeup_prompt =
            TextEdit::new(&core.walkthroughs.walkthrough_write_up_instructions);
        self.walkthrough_ui.snap_mode =
            format!("{:?}", core.walkthroughs.walkthrough_snap_mode).to_ascii_lowercase();
        if let Some(card) = ctrl.walkthrough_ready() {
            self.walkthrough_ready = Some(WalkthroughReadyUiState::from_card(card));
        }
        if let Some(card) = ctrl.call_card() {
            self.call_card = Some(CallCardUiState::new(card));
        }
        self.refresh_logs_from_disk();
    }

    pub fn apply_theme_from_settings(&mut self) {
        self.dark_override = match self.settings.theme_mode.as_str() {
            "dark" => Some(true),
            "light" => Some(false),
            _ => None,
        };
    }

    pub fn seed_snapshot_samples(&mut self) {
        self.runtime_status = UiRuntimeStatus {
            recognition_hints: true,
            live_preview_supported: true,
            backend: "parakeet".into(),
            runtime_name: "Parakeet TDT v3 (CUDA)".into(),
            device_active: "GPU (RTX 2060)".into(),
            loaded_model_id: Some("parakeet-tdt-0.6b-v3".into()),
            loaded_model_name: Some("Parakeet TDT 0.6B v3".into()),
            ready: true,
            vram_mb: Some(1120),
            message: "Ready".into(),
        };
        self.devices = vec![
            UiAudioDevice {
                id: "default".into(),
                name: "System Default Microphone".into(),
                host_api: "WASAPI".into(),
                is_default: true,
                is_connected: true,
                sample_rate_hz: 48_000,
                channels: 1,
            },
            UiAudioDevice {
                id: "headset".into(),
                name: "Studio USB Mic".into(),
                host_api: "WASAPI".into(),
                is_default: false,
                is_connected: true,
                sample_rate_hz: 48_000,
                channels: 1,
            },
        ];
        self.models = vec![
            UiSpeechModelInfo {
                id: "parakeet-tdt-0.6b-v3".into(),
                name: "Parakeet TDT 0.6B v3".into(),
                backend: "parakeet".into(),
                family: "NeMo".into(),
                size_mb: 640,
                storage_bytes: Some(640 * 1024 * 1024),
                languages: "25 languages".into(),
                installed: true,
                active: true,
                description: "Fast multilingual streaming & batch ASR".into(),
                streaming_supported: true,
                meeting_supported: true,
                english_only: false,
            },
            UiSpeechModelInfo {
                id: "whisper-large-v3-turbo".into(),
                name: "Whisper Large v3 Turbo".into(),
                backend: "whisper".into(),
                family: "Whisper".into(),
                size_mb: 809,
                storage_bytes: Some(809 * 1024 * 1024),
                languages: "99 languages".into(),
                installed: true,
                active: false,
                description: "High-accuracy multilingual speech recognition".into(),
                streaming_supported: false,
                meeting_supported: true,
                english_only: false,
            },
        ];
        self.profiles = vec![
            CleanupProfile {
                id: "email".into(),
                name: "Email".into(),
                instructions: "Formats spoken thoughts into a crisp email with a subject line."
                    .into(),
                hotkey: String::new(),
                use_learned_rules: true,
                targets: Vec::new(),
                color: String::new(),
                icon: String::new(),
            },
            CleanupProfile {
                id: "support-ticket".into(),
                name: "Support ticket".into(),
                instructions: "Turns a bug report into a structured issue with repro steps.".into(),
                hotkey: String::new(),
                use_learned_rules: true,
                targets: Vec::new(),
                color: String::new(),
                icon: String::new(),
            },
        ];
        self.selected_profile_id.clear();
        self.history = vec![
            UiHistoryEntry {
                id: "sample-1".into(),
                source_name: Some("Quick Record".into()),
                dictation_stats: None,
                details: None,
                origin_device_id: None,
                origin_device_name: None,
                reference: Some("R-042".into()),
                title: "Rune native UI architecture".into(),
                text: "Let's keep the desktop shell thin and share ow-app across both Rune and Tauri so every workflow runs directly in Rust.".into(),
                raw_text: "um let's keep the desktop shell thin and share ow-app across both Rune and Tauri so like every workflow runs directly in Rust".into(),
                version: None,
                ai_text: None,
                created_at: "2026-12-29T14:10:00Z".into(),
                duration_ms: 8400,
                word_count: 23,
                source: "dictation".into(),
                model_id: "parakeet-tdt-0.6b-v3".into(),
                app_context: Some("VS Code".into()),
                tags: vec!["architecture".into(), "rune".into()],
                starred: true,
                cleaned_up: true,
                annotations: Some("Key milestone note".into()),
                audio_path: None,
            },
            UiHistoryEntry {
                id: "sample-2".into(),
                source_name: Some("Quick Record".into()),
                dictation_stats: None,
                details: None,
                origin_device_id: None,
                origin_device_name: None,
                reference: Some("R-041".into()),
                title: "Recording overlay review".into(),
                text: "Check the recording overlay on both monitors and make sure the live preview stays visible when switching between apps.".into(),
                raw_text: "check the recording overlay on both monitors and um make sure the live preview stays visible when switching between apps".into(),
                version: None,
                ai_text: None,
                created_at: "2026-12-29T13:20:00Z".into(),
                duration_ms: 6100,
                word_count: 21,
                source: "dictation".into(),
                model_id: "parakeet-tdt-0.6b-v3".into(),
                app_context: Some("Terminal".into()),
                tags: vec!["perf".into()],
                starred: false,
                cleaned_up: false,
                annotations: None,
                audio_path: None,
            },
        ];
        self.meetings = vec![UiMeetingSummary {
            preview_text: None,
            content_match: false,
            has_recording_folder: Some(false),
            has_audio: Some(false),
            failed_start: false,
            id: "meeting-sample-1".into(),
            origin_device_id: None,
            origin_device_name: None,
            reference: Some("M-014".into()),
            title: "RustyWhisper Rune UI Kickoff".into(),
            started_at: "2026-12-29T11:00:00Z".into(),
            duration_sec: 1860,
            speaker_count: 3,
            word_count: 2450,
            status: "completed".into(),
            finalization_status: Some("complete".into()),
            background_available: false,
            has_notes: true,
            has_insights: true,
            engine_label: "Parakeet TDT v3".into(),
            audio_path: None,
        }];
        self.selected_meeting = Some(UiMeetingDetail {
            capture: None,
            note_taker_message: None,
            id: "meeting-sample-1".into(),
            origin_device_id: None,
            origin_device_name: None,
            reference: Some("M-014".into()),
            title: "RustyWhisper Rune UI Kickoff".into(),
            started_at: "2026-12-29T11:00:00Z".into(),
            duration_sec: 1860,
            speaker_count: 3,
            word_count: 2450,
            status: "completed".into(),
            finalization_status: Some("complete".into()),
            background_available: false,
            finalization: None,
            has_notes: true,
            has_insights: true,
            engine_label: "Parakeet TDT v3".into(),
            audio_path: None,
            has_audio: false,
            has_recording_folder: false,
            reader_revision: "1".into(),
            speakers: Vec::new(),
            agent_annotation: None,
            reader_report: None,
            summary_markdown: "Agreed to build a full native Rune UI branch backed directly by the shared `ow-app` Rust controller.".into(),
            notes_markdown: "- Extract `ow-app` from `src-tauri` with zero Tauri deps.\n- Port all 11 overlay looks and desktop tray.\n- Wire Quick Record, History, Meetings, Walkthroughs, Settings, and Stats.".into(),
            captured_notes_markdown: String::new(),
            segments: vec![
                ow_app::controller::UiMeetingSpeakerSegment {
                    id: "seg-1".into(),
                    speaker_key: Some("you".into()),
                    channel_label: "Mic".into(),
                    speaker: "You".into(),
                    speaker_color: "#0a84ff".into(),
                    start_sec: 4.0,
                    end_sec: 14.0,
                    text: "Let's compare startup times on the same machine, then review the results together before we ship.".into(),
                },
                ow_app::controller::UiMeetingSpeakerSegment {
                    id: "seg-2".into(),
                    speaker_key: Some("maya".into()),
                    channel_label: "System".into(),
                    speaker: "Maya Lin".into(),
                    speaker_color: "#ff9f0a".into(),
                    start_sec: 15.0,
                    end_sec: 28.0,
                    text: "AppController is already decoupled from Tauri window handles, so extracting ow-app lets both shells share 100% of the logic.".into(),
                },
            ],
            insights: vec![ow_app::controller::UiMeetingInsight {
                id: "ins-1".into(),
                kind: "action".into(),
                text: "Verify all 11 recording overlay looks and tray behavior on Windows.".into(),
                owner: Some("You".into()),
                timestamp_sec: Some(22.0),
            }],
        });
        self.walkthroughs = vec![UiWalkthroughSummary {
            id: "wt-sample-1".into(),
            reference: Some("W-007".into()),
            title: "Configure Parakeet GPU Acceleration".into(),
            created_at: "2026-12-28T16:30:00Z".into(),
            shot_count: 3,
            duration_sec: 95,
            status: "completed".into(),
            export_format: "markdown".into(),
            written_up: true,
        }];
        self.selected_walkthrough = Some(UiWalkthroughDetail {
            id: "wt-sample-1".into(),
            reference: Some("W-007".into()),
            title: "Configure Parakeet GPU Acceleration".into(),
            created_at: "2026-12-28T16:30:00Z".into(),
            shot_count: 3,
            duration_sec: 95,
            status: "completed".into(),
            export_format: "markdown".into(),
            writeup_markdown: "## Step 1: Open Settings\nSelect Audio & Speech and choose Parakeet TDT v3.\n\n## Step 2: Select CUDA\nPick your NVIDIA GPU and test your microphone.".into(),
            shots: vec![
                ow_walkthrough::desktop::UiWalkthroughShot {
                    id: "shot-1".into(),
                    step_number: 1,
                    timestamp_sec: 8.0,
                    title: "Open Audio & Speech settings".into(),
                    narration: "Click Settings in the lower-left rail and open Audio & Speech.".into(),
                    agent_notes: Vec::new(),
                    window_title: "RustyWhisper".into(),
                    annotation_summary: "Highlighted Audio & Speech tab".into(),
                    aspect_color: "#0a84ff".into(),
                    included: true,
                    image_data_url: None,
                    image_path: None,
                },
                ow_walkthrough::desktop::UiWalkthroughShot {
                    id: "shot-2".into(),
                    step_number: 2,
                    timestamp_sec: 34.0,
                    title: "Choose GPU Compute Device".into(),
                    narration: "Switch compute device from CPU to CUDA for instant transcription.".into(),
                    agent_notes: Vec::new(),
                    window_title: "RustyWhisper".into(),
                    annotation_summary: "Arrow pointing to CUDA toggle".into(),
                    aspect_color: "#30d158".into(),
                    included: true,
                    image_data_url: None,
                    image_path: None,
                },
            ],
            ..Default::default()
        });
        self.stats = UiStatsSummary {
            total_dictations: 318,
            today_words: 1420,
            total_words: 48_920,
            average_wpm: 152.4,
            time_saved_minutes: 612,
            streak_days: 14,
            storage_used_mb: 1325,
        };
        self.app_breakdown = vec![
            UiAppUsageBreakdown {
                app_name: "VS Code".into(),
                dictations: 124,
                words: 19_400,
                percentage: 40.0,
            },
            UiAppUsageBreakdown {
                app_name: "Slack".into(),
                dictations: 82,
                words: 12_100,
                percentage: 25.0,
            },
            UiAppUsageBreakdown {
                app_name: "Browser".into(),
                dictations: 68,
                words: 10_200,
                percentage: 21.0,
            },
        ];

        // Pre-populate realistic GPU preview textures for Walkthrough steps & Meeting screenshots
        self.media
            .insert("shot-1", make_demo_screenshot(0, 640, 400));
        self.media
            .insert("shot-2", make_demo_screenshot(1, 640, 400));
        self.media
            .insert("wt-ready-thumb", make_demo_screenshot(1, 320, 200));
        self.media
            .insert("mtg-shot-1", make_demo_screenshot(2, 480, 300));
        self.meeting_extra.screenshots = vec![(
            "mtg-shot-1".into(),
            "00:18 · Architecture diagram shared in call".into(),
        )];
        self.automation_actions = vec![
            AutomationActionItem {
                id: "act-sample-1".into(),
                name: "Send to Linear Issue".into(),
                kind: "webhook".into(),
                target: "https://api.linear.app/webhooks/openwhisper".into(),
                voice_trigger: "linear issue".into(),
                hotkey: Some("Ctrl+Alt+L".into()),
                require_confirmation: true,
                enabled: true,
                saved: None,
            },
            AutomationActionItem {
                id: "act-sample-2".into(),
                name: "Append to Daily Note".into(),
                kind: "run_program".into(),
                target: "obsidian-append --daily".into(),
                voice_trigger: "daily note".into(),
                hotkey: Some("Ctrl+Alt+D".into()),
                require_confirmation: false,
                enabled: true,
                saved: None,
            },
        ];
        self.call_app_rules = vec![
            CallAppRule {
                key: "zoom".into(),
                label: "Zoom".into(),
                policy: "ask".into(),
            },
            CallAppRule {
                key: "teams".into(),
                label: "Microsoft Teams".into(),
                policy: "always_record".into(),
            },
            CallAppRule {
                key: "discord".into(),
                label: "Discord".into(),
                policy: "dont_offer".into(),
            },
        ];
        self.remote_extra.components = vec![
            ow_app::runtime_discovery::UiComponentInfo {
                id: "nemo-cuda".into(),
                name: "NeMo Speech Runtime (CUDA 12)".into(),
                kind: "runtime".into(),
                status: "installed".into(),
                version: "0.1.0".into(),
                size_bytes: 312 * 1024 * 1024,
                restart_required: false,
                detail: "NVIDIA GPU acceleration for Parakeet TDT & Canary".into(),
                downloading: false,
                models_dir: None,
                hf_offline: false,
                runtime_id: Some("nemo-cuda".into()),
                gpu_runtime: Some("cuda".into()),
                gpu_name: Some("NVIDIA GeForce RTX 2060".into()),
            },
            ow_app::runtime_discovery::UiComponentInfo {
                id: "parakeet-tdt-0.6b-v3".into(),
                name: "Parakeet TDT 0.6B v3".into(),
                kind: "model".into(),
                status: "installed".into(),
                version: "v3".into(),
                size_bytes: 640 * 1024 * 1024,
                restart_required: false,
                detail: "Fast 25-language streaming & batch speech model".into(),
                downloading: false,
                models_dir: None,
                hf_offline: false,
                runtime_id: Some("nemo-cuda".into()),
                gpu_runtime: None,
                gpu_name: None,
            },
        ];
        self.remote_status = Some(RemoteStatusSummary {
            pending_pairing_save: None,
            paired_host_name: None,
            paired_host_address: None,
            paired_fingerprint: None,
            paired_scope: None,
            tailscale_fallback: None,
            link_engine: "Parakeet TDT 0.6B v3".into(),
            link_device: "CUDA".into(),
            link_compute_type: "fp16".into(),
            link_gpu_name: "NVIDIA GeForce RTX 2060".into(),
            link_gpu_memory_mib: 6144,
            connected: false,
            link_latency_ms: Some(12),
            link_beat: 1,
            link_activity: ow_remote::backend::RemoteActivity::default(),
            retry_after_ms: None,
            reconnecting: false,
            via_tailscale: false,
            host_mode_enabled: true,
            shared_engine: Some("parakeet-tdt-0.6b-v3".into()),
            host_bind_port: 8767,
            host_fingerprint: Some("OW-9F4A-7C12-E803".into()),
            active_pairing_code: Some("482-917".into()),
            active_pairing_code_expires_at: Some("5m remaining".into()),
            pending_approval: None,
            connected_clients: Vec::new(),
            history_grant: ow_app::phase8_dtos::RemoteSessionGrant {
                active: false,
                expires_at: None,
                read_only: true,
                peer_id: None,
            },
            mcp_grant: ow_app::phase8_dtos::RemoteMcpGrant {
                active: false,
                expires_at: None,
                read_only: true,
                peer_id: None,
                port: 8766,
                host_token: None,
            },
        });
        let today = chrono::Utc::now().date_naive();
        self.history_day_filter = None;
        let _ = (today.year(), today.month());
    }

    pub fn toast(&mut self, message: impl Into<String>, tone: ToastTone, tx: &mut Tx) {
        self.toast = Some(ToastNotice {
            message: message.into(),
            tone,
            remaining: 3.0,
        });
        tx.wake_after(Duration::ZERO);
    }

    /// Whether captures may target OpenWhisper's own windows (Settings → Developer options).
    #[must_use]
    pub fn captures_own_windows(&self) -> bool {
        self.settings.developer_mode
            && self
                .set_deep
                .core_bool("developer_capture_own_windows", false)
    }

    /// Confirm a walkthrough step. The capture column already shows the new shot, so stay quiet
    /// when the main window is the subject and the message would land in the next screenshot.
    pub fn walkthrough_toast(&mut self, message: &str, tx: &mut Tx) {
        if !self.captures_own_windows() {
            self.toast(message, ToastTone::Success, tx);
        }
    }

    #[must_use]
    pub fn active_consent(&self) -> Option<&ConsentDialogState> {
        self.consent_queue.front()
    }

    pub fn push_consent(&mut self, prompt: ConsentDialogState) {
        if let Some(existing) = self
            .consent_queue
            .iter_mut()
            .find(|p| p.request_id == prompt.request_id)
        {
            *existing = prompt;
        } else {
            self.consent_queue.push_back(prompt);
        }
    }

    pub fn remove_consent(&mut self, request_id: &str) {
        self.consent_queue.retain(|p| p.request_id != request_id);
    }

    /// Always re-enables global hotkeys whenever any hotkey capture modal closes.
    pub fn close_hotkey_capture(&mut self) {
        self.hotkey_capture = None;
        self.set_deep.binding_hotkey_modal = None;
        if let Some(b) = self.backend.clone() {
            b.set_hotkey_capture(false);
        }
    }

    pub(crate) fn is_recording_walkthrough(&self, id: &str) -> bool {
        self.walkthrough_recording && self.active_walkthrough.as_ref().is_some_and(|d| d.id == id)
    }

    #[must_use]
    pub fn has_unsaved_walkthrough_edits(&self) -> bool {
        self.selected_walkthrough
            .as_ref()
            .is_some_and(|d| self.wt_deep.is_dirty(d))
    }

    /// Navigate primary workspace tabs with dirty-walkthrough protection and `last_tab_index` persistence.
    pub fn navigate_to_page(&mut self, next: Page) {
        self.switch_window_mode(WindowMode::Normal);
        if self.settings_open {
            crate::pages::settings_window::close(self);
        }
        if self.page == next {
            self.menu = None;
            return;
        }
        if self.page == Page::Walkthrough && self.has_unsaved_walkthrough_edits() {
            self.confirm_dialog = Some(ConfirmDialogState {
                title: "Unsaved walkthrough edits".into(),
                message: "You have unsaved edits in your Walkthrough review. Discard them and switch tabs?".into(),
                confirm_label: "Discard & Switch".into(),
                danger: true,
                action: ConfirmAction::DiscardWalkthroughEdits {
                    next_page: Some(next),
                    close_after: false,
                },
            });
            return;
        }
        self.apply_page_switch(next);
    }

    pub fn apply_page_switch(&mut self, next: Page) {
        self.page = next;
        self.menu = None;
        let idx: u8 = match next {
            Page::QuickRecord => 0,
            Page::Walkthrough => 1,
            Page::Meeting => 2,
        };
        self.settings.last_tab_index = idx;
        if let Some(b) = self.backend.clone() {
            b.update_settings(ow_app::controller::UiAppSettingsPatch {
                last_tab_index: Some(idx),
                ..Default::default()
            });
            match next {
                Page::Walkthrough => b.refresh_walkthroughs(),
                Page::Meeting => {
                    b.refresh_meetings();
                    b.list_recoverable_meetings();
                }
                Page::QuickRecord => {}
            }
        }
    }

    /// Switch between Normal, Compact, and Host Dashboard window modes with auto-refresh and persistence.
    /// Opens `menu` under the control keyed `anchor`.
    pub fn open_menu(&mut self, menu: DropdownMenu, anchor: &'static str) {
        self.menu = Some(menu);
        self.menu_anchor = anchor;
    }

    pub fn open_profile_menu(&mut self, profile_id: String, at: [f32; 2]) {
        self.profile_menu = (profile_id, at);
        self.menu = Some(DropdownMenu::Profile);
    }

    pub fn open_entry_menu(&mut self, id: String, at: [f32; 2]) {
        self.entry_menu = (id, at);
        self.menu = Some(DropdownMenu::HistoryEntry);
    }

    pub fn toggle_mic_test(&mut self) {
        let start = !self.mic_test_active;
        if let Some(b) = self.backend.clone() {
            b.toggle_mic_test(start, self.settings.audio_input_device_id.clone());
        } else {
            self.mic_test_active = start;
        }
    }

    pub fn open_stats(&mut self) {
        if self.window_mode == WindowMode::Compact {
            self.switch_window_mode(WindowMode::Normal);
        }
        self.stats_open = true;
        self.menu = None;
        crate::pages::stats::load(self, self.set_deep.stats_scope);
    }

    pub fn open_logs(&mut self) {
        if self.window_mode == WindowMode::Compact {
            self.switch_window_mode(WindowMode::Normal);
        }
        self.logs_open = true;
        if let Some(b) = self.backend.clone() {
            b.read_log_page(
                self.log_selected_day.clone(),
                String::new(),
                self.log_filter.text.clone(),
                self.log_crash_tab,
            );
        } else {
            self.refresh_logs_from_disk();
        }
    }

    pub fn toggle_host_view(&mut self) {
        self.switch_window_mode(if self.window_mode == WindowMode::Host {
            WindowMode::Normal
        } else {
            WindowMode::Host
        });
    }

    /// Whether deleting this entry opens a dialog first. Failed recordings and another
    /// computer's entries always ask, because deleting them can remove the only audio.
    #[must_use]
    pub fn asks_before_deleting_entry(&self, entry: &UiHistoryEntry) -> bool {
        entry.origin_device_id.is_some()
            || entry.source == "failed_recording"
            || match &self.backend {
                Some(b) => {
                    b.controller()
                        .core_settings_snapshot()
                        .general
                        .confirm_history_entry_delete
                }
                None => self
                    .set_deep
                    .core_bool("confirm_history_entry_delete", true),
            }
    }

    /// Whether deleting this meeting opens a dialog first. Another computer's always ask.
    #[must_use]
    pub fn asks_before_deleting_meeting(&self, meeting: &UiMeetingDetail) -> bool {
        meeting.origin_device_id.is_some()
            || match &self.backend {
                Some(b) => {
                    b.controller()
                        .core_settings_snapshot()
                        .general
                        .confirm_meeting_delete
                }
                None => self.set_deep.core_bool("confirm_meeting_delete", true),
            }
    }

    pub fn delete_history_entry(
        &mut self,
        id: &str,
        delete_audio: bool,
        failed_only: bool,
        tx: &mut rune::Tx,
    ) {
        if let Some(b) = self.backend.clone() {
            b.delete_history_entry(id.to_owned(), delete_audio, failed_only);
            return;
        }
        self.retry_queue.retain(|h| h.id != id);
        self.history.retain(|h| h.id != id);
        if self.last_result.as_ref().is_some_and(|e| e.id == id) {
            self.last_result = None;
        }
        if self.viewing_entry.as_ref().is_some_and(|e| e.id == id) {
            self.viewing_entry = None;
        }
        self.toast("Recording deleted", ToastTone::Info, tx);
    }

    /// Deletes a meeting. Its saved recordings stay on disk unless `recordings` is set.
    pub fn delete_meeting(&mut self, id: &str, recordings: bool, tx: &mut rune::Tx) {
        if let Some(b) = self.backend.clone() {
            b.delete_meeting(id.to_owned(), recordings);
            return;
        }
        self.meetings.retain(|m| m.id != id);
        if self.selected_meeting.as_ref().is_some_and(|m| m.id == id) {
            self.selected_meeting = None;
        }
        self.toast("Meeting deleted (demo)", ToastTone::Info, tx);
    }

    /// Hides the main window; the tray icon brings it back.
    pub fn minimize_to_tray(&mut self) {
        self.menu = None;
        if self.tray_available
            && let Some(window) = &self.main_handle
        {
            window.hide();
        }
    }

    pub(crate) fn apply_window_mode(&mut self, mode: WindowMode) -> bool {
        self.menu = None;
        if (mode == WindowMode::Host && self.client_only) || self.window_mode == mode {
            return false;
        }
        if self.settings_open {
            crate::pages::settings_window::close(self);
        }
        self.window_mode = mode;
        let desktop_mode = match mode {
            WindowMode::Normal => ow_core::window_layout::DesktopMode::Normal,
            WindowMode::Compact => ow_core::window_layout::DesktopMode::Compact,
            WindowMode::Host => ow_core::window_layout::DesktopMode::Host,
        };
        self.settings.desktop_mode = desktop_mode;
        true
    }

    pub fn switch_window_mode(&mut self, mode: WindowMode) {
        if self.apply_window_mode(mode)
            && let Some(b) = self.backend.clone()
        {
            b.update_settings(ow_app::controller::UiAppSettingsPatch {
                desktop_mode: Some(self.settings.desktop_mode),
                ..Default::default()
            });
            if mode == WindowMode::Host {
                self.rem_deep.host_stats_loading = true;
                self.rem_deep.host_storage_loading = true;
                self.rem_deep.host_folders_loading = true;
                b.refresh_host_dashboard_bundle();
            }
        }
    }

    /// Route files dropped onto the main window (`.py` plugins, `.owbackup` archives, or audio/video uploads).
    pub fn handle_dropped_files(&mut self, files: &[std::path::PathBuf], tx: &mut Tx) {
        self.file_drag_hover = false;
        if files.is_empty() {
            return;
        }
        let mut media_paths = Vec::new();
        for path in files {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            match ext.as_str() {
                "py" => {
                    let p = path.to_string_lossy().into_owned();
                    crate::pages::settings::open_page(self, SettingsPage::Plugins);
                    self.set_deep.plugin_local_path = TextEdit::new(&p);
                    if let Some(b) = self.backend.clone() {
                        self.set_deep.plugin_busy = true;
                        b.add_plugin_from_file(p);
                    } else {
                        self.toast(
                            format!("Queued plugin {}", path.display()),
                            ToastTone::Info,
                            tx,
                        );
                    }
                }
                "owbackup" => {
                    let p = path.to_string_lossy().into_owned();
                    crate::pages::settings::open_page(self, SettingsPage::Backup);
                    self.set_deep.restore_path_input = TextEdit::new(&p);
                    if let Some(b) = self.backend.clone() {
                        b.inspect_backup(p);
                    } else {
                        self.toast(
                            format!("Inspecting backup {}", path.display()),
                            ToastTone::Info,
                            tx,
                        );
                    }
                }
                "wav" | "mp3" | "m4a" | "flac" | "ogg" | "opus" | "aac" | "wma" | "webm"
                | "mp4" | "mkv" | "mov" | "avi" | "mpeg" | "mpg" | "m4v" => {
                    media_paths.push(path.clone());
                }
                _ => {}
            }
        }
        if !media_paths.is_empty() {
            self.window_mode = WindowMode::Normal;
            self.page = Page::QuickRecord;
            if let Some(b) = self.backend.clone() {
                let mut inputs = Vec::with_capacity(media_paths.len());
                for p in &media_paths {
                    let name = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("audio.wav")
                        .to_string();
                    let bytes = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    inputs.push(ow_app::controller::UiUploadFileInput {
                        request_id: None,
                        file_name: name,
                        file_size_bytes: bytes,
                        file_path: Some(p.to_string_lossy().into_owned()),
                    });
                }
                let count = inputs.len();
                b.enqueue_upload_files(inputs, self.settings.selected_model_id.clone());
                self.toast(
                    format!("Queued {count} dropped audio/video file(s) for transcription"),
                    ToastTone::Info,
                    tx,
                );
            } else {
                self.toast(
                    format!("Dropped {} audio file(s) (demo mode)", media_paths.len()),
                    ToastTone::Info,
                    tx,
                );
            }
        }
    }

    /// Live timings only arrive on the completion event, never in a History query.
    pub fn show_dictation_result(&mut self, entry: UiHistoryEntry) {
        self.quick_extra.result_show_raw = false;
        self.quick_extra.restyled_preview = None;
        self.last_result = Some(entry);
    }

    pub fn clear_local_history_view(&mut self) {
        self.history.retain(|e| e.origin_device_id.is_some());
        self.retry_queue.clear();
        self.last_result = None;
        if self
            .viewing_entry
            .as_ref()
            .is_some_and(|e| e.origin_device_id.is_none())
        {
            self.viewing_entry = None;
        }
    }

    pub fn select_meeting(&mut self, id: String) {
        if let Some(b) = &self.backend {
            self.pending_meeting = Some(id.clone());
            b.load_meeting_detail(id);
        }
    }

    /// Capture the destination the user reviewed. The controller checks the
    /// same values again under its runtime lock before decoding saved audio.
    pub fn review_saved_recording(&mut self, id: String, action: SavedRecordingAction) {
        let ui = &self.settings;
        let destination = ow_app::controller::RecordingDestination {
            backend: ui.selected_backend.clone(),
            speech_destination: (ui.selected_backend == "openai_api")
                .then(|| ui.speech_destination.clone()),
            model: ui.selected_model_id.clone(),
            host: ui.remote_paired_host.clone(),
            cleanup_provider: ui.cleanup_enabled.then(|| {
                ui.cleanup_installed_agent_id
                    .clone()
                    .unwrap_or_else(|| ui.cleanup_provider.clone())
            }),
            cleanup_model: ui.cleanup_enabled.then(|| ui.cleanup_model.clone()),
        };
        let retry = !matches!(action, SavedRecordingAction::Transcribe { .. });
        if retry
            && destination.cleanup_provider.is_none()
            && ow_core::catalog::is_local_backend(&destination.backend)
        {
            self.run_saved_recording(id, action, destination);
            return;
        }
        let mut message = if let SavedRecordingAction::RetryAll { remaining } = &action {
            format!(
                "Retry {} recordings and update each successful transcript in History.",
                remaining.len() + 1
            )
        } else if retry {
            "A successful retry updates this entry in History.".to_owned()
        } else {
            "This creates a new transcript and keeps the original in History.".to_owned()
        };
        let audio = match destination.backend.as_str() {
            "remote" => format!(
                "Audio will be sent to {}.",
                destination
                    .host
                    .as_deref()
                    .unwrap_or("your paired computer")
            ),
            "openai_api" => format!("{} Using {}.", ui.speech_destination, destination.model),
            _ => format!(
                "Audio will be transcribed locally with {}.",
                destination.model
            ),
        };
        message.push_str(&format!("\n\n{audio}"));
        if let Some(provider) = &destination.cleanup_provider {
            let model = destination
                .cleanup_model
                .as_deref()
                .filter(|m| !m.is_empty())
                .map(|m| format!(" ({m})"))
                .unwrap_or_default();
            message.push_str(&format!(
                "\nText will be sent to {provider}{model} for cleanup."
            ));
        }
        self.confirm_dialog = Some(ConfirmDialogState {
            title: if retry {
                "Retry recording?"
            } else {
                "Transcribe again?"
            }
            .into(),
            confirm_label: if retry { "Retry" } else { "Transcribe again" }.into(),
            message,
            danger: false,
            action: ConfirmAction::SavedRecording {
                id,
                action,
                destination: Box::new(destination),
            },
        });
    }

    pub fn toggle_retry_all(&mut self) {
        if let Some(batch) = &mut self.retry_batch {
            batch.canceled = true;
            return;
        }
        let mut ids = self
            .retry_queue
            .iter()
            .filter(|e| e.audio_path.is_some())
            .map(|e| e.id.clone());
        if let Some(id) = ids.next() {
            let remaining = ids.collect();
            self.review_saved_recording(id, SavedRecordingAction::RetryAll { remaining });
        }
    }

    pub fn run_saved_recording(
        &mut self,
        id: String,
        action: SavedRecordingAction,
        destination: ow_app::controller::RecordingDestination,
    ) {
        if self.retry_batch.is_some() {
            return;
        }
        let action = if let SavedRecordingAction::RetryAll { remaining } = action {
            self.retry_batch = Some(RetryBatch {
                total: remaining.len() + 1,
                remaining,
                canceled: false,
                failed: 0,
                destination: destination.clone(),
            });
            SavedRecordingAction::Retry { queued: true }
        } else {
            action
        };
        if let Some(b) = &self.backend {
            b.process_saved_recording(id, action, destination, self.retry_batch.is_some());
        }
    }

    pub fn advance_retry_batch(&mut self, failed: bool, tx: &mut Tx) {
        let Some(batch) = &mut self.retry_batch else {
            return;
        };
        batch.failed += usize::from(failed);
        if !batch.canceled
            && let Some(id) = batch.remaining.pop_front()
        {
            if let Some(b) = &self.backend {
                b.process_saved_recording(
                    id,
                    SavedRecordingAction::Retry { queued: true },
                    batch.destination.clone(),
                    true,
                );
            }
            return;
        }
        let successful = batch.total - batch.failed - batch.remaining.len();
        let message = format!(
            "{} transcribed, {} failed, {} skipped",
            successful,
            batch.failed,
            batch.remaining.len()
        );
        let tone = if batch.failed > 0 {
            ToastTone::Warning
        } else {
            ToastTone::Info
        };
        self.retry_batch = None;
        self.toast(message, tone, tx);
    }

    pub fn show_history(&mut self) {
        self.switch_window_mode(WindowMode::Normal);
        if self.settings_open {
            crate::pages::settings_window::close(self);
        }
        self.history_open = true;
    }

    pub fn toggle_history(&mut self) {
        if self.history_open && self.window_mode == WindowMode::Normal && !self.settings_open {
            self.history_open = false;
        } else {
            self.show_history();
        }
    }

    pub fn open_history_export(&mut self) {
        self.switch_window_mode(WindowMode::Normal);
        self.history_export = Some(crate::pages::extra_modals::default_export_state());
        self.load_archive();
    }

    pub fn open_history_calendar(&mut self) {
        if self.window_mode != WindowMode::Normal {
            self.switch_window_mode(WindowMode::Normal);
        }
        self.menu = None;
        let today = chrono::Local::now().date_naive();
        let day = self
            .history_day_filter
            .unwrap_or((today.year(), today.month(), today.day()));
        self.history_calendar = Some(HistoryCalendarState {
            year: day.0,
            month: day.1,
            selected_day: Some(day),
            ..Default::default()
        });
        self.load_archive();
    }

    /// Open a history entry in the reader and hydrate its annotations.
    pub fn open_history_entry(&mut self, entry: UiHistoryEntry) {
        let id = entry.id.clone();
        self.editing_title = TextEdit::new(&entry.title);
        // History rows contain an abbreviated preview, never an editable draft.
        self.editing_notes = TextEdit::new("");
        self.editing_summary = TextEdit::new("");
        self.editing_tags = TextEdit::new(entry.tags.join(", "));
        self.viewing_raw_tab = entry.version == Some(ow_db::history::TranscriptVersion::Original);
        self.viewer_part = Default::default();
        self.viewer_find_open = false;
        self.viewer_find_query = TextEdit::new("");
        self.viewer_annotation = None;
        self.viewer_notes_status = None;
        let local = entry.origin_device_id.is_none();
        self.viewing_entry = Some(entry);
        if local {
            if let Some(b) = &self.backend {
                b.load_record_annotation(ow_db::refs::RecordKind::Transcription, id);
            } else {
                self.viewer_notes_status = Some(Ok(()));
            }
        }
    }

    /// Enqueue audio/video files directly onto a chosen cleanup profile (e.g. dropped onto a profile tile).
    pub fn enqueue_dropped_media_with_profile(
        &mut self,
        files: &[std::path::PathBuf],
        profile_id: String,
        tx: &mut Tx,
    ) {
        let mut inputs = Vec::new();
        for path in files {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if matches!(
                ext.as_str(),
                "wav"
                    | "mp3"
                    | "m4a"
                    | "flac"
                    | "ogg"
                    | "opus"
                    | "aac"
                    | "wma"
                    | "webm"
                    | "mp4"
                    | "mkv"
                    | "mov"
                    | "avi"
                    | "mpeg"
                    | "mpg"
                    | "m4v"
            ) {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("audio.wav")
                    .to_string();
                let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                inputs.push(ow_app::controller::UiUploadFileInput {
                    request_id: None,
                    file_name: name,
                    file_size_bytes: bytes,
                    file_path: Some(path.to_string_lossy().into_owned()),
                });
            }
        }
        if inputs.is_empty() {
            return;
        }
        let count = inputs.len();
        if let Some(b) = self.backend.clone() {
            let opts = ow_engine::batch::UploadOptions {
                relation: self.quick_extra.upload_relation,
                custom_instructions: self
                    .quick_extra
                    .upload_custom_instructions
                    .text
                    .trim()
                    .to_string(),
                custom_combine: self.quick_extra.upload_custom_combine,
                profile_id: profile_id.clone(),
                decode_on_host: self.quick_extra.upload_decode_on_host,
            };
            b.enqueue_upload_batch(inputs, self.settings.selected_model_id.clone(), opts);
        } else {
            self.toast(
                format!("Queued {count} file(s) with profile {profile_id} (demo)"),
                ToastTone::Info,
                tx,
            );
        }
    }

    pub fn copy_text(&mut self, key: impl Into<String>, content: String, tx: &mut Tx) {
        tx.copy(content);
        self.copied_key = Some((key.into(), 1.6));
        tx.wake_after(Duration::ZERO);
    }

    pub(crate) fn transcription_label(&self) -> String {
        if let Some(notice) = self
            .overlay_notice
            .as_ref()
            .filter(|s| *s != "Command Mode")
        {
            return notice.clone();
        }
        match self.transcription_percent {
            Some(percent) if self.set_deep.core_bool("show_transcription_progress", true) => {
                format!("Transcribing ({percent}%)")
            }
            _ => "Transcribing…".into(),
        }
    }

    #[must_use]
    pub fn is_busy_dictating(&self) -> bool {
        matches!(
            self.overlay_phase,
            OverlayPhase::Recording | OverlayPhase::Transcribing | OverlayPhase::Cleaning
        )
    }

    pub fn set_remote_status(&mut self, status: RemoteStatusSummary) {
        self.rem_deep.sync_remote_status(&status);
        self.remote_status = Some(status);
    }

    #[must_use]
    pub fn remote_link_animating(&self) -> bool {
        if self.settings.selected_backend != "remote" {
            return false;
        }
        let rs = self.remote_status.as_ref();
        let connected = rs.map_or(self.settings.remote_connected, |r| r.connected);
        let reconnecting = !connected
            && (rs.is_some_and(|r| r.reconnecting || r.retry_after_ms.is_some())
                || self.rem_deep.retry_remaining_secs > 0.0);
        let streaming = connected && (self.rem_deep.link_activity.busy || self.is_busy_dictating());
        streaming
            || reconnecting
            || self.rem_deep.link_beat_anim > 0.0
            || self.rem_deep.link_reply_anim > 0.0
    }

    #[must_use]
    pub fn next_wake_interval(&self) -> Option<Duration> {
        if self.overlay_phase != OverlayPhase::Idle
            || self.overlay_visibility.needs_frame()
            || self.mic_test_active
            || self.remote_link_animating()
            || (self.settings_open && self.settings_page == SettingsPage::Appearance)
        {
            return Some(Duration::from_millis(16));
        }
        if self.walkthrough_recording && !self.walkthrough_paused && !self.wt_deep.finishing {
            // The overlay's waveform moves with the voice, and microphone levels don't wake it.
            return Some(Duration::from_millis(33));
        }
        if self.toast.is_some()
            || self.copied_key.is_some()
            || (self.meeting_recording && !self.meeting_paused)
            || self.playback.playing
            || self.walkthrough_ready.is_some()
            || self.call_card.is_some()
            || self.history_search_debounce_secs > 0.0
            || self.scratchpad_save_debounce > 0.0
            || (self.rem_deep.host_models_open
                && self.rem_deep.model_catalog.as_ref().is_some_and(|c| {
                    matches!(
                        c.download.state.as_str(),
                        "running" | "downloading" | "starting"
                    ) || matches!(
                        c.installation.state.as_str(),
                        "running" | "installing" | "starting"
                    )
                }))
        {
            return Some(Duration::from_millis(120));
        }
        None
    }

    #[must_use]
    pub fn needs_animation_frame(&self) -> bool {
        self.next_wake_interval().is_some()
    }

    /// Advance timers, smooth live voice levels, and repaint live GPU shapes.
    pub fn step(&mut self, dt: f32) -> bool {
        let mut rebuild = false;
        if let Some((_, left)) = &mut self.copied_key {
            *left -= dt;
            if *left <= 0.0 {
                self.copied_key = None;
                rebuild = true;
            }
        }
        if let Some(toast) = &mut self.toast {
            toast.remaining -= dt;
            if toast.remaining <= 0.0 {
                self.toast = None;
                rebuild = true;
            }
        }

        // Debounced FTS5 history query (200 ms quiet window after typing).
        if self.history_search_debounce_secs > 0.0 {
            self.history_search_debounce_secs -= dt;
            if self.history_search_debounce_secs <= 0.0 {
                self.history_search_debounce_secs = 0.0;
                self.history_last_query = self.history_pending_query.clone();
                if let Some(b) = self.backend.clone() {
                    b.query_history(
                        self.history_last_query.clone(),
                        self.history_starred_only,
                        self.history_source_filter.clone(),
                    );
                }
            }
        }

        // Debounced Scratchpad auto-save to disk (450 ms quiet window after typing).
        if self.scratchpad_save_debounce > 0.0 {
            self.scratchpad_save_debounce -= dt;
            if self.scratchpad_save_debounce <= 0.0 {
                self.flush_scratchpad();
                rebuild = true;
            }
        }

        if self.meeting_recording && !self.meeting_paused {
            self.meeting_tick += dt;
            if self.meeting_tick >= 1.0 {
                self.meeting_elapsed_secs += self.meeting_tick.floor() as u64;
                self.meeting_tick = self.meeting_tick.fract();
                rebuild = true;
            }
        }

        // The player emits transport changes, not clock ticks or end-of-file.
        if self.playback.playing && !self.scrubbing && !self.playback_polling {
            self.playback_tick += dt;
            if self.playback_tick >= 0.1
                && let Some(b) = &self.backend
            {
                self.playback_tick = 0.0;
                self.playback_polling = true;
                b.refresh_playback_async();
            }
        }

        // Advance live Walkthrough Column voice-tick ribbon & elapsed clock.
        if self.walkthrough_recording && !self.walkthrough_paused && !self.wt_deep.finishing {
            let second = self.walkthrough_ui.elapsed_secs as u64;
            self.walkthrough_ui.elapsed_secs += dt;
            if self.walkthrough_ui.elapsed_secs as u64 != second {
                rebuild |= !self.redraw_walkthrough_clock();
            }
            self.walkthrough_ui.voice_tick_accum += dt;
            if self.walkthrough_ui.voice_tick_accum >= 0.09 {
                self.walkthrough_ui.voice_tick_accum = 0.0;
                let lvl = if self.backend.is_some() {
                    self.live_audio_level
                } else {
                    voice::sample_level(self.walkthrough_ui.elapsed_secs)
                };
                let bar = (3.0 + lvl * 14.0).clamp(3.0, 17.0);
                self.walkthrough_ui.voice_ticks.push(bar);
                if self.walkthrough_ui.voice_ticks.len() > 48 {
                    let drop_n = self.walkthrough_ui.voice_ticks.len() - 48;
                    self.walkthrough_ui.voice_ticks.drain(0..drop_n);
                }
                rebuild |= !self.redraw_only(self.walkthrough_column_window.as_ref());
            }
        }

        // Auto-dismiss Walkthrough Ready card when pointer isn't hovering and menus are closed.
        if let Some(ready) = &mut self.walkthrough_ready
            && !ready.hovered
            && !ready.more_open
            && !ready.send_open
            && !ready.card.paste_pending
            && self.headless_surface_preview.is_none()
        {
            ready.remaining_secs -= dt;
            if ready.remaining_secs <= 0.0 {
                let (id, ver) = (ready.card.id.clone(), ready.card.version);
                self.walkthrough_ready = None;
                if let Some(b) = self.backend.clone() {
                    b.dismiss_walkthrough_ready(id, ver);
                }
                rebuild = true;
            }
        }

        // Countdown Call Detection Card.
        if let Some(cc) = &mut self.call_card
            && self.headless_surface_preview.is_none()
        {
            let prev = cc.seconds_left.ceil() as i32;
            cc.seconds_left = (cc.seconds_left - dt).max(0.0);
            if (cc.seconds_left.ceil() as i32) != prev {
                rebuild = true;
            }
            if cc.seconds_left <= 0.0 {
                self.call_card = None;
                if let Some(b) = self.backend.clone() {
                    b.answer_call_card("timeout".into());
                }
                rebuild = true;
            }
        }

        // Auto-poll Host Models catalog every 2s while a remote download/install job is active.
        let host_model_scope = if self.rem_deep.host_models_open {
            self.rem_deep
                .model_catalog
                .as_ref()
                .filter(|c| {
                    matches!(
                        c.download.state.as_str(),
                        "running" | "downloading" | "starting"
                    ) || matches!(
                        c.installation.state.as_str(),
                        "running" | "installing" | "starting"
                    )
                })
                .map(|c| c.scope.clone())
        } else {
            None
        };
        if let Some(scope) = host_model_scope {
            self.rem_deep.host_models_poll_accum += dt;
            if self.rem_deep.host_models_poll_accum >= 2.0 {
                self.rem_deep.host_models_poll_accum = 0.0;
                if let Some(b) = self.backend.clone() {
                    b.remote_model_request(ow_remote::models::ModelRequest::ModelCatalog {
                        scope: Some(scope),
                    });
                }
            }
        } else {
            self.rem_deep.host_models_poll_accum = 0.0;
        }

        if self.remote_link_animating() {
            let rs = self.remote_status.as_ref();
            let connected = rs.map_or(self.settings.remote_connected, |r| r.connected);
            let streaming =
                connected && (self.rem_deep.link_activity.busy || self.is_busy_dictating());
            let reconnecting = !connected
                && (rs.is_some_and(|r| r.reconnecting || r.retry_after_ms.is_some())
                    || self.rem_deep.retry_remaining_secs > 0.0);
            if streaming {
                self.rem_deep.link_pulse_phase =
                    (self.rem_deep.link_pulse_phase + dt * 1.315).rem_euclid(1.0);
                rebuild = true;
            } else if reconnecting {
                self.rem_deep.link_pulse_phase =
                    (self.rem_deep.link_pulse_phase + dt * 0.91).rem_euclid(1.0);
                rebuild = true;
            }
            if self.rem_deep.link_beat_anim > 0.0 {
                self.rem_deep.link_beat_anim = (self.rem_deep.link_beat_anim - dt / 0.9).max(0.0);
                rebuild = true;
            }
            if self.rem_deep.link_reply_anim > 0.0 {
                self.rem_deep.link_reply_anim =
                    (self.rem_deep.link_reply_anim - dt / 0.42).max(0.0);
                rebuild = true;
            }
            if self.rem_deep.retry_remaining_secs > 0.0 {
                let prev = self.rem_deep.retry_remaining_secs.ceil() as u64;
                self.rem_deep.retry_remaining_secs =
                    (self.rem_deep.retry_remaining_secs - dt).max(0.0);
                if (self.rem_deep.retry_remaining_secs.ceil() as u64) != prev {
                    rebuild = true;
                }
            }
        }

        if self.settings_open && self.settings_page == SettingsPage::Appearance {
            let lvl = voice::sample_level(self.demo_voice.time + dt);
            self.demo_voice.advance(dt, lvl);
            let dark = self.painted_dark.get();
            let look = self.look;
            let v = &self.demo_voice;
            self.demo_band
                .update(|s| listen(s, look, v, OVERLAY_PILL_W, 1.0, dark));
        }

        if self.mic_test_active {
            self.voice.advance(dt, self.live_audio_level);
            if let Ok(mut shared) = self.meter_voice.lock() {
                shared.clone_from(&self.voice);
            }
            self.meter_rev.bump();
        }

        if self.overlay_phase != OverlayPhase::Idle {
            self.overlay_age += dt;
            match self.overlay_phase {
                OverlayPhase::Recording => {
                    let secs = self.overlay_age as u64;
                    if secs != self.recording_secs {
                        self.recording_secs = secs;
                        rebuild = true;
                    }
                    let level = if self.backend.is_some() {
                        self.live_audio_level
                    } else {
                        voice::sample_level(self.overlay_age)
                    };
                    self.voice.advance(dt, level);
                }
                OverlayPhase::Transcribing => {
                    self.voice.work(dt);
                }
                OverlayPhase::Cleaning => {
                    self.voice.work(dt);
                }
                OverlayPhase::Done if self.overlay_age > 1.5 => {
                    self.overlay_phase = OverlayPhase::Idle;
                    rebuild = true;
                }
                OverlayPhase::Error if self.overlay_age < self.error_reading_secs() => {}
                OverlayPhase::Canceled | OverlayPhase::Error if self.overlay_age > 1.1 => {
                    self.overlay_phase = OverlayPhase::Idle;
                    rebuild = true;
                }
                _ => {}
            }
            self.repaint_live_shapes(self.painted_dark.get());
        } else if self.walkthrough_recording {
            if self.walkthrough_paused {
                self.voice.advance(dt * 0.25, 0.0);
            } else {
                let level = if self.backend.is_some() {
                    self.live_audio_level
                } else {
                    voice::sample_level(self.walkthrough_ui.elapsed_secs)
                };
                self.voice.advance(dt, level);
            }
            self.repaint_live_shapes(self.painted_dark.get());
        }

        rebuild
    }

    /// Redraw one window for a change that only it shows. A change to the shared state redraws
    /// every open window, and during a walkthrough one of them can cover a whole display.
    /// Returns false when there are no real windows, so the caller redraws the usual way.
    fn redraw_only(&self, window: Option<&rune::WindowHandle>) -> bool {
        let Some(app) = &self.main_handle else {
            return false;
        };
        if let Some(window) = window.filter(|w| !w.is_closed()) {
            app.update_window(window, |_, tx| tx.local_only());
        }
        true
    }

    /// The running time is also on the main window and the small recording overlay.
    fn redraw_walkthrough_clock(&self) -> bool {
        if let Some(app) = self.main_handle.as_ref().filter(|w| w.is_visible()) {
            app.update(|_, tx| tx.local_only());
        }
        self.redraw_only(self.overlay_window.as_ref())
    }

    /// Whether a window draws the microphone level straight from the state. The recording
    /// overlay and the walkthrough panel read it on their own clocks instead.
    #[must_use]
    pub fn shows_audio_level(&self) -> bool {
        self.mic_test_active || self.meeting_recording
    }

    /// How long a problem stays on the overlay: long enough to read it.
    fn error_reading_secs(&self) -> f32 {
        let letters = self
            .overlay_error_text
            .as_ref()
            .map_or(0, |e| e.chars().count());
        (letters as f32).mul_add(0.025, 2.5)
    }

    pub fn repaint_live_shapes(&mut self, dark: bool) {
        let t = theme(dark);
        let look = self.look;
        let v = &self.voice;
        let age = self.overlay_age;
        let w = crate::overlay::overlay_content_width(self);
        self.band.update(|s| match self.overlay_phase {
            // Keep a trace on the very first frame, even with labels off.
            OverlayPhase::Recording => listen(s, look, v, w, 0.2 + 0.8 * smooth(age / 0.18), dark),
            OverlayPhase::Transcribing => work(s, look, v, w, smooth(age / 0.5), age, dark),
            OverlayPhase::Cleaning => tidy(s, w, age, t.text, t.purple),
            OverlayPhase::Done => verdict(s, w, age, true, t.green, [t.accent, t.amber, t.purple]),
            OverlayPhase::Canceled | OverlayPhase::Error => {
                verdict(s, w, age, false, t.red, [t.red; 3])
            }
            OverlayPhase::Idle if self.walkthrough_recording => listen(s, look, v, w, 1.0, dark),
            OverlayPhase::Idle => s,
        });
        if self.overlay_phase == OverlayPhase::Recording || self.mic_test_active {
            if let Ok(mut shared) = self.meter_voice.lock() {
                shared.clone_from(&self.voice);
            }
            self.meter_rev.bump();
        }
    }

    pub fn refresh_logs_from_disk(&mut self) {
        if let Some(bridge) = self.backend.clone() {
            bridge.refresh_logs();
        }
    }

    pub fn append_scratchpad_reply(&mut self, words: &str) {
        if words.trim().is_empty() {
            return;
        }
        let edit = &mut self.scratchpad_text;
        let separator = if edit.text.trim().is_empty() {
            ""
        } else if edit.text.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        edit.set_caret(edit.text.len());
        edit.insert(&format!("{separator}{}", words.trim()));
        self.stage_scratchpad();
    }

    pub fn insert_scratchpad_dictation(&mut self, words: &str) {
        let edit = &mut self.scratchpad_text;
        let (start, end) = edit.range();
        let context = ow_platform::focus::TextContext {
            before: edit.text[..start].into(),
            selected: edit.selected().into(),
            after: edit.text[end..].into(),
            caret_known: true,
            selection_known: true,
            source: "scratchpad".into(),
        };
        edit.insert(&ow_platform::focus::join_with_context(
            words,
            Some(&context),
        ));
        self.stage_scratchpad();
    }

    /// Record edits in UI order before debouncing the disk write. Shutdown and
    /// backups can then flush the latest revision even during the quiet period.
    pub fn stage_scratchpad(&mut self) {
        if self.scratchpad_last_synced == self.scratchpad_text.text {
            return;
        }
        self.scratchpad_last_synced
            .clone_from(&self.scratchpad_text.text);
        if let Some(b) = &self.backend {
            self.scratchpad_revision = Some(
                b.controller()
                    .scratchpad
                    .edit(self.scratchpad_last_synced.clone()),
            );
            self.scratchpad_save_failed = false;
            self.scratchpad_save_debounce = 0.45;
        }
    }

    pub fn flush_scratchpad(&mut self) {
        self.stage_scratchpad();
        self.scratchpad_save_debounce = 0.0;
        if let (Some(revision), Some(b)) = (self.scratchpad_revision, &self.backend) {
            self.scratchpad_save_failed = false;
            b.flush_scratchpad(revision);
        }
    }

    pub fn shutdown(&mut self) {
        self.stage_scratchpad();
        if let Some(b) = &self.backend {
            b.shutdown();
        }
    }

    /// The controller stores only named profiles. An empty selection uses the
    /// default cleanup switch, which selecting a named format must leave alone.
    pub fn start_profile_id(&self) -> &str {
        if !self.selected_profile_id.is_empty() {
            &self.selected_profile_id
        } else if self.settings.cleanup_enabled {
            "standard-cleanup"
        } else {
            ""
        }
    }

    pub fn choose_start_profile(&mut self, id: &str) {
        if let Some(b) = &self.backend {
            b.select_cleanup_profile(id.to_owned());
        } else if matches!(id, "" | "standard-cleanup") {
            self.selected_profile_id.clear();
            self.settings.cleanup_enabled = !id.is_empty();
        } else {
            self.selected_profile_id = id.to_owned();
        }
    }

    pub fn dispatch_toggle_dictation(&mut self, tx: &mut Tx) {
        if self.backend.is_none() {
            if self.overlay_phase == OverlayPhase::Recording {
                self.overlay_phase = OverlayPhase::Done;
                self.overlay_age = 0.0;
            } else {
                self.overlay_phase = OverlayPhase::Recording;
                self.overlay_age = 0.0;
                self.recording_secs = 0;
                self.voice = Voice::new();
                self.live_preview_text =
                    "Live native GPU dictation powered by RustyWhisper + Rune.".into();
                crate::overlay::open_overlay(self, tx);
            }
            tx.wake_after(Duration::ZERO);
            return;
        }

        let Some(bridge) = self.backend.clone() else {
            return;
        };
        if self.dictation_state == DictationState::Recording
            && self.overlay_phase == OverlayPhase::Recording
        {
            bridge.stop_dictation();
        } else if self.dictation_state == DictationState::Idle && !self.is_busy_dictating() {
            bridge.start_dictation(None);
        }
    }

    pub fn dispatch_cancel_dictation(&mut self, tx: &mut Tx) {
        if let Some(bridge) = self.backend.clone() {
            bridge.cancel_dictation();
        } else {
            self.overlay_phase = OverlayPhase::Canceled;
            self.overlay_age = 0.0;
            tx.wake_after(Duration::ZERO);
        }
    }

    pub fn check_for_updates(&mut self) {
        self.update_modal.open = true;
        if !self.update_checking
            && !self.update_modal.downloading
            && !self.update_needs_restart
            && let Some(bridge) = &self.backend
        {
            self.update_checking = true;
            self.update_modal.rollback_error = None;
            self.update_modal.status_message = None;
            bridge.check_for_updates();
        }
    }

    /// Saves one setting of the app core that the app settings above don't carry.
    pub fn save_core(&mut self, key: &str, value: impl Into<serde_json::Value>) {
        self.save_core_all([(key, value.into())]);
    }

    /// Saves several core settings that must change together.
    pub fn save_core_all<'a>(
        &mut self,
        changes: impl IntoIterator<Item = (&'a str, serde_json::Value)>,
    ) {
        let patch: serde_json::Map<_, _> = changes
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect();
        // Shown at once. A refused change comes back with the saved values.
        self.set_deep.core.extend(patch.clone());
        if let Some(b) = self.backend.clone() {
            b.patch_core(patch);
        }
    }

    /// Opens a drop-down's own list under the control keyed `menu.anchor`.
    pub fn open_choice(&mut self, menu: ChoiceMenu) {
        self.choice_menu = Some(menu);
        self.menu = Some(DropdownMenu::Choice);
    }

    pub fn dispatch_patch_settings(&mut self, patch: ow_app::controller::UiAppSettingsPatch) {
        if let Some(bridge) = self.backend.clone() {
            bridge.update_settings(patch);
        } else {
            // Without a backend the preview keeps the change itself.
            let merged = serde_json::to_value(&self.settings).and_then(|mut all| {
                if let (Some(all), Ok(serde_json::Value::Object(patch))) =
                    (all.as_object_mut(), serde_json::to_value(&patch))
                {
                    all.extend(patch.into_iter().filter(|(_, value)| !value.is_null()));
                }
                serde_json::from_value(all)
            });
            if let Ok(settings) = merged {
                self.settings = settings;
            }
            if let Some(look) = patch.overlay_look {
                self.look = ow_app::controller::parse_recording_overlay_look(&look);
            }
            if patch.theme_mode.is_some() {
                self.apply_theme_from_settings();
            }
        }
    }
}

pub(crate) fn default_ui_settings() -> UiAppSettings {
    UiAppSettings {
        auto_paste: true,
        copy_to_clipboard: true,
        restore_clipboard: true,
        minimize_to_tray: true,
        launch_at_login: false,
        retention_mode: "unlimited".into(),
        retention_max_count: 500,
        retention_max_mb: 1024,
        audio_input_device_id: None,
        audio_input_priority: Vec::new(),
        echo_cancellation: false,
        noise_suppression: true,
        vad_enabled: true,
        selected_backend: "parakeet".into(),
        selected_model_id: "parakeet-tdt-0.6b-v3".into(),
        speech_endpoint_id: String::new(),
        speech_destination: String::new(),
        speech_service_name: String::new(),
        speech_service_local: true,
        compute_device: "auto".into(),
        language: "en".into(),
        engine_language: "en".into(),
        language_options: vec![
            "auto".into(),
            "en".into(),
            "es".into(),
            "de".into(),
            "fr".into(),
        ],
        dictation_languages: vec!["en".into(), "es".into(), "de".into()],
        active_language: "en".into(),
        streaming_enabled: true,
        hf_access_policy: "ask".into(),
        record_toggle_hotkey: "Ctrl+Shift+Space".into(),
        global_hotkeys_enabled: true,
        hands_free_latch: false,
        cancel_hotkey: "Escape".into(),
        toggle_hotkey: "Ctrl+Shift+Space".into(),
        minimize_tray_hotkey: String::new(),
        scratchpad_hotkey: String::new(),
        route_by_voice_hotkey: String::new(),
        paste_original_hotkey: String::new(),
        switch_language_hotkey: String::new(),
        screenshot_hotkey: String::new(),
        record_mode: "toggle".into(),
        meeting_toggle_hotkey: String::new(),
        walkthrough_hotkey: String::new(),
        paste_walkthrough_hotkey: String::new(),
        command_mode_hotkey: String::new(),
        theme_mode: "system".into(),
        accent_color: "blue".into(),
        accent_pinned: false,
        font_scale: 100,
        last_tab_index: 0,
        desktop_mode: ow_core::window_layout::DesktopMode::Normal,
        host_view: None,
        scratchpad_always_on_top: false,
        guided_setup_state: ow_core::window_layout::GuidedSetup::Completed,
        whats_new_seen: String::new(),
        macos_accessibility_intro_seen: false,
        macos_accessibility_granted: None,
        macos_signing_notice_seen: false,
        update_restart_prompt_enabled: true,
        walkthrough_intro_seen: true,
        walkthrough_closed: String::new(),
        meeting_mode_notice: None,
        overlay_look: "bars".into(),
        overlay_visible_look: "bars".into(),
        overlay_show_labels: true,
        overlay_label_parts: None,
        preview_layout: "bottom_bar".into(),
        preview_font_size_pt: 13,
        cleanup_enabled: true,
        cleanup_level: "medium".into(),
        cleanup_preset: "medium".into(),
        cleanup_provider: "openai".into(),
        cleanup_model: "gpt-4o-mini".into(),
        cleanup_endpoint_provider: "openai".into(),
        cleanup_installed_agent_id: None,
        cleanup_model_memory: std::collections::BTreeMap::new(),
        cleanup_model_sort: "recommended".into(),
        cleanup_agent_offer_pending: false,
        cleanup_custom_prompt: String::new(),
        meeting_setup_complete: true,
        meeting_mode_intro_seen: true,
        meeting_separate_engine: false,
        meeting_resolved_model: "parakeet-tdt-0.6b-v3".into(),
        meeting_auto_notes: true,
        meeting_insights_enabled: true,
        meeting_past_recall_enabled: true,
        meeting_dashboard_bind: "localhost".into(),
        meeting_dashboard_port: 8768,
        meeting_builtin_available: true,
        meeting_llm_provider: "openai".into(),
        meeting_llm_model: "gpt-4o-mini".into(),
        meeting_model_memory: std::collections::BTreeMap::new(),
        walkthrough_default_export: "markdown".into(),
        walkthrough_ai_writeup: true,
        mcp_session_active: false,
        mcp_port: 8767,
        mcp_allow_write_tools: false,
        remote_paired_host: None,
        remote_host_address: String::new(),
        remote_connected: false,
        check_for_updates: true,
        notify_updates: true,
        beta_channel: false,
        developer_mode: false,
    }
}
