//! Direct Rust bridge between `ow-app`'s [`AppController`] and Rune's [`AppHandle<AppState>`].
//!
//! Zero JSON IPC round-trips for commands: every UI action dispatches onto our multi-thread
//! Tokio runtime, invokes `AppController` directly, and pushes typed updates straight back
//! onto Rune's UI thread via `AppHandle::update`.

use crate::app_models::{
    CallCardUiState, DownloadProgressRow, LogReviewUiState, SnapDestination, SnapSessionState,
    WalkthroughReadyUiState,
};
use crate::live_ink::LiveInk;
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
use std::sync::atomic::{AtomicBool, Ordering};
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
    pub retry_queue: Vec<UiHistoryEntry>,
    pub transforms: Vec<ow_ai::text::transforms::TextTransform>,
    pub scratchpad_draft: Option<String>,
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
    pub voice_routing: ow_automation::actions::routing::RoutingStatus,
    pub recording_profile: Option<ow_app::controller::UiRecordingProfile>,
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
    pub client_only: bool,
    pub pending_update_error: Option<String>,
    pub desktop_palette: ow_platform::desktop_theme::DesktopPalette,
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
    scratchpad_focused: AtomicBool,
    live_ink: Mutex<Option<Arc<LiveInk>>>,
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
            scratchpad_focused: AtomicBool::new(false),
            live_ink: Mutex::new(None),
        }
    }

    pub fn attach(&self, handle: AppHandle<AppState>) {
        let _ = self.handle.set(handle);
    }

    /// The drawing bar's session, which clicks and the end of a recording must reach.
    pub fn set_live_ink(&self, live: Option<Arc<LiveInk>>) {
        *self
            .live_ink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = live;
    }

    fn live_ink(&self, id: &str) -> Option<Arc<LiveInk>> {
        self.live_ink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .filter(|live| live.id == id)
    }
}

impl EventEmitter for RuneEventEmitter {
    /// While the bar is up, its board decides which click becomes a screenshot.
    fn walkthrough_click(&self, id: &str, point: ow_walkthrough::snap::Point) -> bool {
        let Some(live) = self.live_ink(id).filter(|live| live.auto) else {
            return false;
        };
        if live.click(point)
            && let Some(handle) = self.handle.get()
        {
            handle.update(|_, tx| tx.wake_after(Duration::ZERO));
        }
        true
    }

    fn finish_drawing(&self, id: &str) {
        let Some(live) = self.live_ink(id) else {
            return;
        };
        for error in live.finish().into_iter().filter_map(Result::err) {
            self.emit("snap:error", serde_json::json!({ "message": error }));
        }
    }

    fn insert_into_scratchpad(&self, text: &str) -> bool {
        let Some(handle) = self.handle.get() else {
            return false;
        };
        if text.is_empty() || !self.scratchpad_focused.load(Ordering::Acquire) {
            return false;
        }
        let input = text.to_owned();
        handle.update(move |s, _| s.insert_scratchpad_dictation(&input));
        true
    }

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

/// Probed local audio/video file metadata returned by [`ow_app::adapters::probe_upload_file`].
#[derive(Clone, Debug, PartialEq)]
pub struct ProbedUploadInfo {
    pub file_name: String,
    pub file_path: String,
    pub duration_sec: f64,
    pub sample_rate: u32,
    pub channels: u16,
    pub file_size_bytes: u64,
}

/// Owns the Tokio runtime and live `AppController` for the Rune desktop app.
pub struct BackendBridge {
    runtime: tokio::runtime::Runtime,
    controller: Arc<AppController>,
    emitter: Arc<RuneEventEmitter>,
    app_handle: OnceLock<AppHandle<AppState>>,
    log_reviews: Mutex<ReviewStore>,
    probed_uploads: Mutex<std::collections::HashMap<String, ProbedUploadInfo>>,
    last_probed_upload: Mutex<Option<ProbedUploadInfo>>,
}

// --data-dir relocates user data only, just like OPENWHISPER_DATA_DIR.
// for_data_dir derives archive paths from an empty environment. Keep the
// process's per-user Rust model, runtime and cache paths for a live session.
fn profile_paths(dir: &std::path::Path) -> AppPaths {
    let user = AppPaths::resolve_current();
    let mut paths = AppPaths::for_data_dir(dir, ow_core::AppIdentity::default());
    paths.local_app_dir = user.local_app_dir;
    paths.models_dir = user.models_dir;
    paths.runtimes_dir = user.runtimes_dir;
    paths.cache_dir = user.cache_dir;
    paths
}

#[cfg(test)]
#[test]
fn changing_profiles_preserves_installed_models_and_runtimes() {
    let profile = tempfile::tempdir().unwrap();
    let paths = profile_paths(profile.path());
    let user = AppPaths::resolve_current();
    assert_eq!(paths.settings_file().parent(), Some(profile.path()));
    assert_eq!(paths.database_file().parent(), Some(profile.path()));
    assert_eq!(paths.local_app_dir, user.local_app_dir);
    assert_eq!(paths.models_dir, user.models_dir);
    assert_eq!(paths.runtimes_dir, user.runtimes_dir);
    assert_eq!(paths.cache_dir, user.cache_dir);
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
            opts.paths_override = Some(profile_paths(&dir));
        }

        let args = std::env::args().collect::<Vec<_>>();
        let invite = ow_remote::invite::InviteLink::from_args(&args)
            .map_err(|e| format!("Could not open invitation: {e}"))?;
        let bootstrap_ctx = run_bootstrap_with_invite(opts, invite.as_ref())
            .map_err(|e| format!("RustyWhisper bootstrap failed: {e}"))?;
        if let Some(invite) = invite {
            let _ = crate::bridge_remote::push_startup_invite(invite);
        }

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
            probed_uploads: Mutex::new(std::collections::HashMap::new()),
            last_probed_upload: Mutex::new(None),
        }))
    }

    /// Attach Rune's `AppHandle` and start background OpenWhisper services (hotkeys, runtime
    /// discovery, call watch, hooks, backup scheduler, remote sharing, and single-instance wake).
    pub fn attach(&self, handle: AppHandle<AppState>) {
        self.emitter.attach(handle.clone());
        let _ = self.app_handle.set(handle);
    }

    pub fn start_services(self: &Arc<Self>, handle: AppHandle<AppState>) {
        let wake_handle = handle.clone();
        let wake_ctrl = Arc::clone(&self.controller);
        let wake_bridge = Arc::clone(self);
        if !self
            .controller
            .start_single_instance_wake_server(move |cmd| {
                wake_ctrl.hotkey_backend().refresh_keyboard();
                wake_handle.show();
                wake_handle.focus();
                if cmd != ow_platform::single_instance::WAKE_COMMAND
                    && let Ok(invite) = ow_remote::invite::InviteLink::parse(cmd)
                    && crate::bridge_remote::push_startup_invite(invite)
                {
                    wake_bridge.take_startup_invite();
                }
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
        info!("RustyWhisper Rune backend services started");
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

    /// Route clicks and the end of the recording to `live`, and claim or release F8 and F9.
    pub fn set_live_ink(self: &Arc<Self>, live: Option<Arc<LiveInk>>) {
        let owner = live.as_ref().map(|live| live.id.clone());
        self.emitter.set_live_ink(live);
        self.sync_ink_shortcuts(owner);
    }

    pub fn sync_ink_shortcuts(self: &Arc<Self>, owner: Option<String>) {
        self.run_blocking(
            move |ctrl| {
                ctrl.hotkey_runtime()
                    .drawing_shortcuts(&ctrl, owner.as_deref())
            },
            |s, _, shortcuts| {
                if let Some(ink) = &mut s.ink_session {
                    ink.shortcuts = shortcuts;
                }
            },
        );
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
            |s, tx, res| {
                // Both keyboard and button completion flow through history-added.
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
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
                    .map(|lib| (lib, ctrl.get_settings().cleanup_enabled))
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok((lib, enabled)) => {
                    s.settings.cleanup_enabled = enabled;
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
        let requested = (search.clone(), starred_only, source.clone());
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
            move |s, tx, res| {
                if requested.0 != s.history_query.text
                    || requested.1 != s.history_starred_only
                    || requested.2 != s.history_source_filter
                {
                    return;
                }
                match res {
                    Ok(rows) => s.history = rows,
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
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

    pub fn delete_history_entry(
        self: &Arc<Self>,
        id: String,
        delete_audio: bool,
        failed_only: bool,
    ) {
        self.run_blocking(
            move |ctrl| {
                let deleted = ctrl
                    .delete_history_entry_guarded(&id, delete_audio, failed_only)
                    .map_err(|e| e.to_string())?;
                if deleted {
                    Ok(id)
                } else {
                    Err("This recording changed. Refresh History and try again.".to_owned())
                }
            },
            |s, tx, res| match res {
                Ok(id) => {
                    s.history.retain(|h| h.id != id);
                    s.retry_queue.retain(|h| h.id != id);
                    if s.viewing_entry.as_ref().is_some_and(|v| v.id == id) {
                        s.viewing_entry = None;
                    }
                    if s.last_result.as_ref().is_some_and(|last| last.id == id) {
                        s.last_result = None;
                    }
                    s.toast("Recording deleted", ToastTone::Info, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn play_audio_file(self: &Arc<Self>, path: String) {
        self.play_audio_at(path, 0);
    }

    pub fn play_audio_at(self: &Arc<Self>, path: String, start_ms: u64) {
        self.run_blocking(
            move |ctrl| {
                ctrl.audio_playback_play(&path, start_ms)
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

    pub fn stop_audio_playback(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let _ = ctrl.audio_playback_stop();
                ctrl.audio_playback_state()
            },
            |s, _tx, st| {
                s.playback = st;
            },
        );
    }

    pub fn restyle_dictation(
        self: &Arc<Self>,
        entry_id: String,
        profile_id: String,
        profile_name: String,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.restyle_dictation(&entry_id, &profile_id)
                    .map(|text| (entry_id, profile_name, text))
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.quick_extra.restyle_busy = false;
                match res {
                    Ok((eid, pname, text)) => {
                        let viewer = s.viewing_entry.as_ref().is_some_and(|e| e.id == eid);
                        let result = s.last_result.as_ref().is_some_and(|e| e.id == eid);
                        if !viewer && !result {
                            return;
                        }
                        if viewer {
                            s.viewing_raw_tab = false;
                        }
                        if result {
                            s.quick_extra.result_show_raw = false;
                        }
                        s.quick_extra.restyled_preview = Some((eid, pname.clone(), text));
                        s.toast(format!("Restyled with {pname}"), ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn copy_last_raw_dictation(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.copy_last_raw_dictation().map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(Some(raw)) => {
                    tx.copy(raw);
                    s.toast("Copied original raw dictation", ToastTone::Success, tx);
                }
                Ok(None) => s.toast("No raw dictation available yet", ToastTone::Info, tx),
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn refresh_recording_profile(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.recording_profile(),
            |s, _, profile| s.quick_extra.recording_profile = profile,
        );
    }

    pub fn save_history_edits(
        self: &Arc<Self>,
        id: String,
        title: String,
        summary: String,
        notes: String,
        tags: Vec<String>,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.retitle_history_entry(&id, &title)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "This recording is no longer available".to_owned())?;
                let annotation = ctrl
                    .annotate_history_entry(&id, Some(summary), Some(notes), Some(tags))
                    .map_err(|e| format!("Title saved. Couldn’t save notes. {e}"))?;
                let updated = ctrl
                    .get_history_entry(&id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "This recording is no longer available".to_owned())?;
                Ok::<_, String>((updated, annotation))
            },
            |s, tx, res| match res {
                Ok((mut updated, annotation)) => {
                    if let Some(row) = s.history.iter_mut().find(|r| r.id == updated.id) {
                        *row = updated.clone();
                    }
                    if let Some(last) = s.last_result.as_mut().filter(|last| last.id == updated.id)
                    {
                        updated.dictation_stats.clone_from(&last.dictation_stats);
                        *last = updated.clone();
                    }
                    if s.viewing_entry.as_ref().is_some_and(|v| v.id == updated.id) {
                        s.viewing_entry = Some(updated);
                        s.viewer_annotation = annotation;
                    }
                    s.toast("Title and notes saved", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn remove_upload_job(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                let _ = ctrl.remove_upload_job(&id);
                ctrl.list_upload_jobs()
            },
            |s, _tx, jobs| {
                s.upload_jobs = jobs;
            },
        );
    }

    pub fn refresh_upload_jobs(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.list_upload_jobs(),
            |s, _, jobs| s.upload_jobs = jobs,
        );
    }

    pub fn adopt_existing_models(self: &Arc<Self>, source_dir: Option<String>) {
        self.run_blocking(
            move |ctrl| {
                let src = match source_dir {
                    Some(s) if !s.trim().is_empty() => s,
                    _ => String::new(),
                };
                let res = ctrl.adopt_existing_models(&src);
                let models = ctrl.list_speech_models();
                let components = ctrl.list_components();
                let status = ctrl.get_runtime_status();
                (res, models, components, status)
            },
            |s, tx, (res, models, components, status)| {
                s.setup_wizard.adopt_busy = false;
                s.models = models;
                s.remote_extra.components = components;
                s.runtime_status = status;
                let summary = if res.adopted_models > 0 || res.adopted_runtimes > 0 {
                    format!(
                        "Adopted {} runtime(s) and {} speech model(s)",
                        res.adopted_runtimes, res.adopted_models
                    )
                } else if let Some(w) = res.warnings.first() {
                    w.clone()
                } else {
                    "No existing OpenWhisper models found in that location".into()
                };
                s.setup_wizard.adopt_status = Some(summary.clone());
                let tone = if res.adopted_models > 0 || res.adopted_runtimes > 0 {
                    ToastTone::Success
                } else {
                    ToastTone::Info
                };
                s.toast(summary, tone, tx);
            },
        );
    }

    pub fn pick_and_inspect_import_folder(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let picked = ctrl.pick_folder().map_err(|e| e.to_string())?;
                let Some(path) = picked else {
                    return Ok::<_, String>(None);
                };
                let source =
                    ow_db::inspect_import_source(&path, ow_core::AppIdentity::openwhisper())
                        .ok_or_else(|| {
                            "Selected folder does not contain OpenWhisper data.".to_string()
                        })?;
                Ok(Some((
                    path,
                    source.history_entries,
                    source.suggested_folders,
                )))
            },
            |s, tx, res| match res {
                Ok(Some((path, entries, folders))) => {
                    s.setup_wizard.import_path = rune::TextEdit::new(&path);
                    s.setup_wizard.import_preview_entries = Some(entries);
                    s.setup_wizard.import_suggested_folders = Some(folders);
                    s.setup_wizard.import_status =
                        Some(format!("Found {entries} recordings ready to import"));
                }
                Ok(None) => {}
                Err(err) => {
                    s.setup_wizard.import_status = Some(err.clone());
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    pub fn inspect_openwhisper_import(self: &Arc<Self>, source_path: String) {
        self.run_blocking(
            move |_ctrl| {
                let source =
                    ow_db::inspect_import_source(&source_path, ow_core::AppIdentity::openwhisper())
                        .ok_or_else(|| {
                            "Choose a folder containing OpenWhisper data.".to_string()
                        })?;
                Ok::<_, String>((source.history_entries, source.suggested_folders))
            },
            |s, tx, res| match res {
                Ok((entries, folders)) => {
                    s.setup_wizard.import_preview_entries = Some(entries);
                    s.setup_wizard.import_suggested_folders = Some(folders);
                    s.setup_wizard.import_status =
                        Some(format!("Found {entries} recordings ready to import"));
                }
                Err(err) => {
                    s.setup_wizard.import_preview_entries = None;
                    s.setup_wizard.import_status = Some(err.clone());
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    pub fn import_openwhisper_data(
        self: &Arc<Self>,
        source_path: String,
        folders: ow_db::import::ImportFolders,
    ) {
        self.run_blocking(
            move |ctrl| {
                let path = PathBuf::from(&source_path);
                let out = ctrl
                    .import_openwhisper_data(&path, folders)
                    .map_err(|e| e.to_string())?;
                let history = ctrl
                    .query_history(UiHistoryQuery {
                        limit: Some(150),
                        ..Default::default()
                    })
                    .unwrap_or_default();
                let meetings = ctrl.list_meetings().unwrap_or_default();
                let dictionary = ctrl.list_dictionary().unwrap_or_default();
                Ok::<_, String>((out, history, meetings, dictionary))
            },
            |s, tx, res| {
                s.setup_wizard.import_busy = false;
                match res {
                    Ok((out, history, meetings, dictionary)) => {
                        s.history = history;
                        s.meetings = meetings;
                        s.dictionary = dictionary;
                        let msg = format!(
                            "Imported {} recordings, {} meetings, {} dictionary terms",
                            out.imported_entries, out.imported_meetings, out.imported_dictionary
                        );
                        s.setup_wizard.import_status = Some(msg.clone());
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => {
                        s.setup_wizard.import_status = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn check_record_shortcut(self: &Arc<Self>) {
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move { ctrl.hotkey_runtime().check_record_shortcut(&ctrl).await },
            |s, tx, res| {
                s.setup_wizard.record_check_active = false;
                match res {
                    Ok(Some(ow_app::hotkeys_runtime::RecordingShortcut::RecordToggle)) => {
                        s.setup_wizard.record_check_result = Some("Record hotkey detected!".into());
                        s.toast("Record hotkey works!", ToastTone::Success, tx);
                    }
                    Ok(Some(ow_app::hotkeys_runtime::RecordingShortcut::Cancel)) => {
                        s.setup_wizard.record_check_result = Some("Cancel hotkey detected!".into());
                        s.toast("Cancel hotkey works!", ToastTone::Success, tx);
                    }
                    Ok(None) => {
                        s.setup_wizard.record_check_result =
                            Some("Timed out waiting for hotkey press.".into());
                    }
                    Err(err) => {
                        s.setup_wizard.record_check_result = Some(err.clone());
                        s.toast(err, ToastTone::Warning, tx);
                    }
                }
            },
        );
    }

    pub fn cancel_record_check(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.hotkey_runtime().cancel_record_check(),
            |s, _, ()| {
                s.setup_wizard.record_check_active = false;
            },
        );
    }

    pub fn refresh_voice_routing_status(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.voice_routing_status(),
            |s, _, status| {
                s.quick_extra.voice_routing = Some(status);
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
            |s, tx, res| match res {
                Ok(p) if !s.scrubbing => s.playback.position_ms = p.position_ms,
                Ok(_) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    /// Non-blocking in-memory lookup of probed media metadata for a queued upload file name.
    #[must_use]
    pub fn probed_upload_for(&self, file_name: &str) -> Option<ProbedUploadInfo> {
        self.probed_uploads
            .lock()
            .ok()
            .and_then(|map| map.get(file_name).cloned())
    }

    /// Non-blocking in-memory lookup of the most recently probed local audio/video file.
    #[must_use]
    pub fn last_probed_upload(&self) -> Option<ProbedUploadInfo> {
        self.last_probed_upload
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    pub fn clear_last_probed_upload(&self) {
        if let Ok(mut slot) = self.last_probed_upload.lock() {
            *slot = None;
        }
    }

    fn record_probed_upload(&self, info: ProbedUploadInfo) {
        if let Ok(mut map) = self.probed_uploads.lock() {
            map.insert(info.file_name.clone(), info.clone());
            map.insert(info.file_path.clone(), info.clone());
        }
        if let Ok(mut slot) = self.last_probed_upload.lock() {
            *slot = Some(info);
        }
    }

    /// Probe duration, sample rate, channel count, and byte size for a local audio/video file
    /// off the UI thread (`probe_upload_file` parity).
    pub fn probe_upload_file(self: &Arc<Self>, file_path: String) {
        let bridge_ref = Arc::clone(self);
        self.run_blocking(
            move |_ctrl| {
                let path = std::path::Path::new(&file_path);
                let media = ow_app::adapters::probe_upload_file(path)?;
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&file_path)
                    .to_string();
                let info = ProbedUploadInfo {
                    file_name,
                    file_path,
                    duration_sec: media.duration_sec,
                    sample_rate: media.sample_rate,
                    channels: media.channels,
                    file_size_bytes: media.file_size_bytes,
                };
                bridge_ref.record_probed_upload(info.clone());
                Ok::<_, String>(info)
            },
            |s, tx, res| match res {
                Ok(info) => {
                    for job in &mut s.upload_jobs {
                        if job.file_name == info.file_name && job.duration_sec.is_none() {
                            job.duration_sec = Some(info.duration_sec);
                        }
                    }
                    let summary = format_probed_upload_summary(&info);
                    s.toast(
                        format!("Probed {} · {summary}", info.file_name),
                        ToastTone::Success,
                        tx,
                    );
                }
                Err(err) => s.toast(format!("Audio probe failed: {err}"), ToastTone::Danger, tx),
            },
        );
    }

    /// Open the native file picker and probe the selected audio/video file's metadata before
    /// enqueueing so the user can inspect duration, sample rate, channels, and size.
    pub fn pick_and_probe_upload_file(self: &Arc<Self>) {
        let bridge_ref = Arc::clone(self);
        self.run_blocking(
            move |ctrl| {
                let picked = ctrl.pick_upload_files().map_err(|e| e.to_string())?;
                let Some(first) = picked.into_iter().next() else {
                    return Ok::<_, String>(None);
                };
                let Some(file_path) = first.file_path.clone() else {
                    return Err("Selected file does not have a readable local path".into());
                };
                let media = ow_app::adapters::probe_upload_file(std::path::Path::new(&file_path))?;
                let info = ProbedUploadInfo {
                    file_name: first.file_name,
                    file_path,
                    duration_sec: media.duration_sec,
                    sample_rate: media.sample_rate,
                    channels: media.channels,
                    file_size_bytes: media.file_size_bytes.max(first.file_size_bytes),
                };
                bridge_ref.record_probed_upload(info.clone());
                Ok(Some(info))
            },
            |s, tx, res| match res {
                Ok(Some(info)) => {
                    let summary = format_probed_upload_summary(&info);
                    s.toast(
                        format!("Probed {} · {summary}", info.file_name),
                        ToastTone::Info,
                        tx,
                    );
                }
                Ok(None) => {}
                Err(err) => s.toast(format!("Audio probe failed: {err}"), ToastTone::Danger, tx),
            },
        );
    }

    pub fn pick_and_enqueue_upload_files(self: &Arc<Self>, model_id: String) {
        let bridge_ref = Arc::clone(self);
        self.run_blocking(
            move |ctrl| {
                let picked = ctrl.pick_upload_files().map_err(|e| e.to_string())?;
                if picked.is_empty() {
                    return Ok(None);
                }
                for item in &picked {
                    if let Some(fp) = &item.file_path
                        && let Ok(media) =
                            ow_app::adapters::probe_upload_file(std::path::Path::new(fp))
                    {
                        bridge_ref.record_probed_upload(ProbedUploadInfo {
                            file_name: item.file_name.clone(),
                            file_path: fp.clone(),
                            duration_sec: media.duration_sec,
                            sample_rate: media.sample_rate,
                            channels: media.channels,
                            file_size_bytes: media.file_size_bytes.max(item.file_size_bytes),
                        });
                    }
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
        self.enqueue_upload_batch(files, model_id, Default::default());
    }

    pub fn enqueue_upload_batch(
        self: &Arc<Self>,
        files: Vec<UiUploadFileInput>,
        model_id: String,
        options: ow_engine::batch::UploadOptions,
    ) {
        let bridge_ref = Arc::clone(self);
        self.run_blocking(
            move |ctrl| {
                for item in &files {
                    if let Some(fp) = &item.file_path
                        && let Ok(media) =
                            ow_app::adapters::probe_upload_file(std::path::Path::new(fp))
                    {
                        bridge_ref.record_probed_upload(ProbedUploadInfo {
                            file_name: item.file_name.clone(),
                            file_path: fp.clone(),
                            duration_sec: media.duration_sec,
                            sample_rate: media.sample_rate,
                            channels: media.channels,
                            file_size_bytes: media.file_size_bytes.max(item.file_size_bytes),
                        });
                    }
                }
                ctrl.enqueue_upload_batch(files, model_id, options)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(jobs) => {
                    s.upload_jobs = jobs;
                    s.quick_extra.staged_uploads.clear();
                    s.toast(
                        "Queued audio file(s) for transcription",
                        ToastTone::Info,
                        tx,
                    );
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn pick_stage_upload_files(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.pick_upload_files().map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(picked) if !picked.is_empty() => {
                    let count = picked.len();
                    s.quick_extra.staged_uploads.extend(picked);
                    s.toast(
                        format!("Staged {count} file(s) — configure options or click Transcribe"),
                        ToastTone::Info,
                        tx,
                    );
                }
                Ok(_) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn refresh_retry_queue(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.recording_retry_queue().map_err(|e| e.to_string()),
            |s, _, res| {
                if let Ok(list) = res {
                    s.retry_queue = list;
                }
            },
        );
    }

    pub fn keep_failed_recording(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.keep_failed_recording(&id)
                    .map(|_| id)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(id) => {
                    s.retry_queue.retain(|r| r.id != id);
                    s.toast("Kept recording in History", ToastTone::Info, tx);
                    if let Some(b) = s.backend.clone() {
                        b.query_history(
                            s.history_last_query.clone(),
                            s.history_starred_only,
                            s.history_source_filter.clone(),
                        );
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn process_saved_recording(
        self: &Arc<Self>,
        id: String,
        action: crate::state::SavedRecordingAction,
        destination: ow_app::controller::RecordingDestination,
        batch: bool,
    ) {
        use crate::state::SavedRecordingAction;
        let original = id.clone();
        let retry = matches!(action, SavedRecordingAction::Retry { .. });
        let ctrl = Arc::clone(&self.controller);
        self.run_async(
            async move {
                let paired = match &action {
                    SavedRecordingAction::Transcribe { scope: Some(sc) } => Some(
                        ctrl.paired_audio(sc, ow_core::host_records::HostedKind::Dictation, &id)
                            .await
                            .map_err(|e| e.to_string())?,
                    ),
                    _ => None,
                };
                let ctrl_bg = Arc::clone(&ctrl);
                tokio::task::spawn_blocking(move || {
                    ctrl_bg.audio_playback_stop();
                    match action {
                        SavedRecordingAction::RetryAll { .. } => {
                            ctrl_bg.retry_recording_to(&id, destination, true)
                        }
                        SavedRecordingAction::Retry { queued } => {
                            ctrl_bg.retry_recording_to(&id, destination, queued)
                        }
                        SavedRecordingAction::Transcribe { .. } => {
                            ctrl_bg.transcribe_saved_recording(&id, paired, destination)
                        }
                    }
                    .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())?
            },
            move |s, tx, res| {
                let failed = res.is_err();
                match res {
                    Ok(entry) => {
                        if retry {
                            s.retry_queue.retain(|e| e.id != original);
                            if let Some(row) = s.history.iter_mut().find(|e| e.id == original) {
                                *row = entry.clone();
                            }
                        }
                        if s.viewing_entry.as_ref().is_some_and(|v| v.id == original) {
                            s.open_history_entry(entry);
                        } else if s.last_result.as_ref().is_some_and(|v| v.id == original) {
                            s.show_dictation_result(entry);
                        }
                        if !batch {
                            s.toast("Re-transcribed recording", ToastTone::Success, tx);
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
                if batch {
                    s.advance_retry_batch(failed, tx);
                }
            },
        );
    }

    pub fn load_record_annotation(self: &Arc<Self>, kind: ow_db::refs::RecordKind, id: String) {
        let id_match = id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.record_annotation(kind, &id, None)
                    .map_err(|e| e.to_string())
            },
            move |s, _, res| {
                if s.viewing_entry.as_ref().is_none_or(|e| e.id != id_match) {
                    return;
                }
                s.viewer_notes_status = Some(res.as_ref().map(|_| ()).map_err(Clone::clone));
                if let Ok(Some(ann)) = res {
                    if let Some(sum) = &ann.summary {
                        s.editing_summary = rune::TextEdit::new(sum);
                    }
                    if let Some(notes) = &ann.notes {
                        s.editing_notes = rune::TextEdit::new(notes);
                    }
                    if !ann.tags.is_empty() {
                        s.editing_tags = rune::TextEdit::new(ann.tags.join(", "));
                    }
                    s.viewer_annotation = Some(ann);
                }
            },
        );
    }

    pub fn open_record_reference(
        self: &Arc<Self>,
        kind: ow_db::refs::RecordKind,
        id: String,
        url: String,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.open_record_reference(kind, &id, &url)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn save_history_export(
        self: &Arc<Self>,
        format: ow_platform::export::HistoryFormat,
        separate: bool,
        documents: Vec<ow_platform::export::HistoryDocument>,
    ) {
        self.run_blocking(
            move |ctrl| -> Result<Option<String>, String> {
                if documents.is_empty() {
                    return Err("Select at least one transcription.".into());
                }
                let picker = Arc::clone(&ctrl.file_picker);
                let recordings = ctrl.save_folders().recordings;
                if separate {
                    let Some(folder) = picker.pick_folder()? else {
                        return Ok(None);
                    };
                    ow_platform::export::save_history_folder(&folder, format, &documents)?;
                    Ok(Some(folder.to_string_lossy().into_owned()))
                } else {
                    let [document] = documents.as_slice() else {
                        return Err("Choose a single combined document.".into());
                    };
                    let ext = format.extension();
                    let name = format!("openwhisper_history.{ext}");
                    let suggested = recordings.parent().unwrap_or(&recordings).join(name);
                    let Some(path) =
                        picker.pick_export_destination(&suggested.to_string_lossy(), ext)?
                    else {
                        return Ok(None);
                    };
                    ow_platform::export::save_file(&path, document.content.as_bytes())?;
                    Ok(Some(path.to_string_lossy().into_owned()))
                }
            },
            |s, tx, res| match res {
                Ok(Some(dest)) => {
                    s.toast(format!("Saved export to {dest}"), ToastTone::Success, tx);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn save_png_to_disk(self: &Arc<Self>, image: crate::media::CachedImage) {
        self.run_blocking(
            move |ctrl| -> Result<Option<String>, String> {
                let png = rune::encode_png_rgba8(image.width, image.height, &image.rgba)
                    .map_err(|e| format!("PNG encode failed: {e}"))?;
                let captures = ctrl.save_folders().captures;
                let suggested = captures.join("openwhisper_snap.png");
                let Some(path) = ctrl
                    .file_picker
                    .pick_export_destination(&suggested.to_string_lossy(), "png")?
                else {
                    return Ok(None);
                };
                ow_platform::export::save_file(&path, &png)?;
                Ok(Some(path.to_string_lossy().into_owned()))
            },
            |s, tx, res| match res {
                Ok(Some(dest)) => s.toast(format!("Saved PNG to {dest}"), ToastTone::Success, tx),
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn save_single_document_to_disk(
        self: &Arc<Self>,
        suggested_name: String,
        extension: String,
        content: String,
    ) {
        self.run_blocking(
            move |ctrl| -> Result<Option<String>, String> {
                let recordings = ctrl.save_folders().recordings;
                let suggested = recordings
                    .parent()
                    .unwrap_or(&recordings)
                    .join(format!("{suggested_name}.{extension}"));
                let Some(path) = ctrl
                    .file_picker
                    .pick_export_destination(&suggested.to_string_lossy(), &extension)?
                else {
                    return Ok(None);
                };
                ow_platform::export::save_file(&path, content.as_bytes())?;
                Ok(Some(path.to_string_lossy().into_owned()))
            },
            |s, tx, res| match res {
                Ok(Some(dest)) => s.toast(format!("Saved {dest}"), ToastTone::Success, tx),
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn set_scratchpad_focus(&self, focused: bool) {
        self.emitter
            .scratchpad_focused
            .store(focused, Ordering::Release);
    }

    pub fn flush_scratchpad(self: &Arc<Self>, revision: u64) {
        self.run_blocking(
            move |ctrl| ctrl.scratchpad.flush(Some(revision)),
            move |s, tx, result| {
                if s.scratchpad_revision != Some(revision) {
                    return;
                }
                match result {
                    Ok(()) => s.scratchpad_revision = None,
                    Err(err) => {
                        s.scratchpad_save_failed = true;
                        s.toast(
                            format!("Could not save draft: {err}"),
                            ToastTone::Warning,
                            tx,
                        );
                    }
                }
            },
        );
    }

    pub fn restore_scratchpad_draft(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.scratchpad.load().map_err(|e| e.to_string()),
            |s, tx, res| match res {
                Ok(Some(draft)) => {
                    s.scratchpad_undo_snapshot = Some(s.scratchpad_text.text.clone());
                    s.scratchpad_text = rune::TextEdit::new(&draft);
                    s.scratchpad_last_synced = draft;
                    s.toast("Restored saved scratchpad draft", ToastTone::Info, tx);
                }
                Ok(None) => s.toast("No saved scratchpad draft found", ToastTone::Info, tx),
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn run_scratchpad_transform(self: &Arc<Self>, transform_id: String, text: String) {
        let original = text.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.transform_text(&transform_id, &text)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.scratchpad_transform_busy = false;
                match res {
                    Ok(_) if s.scratchpad_text.text.trim() != original => {
                        s.toast(
                            "Draft changed during the transform. Your edits were kept.",
                            ToastTone::Info,
                            tx,
                        );
                    }
                    Ok(out) => {
                        s.scratchpad_undo_snapshot = Some(s.scratchpad_text.text.clone());
                        s.scratchpad_text = rune::TextEdit::new(&out);
                        s.stage_scratchpad();
                        s.toast("Transform applied (Undo available)", ToastTone::Success, tx);
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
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
        let requested = id.clone();
        self.run_blocking(
            move |ctrl| ctrl.get_meeting_detail(&id).map_err(|e| e.to_string()),
            move |s, tx, res| {
                // A slow read (including a background refresh) must never
                // replace a newer selection or carry its edits to another ID.
                if let Some(pending) = &s.pending_meeting {
                    if pending != &requested {
                        return;
                    }
                    s.pending_meeting = None;
                } else if s
                    .selected_meeting
                    .as_ref()
                    .is_none_or(|m| m.id != requested)
                    && s.active_meeting_id.as_ref() != Some(&requested)
                {
                    return;
                }
                match res {
                    Ok(Some(detail)) => {
                        if s.selected_meeting
                            .as_ref()
                            .is_none_or(|m| m.id != detail.id)
                        {
                            s.mtg_deep.inline_edit_line_id = None;
                            s.mtg_deep.inline_title_editing = false;
                            s.meeting_extra.notes_editing = false;
                            s.meeting_extra.speaker_rename_key = None;
                            s.meeting_last_answer = None;
                            s.mtg_deep.qa_citations.clear();
                            s.mtg_deep.custom_reports.clear();
                            s.mtg_deep.screenshots = Default::default();
                            if let Some(b) = &s.backend {
                                b.list_meeting_screenshots(detail.id.clone());
                            }
                        }
                        s.selected_meeting = Some(detail);
                    }
                    Ok(None) => s.toast(
                        "This meeting is no longer available",
                        ToastTone::Warning,
                        tx,
                    ),
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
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

    pub fn delete_meeting(self: &Arc<Self>, id: String, recordings: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.delete_meeting_with_recordings(&id, recordings)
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
            |s, _tx, list| {
                s.walkthroughs = list;
                let Some(b) = s.backend.clone() else { return };
                let shown = s
                    .walkthroughs
                    .iter()
                    .take(crate::pages::history_panel::THUMBS_SHOWN);
                for id in shown.map(|w| w.id.clone()) {
                    let key = format!("wt-thumb-{id}");
                    if !s.media.contains(&key) {
                        b.get_walkthrough_preview(id, None, true, Some(key));
                    }
                }
            },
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
                    s.walkthrough_toast("Walkthrough capture started", tx);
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
                    s.walkthrough_toast("Captured walkthrough step", tx);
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
                    .and_then(|saved| Ok((saved, ctrl.list_snippets()?)))
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok((saved, list)) => {
                    s.snippets = list;
                    crate::pages::settings_editors::open_snippet(s, Some(&saved));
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
                        } else if !outcome.source_configured {
                            outcome.release_notes.clone()
                        } else {
                            "No newer version available.".into()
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
                    let sharing = status.host_mode_enabled;
                    let message = if sharing {
                        format!("Started sharing on port {}", status.host_bind_port)
                    } else {
                        "Stopped sharing".to_owned()
                    };
                    s.remote_status = Some(status);
                    s.rem_deep.push_host_event(
                        crate::state_remote::HostActivityTone::Success,
                        message.clone(),
                    );
                    s.toast(message, ToastTone::Success, tx);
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

    pub fn retry_system_audio(self: &Arc<Self>, request_id: String) {
        let rid = request_id.clone();
        self.run_blocking(
            move |ctrl| ctrl.desktop_consent_gate().retry_audio(&request_id),
            move |s, _, ok| {
                if ok {
                    s.remove_consent(&rid);
                }
            },
        );
    }

    pub fn respond_consent(self: &Arc<Self>, request_id: String, approved: bool) {
        let rid = request_id.clone();
        self.run_blocking(
            move |ctrl| ctrl.respond_consent(&request_id, approved),
            move |s, _tx, _res| {
                s.remove_consent(&rid);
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
                    s.walkthrough_toast("Walkthrough capture started", tx);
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
                    crate::windows::ink::end(s);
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
        let saved_shot = shot_id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.save_walkthrough_shot_markup(&walkthrough_id, &shot_id, data_url, summary)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| match res {
                Ok(detail) => {
                    if s.active_walkthrough
                        .as_ref()
                        .is_some_and(|w| w.id == detail.id)
                    {
                        s.active_walkthrough = Some(detail.clone());
                    }
                    s.media
                        .remove(&format!("full:{}:1:{saved_shot}", detail.id));
                    if let Some(b) = &s.backend {
                        b.load_walkthrough_shot_thumbnails(detail.id.clone(), vec![saved_shot]);
                    }
                    if s.selected_walkthrough
                        .as_ref()
                        .is_some_and(|w| w.id == detail.id)
                    {
                        s.selected_walkthrough = Some(detail);
                    }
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
                    s.walkthrough_toast("Captured walkthrough step", tx);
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
                ctrl.test_automation_action(&id, "Test dictation from RustyWhisper Rune")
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
                    format!("Found {count} nearby RustyWhisper host(s)"),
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
                    s.rem_deep.push_host_event(
                        crate::state_remote::HostActivityTone::Purple,
                        "Generated a pairing code",
                    );
                    s.toast("New pairing code ready", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn download_component(self: &Arc<Self>, id: String) {
        let id_check = id.clone();
        self.run_blocking(
            move |ctrl| {
                let policy = ctrl.core_settings_snapshot().speech.hf_access_policy;
                let needs_ask = policy == ow_core::HfAccessPolicy::Ask
                    && !id_check.starts_with("nemo-")
                    && !id_check.starts_with("whisper-runtime")
                    && !id_check.starts_with("transcribe-");
                if needs_ask {
                    return (None, ctrl.list_components());
                }
                let accepted = policy == ow_core::HfAccessPolicy::Always;
                let res = ctrl.download_component(&id_check, accepted);
                let list = ctrl.list_components();
                (Some(res), list)
            },
            move |s, tx, (res, list)| {
                s.remote_extra.components = list;
                match res {
                    None => {
                        s.confirm_dialog = Some(crate::state::ConfirmDialogState {
                            title: "Download from Hugging Face?".into(),
                            message: format!(
                                "RustyWhisper will contact huggingface.co to download model '{id}'. Proceed?"
                            ),
                            confirm_label: "Allow & Download".into(),
                            danger: false,
                            action: crate::state::ConfirmAction::DownloadComponentWithHfConsent {
                                id: id.clone(),
                            },
                        });
                    }
                    Some(res) => {
                        let tone = if res.started {
                            ToastTone::Success
                        } else {
                            ToastTone::Warning
                        };
                        s.toast(res.message, tone, tx);
                    }
                }
            },
        );
    }

    pub fn download_component_with_consent(
        self: &Arc<Self>,
        id: String,
        hf_consent_accepted: bool,
    ) {
        self.run_blocking(
            move |ctrl| {
                let res = ctrl.download_component(&id, hf_consent_accepted);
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

    pub fn cancel_app_update(self: &Arc<Self>, transaction_id: String) {
        self.run_blocking(
            move |ctrl| ctrl.cancel_app_update(&transaction_id),
            |s, tx, canceled| {
                if canceled {
                    s.update_modal.status_message = Some("Canceling update…".into());
                } else {
                    s.toast(
                        "The updater has already finished or started installation.",
                        ToastTone::Info,
                        tx,
                    );
                }
            },
        );
    }

    pub fn open_update_release_page(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| -> Result<(), String> {
                let url = ctrl.update_release_page().unwrap_or_else(|| {
                    "https://github.com/Knuckles92/RustyWhisper/releases".into()
                });
                ow_platform::launch::open_action_link(&url)
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn open_full_edition_download(self: &Arc<Self>) {
        self.run_blocking(
            |_ctrl| {
                ow_platform::launch::open_action_link(
                    "https://github.com/Knuckles92/RustyWhisper/releases",
                )
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn cancel_component_download(self: &Arc<Self>, component_id: String) {
        let cid = component_id.clone();
        self.run_blocking(
            move |ctrl| ctrl.cancel_component_download(&component_id),
            move |s, tx, canceled| {
                s.quick_extra.downloads.remove(&cid);
                if canceled {
                    s.toast("Canceled component download", ToastTone::Info, tx);
                }
            },
        );
    }

    pub fn open_models_folder(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| -> Result<(), String> {
                let dir = ctrl.paths().models_dir.clone();
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                ow_app::logging::open_folder(&dir)
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    /// Show a saved file in the system's file manager.
    pub fn show_file(self: &Arc<Self>, path: std::path::PathBuf) {
        self.run_blocking(
            move |_| ow_app::logging::reveal(&path),
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn open_recordings_folder(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| -> Result<(), String> {
                let dir = ctrl.save_folders().recordings;
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                ow_app::logging::open_folder(&dir)
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn read_log_page(
        self: &Arc<Self>,
        day: String,
        level: String,
        search: String,
        crash: bool,
    ) {
        self.run_blocking(
            move |ctrl| {
                let filter = LogFilter {
                    day,
                    days: Vec::new(),
                    level,
                    search,
                    crash,
                };
                ow_platform::logs::read_logs(&ow_app::logging::log_file(ctrl.paths()), &filter)
            },
            |s, _, page| {
                s.log_lines = page
                    .records
                    .iter()
                    .map(|r| LogEntryRow {
                        level: r.level.clone(),
                        line: r.raw.clone(),
                    })
                    .collect();
                s.log_page = Some(page);
            },
        );
    }

    pub fn download_and_apply_update(
        self: &Arc<Self>,
        url: String,
        sha256: String,
        latest_version: String,
    ) {
        self.run_blocking(
            move |ctrl| ctrl.download_and_apply_update(url, sha256, latest_version),
            |s, tx, out| {
                // The worker may report progress before the launch call returns.
                if s.update_modal.transaction_id.is_some() {
                    return;
                }
                s.update_modal.transaction_id = out.transaction_id;
                s.update_modal.downloading = out.started;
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

    pub fn close_log_review(self: &Arc<Self>, id: u64) {
        let bridge = Arc::clone(self);
        self.run_blocking(
            move |_ctrl| {
                bridge
                    .log_reviews
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .close(id);
            },
            |_, _, _| {},
        );
    }

    pub fn refresh_desktop_palette(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let pref = ctrl.core_settings_snapshot().appearance.ui_theme;
                ow_platform::desktop_theme::palette(pref)
            },
            |s, tx, palette| {
                s.desktop_palette = Some(palette);
                tx.wake_after(Duration::ZERO);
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
                        hide_secret: p.options.hidden.contains(&PrivacyKind::Secret),
                        hide_user: p.options.hidden.contains(&PrivacyKind::User),
                        hide_file: p.options.hidden.contains(&PrivacyKind::File),
                        hide_computer: p.options.hidden.contains(&PrivacyKind::Computer),
                        hide_device: p.options.hidden.contains(&PrivacyKind::Device),
                        hide_address: p.options.hidden.contains(&PrivacyKind::Address),
                        hide_custom: p.options.hidden.contains(&PrivacyKind::Custom),
                        marked_only: p.options.marked_only,
                        custom_words: rune::TextEdit::new(p.options.words.join(", ")),
                        counts: p.counts,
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

    pub fn update_log_review_full(
        self: &Arc<Self>,
        id: u64,
        hidden: Vec<PrivacyKind>,
        words: Vec<String>,
        marked_only: bool,
    ) {
        let bridge = Arc::clone(self);
        self.run_blocking(
            move |_ctrl| {
                bridge
                    .log_reviews
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .update(
                        id,
                        ReviewOptions {
                            hidden,
                            words,
                            marked_only,
                        },
                    )
            },
            move |s, tx, res| match res {
                Ok(p) => {
                    let redactions: usize = p.counts.values().copied().sum();
                    if let Some(lr) = &mut s.log_review {
                        lr.hide_secret = p.options.hidden.contains(&PrivacyKind::Secret);
                        lr.hide_user = p.options.hidden.contains(&PrivacyKind::User);
                        lr.hide_file = p.options.hidden.contains(&PrivacyKind::File);
                        lr.hide_computer = p.options.hidden.contains(&PrivacyKind::Computer);
                        lr.hide_device = p.options.hidden.contains(&PrivacyKind::Device);
                        lr.hide_address = p.options.hidden.contains(&PrivacyKind::Address);
                        lr.hide_custom = p.options.hidden.contains(&PrivacyKind::Custom);
                        lr.marked_only = p.options.marked_only;
                        lr.counts = p.counts;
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
        let voice_routing = ctrl.voice_routing_status();
        let recording_profile = ctrl.recording_profile();
        let core = ctrl.core_settings_snapshot();
        let walkthrough_ready = ctrl.walkthrough_ready();
        let call_card = ctrl.call_card();
        let log_lines = read_recent_log_lines(ctrl.paths());
        let retry_queue = ctrl.recording_retry_queue().unwrap_or_default();
        let transforms = ctrl.list_transforms();
        let scratchpad_draft = ctrl.scratchpad.load().ok().flatten();
        let client_only = ctrl.client_only();
        let desktop_palette = ow_platform::desktop_theme::palette(core.appearance.ui_theme);

        InitialBackendSnapshot {
            settings,
            profiles: profile_lib.profiles,
            selected_profile_id: profile_lib.selected_id,
            devices,
            models,
            runtime_status,
            dictation_state,
            history,
            retry_queue,
            transforms,
            scratchpad_draft,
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
            voice_routing,
            recording_profile,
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
            client_only,
            pending_update_error: ctrl.pending_update_error(),
            desktop_palette,
        }
    }

    pub fn refresh_components(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.list_components(),
            |s, _, list| {
                s.remote_extra.components = list;
            },
        );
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

    pub fn open_saved_folder(self: &Arc<Self>, path: String) {
        self.run_blocking(
            move |_| {
                ow_app::logging::open_folder(std::path::Path::new(&path)).map_err(|e| e.to_string())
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
                    if let Some(ready) = &mut s.walkthrough_ready
                        && ready.card.id == card.id
                        && ready.card.version == card.version
                    {
                        ready.card = card;
                    } else {
                        s.wt_deep.ready_hydrated_key = None;
                        s.wt_deep.ready_send_target = None;
                        s.walkthrough_ready = Some(WalkthroughReadyUiState::from_card(card));
                    }
                    crate::windows::walkthrough_ready::open(s, tx);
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
                s.playback_polling = false;
                if s.playback.playing && !s.scrubbing && s.playback.path == playback.path {
                    s.playback = playback;
                }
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

/// Translate controller events into state updates on Rune's UI thread.
pub(crate) fn apply_backend_event(
    s: &mut AppState,
    event_name: &str,
    payload: &Value,
    tx: &mut rune::Tx,
) {
    match event_name {
        "audio:level" => {
            if payload["source"] != "loopback"
                && let Some(level) = payload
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
                    s.hands_free_active = false;
                    s.overlay_notice = None;
                    s.overlay_error_text = None;
                    s.overlay_destination = None;
                    s.last_result = None;
                    s.quick_extra.recording_profile = None;
                    s.live_preview_text.clear();
                    s.voice = Voice::new();
                    overlay::open_overlay(s, tx);
                    if let Some(b) = s.backend.clone() {
                        b.refresh_recording_profile();
                    }
                }
                "transcribing" | "processing" => {
                    s.overlay_notice = None;
                    s.dictation_state = DictationState::Transcribing;
                    s.overlay_phase = OverlayPhase::Transcribing;
                    s.overlay_age = 0.0;
                    s.hands_free_active = false;
                }
                "cleaning_up" | "cleaning" | "cleanup" => {
                    s.overlay_notice = None;
                    s.dictation_state = DictationState::CleaningUp;
                    s.overlay_phase = OverlayPhase::Cleaning;
                    s.overlay_age = 0.0;
                    s.hands_free_active = false;
                }
                "pasting" => {
                    s.dictation_state = DictationState::Pasting;
                    s.overlay_notice = Some("Delivering…".into());
                }
                "done" | "completed" => {
                    s.dictation_state = DictationState::Idle;
                    s.overlay_phase = OverlayPhase::Done;
                    s.overlay_age = 0.0;
                    s.hands_free_active = false;
                }
                "canceled" | "cancelled" => {
                    s.dictation_state = DictationState::Idle;
                    s.overlay_phase = OverlayPhase::Canceled;
                    s.overlay_age = 0.0;
                    s.hands_free_active = false;
                }
                "error" => {
                    s.dictation_state = DictationState::Idle;
                    s.overlay_phase = OverlayPhase::Error;
                    s.overlay_age = 0.0;
                    s.hands_free_active = false;
                }
                "idle" => {
                    s.dictation_state = DictationState::Idle;
                    s.hands_free_active = false;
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
                _ => return,
            }
            s.transcription_percent = None;
            tx.wake_after(Duration::ZERO);
        }
        "dictation:progress" => {
            // A queued position must never reopen a canceled or completed overlay.
            if s.dictation_state == DictationState::Transcribing
                && s.overlay_phase == OverlayPhase::Transcribing
                && s.set_deep.core_bool("show_transcription_progress", true)
                && let Some(percent) = payload["percent"].as_u64()
            {
                s.transcription_percent = Some(percent.min(100) as u8);
                tx.wake_after(Duration::ZERO);
            }
        }
        "dictation:hands-free" => {
            if let Some(latched) = payload
                .get("active")
                .or_else(|| payload.get("latched"))
                .or_else(|| payload.get("handsFree"))
                .and_then(Value::as_bool)
                .or_else(|| payload.as_bool())
            {
                s.hands_free_active = latched;
                tx.wake_after(Duration::ZERO);
            }
        }
        "overlay:state" => {
            if let Some(hf) = payload.get("handsFree").and_then(Value::as_bool) {
                s.hands_free_active = hf;
            }
            if let Some(notice) = payload.get("noticeText").and_then(Value::as_str) {
                s.overlay_notice = (!notice.trim().is_empty()).then(|| notice.to_string());
            }
            if let Some(err) = payload
                .get("errorMessage")
                .or_else(|| payload.get("errorText"))
                .and_then(Value::as_str)
            {
                s.overlay_error_text = (!err.trim().is_empty()).then(|| err.to_string());
            }
            if let Some(dest) = payload.get("destinationLabel").and_then(Value::as_str) {
                s.overlay_destination = (!dest.trim().is_empty()).then(|| dest.to_string());
            }
            if let Some(st) = payload.get("state").and_then(Value::as_str) {
                match st {
                    "CommandMode" | "Recording" | "recording" => {
                        if st == "CommandMode" {
                            s.overlay_notice = Some("Command Mode".into());
                        }
                        s.overlay_phase = OverlayPhase::Recording;
                        overlay::open_overlay(s, tx);
                    }
                    "Processing" | "Transcribing" | "transcribing" | "MomentLargeFileSplit" => {
                        s.transcription_percent = None;
                        s.overlay_notice = if st == "MomentLargeFileSplit" {
                            Some("Splitting large recording…".into())
                        } else if payload["processingStage"] == "processing" {
                            Some("Processing…".into())
                        } else {
                            None
                        };
                        s.overlay_phase = OverlayPhase::Transcribing;
                        overlay::open_overlay(s, tx);
                    }
                    "CleaningUp" | "Cleaning" | "cleaning" => {
                        s.overlay_notice = payload["cleaningLabel"].as_str().map(str::to_owned);
                        s.overlay_phase = OverlayPhase::Cleaning;
                        overlay::open_overlay(s, tx);
                    }
                    "MomentNotice" | "MomentEnabled" | "MomentDisabled"
                        if s.is_busy_dictating() =>
                    {
                        // Device switches and shortcut notices don't end the take.
                        if let Some(message) = s.overlay_notice.take() {
                            s.toast(message, ToastTone::Info, tx);
                        }
                    }
                    "MomentNotice" | "MomentEnabled" | "MomentDisabled" | "MomentCopied"
                    | "Done" | "done" => {
                        s.overlay_phase = OverlayPhase::Done;
                        s.overlay_age = 0.0;
                        overlay::open_overlay(s, tx);
                    }
                    "Error" | "error" => {
                        s.overlay_phase = OverlayPhase::Error;
                        s.overlay_age = 0.0;
                        overlay::open_overlay(s, tx);
                    }
                    "MomentCanceled" | "Canceled" | "canceled" => {
                        s.transcription_percent = None;
                        if !payload["noticeText"].is_string() {
                            s.overlay_notice = None;
                        }
                        overlay::open_overlay(s, tx);
                        s.overlay_phase = OverlayPhase::Canceled;
                        s.overlay_age = 0.0;
                    }
                    "Hidden" | "Idle" | "idle"
                        if !matches!(
                            s.overlay_phase,
                            OverlayPhase::Error | OverlayPhase::Canceled
                        ) && (s.overlay_phase != OverlayPhase::Done
                            || s.overlay_notice.is_none()) =>
                    {
                        s.overlay_phase = OverlayPhase::Idle;
                        s.overlay_notice = None;
                        s.overlay_error_text = None;
                    }
                    _ => {}
                }
            }
            tx.wake_after(Duration::ZERO);
        }
        "window:control" => {
            let action = payload
                .get("action")
                .or_else(|| payload.get("command"))
                .and_then(Value::as_str)
                .or_else(|| payload.as_str())
                .unwrap_or_default();
            match action {
                "show" | "focus" | "restore" => {
                    if let Some(h) = &s.main_handle {
                        h.show();
                        h.focus();
                    }
                }
                "hide" | "minimize_to_tray" | "minimize" => {
                    if let Some(h) = &s.main_handle {
                        h.hide();
                    }
                }
                "show_in_scratchpad" | "open_scratchpad" => {
                    if action == "show_in_scratchpad"
                        && let Some(words) = payload["text"].as_str()
                    {
                        s.append_scratchpad_reply(words);
                    }
                    crate::windows::scratchpad::open(s, tx);
                }
                "scratchpad" | "toggle_scratchpad" => {
                    if s.scratchpad_window.as_ref().is_some_and(|w| !w.is_closed()) {
                        crate::windows::scratchpad::close(s);
                    } else {
                        crate::windows::scratchpad::open(s, tx);
                    }
                }
                "set_compact_mode" | "set_normal_mode" => {
                    if s.window_mode != crate::app_models::WindowMode::Host {
                        let mode = if action == "set_compact_mode" {
                            crate::app_models::WindowMode::Compact
                        } else {
                            crate::app_models::WindowMode::Normal
                        };
                        if payload["saved"] == true {
                            s.apply_window_mode(mode);
                        } else if s.window_mode != mode {
                            s.switch_window_mode(mode);
                        }
                    }
                }
                "compact" => {
                    if let Some(h) = &s.main_handle {
                        h.show();
                        h.focus();
                    }
                    s.switch_window_mode(crate::app_models::WindowMode::Compact);
                }
                "host" => {
                    if let Some(h) = &s.main_handle {
                        h.show();
                        h.focus();
                    }
                    s.switch_window_mode(crate::app_models::WindowMode::Host);
                }
                "normal" | "standard" => {
                    if let Some(h) = &s.main_handle {
                        h.show();
                        h.focus();
                    }
                    s.switch_window_mode(crate::app_models::WindowMode::Normal);
                }
                "settings" => {
                    if let Some(h) = &s.main_handle {
                        h.show();
                        h.focus();
                    }
                    crate::menus::open_settings(s);
                }
                "stats" => {
                    if let Some(h) = &s.main_handle {
                        h.show();
                        h.focus();
                    }
                    s.open_stats();
                }
                "history" => {
                    if let Some(h) = &s.main_handle {
                        h.show();
                        h.focus();
                    }
                    s.show_history();
                }
                "switch_tab" | "quick_record" | "walkthrough" | "show_walkthrough" | "meeting" => {
                    let tab = if action == "switch_tab" {
                        payload["tab"].as_str().unwrap_or_default()
                    } else {
                        action
                    };
                    let page = match tab {
                        "quick_record" | "upload" => crate::state::Page::QuickRecord,
                        "walkthrough" | "show_walkthrough" => crate::state::Page::Walkthrough,
                        "meeting" => crate::state::Page::Meeting,
                        _ => return,
                    };
                    s.navigate_to_page(page);
                    if tab == "upload" && s.page == page {
                        tx.focus_when_shown_and_reveal("qr-upload-pick", true);
                    }
                    if let Some(h) = &s.main_handle {
                        h.show();
                        h.focus();
                    }
                }
                _ => {}
            }
            tx.wake_after(Duration::ZERO);
        }
        "openwhisper://hotkey-action" => {
            let action = payload
                .get("action")
                .and_then(Value::as_str)
                .or_else(|| payload.as_str())
                .unwrap_or_default();
            match action {
                "scratchpad_toggle" | "scratchpad" => {
                    if s.scratchpad_window.as_ref().is_some_and(|w| !w.is_closed()) {
                        crate::windows::scratchpad::close(s);
                    } else {
                        crate::windows::scratchpad::open(s, tx);
                    }
                }
                "minimize_tray" | "minimize_to_tray" => {
                    if let Some(h) = &s.main_handle {
                        h.hide();
                    }
                }
                "snap" | "screenshot" => {
                    if let Some(b) = s.backend.clone() {
                        b.capture_snap_frame(SnapDestination::Standalone, false);
                    }
                }
                "cancel" => {
                    s.dispatch_cancel_dictation(tx);
                }
                _ => {}
            }
            tx.wake_after(Duration::ZERO);
        }
        "updates:checked" => {
            s.update_checking = false;
            if let Ok(outcome) =
                serde_json::from_value::<ow_app::phase8_dtos::UpdateCheckOutcome>(payload.clone())
            {
                if outcome.update_available && s.settings.notify_updates {
                    s.toast(
                        format!("RustyWhisper {} is available", outcome.latest_version),
                        ToastTone::Info,
                        tx,
                    );
                }
                s.update_outcome = Some(outcome);
            }
            tx.wake_after(Duration::ZERO);
        }
        "updates:failed" => {
            s.update_checking = false;
            let msg = payload
                .get("message")
                .or_else(|| payload.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("Update check failed")
                .to_string();
            s.update_modal.status_message = Some(msg.clone());
            s.toast(msg, ToastTone::Warning, tx);
            tx.wake_after(Duration::ZERO);
        }
        "walkthrough:mark" => {
            if let (Some(owner), Some(action)) =
                (payload["owner"].as_str(), payload["action"].as_str())
            {
                crate::windows::ink::shortcut(s, owner, action, tx);
            }
            tx.wake_after(Duration::ZERO);
        }
        "dictation:preview" | "dictation:unsaved-preview" => {
            if let Some(txt) = payload.get("text").and_then(Value::as_str) {
                s.live_preview_text = txt.to_string();
                tx.wake_after(Duration::ZERO);
            }
        }
        "openwhisper://history-added" => {
            if let Ok(entry) = serde_json::from_value::<UiHistoryEntry>(payload.clone())
                && entry.dictation_stats.is_some()
            {
                s.show_dictation_result(entry);
            }
        }
        "history:changed" => {
            s.load_archive();
            if payload["action"] == "cleared" {
                s.clear_local_history_view();
            } else if payload["action"] == "deleted"
                && s.last_result
                    .as_ref()
                    .is_some_and(|last| payload["entryId"] == last.id)
            {
                s.last_result = None;
            }
            if let Some(bridge) = s.backend.clone() {
                let q = s.history_query.text.clone();
                bridge.query_history(q, s.history_starred_only, s.history_source_filter.clone());
                bridge.refresh_retry_queue();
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
        "meeting:updated" => {
            if s.history_calendar.is_some() {
                s.load_archive();
            }
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_meetings();
                let current_id = s
                    .active_meeting_id
                    .as_deref()
                    .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.as_str()));
                if let Some(id) = payload["meetingId"].as_str()
                    && payload["deleted"] != true
                    && (current_id == Some(id) || payload["status"] == "live")
                {
                    bridge.load_meeting_detail(id.to_owned());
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
                } else if matches!(status, "ready" | "completed" | "interrupted")
                    && s.active_walkthrough
                        .as_ref()
                        .is_none_or(|d| payload["walkthroughId"] == d.id)
                {
                    s.walkthrough_recording = false;
                    s.walkthrough_paused = false;
                    crate::windows::walkthrough_column::close(s);
                    crate::windows::ink::end(s);
                }
                bridge.refresh_walkthroughs();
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
        "download:progress" => {
            if let Some(id) = payload.get("id").and_then(Value::as_str) {
                let status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("downloading")
                    .to_string();
                let percent = payload
                    .get("percent")
                    .or_else(|| payload.get("progress"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(100) as u8;
                let message = payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if id == "app-update" {
                    let Some(transaction_id) = payload["transactionId"].as_str() else {
                        return;
                    };
                    if let Some(current) = &s.update_modal.transaction_id
                        && current != transaction_id
                    {
                        return;
                    }
                    s.update_modal.transaction_id = Some(transaction_id.to_owned());
                    s.update_needs_restart = matches!(status.as_str(), "applying" | "opened");
                    // The helper only waits 30 seconds. Bring the restart action
                    // back if the user closed the dialog during the download.
                    if s.update_needs_restart {
                        s.update_modal.open = true;
                    }
                    let failed = matches!(status.as_str(), "canceled" | "error");
                    s.update_modal.downloading = !s.update_needs_restart && !failed;
                    s.update_modal.progress_pct = if failed { 0 } else { percent };
                    s.update_modal.status_message = Some(message.clone());
                    if !s.update_modal.downloading {
                        let tone = if status == "error" {
                            ToastTone::Danger
                        } else {
                            ToastTone::Info
                        };
                        s.toast(message, tone, tx);
                    }
                    tx.wake_after(Duration::ZERO);
                    return;
                }
                let finished = matches!(
                    status.as_str(),
                    "installed" | "error" | "canceled" | "staged"
                );
                s.quick_extra.downloads.insert(
                    id.to_string(),
                    DownloadProgressRow {
                        id: id.to_string(),
                        status: status.clone(),
                        percent,
                        message: message.clone(),
                    },
                );
                if finished && let Some(bridge) = s.backend.clone() {
                    if status != "installed" {
                        bridge.refresh_components();
                    } else {
                        let installed = id.to_owned();
                        bridge.run_blocking(
                            move |ctrl| ctrl.activate_installed_speech(&installed),
                            |s, _, ()| {
                                if let Some(b) = &s.backend {
                                    b.refresh_models_and_runtime();
                                    b.refresh_components();
                                }
                            },
                        );
                        s.quick_extra.downloads.remove(id);
                        s.toast(
                            if message.is_empty() {
                                format!("Installed {id}")
                            } else {
                                message
                            },
                            ToastTone::Success,
                            tx,
                        );
                    }
                }
                tx.wake_after(Duration::ZERO);
            }
        }
        "upload:progress" => {
            if let Some(job_id) = payload.get("jobId").and_then(Value::as_str) {
                let status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("transcribing")
                    .to_string();
                let progress = payload
                    .get("progress")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(100) as u8;
                if let Some(job) = s.upload_jobs.iter_mut().find(|j| j.id == job_id) {
                    job.status = status.clone();
                    job.progress = progress;
                }
                if matches!(
                    status.as_str(),
                    "completed" | "failed" | "canceled" | "stopped"
                ) && let Some(bridge) = s.backend.clone()
                {
                    bridge.refresh_upload_jobs();
                    if status == "completed" {
                        let q = s.history_query.text.clone();
                        bridge.query_history(
                            q,
                            s.history_starred_only,
                            s.history_source_filter.clone(),
                        );
                        bridge.refresh_stats();
                    }
                }
                tx.wake_after(Duration::ZERO);
            }
        }
        "audio:playback" => {
            if let Ok(playback) = serde_json::from_value::<AudioPlaybackState>(payload.clone()) {
                s.playback = playback;
                tx.wake_after(Duration::ZERO);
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
            if let Ok(prompt) = serde_json::from_value::<ConsentDialogState>(payload.clone()) {
                s.menu = None;
                s.push_consent(prompt);
                tx.focus_when_shown("consent-deny", true);
                if let Some(h) = &s.main_handle {
                    h.show();
                    h.focus();
                }
                tx.wake_after(Duration::ZERO);
            }
        }
        "consent:closed" => {
            if let Some(id) = payload.get("requestId").and_then(Value::as_str) {
                s.remove_consent(id);
            } else {
                s.consent_queue.pop_front();
            }
            tx.wake_after(Duration::ZERO);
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
    crate::bridge_walkthrough::on_event(s, event_name, payload, tx);
    crate::bridge_meeting::on_event(s, event_name, payload, tx);
    crate::bridge_settings::on_event(s, event_name, payload, tx);
    crate::bridge_remote::on_event(s, event_name, payload, tx);
}

fn format_probed_upload_summary(info: &ProbedUploadInfo) -> String {
    let mut parts = Vec::new();
    if info.duration_sec.is_finite() && info.duration_sec > 0.0 {
        let secs = info.duration_sec.round() as u64;
        if secs >= 60 {
            parts.push(format!("{}:{:02}", secs / 60, secs % 60));
        } else {
            parts.push(format!("{secs}s"));
        }
    }
    if info.sample_rate > 0 {
        let khz = f64::from(info.sample_rate) / 1000.0;
        if khz.fract().abs() < 0.05 {
            parts.push(format!("{khz:.0} kHz"));
        } else {
            parts.push(format!("{khz:.1} kHz"));
        }
    }
    match info.channels {
        0 => {}
        1 => parts.push("Mono".into()),
        2 => parts.push("Stereo".into()),
        n => parts.push(format!("{n} ch")),
    }
    if info.file_size_bytes >= 1024 * 1024 {
        parts.push(format!(
            "{:.1} MB",
            info.file_size_bytes as f64 / (1024.0 * 1024.0)
        ));
    } else if info.file_size_bytes >= 1024 {
        parts.push(format!("{} KB", (info.file_size_bytes + 512) / 1024));
    } else if info.file_size_bytes > 0 {
        parts.push(format!("{} B", info.file_size_bytes));
    }
    parts.join(" · ")
}
