//! Direct Rust bridge between `ow-app`'s [`AppController`] and Rune's [`AppHandle<AppState>`].
//!
//! Zero JSON IPC round-trips for commands: every UI action dispatches onto our multi-thread
//! Tokio runtime, invokes `AppController` directly, and pushes typed updates straight back
//! onto Rune's UI thread via `AppHandle::update`.

use crate::overlay;
use crate::state::{AppState, ConsentDialogState, OverlayPhase, ToastTone};
use crate::voice::Voice;
use ow_app::bootstrap::{BootstrapOptions, run_bootstrap_with_invite};
use ow_app::controller::{
    AppController, EventEmitter, UiAppSettingsPatch, UiAppStyleRuleInput, UiCleanupRuleInput,
    UiDictionaryEntryInput, UiHistoryEntryPatch, UiHistoryQuery, UiSnippetEntryInput,
    UiUploadFileInput,
};
use ow_app::phase8_dtos::MeetingUpdatePatch;
use ow_app::runtime::{TokioSpawner, install_spawner};
use ow_core::{AppPaths, DictationState};
use ow_platform::diagnostics::Diagnostics;
use ow_walkthrough::desktop::LiveBoardEdit;
use rune::AppHandle;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tracing::{info, warn};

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
                let next = bridge.controller().get_settings();
                s.look = ow_app::controller::parse_recording_overlay_look(&next.overlay_look);
                s.settings = next;
                s.apply_theme_from_settings();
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
        "walkthrough:updated" | "walkthrough:ready" | "walkthrough:writing" => {
            if let Some(bridge) = s.backend.clone() {
                bridge.refresh_walkthroughs();
                if let Some(id) = s
                    .active_walkthrough
                    .as_ref()
                    .or(s.selected_walkthrough.as_ref())
                    .map(|w| w.id.clone())
                {
                    bridge.load_walkthrough_detail(id);
                }
            }
        }
        "audio:playback" => {
            if let Some(bridge) = s.backend.clone() {
                s.playback = bridge.controller().audio_playback_state();
            }
        }
        "remote:status_changed" => {
            if let Some(bridge) = s.backend.clone() {
                s.remote_status = Some(bridge.controller().get_remote_status());
            }
        }
        "backup:changed" => {
            if let Some(bridge) = s.backend.clone() {
                s.backup_status = bridge.controller().backup_status().ok();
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
