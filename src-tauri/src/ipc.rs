//! Typed Tauri v2 IPC commands and event emission bridge (`src-tauri` <-> `ui/src/lib/ipc.ts`).
//!
//! Every `#[tauri::command]` in this module is a thin forwarding adapter to [`AppController`]
//! and [`crate::windows`], matching all command names, camelCase/snake_case parameter names,
//! and JSON return shapes in `ui/src/lib/ipc.ts` 1:1.

use std::path::PathBuf;
use std::sync::Arc;

use ow_core::{AppInfo, DictationState};
use ow_db::RecordAnnotation;
use ow_db::backup::BackupArchiveInfo;
use ow_meeting::export::collection::{
    CollectionMode, CollectionOptions, CollectionResult, ExportJobs, ExportProgress,
};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};

use ow_platform::logs::{LogFilter, LogPage};

use crate::call_watch::{CallAppRule, CallCard};
use crate::controller_storage::SaveFoldersState;

use crate::controller::{
    ApiKeyMutationResult, ApiKeyStatus, ApiKeyVerifyResult, AppController,
    ApplyCleanupRunnerResult, AudioPlaybackPauseResult, AudioPlaybackPlayResult,
    AudioPlaybackSeekResult, AudioPlaybackState, AudioPlaybackStopResult, AutomationActionInput,
    AutomationActionItem, BringBackRemoteDictationsResult, CaptureRegionInput,
    CleanupProfileLibrary, ControllerError, DiagnosticsSummary, DownloadAndApplyUpdateResult,
    EventEmitter, HotkeyConflictResult, ImportOpenWhisperDataResponse, InstalledAgentInfo,
    MeetingCustomReport, MeetingExportOutcome, MeetingQuestionAnswer, MeetingUpdatePatch,
    MicTestStartResult, MicTestStopResult, RecoverableMeeting, RemotePairChallenge,
    RemotePairCodeResult, RemoteStatusSummary, RerunMeetingStepResult,
    ResolveRecoverableMeetingResult, RespondConsentResult, RestoreStageOutcome,
    SetMeetingInsightsResult, StageBackupRestoreResponse, StopDictationResponse,
    TestAutomationActionResult, TransferRemoteRecordsResult, UiAppSettings, UiAppSettingsPatch,
    UiAppStyleRule, UiAppStyleRuleInput, UiAppUsageBreakdown, UiAudioDevice, UiCleanupRule,
    UiCleanupRuleInput, UiDictionaryEntry, UiDictionaryEntryInput, UiHistoryEntry,
    UiHistoryEntryPatch, UiHistoryQuery, UiMeetingDetail, UiMeetingSummary, UiRemoteDiscoveredHost,
    UiRuntimeStatus, UiSnippetEntry, UiSnippetEntryInput, UiSpeechModelInfo, UiStatsSummary,
    UiUploadFileInput, UiUploadJob, UiWalkthroughDetail, UiWalkthroughShot, UiWalkthroughSummary,
    UpdateCheckOutcome, WalkthroughDocumentAction, WalkthroughExportOutcome,
};
use crate::controller_hooks::{HookItem, HookKind, HooksState};
use crate::controller_plugins::{PluginChange, PluginsState};
use crate::controller_storage::HostStorage;
use crate::runtime_discovery::{
    AdoptModelsResult, DismissGpuCrashOfferResult, DownloadComponentResult, RemoveComponentResult,
    UiComponentInfo,
};
use crate::servers::{MeetingDashboardLinks, ServerStatuses, SetServerEnabledResult};
use crate::windows::{
    MainWindowLayoutMode, SecondaryWindowKind, close_main_window, hide_main_window_to_tray,
    hide_secondary_window, is_main_window_maximized, minimize_main_window, navigate_main_window,
    set_main_window_layout_mode, show_main_window, show_secondary_window,
    start_dragging_main_window, toggle_maximize_main_window,
};
use ow_remote::host_folders::{HostFolderChange, HostFolderState};

/// [`EventEmitter`] backed by a live Tauri [`AppHandle`].
pub struct TauriEventEmitter {
    app: AppHandle,
    panel: Arc<std::sync::Mutex<WalkthroughPanel>>,
    overlay: Arc<OverlaySnapshot>,
}

#[derive(Default)]
struct WalkthroughPanel {
    active: Option<String>,
    writing: Option<String>,
    restore_main: bool,
}

impl WalkthroughPanel {
    fn should_hide(minimize: bool, visible: bool, minimized: bool) -> bool {
        minimize && visible && !minimized
    }

    // Saving the spoken version ends capture and the drawing overlays. The
    // panel stays up until automatic writing finishes, even if canceled.
    fn writing_changed(&mut self, automatic_id: Option<&str>) -> Option<String> {
        if let Some(id) = automatic_id {
            if self.active.as_deref() == Some(id) {
                self.writing = Some(id.to_owned());
            }
            return None;
        }
        self.writing.take()
    }

    /// A delayed finish for an old recording must not close a newer panel.
    fn finish(&mut self, id: &str) -> Option<bool> {
        if self.writing.as_deref() == Some(id) {
            return None;
        }
        self.active.take_if(|current| current.as_str() == id)?;
        Some(std::mem::take(&mut self.restore_main))
    }
}

fn walkthrough_wayland() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some()
}

use crate::overlay::OverlaySnapshot;

#[tauri::command]
pub async fn get_overlay_state(window: tauri::WebviewWindow) -> Result<Option<Value>, String> {
    // The native startup animation is owned by the window thread. Take a
    // single consistent snapshot of its motion, clock and audio history.
    let snapshot = window.state::<Arc<OverlaySnapshot>>().inner().clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(snapshot.read());
        })
        .map_err(|err| err.to_string())?;
    rx.await.map_err(|err| err.to_string())
}

#[tauri::command]
pub fn overlay_painted(window: tauri::WebviewWindow, generation: u32) -> Result<(), String> {
    if window.label() != crate::windows::OVERLAY_WINDOW_LABEL {
        return Err("Expected the overlay window.".into());
    }
    let state = window.state::<Arc<OverlaySnapshot>>().inner().clone();
    window
        .run_on_main_thread(move || state.painted(generation))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn resize_overlay(window: tauri::WebviewWindow, height: u32) -> Result<(), String> {
    crate::windows::resize_overlay(&window, height).map_err(|e| e.to_string())
}

impl TauriEventEmitter {
    fn finish_walkthrough_panel(&self, id: String) {
        let panel = Arc::clone(&self.panel);
        let app = self.app.clone();
        let _ = self.app.run_on_main_thread(move || {
            let restore = panel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .finish(&id);
            let Some(restore) = restore else { return };
            hide_secondary_window(&app, SecondaryWindowKind::Walkthrough);
            // A tray start may already be hidden. Only undo our own
            // minimize and leave focus on the agent throughout paste.
            if restore
                && app
                    .try_state::<Arc<AppController>>()
                    .is_some_and(|ctrl| !ctrl.is_shutting_down())
            {
                crate::windows::restore_main_window_without_focus(&app);
            }
        });
    }

    #[must_use]
    pub fn new(app: AppHandle) -> Self {
        let overlay = Arc::new(OverlaySnapshot::default());
        app.manage(overlay.clone());
        app.manage(crate::snap_windows::SnapWindows::default());
        app.manage(crate::live_windows::DrawingWindows::default());
        Self {
            app,
            panel: Arc::default(),
            overlay,
        }
    }
}

impl EventEmitter for TauriEventEmitter {
    fn tray_meeting_starting(&self, starting: bool) {
        crate::tray::meeting_starting(&self.app, starting);
    }
    fn insert_into_scratchpad(&self, text: &str) -> bool {
        crate::scratchpad::deliver(&self.app, text, true)
    }
    fn walkthrough_click(&self, id: &str, point: ow_walkthrough::snap::Point) -> bool {
        crate::live_windows::click(&self.app, id, point)
    }
    fn finish_drawing(&self, id: &str) {
        crate::live_windows::finish(&self.app, id);
    }
    fn finish_open_snap(&self, id: &str) -> bool {
        crate::snap_windows::finish_open_snap(&self.app, id)
    }

    fn emit(&self, event_name: &str, payload: Value) {
        // Verified component completions come from a download worker, never
        // from the webview. Load before notifying setup, even if it was closed.
        if event_name == "download:progress"
            && payload["status"] == "installed"
            && let Some(id) = payload["id"].as_str()
            && let Some(ctrl) = self.app.try_state::<Arc<AppController>>()
        {
            ctrl.activate_installed_speech(id);
        }
        #[cfg(target_os = "linux")]
        if matches!(
            event_name,
            "dictation:preview"
                | "dictation:state"
                | "overlay:state"
                | "openwhisper://settings-updated"
        ) && let Some(desktop) = self.app.try_state::<crate::omarchy::Desktop>()
        {
            desktop.observe(event_name, &payload);
        }

        // Native Quit and meeting requests can arrive with the window hidden.
        if event_name == "consent:request"
            && matches!(
                payload["kind"].as_str(),
                Some(
                    "remote_meeting_audio"
                        | "meeting_backup"
                        | "quit_busy"
                        | "meeting_system_audio"
                )
            )
        {
            let app = self.app.clone();
            let _ = self.app.run_on_main_thread(move || {
                show_main_window(&app);
            });
        }
        if event_name == "meeting:setup-request" {
            let app = self.app.clone();
            let _ = self
                .app
                .run_on_main_thread(move || navigate_main_window(&app, "meeting_setup"));
            return;
        }
        if event_name == "walkthrough:mark" {
            if let (Some(owner), Some(action)) =
                (payload["owner"].as_str(), payload["action"].as_str())
            {
                crate::live_windows::shortcut(&self.app, owner, action);
            }
            return;
        }
        if event_name == "openwhisper://settings-updated"
            && self.app.try_state::<Arc<AppController>>().is_some()
        {
            crate::live_windows::shortcuts_changed(&self.app);
        }
        if event_name == "openwhisper://hotkey-action" {
            match payload["action"].as_str() {
                Some("minimize_tray") => {
                    let _ = hide_main_window_to_tray(&self.app);
                }
                Some("scratchpad_toggle") => {
                    let kind = SecondaryWindowKind::Scratchpad;
                    if self.app.get_webview_window(kind.label()).is_some_and(|w| {
                        w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false)
                    }) {
                        hide_secondary_window(&self.app, kind);
                    } else {
                        let _ = show_secondary_window(&self.app, kind);
                    }
                }
                _ => {}
            }
        }
        if event_name == "walkthrough:writing" {
            // During transcription the recording panel is already held open.
            // Only the later AI write-up extends its life past publication.
            let automatic = payload["automatic"] == true && payload["section"].is_null();
            if payload.is_null() || automatic {
                let finished = self
                    .panel
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .writing_changed(payload["id"].as_str());
                if let Some(id) = finished {
                    self.finish_walkthrough_panel(id);
                }
            }
            let app = self.app.clone();
            tauri::async_runtime::spawn_blocking(move || crate::tray::refresh_tray_labels(&app));
        }
        if event_name == "walkthrough:ready" {
            if !walkthrough_wayland() {
                let app = self.app.clone();
                let _ = self.app.run_on_main_thread(move || {
                    let Some(ctrl) = app.try_state::<Arc<AppController>>() else {
                        return;
                    };
                    let kind = SecondaryWindowKind::WalkthroughReady;
                    // A card can be replaced or dismissed while this callback is
                    // queued. Render only the current snapshot, and only in its
                    // own window. On first mount the webview also reads it by IPC.
                    let Some(card) = ctrl
                        .walkthrough_ready()
                        .filter(|_| !ctrl.is_shutting_down())
                    else {
                        hide_secondary_window(&app, kind);
                        // Release the previous thumbnail, transient messages and timer in the
                        // reusable webview before another walkthrough can be shown.
                        let _ =
                            app.emit_to(kind.label(), "walkthrough:ready", serde_json::Value::Null);
                        return;
                    };
                    if payload != serde_json::json!(card) {
                        return;
                    }
                    match show_secondary_window(&app, kind) {
                        Ok(_) => {
                            let _ = app.emit_to(kind.label(), "walkthrough:ready", card);
                        }
                        Err(err) => tracing::warn!("Failed to show walkthrough ready card: {err}"),
                    }
                });
            }
            return;
        }
        if event_name == "walkthrough:panel" {
            let Some(id) = payload["walkthroughId"].as_str().map(str::to_owned) else {
                return;
            };
            let minimize = payload["minimize"] == true;
            let auto = payload["autoMode"].as_bool();
            let app = self.app.clone();
            let panel = Arc::clone(&self.panel);
            panel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active = Some(id.clone());
            let _ = self.app.run_on_main_thread(move || {
                if panel
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .active
                    .as_ref()
                    != Some(&id)
                {
                    return;
                }
                let main = app.get_webview_window(crate::windows::MAIN_WINDOW_LABEL);
                let visible = main
                    .as_ref()
                    .is_some_and(|w| w.is_visible().unwrap_or(false));
                let minimized = main
                    .as_ref()
                    .is_none_or(|w| w.is_minimized().unwrap_or(true));
                let fallback = || {
                    if visible && !minimized {
                        let _ = app.emit_to(
                            crate::windows::MAIN_WINDOW_LABEL,
                            "openwhisper://navigate",
                            serde_json::json!({"destination":"walkthrough"}),
                        );
                    }
                };
                if walkthrough_wayland() {
                    fallback();
                    return;
                }
                if let Some(auto) = auto {
                    crate::live_windows::open(&app, &id, auto);
                }
                match show_secondary_window(&app, SecondaryWindowKind::Walkthrough) {
                    Ok(_) if WalkthroughPanel::should_hide(minimize, visible, minimized) => {
                        if crate::windows::hide_main_window_for_walkthrough(&app).is_ok() {
                            panel
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .restore_main = true;
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!("Failed to show walkthrough controls: {err}");
                        fallback();
                    }
                }
            });
            return;
        }
        if event_name == "meeting:updated"
            && matches!(
                payload["status"].as_str(),
                Some("paused" | "processing" | "completed" | "failed" | "ending" | "interrupted")
            )
            && let Some(id) = payload["meetingId"].as_str()
        {
            crate::snap_windows::discard_meeting(&self.app, id);
        }
        if event_name == "snap:requested" {
            if let Ok(request) = serde_json::from_value(payload) {
                crate::snap_windows::request(&self.app, request);
            }
            return;
        }
        if event_name == "walkthrough:updated"
            && let (Some(id), Some(status)) = (
                payload["walkthroughId"].as_str(),
                payload["status"].as_str(),
            )
        {
            crate::live_windows::lifecycle(&self.app, id, status);
        }
        if event_name == "walkthrough:updated"
            && matches!(
                payload["status"].as_str(),
                Some("paused" | "interrupted" | "ready")
            )
            && let Some(id) = payload["walkthroughId"].as_str()
        {
            crate::snap_windows::discard_for(&self.app, id);
        }
        if event_name == "window:control" {
            if payload["action"] == "show_in_scratchpad" {
                if let Some(text) = payload["text"].as_str() {
                    crate::scratchpad::deliver(&self.app, text, false);
                }
                control_window(&self.app, &payload);
                return;
            }
            control_window(&self.app, &payload);
        }
        if matches!(event_name, "dictation:preview" | "audio:level") {
            self.overlay.observe(event_name, &payload);
        }
        if event_name == "overlay:state" {
            let app = self.app.clone();
            let overlay = Arc::clone(&self.overlay);
            let _ = self
                .app
                .run_on_main_thread(move || overlay.present(&app, payload));
            return;
        } else if event_name == "call:card" {
            // Building a window from this thread waits for the main one, so hand it over.
            let (app, open) = (self.app.clone(), !payload["card"].is_null());
            let _ = self.app.run_on_main_thread(move || {
                let kind = SecondaryWindowKind::CallCard;
                if open {
                    let _ = show_secondary_window(&app, kind);
                } else {
                    hide_secondary_window(&app, kind);
                }
            });
        } else if matches!(
            event_name,
            "dictation:state" | "meeting:updated" | "walkthrough:updated"
        ) {
            if event_name == "walkthrough:updated"
                && matches!(payload["status"].as_str(), Some("ready" | "interrupted"))
                && let Some(id) = payload["walkthroughId"].as_str().map(str::to_owned)
            {
                self.finish_walkthrough_panel(id);
            }
            crate::tray::refresh_tray_labels(&self.app);
        } else if event_name == "history:changed" {
            let app = self.app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                crate::tray::refresh_original_availability(&app)
            });
        } else if matches!(
            event_name,
            "openwhisper://settings-updated" | "remote:status_changed"
        ) {
            // The tray reads the settings, which whoever sent this may still hold.
            let app = self.app.clone();
            tauri::async_runtime::spawn_blocking(move || crate::tray::refresh_tray_labels(&app));
        }
        let _ = self.app.emit(event_name, payload);
    }
}

/// Window actions an assistant asked for with the `control_window` tool.
fn control_window(app: &AppHandle, request: &Value) {
    let app = app.clone();
    let action = request["action"].as_str().unwrap_or_default().to_owned();
    let tab = request["tab"].as_str().unwrap_or_default().to_owned();
    // Windows are built and moved on the main thread.
    let _ = app.clone().run_on_main_thread(move || {
        match action.as_str() {
            "show" => {
                show_main_window(&app);
            }
            "minimize_to_tray" => {
                let _ = hide_main_window_to_tray(&app);
            }
            "show_in_scratchpad" => {
                let _ = crate::windows::reveal_scratchpad(&app);
            }
            "open_scratchpad" => {
                let _ = show_secondary_window(&app, SecondaryWindowKind::Scratchpad);
            }
            "show_walkthrough" => {
                let _ = show_secondary_window(&app, SecondaryWindowKind::Walkthrough);
            }
            "switch_tab" => navigate_main_window(&app, &tab),
            // The main window changes its own layout for compact and normal mode.
            _ => {}
        }
    });
}

fn map_err(err: ControllerError) -> String {
    err.to_string()
}

/// Run database, archive, key store or shell work on a worker thread.
///
/// Tauri runs a command that is not `async` on the main thread, which also paints the windows.
/// Moving a command here lets two calls overlap. A command whose calls must stay in the order
/// the UI sent them stays synchronous and is listed in the tests below.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|err| format!("The operation stopped unexpectedly: {err}"))
}

// ---------------------------------------------------------------------------
// App Info & Settings
// ---------------------------------------------------------------------------

/// The first frame needs only in-memory state. In particular, don't scan installed
/// components or probe the credential store to retrieve the update warning.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct DesktopState {
    info: AppInfo,
    state: DictationState,
    settings: UiAppSettings,
    runtime: UiRuntimeStatus,
    pending_update_error: Option<String>,
}

#[tauri::command]
pub fn get_desktop_state(ctrl: State<'_, Arc<AppController>>) -> DesktopState {
    DesktopState {
        info: ctrl.app_info(),
        state: ctrl.get_dictation_state(),
        settings: ctrl.get_settings(),
        runtime: ctrl.get_runtime_status(),
        pending_update_error: ctrl.pending_update_error(),
    }
}

#[tauri::command]
pub fn get_app_info(ctrl: State<'_, Arc<AppController>>) -> AppInfo {
    ctrl.app_info()
}

#[tauri::command]
pub fn get_settings(ctrl: State<'_, Arc<AppController>>) -> UiAppSettings {
    ctrl.get_settings()
}

#[tauri::command]
pub async fn get_desktop_palette(
    preference: ow_core::settings::UiTheme,
) -> Result<ow_platform::desktop_theme::DesktopPalette, String> {
    blocking(move || ow_platform::desktop_theme::palette(preference)).await
}

#[tauri::command]
pub async fn update_settings(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    patch: UiAppSettingsPatch,
) -> Result<UiAppSettings, String> {
    let ctrl = Arc::clone(ctrl.inner());
    let pin = patch.scratchpad_always_on_top;
    let saved =
        tauri::async_runtime::spawn_blocking(move || ctrl.update_settings(patch).map_err(map_err))
            .await
            .map_err(|err| err.to_string())??;
    if let Some(pin) = pin
        && let Some(window) = app.get_webview_window(crate::windows::SCRATCHPAD_WINDOW_LABEL)
    {
        window.set_always_on_top(pin).map_err(|e| e.to_string())?;
    }
    Ok(saved)
}

#[tauri::command]
pub fn get_core_settings(
    ctrl: State<'_, Arc<AppController>>,
) -> serde_json::Map<String, serde_json::Value> {
    ctrl.get_core_settings()
}

#[tauri::command]
pub fn patch_core_settings(
    ctrl: State<'_, Arc<AppController>>,
    patch: serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    ctrl.patch_core_settings(&patch).map_err(map_err)
}

#[tauri::command]
pub fn list_cleanup_profiles(ctrl: State<'_, Arc<AppController>>) -> CleanupProfileLibrary {
    ctrl.list_cleanup_profiles()
}

#[tauri::command]
pub fn save_cleanup_profile(
    ctrl: State<'_, Arc<AppController>>,
    profile: ow_ai::text::profiles::CleanupProfile,
    use_for_start: Option<bool>,
    expected_hotkey: Option<String>,
) -> Result<CleanupProfileLibrary, String> {
    ctrl.save_profile_edit(&profile, use_for_start, expected_hotkey.as_deref())
        .map_err(map_err)
}

#[tauri::command]
pub fn delete_cleanup_profile(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<CleanupProfileLibrary, String> {
    ctrl.delete_cleanup_profile(&id).map_err(map_err)
}

#[tauri::command]
pub fn list_transforms(
    ctrl: State<'_, Arc<AppController>>,
) -> Vec<ow_ai::text::transforms::TextTransform> {
    ctrl.list_transforms()
}

#[tauri::command]
pub fn save_transform(
    ctrl: State<'_, Arc<AppController>>,
    transform: ow_ai::text::transforms::TextTransform,
) -> Result<Vec<ow_ai::text::transforms::TextTransform>, String> {
    ctrl.save_transform(&transform).map_err(map_err)
}

#[tauri::command]
pub fn delete_transform(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Vec<ow_ai::text::transforms::TextTransform>, String> {
    ctrl.delete_transform(&id).map_err(map_err)
}

#[tauri::command]
pub fn select_cleanup_profile(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<CleanupProfileLibrary, String> {
    ctrl.select_cleanup_profile(&id).map_err(map_err)
}

#[tauri::command]
pub async fn reset_settings(ctrl: State<'_, Arc<AppController>>) -> Result<UiAppSettings, String> {
    let ctrl = ctrl.inner().clone();
    tauri::async_runtime::spawn_blocking(move || ctrl.reset_settings().map_err(map_err))
        .await
        .map_err(|err| err.to_string())?
}

// ---------------------------------------------------------------------------
// Dictation Lifecycle
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_dictation_state(ctrl: State<'_, Arc<AppController>>) -> DictationState {
    ctrl.get_dictation_state()
}

#[tauri::command]
pub async fn start_dictation(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<DictationState, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || controller.start_dictation().map_err(map_err))
        .await
        .map_err(|err| format!("dictation worker failed: {err}"))?
}

#[tauri::command]
pub fn recording_profile(
    ctrl: State<'_, Arc<AppController>>,
) -> Option<crate::controller::UiRecordingProfile> {
    ctrl.recording_profile()
}

#[tauri::command]
pub async fn start_profile_dictation(
    ctrl: State<'_, Arc<AppController>>,
    profile_id: String,
) -> Result<DictationState, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .start_profile_dictation(&profile_id)
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("dictation worker failed: {err}"))?
}

#[tauri::command]
pub async fn try_cleanup_profile(
    ctrl: State<'_, Arc<AppController>>,
    words: String,
    profile: ow_ai::text::profiles::CleanupProfile,
) -> Result<String, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .try_cleanup_profile(&words, &profile)
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("cleanup preview worker failed: {err}"))?
}

#[tauri::command]
pub async fn restyle_dictation(
    ctrl: State<'_, Arc<AppController>>,
    entry_id: String,
    profile_id: String,
) -> Result<String, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .restyle_dictation(&entry_id, &profile_id)
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("restyle worker failed: {err}"))?
}

#[tauri::command]
pub async fn stop_dictation(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<StopDictationResponse, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || controller.stop_dictation().map_err(map_err))
        .await
        .map_err(|err| format!("dictation worker failed: {err}"))?
}

#[tauri::command]
pub async fn cancel_dictation(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<DictationState, String> {
    ctrl.cancel_dictation().map_err(map_err)
}

#[tauri::command]
pub fn copy_last_raw_dictation(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Option<String>, String> {
    ctrl.copy_last_raw_dictation().map_err(map_err)
}

// ---------------------------------------------------------------------------
// Audio Devices, Speech Models & Runtime Status
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_audio_devices(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiAudioDevice>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.list_audio_devices().map_err(map_err))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn speech_endpoint_choices(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<ow_core::speech_endpoints::SpeechChoice>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ow_core::speech_endpoints::choices(
            &ctrl.core_settings_snapshot().speech,
            &chrono::Utc::now().date_naive().to_string(),
        )
    })
    .await
}

#[tauri::command]
pub async fn list_speech_server_models(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Vec<String>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.list_speech_server_models(&id))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn list_speech_models(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiSpeechModelInfo>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.list_speech_models())
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn open_models_folder(
    ctrl: State<'_, Arc<AppController>>,
    id: Option<String>,
) -> Result<(), String> {
    ctrl.require_local_models().map_err(map_err)?;
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let path = ow_engine::model_files::folder(
            &ctrl.paths().models_dir,
            &ctrl.core_settings_snapshot(),
            id.as_deref(),
        )?;
        crate::logging::open_folder(&path)
    })
    .await
    .map_err(|err| err.to_string())?
}

fn check_hub_access(ctrl: &AppController, consent: bool) -> Result<(), String> {
    ctrl.require_local_models().map_err(map_err)?;
    if ctrl.is_shutting_down() {
        return Err("OpenWhisper is shutting down.".into());
    }
    ow_platform::speech_hub::authorize(
        ctrl.core_settings_snapshot().speech.hf_access_policy,
        std::env::var("HF_HUB_OFFLINE").ok().as_deref(),
        consent,
    )
    .map_err(|blocked| blocked.message.to_owned())
}

#[tauri::command]
pub async fn list_hub_speech_models(
    ctrl: State<'_, Arc<AppController>>,
    repository: String,
    subfolder: String,
    consent: bool,
) -> Result<Vec<ow_platform::speech_hub::HubFile>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        use ow_platform::speech_hub as hub;
        check_hub_access(&ctrl, consent)?;
        hub::discover(&hub::transport()?, &repository, &subfolder)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn download_hub_speech_model(
    ctrl: State<'_, Arc<AppController>>,
    file: ow_platform::speech_hub::HubFile,
    consent: bool,
) -> Result<ow_engine::custom_speech::ModelInspection, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        use ow_engine::custom_speech::inspect;
        use ow_platform::speech_hub as hub;
        let transfer = ctrl.hub_downloads.start()?;
        check_hub_access(&ctrl, consent)?;
        let mut progress = None;
        let path =
            hub::download(
                &hub::transport()?,
                &ctrl.paths().models_dir,
                &file,
                &transfer.cancel,
                |path| {
                    let model = inspect(path, false)?;
                    if model.backend.is_none() {
                        return Err(
                            "This GGUF does not declare a recognized speech architecture.".into(),
                        );
                    }
                    Ok(())
                },
                |phase, done, total| {
                    let percent = done.saturating_mul(100) / total.max(1);
                    if progress != Some((phase, percent)) {
                        progress = Some((phase, percent));
                        ctrl.emit_ui_event("speech:hub-progress", serde_json::json!({
                    "sha256":file.sha256, "percent":percent,
                    "verifying":phase == ow_platform::components::DownloadPhase::Verifying
                }));
                    }
                },
            )?;
        let mut info = inspect(&path, false)?;
        if info.label == file.sha256 {
            info.label = std::path::Path::new(&file.filename)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
        }
        Ok(info)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub fn cancel_hub_speech_download(ctrl: State<'_, Arc<AppController>>) -> Result<(), String> {
    ctrl.require_local_models().map_err(map_err)?;
    ctrl.hub_downloads.cancel();
    Ok(())
}

#[tauri::command]
pub async fn discover_speech_models(
    ctrl: State<'_, Arc<AppController>>,
    folder: Option<String>,
    unseen_only: bool,
) -> Result<Vec<ow_engine::custom_speech::ModelInspection>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        use ow_engine::custom_speech::discovery;
        if ctrl.client_only() {
            return Vec::new();
        }
        let roots = folder
            .filter(|p| !p.trim().is_empty())
            .map(|path| vec![std::path::PathBuf::from(path)])
            .unwrap_or_else(discovery::cache_roots);
        discovery::scan(
            &ctrl.core_settings_snapshot(),
            &ctrl.paths().models_dir,
            &roots,
            unseen_only,
        )
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub fn dismiss_speech_models(
    ctrl: State<'_, Arc<AppController>>,
    paths: Vec<String>,
) -> Result<(), String> {
    ctrl.require_local_models().map_err(map_err)?;
    ctrl.commit_core_settings(|settings| {
        let mut next = settings.clone();
        ow_engine::custom_speech::discovery::dismiss(&mut next, &paths);
        Ok(next)
    })
    .map_err(map_err)
}

#[tauri::command]
pub async fn pick_speech_model_file(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Option<String>, String> {
    ctrl.require_local_models().map_err(map_err)?;
    tauri::async_runtime::spawn_blocking(|| {
        crate::adapters::pick_speech_model_file()
            .map(|file| file.map(|p| p.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn inspect_custom_speech_model(
    ctrl: State<'_, Arc<AppController>>,
    path: String,
) -> Result<ow_engine::custom_speech::ModelInspection, String> {
    ctrl.require_local_models().map_err(map_err)?;
    tauri::async_runtime::spawn_blocking(move || {
        ow_engine::custom_speech::inspect(std::path::Path::new(&path), true)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn list_custom_speech_models(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<ow_core::custom_speech::CustomSpeechModel>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        if ctrl.client_only() {
            return Vec::new();
        }
        ow_core::custom_speech::registered(&ctrl.core_settings_snapshot()).collect()
    })
    .await
}

#[tauri::command]
pub async fn register_custom_speech_model(
    ctrl: State<'_, Arc<AppController>>,
    model: ow_core::custom_speech::CustomSpeechModel,
) -> Result<String, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.register_custom_speech_model(model).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn forget_custom_speech_model(
    ctrl: State<'_, Arc<AppController>>,
    key: String,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.forget_custom_speech_model(&key).map_err(map_err)).await?
}

#[tauri::command]
pub async fn reload_runtime(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<UiRuntimeStatus, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.reload_runtime())
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn retranscribe_recording(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    scope: Option<String>,
    destination: crate::controller::RecordingDestination,
) -> Result<UiHistoryEntry, String> {
    let paired = match scope {
        Some(scope) => Some(
            ctrl.paired_audio(&scope, ow_core::host_records::HostedKind::Dictation, &id)
                .await
                .map_err(map_err)?,
        ),
        None => None,
    };
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.transcribe_saved_recording(&id, paired, destination)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn retry_recording(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    destination: crate::controller::RecordingDestination,
    queued: bool,
) -> Result<UiHistoryEntry, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.retry_recording_to(&id, destination, queued)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub fn get_runtime_status(ctrl: State<'_, Arc<AppController>>) -> UiRuntimeStatus {
    ctrl.get_runtime_status()
}

// ---------------------------------------------------------------------------
// History & Stats
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn query_history(
    ctrl: State<'_, Arc<AppController>>,
    query: Option<UiHistoryQuery>,
) -> Result<Vec<crate::controller::AnnotatedCard<UiHistoryEntry>>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.history_sidebar_cards(query.unwrap_or_default())
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn search_history(
    ctrl: State<'_, Arc<AppController>>,
    query: Option<UiHistoryQuery>,
) -> Result<Vec<crate::controller::AnnotatedCard<UiHistoryEntry>>, String> {
    ctrl.history_sidebar_cards(query.unwrap_or_default())
        .map_err(map_err)
}

#[tauri::command]
pub async fn get_history_entry(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiHistoryEntry>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.get_history_entry(&id).map_err(map_err)).await?
}

#[tauri::command]
pub fn update_history_entry(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    patch: UiHistoryEntryPatch,
) -> Result<Option<UiHistoryEntry>, String> {
    ctrl.update_history_entry(&id, patch).map_err(map_err)
}

#[tauri::command]
pub fn retitle_history_entry(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    title: String,
) -> Result<Option<UiHistoryEntry>, String> {
    ctrl.retitle_history_entry(&id, &title).map_err(map_err)
}

#[tauri::command]
pub async fn annotate_history_entry(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    summary: Option<String>,
    notes: Option<String>,
    tags: Option<Vec<String>>,
) -> Result<Option<RecordAnnotation>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ctrl.annotate_history_entry(&id, summary, notes, tags)
            .map_err(map_err)
    })
    .await?
}

#[tauri::command]
pub async fn record_annotation(
    ctrl: State<'_, Arc<AppController>>,
    kind: ow_db::refs::RecordKind,
    id: String,
    edit: Option<ow_db::history::RecordAnnotationEdit>,
) -> Result<Option<RecordAnnotation>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.record_annotation(kind, &id, edit).map_err(map_err)).await?
}

#[tauri::command]
pub async fn open_record_reference(
    ctrl: State<'_, Arc<AppController>>,
    kind: ow_db::refs::RecordKind,
    id: String,
    url: String,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.open_record_reference(kind, &id, &url).map_err(map_err)).await?
}

#[tauri::command]
pub async fn delete_history_entry(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    delete_audio: Option<bool>,
    failed_only: Option<bool>,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ctrl.delete_history_entry_guarded(
            &id,
            delete_audio.unwrap_or(false),
            failed_only.unwrap_or(false),
        )
        .map_err(map_err)
    })
    .await?
}

#[tauri::command]
pub async fn clear_local_history(
    ctrl: State<'_, Arc<AppController>>,
    delete_audio: bool,
) -> Result<ow_db::history::HistoryClearResult, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.clear_local_history(delete_audio).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn recording_retry_queue(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiHistoryEntry>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.recording_retry_queue().map_err(map_err))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn keep_failed_recording(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.keep_failed_recording(&id).map_err(map_err)).await?
}

#[tauri::command]
pub async fn open_recordings_folder(
    ctrl: State<'_, Arc<AppController>>,
    id: Option<String>,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        if let Some(id) = id {
            let path = ctrl
                .get_history_entry(&id)
                .map_err(map_err)?
                .and_then(|entry| entry.audio_path)
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute() && path.is_file())
                .ok_or("Recording no longer available.")?;
            return crate::logging::reveal(&path);
        }
        let recordings = ctrl.save_folders().recordings;
        std::fs::create_dir_all(&recordings).map_err(|e| e.to_string())?;
        crate::logging::open_folder(&recordings)
    })
    .await?
}

#[tauri::command]
pub async fn export_history(
    ctrl: State<'_, Arc<AppController>>,
    format: String,
    ids: Option<Vec<String>>,
    entry_ids: Option<Vec<String>>,
) -> Result<String, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.export_history(&format, entry_ids.or(ids))
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn save_history_export(
    ctrl: State<'_, Arc<AppController>>,
    format: ow_platform::export::HistoryFormat,
    separate: bool,
    documents: Vec<ow_platform::export::HistoryDocument>,
) -> Result<Option<String>, String> {
    let picker = Arc::clone(&ctrl.file_picker);
    let recordings = ctrl.save_folders().recordings;
    tauri::async_runtime::spawn_blocking(move || {
        if documents.is_empty() {
            return Err("Select at least one transcription.".into());
        }
        let path = if separate {
            let Some(folder) = picker.pick_folder()? else {
                return Ok(None);
            };
            ow_platform::export::save_history_folder(&folder, format, &documents)?;
            folder
        } else {
            let [document] = documents.as_slice() else {
                return Err("Choose a single combined document.".into());
            };
            let extension = format.extension();
            let name = format!("openwhisper_history.{extension}");
            let suggested = recordings.parent().unwrap_or(&recordings).join(name);
            let Some(path) =
                picker.pick_export_destination(&suggested.to_string_lossy(), extension)?
            else {
                return Ok(None);
            };
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
            {
                return Err(format!("Choose a file ending in .{extension}."));
            }
            ow_platform::export::save_file(&path, document.content.as_bytes())?;
            path
        };
        Ok(Some(path.display().to_string()))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn save_scratchpad_entry(
    ctrl: State<'_, Arc<AppController>>,
    title: String,
    text: String,
) -> Result<UiHistoryEntry, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.save_scratchpad_entry(title, text).map_err(map_err)).await?
}

#[tauri::command]
pub async fn get_stats_summary(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<UiStatsSummary, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.get_stats_summary().map_err(map_err)).await?
}

// ---------------------------------------------------------------------------
// Personalize CRUD (Dictionary, Snippets, App Styles, Cleanup Rules)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_dictionary(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiDictionaryEntry>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.list_dictionary().map_err(map_err)).await?
}

#[tauri::command]
pub async fn keep_dictionary_corrections(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<usize, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.keep_dictionary_corrections().map_err(map_err)).await?
}

#[tauri::command]
pub async fn undo_dictionary_correction(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.undo_dictionary_correction(&id).map_err(map_err)).await?
}

#[tauri::command]
pub async fn dictionary_spelling_rules(
    ctrl: State<'_, Arc<AppController>>,
    apply: bool,
) -> Result<usize, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.dictionary_spelling_rules(apply).map_err(map_err)).await?
}

#[tauri::command]
pub fn upsert_dictionary_entry(
    ctrl: State<'_, Arc<AppController>>,
    entry: UiDictionaryEntryInput,
) -> Result<UiDictionaryEntry, String> {
    ctrl.upsert_dictionary_entry(entry).map_err(map_err)
}

#[tauri::command]
pub fn upsert_dictionary(
    ctrl: State<'_, Arc<AppController>>,
    entry: UiDictionaryEntryInput,
) -> Result<UiDictionaryEntry, String> {
    ctrl.upsert_dictionary_entry(entry).map_err(map_err)
}

#[tauri::command]
pub fn set_dictionary_starred(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    starred: bool,
) -> Result<UiDictionaryEntry, String> {
    ctrl.set_dictionary_starred(&id, starred).map_err(map_err)
}

#[tauri::command]
pub fn delete_dictionary_entry(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    ctrl.delete_dictionary_entry(&id).map_err(map_err)
}

#[tauri::command]
pub fn delete_dictionary(ctrl: State<'_, Arc<AppController>>, id: String) -> Result<bool, String> {
    ctrl.delete_dictionary_entry(&id).map_err(map_err)
}

#[tauri::command]
pub async fn list_snippets(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiSnippetEntry>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.list_snippets().map_err(map_err)).await?
}

#[tauri::command]
pub async fn snippet_hints(
    ctrl: State<'_, Arc<AppController>>,
    draft: ow_core::SnippetEntry,
) -> Result<ow_ai::text::snippets::SnippetHints, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.snippet_hints(&draft).map_err(map_err)).await?
}

#[tauri::command]
pub fn upsert_snippet_entry(
    ctrl: State<'_, Arc<AppController>>,
    entry: UiSnippetEntryInput,
) -> Result<UiSnippetEntry, String> {
    ctrl.upsert_snippet_entry(entry).map_err(map_err)
}

#[tauri::command]
pub fn upsert_snippet(
    ctrl: State<'_, Arc<AppController>>,
    entry: UiSnippetEntryInput,
) -> Result<UiSnippetEntry, String> {
    ctrl.upsert_snippet_entry(entry).map_err(map_err)
}

#[tauri::command]
pub fn delete_snippet_entry(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    ctrl.delete_snippet_entry(&id).map_err(map_err)
}

#[tauri::command]
pub fn delete_snippet(ctrl: State<'_, Arc<AppController>>, id: String) -> Result<bool, String> {
    ctrl.delete_snippet_entry(&id).map_err(map_err)
}

#[tauri::command]
pub async fn list_app_styles(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiAppStyleRule>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.list_app_styles().map_err(map_err)).await?
}

#[tauri::command]
pub fn upsert_app_style(
    ctrl: State<'_, Arc<AppController>>,
    rule: UiAppStyleRuleInput,
) -> Result<UiAppStyleRule, String> {
    ctrl.upsert_app_style(rule).map_err(map_err)
}

#[tauri::command]
pub fn delete_app_style(ctrl: State<'_, Arc<AppController>>, id: String) -> Result<bool, String> {
    ctrl.delete_app_style(&id).map_err(map_err)
}

#[tauri::command]
pub async fn dictate_cleanup_rule(
    ctrl: State<'_, Arc<AppController>>,
    request_id: String,
    on_progress: tauri::ipc::Channel<crate::controller::RuleProgress>,
) -> Result<Option<String>, String> {
    let ctrl = ctrl.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.dictate_cleanup_rule(request_id, |event| on_progress.send(event).is_ok())
            .map_err(map_err)
    })
    .await
    .map_err(|_| "Rule recording failed.".to_owned())?
}

#[tauri::command]
pub fn stop_cleanup_rule(
    ctrl: State<'_, Arc<AppController>>,
    request_id: String,
    discard: bool,
) -> bool {
    ctrl.stop_cleanup_rule(&request_id, discard)
}

#[tauri::command]
pub async fn polish_cleanup_rule(
    ctrl: State<'_, Arc<AppController>>,
    instruction: String,
    provider: String,
    model: String,
) -> Result<Option<String>, String> {
    ctrl.polish_cleanup_rule(&instruction, &provider, &model)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn list_cleanup_rules(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiCleanupRule>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.list_cleanup_rules().map_err(map_err)).await?
}

#[tauri::command]
pub fn upsert_cleanup_rule(
    ctrl: State<'_, Arc<AppController>>,
    rule: UiCleanupRuleInput,
) -> Result<UiCleanupRule, String> {
    ctrl.upsert_cleanup_rule(rule).map_err(map_err)
}

#[tauri::command]
pub fn delete_cleanup_rule(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    ctrl.delete_cleanup_rule(&id).map_err(map_err)
}

// ---------------------------------------------------------------------------
// Meetings Lifecycle
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn recording_meeting_id(ctrl: State<'_, Arc<AppController>>) -> Option<String> {
    let engine = ctrl.meeting_engine();
    if engine.is_active() {
        engine.active_meeting_id()
    } else {
        None
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
struct ModeRecording {
    id: String,
    paused: bool,
    elapsed_sec: i64,
}

#[derive(serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ModeRecordings {
    meeting: Option<ModeRecording>,
    walkthrough: Option<ModeRecording>,
}

/// Restore the rail after switching layouts without fetching recordings or transcripts.
#[tauri::command]
pub fn get_mode_recordings(ctrl: State<'_, Arc<AppController>>) -> ModeRecordings {
    let engine = ctrl.meeting_engine();
    let meeting = recording_meeting_id(ctrl.clone()).and_then(|id| {
        Some(ModeRecording {
            elapsed_sec: engine.elapsed_seconds(&id)?,
            paused: engine.lifecycle_state() == ow_core::MeetingState::Paused,
            id,
        })
    });
    let walkthrough = ctrl
        .walkthroughs
        .library
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find_map(|item| {
            let recorder = item.recorder.as_ref()?;
            Some(ModeRecording {
                id: item.detail.id.clone(),
                paused: recorder.is_paused(),
                elapsed_sec: recorder.elapsed_seconds() as i64,
            })
        });
    ModeRecordings {
        meeting,
        walkthrough,
    }
}

#[tauri::command]
pub async fn list_meetings(
    ctrl: State<'_, Arc<AppController>>,
    local_only: Option<bool>,
    limit: Option<usize>,
    offset: Option<usize>,
    search: Option<String>,
) -> Result<Vec<crate::controller::AnnotatedCard<UiMeetingSummary>>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tokio::task::spawn_blocking(move || {
        ctrl.meeting_sidebar_search(
            local_only.unwrap_or(false),
            limit.unwrap_or(100),
            offset.unwrap_or_default(),
            search.as_deref().unwrap_or_default(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(map_err)
}

#[tauri::command]
pub async fn annotate_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    edit: ow_db::history::RecordAnnotationEdit,
) -> Result<Option<RecordAnnotation>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.annotate_meeting(&id, edit).map_err(map_err)).await?
}

#[tauri::command]
pub async fn get_meeting_detail(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiMeetingDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.get_meeting_detail(&id).map_err(map_err)).await?
}

#[tauri::command]
pub async fn get_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiMeetingDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.get_meeting_detail(&id).map_err(map_err)).await?
}

#[tauri::command]
pub fn open_meeting_setup(ctrl: State<'_, Arc<AppController>>) -> Result<String, String> {
    ctrl.open_meeting_setup()
}

#[tauri::command]
pub async fn inspect_meeting_setup(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<crate::meeting_setup::SetupModels, String> {
    ctrl.inner().inspect_meeting_setup(id).await
}

#[tauri::command]
pub async fn check_meeting_audio(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    system: bool,
) -> Result<ow_audio::meeting::setup::CheckResult, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || controller.check_meeting_audio(&id, system))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn close_meeting_setup(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    complete: bool,
) -> Result<(), String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || controller.close_meeting_setup(&id, complete))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn start_meeting(
    ctrl: State<'_, Arc<AppController>>,
    title: String,
    with_insights: bool,
    capture_system_audio: Option<bool>,
    external_notes: Option<bool>,
    capture_only: Option<bool>,
    demo: Option<bool>,
) -> Result<UiMeetingDetail, String> {
    ctrl.start_desktop_meeting_capture(
        title,
        with_insights,
        capture_system_audio.unwrap_or(true),
        external_notes,
        capture_only.unwrap_or(false),
        demo.unwrap_or(false),
    )
    .await
    .map_err(map_err)
}

#[tauri::command]
pub fn skip_meeting_finalization(ctrl: State<'_, Arc<AppController>>, id: String) -> bool {
    ctrl.meeting_engine()
        .external_notes_for(&id)
        .is_some_and(|notes| notes.skip_finalization())
}

#[tauri::command]
pub async fn stop_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiMeetingDetail>, String> {
    ctrl.stop_meeting(&id).await.map_err(map_err)
}

#[tauri::command]
pub async fn end_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiMeetingDetail>, String> {
    ctrl.stop_meeting(&id).await.map_err(map_err)
}

// ---------------------------------------------------------------------------
// Walkthroughs Lifecycle & Export
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_walkthroughs(
    ctrl: State<'_, Arc<AppController>>,
    query: Option<String>,
) -> Result<Vec<crate::controller::AnnotatedCard<UiWalkthroughSummary>>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.walkthrough_sidebar_cards(query.as_deref().unwrap_or_default())).await
}

#[tauri::command]
pub async fn walkthrough_annotation(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    edit: Option<ow_db::history::RecordAnnotationEdit>,
) -> Result<Option<RecordAnnotation>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.walkthrough_annotation(&id, edit).map_err(map_err)).await?
}

#[tauri::command]
pub async fn open_walkthrough_reference(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    url: String,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.open_walkthrough_reference(&id, &url).map_err(map_err)).await?
}

#[tauri::command]
pub async fn get_walkthrough_detail(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiWalkthroughDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.get_walkthrough_detail(&id)).await
}

#[tauri::command]
pub async fn get_walkthrough_preview(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    shot_id: Option<String>,
    thumbnail: Option<bool>,
) -> Result<Option<UiWalkthroughShot>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.walkthrough_preview_for_display(&id, shot_id.as_deref(), thumbnail.unwrap_or(false))
    })
    .await
    .map_err(|err| format!("walkthrough preview worker failed: {err}"))
}

#[tauri::command]
pub async fn get_walkthrough_writeup_screenshots(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    version: u32,
) -> Result<Vec<ow_walkthrough::desktop::WriteupScreenshot>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.walkthrough_writeup_screenshots(&id, version)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn get_walkthrough_screenshot(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    version: u32,
    shot_id: String,
) -> Result<String, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let detail = ctrl
            .get_walkthrough_detail(&id)
            .ok_or_else(|| "Walkthrough not found".to_owned())?;
        detail
            .screenshot_data_url(
                &ctrl.save_folders().captures,
                version,
                &shot_id,
                crate::adapters::encode_base64,
            )
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn copy_walkthrough_screenshot(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    version: u32,
    shot_id: String,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.copy_walkthrough_screenshot(&id, version, &shot_id)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn start_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    title: String,
    auto_mode: Option<bool>,
    writeup_style: Option<String>,
) -> Result<UiWalkthroughDetail, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.start_interactive_walkthrough(title, auto_mode.unwrap_or(false), writeup_style)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum WalkthroughDraftAction {
    Attach,
    Resume,
    Recover,
}

#[tauri::command]
pub async fn walkthrough_draft(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    action: WalkthroughDraftAction,
    auto_mode: Option<bool>,
    writeup_style: Option<String>,
) -> Result<Option<UiWalkthroughDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || match action {
        WalkthroughDraftAction::Attach => crate::adapters::pick_walkthrough_wav()?
            .map(|source| ctrl.attach_walkthrough_audio(&id, &source).map_err(map_err))
            .transpose(),
        WalkthroughDraftAction::Resume => ctrl
            .resume_walkthrough(&id, auto_mode.unwrap_or(false), writeup_style)
            .map(Some)
            .map_err(map_err),
        WalkthroughDraftAction::Recover => ctrl.recover_walkthrough(&id).map_err(map_err),
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn stop_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiWalkthroughDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.stop_interactive_walkthrough(&id).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn finish_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiWalkthroughDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.stop_interactive_walkthrough(&id).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub fn set_walkthrough_review_dirty(
    window: tauri::WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
    dirty: bool,
) -> Result<(), String> {
    if window.label() != crate::windows::MAIN_WINDOW_LABEL {
        return Err("Only the main window can change the Walkthrough review state.".into());
    }
    ctrl.set_walkthrough_review_dirty(dirty);
    Ok(())
}

#[tauri::command]
pub async fn update_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    patch: Value,
) -> Result<Option<UiWalkthroughDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.update_walkthrough(&id, patch).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn export_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    format: String,
    output_path: Option<String>,
    version: Option<u32>,
) -> Result<WalkthroughExportOutcome, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.export_walkthrough_aligned(&id, &format, output_path, version)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

fn require_ready_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != SecondaryWindowKind::WalkthroughReady.label() {
        return Err("Expected the Walkthrough ready window.".into());
    }
    Ok(())
}

#[tauri::command]
pub fn get_walkthrough_ready(
    window: tauri::WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Option<crate::controller::WalkthroughReady>, String> {
    require_ready_window(&window)?;
    Ok(ctrl.walkthrough_ready())
}

#[tauri::command]
pub fn resize_walkthrough_ready(window: tauri::WebviewWindow, height: f64) -> Result<(), String> {
    require_ready_window(&window)?;
    crate::windows::resize_walkthrough_ready(window.app_handle(), height)
}

#[tauri::command]
pub fn dismiss_walkthrough_ready(
    window: tauri::WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    version: u32,
    review: bool,
) -> Result<(), String> {
    require_ready_window(&window)?;
    if ctrl.dismiss_walkthrough_ready(&id, version) && review {
        let app = window.app_handle().clone();
        window
            .run_on_main_thread(move || {
                show_main_window(&app);
                let _ = app.emit(
                    "openwhisper://navigate",
                    serde_json::json!({
                        "destination":"walkthrough", "walkthroughId":id
                    }),
                );
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn copy_walkthrough_reference(
    window: tauri::WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    version: u32,
) -> Result<(), String> {
    require_ready_window(&window)?;
    ctrl.copy_ready_reference(&id, version).map_err(map_err)
}

#[tauri::command]
pub async fn drag_walkthrough_document(
    window: tauri::WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    version: u32,
    action: WalkthroughDocumentAction,
) -> Result<(), String> {
    require_ready_window(&window)?;
    if ctrl
        .walkthrough_ready()
        .is_none_or(|card| card.id != id || card.version != version)
    {
        return Err("This walkthrough is no longer open.".into());
    }
    if matches!(action, WalkthroughDocumentAction::Reveal) {
        return Err("Choose a saved document to drag.".into());
    }
    let file = ctrl
        .walkthrough_document_path(&id, version, action)
        .map_err(map_err)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let source = window.clone();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(drag_from_ready_card(&source, &file));
        })
        .map_err(|err| err.to_string())?;
    rx.await.map_err(|err| err.to_string())?
}

fn drag_from_ready_card(
    _window: &tauri::WebviewWindow,
    _file: &std::path::Path,
) -> Result<(), String> {
    #[cfg(windows)]
    let result = ow_platform::file_drag::drag_file(_file);
    #[cfg(target_os = "macos")]
    let result = ow_platform::file_drag::drag_file(_file, _window);
    #[cfg(target_os = "linux")]
    let result = ow_platform::file_drag::drag_file(
        _file,
        &_window.gtk_window().map_err(|err| err.to_string())?,
    );
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    {
        result.map_err(|err| err.to_string())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Err("Choose Show in folder to drag this document.".into())
    }
}

#[tauri::command]
pub async fn walkthrough_send_options(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<ow_automation::actions::walkthrough::SendOptions, String> {
    ctrl.walkthrough_send_options().await.map_err(map_err)
}

#[tauri::command]
pub async fn walkthrough_send_threads()
-> Result<Vec<ow_automation::actions::t3_code::Thread>, String> {
    let mut threads = ow_automation::actions::t3_code::recent_threads().await?;
    threads.truncate(8);
    Ok(threads)
}

#[tauri::command]
pub async fn send_walkthrough_to_agent(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    version: u32,
    destination: ow_automation::actions::walkthrough::Destination,
) -> Result<String, String> {
    ctrl.send_walkthrough_to_agent(id, version, destination)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn open_walkthrough_document(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    version: u32,
    action: WalkthroughDocumentAction,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let file = ctrl
            .walkthrough_document_path(&id, version, action)
            .map_err(map_err)?;
        match action {
            WalkthroughDocumentAction::Reveal => crate::logging::reveal(&file),
            WalkthroughDocumentAction::OpenPdf
            | WalkthroughDocumentAction::OpenWord
            | WalkthroughDocumentAction::OpenMarkdown => ow_platform::launch::open_document(&file),
        }
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn copy_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    format: ow_core::WalkthroughCopyFormat,
    version: Option<u32>,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.copy_walkthrough(&id, format, version).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

// ---------------------------------------------------------------------------
// Upload File Transcription Queue
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn list_upload_jobs(ctrl: State<'_, Arc<AppController>>) -> Vec<UiUploadJob> {
    ctrl.list_upload_jobs()
}

#[tauri::command]
pub fn list_uploads(ctrl: State<'_, Arc<AppController>>) -> Vec<UiUploadJob> {
    ctrl.list_upload_jobs()
}

#[tauri::command]
pub async fn enqueue_upload_files(
    ctrl: State<'_, Arc<AppController>>,
    files: Vec<UiUploadFileInput>,
    model_id: String,
    options: Option<ow_engine::batch::UploadOptions>,
) -> Result<Vec<UiUploadJob>, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .enqueue_upload_batch(files, model_id, options.unwrap_or_default())
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("upload worker failed: {err}"))?
}

#[tauri::command]
pub async fn enqueue_upload(
    ctrl: State<'_, Arc<AppController>>,
    files: Vec<UiUploadFileInput>,
    model_id: String,
) -> Result<Vec<UiUploadJob>, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .enqueue_upload_files(files, model_id)
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("upload worker failed: {err}"))?
}

#[tauri::command]
pub fn remove_upload_job(ctrl: State<'_, Arc<AppController>>, id: String) -> bool {
    ctrl.remove_upload_job(&id)
}

// ---------------------------------------------------------------------------
// Backup, Restore, Updates, Remote Engine & Diagnostics
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn get_backup_status(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<crate::controller::UiBackupStatus, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.backup_status().map_err(map_err)).await?
}

#[tauri::command]
pub async fn set_backup_schedule(
    ctrl: State<'_, Arc<AppController>>,
    frequency: ow_db::BackupFrequency,
    retention_count: usize,
    destination: String,
) -> Result<crate::controller::UiBackupStatus, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .set_backup_schedule(frequency, retention_count, destination.trim().into())
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("backup worker failed: {err}"))?
}

#[tauri::command]
pub async fn save_backup_archive(
    ctrl: State<'_, Arc<AppController>>,
    include_recordings: bool,
) -> Result<Option<BackupArchiveInfo>, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .save_backup_archive(include_recordings)
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("backup worker failed: {err}"))?
}

#[tauri::command]
pub async fn create_backup(
    ctrl: State<'_, Arc<AppController>>,
    destination: Option<String>,
    include_recordings: Option<bool>,
    include_audio: Option<bool>,
) -> Result<BackupArchiveInfo, String> {
    let controller = Arc::clone(ctrl.inner());
    let dest = destination
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let include = include_recordings.or(include_audio).unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .create_backup_info(dest, include)
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("backup worker failed: {err}"))?
}

#[tauri::command]
pub async fn inspect_backup(
    ctrl: State<'_, Arc<AppController>>,
    path: String,
) -> Result<BackupArchiveInfo, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ctrl.inspect_backup_info(std::path::Path::new(&path))
            .map_err(map_err)
    })
    .await?
}

#[tauri::command]
pub async fn stage_restore(
    ctrl: State<'_, Arc<AppController>>,
    path: String,
) -> Result<RestoreStageOutcome, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ctrl.stage_restore(std::path::Path::new(&path))
            .map_err(map_err)
    })
    .await?
}

#[tauri::command]
pub async fn stage_backup_restore(
    ctrl: State<'_, Arc<AppController>>,
    path: String,
) -> Result<StageBackupRestoreResponse, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ctrl.stage_backup_restore(std::path::Path::new(&path))
            .map_err(map_err)
    })
    .await?
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ImportPreview {
    history_entries: u64,
    suggested_folders: ow_db::import::ImportFolders,
}

#[tauri::command]
pub async fn inspect_openwhisper_import(source_path: String) -> Result<ImportPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = ow_db::inspect_import_source(source_path, ow_core::AppIdentity::openwhisper())
            .ok_or_else(|| "Choose a folder containing OpenWhisper data.".to_owned())?;
        Ok(ImportPreview {
            history_entries: source.history_entries,
            suggested_folders: source.suggested_folders,
        })
    })
    .await
    .map_err(|err| format!("import inspection failed: {err}"))?
}

#[tauri::command]
pub async fn import_openwhisper_data(
    ctrl: State<'_, Arc<AppController>>,
    source_path: String,
    folders: Option<ow_db::import::ImportFolders>,
) -> Result<ImportOpenWhisperDataResponse, String> {
    let controller = Arc::clone(ctrl.inner());
    let src = PathBuf::from(source_path);
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .import_openwhisper_data(&src, folders.unwrap_or_default())
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("import worker failed: {err}"))?
}

#[tauri::command]
pub async fn check_for_updates(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<UpdateCheckOutcome, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || controller.check_for_updates().map_err(map_err))
        .await
        .map_err(|err| format!("update check worker failed: {err}"))?
}

#[tauri::command]
pub fn get_remote_status(ctrl: State<'_, Arc<AppController>>) -> RemoteStatusSummary {
    ctrl.get_remote_status()
}

#[tauri::command]
pub async fn open_tailscale_download() -> Result<(), String> {
    blocking(move || ow_platform::launch::open_action_link("https://tailscale.com/download"))
        .await?
}

#[tauri::command]
pub async fn open_full_edition_download() -> Result<(), String> {
    blocking(move || {
        ow_platform::launch::open_action_link("https://github.com/Knuckles92/OpenWhisper/releases")
    })
    .await?
}

#[tauri::command]
pub async fn get_remote_tailnet_status(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<crate::phase8_dtos::RemoteTailnetStatus, String> {
    let status = ctrl.servers().tailnet.status(false).await;
    Ok(crate::phase8_dtos::RemoteTailnetStatus {
        state: status.state.clone(),
        name: status.self_name.clone(),
        address: status.address().map(str::to_owned),
        owner: status.pairing_owner().map(str::to_owned),
    })
}

#[tauri::command]
pub async fn scan_remote_hosts(
    ctrl: State<'_, Arc<AppController>>,
    sweep: Option<bool>,
) -> Result<Vec<UiRemoteDiscoveredHost>, String> {
    Ok(ctrl.scan_remote_hosts(sweep.unwrap_or(false)).await)
}

#[tauri::command]
pub fn get_call_card(ctrl: State<'_, Arc<AppController>>) -> Option<CallCard> {
    ctrl.call_card()
}

#[tauri::command]
pub fn answer_call_card(ctrl: State<'_, Arc<AppController>>, action: String) -> Result<(), String> {
    ctrl.answer_call_card(&action).map_err(map_err)
}

#[tauri::command]
pub fn list_call_apps(ctrl: State<'_, Arc<AppController>>) -> Vec<CallAppRule> {
    ctrl.list_call_apps()
}

#[tauri::command]
pub fn set_call_app_rule(
    ctrl: State<'_, Arc<AppController>>,
    key: String,
    policy: String,
) -> Result<Vec<CallAppRule>, String> {
    ctrl.set_call_app_rule(&key, &policy).map_err(map_err)
}

#[tauri::command]
pub async fn get_save_folders(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<SaveFoldersState, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.describe_save_folders())
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn set_save_folder(
    ctrl: State<'_, Arc<AppController>>,
    kind: String,
    path: String,
    move_existing: bool,
) -> Result<SaveFoldersState, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.set_save_folder(&kind, &path, move_existing)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn pick_folder(ctrl: State<'_, Arc<AppController>>) -> Result<Option<String>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.pick_folder().map_err(map_err))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn read_logs(
    ctrl: State<'_, Arc<AppController>>,
    filter: LogFilter,
) -> Result<LogPage, String> {
    let path = crate::logging::log_file(ctrl.paths());
    tauri::async_runtime::spawn_blocking(move || ow_platform::logs::read_logs(&path, &filter))
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn play_meeting_audio(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.play_meeting_audio(&id).map_err(map_err))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn open_meeting_folder(
    ctrl: State<'_, Arc<AppController>>,
    id: Option<String>,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        let folder = if let Some(id) = id {
            ctrl.meeting_audio_folder(&id).map_err(map_err)?
        } else {
            let path = ctrl.save_folders().meetings;
            std::fs::create_dir_all(&path).map_err(|err| err.to_string())?;
            path
        };
        crate::logging::open_folder(&folder)
    })
    .await?
}

#[tauri::command]
pub async fn open_logs_folder(ctrl: State<'_, Arc<AppController>>) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || crate::logging::reveal(&crate::logging::log_file(ctrl.paths()))).await?
}

#[tauri::command]
pub async fn get_diagnostics(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<DiagnosticsSummary, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.get_diagnostics()).await
}

// ---------------------------------------------------------------------------
// Main Window Chrome & Layout Controls + Secondary Windows
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn window_minimize(app: AppHandle) -> Result<(), String> {
    minimize_main_window(&app)
}

#[tauri::command]
pub fn window_toggle_maximize(app: AppHandle) -> Result<bool, String> {
    toggle_maximize_main_window(&app)
}

#[tauri::command]
pub fn window_is_maximized(app: AppHandle) -> Result<bool, String> {
    is_main_window_maximized(&app)
}

#[tauri::command]
pub async fn window_close(app: AppHandle, force: Option<bool>) -> Result<(), String> {
    close_main_window(&app, force.unwrap_or(false)).await
}

#[tauri::command]
pub async fn mac_access(
    app: AppHandle,
    window: tauri::WebviewWindow,
    action: ow_platform::mac_access::AccessAction,
) -> Result<ow_platform::mac_access::AccessStatus, String> {
    if window.label() != crate::windows::MAIN_WINDOW_LABEL {
        return Err("Open Accessibility setup in the main window.".into());
    }
    #[cfg(target_os = "macos")]
    if matches!(
        action,
        ow_platform::mac_access::AccessAction::OpenScreenRecording
    ) {
        // Only this explicit button may register a new system permission
        // request. A probe or opening the Meeting tab must never prompt.
        let (done, wait) = tokio::sync::oneshot::channel();
        app.run_on_main_thread(move || {
            let _ = done.send(ow_audio::request_screen_audio_permission());
        })
        .map_err(|err| err.to_string())?;
        let _ = wait.await;
    }
    let identifier = app.config().identifier.clone();
    tauri::async_runtime::spawn_blocking(move || {
        ow_platform::mac_access::perform(action, &identifier)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub fn sync_tray(app: tauri::AppHandle, host: bool, version: Option<String>) -> Result<(), String> {
    crate::tray::sync_tray(&app, host, version.as_deref()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn mac_access_trusted() -> bool {
    ow_platform::mac_access::trusted()
}

#[tauri::command]
pub fn updated_app_needs_restart(
    ctrl: State<'_, Arc<AppController>>,
    installed: State<'_, ow_platform::updater::CodeIdentityTracker>,
) -> bool {
    ctrl.core_settings_snapshot()
        .updates
        .update_restart_prompt_enabled
        && installed.changed_since_launch()
        && ctrl.busy_reasons().is_empty()
}

#[tauri::command]
pub async fn restart_updated_app(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    installed: State<'_, ow_platform::updater::CodeIdentityTracker>,
) -> Result<(), String> {
    if !installed.changed_since_launch() {
        return Err("The updated app is no longer available.".into());
    }
    if ctrl.reserve_user_quit().await? {
        crate::windows::save_window_geometry(&app, crate::windows::MAIN_WINDOW_LABEL);
        crate::windows::save_window_geometry(&app, crate::windows::SCRATCHPAD_WINDOW_LABEL);
        let _ = ctrl.shutdown();
        app.request_restart();
    }
    Ok(())
}

#[tauri::command]
pub fn window_hide_to_tray(app: AppHandle) -> Result<(), String> {
    hide_main_window_to_tray(&app)
}

#[tauri::command]
pub fn window_start_dragging(app: AppHandle) -> Result<(), String> {
    start_dragging_main_window(&app)
}

#[tauri::command]
pub fn window_set_layout_mode(
    app: AppHandle,
    mode: String,
    sidebar_open: Option<bool>,
    font_scale: Option<u16>,
) -> Result<(), String> {
    let layout_mode = MainWindowLayoutMode::parse(&mode)
        .ok_or_else(|| format!("Unknown window layout mode: `{mode}`"))?;
    if layout_mode == MainWindowLayoutMode::Host && app.state::<Arc<AppController>>().client_only()
    {
        return Err("Host Mode requires the full edition of OpenWhisper.".into());
    }
    set_main_window_layout_mode(
        &app,
        layout_mode,
        sidebar_open.unwrap_or(false),
        font_scale.unwrap_or(100),
    )
}

#[tauri::command]
pub async fn show_window(app: AppHandle, kind: String) -> Result<bool, String> {
    let window_kind = SecondaryWindowKind::parse(&kind)
        .ok_or_else(|| format!("Unknown secondary window kind: `{kind}`"))?;
    if window_kind == SecondaryWindowKind::Snap {
        app.state::<Arc<AppController>>()
            .take_screenshot()
            .map_err(map_err)?;
    } else {
        show_secondary_window(&app, window_kind)?;
    }
    Ok(true)
}

#[tauri::command]
pub fn hide_window(app: AppHandle, kind: String) -> Result<bool, String> {
    let window_kind = SecondaryWindowKind::parse(&kind)
        .ok_or_else(|| format!("Unknown secondary window kind: `{kind}`"))?;
    Ok(hide_secondary_window(&app, window_kind))
}

// ---------------------------------------------------------------------------
// Phase 7: OS Keyring API Keys (off UI thread via spawn_blocking)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_api_key_status(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<ApiKeyStatus>, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || controller.list_api_key_status())
        .await
        .map_err(|err| format!("credential worker failed: {err}"))
}

#[tauri::command]
pub async fn set_api_key(
    ctrl: State<'_, Arc<AppController>>,
    provider: String,
    api_key: String,
) -> Result<ApiKeyMutationResult, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller.set_api_key(&provider, &api_key).map_err(map_err)
    })
    .await
    .map_err(|err| format!("credential worker failed: {err}"))?
}

#[tauri::command]
pub async fn delete_api_key(
    ctrl: State<'_, Arc<AppController>>,
    provider: String,
) -> Result<ApiKeyMutationResult, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller.delete_api_key(&provider).map_err(map_err)
    })
    .await
    .map_err(|err| format!("credential worker failed: {err}"))?
}

#[tauri::command]
pub async fn list_text_endpoints(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<ow_ai::llm::endpoints::TextEndpoint>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.list_text_endpoints()).await
}

#[tauri::command]
pub async fn save_text_endpoint(
    ctrl: State<'_, Arc<AppController>>,
    edit: ow_ai::llm::endpoints::TextEndpointEdit,
) -> Result<ow_ai::llm::endpoints::TextEndpoint, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.save_text_endpoint(edit).map_err(|err| err.to_string())).await?
}

#[tauri::command]
pub async fn delete_text_endpoint(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ctrl.delete_text_endpoint(&id)
            .map_err(|err| err.to_string())
    })
    .await?
}

#[tauri::command]
pub async fn detect_local_text_servers(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    ctrl.detect_local_text_servers()
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn list_cleanup_providers(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.cleanup_providers()).await
}

#[tauri::command]
pub async fn list_cleanup_models(
    ctrl: State<'_, Arc<AppController>>,
    provider: String,
    sort: String,
) -> Result<Vec<String>, String> {
    ctrl.cleanup_models(&provider, &sort)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn fast_judge_options(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<ow_ai::judge::JudgeOptions, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.fast_judge_options()).await
}

#[tauri::command]
pub async fn verify_fast_judge(
    ctrl: State<'_, Arc<AppController>>,
    expected: ow_ai::judge::JudgeDestination,
) -> Result<ow_ai::judge::JudgeVerifyResult, String> {
    ctrl.verify_fast_judge(expected).await
}

#[tauri::command]
pub async fn verify_api_key(
    ctrl: State<'_, Arc<AppController>>,
    provider: String,
    base_url: Option<String>,
) -> Result<ApiKeyVerifyResult, String> {
    Ok(ctrl.verify_api_key(&provider, base_url).await)
}

// ---------------------------------------------------------------------------
// Phase 7: Component Management, Adoption & GPU Crash Recovery
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_components(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiComponentInfo>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.list_components()).await
}

#[tauri::command]
pub async fn download_profiles(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<ow_core::download_profiles::DownloadProfile>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.download_profiles()).await
}

#[tauri::command]
pub async fn open_download_link(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    kind: ow_core::download_profiles::LinkKind,
) -> Result<(), String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.open_download_link(&id, kind).map_err(map_err)).await?
}

#[tauri::command]
pub async fn get_speaker_setup(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<ow_platform::speaker::SpeakerSetup, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || controller.speaker_setup())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn install_speaker_model(
    ctrl: State<'_, Arc<AppController>>,
    hf_consent_accepted: bool,
) -> Result<ow_platform::speaker::SpeakerSetup, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller.install_speaker_model(hf_consent_accepted)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn download_component(
    ctrl: State<'_, Arc<AppController>>,
    component_id: String,
    hf_consent_accepted: bool,
    once_offline_model: Option<String>,
) -> DownloadComponentResult {
    ctrl.download_with_consent(
        &component_id,
        hf_consent_accepted,
        once_offline_model.as_deref(),
    )
}

#[tauri::command]
pub fn cancel_component_download(
    ctrl: State<'_, Arc<AppController>>,
    component_id: String,
) -> bool {
    ctrl.cancel_component_download(&component_id)
}

#[tauri::command]
pub async fn remove_component(
    ctrl: State<'_, Arc<AppController>>,
    component_id: String,
) -> Result<RemoveComponentResult, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.remove_component(&component_id)).await
}

#[tauri::command]
pub async fn adopt_existing_models(
    ctrl: State<'_, Arc<AppController>>,
    source_dir: Option<String>,
) -> Result<AdoptModelsResult, String> {
    let controller = Arc::clone(ctrl.inner());
    let src = source_dir.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || controller.adopt_existing_models(&src))
        .await
        .map_err(|err| format!("model adoption worker failed: {err}"))
}

#[tauri::command]
pub fn dismiss_gpu_crash_offer(
    ctrl: State<'_, Arc<AppController>>,
    switch_to_cpu: bool,
) -> Result<DismissGpuCrashOfferResult, String> {
    ctrl.dismiss_gpu_crash_offer(switch_to_cpu).map_err(map_err)
}

// ---------------------------------------------------------------------------
// Phase 7: Real WAV Audio Playback
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn audio_playback_play(
    ctrl: State<'_, Arc<AppController>>,
    path: String,
    start_ms: Option<u64>,
) -> Result<AudioPlaybackPlayResult, String> {
    ctrl.audio_playback_play(&path, start_ms.unwrap_or(0))
        .map_err(map_err)
}

#[tauri::command]
pub fn audio_playback_pause(ctrl: State<'_, Arc<AppController>>) -> AudioPlaybackPauseResult {
    ctrl.audio_playback_pause()
}

#[tauri::command]
pub fn audio_playback_seek(
    ctrl: State<'_, Arc<AppController>>,
    position_ms: u64,
) -> Result<AudioPlaybackSeekResult, String> {
    ctrl.audio_playback_seek(position_ms).map_err(map_err)
}

#[tauri::command]
pub fn audio_playback_stop(ctrl: State<'_, Arc<AppController>>) -> AudioPlaybackStopResult {
    ctrl.audio_playback_stop()
}

#[tauri::command]
pub fn audio_playback_state(ctrl: State<'_, Arc<AppController>>) -> AudioPlaybackState {
    ctrl.audio_playback_state()
}

// ---------------------------------------------------------------------------
// Phase 7: Ephemeral Desktop Consent
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn respond_consent(
    ctrl: State<'_, Arc<AppController>>,
    request_id: String,
    approved: bool,
    retry_audio: Option<bool>,
) -> RespondConsentResult {
    if retry_audio == Some(true) {
        return RespondConsentResult {
            ok: !approved && ctrl.desktop_consent_gate().retry_audio(&request_id),
        };
    }
    ctrl.respond_consent(&request_id, approved)
}

// ---------------------------------------------------------------------------
// Phase 7: Background Servers & Embedded Meeting Dashboard
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_server_statuses(ctrl: State<'_, Arc<AppController>>) -> ServerStatuses {
    ctrl.get_server_statuses()
}

#[tauri::command]
pub fn mcp_connections(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<ow_automation::mcp::setup::McpConnections, String> {
    ctrl.mcp_connections()
}

#[tauri::command]
pub async fn clear_mcp_subscriptions(ctrl: State<'_, Arc<AppController>>) -> Result<usize, String> {
    let controller = Arc::clone(&ctrl);
    tauri::async_runtime::spawn_blocking(move || controller.clear_mcp_subscriptions())
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn preview_mcp_setup(
    ctrl: State<'_, Arc<AppController>>,
    kind: ow_automation::mcp::setup::McpSetupKind,
) -> String {
    let local = ctrl
        .servers()
        .meeting_agent_access(&ctrl.core_settings_snapshot());
    kind.preview(&local.url, &ow_remote::wire::local_hostname())
}

#[tauri::command]
pub async fn copy_mcp_setup(
    ctrl: State<'_, Arc<AppController>>,
    kind: ow_automation::mcp::setup::McpSetupKind,
    expected_url: String,
) -> Result<(), String> {
    ctrl.copy_mcp_setup(kind, &expected_url)
}

#[tauri::command]
pub fn get_meeting_agent_access(
    ctrl: State<'_, Arc<AppController>>,
) -> ow_automation::mcp::setup::MeetingAgentAccess {
    ctrl.servers()
        .meeting_agent_access(&ctrl.core_settings_snapshot())
}

#[tauri::command]
pub async fn configure_meeting_agent(
    ctrl: State<'_, Arc<AppController>>,
    action: ow_automation::mcp::setup::MeetingAgentAction,
) -> Result<ow_automation::mcp::setup::MeetingAgentAccess, String> {
    ctrl.inner().configure_meeting_agent(action).await
}

#[tauri::command]
pub async fn set_server_enabled(
    ctrl: State<'_, Arc<AppController>>,
    server: String,
    enabled: bool,
) -> Result<SetServerEnabledResult, String> {
    ctrl.inner()
        .set_server_enabled(&server, enabled)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn open_meeting_dashboard(
    ctrl: State<'_, Arc<AppController>>,
    meeting_id: String,
    launch_browser: Option<bool>,
) -> Result<MeetingDashboardLinks, String> {
    use ow_automation::actions::runtime::LinkOpener;

    let links = ctrl
        .inner()
        .open_meeting_dashboard(&meeting_id)
        .await
        .map_err(map_err)?;
    if launch_browser.unwrap_or(false) {
        crate::adapters::OsLinkOpener.open_url(&links.host_url)?;
    }
    Ok(links)
}

// ---------------------------------------------------------------------------
// Phase 8: Stats Breakdown, Mic Test, Hotkey Conflicts & Native File Picker
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn get_app_breakdown_stats(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiAppUsageBreakdown>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.get_app_breakdown_stats().map_err(map_err)).await?
}

#[tauri::command]
pub fn start_mic_test(
    ctrl: State<'_, Arc<AppController>>,
    device_id: Option<String>,
) -> Result<MicTestStartResult, String> {
    ctrl.start_mic_test(device_id).map_err(map_err)
}

#[tauri::command]
pub fn stop_mic_test(ctrl: State<'_, Arc<AppController>>) -> MicTestStopResult {
    ctrl.stop_mic_test()
}

#[tauri::command]
pub async fn check_record_shortcut(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Option<crate::hotkeys_runtime::RecordingShortcut>, String> {
    ctrl.hotkey_runtime()
        .check_record_shortcut(ctrl.inner())
        .await
}

#[tauri::command]
pub fn cancel_record_check(ctrl: State<'_, Arc<AppController>>) {
    ctrl.hotkey_runtime().cancel_record_check();
}

#[tauri::command]
pub fn set_hotkey_capture(ctrl: State<'_, Arc<AppController>>, capturing: bool) {
    ctrl.hotkey_backend().set_capturing(capturing);
}

#[tauri::command]
pub fn set_binding_hotkey(
    ctrl: State<'_, Arc<AppController>>,
    kind: ow_platform::hotkeys::ConflictKind,
    id: String,
    hotkey: String,
) -> Result<(), String> {
    ctrl.set_binding_hotkey(kind, &id, &hotkey).map_err(map_err)
}

#[tauri::command]
pub fn detect_hotkey_conflicts(
    ctrl: State<'_, Arc<AppController>>,
    hotkey: String,
    binding_id: Option<String>,
) -> HotkeyConflictResult {
    ctrl.detect_hotkey_conflicts(&hotkey, binding_id.as_deref())
}

#[tauri::command]
pub async fn probe_upload_file(file_path: String) -> Result<ow_audio::media::MediaInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::adapters::probe_upload_file(std::path::Path::new(&file_path))
    })
    .await
    .map_err(|err| format!("audio probe failed: {err}"))?
}

#[tauri::command]
pub async fn pick_upload_files(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<UiUploadFileInput>, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || controller.pick_upload_files().map_err(map_err))
        .await
        .map_err(|err| format!("file picker worker failed: {err}"))?
}

// ---------------------------------------------------------------------------
// Phase 8: Automation Actions & Signed Webhooks
// ---------------------------------------------------------------------------

use ow_automation::actions::desktop::{ActionEdit, ActionLibrary};

#[tauri::command]
pub fn set_action_enabled(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    enabled: bool,
) -> Result<(), String> {
    ctrl.set_action_enabled(&id, enabled).map_err(map_err)
}

#[tauri::command]
pub async fn pick_action_program() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(crate::adapters::pick_action_program)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn voice_routing_status(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<ow_automation::actions::routing::RoutingStatus, String> {
    // Credential lookup can block while a system keychain is unlocked.
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.voice_routing_status())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn action_library(ctrl: State<'_, Arc<AppController>>) -> ActionLibrary {
    ActionLibrary::new(&ctrl.list_automation_actions())
}

#[tauri::command]
pub fn save_action_edit(
    ctrl: State<'_, Arc<AppController>>,
    edit: ActionEdit,
) -> Result<ow_automation::actions::Action, String> {
    ctrl.save_action_edit(edit).map_err(map_err)
}

#[tauri::command]
pub fn reserve_action_trial(
    ctrl: State<'_, Arc<AppController>>,
    name: String,
) -> Result<uuid::Uuid, String> {
    ctrl.action_runtime()
        .reserve_trial(&name)
        .map_err(str::to_owned)
}

#[tauri::command]
pub fn cancel_action_trial(ctrl: State<'_, Arc<AppController>>, trial_id: uuid::Uuid) {
    ctrl.action_runtime().cancel_trial(trial_id);
}

#[tauri::command]
pub async fn try_action_edit(
    ctrl: State<'_, Arc<AppController>>,
    edit: ActionEdit,
    sample_text: String,
    trial_id: Option<uuid::Uuid>,
) -> Result<TestAutomationActionResult, String> {
    ctrl.try_action_edit(edit, &sample_text, trial_id)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn action_signing_secret(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    rotate: bool,
) -> Result<String, String> {
    ctrl.action_signing_secret(&id, rotate).map_err(map_err)
}

#[tauri::command]
pub fn list_automation_actions(ctrl: State<'_, Arc<AppController>>) -> Vec<AutomationActionItem> {
    ctrl.list_automation_actions()
}

#[tauri::command]
pub fn upsert_automation_action(
    ctrl: State<'_, Arc<AppController>>,
    item: AutomationActionInput,
) -> Result<AutomationActionItem, String> {
    ctrl.upsert_automation_action(item).map_err(map_err)
}

#[tauri::command]
pub fn delete_automation_action(ctrl: State<'_, Arc<AppController>>, id: String) -> bool {
    ctrl.delete_automation_action(&id)
}

#[tauri::command]
pub async fn test_automation_action(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    sample_text: String,
) -> Result<TestAutomationActionResult, String> {
    ctrl.test_automation_action(&id, &sample_text)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub fn get_plugins(ctrl: State<'_, Arc<AppController>>) -> PluginsState {
    ctrl.plugins_state()
}

#[tauri::command]
pub async fn add_plugin(
    ctrl: State<'_, Arc<AppController>>,
    source: String,
) -> Result<PluginsState, String> {
    ctrl.add_plugin(&source).await.map_err(map_err)
}

#[tauri::command]
pub async fn add_plugin_from_github(
    ctrl: State<'_, Arc<AppController>>,
    url: String,
) -> Result<PluginsState, String> {
    ctrl.add_plugin_from_github(&url).await.map_err(map_err)
}

#[tauri::command]
pub fn change_plugin(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    digest: String,
    change: PluginChange,
) -> Result<PluginsState, String> {
    ctrl.change_plugin(&id, &digest, change).map_err(map_err)
}

#[tauri::command]
pub fn disable_plugins(ctrl: State<'_, Arc<AppController>>) -> Result<PluginsState, String> {
    ctrl.disable_plugins().map_err(map_err)
}

#[tauri::command]
pub async fn test_meeting_connection(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<String, String> {
    ctrl.inner().test_meeting_connection().await
}

#[tauri::command]
pub async fn remote_engine_request(
    ctrl: State<'_, Arc<AppController>>,
    request: ow_remote::controls::ControlRequest,
) -> Result<Option<ow_remote::controls::EngineControls>, String> {
    ctrl.remote_engine_request(request).await.map_err(map_err)
}

#[tauri::command]
pub async fn remote_model_request(
    ctrl: State<'_, Arc<AppController>>,
    request: ow_remote::models::ModelRequest,
) -> Result<Option<ow_remote::models::ModelCatalog>, String> {
    ctrl.remote_model_request(request).await.map_err(map_err)
}

#[tauri::command]
pub async fn get_remote_jobs(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<crate::remote_ai::RemoteJobsInfo, String> {
    Ok(ctrl.get_remote_jobs().await)
}

#[tauri::command]
pub async fn move_remote_routes(
    ctrl: State<'_, Arc<AppController>>,
    change: ow_core::host_jobs::RouteChange,
) -> Result<crate::remote_ai::RemoteJobsInfo, String> {
    ctrl.move_remote_routes(change).await.map_err(map_err)
}

#[tauri::command]
pub fn cancel_remote_pair_code(ctrl: State<'_, Arc<AppController>>) -> RemoteStatusSummary {
    ctrl.cancel_remote_pair_code()
}

#[tauri::command]
pub fn rename_remote_computer(
    ctrl: State<'_, Arc<AppController>>,
    client_id: Option<String>,
    name: String,
) -> Result<RemoteStatusSummary, String> {
    ctrl.rename_remote_computer(client_id.as_deref(), &name)
        .map_err(map_err)
}

#[tauri::command]
pub async fn move_remote_job(
    ctrl: State<'_, Arc<AppController>>,
    job: ow_core::host_jobs::HostJob,
    to_host: bool,
    fingerprint: String,
) -> Result<crate::remote_ai::RemoteJobsInfo, String> {
    ctrl.move_remote_job(job, to_host, fingerprint)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn get_usage(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<ow_db::usage::UsageSummary, String> {
    ctrl.get_usage().map_err(map_err)
}

#[tauri::command]
pub async fn reset_usage(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<ow_db::usage::UsageSummary, String> {
    ctrl.reset_usage().map_err(map_err)
}

#[tauri::command]
pub async fn get_host_stats(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<crate::controller_host::HostStatsInfo, String> {
    ctrl.get_host_stats().map_err(map_err)
}

#[tauri::command]
pub async fn get_host_telemetry(
    ctrl: State<'_, Arc<AppController>>,
    include_storage: bool,
) -> Result<crate::controller_host::HostTelemetry, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tokio::task::spawn_blocking(move || ctrl.get_host_telemetry(include_storage))
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn reset_host_stats(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<crate::controller_host::HostStatsInfo, String> {
    ctrl.reset_host_stats().map_err(map_err)
}

#[tauri::command]
pub async fn get_paired_host_stats(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<ow_db::host_stats::HostStatsSummary, String> {
    ctrl.get_paired_host_stats().await.map_err(map_err)
}

#[tauri::command]
pub async fn open_remote_invite(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<crate::controller_host::RemoteInviteInfo, String> {
    ctrl.open_remote_invite().await.map_err(map_err)
}

#[tauri::command]
pub async fn get_remote_invite(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Option<crate::controller_host::RemoteInviteInfo>, String> {
    Ok(ctrl.get_remote_invite())
}

#[tauri::command]
pub async fn close_remote_invite(ctrl: State<'_, Arc<AppController>>) -> Result<(), String> {
    ctrl.close_remote_invite();
    Ok(())
}

#[tauri::command]
pub fn read_remote_invite(
    ctrl: State<'_, Arc<AppController>>,
    text: String,
) -> Result<crate::controller_host::RemoteInvitePreview, String> {
    ctrl.read_remote_invite(&text).map_err(map_err)
}

#[tauri::command]
pub async fn accept_remote_invite(
    ctrl: State<'_, Arc<AppController>>,
    text: String,
    replace: bool,
) -> Result<RemoteStatusSummary, String> {
    ctrl.accept_remote_invite(&text, replace)
        .await
        .map_err(map_err)
}

/// Retrieve one waiting invite, including links received before React mounted.
#[tauri::command]
pub fn take_startup_invite(
    window: tauri::WebviewWindow,
    inbox: State<'_, ow_remote::invite::InviteInbox>,
) -> Option<String> {
    if window.label() != crate::windows::MAIN_WINDOW_LABEL {
        return None;
    }
    inbox.take().map(|invite| invite.link())
}

#[tauri::command]
pub async fn get_host_storage(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<HostStorage>, String> {
    let ctrl = Arc::clone(&ctrl);
    tokio::task::spawn_blocking(move || ctrl.host_storage())
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn get_host_folders(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<HostFolderState, String> {
    let ctrl = Arc::clone(&ctrl);
    tokio::task::spawn_blocking(move || ctrl.host_folders())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn open_host_folder(
    ctrl: State<'_, Arc<AppController>>,
    path: String,
) -> Result<(), String> {
    if ctrl.client_only() {
        return Err("Host storage is unavailable in the client edition.".into());
    }
    let ctrl = Arc::clone(&ctrl);
    tokio::task::spawn_blocking(move || {
        let folder = ctrl
            .host_folders()
            .folder_to_open(&path)
            .map_err(|err| err.to_string())?;
        crate::logging::open_folder(&folder)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn clean_host_temporary_files(
    ctrl: State<'_, Arc<AppController>>,
    confirmed: bool,
) -> Result<ow_remote::records::RecordKindSummary, String> {
    if ctrl.client_only() || !confirmed {
        return Err("Confirm cleanup on the host first.".into());
    }
    let store = Arc::clone(ctrl.remote_host_record_store());
    tokio::task::spawn_blocking(move || store.clean_temporary())
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn recover_host_records(
    ctrl: State<'_, Arc<AppController>>,
    owner_id: String,
    device_id: String,
) -> Result<HostFolderState, String> {
    let ctrl = Arc::clone(&ctrl);
    tokio::task::spawn_blocking(move || ctrl.recover_host_records(&owner_id, &device_id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(map_err)
}

#[tauri::command]
pub async fn set_host_folder(
    ctrl: State<'_, Arc<AppController>>,
    change: HostFolderChange,
) -> Result<HostFolderState, String> {
    let ctrl = Arc::clone(&ctrl);
    tokio::task::spawn_blocking(move || ctrl.set_host_folder(change))
        .await
        .map_err(|e| e.to_string())?
        .map_err(map_err)
}

#[tauri::command]
pub async fn delete_host_storage(
    ctrl: State<'_, Arc<AppController>>,
    device_id: String,
) -> Result<Vec<HostStorage>, String> {
    let ctrl = Arc::clone(&ctrl);
    tokio::task::spawn_blocking(move || ctrl.delete_host_storage(&device_id))
        .await
        .map_err(|err| err.to_string())?
        .map_err(map_err)
}

#[tauri::command]
pub fn get_hooks(ctrl: State<'_, Arc<AppController>>) -> HooksState {
    ctrl.hooks_state()
}

#[tauri::command]
pub fn hook_needs_https(url: String) -> bool {
    ow_automation::hooks::models::hook_needs_https(&url)
}

#[tauri::command]
pub async fn save_hook(
    ctrl: State<'_, Arc<AppController>>,
    item: HookItem,
) -> Result<HooksState, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.save_hook(item).map_err(map_err)).await?
}

#[tauri::command]
pub async fn delete_hook(
    ctrl: State<'_, Arc<AppController>>,
    kind: HookKind,
    id: String,
) -> Result<HooksState, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.delete_hook(kind, &id).map_err(map_err)).await?
}

#[tauri::command]
pub async fn test_hook(
    ctrl: State<'_, Arc<AppController>>,
    kind: HookKind,
    id: String,
) -> Result<HooksState, String> {
    ctrl.test_hook(kind, &id).await.map_err(map_err)
}

#[tauri::command]
pub async fn webhook_secret(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    make_new: bool,
) -> Result<String, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.webhook_secret(&id, make_new).map_err(map_err)).await?
}

// ---------------------------------------------------------------------------
// Phase 8: Remote Engine Pairing, Host Mode, 15-min Grants & Record Transfers
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn request_remote_pair(
    ctrl: State<'_, Arc<AppController>>,
    address: String,
    host_name: Option<String>,
    pair_code: Option<String>,
    via_tailscale: Option<bool>,
) -> Result<RemotePairChallenge, String> {
    ctrl.request_remote_pair(address, host_name, pair_code, via_tailscale)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn confirm_remote_pair(
    ctrl: State<'_, Arc<AppController>>,
    request_id: String,
    approve: bool,
) -> Result<RemoteStatusSummary, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.confirm_remote_pair(&request_id, approve)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn resolve_pairing_save(
    ctrl: State<'_, Arc<AppController>>,
    id: uuid::Uuid,
    retry: bool,
) -> Result<RemoteStatusSummary, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.resolve_pairing_save(id, retry).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn forget_remote_host(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<RemoteStatusSummary, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.forget_remote_host().map_err(map_err)).await?
}

#[tauri::command]
pub async fn set_remote_host_mode(
    ctrl: State<'_, Arc<AppController>>,
    enabled: bool,
) -> Result<RemoteStatusSummary, String> {
    ctrl.inner()
        .set_remote_host_mode(enabled)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub fn generate_remote_pair_code(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<RemotePairCodeResult, String> {
    ctrl.generate_remote_pair_code().map_err(map_err)
}

#[tauri::command]
pub fn respond_remote_pair_approval(
    ctrl: State<'_, Arc<AppController>>,
    request_id: String,
    approve: bool,
) -> Result<RemoteStatusSummary, String> {
    ctrl.respond_remote_pair_approval(&request_id, approve)
        .map_err(map_err)
}

#[tauri::command]
pub fn revoke_remote_client(
    ctrl: State<'_, Arc<AppController>>,
    client_id: String,
) -> RemoteStatusSummary {
    ctrl.revoke_remote_client(&client_id)
}

#[tauri::command]
pub fn grant_remote_session(
    ctrl: State<'_, Arc<AppController>>,
    kind: String,
    peer_id: Option<String>,
    duration_minutes: Option<u32>,
) -> Result<RemoteStatusSummary, String> {
    ctrl.grant_remote_session(&kind, peer_id, duration_minutes)
        .map_err(map_err)
}

#[tauri::command]
pub fn revoke_remote_session(
    ctrl: State<'_, Arc<AppController>>,
    kind: String,
) -> Result<RemoteStatusSummary, String> {
    ctrl.revoke_remote_session(&kind).map_err(map_err)
}

#[tauri::command]
pub async fn list_peer_history(
    ctrl: State<'_, Arc<AppController>>,
    limit: Option<usize>,
) -> Result<Vec<UiHistoryEntry>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.list_peer_history(limit).map_err(map_err)).await?
}

#[tauri::command]
pub async fn list_paired_records(
    ctrl: State<'_, Arc<AppController>>,
    kind: ow_core::host_records::HostedKind,
    query: String,
    limit: usize,
) -> Result<Option<crate::controller_paired_records::PairedRecordList>, String> {
    ctrl.list_paired_records(kind, &query, limit)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn checkout_paired_meeting(
    ctrl: State<'_, Arc<AppController>>,
    scope: String,
    id: String,
    include_audio: bool,
    include_screenshots: bool,
) -> Result<crate::controller::UiMeetingDetail, String> {
    ctrl.checkout_paired_meeting(&scope, &id, include_audio, include_screenshots)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn get_paired_meeting(
    ctrl: State<'_, Arc<AppController>>,
    scope: String,
    id: String,
) -> Result<crate::controller_paired_records::PairedMeeting, String> {
    ctrl.get_paired_meeting(&scope, &id).await.map_err(map_err)
}

#[tauri::command]
pub async fn play_paired_record(
    ctrl: State<'_, Arc<AppController>>,
    scope: String,
    kind: ow_core::host_records::HostedKind,
    id: String,
) -> Result<bool, String> {
    let audio = ctrl
        .paired_audio(&scope, kind, &id)
        .await
        .map_err(map_err)?;
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.audio_playback_play(&audio.to_string_lossy(), 0)
            .map(|state| state.playing)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn delete_paired_record(
    ctrl: State<'_, Arc<AppController>>,
    scope: String,
    kind: ow_core::host_records::HostedKind,
    id: String,
) -> Result<bool, String> {
    ctrl.delete_paired_record(&scope, kind, &id)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn transfer_remote_records(
    ctrl: State<'_, Arc<AppController>>,
    scope: String,
    record_ids: Vec<String>,
    kind: String,
    include_audio: bool,
) -> Result<TransferRemoteRecordsResult, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.transfer_remote_records_for(Some(&scope), record_ids, &kind, include_audio)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn bring_back_remote_dictations(
    ctrl: State<'_, Arc<AppController>>,
    scope: String,
) -> Result<BringBackRemoteDictationsResult, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.bring_back_remote_dictations_for(Some(&scope))
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

// ---------------------------------------------------------------------------
// Phase 8: Walkthrough Snap Capture, Markup, Lifecycle & AI Write-up
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn capture_walkthrough_shot(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    region: Option<CaptureRegionInput>,
) -> Result<UiWalkthroughDetail, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.capture_live_shot(&id, region).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn edit_walkthrough_board(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    edit: ow_walkthrough::desktop::LiveBoardEdit,
) -> Result<UiWalkthroughDetail, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.edit_walkthrough_board(&id, edit).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn save_walkthrough_shot_markup(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    shot_id: String,
    image_data_url: String,
    annotation_summary: String,
) -> Result<UiWalkthroughDetail, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.save_walkthrough_shot_markup(&id, &shot_id, image_data_url, annotation_summary)
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub fn hold_walkthrough_note(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    held: bool,
) -> Result<(), String> {
    ctrl.hold_walkthrough_note(&id, held).map_err(map_err)
}

#[tauri::command]
pub fn pause_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    paused: bool,
) -> Result<Option<UiWalkthroughDetail>, String> {
    ctrl.pause_walkthrough(&id, paused).map_err(map_err)
}

#[tauri::command]
pub async fn cancel_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.cancel_walkthrough(&id).map_err(map_err)).await?
}

#[tauri::command]
pub async fn delete_walkthrough(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.delete_walkthrough(&id).map_err(map_err)).await?
}

#[tauri::command]
pub fn walkthrough_retention(
    ctrl: State<'_, Arc<AppController>>,
) -> ow_walkthrough::library::RetentionPolicy {
    ctrl.walkthrough_retention()
}

#[tauri::command]
pub async fn set_walkthrough_retention(
    ctrl: State<'_, Arc<AppController>>,
    expected: ow_walkthrough::library::RetentionPolicy,
    days: u32,
) -> Result<ow_walkthrough::library::PruneReport, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.prune_walkthroughs(Some((&expected, days)))
            .map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn edit_walkthrough_prompt(
    ctrl: State<'_, Arc<AppController>>,
    edit: ow_walkthrough::library::PromptEdit,
) -> Result<ow_walkthrough::library::PromptState, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.edit_walkthrough_prompt(edit).map_err(map_err)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub fn walkthrough_styles(
    ctrl: State<'_, Arc<AppController>>,
) -> Vec<ow_walkthrough::library::WriteUpStyle> {
    ow_walkthrough::library::load_styles(&ctrl.core_settings_snapshot().walkthroughs)
}

#[tauri::command]
pub fn get_walkthrough_writing(
    ctrl: State<'_, Arc<AppController>>,
) -> Option<crate::controller::WalkthroughWriting> {
    ctrl.walkthrough_writing()
}

#[tauri::command]
pub fn cancel_walkthrough_writeup(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    operation: String,
) -> bool {
    ctrl.cancel_walkthrough_writeup(&id, &operation)
}

#[tauri::command]
pub async fn generate_walkthrough_writeup(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    style: String,
    custom_prompt: Option<String>,
    operation: Option<String>,
) -> Result<Option<UiWalkthroughDetail>, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .generate_walkthrough_writeup_with_operation(
                &id,
                style,
                custom_prompt,
                operation.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            )
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("walkthrough writeup worker failed: {err}"))?
}

// ---------------------------------------------------------------------------
// Phase 8: Meeting Live Controls, Edits, Export, Reports, Reruns, Q&A & Recovery
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn pause_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiMeetingDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.pause_meeting(&id).map_err(map_err)).await?
}

#[tauri::command]
pub async fn resume_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
) -> Result<Option<UiMeetingDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || ctrl.resume_meeting(&id).map_err(map_err)).await?
}

#[tauri::command]
pub async fn set_meeting_insights_enabled(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    enabled: bool,
) -> Result<SetMeetingInsightsResult, String> {
    ctrl.set_meeting_insights_enabled(&id, enabled)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn update_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    patch: MeetingUpdatePatch,
) -> Result<Option<UiMeetingDetail>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tokio::task::spawn_blocking(move || ctrl.update_meeting(&id, patch))
        .await
        .map_err(|e| e.to_string())?
        .map_err(map_err)
}

#[tauri::command]
pub async fn delete_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    recordings: Option<bool>,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ctrl.delete_meeting_with_recordings(&id, recordings.unwrap_or(false))
            .map_err(map_err)
    })
    .await?
}

#[tauri::command]
pub async fn clear_past_meetings(
    ctrl: State<'_, Arc<AppController>>,
    recordings: bool,
) -> Result<ow_meeting::recovery::ClearedMeetings, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.clear_past_meetings(recordings).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn cancel_meeting_export(jobs: State<'_, Arc<ExportJobs>>, request_id: String) {
    jobs.cancel(&request_id);
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn export_meeting_collection(
    ctrl: State<'_, Arc<AppController>>,
    jobs: State<'_, Arc<ExportJobs>>,
    ids: Vec<String>,
    format: String,
    mode: CollectionMode,
    include_transcript: bool,
    include_intelligence: bool,
    request_id: String,
    on_progress: tauri::ipc::Channel<ExportProgress>,
) -> Result<Option<CollectionResult>, String> {
    let options = CollectionOptions {
        format: ow_meeting::export::ExportFormat::parse(&format)
            .ok_or("Unsupported meeting format.")?,
        mode,
        include_transcript,
        include_intelligence,
    };
    let job = jobs.begin(request_id, ids).map_err(|e| e.to_string())?;
    let picker = Arc::clone(&ctrl.file_picker);
    let repo = Arc::clone(ctrl.meetings_repo());
    let meetings = ctrl.save_folders().meetings;
    tauri::async_runtime::spawn_blocking(move || {
        if job.canceled() {
            return Ok(None);
        }
        let destination = if let Some(extension) = options.file_extension() {
            let suggestion = meetings
                .parent()
                .unwrap_or(&meetings)
                .join(format!("openwhisper_meetings.{extension}"));
            picker.pick_export_destination(&suggestion.to_string_lossy(), extension)?
        } else {
            picker.pick_folder()?
        };
        let Some(path) = destination else {
            return Ok(None);
        };
        job.run(&repo, options, &path, |event| {
            on_progress.send(event).is_ok()
        })
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn export_past_meetings(
    ctrl: State<'_, Arc<AppController>>,
    ids: Vec<String>,
    format: String,
) -> Result<String, String> {
    let format =
        ow_meeting::export::ExportFormat::parse(&format).ok_or("Unsupported meeting format.")?;
    let repo = Arc::clone(ctrl.meetings_repo());
    let folder = ctrl.save_folders().meetings.join("exports");
    tauri::async_runtime::spawn_blocking(move || {
        ow_meeting::export::export_saved_archive(&repo, &ids, format, &folder)
            .map(|p| p.display().to_string())
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

/// Only the native picker supplies a path. Reader content cannot select a
/// destination or turn a proposed file name into a path on the host.
#[tauri::command]
pub async fn save_reader_document(
    ctrl: State<'_, Arc<AppController>>,
    title: String,
    format: ow_meeting::export::ReaderFormat,
    content: String,
) -> Result<Option<String>, String> {
    let picker = Arc::clone(&ctrl.file_picker);
    tauri::async_runtime::spawn_blocking(move || {
        let extension = format.extension();
        let suggestion = format!(
            "{}.{}",
            ow_meeting::export::sanitize_filename(&title),
            extension
        );
        let Some(path) = picker.pick_export_destination(&suggestion, extension)? else {
            return Ok(None);
        };
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        {
            return Err(format!("Choose a file ending in .{extension}."));
        }
        let bytes = match format {
            ow_meeting::export::ReaderFormat::Pdf => crate::adapters::decode_base64(&content)?,
            _ => content.into_bytes(),
        };
        ow_platform::export::save_file(&path, &bytes)?;
        Ok(Some(
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        ))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn export_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    format: String,
    output_path: Option<String>,
) -> Result<MeetingExportOutcome, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        ctrl.export_meeting(&id, &format, output_path)
            .map_err(map_err)
    })
    .await?
}

#[tauri::command]
pub async fn generate_meeting_report(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    prompt: String,
) -> Result<MeetingCustomReport, String> {
    ctrl.generate_meeting_report(&id, prompt)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn rerun_meeting_step(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    step: String,
) -> Result<RerunMeetingStepResult, String> {
    ctrl.rerun_meeting_step(&id, &step).await.map_err(map_err)
}

#[tauri::command]
pub async fn ask_meeting_question(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    question: String,
) -> Result<MeetingQuestionAnswer, String> {
    ctrl.ask_meeting_question(&id, question)
        .await
        .map_err(map_err)
}

#[tauri::command]
pub async fn list_recoverable_meetings(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<RecoverableMeeting>, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller.list_recoverable_meetings().map_err(map_err)
    })
    .await
    .map_err(|err| format!("meeting recovery scan worker failed: {err}"))?
}

#[tauri::command]
pub async fn resolve_recoverable_meeting(
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    action: String,
) -> Result<ResolveRecoverableMeetingResult, String> {
    let controller = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        controller
            .resolve_recoverable_meeting(&id, &action)
            .map_err(map_err)
    })
    .await
    .map_err(|err| format!("meeting recovery worker failed: {err}"))?
}

// ---------------------------------------------------------------------------
// Phase 8: Installed Agents & Verified Updater Download/Apply
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn meeting_agent_levels(
    ctrl: State<'_, Arc<AppController>>,
    agent_id: String,
    model: String,
) -> Result<Vec<ow_core::ReasoningEffort>, String> {
    let runner = ctrl.agent_runner();
    tauri::async_runtime::spawn_blocking(move || runner.thinking_levels(&agent_id, &model))
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn cleanup_thinking_levels(
    ctrl: State<'_, Arc<AppController>>,
    provider: String,
    model: String,
) -> Result<Vec<ow_core::ReasoningEffort>, String> {
    if ow_ai::agents::is_installed_cleanup_agent(&provider) {
        return meeting_agent_levels(ctrl, provider, model).await;
    }
    Ok(ow_ai::llm::levels_for(
        &provider,
        &model,
        &ctrl.core_settings_snapshot(),
    ))
}

#[tauri::command]
pub async fn list_installed_agents(
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Vec<InstalledAgentInfo>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || ctrl.list_installed_agents())
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub fn apply_cleanup_runner(
    ctrl: State<'_, Arc<AppController>>,
    provider: String,
    model: String,
    agent_id: Option<String>,
    consent_approved: bool,
) -> Result<ApplyCleanupRunnerResult, String> {
    ctrl.apply_cleanup_runner(provider, model, agent_id, consent_approved)
        .map_err(map_err)
}

#[tauri::command]
pub async fn update_release_page(
    ctrl: State<'_, Arc<AppController>>,
    open: bool,
) -> Result<bool, String> {
    let ctrl = Arc::clone(ctrl.inner());
    blocking(move || {
        let Some(url) = ctrl.update_release_page() else {
            return Ok(false);
        };
        if open {
            ow_platform::launch::open_action_link(&url)?;
        }
        Ok(true)
    })
    .await?
}

#[tauri::command]
pub fn cancel_app_update(ctrl: State<'_, Arc<AppController>>, transaction_id: String) -> bool {
    ctrl.cancel_app_update(&transaction_id)
}

#[tauri::command]
pub fn app_update_progress(
    ctrl: State<'_, Arc<AppController>>,
) -> Option<ow_platform::updater::delivery::UpdateProgress> {
    ctrl.app_update_progress()
}

#[tauri::command]
pub fn download_and_apply_update(
    ctrl: State<'_, Arc<AppController>>,
    download_url: String,
    expected_sha256: String,
    target_version: String,
) -> DownloadAndApplyUpdateResult {
    ctrl.download_and_apply_update(download_url, expected_sha256, target_version)
}

#[cfg(test)]
mod tests {
    use super::WalkthroughPanel;

    /// Commands that run on the main thread on purpose: they move a window, answer from memory, or
    /// make a small change whose order matters because the UI does not wait for the previous one.
    const MAIN_THREAD_COMMANDS: &str = "
        overlay_painted resize_overlay get_desktop_state get_app_info get_settings
        get_core_settings patch_core_settings list_cleanup_profiles save_cleanup_profile
        delete_cleanup_profile list_transforms save_transform delete_transform
        select_cleanup_profile get_dictation_state recording_profile copy_last_raw_dictation
        get_runtime_status update_history_entry retitle_history_entry
        upsert_dictionary_entry upsert_dictionary set_dictionary_starred
        delete_dictionary_entry delete_dictionary upsert_snippet_entry upsert_snippet
        delete_snippet_entry delete_snippet upsert_app_style delete_app_style
        upsert_cleanup_rule delete_cleanup_rule recording_meeting_id open_meeting_setup
        get_walkthrough_ready resize_walkthrough_ready dismiss_walkthrough_ready
        list_upload_jobs list_uploads remove_upload_job get_remote_status get_call_card
        answer_call_card list_call_apps set_call_app_rule window_minimize
        window_toggle_maximize window_is_maximized window_hide_to_tray
        window_start_dragging window_set_layout_mode hide_window download_component
        dismiss_gpu_crash_offer audio_playback_play audio_playback_pause audio_playback_seek
        audio_playback_stop audio_playback_state respond_consent get_server_statuses
        preview_mcp_setup get_meeting_agent_access start_mic_test stop_mic_test
        cancel_record_check set_hotkey_capture set_binding_hotkey detect_hotkey_conflicts
        set_action_enabled action_library save_action_edit reserve_action_trial
        cancel_action_trial list_automation_actions upsert_automation_action
        delete_automation_action get_plugins change_plugin disable_plugins
        cancel_remote_pair_code rename_remote_computer read_remote_invite
        take_startup_invite get_hooks generate_remote_pair_code respond_remote_pair_approval
        revoke_remote_client grant_remote_session revoke_remote_session
        hold_walkthrough_note pause_walkthrough walkthrough_retention walkthrough_styles
        get_walkthrough_writing cancel_walkthrough_writeup meeting_agent_levels
        apply_cleanup_runner download_and_apply_update cancel_hub_speech_download
        dismiss_speech_models stop_cleanup_rule get_mode_recordings skip_meeting_finalization
        set_walkthrough_review_dirty sync_tray mac_access_trusted updated_app_needs_restart
        cancel_component_download mcp_connections hook_needs_https cancel_meeting_export
        cancel_app_update app_update_progress
    ";

    #[test]
    fn slow_commands_stay_off_the_main_thread() {
        let source = include_str!("ipc.rs").replace("\r\n", "\n");
        let found: Vec<&str> = source
            .split("#[tauri::command]\npub fn ")
            .skip(1)
            .filter_map(|rest| rest.split('(').next())
            .filter(|name| !name.contains('"'))
            .collect();
        let listed: Vec<&str> = MAIN_THREAD_COMMANDS.split_whitespace().collect();
        let added: Vec<_> = found.iter().filter(|n| !listed.contains(n)).collect();
        let stale: Vec<_> = listed.iter().filter(|n| !found.contains(n)).collect();
        assert!(
            added.is_empty(),
            "Make these commands async and use `blocking`, or list them: {added:?}"
        );
        assert!(stale.is_empty(), "No longer on the main thread: {stale:?}");
    }

    #[test]
    fn writing_retains_the_correct_panel_until_delivery() {
        let mut panel = WalkthroughPanel {
            active: Some("first".into()),
            restore_main: true,
            ..Default::default()
        };
        assert_eq!(panel.writing_changed(Some("unrelated")), None);
        assert_eq!(panel.writing_changed(None), None);
        assert_eq!(panel.writing_changed(Some("first")), None);
        assert_eq!(panel.finish("first"), None);
        // Stopping and publication can both precede the terminal update.
        assert_eq!(panel.writing_changed(Some("first")), None);
        assert_eq!(panel.finish("first"), None);
        let id = panel.writing_changed(None).unwrap();
        assert_eq!(panel.finish(&id), Some(true));
        assert_eq!(panel.writing_changed(None), None);
        panel.active = Some("second".into());
        assert_eq!(panel.finish(&id), None);
        assert_eq!(panel.finish("second"), Some(false));
    }

    #[test]
    fn walkthrough_only_restores_a_window_it_hid_even_after_a_settings_change() {
        for (minimize, visible, minimized, expected) in [
            (true, true, false, true),
            (false, true, false, false),
            (true, false, false, false),
            (true, true, true, false),
        ] {
            let mut panel = WalkthroughPanel {
                active: Some("current".into()),
                writing: None,
                restore_main: WalkthroughPanel::should_hide(minimize, visible, minimized),
            };
            assert_eq!(panel.finish("another"), None);
            assert_eq!(panel.finish("current"), Some(expected));
            assert_eq!(panel.finish("current"), None);
            assert!(!panel.restore_main);
        }
    }
}
