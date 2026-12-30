//! Direct Rust bridge between `ow-app`'s [`AppController`] and Rune's [`AppHandle<AppState>`].
//!
//! Zero JSON IPC round-trips for commands: every UI action dispatches onto our multi-thread
//! Tokio runtime, invokes `AppController` directly, and pushes typed updates straight back
//! onto Rune's UI thread via `AppHandle::update`.

use crate::app_models::{
    CallCardUiState, LogReviewUiState, SnapDestination, SnapSessionState, WalkthroughReadyUiState,
};
use crate::media::{CachedImage, decode_data_url};
use crate::overlay;
use crate::state::{AppState, ConsentDialogState, LogEntryRow, OverlayPhase, ToastTone};
use crate::voice::Voice;
use ow_ai::text::profiles::CleanupProfile;
use ow_app::bootstrap::{BootstrapOptions, run_bootstrap_with_invite};
use ow_app::call_watch::{CallAppRule, CallCard};
use ow_app::controller::{
    ApiKeyStatus, AppController, AudioPlaybackState, AutomationActionInput, AutomationActionItem,
    CleanupProfileLibrary, EventEmitter, UiAppSettings, UiAppSettingsPatch, UiAppStyleRule,
    UiAppStyleRuleInput, UiAudioDevice, UiBackupStatus, UiCleanupRule, UiCleanupRuleInput,
    UiDictionaryEntry, UiDictionaryEntryInput, UiHistoryEntry, UiHistoryEntryPatch, UiHistoryQuery,
    UiMeetingDetail, UiMeetingSummary, UiRuntimeStatus, UiSnippetEntry, UiSnippetEntryInput,
    UiSpeechModelInfo, UiStatsSummary, UiUploadFileInput, UiUploadJob, WalkthroughReady,
};
use ow_app::controller_hooks::HooksState;
use ow_app::controller_plugins::PluginsState;
use ow_app::controller_storage::SaveFoldersState;
use ow_app::phase8_dtos::{
    DiagnosticsSummary, InstalledAgentInfo, MeetingSpeakerRename, MeetingUpdatePatch,
    RemoteStatusSummary, UiAppUsageBreakdown,
};
use ow_app::runtime::{TokioSpawner, install_spawner};
use ow_app::runtime_discovery::UiComponentInfo;
use ow_app::servers::ServerStatuses;
use ow_automation::actions::walkthrough::Destination as WalkthroughSendDestination;
use ow_core::{AppPaths, DictationState, WalkthroughSnapMode};
use ow_platform::diagnostics::Diagnostics;
use ow_platform::logs::{
    Kind as PrivacyKind, KnownNames, LogFilter, LogReview, ReviewOptions, ReviewStore, save_review,
};
use ow_walkthrough::desktop::{LiveBoardEdit, UiWalkthroughDetail, UiWalkthroughSummary};
use rune::AppHandle;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tracing::{info, warn};

/// Full initial backend state gathered off the UI thread during startup so the main window
/// opens immediately and applies the snapshot in under 1 ms.
pub struct InitialBackendSnapshot {
    pub settings: UiAppSettings,
    pub profiles: Vec<CleanupProfile>,
    pub selected_profile_id: String,
    pub devices: Vec<UiAudioDevice>,
    pub models: Vec<UiSpeechModelInfo>,
    pub runtime_status: UiRuntimeStatus,
    pub dictation_state: DictationState,
    pub history: Vec<UiHistoryEntry>,
    pub meetings: Vec<UiMeetingSummary>,
    pub selected_meeting: Option<UiMeetingDetail>,
    pub walkthroughs: Vec<UiWalkthroughSummary>,
    pub selected_walkthrough: Option<UiWalkthroughDetail>,
    pub dictionary: Vec<UiDictionaryEntry>,
    pub snippets: Vec<UiSnippetEntry>,
    pub app_styles: Vec<UiAppStyleRule>,
    pub cleanup_rules: Vec<UiCleanupRule>,
    pub api_keys: Vec<ApiKeyStatus>,
    pub stats: Option<UiStatsSummary>,
    pub app_breakdown: Vec<UiAppUsageBreakdown>,
    pub backup_status: Option<UiBackupStatus>,
    pub save_folders: SaveFoldersState,
    pub server_statuses: ServerStatuses,
    pub hooks_state: HooksState,
    pub plugins_state: PluginsState,
    pub remote_status: RemoteStatusSummary,
    pub diagnostics: DiagnosticsSummary,
    pub installed_agents: Vec<InstalledAgentInfo>,
    pub upload_jobs: Vec<UiUploadJob>,
    pub playback: AudioPlaybackState,
    pub automation_actions: Vec<AutomationActionItem>,
    pub call_app_rules: Vec<CallAppRule>,
    pub components: Vec<UiComponentInfo>,
    pub gpu_crash_offer_message: Option<String>,
    pub walkthrough_auto_mode: bool,
    pub walkthrough_capture_delay_secs: u8,
    pub walkthrough_minimize_to_tray: bool,
    pub walkthrough_follow_notes: bool,
    pub walkthrough_writer_agent: String,
    pub walkthrough_writeup_instructions: String,
    pub walkthrough_snap_mode: String,
    pub walkthrough_ready: Option<WalkthroughReady>,
    pub call_card: Option<CallCard>,
    pub log_lines: Vec<LogEntryRow>,
}

pub fn read_recent_log_lines(paths: &AppPaths) -> Vec<LogEntryRow> {
    let path = ow_app::logging::log_file(paths);
    let Ok(content) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    content
        .lines()
        .rev()
        .take(250)
        .map(|line| {
            let level = if line.contains(" ERROR ") {
                "ERROR"
            } else if line.contains(" WARN ") {
                "WARN"
            } else if line.contains(" DEBUG ") {
                "DEBUG"
            } else {
                "INFO"
            }
            .to_string();
            LogEntryRow {
                level,
                line: line.to_string(),
            }
        })
        .collect()
}

/// Receives every `AppController` UI event and forwards it straight onto Rune's UI thread.
pub struct RuneEventEmitter {
    handle: OnceLock<AppHandle<AppState>>,
}

impl Default for RuneEventEmitter {
    fn default() -> Self {
        Self::new()
    }
}

impl RuneEventEmitter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            handle: OnceLock::new(),
        }
    }

    pub fn attach(&self, handle: AppHandle<AppState>) {
        let _ = self.handle.set(handle);
    }
}

impl EventEmitter for RuneEventEmitter {
    fn emit(&self, event_name: &str, payload: Value) {
        let Some(handle) = self.handle.get().cloned() else {
            return;
        };
        let name = event_name.to_string();
        handle.update(move |state, tx| {
            apply_backend_event(state, &name, &payload, tx);
        });
    }
}

/// Owns the Tokio runtime and live `AppController` for the Rune desktop app.
pub struct BackendBridge {
    runtime: tokio::runtime::Runtime,
    controller: Arc<AppController>,
    emitter: Arc<RuneEventEmitter>,
    app_handle: OnceLock<AppHandle<AppState>>,
    log_reviews: Mutex<ReviewStore>,
}

impl BackendBridge {
    /// Bootstrap the real OpenWhisper desktop backend (`ow-app`).
    pub fn boot(data_dir: Option<PathBuf>) -> Result<Arc<Self>, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("ow-rune-tokio")
            .build()
            .map_err(|e| format!("failed to build Tokio runtime: {e}"))?;

        install_spawner(Arc::new(TokioSpawner::new(runtime.handle().clone())));

        let mut opts = BootstrapOptions::default();
        if let Some(dir) = data_dir {
            opts.paths_override = Some(AppPaths::for_data_dir(
                &dir,
                ow_core::AppIdentity::default(),
            ));
        }

        let bootstrap_ctx = run_bootstrap_with_invite(opts, None)
            .map_err(|e| format!("OpenWhisper bootstrap failed: {e}"))?;

        let diagnostics = Diagnostics::start(bootstrap_ctx.paths.log_dir.clone());
        let emitter = Arc::new(RuneEventEmitter::new());
        let controller = Arc::new(
            AppController::production(bootstrap_ctx, Arc::clone(&emitter) as Arc<dyn EventEmitter>)
                .with_diagnostics(diagnostics),
        );

        Ok(Arc::new(Self {
            runtime,
            controller,
            emitter,
            app_handle: OnceLock::new(),
            log_reviews: Mutex::new(ReviewStore::default()),
        }))
    }

    /// Attach Rune's `AppHandle` and start background OpenWhisper services (hotkeys, runtime
    /// discovery, call watch, hooks, backup scheduler, remote sharing, and single-instance wake).
    pub fn attach_and_start_services(self: &Arc<Self>, handle: AppHandle<AppState>) {
        self.emitter.attach(handle.clone());
        let _ = self.app_handle.set(handle.clone());

        let wake_handle = handle.clone();
        let wake_ctrl = Arc::clone(&self.controller);
        if !self
            .controller
            .start_single_instance_wake_server(move |_cmd| {
                wake_ctrl.hotkey_backend().refresh_keyboard();
                wake_handle.show();
                wake_handle.focus();
            })
        {
            warn!("Single-instance wake IPC listener unavailable");
        }

        self.controller
            .hotkey_runtime()
            .start(Arc::clone(&self.controller));
        self.controller.start_background_runtime_tasks();
        self.controller.start_call_watch();
        self.controller.start_hooks();
        self.controller.start_backup_scheduler();
        self.controller.resume_sharing();
        info!("OpenWhisper Rune backend services started");
    }

    #[must_use]
    pub fn controller(&self) -> &Arc<AppController> {
        &self.controller
    }

    #[must_use]
    pub fn tokio_handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    pub fn shutdown(&self) {
        if !self.controller.is_shutting_down() {
            let _ = self.controller.shutdown();
        }
    }

    pub fn update_ui(&self, f: impl FnOnce(&mut AppState, &mut rune::Tx) + Send + 'static) {
        if let Some(handle) = self.app_handle.get() {
            handle.update(f);
        }
    }

    pub fn run_blocking<T, W, U>(self: &Arc<Self>, work: W, on_ui: U)
    where
        T: Send + 'static,
        W: FnOnce(Arc<AppController>) -> T + Send + 'static,
        U: FnOnce(&mut AppState, &mut rune::Tx, T) + Send + 'static,
    {
        let ctrl = Arc::clone(&self.controller);
        let bridge = Arc::clone(self);
        self.runtime.spawn_blocking(move || {
            let result = work(ctrl);
            bridge.update_ui(move |state, tx| on_ui(state, tx, result));
        });
    }

    pub fn run_async<F, T, U>(self: &Arc<Self>, work: F, on_ui: U)
    where
        T: Send + 'static,
        F: std::future::Future<Output = T> + Send + 'static,
        U: FnOnce(&mut AppState, &mut rune::Tx, T) + Send + 'static,
    {
        let bridge = Arc::clone(self);
        self.runtime.spawn(async move {
            let result = work.await;
            bridge.update_ui(move |state, tx| on_ui(state, tx, result));
        });
    }

    // -------------------------------------------------------------------------
    // High-level typed commands wired directly to AppController
    // -------------------------------------------------------------------------

    pub fn start_dictation(self: &Arc<Self>, profile_id: Option<String>) {
        self.run_blocking(
            move |ctrl| {
                if let Some(pid) = profile_id {
                    ctrl.start_profile_dictation(&pid)
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                } else {
                    ctrl.start_dictation()
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn stop_dictation(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.stop_dictation().map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(resp) => {
                    s.dictation_state = resp.state;
                    if let Some(entry) = resp.entry {
                        s.last_result_id = Some(entry.id.clone());
                        s.history.retain(|h| h.id != entry.id);
                        s.history.insert(0, entry);
                    }
                    if let Some(bridge) = s.backend.clone() {
                        bridge.refresh_stats();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn cancel_dictation(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.cancel_dictation().map_err(|e| e.to_string()),
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    pub fn select_cleanup_profile(self: &Arc<Self>, profile_id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.select_cleanup_profile(&profile_id)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(lib) => {
                    s.profiles = lib.profiles;
                    s.selected_profile_id = lib.selected_id;
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn update_settings(self: &Arc<Self>, patch: UiAppSettingsPatch) {
        self.run_blocking(
            move |ctrl| ctrl.update_settings(patch).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(next) => {
                    s.look = ow_app::controller::parse_recording_overlay_look(&next.overlay_look);
                    s.settings = next;
                    s.apply_theme_from_settings();
                    if let Some(bridge) = s.backend.clone() {
                        bridge.refresh_models_and_runtime();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn query_history(
        self: &Arc<Self>,
        search: String,
        starred_only: bool,
        source: Option<String>,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.query_history(UiHistoryQuery {
                    local_only: false,
                    search: if search.trim().is_empty() {
                        None
                    } else {
                        Some(search)
                    },
                    source,
                    tag: None,
                    starred_only: if starred_only { Some(true) } else { None },
                    limit: Some(200),
                    offset: None,
                })
                .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(rows) => s.history = rows,
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn update_history_entry(self: &Arc<Self>, id: String, patch: UiHistoryEntryPatch) {
        self.run_blocking(
            move |ctrl| {
                ctrl.update_history_entry(&id, patch)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(Some(updated)) => {
                    if let Some(row) = s.history.iter_mut().find(|r| r.id == updated.id) {
                        *row = updated.clone();
                    }
                    if s.viewing_entry.as_ref().is_some_and(|v| v.id == updated.id) {
                        s.viewing_entry = Some(updated);
                    }
                    s.toast("Saved changes", ToastTone::Success, tx);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_history_entry(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_history_entry(&id)
                    .map(|_| id)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(id) => {
                    s.history.retain(|h| h.id != id);
                    if s.viewing_entry.as_ref().is_some_and(|v| v.id == id) {
                        s.viewing_entry = None;
                    }
                    if s.last_result_id.as_deref() == Some(id.as_str()) {
                        s.last_result_id = None;
                    }
                    s.toast("Recording deleted", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn retry_history_entry(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.retry_recording(&id).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(entry) => {
                    if let Some(row) = s.history.iter_mut().find(|r| r.id == entry.id) {
                        *row = entry.clone();
                    }
                    if s.viewing_entry.as_ref().is_some_and(|v| v.id == entry.id) {
                        s.viewing_entry = Some(entry);
                    }
                    s.toast("Re-transcribed recording", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn play_audio_file(self: &Arc<Self>, path: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.audio_playback_play(&path, 0)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(p) => {
                    s.playback = ow_app::controller::AudioPlaybackState {
                        playing: p.playing,
                        path: Some(p.path),
                        position_ms: p.position_ms,
                        duration_ms: p.duration_ms,
                    };
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn toggle_pause_audio(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.audio_playback_pause(),
            |s, _tx, p| {
                s.playback.playing = p.playing;
                s.playback.position_ms = p.position_ms;
            },
        );
    }

    pub fn seek_audio(self: &Arc<Self>, pos_ms: u64) {
        self.run_blocking(
            move |ctrl| ctrl.audio_playback_seek(pos_ms).map_err(|e| e.to_string()),
            |s, _tx, res| {
                if let Ok(p) = res {
                    s.playback.position_ms = p.position_ms;
                }
            },
        );
    }

    pub fn pick_and_enqueue_upload_files(self: &Arc<Self>, model_id: String) {
        self.run_blocking(
            move |ctrl| {
                let picked = ctrl.pick_upload_files().map_err(|e| e.to_string())?;
                if picked.is_empty() {
                    return Ok(None);
                }
                ctrl.enqueue_upload_files(picked, model_id)
                    .map(Some)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(Some(jobs)) => {
                    s.upload_jobs = jobs;
                    s.toast("Queued audio files for transcription", ToastTone::Info, tx);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn enqueue_upload_files(self: &Arc<Self>, files: Vec<UiUploadFileInput>, model_id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.enqueue_upload_files(files, model_id)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(jobs) => {
                    s.upload_jobs = jobs;
                    s.toast("Queued audio file for transcription", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn toggle_mic_test(self: &Arc<Self>, start: bool, device_id: Option<String>) {
        self.run_blocking(
            move |ctrl| {
                if start {
                    ctrl.start_mic_test(device_id)
                        .map(|r| r.active)
                        .map_err(|e| e.to_string())
                } else {
                    let _ = ctrl.stop_mic_test();
                    Ok(false)
                }
            },
            |s, tx, res| match res {
                Ok(active) => {
                    s.mic_test_active = active;
                    tx.wake_after(Duration::ZERO);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    // -------------------------------------------------------------------------
    // Meetings
    // -------------------------------------------------------------------------

    pub fn refresh_meetings(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.list_meetings().map_err(|e| e.to_string()),
            |s, _tx, res| {
                if let Ok(list) = res {
                    s.meetings = list;
                }
            },
        );
    }

    pub fn load_meeting_detail(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.get_meeting_detail(&id).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(Some(detail)) => s.selected_meeting = Some(detail),
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn start_meeting(self: &Arc<Self>, title: String, with_insights: bool) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                ctrl.start_meeting(title, with_insights)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.meeting_busy = false;
                match res {
                    Ok(detail) => {
                        s.active_meeting_id = Some(detail.id.clone());
                        s.selected_meeting = Some(detail);
                        s.meeting_recording = true;
                        s.meeting_paused = false;
                        s.meeting_elapsed_secs = 0;
                        s.toast("Meeting recording started", ToastTone::Success, tx);
                        if let Some(bridge) = s.backend.clone() {
                            bridge.refresh_meetings();
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn stop_meeting(self: &Arc<Self>, id: String) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move { ctrl.stop_meeting(&id).await.map_err(|e| e.to_string()) },
            |s, tx, res| {
                s.meeting_busy = false;
                match res {
                    Ok(detail) => {
                        s.meeting_recording = false;
                        s.meeting_paused = false;
                        s.active_meeting_id = None;
                        if let Some(d) = detail {
                            s.selected_meeting = Some(d);
                        }
                        s.toast("Meeting stopped and saved", ToastTone::Success, tx);
                        if let Some(bridge) = s.backend.clone() {
                            bridge.refresh_meetings();
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn pause_or_resume_meeting(self: &Arc<Self>, id: String, pause: bool) {
        self.run_blocking(
            move |ctrl| {
                if pause {
                    ctrl.pause_meeting(&id)
                        .map(|_| true)
                        .map_err(|e| e.to_string())
                } else {
                    ctrl.resume_meeting(&id)
                        .map(|_| false)
                        .map_err(|e| e.to_string())
                }
            },
            |s, tx, res| match res {
                Ok(paused) => s.meeting_paused = paused,
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn update_meeting(self: &Arc<Self>, id: String, patch: MeetingUpdatePatch) {
        self.run_blocking(
            move |ctrl| ctrl.update_meeting(&id, patch).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(Some(detail)) => {
                    s.selected_meeting = Some(detail);
                    s.toast("Meeting updated", ToastTone::Success, tx);
                    if let Some(bridge) = s.backend.clone() {
                        bridge.refresh_meetings();
                    }
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_meeting(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_meeting(&id)
                    .map(|_| id)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(id) => {
                    s.meetings.retain(|m| m.id != id);
                    if s.selected_meeting.as_ref().is_some_and(|m| m.id == id) {
                        s.selected_meeting = None;
                    }
                    s.toast("Meeting deleted", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn ask_meeting_question(self: &Arc<Self>, meeting_id: String, question: String) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                ctrl.ask_meeting_question(&meeting_id, question)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(ans) => s.meeting_last_answer = Some(ans.answer),
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn open_meeting_dashboard(self: &Arc<Self>, meeting_id: String) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                ctrl.open_meeting_dashboard(&meeting_id)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(links) => {
                    s.meeting_dashboard_links = Some(links.clone());
                    let _ = ow_automation::actions::runtime::LinkOpener::open_url(
                        &ow_app::adapters::OsLinkOpener,
                        &links.host_url,
                    );
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn export_meeting(self: &Arc<Self>, id: String, format: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.export_meeting(&id, &format, None)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(out) => s.toast(
                    format!("Exported {}", out.file_name),
                    ToastTone::Success,
                    tx,
                ),
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    // -------------------------------------------------------------------------
    // Walkthroughs
    // -------------------------------------------------------------------------

    pub fn refresh_walkthroughs(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.list_walkthroughs(),
            |s, _tx, list| s.walkthroughs = list,
        );
    }

    pub fn load_walkthrough_detail(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.get_walkthrough_detail(&id),
            |s, _tx, res| {
                if let Some(detail) = res {
                    s.selected_walkthrough = Some(detail);
                }
            },
        );
    }

    pub fn start_walkthrough(self: &Arc<Self>, title: String) {
        self.run_blocking(
            move |ctrl| ctrl.start_walkthrough(title).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(detail) => {
                    s.active_walkthrough = Some(detail.clone());
                    s.selected_walkthrough = Some(detail);
                    s.walkthrough_recording = true;
                    s.walkthrough_paused = false;
                    s.toast("Walkthrough capture started", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn snap_walkthrough(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.capture_walkthrough_shot(&id, None)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(detail) => {
                    s.active_walkthrough = Some(detail.clone());
                    s.selected_walkthrough = Some(detail);
                    s.toast("Captured walkthrough step", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn pause_walkthrough(self: &Arc<Self>, id: String, paused: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.pause_walkthrough(&id, paused)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| match res {
                Ok(Some(detail)) => {
                    s.walkthrough_paused = paused;
                    s.active_walkthrough = Some(detail.clone());
                    s.selected_walkthrough = Some(detail);
                }
                Ok(None) => s.walkthrough_paused = paused,
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn stop_walkthrough(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.stop_walkthrough(&id).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(detail) => {
                    s.walkthrough_recording = false;
                    s.walkthrough_paused = false;
                    s.active_walkthrough = None;
                    if let Some(d) = detail {
                        s.selected_walkthrough = Some(d);
                    }
                    s.toast("Walkthrough finished", ToastTone::Success, tx);
                    if let Some(bridge) = s.backend.clone() {
                        bridge.refresh_walkthroughs();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn edit_walkthrough_board(self: &Arc<Self>, id: String, edit: LiveBoardEdit) {
        self.run_blocking(
            move |ctrl| {
                ctrl.edit_walkthrough_board(&id, edit)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(detail) => {
                    if s.walkthrough_recording {
                        s.active_walkthrough = Some(detail.clone());
                    }
                    s.selected_walkthrough = Some(detail);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn generate_walkthrough_writeup(self: &Arc<Self>, id: String, style: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.generate_walkthrough_writeup(&id, style, None)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.walkthrough_writing = false;
                match res {
                    Ok(Some(detail)) => {
                        s.selected_walkthrough = Some(detail);
                        s.toast("Walkthrough write-up ready", ToastTone::Success, tx);
                    }
                    Ok(None) => {}
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn export_walkthrough(self: &Arc<Self>, id: String, format: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.export_walkthrough(&id, &format, None)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(out) => s.toast(
                    format!("Exported {}", out.file_name),
                    ToastTone::Success,
                    tx,
                ),
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_walkthrough(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_walkthrough(&id)
                    .map(|_| id)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(id) => {
                    s.walkthroughs.retain(|w| w.id != id);
                    if s.selected_walkthrough.as_ref().is_some_and(|w| w.id == id) {
                        s.selected_walkthrough = None;
                    }
                    s.toast("Walkthrough deleted", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    // -------------------------------------------------------------------------
    // Personalization, Models, Storage, Updates, Remote, Stats, Consent
    // -------------------------------------------------------------------------

    pub fn upsert_dictionary(self: &Arc<Self>, input: UiDictionaryEntryInput) {
        self.run_blocking(
            move |ctrl| {
                ctrl.upsert_dictionary_entry(input)
                    .and_then(|_| ctrl.list_dictionary())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => {
                    s.dictionary = list;
                    s.dict_phrase_input = rune::TextEdit::new("");
                    s.dict_replace_input = rune::TextEdit::new("");
                    s.toast("Dictionary term saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_dictionary(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_dictionary_entry(&id)
                    .and_then(|_| ctrl.list_dictionary())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => s.dictionary = list,
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn upsert_snippet(self: &Arc<Self>, input: UiSnippetEntryInput) {
        self.run_blocking(
            move |ctrl| {
                ctrl.upsert_snippet_entry(input)
                    .and_then(|_| ctrl.list_snippets())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => {
                    s.snippets = list;
                    s.snippet_trigger_input = rune::TextEdit::new("");
                    s.snippet_expand_input = rune::TextEdit::new("");
                    s.toast("Snippet saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_snippet(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_snippet_entry(&id)
                    .and_then(|_| ctrl.list_snippets())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => s.snippets = list,
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn upsert_app_style(self: &Arc<Self>, input: UiAppStyleRuleInput) {
        self.run_blocking(
            move |ctrl| {
                ctrl.upsert_app_style(input)
                    .and_then(|_| ctrl.list_app_styles())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => {
                    s.app_styles = list;
                    s.style_app_input = rune::TextEdit::new("");
                    s.style_tone_input = rune::TextEdit::new("");
                    s.toast("App style saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_app_style(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_app_style(&id)
                    .and_then(|_| ctrl.list_app_styles())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => s.app_styles = list,
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn upsert_cleanup_rule(self: &Arc<Self>, input: UiCleanupRuleInput) {
        self.run_blocking(
            move |ctrl| {
                ctrl.upsert_cleanup_rule(input)
                    .and_then(|_| ctrl.list_cleanup_rules())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => {
                    s.cleanup_rules = list;
                    s.rule_name_input = rune::TextEdit::new("");
                    s.rule_inst_input = rune::TextEdit::new("");
                    s.toast("Cleanup rule saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_cleanup_rule(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_cleanup_rule(&id)
                    .and_then(|_| ctrl.list_cleanup_rules())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(list) => s.cleanup_rules = list,
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn save_api_key(self: &Arc<Self>, provider: String, key: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.set_api_key(&provider, &key)
                    .map(|_| ctrl.list_api_key_status())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(keys) => {
                    s.api_keys = keys;
                    s.api_key_input = rune::TextEdit::new("");
                    s.toast(
                        "API key saved securely in system keyring",
                        ToastTone::Success,
                        tx,
                    );
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_api_key(self: &Arc<Self>, provider: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_api_key(&provider)
                    .map(|_| ctrl.list_api_key_status())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(keys) => {
                    s.api_keys = keys;
                    s.toast("API key removed", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn refresh_models_and_runtime(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                (
                    ctrl.list_speech_models(),
                    ctrl.get_runtime_status(),
                    ctrl.list_audio_devices().unwrap_or_default(),
                )
            },
            |s, _tx, (models, runtime, devices)| {
                s.models = models;
                s.runtime_status = runtime;
                s.devices = devices;
            },
        );
    }

    pub fn reload_runtime(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.reload_runtime(),
            |s, tx, status| {
                s.runtime_status = status;
                s.toast("Speech runtime reloaded", ToastTone::Success, tx);
            },
        );
    }

    pub fn refresh_stats(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                (
                    ctrl.get_stats_summary().ok(),
                    ctrl.get_app_breakdown_stats().unwrap_or_default(),
                )
            },
            |s, _tx, (stats, breakdown)| {
                if let Some(st) = stats {
                    s.stats = st;
                }
                s.app_breakdown = breakdown;
            },
        );
    }

    pub fn check_for_updates(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.check_for_updates().map_err(|e| e.to_string()),
            |s, tx, res| {
                s.update_checking = false;
                match res {
                    Ok(outcome) => {
                        let msg = if outcome.update_available {
                            format!("Update {} available!", outcome.latest_version)
                        } else {
                            "You are on the latest version.".into()
                        };
                        s.update_outcome = Some(outcome);
                        s.toast(msg, ToastTone::Info, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Warning, tx),
                }
            },
        );
    }

    pub fn create_backup_now(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                ctrl.save_backup_archive(true)
                    .map(|_| ctrl.backup_status().ok())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(status) => {
                    s.backup_status = status;
                    s.toast("Backup archive saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn set_server_enabled(self: &Arc<Self>, server: String, enabled: bool) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                ctrl.set_server_enabled(&server, enabled)
                    .await
                    .map(|_| ctrl.get_server_statuses())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(statuses) => {
                    s.server_statuses = Some(statuses);
                    s.toast("Server updated", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn set_remote_host_mode(self: &Arc<Self>, enabled: bool) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                ctrl.set_remote_host_mode(enabled)
                    .await
                    .map(|_| ctrl.get_remote_status())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(status) => {
                    s.remote_status = Some(status);
                    s.toast("Remote Engine mode updated", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn save_scratchpad_entry(self: &Arc<Self>, text: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.save_scratchpad_entry("Scratchpad".into(), text)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(entry) => {
                    s.history.insert(0, entry);
                    s.toast("Saved scratchpad to history", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn respond_consent(self: &Arc<Self>, request_id: String, approved: bool) {
        self.run_blocking(
            move |ctrl| ctrl.respond_consent(&request_id, approved),
            |s, _tx, _res| {
                s.consent_prompt = None;
            },
        );
    }

    // -------------------------------------------------------------------------
    // Full-app parity commands: Walkthroughs, Snap, Call Card, Profiles, Actions,
    // Hotkeys, Export, Components, Updates, Nearby Hosts, Log Review
    // -------------------------------------------------------------------------

    pub fn start_interactive_walkthrough(self: &Arc<Self>, title: String, auto_mode: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.start_interactive_walkthrough(title, auto_mode, None)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(detail) => {
                    s.walkthrough_recording = true;
                    s.walkthrough_paused = false;
                    s.walkthrough_ui.elapsed_secs = detail.duration_sec as f32;
                    s.walkthrough_ui.cancel_confirming = false;
                    s.active_walkthrough = Some(detail.clone());
                    s.selected_walkthrough = Some(detail);
                    crate::windows::walkthrough_column::open(s, tx);
                    s.toast("Walkthrough capture started", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn cancel_walkthrough(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.cancel_walkthrough(&id).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(_) => {
                    s.walkthrough_recording = false;
                    s.walkthrough_paused = false;
                    s.active_walkthrough = None;
                    s.walkthrough_ui.cancel_confirming = false;
                    crate::windows::walkthrough_column::close(s);
                    crate::windows::ink::close(s);
                    if let Some(b) = s.backend.clone() {
                        b.refresh_walkthroughs();
                    }
                    s.toast("Walkthrough discarded", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn hold_walkthrough_note(self: &Arc<Self>, id: String, held: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.hold_walkthrough_note(&id, held)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Warning, tx);
                } else {
                    s.walkthrough_ui.note_held = held;
                }
            },
        );
    }

    pub fn load_walkthrough_shot_thumbnails(
        self: &Arc<Self>,
        walkthrough_id: String,
        shot_ids: Vec<String>,
    ) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                let mut decoded = Vec::new();
                for sid in shot_ids {
                    let wt = walkthrough_id.clone();
                    let sid_clone = sid.clone();
                    let c = Arc::clone(&ctrl);
                    let shot_opt = tokio::task::spawn_blocking(move || {
                        c.walkthrough_preview_for_display(&wt, Some(&sid_clone), true)
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(shot) = shot_opt
                        && let Some(url) = shot.image_data_url
                        && let Some(bytes) = decode_data_url(&url)
                        && let Ok((w, h, rgba)) =
                            rune::decode_rgba_scaled(bytes, 640, rune::ImageLimits::new()).await
                    {
                        decoded.push((sid, w, h, rgba));
                    }
                }
                decoded
            },
            |s, _tx, items| {
                for (sid, w, h, rgba) in items {
                    s.media.insert_rgba(sid, w, h, rgba);
                }
            },
        );
    }

    pub fn capture_snap_frame(
        self: &Arc<Self>,
        destination: SnapDestination,
        start_in_markup: bool,
    ) {
        self.run_blocking(
            move |ctrl| {
                let img = ctrl.capture_frame(None).map_err(|e| e.to_string())?;
                Ok::<_, String>((img.width, img.height, img.pixels))
            },
            move |s, tx, res| match res {
                Ok((w, h, rgba)) => {
                    let cached = CachedImage::from_rgba(w, h, rgba);
                    s.snap_session = Some(SnapSessionState::new(
                        destination.clone(),
                        cached,
                        start_in_markup,
                    ));
                    crate::windows::snap::open(s, tx);
                }
                Err(err) => s.toast(
                    format!("Screen capture failed: {err}"),
                    ToastTone::Danger,
                    tx,
                ),
            },
        );
    }

    pub fn save_walkthrough_shot_markup(
        self: &Arc<Self>,
        walkthrough_id: String,
        shot_id: String,
        data_url: String,
        summary: String,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.save_walkthrough_shot_markup(&walkthrough_id, &shot_id, data_url, summary)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(detail) => {
                    if s.active_walkthrough
                        .as_ref()
                        .is_some_and(|w| w.id == detail.id)
                    {
                        s.active_walkthrough = Some(detail.clone());
                    }
                    s.selected_walkthrough = Some(detail);
                    s.toast("Saved screenshot markup", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn capture_walkthrough_shot_from_png(
        self: &Arc<Self>,
        walkthrough_id: String,
        _data_url: String,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.capture_walkthrough_shot(&walkthrough_id, None)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(detail) => {
                    let ids: Vec<String> = detail.shots.iter().map(|sh| sh.id.clone()).collect();
                    let wid = detail.id.clone();
                    s.active_walkthrough = Some(detail.clone());
                    s.selected_walkthrough = Some(detail);
                    if let Some(b) = s.backend.clone() {
                        b.load_walkthrough_shot_thumbnails(wid, ids);
                    }
                    s.toast("Captured walkthrough step", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn dismiss_walkthrough_ready(self: &Arc<Self>, id: String, version: u32) {
        self.run_blocking(
            move |ctrl| ctrl.dismiss_walkthrough_ready(&id, version),
            |s, _tx, _| {
                s.walkthrough_ready = None;
                crate::windows::walkthrough_ready::close(s);
            },
        );
    }

    pub fn copy_ready_reference(self: &Arc<Self>, id: String, version: u32) {
        self.run_blocking(
            move |ctrl| {
                ctrl.copy_ready_reference(&id, version)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(()) => s.toast("Reference copied", ToastTone::Success, tx),
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn load_walkthrough_send_options(self: &Arc<Self>) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                ctrl.walkthrough_send_options()
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(opts) => s.walkthrough_ui.send_options = Some(opts),
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn send_walkthrough_to_agent(
        self: &Arc<Self>,
        id: String,
        version: u32,
        destination: WalkthroughSendDestination,
    ) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                ctrl.send_walkthrough_to_agent(id, version, destination)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(msg) => {
                    s.walkthrough_ui.send_menu_open = false;
                    s.toast(msg, ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn patch_walkthrough_core_settings(
        self: &Arc<Self>,
        auto_mode: bool,
        capture_delay_secs: u8,
        snap_mode: String,
        minimize_to_tray: bool,
        follow_notes: bool,
        writer_agent: String,
        instructions: String,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.commit_core_settings(|cur| {
                    let mut next = cur.clone();
                    next.walkthroughs.walkthrough_auto_mode = auto_mode;
                    next.walkthroughs.walkthrough_capture_delay = u16::from(capture_delay_secs);
                    next.walkthroughs.walkthrough_minimize_to_tray = minimize_to_tray;
                    next.walkthroughs.walkthrough_write_up_notes = follow_notes;
                    next.walkthroughs.walkthrough_write_up_agent = writer_agent.clone();
                    next.walkthroughs.walkthrough_write_up_instructions = instructions.clone();
                    next.walkthroughs.walkthrough_snap_mode = match snap_mode.as_str() {
                        "window" => WalkthroughSnapMode::Window,
                        "screen" | "full" => WalkthroughSnapMode::Screen,
                        _ => WalkthroughSnapMode::Region,
                    };
                    Ok(next)
                })
                .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn answer_call_card(self: &Arc<Self>, action: String) {
        self.run_blocking(
            move |ctrl| ctrl.answer_call_card(&action).map_err(|e| e.to_string()),
            |s, tx, res| {
                s.call_card = None;
                crate::windows::call_card::close(s);
                if let Err(err) = res {
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    pub fn set_call_app_rule(self: &Arc<Self>, key: String, policy: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.set_call_app_rule(&key, &policy)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(rules) => s.call_app_rules = rules,
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn save_cleanup_profile(self: &Arc<Self>, profile: CleanupProfile) {
        self.run_blocking(
            move |ctrl| {
                ctrl.save_cleanup_profile(&profile)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(lib) => {
                    s.profiles = lib.profiles;
                    s.selected_profile_id = lib.selected_id;
                    s.profile_editor = None;
                    s.toast("Cleanup profile saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_cleanup_profile(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| ctrl.delete_cleanup_profile(&id).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(lib) => {
                    s.profiles = lib.profiles;
                    s.selected_profile_id = lib.selected_id;
                    s.toast("Cleanup profile deleted", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn upsert_automation_action(self: &Arc<Self>, input: AutomationActionInput) {
        self.run_blocking(
            move |ctrl| {
                ctrl.upsert_automation_action(input)
                    .map(|_| ctrl.list_automation_actions())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(actions) => {
                    s.automation_actions = actions;
                    s.action_editor = None;
                    s.toast("Automation action saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn delete_automation_action(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_automation_action(&id);
                ctrl.list_automation_actions()
            },
            |s, tx, actions| {
                s.automation_actions = actions;
                s.toast("Action removed", ToastTone::Info, tx);
            },
        );
    }

    pub fn set_action_enabled(self: &Arc<Self>, id: String, enabled: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.set_action_enabled(&id, enabled)
                    .map(|_| ctrl.list_automation_actions())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(actions) => s.automation_actions = actions,
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn test_automation_action(self: &Arc<Self>, id: String) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                ctrl.test_automation_action(&id, "Test dictation from OpenWhisper Rune")
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(out) => {
                    let tone = if out.ok {
                        ToastTone::Success
                    } else {
                        ToastTone::Warning
                    };
                    if let Some(ed) = &mut s.action_editor {
                        ed.last_test_result = Some(out.message.clone());
                    }
                    s.toast(out.message, tone, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn export_history(self: &Arc<Self>, format: String, ids: Option<Vec<String>>) {
        self.run_blocking(
            move |ctrl| ctrl.export_history(&format, ids).map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(content) => {
                    tx.copy(content.clone());
                    if let Some(exp) = &mut s.history_export {
                        exp.last_preview = Some(content.chars().take(600).collect());
                    }
                    s.toast(
                        "Exported history copied to clipboard",
                        ToastTone::Success,
                        tx,
                    );
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn update_meeting_notes(self: &Arc<Self>, id: String, notes: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.update_meeting(
                    &id,
                    MeetingUpdatePatch {
                        notes: Some(notes),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(Some(detail)) => {
                    s.selected_meeting = Some(detail);
                    s.meeting_extra.notes_editing = false;
                    s.toast("Meeting notes saved", ToastTone::Success, tx);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn rename_meeting_speaker(self: &Arc<Self>, id: String, from: String, to: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.update_meeting(
                    &id,
                    MeetingUpdatePatch {
                        rename_speaker: Some(MeetingSpeakerRename { from, to }),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(Some(detail)) => {
                    s.selected_meeting = Some(detail);
                    s.meeting_extra.speaker_rename_key = None;
                    s.toast("Speaker renamed", ToastTone::Success, tx);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn scan_remote_hosts(self: &Arc<Self>) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move { ctrl.scan_remote_hosts(true).await },
            |s, tx, hosts| {
                s.remote_extra.scanning_hosts = false;
                let count = hosts.len();
                s.remote_extra.nearby_hosts = hosts;
                s.toast(
                    format!("Found {count} nearby OpenWhisper host(s)"),
                    ToastTone::Info,
                    tx,
                );
            },
        );
    }

    pub fn generate_remote_pair_code(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                ctrl.generate_remote_pair_code()
                    .map(|_| ctrl.get_remote_status())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(status) => {
                    s.remote_status = Some(status);
                    s.toast("Generated fresh pairing code", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn download_component(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                let res = ctrl.download_component(&id, true);
                let list = ctrl.list_components();
                (res, list)
            },
            |s, tx, (res, list)| {
                s.remote_extra.components = list;
                let tone = if res.started {
                    ToastTone::Success
                } else {
                    ToastTone::Warning
                };
                s.toast(res.message, tone, tx);
            },
        );
    }

    pub fn remove_component(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                let res = ctrl.remove_component(&id);
                let list = ctrl.list_components();
                (res, list)
            },
            |s, tx, (res, list)| {
                s.remote_extra.components = list;
                let tone = if res.removed {
                    ToastTone::Info
                } else {
                    ToastTone::Warning
                };
                s.toast(res.message, tone, tx);
            },
        );
    }

    pub fn dismiss_gpu_crash_offer(self: &Arc<Self>, switch_to_cpu: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.dismiss_gpu_crash_offer(switch_to_cpu)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.remote_extra.gpu_crash_offer_message = None;
                match res {
                    Ok(r) => {
                        let msg = if r.switched {
                            "Switched speech runtime to CPU"
                        } else {
                            "Dismissed GPU crash notice"
                        };
                        s.toast(msg, ToastTone::Info, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Warning, tx),
                }
            },
        );
    }

    pub fn download_and_apply_update(self: &Arc<Self>, url: String, sha256: String) {
        self.run_blocking(
            move |ctrl| ctrl.download_and_apply_update(url, sha256, String::new()),
            |s, tx, out| {
                s.update_modal.downloading = false;
                s.update_modal.progress_pct = if out.started { 100 } else { 0 };
                s.update_modal.status_message = Some(out.message.clone());
                s.toast(
                    out.message,
                    if out.started {
                        ToastTone::Success
                    } else {
                        ToastTone::Warning
                    },
                    tx,
                );
            },
        );
    }

    pub fn begin_log_review(self: &Arc<Self>, include_crash: bool) {
        let bridge = Arc::clone(self);
        self.run_blocking(
            move |ctrl| {
                let names = KnownNames::from_settings(
                    &ctrl.core_settings_snapshot(),
                    ow_remote::wire::local_hostname(),
                );
                let review = LogReview::open(
                    &ow_app::logging::log_file(ctrl.paths()),
                    &LogFilter::default(),
                    include_crash,
                    names,
                )?;
                let preview = bridge
                    .log_reviews
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .begin(review);
                Ok::<_, String>(preview)
            },
            move |s, tx, res| match res {
                Ok(p) => {
                    let redactions: usize = p.counts.values().copied().sum();
                    s.log_review = Some(LogReviewUiState {
                        review_id: p.id,
                        include_crash,
                        redact_names: true,
                        redact_paths: true,
                        redact_secrets: true,
                        preview_text: p.text,
                        line_count: p.shown,
                        redacted_count: redactions,
                        saved_filename: None,
                    });
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn update_log_review(
        self: &Arc<Self>,
        id: u64,
        redact_names: bool,
        redact_paths: bool,
        redact_secrets: bool,
    ) {
        let bridge = Arc::clone(self);
        self.run_blocking(
            move |_ctrl| {
                let mut hidden = Vec::new();
                if redact_names {
                    hidden.push(PrivacyKind::User);
                    hidden.push(PrivacyKind::Computer);
                    hidden.push(PrivacyKind::Device);
                }
                if redact_paths {
                    hidden.push(PrivacyKind::File);
                    hidden.push(PrivacyKind::Address);
                }
                if redact_secrets {
                    hidden.push(PrivacyKind::Secret);
                    hidden.push(PrivacyKind::Custom);
                }
                bridge
                    .log_reviews
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .update(
                        id,
                        ReviewOptions {
                            hidden,
                            words: Vec::new(),
                            marked_only: false,
                        },
                    )
            },
            move |s, tx, res| match res {
                Ok(p) => {
                    let redactions: usize = p.counts.values().copied().sum();
                    if let Some(lr) = &mut s.log_review {
                        lr.redact_names = redact_names;
                        lr.redact_paths = redact_paths;
                        lr.redact_secrets = redact_secrets;
                        lr.preview_text = p.text;
                        lr.line_count = p.shown;
                        lr.redacted_count = redactions;
                    }
                }
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn finish_log_review(self: &Arc<Self>, id: u64, save_to_file: bool) {
        let bridge = Arc::clone(self);
        self.run_blocking(
            move |ctrl| -> Result<Option<String>, String> {
                let (name, bytes) = bridge
                    .log_reviews
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .reviewed(id)?;
                if save_to_file {
                    if let Some(path) = ctrl
                        .file_picker
                        .pick_log_destination(&name)
                        .map_err(|e| e.to_string())?
                    {
                        save_review(&ow_app::logging::log_file(ctrl.paths()), &path, &bytes)?;
                        bridge
                            .log_reviews
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .close(id);
                        return Ok(Some(
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        ));
                    }
                    Ok(None)
                } else {
                    ctrl.copy_reviewed_log(&bytes).map_err(|e| e.to_string())?;
                    Ok(Some("Copied redacted logs to clipboard".into()))
                }
            },
            |s, tx, res| match res {
                Ok(Some(msg)) => {
                    if let Some(lr) = &mut s.log_review {
                        lr.saved_filename = Some(msg.clone());
                    }
                    s.toast(msg, ToastTone::Success, tx);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }
    pub fn collect_initial_snapshot(&self) -> InitialBackendSnapshot {
        let ctrl = &self.controller;
        let settings = ctrl.get_settings();
        let profile_lib: CleanupProfileLibrary = ctrl.list_cleanup_profiles();
        let devices = ctrl.list_audio_devices().unwrap_or_default();
        let models = ctrl.list_speech_models();
        let runtime_status = ctrl.get_runtime_status();
        let dictation_state = ctrl.get_dictation_state();
        let history = ctrl
            .query_history(UiHistoryQuery {
                limit: Some(150),
                ..Default::default()
            })
            .unwrap_or_default();
        let meetings = ctrl.list_meetings().unwrap_or_default();
        let selected_meeting = meetings
            .first()
            .and_then(|first| ctrl.get_meeting_detail(&first.id).ok().flatten());
        let walkthroughs = ctrl.list_walkthroughs();
        let selected_walkthrough = walkthroughs
            .first()
            .and_then(|first| ctrl.get_walkthrough_detail(&first.id));
        let dictionary = ctrl.list_dictionary().unwrap_or_default();
        let snippets = ctrl.list_snippets().unwrap_or_default();
        let app_styles = ctrl.list_app_styles().unwrap_or_default();
        let cleanup_rules = ctrl.list_cleanup_rules().unwrap_or_default();
        let api_keys = ctrl.list_api_key_status();
        let stats = ctrl.get_stats_summary().ok();
        let app_breakdown = ctrl.get_app_breakdown_stats().unwrap_or_default();
        let backup_status = ctrl.backup_status().ok();
        let save_folders = ctrl.describe_save_folders();
        let server_statuses = ctrl.get_server_statuses();
        let hooks_state = ctrl.hooks_state();
        let plugins_state = ctrl.plugins_state();
        let remote_status = ctrl.get_remote_status();
        let diagnostics = ctrl.get_diagnostics();
        let installed_agents = ctrl.list_installed_agents();
        let upload_jobs = ctrl.list_upload_jobs();
        let playback = ctrl.audio_playback_state();
        let automation_actions = ctrl.list_automation_actions();
        let call_app_rules = ctrl.list_call_apps();
        let components = ctrl.list_components();
        let gpu_crash_offer_message = ctrl.check_gpu_crash_offer().map(|o| o.message);
        let core = ctrl.core_settings_snapshot();
        let walkthrough_ready = ctrl.walkthrough_ready();
        let call_card = ctrl.call_card();
        let log_lines = read_recent_log_lines(ctrl.paths());

        InitialBackendSnapshot {
            settings,
            profiles: profile_lib.profiles,
            selected_profile_id: profile_lib.selected_id,
            devices,
            models,
            runtime_status,
            dictation_state,
            history,
            meetings,
            selected_meeting,
            walkthroughs,
            selected_walkthrough,
            dictionary,
            snippets,
            app_styles,
            cleanup_rules,
            api_keys,
            stats,
            app_breakdown,
            backup_status,
            save_folders,
            server_statuses,
            hooks_state,
            plugins_state,
            remote_status,
            diagnostics,
            installed_agents,
            upload_jobs,
            playback,
            automation_actions,
            call_app_rules,
            components,
            gpu_crash_offer_message,
            walkthrough_auto_mode: core.walkthroughs.walkthrough_auto_mode,
            walkthrough_capture_delay_secs: core.walkthroughs.walkthrough_capture_delay.min(30)
                as u8,
            walkthrough_minimize_to_tray: core.walkthroughs.walkthrough_minimize_to_tray,
            walkthrough_follow_notes: core.walkthroughs.walkthrough_write_up_notes,
            walkthrough_writer_agent: core.walkthroughs.walkthrough_write_up_agent,
            walkthrough_writeup_instructions: core.walkthroughs.walkthrough_write_up_instructions,
            walkthrough_snap_mode: format!("{:?}", core.walkthroughs.walkthrough_snap_mode)
                .to_ascii_lowercase(),
            walkthrough_ready,
            call_card,
            log_lines,
        }
    }

    pub fn refresh_logs(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| read_recent_log_lines(ctrl.paths()),
            |s, _, lines| {
                s.log_lines = lines;
            },
        );
    }

    pub fn open_log_file(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let f = ow_app::logging::log_file(ctrl.paths());
                ow_app::logging::reveal(&f).map_err(|e| e.to_string())
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn open_data_dir(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ow_app::logging::open_folder(&ctrl.paths().data_dir).map_err(|e| e.to_string()),
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn refresh_settings_async(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.get_settings(),
            |s, _, next| {
                s.look = ow_app::controller::parse_recording_overlay_look(&next.overlay_look);
                s.settings = next;
                s.apply_theme_from_settings();
            },
        );
    }

    pub fn refresh_walkthrough_ready_async(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.walkthrough_ready(),
            |s, tx, card_opt| {
                if let Some(card) = card_opt {
                    let wid = card.id.clone();
                    s.walkthrough_ready = Some(WalkthroughReadyUiState::from_card(card));
                    crate::windows::walkthrough_ready::open(s, tx);
                    if let Some(bridge) = s.backend.clone() {
                        bridge.load_walkthrough_shot_thumbnails(wid, Vec::new());
                    }
                } else {
                    s.walkthrough_ready = None;
                    crate::windows::walkthrough_ready::close(s);
                }
                tx.wake_after(Duration::ZERO);
            },
        );
    }

    pub fn refresh_call_card_async(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.call_card(),
            |s, tx, card_opt| {
                if let Some(card) = card_opt {
                    s.call_card = Some(CallCardUiState::new(card));
                    crate::windows::call_card::open(s, tx);
                } else {
                    s.call_card = None;
                    crate::windows::call_card::close(s);
                }
                tx.wake_after(Duration::ZERO);
            },
        );
    }

    pub fn refresh_playback_async(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.audio_playback_state(),
            |s, _, playback| {
                s.playback = playback;
            },
        );
    }

    pub fn refresh_remote_status_async(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.get_remote_status(),
            |s, _, status| {
                s.remote_status = Some(status);
            },
        );
    }

    pub fn refresh_backup_async(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.backup_status().ok(),
            |s, _, status| {
                s.backup_status = status;
            },
        );
    }
}

/// Translates live `AppController` events into immediate `AppState` updates on Rune's UI thread.
fn apply_backend_event(s: &mut AppState, event_name: &str, payload: &Value, tx: &mut rune::Tx) {
    match event_name {
        "audio:level" => {
            if let Some(level) = payload
                .get("level")
                .or_else(|| payload.get("rms"))
                .and_then(Value::as_f64)
            {
                s.live_audio_level = (level as f32).clamp(0.0, 1.0);
                tx.wake_after(Duration::ZERO);
            }
        }
        "dictation:state" | "openwhisper://dictation-state" => {
            let raw = payload
                .get("state")
                .and_then(Value::as_str)
                .or_else(|| payload.as_str())
                .unwrap_or("idle");
            match raw {
                "recording" | "listening" => {
                    s.dictation_state = DictationState::Recording;
                    s.overlay_phase = OverlayPhase::Recording;
                    s.overlay_age = 0.0;
                    s.recording_secs = 0;
                    s.live_preview_text.clear();
                    s.voice = Voice::new();
                    overlay::open_overlay(s, tx);
                }
                "transcribing" | "processing" => {
                    s.dictation_state = DictationState::Transcribing;
                    s.overlay_phase = OverlayPhase::Transcribing;
                    s.overlay_age = 0.0;
                }
                "cleaning" | "cleanup" => {
                    s.dictation_state = DictationState::CleaningUp;
                    s.overlay_phase = OverlayPhase::Cleaning;
                    s.overlay_age = 0.0;
                }
                "done" | "completed" => {
                    s.dictation_state = DictationState::Idle;
                    s.overlay_phase = OverlayPhase::Done;
                    s.overlay_age = 0.0;
                }
                "canceled" | "cancelled" => {
                    s.dictation_state = DictationState::Idle;
                    s.overlay_phase = OverlayPhase::Canceled;
                    s.overlay_age = 0.0;
                }
                "error" => {
                    s.dictation_state = DictationState::Idle;
                    s.overlay_phase = OverlayPhase::Error;
                    s.overlay_age = 0.0;
                }
                _ => {
                    s.dictation_state = DictationState::Idle;
                    if matches!(
                        s.overlay_phase,
                        OverlayPhase::Recording
                            | OverlayPhase::Transcribing
                            | OverlayPhase::Cleaning
                    ) {
                        s.overlay_phase = OverlayPhase::Done;
                        s.overlay_age = 0.0;
                    }
                }
            }
            tx.wake_after(Duration::ZERO);
        }
        "dictation:preview" | "dictation:unsaved-preview" => {
            if let Some(txt) = payload.get("text").and_then(Value::as_str) {
                s.live_preview_text = txt.to_string();
                tx.wake_after(Duration::ZERO);
            }
        }
        "history:changed" | "openwhisper://history-added" => {
            if let Some(bridge) = s.backend.clone() {
                let q = s.history_query.text.clone();
                bridge.query_history(q, s.history_starred_only, s.history_source_filter.clone());
                bridge.refresh_stats();
            }
        }
        "openwhisper://settings-updated" => {
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_settings_async();
            }
        }
        "speech:status" => {
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_models_and_runtime();
            }
        }
        "meeting:updated" | "meeting:captions" | "meeting:notes-status" | "meeting:progress" => {
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_meetings();
                if let Some(id) = s
                    .active_meeting_id
                    .clone()
                    .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.clone()))
                {
                    bridge.load_meeting_detail(id);
                }
            }
        }
        "walkthrough:updated" => {
            if let Some(bridge) = s.backend.clone() {
                let status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if matches!(status, "capturing" | "paused") {
                    s.walkthrough_recording = true;
                    s.walkthrough_paused = status == "paused";
                    crate::windows::walkthrough_column::open(s, tx);
                } else if matches!(status, "ready" | "completed" | "interrupted") {
                    s.walkthrough_recording = false;
                    s.walkthrough_paused = false;
                    crate::windows::walkthrough_column::close(s);
                    crate::windows::ink::close(s);
                }
                bridge.refresh_walkthroughs();
                if let Some(id) = payload
                    .get("walkthroughId")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .or_else(|| {
                        s.active_walkthrough
                            .as_ref()
                            .or(s.selected_walkthrough.as_ref())
                            .map(|w| w.id.clone())
                    })
                {
                    bridge.load_walkthrough_detail(id);
                }
            }
        }
        "walkthrough:note" => {
            if let Some(held) = payload.get("held").and_then(Value::as_bool) {
                s.walkthrough_ui.note_held = held;
                tx.wake_after(Duration::ZERO);
            }
        }
        "walkthrough:ready" => {
            if payload.is_null() {
                s.walkthrough_ready = None;
                crate::windows::walkthrough_ready::close(s);
                tx.wake_after(Duration::ZERO);
            } else if let Some(bridge) = s.backend.clone() {
                bridge.refresh_walkthrough_ready_async();
            }
        }
        "walkthrough:writing" => {
            if payload.is_null() {
                s.walkthrough_writing = false;
                s.walkthrough_ui.writing_label = None;
            } else {
                s.walkthrough_writing = true;
                s.walkthrough_ui.writing_label = payload
                    .get("label")
                    .or_else(|| payload.get("status"))
                    .and_then(Value::as_str)
                    .map(String::from);
            }
            tx.wake_after(Duration::ZERO);
        }
        "call:card" => {
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_call_card_async();
            }
        }
        "snap:countdown" => {
            if let Some(secs) = payload.get("seconds").and_then(Value::as_u64)
                && let Some(ink) = &mut s.ink_session
            {
                ink.countdown_secs = secs as f32;
                tx.wake_after(Duration::ZERO);
            }
        }
        "update:progress" => {
            if let Some(pct) = payload.get("percent").and_then(Value::as_u64) {
                s.update_modal.progress_pct = pct.min(100) as u8;
                tx.wake_after(Duration::ZERO);
            }
        }
        "audio:playback" => {
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_playback_async();
            }
        }
        "remote:status_changed" => {
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_remote_status_async();
            }
        }
        "backup:changed" => {
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_backup_async();
            }
        }
        "consent:request" => {
            if let Some(id) = payload.get("requestId").and_then(Value::as_str) {
                s.consent_prompt = Some(ConsentDialogState {
                    request_id: id.to_string(),
                    title: payload
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("Confirm Action")
                        .to_string(),
                    detail: payload
                        .get("message")
                        .or_else(|| payload.get("detail"))
                        .and_then(Value::as_str)
                        .unwrap_or("An action requested permission to proceed.")
                        .to_string(),
                    kind: payload
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("action")
                        .to_string(),
                });
            }
        }
        "consent:closed" => {
            s.consent_prompt = None;
        }
        "toast" => {
            if let Some(msg) = payload.get("message").and_then(Value::as_str) {
                let tone = match payload.get("tone").and_then(Value::as_str) {
                    Some("success") => ToastTone::Success,
                    Some("warning") => ToastTone::Warning,
                    Some("danger" | "error") => ToastTone::Danger,
                    _ => ToastTone::Info,
                };
                s.toast(msg, tone, tx);
            }
        }
        _ => {}
    }
}
