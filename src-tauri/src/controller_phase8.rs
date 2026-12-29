//! Phase 8 `AppController` extensions:
//! - Stats app breakdown (`StatsRepository::app_breakdown`)
//! - Live microphone level test (`start_mic_test` / `stop_mic_test`)
//! - Hotkey conflict detection (`ow_platform::hotkeys::detect_conflict`)
//! - Native file picker & FFmpeg non-WAV upload decoding
//! - Automation Actions & Signed Webhooks persistence + confirmed/private-bus tests
//! - Remote Engine pairing (SAS/code/Tailscale), host approvals, 15-min history/MCP grants & transfers
//! - Walkthrough disk persistence, real Snap screen capture, PNG markup & versioned AI write-ups
//! - Meeting live controls, export, custom reports, re-run / desktop-only OpenAI speaker pass, Q&A & recovery
//! - Installed agent discovery & staged consent apply (`a13-cleanup-agent-apply-and-consent`)
//! - Verified update archive download & transactional helper apply

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::Utc;
use ow_ai::error::CancelToken as AiCancelToken;
use ow_ai::judge::FastJudge;
use ow_audio::dsp::analyze_loudness_f32;
use ow_audio::{DeviceKind, StreamConfig, TARGET_SAMPLE_RATE_HZ};
use ow_automation::actions::desktop::{ActionEdit, desktop_actions, edit_saved_action};
use ow_automation::actions::runtime::{ActionExecutionContext, ActionRun, BackgroundAction};
use ow_automation::actions::{Action, ActionKind, ActionShaping};
use ow_core::host_jobs::REMOTE_HOST;
use ow_core::{AppIdentity, AppSettings, JobId, JobSource};
use ow_db::backup::GateActivity;
use ow_db::{
    HistoryFilter, Meeting as StoredMeeting, MeetingFilter, NewHistoryEntry, StatRecordInput,
    StatsFilter, UpsertSpeaker,
};
use ow_engine::backend::TranscribeOptions;
use ow_engine::scheduler::{SpeechJob, SpeechLane};
use ow_meeting::agent::tools::ReadSourceProvider;
use ow_meeting::consent::{
    ConsentDecision, ConsentDestination, ConsentPurpose, InsightsConsentRequest,
};
use ow_meeting::diarize::{
    OpenAiSpeakerUploader, ReqwestOpenAiSpeakerUploader, confirm_desktop_openai_speaker_pass,
    run_explicit_openai_speaker_pass,
};
use ow_meeting::engine::AgentCoreFactory;
use ow_meeting::export::{
    ExportFormat as MeetingExportFmt, export_bulk_zip, export_meeting, sanitize_filename,
};
use ow_meeting::intel::knowledge::{CombinedReadSources, KnowledgeFolderIndex};
use ow_meeting::intel::recall::MeetingRecallService;
use ow_meeting::intel::reports::{CustomReportRunner, MAX_REPORT_REQUEST_CHARS};
use ow_meeting::recovery::{
    delete_local_meeting, finalize_recovered_meeting, scan_profile_meetings,
};
use ow_meeting::state::{MeetingState, MeetingStateStore, StoredSegment};
use ow_meeting::web::routes::RerunCoreFactory;
use ow_platform::capture::CaptureRect;
use ow_platform::components::{HttpTransfer, ReqwestHttpTransfer, sha256_file_cancelable};
use ow_platform::hotkeys::{
    ConflictBinding, ConflictKind, Vocabulary, detect_conflict, normalize_hotkey, parse_hotkey,
};
use ow_platform::updater::{
    DEFAULT_APP_ID, JournalContext, parse_strict_version, prepare_transaction,
};
use ow_remote::ai_client::RemoteWriteUp;
use ow_remote::client::{RemoteClient, RemoteConnection};
use ow_remote::discovery::is_tailscale_address;
use ow_remote::history::{
    PEER_HISTORY_MAX_DICTATIONS, PeerHistoryDictation, PeerHistoryMeetingMeta, PeerHistorySource,
};
use ow_remote::pairing::{ClientPairing, clean_pairing_code, profile_credential, saved_address};
use ow_remote::wire::{
    DEFAULT_PORT as REMOTE_DEFAULT_PORT, format_address, format_sas, parse_address,
};
use ow_walkthrough::library as wt_library;
use ow_walkthrough::snap::RgbaImage;
use ow_walkthrough::storage as wt_storage;
use ow_walkthrough::write_up::{parse_document_text, publish_write_up};
use serde_json::{Value, json};
use tracing::{info, warn};
use uuid::Uuid;

use crate::adapters::{decode_base64, discover_installed_agents_list, encode_base64};
use crate::bootstrap::save_settings_atomic;
use crate::controller::{
    AppController, ControllerError, ControllerResult, StoredWalkthrough, UiHistoryEntry,
    UiMeetingDetail, UiUploadFileInput, UiWalkthroughDetail, UiWalkthroughShot,
    WalkthroughExportOutcome, build_local_fast_judge_from, cleanup_is_an_agent, run_future_sync,
};
use crate::phase8_dtos::{
    ApplyCleanupRunnerResult, AutomationActionInput, AutomationActionItem,
    BringBackRemoteDictationsResult, CaptureRegionInput, DownloadAndApplyUpdateResult,
    HotkeyConflictItem, HotkeyConflictResult, InstalledAgentInfo, MeetingCustomReport,
    MeetingExportOutcome, MeetingQuestionAnswer, MeetingUpdatePatch, MicTestStartResult,
    MicTestStopResult, RecoverableMeeting, RemoteMcpGrant, RemotePairChallenge,
    RemotePairCodeResult, RemoteSessionGrant, RemoteStatusSummary, RerunMeetingStepResult,
    ResolveRecoverableMeetingResult, SetMeetingInsightsResult, TestAutomationActionResult,
    TransferRemoteRecordsResult, UiAppUsageBreakdown, UiWalkthroughWriteupVersion,
};

fn writeup_error(error: ow_remote::RemoteError) -> ControllerError {
    match error {
        ow_remote::RemoteError::Request {
            code: Some(code), ..
        } if code == "canceled" => ControllerError::Busy("canceled".into()),
        error => ControllerError::Busy(error.to_string()),
    }
}

/// Bundled intelligence dependencies wired into `ow_meeting::web::routes::DashboardState`.
pub struct DashboardIntelligenceWiring {
    pub insights_destination: Option<ConsentDestination>,
    pub fast_judge: Option<Arc<dyn FastJudge>>,
    pub report_runner: Option<Arc<CustomReportRunner>>,
    pub rerun_core_factory: Option<RerunCoreFactory>,
    pub read_sources: Option<Arc<dyn ReadSourceProvider>>,
}

const RESERVED_SYSTEM_SHORTCUTS: &[&str] = &[
    "ctrl+c",
    "ctrl+v",
    "ctrl+x",
    "ctrl+a",
    "ctrl+z",
    "alt+f4",
    "ctrl+alt+delete",
    "cmd+c",
    "cmd+v",
    "cmd+x",
    "cmd+a",
    "cmd+z",
    "cmd+q",
];

impl AppController {
    // -----------------------------------------------------------------------
    // Meeting Intelligence & Dashboard Wiring Builders
    // -----------------------------------------------------------------------

    /// Resolve the currently configured Meeting AI insights destination from settings.
    #[must_use]
    pub fn configured_meeting_insights_destination(&self) -> ConsentDestination {
        crate::meeting_runtime::notes_destination(&self.core_settings_snapshot())
    }

    /// Build a strictly device-local [`FastJudge`] (`a29-local-meeting-judgments`) when a local
    /// loopback LLM endpoint is configured. Never returns a cloud judge for meeting features.
    #[must_use]
    pub fn build_local_fast_judge(&self) -> Option<Arc<dyn FastJudge>> {
        let s = self.core_settings_snapshot();
        build_local_fast_judge_from(
            self.llm_client.as_ref(),
            self.credential_store.as_ref(),
            &self.remote_ai,
            &s,
        )
    }

    /// Build a [`ReadSourceProvider`] for past-meeting recall and optional context folder.
    #[must_use]
    pub fn build_meeting_read_sources(
        &self,
        current_meeting_id: &str,
    ) -> Arc<dyn ReadSourceProvider> {
        let s = self.core_settings_snapshot();
        let recall = s
            .meetings
            .meeting_past_recall_enabled
            .then(|| Arc::new(MeetingRecallService::new(Arc::clone(&self.meetings_repo))));
        let knowledge = Some(s.meetings.meeting_context_folder_path.trim())
            .filter(|path| s.meetings.meeting_context_folder_enabled && !path.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .map(KnowledgeFolderIndex::new);
        Arc::new(CombinedReadSources::new(
            current_meeting_id,
            recall,
            knowledge,
        ))
    }

    /// Build a [`NativeAgentCore`] factory wired to `self.llm_client`, live settings, and OS keyring credentials.
    #[must_use]
    pub fn build_meeting_core_factory(&self) -> Option<AgentCoreFactory> {
        Some(crate::meeting_runtime::note_taker_factory(
            Arc::clone(self.llm_client.as_ref()?),
            Arc::clone(&self.credential_store),
            Arc::clone(&self.settings),
            Arc::clone(&self.installed_agent_runner),
            Arc::clone(&self.remote_ai),
        ))
    }

    /// Build all intelligence hooks injected into `ow_meeting::web::routes::DashboardState`.
    #[must_use]
    pub fn build_dashboard_intelligence_wiring(&self) -> DashboardIntelligenceWiring {
        let insights_destination = Some(self.configured_meeting_insights_destination());
        let fast_judge = self.build_local_fast_judge();
        let read_sources = Some(self.build_meeting_read_sources(""));
        // Desktop dashboard requests resolve their writer after the meeting and destination are known.
        let report_runner = None;
        let rerun_core_factory: Option<RerunCoreFactory> =
            self.build_meeting_core_factory().map(|f| {
                let wrapped: RerunCoreFactory = Arc::new(move |dest| f(dest).ok());
                wrapped
            });
        DashboardIntelligenceWiring {
            insights_destination,
            fast_judge,
            report_runner,
            rerun_core_factory,
            read_sources,
        }
    }

    // -----------------------------------------------------------------------
    // 2.1 Stats App Breakdown, Mic Test, Hotkey Conflicts & Native File Picker
    // -----------------------------------------------------------------------

    /// Real per-application dictation breakdown directly from SQLite `dictation_stats`.
    pub fn get_app_breakdown_stats(&self) -> ControllerResult<Vec<UiAppUsageBreakdown>> {
        let rows = self.stats_repo.app_breakdown(&StatsFilter::default(), 0)?;
        Ok(rows
            .into_iter()
            .map(|r| UiAppUsageBreakdown {
                app_name: r.app_name,
                words: r.words,
                dictations: r.dictations,
                percentage: r.percentage,
            })
            .collect())
    }

    /// Start a live microphone level test emitting `"audio:level"` events from real input capture.
    pub fn start_mic_test(
        &self,
        device_id: Option<String>,
    ) -> ControllerResult<MicTestStartResult> {
        let _runtime = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_desktop_maintenance()?;
        if self.setup_open() {
            return Err(ControllerError::Busy(
                "Close Meeting Mode setup first.".into(),
            ));
        }
        let _ = self.stop_mic_test();

        let devices = self.audio_backend.list_input_devices().unwrap_or_default();
        let chosen = device_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .and_then(|id| devices.iter().find(|d| d.id == id || d.name == id))
            .cloned()
            .or_else(|| {
                ow_audio::backend::ranked_candidates(
                    &self.input_priority_for(&devices),
                    &devices,
                    &[],
                )
                .into_iter()
                .next()
            })
            .or_else(|| devices.first().cloned());

        let cfg = StreamConfig {
            device_id: chosen.as_ref().map(|d| d.id.clone()).or(device_id),
            kind: DeviceKind::Input,
            preferred_sample_rate: Some(TARGET_SAMPLE_RATE_HZ),
            preferred_channels: Some(1),
        };

        let emitter = Arc::clone(&self.event_emitter);
        let last_emit = Arc::new(std::sync::Mutex::new(
            Instant::now() - Duration::from_secs(1),
        ));
        let err_emitter = Arc::clone(&self.event_emitter);

        let stream = self.audio_backend.open_capture(
            &cfg,
            Box::new(move |samples: &[f32]| {
                if samples.is_empty() {
                    return;
                }
                let should_emit = {
                    let mut last = last_emit
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if last.elapsed() >= Duration::from_millis(33) {
                        *last = Instant::now();
                        true
                    } else {
                        false
                    }
                };
                if !should_emit {
                    return;
                }
                let metrics = analyze_loudness_f32(samples);
                emitter.emit(
                    "audio:level",
                    json!({
                        "level": metrics.normalized_height,
                        "peak": metrics.peak,
                        "rms": metrics.rms,
                        "db": metrics.rms_dbfs,
                        "source": "mic_test",
                    }),
                );
            }),
            Box::new(move |err_msg: String| {
                err_emitter.emit(
                    "toast",
                    json!({ "message": format!("Mic test error: {err_msg}"), "tone": "warning" }),
                );
            }),
        )?;

        let device_name = chosen
            .map(|d| d.display_name())
            .unwrap_or_else(|| stream.format().device.display_name());
        let mut guard = self
            .mic_test_stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut prev) = guard.replace(stream) {
            prev.stop();
        }
        Ok(MicTestStartResult {
            active: true,
            device_name,
        })
    }

    /// Stop any active microphone test capture stream.
    pub fn stop_mic_test(&self) -> MicTestStopResult {
        let mut guard = self
            .mic_test_stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stopped = if let Some(mut s) = guard.take() {
            s.stop();
            true
        } else {
            false
        };
        MicTestStopResult { stopped }
    }

    /// Check a candidate hotkey against reserved OS shortcuts and all OpenWhisper bindings
    /// (dictation, command mode, meeting, walkthrough, cleanup profiles, transforms, actions).
    #[must_use]
    pub fn detect_hotkey_conflicts(
        &self,
        hotkey: &str,
        binding_id: Option<&str>,
    ) -> HotkeyConflictResult {
        let trimmed = hotkey.trim();
        if trimmed.is_empty() {
            return HotkeyConflictResult {
                normalized: String::new(),
                valid: false,
                conflicts: vec![HotkeyConflictItem {
                    severity: "error".to_owned(),
                    message: "Shortcut cannot be empty.".to_owned(),
                    conflicts_with: None,
                }],
            };
        }

        let vocab = Vocabulary::platform_default();
        let normalized = normalize_hotkey(trimmed, vocab);
        let parsed = parse_hotkey(&normalized, vocab);
        if parsed.is_empty() {
            return HotkeyConflictResult {
                normalized: trimmed.to_owned(),
                valid: false,
                conflicts: vec![HotkeyConflictItem {
                    severity: "error".to_owned(),
                    message: format!("Unrecognized shortcut: {trimmed}"),
                    conflicts_with: None,
                }],
            };
        }

        let mut conflicts = Vec::new();
        let lower_norm = normalized.to_ascii_lowercase();
        let lower_raw = trimmed.to_ascii_lowercase();
        if RESERVED_SYSTEM_SHORTCUTS.contains(&lower_norm.as_str())
            || RESERVED_SYSTEM_SHORTCUTS.contains(&lower_raw.as_str())
        {
            conflicts.push(HotkeyConflictItem {
                severity: "error".to_owned(),
                message: format!("Conflicts with reserved system shortcut ({trimmed})."),
                conflicts_with: Some("System".to_owned()),
            });
        }

        let ui = self.get_settings();
        let core = self.core_settings_snapshot();
        let mut existing = vec![
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "recordToggleHotkey".to_owned(),
                label: "Dictation Record Toggle".to_owned(),
                hotkey: ui.record_toggle_hotkey,
            },
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "commandModeHotkey".to_owned(),
                label: "Command Mode".to_owned(),
                hotkey: ui.command_mode_hotkey,
            },
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "meetingToggleHotkey".to_owned(),
                label: "Start / Stop Meeting Mode".to_owned(),
                hotkey: ui.meeting_toggle_hotkey,
            },
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "walkthroughHotkey".to_owned(),
                label: "Start / finish walkthrough".to_owned(),
                hotkey: ui.walkthrough_hotkey,
            },
        ];

        for (id, label, hotkey) in [
            (
                "pasteWalkthroughHotkey",
                "Paste latest walkthrough",
                ui.paste_walkthrough_hotkey,
            ),
            ("cancelHotkey", "Cancel", ui.cancel_hotkey),
            (
                "toggleHotkey",
                "Enable or disable hotkeys",
                ui.toggle_hotkey,
            ),
            (
                "minimizeTrayHotkey",
                "Minimize to tray",
                ui.minimize_tray_hotkey,
            ),
            ("scratchpadHotkey", "Scratchpad", ui.scratchpad_hotkey),
            (
                "routeByVoiceHotkey",
                "Route by voice",
                ui.route_by_voice_hotkey,
            ),
            (
                "pasteOriginalHotkey",
                "Paste original of last dictation",
                ui.paste_original_hotkey,
            ),
            (
                "switchLanguageHotkey",
                "Switch language",
                ui.switch_language_hotkey,
            ),
            ("screenshotHotkey", "Screenshot", ui.screenshot_hotkey),
        ] {
            existing.push(ConflictBinding {
                kind: ConflictKind::Standard,
                id: id.into(),
                label: label.into(),
                hotkey,
            });
        }

        let settings = serde_json::to_value(&core).unwrap_or(Value::Null);
        for p in ow_ai::text::profiles::load_cleanup_profiles(&settings) {
            if !p.hotkey.is_empty() {
                existing.push(ConflictBinding {
                    kind: ConflictKind::Profile,
                    id: p.id,
                    label: format!("Cleanup Profile: {}", p.name),
                    hotkey: p.hotkey,
                });
            }
        }
        for t in ow_ai::text::transforms::load_transforms(&settings) {
            if !t.hotkey.is_empty() {
                existing.push(ConflictBinding {
                    kind: ConflictKind::Transform,
                    id: t.id,
                    label: format!("Text Transform: {}", t.name),
                    hotkey: t.hotkey,
                });
            }
        }

        for act in self.list_automation_actions() {
            if let Some(hk) = act.hotkey
                && !hk.trim().is_empty()
            {
                existing.push(ConflictBinding {
                    kind: ConflictKind::Action,
                    id: act.id,
                    label: format!("Action: {}", act.name),
                    hotkey: hk,
                });
            }
        }

        let exclude = binding_id.map(|bid| {
            // Imported libraries may reuse an ID across profiles, transforms and actions.
            if let Some((group, id)) = bid.split_once(':') {
                match group {
                    "profile" => return (ConflictKind::Profile, id),
                    "transform" => return (ConflictKind::Transform, id),
                    "action" => return (ConflictKind::Action, id),
                    _ => {}
                }
            }
            let kind = existing
                .iter()
                .find(|b| b.id == bid)
                .map(|b| b.kind)
                .unwrap_or(ConflictKind::Standard);
            (kind, bid)
        });

        if let Some(hit) = detect_conflict(&normalized, &existing, exclude, vocab) {
            conflicts.push(HotkeyConflictItem {
                severity: "error".to_owned(),
                message: format!("Already assigned to \"{}\".", hit.label),
                conflicts_with: Some(hit.label),
            });
        }

        if matches!(lower_raw.as_str(), "mouse4" | "mouse5" | "x1" | "x2")
            || matches!(lower_norm.as_str(), "mouse4" | "mouse5" | "x1" | "x2")
        {
            conflicts.push(HotkeyConflictItem {
                severity: "warning".to_owned(),
                message: format!(
                    "{trimmed} normally triggers browser/explorer Back or Forward navigation."
                ),
                conflicts_with: None,
            });
        }

        let valid = !conflicts.iter().any(|c| c.severity == "error");
        HotkeyConflictResult {
            normalized,
            valid,
            conflicts,
        }
    }

    /// Ask for a folder with the native picker; `None` when canceled.
    pub fn pick_folder(&self) -> ControllerResult<Option<String>> {
        Ok(self
            .file_picker
            .pick_folder()
            .map_err(ControllerError::InvalidInput)?
            .map(|path| path.display().to_string()))
    }

    /// Invoke the native OS file picker and return selected audio/video file descriptors with paths.
    pub fn pick_upload_files(&self) -> ControllerResult<Vec<UiUploadFileInput>> {
        let paths = self
            .file_picker
            .pick_audio_video_files()
            .map_err(ControllerError::InvalidInput)?;
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            let file_name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string());
            let file_size_bytes = fs::metadata(&p).map_or(0, |m| m.len());
            out.push(UiUploadFileInput {
                request_id: None,
                file_name,
                file_size_bytes,
                file_path: Some(p.display().to_string()),
            });
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // 2.2 Automation Actions & Webhooks Persistence + Testing
    // -----------------------------------------------------------------------

    fn actions_file(&self) -> PathBuf {
        self.paths.data_dir.join("automation_actions.json")
    }

    fn save_actions_locked(&self, items: &[AutomationActionItem]) {
        if !self.persist_settings {
            return;
        }
        let path = self.actions_file();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json_text) = serde_json::to_string_pretty(items) {
            let _ = fs::write(path, json_text);
        }
    }

    #[must_use]
    pub fn list_automation_actions(&self) -> Vec<AutomationActionItem> {
        let local = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        desktop_actions(&settings, local)
    }

    /// Resolve the current item so shortcut edits keep its instructions and private parameters.
    pub fn set_binding_hotkey(
        &self,
        kind: ConflictKind,
        id: &str,
        hotkey: &str,
    ) -> ControllerResult<()> {
        use ow_ai::text::{profiles, transforms};
        let group = match kind {
            ConflictKind::Profile => "profile",
            ConflictKind::Transform => "transform",
            ConflictKind::Action => {
                let base = self
                    .list_automation_actions()
                    .into_iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| ControllerError::NotFound("Action no longer exists.".into()))?
                    .to_action()
                    .normalized();
                let draft = Action {
                    hotkey: hotkey.trim().to_owned(),
                    ..base.clone()
                };
                self.save_action_edit(ActionEdit {
                    baseline: Some(base),
                    draft,
                })?;
                return Ok(());
            }
            ConflictKind::Standard => {
                return Err(ControllerError::InvalidInput(
                    "Change standard shortcuts in recording settings.".into(),
                ));
            }
        };
        let hotkey = if hotkey.trim().is_empty() {
            String::new()
        } else {
            let check = self.detect_hotkey_conflicts(hotkey, Some(&format!("{group}:{id}")));
            if let Some(problem) = check.conflicts.iter().find(|c| c.severity == "error") {
                return Err(ControllerError::InvalidInput(problem.message.clone()));
            }
            check.normalized
        };
        self.commit_settings_json(|doc| {
            if kind == ConflictKind::Profile {
                let mut profile = profiles::find_cleanup_profile(doc, id).ok_or_else(|| {
                    ow_ai::error::AiError::Validation("Profile no longer exists.".into())
                })?;
                profile.hotkey = hotkey;
                profiles::save_cleanup_profile(doc, &profile)
            } else {
                let mut transform = transforms::find_transform(doc, id).ok_or_else(|| {
                    ow_ai::error::AiError::Validation("Transform no longer exists.".into())
                })?;
                transform.hotkey = hotkey;
                transforms::save_transform(doc, &transform)
            }
        })
    }

    pub fn save_action_edit(&self, mut edit: ActionEdit) -> ControllerResult<Action> {
        if !edit.draft.hotkey.trim().is_empty() {
            let owner = edit.baseline.as_ref().map(|a| format!("action:{}", a.id));
            let check = self.detect_hotkey_conflicts(&edit.draft.hotkey, owner.as_deref());
            if let Some(problem) = check.conflicts.iter().find(|c| c.severity == "error") {
                return Err(ControllerError::InvalidInput(problem.message.clone()));
            }
            edit.draft.hotkey = check.normalized;
        }
        if edit.draft.kind == ActionKind::OpenUrl {
            ow_platform::launch::validate_action_link(&edit.draft.param_str("template"))
                .map_err(ControllerError::InvalidInput)?;
        }
        let mut local = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut saved = None;
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            let action = edit
                .save(&mut next, &local)
                .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
            let doc = serde_json::to_value(&next).unwrap_or_default();
            match &action.shaping {
                ActionShaping::Profile(id)
                    if ow_ai::text::profiles::find_cleanup_profile(&doc, id).is_none() =>
                {
                    return Err(ControllerError::InvalidInput(
                        "That cleanup profile no longer exists. Choose another.".into(),
                    ));
                }
                ActionShaping::Transform(id)
                    if ow_ai::text::transforms::find_transform(&doc, id).is_none() =>
                {
                    return Err(ControllerError::InvalidInput(
                        "That transform no longer exists. Choose another.".into(),
                    ));
                }
                _ => {}
            }
            saved = Some(action);
            Ok(next)
        })?;
        let action = saved.expect("commit applied the edit");
        // Only retire the old desktop row once its full replacement is on disk.
        if local.iter().any(|item| item.id == action.id) {
            local.retain(|item| item.id != action.id);
            self.save_actions_locked(&local);
        }
        drop(local);
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        Ok(action)
    }

    pub fn action_signing_secret(&self, id: &str, rotate: bool) -> ControllerResult<String> {
        if !self
            .list_automation_actions()
            .iter()
            .any(|a| a.id == id && a.kind == "webhook")
        {
            return Err(ControllerError::NotFound(
                "Save the webhook action first.".into(),
            ));
        }
        self.action_runtime
            .signing_secret(id, rotate)
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))
    }

    fn edit_settings_action(&self, id: &str, enabled: Option<bool>) -> ControllerResult<()> {
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            if !edit_saved_action(&mut next, id, enabled) {
                return Err(ControllerError::NotFound(format!(
                    "Action `{id}` not found"
                )));
            }
            Ok(next)
        })?;
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        Ok(())
    }

    pub fn set_action_enabled(&self, id: &str, enabled: bool) -> ControllerResult<()> {
        let mut local = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(row) = local.iter_mut().find(|a| a.id == id) {
            row.enabled = enabled;
            self.save_actions_locked(&local);
            drop(local);
            if self.hotkey_runtime.is_running() {
                self.hotkey_runtime.sync_bindings(self);
            }
            Ok(())
        } else {
            drop(local);
            self.edit_settings_action(id, Some(enabled))
        }
    }

    pub fn upsert_automation_action(
        &self,
        input: AutomationActionInput,
    ) -> ControllerResult<AutomationActionItem> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Action name cannot be empty.".to_owned(),
            ));
        }
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("act-{}", Uuid::new_v4()));
        if let Some(mut saved) = self
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == id && a.saved.is_some())
        {
            self.edit_settings_action(&id, Some(input.enabled))?;
            saved.enabled = input.enabled;
            if let Some(original) = &mut saved.saved {
                original.enabled = input.enabled;
            }
            return Ok(saved);
        }
        let kind = input.kind.trim().to_ascii_lowercase();
        if !matches!(
            kind.as_str(),
            "copy"
                | "copy_only"
                | "clipboard"
                | "open_url"
                | "open_link"
                | "link"
                | "run_program"
                | "program"
                | "webhook"
        ) {
            return Err(ControllerError::InvalidInput(
                "Unsupported action type.".into(),
            ));
        }
        let item = AutomationActionItem {
            saved: None,
            id: id.clone(),
            name,
            kind,
            target: input.target.trim().to_owned(),
            voice_trigger: input.voice_trigger.trim().to_owned(),
            hotkey: input
                .hotkey
                .map(|h| h.trim().to_owned())
                .filter(|h| !h.is_empty()),
            require_confirmation: input.require_confirmation,
            enabled: input.enabled,
        };
        let mut guard = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.iter_mut().find(|a| a.id == id) {
            *existing = item.clone();
        } else {
            guard.insert(0, item.clone());
        }
        self.save_actions_locked(&guard);
        drop(guard);
        if self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        Ok(item)
    }

    pub fn delete_automation_action(&self, id: &str) -> bool {
        let webhook = self
            .list_automation_actions()
            .iter()
            .any(|a| a.id == id && a.kind == "webhook");
        let removed = self.remove_action_row(id);
        if removed && webhook {
            let _ = self.action_runtime.forget_signing_secret(id);
        }
        removed
    }

    fn remove_action_row(&self, id: &str) -> bool {
        if self
            .list_automation_actions()
            .iter()
            .any(|a| a.id == id && a.saved.is_some())
        {
            return self.edit_settings_action(id, None).is_ok();
        }
        let mut guard = self
            .automation_actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = guard.len();
        guard.retain(|a| a.id != id);
        let removed = guard.len() < before;
        if removed {
            self.save_actions_locked(&guard);
        }
        drop(guard);
        if removed && self.hotkey_runtime.is_running() {
            self.hotkey_runtime.sync_bindings(self);
        }
        removed
    }

    /// Execute an action via `ActionRuntime` with `a19-confirmed-actions` desktop consent.
    pub async fn test_automation_action(
        &self,
        id: &str,
        sample_text: &str,
    ) -> ControllerResult<TestAutomationActionResult> {
        let item = self
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| ControllerError::NotFound(format!("Action `{id}` not found")))?;

        let trial = self.action_trial(&item.name, None)?;
        self.try_action(item.to_action(), sample_text, &trial.run)
            .await
    }

    fn action_trial(
        &self,
        name: &str,
        trial_id: Option<Uuid>,
    ) -> ControllerResult<BackgroundAction> {
        let id = match trial_id {
            Some(id) => id,
            None => self
                .action_runtime
                .reserve_trial(name)
                .map_err(|e| ControllerError::InvalidInput(e.into()))?,
        };
        self.action_runtime
            .begin_trial(id)
            .ok_or_else(|| ControllerError::InvalidInput("Action canceled.".into()))
    }

    pub async fn try_action_edit(
        &self,
        edit: ActionEdit,
        sample_text: &str,
        trial_id: Option<Uuid>,
    ) -> ControllerResult<TestAutomationActionResult> {
        let trial = self.action_trial(&edit.draft.name, trial_id)?;
        let original = edit.baseline.as_ref().map(|a| a.id.as_str()).unwrap_or("");
        let temporary = edit.draft.kind == ActionKind::Webhook
            && (edit.draft.id != original
                || !self
                    .list_automation_actions()
                    .iter()
                    .any(|a| a.id == original && a.kind == "webhook"));
        let mut action = edit
            .probe()
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        if temporary {
            action.id = ow_automation::actions::new_action_id();
        }
        let id = action.id.clone();
        let result = self.try_action(action, sample_text, &trial.run).await;
        if temporary {
            let _ = self.action_runtime.forget_signing_secret(&id);
        }
        result
    }

    async fn try_action(
        &self,
        mut action: Action,
        sample_text: &str,
        run: &ActionRun,
    ) -> ControllerResult<TestAutomationActionResult> {
        action.enabled = true;
        let text = if sample_text.trim().is_empty() {
            "OpenWhisper action test payload"
        } else {
            sample_text.trim()
        };
        let ctx = ActionExecutionContext {
            job_id: JobId::from(format!("act-test-{}", Uuid::new_v4())),
            source: JobSource::Ui,
            text: text.to_owned(),
            selection: None,
            app: None,
            program_words: false,
        };
        let settings = self.core_settings_snapshot();
        let outcome = self
            .action_runtime
            .execute_controlled(&action, &ctx, &settings, None, run)
            .await;

        Ok(TestAutomationActionResult {
            ok: outcome.ok,
            message: if outcome.message.is_empty() {
                if outcome.ok {
                    "Action completed.".to_owned()
                } else {
                    "Action failed.".to_owned()
                }
            } else {
                outcome.message
            },
            output: outcome.output,
            canceled: outcome.stopped,
        })
    }

    // -----------------------------------------------------------------------
    // 2.3 Remote Engine Pairing, Host Mode, 15-min Grants & Manual Transfers
    // -----------------------------------------------------------------------

    /// Full `RemoteStatusInfo` snapshot matching `ui/src/lib/ipc.ts` 1:1.
    #[must_use]
    pub fn get_remote_status(&self) -> RemoteStatusSummary {
        let pending_pairing_save = self
            .pairing_saves
            .try_lock()
            .ok()
            .and_then(|save| save.summary());
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let host_info = self.servers.remote_host_info();
        let (host_mode_enabled, host_bind_port, host_fingerprint) = match host_info {
            Some((port, fp, _, _)) => (true, port, Some(fp)),
            None => (
                false,
                if settings.remote.remote_host_port == 0 {
                    REMOTE_DEFAULT_PORT
                } else {
                    settings.remote.remote_host_port
                },
                None,
            ),
        };

        let (active_pairing_code, active_pairing_code_expires_at) = self
            .servers
            .active_pair_code()
            .map_or((None, None), |(c, e)| (Some(c), Some(e)));
        let pending_approval = self.servers.pending_remote_approval();
        let connected_clients = self.servers.remote_connected_clients().unwrap_or_else(|| {
            paired_in(&settings)
                .into_iter()
                .map(|device| crate::servers::paired_client(device, false))
                .collect()
        });

        let paired_host_name = settings
            .remote
            .remote_engine_client
            .as_ref()
            .and_then(ow_remote::pairing::saved_host_name);
        let paired_host_address = settings
            .remote
            .remote_engine_client
            .as_ref()
            .and_then(saved_address);
        let saved_endpoint = paired_host_address
            .as_deref()
            .and_then(|addr| parse_address(addr, REMOTE_DEFAULT_PORT).ok());
        let via_tailscale = settings
            .remote
            .remote_engine_client
            .as_ref()
            .and_then(|m| m.get("via_tailscale"))
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                saved_endpoint
                    .as_ref()
                    .is_some_and(|(ip, _)| is_tailscale_address(ip))
            });
        let tailscale_fallback = saved_endpoint.as_ref().and_then(|(host, port)| {
            if is_tailscale_address(host) {
                return None;
            }
            let saved = settings.remote.remote_engine_client.as_ref()?;
            let address = saved
                .get("alternates")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .find(|ip| is_tailscale_address(ip))?;
            Some(format_address(address, *port))
        });
        let remote = self.speech_router.remote_backend();
        let link = remote.link_status();
        let connected = paired_host_name.is_some() && link.state == "connected";
        let via_tailscale = if connected {
            link.route == "Tailscale"
        } else {
            via_tailscale
        };

        // Enforce custom history grant expiry if configured.
        let hist_custom_rem = {
            let mut exp = self
                .peer_history_custom_expiry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match *exp {
                Some(deadline) if Instant::now() >= deadline => {
                    *exp = None;
                    self.peer_history_store.close_session();
                    None
                }
                Some(deadline) => Some(deadline.saturating_duration_since(Instant::now())),
                None => None,
            }
        };

        let history_grant = match self.peer_history_store.active_session() {
            Some(sess) => {
                let rem = hist_custom_rem.unwrap_or(sess.remaining);
                let expires_at =
                    (Utc::now() + chrono::Duration::seconds(rem.as_secs() as i64)).to_rfc3339();
                RemoteSessionGrant {
                    active: true,
                    expires_at: Some(expires_at),
                    read_only: true,
                    peer_id: Some(sess.device_id),
                }
            }
            None => RemoteSessionGrant {
                active: false,
                expires_at: None,
                read_only: true,
                peer_id: None,
            },
        };

        // Enforce custom MCP grant expiry if configured.
        let mcp_custom_rem = {
            let mut exp = self
                .peer_mcp_custom_expiry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match *exp {
                Some(deadline) if Instant::now() >= deadline => {
                    *exp = None;
                    self.peer_mcp_manager.revoke();
                    None
                }
                Some(deadline) => Some(deadline.saturating_duration_since(Instant::now())),
                None => None,
            }
        };

        let mcp_port = self
            .peer_mcp_manager
            .local_status()
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0)
            .unwrap_or(8768);

        let mcp_grant = match self.peer_mcp_manager.active_grant() {
            Some(g) => {
                let rem = mcp_custom_rem.unwrap_or(g.remaining);
                let expires_at =
                    (Utc::now() + chrono::Duration::seconds(rem.as_secs() as i64)).to_rfc3339();
                RemoteMcpGrant {
                    active: true,
                    expires_at: Some(expires_at),
                    read_only: true,
                    peer_id: Some(g.device_id),
                    port: mcp_port,
                    host_token: if host_mode_enabled {
                        self.peer_mcp_manager.local_token()
                    } else {
                        None
                    },
                }
            }
            None => RemoteMcpGrant {
                active: false,
                expires_at: None,
                read_only: true,
                peer_id: None,
                port: mcp_port,
                host_token: None,
            },
        };

        RemoteStatusSummary {
            pending_pairing_save,
            paired_host_name,
            paired_host_address,
            paired_fingerprint: settings.paired_fingerprint().map(str::to_owned),
            tailscale_fallback,
            link_engine: link.engine_label,
            link_device: link.device,
            link_compute_type: link.compute_type,
            link_gpu_name: link.gpu_name,
            link_gpu_memory_mib: link.gpu_memory_mib,
            connected,
            link_latency_ms: link
                .latency_ms
                .map(|ms| if ms < 1.0 { 0 } else { ms.round() as u64 }),
            link_beat: link.beat,
            link_activity: remote.timing_mark().activity(),
            retry_after_ms: remote.retry_after().map(|delay| delay.as_millis() as u64),
            reconnecting: remote.reconnecting(),
            via_tailscale,
            host_mode_enabled,
            shared_engine: if host_mode_enabled {
                let info = self.speech_router.local_backend().runtime_info();
                info.model_label
                    .or(info.model_key)
                    .filter(|_| info.state == ow_engine::backend::ReadyState::Ready)
                    .map(|label| match info.active_device {
                        Some(device) => {
                            format!("{label} on {}", device.label().to_ascii_uppercase())
                        }
                        None => label,
                    })
            } else {
                None
            },
            host_bind_port,
            host_fingerprint,
            active_pairing_code,
            active_pairing_code_expires_at,
            pending_approval,
            connected_clients,
            history_grant,
            mcp_grant,
        }
    }

    pub(crate) fn emit_remote_status(&self) -> RemoteStatusSummary {
        let status = self.get_remote_status();
        self.event_emitter.emit(
            "remote:status_changed",
            serde_json::to_value(&status).unwrap_or(Value::Null),
        );
        status
    }

    pub(crate) fn persist_client_pairing(
        &self,
        request_id: &str,
        host_name: &str,
        address: &str,
        result: &ow_remote::PairResult,
    ) -> ControllerResult<()> {
        let (host, port) = parse_address(address, REMOTE_DEFAULT_PORT)
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        let mut pairing = result.clone().into_client_pairing(host, port);
        pairing.host_name = host_name.to_owned();
        self.save_approved_pairing(request_id, pairing, result.token.clone())
    }

    pub(crate) fn load_active_remote_pairing_and_token(&self) -> Option<(ClientPairing, String)> {
        crate::remote_ai::pairing_of(self)()
    }

    /// Initiate remote pairing via 6-digit code (completes immediately) or real TLS SAS approval
    /// (`ow_remote::client::RemoteClient::request_pairing`).
    pub async fn request_remote_pair(
        &self,
        address: String,
        host_name: Option<String>,
        pair_code: Option<String>,
        via_tailscale: Option<bool>,
    ) -> ControllerResult<RemotePairChallenge> {
        let clean_addr = address.trim().to_owned();
        if clean_addr.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Host address cannot be empty.".to_owned(),
            ));
        }
        let (host, port) = parse_address(&clean_addr, REMOTE_DEFAULT_PORT)
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        let client = RemoteClient::new("OpenWhisper").with_timeout(Duration::from_secs(6));
        let device_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "OpenWhisper Client".to_owned());

        // Code pairing and an opted-in personal Tailscale device return directly.
        let code = pair_code
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(clean_pairing_code)
            .transpose()
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        let request_id = self.pairing_attempts().begin();
        let trusted = if code.is_none() && via_tailscale == Some(true) {
            ow_remote::nearby::trusted_host(&self.servers.tailnet, &host, port).await
        } else {
            None
        };
        let direct = if let Some(code) = code {
            let result = client
                .pair_with_code(&host, port, &code, &device_name)
                .await
                .map_err(|e| ControllerError::InvalidInput(format!("Code pairing failed: {e}")))?;
            Some((result, format_sas(&code)))
        } else if let Some(fp) = trusted {
            self.pairing_attempts().request(&request_id)?;
            let result = client
                .pair_with_discovered_peer(&host, port, &device_name, fp)
                .await
                .map_err(|e| {
                    ControllerError::InvalidInput(format!("Tailscale pairing failed: {e}"))
                })?;
            Some((result, String::new()))
        } else {
            None
        };
        if let Some((result, sas_code)) = direct {
            let resolved_name = host_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| result.host_name.clone());
            let host_id = result.fingerprint.clone();
            self.persist_client_pairing(
                &request_id,
                &resolved_name,
                &format_address(&host, port),
                &result,
            )?;
            let _ = self.emit_remote_status();
            return Ok(RemotePairChallenge {
                request_id,
                host_id,
                host_name: resolved_name,
                address: format_address(&host, port),
                sas_code,
                fingerprint: result.fingerprint,
                expires_in_sec: 90,
                status: "paired".to_owned(),
            });
        }

        // Path B: Real TLS commit-reveal SAS pairing via `RemoteClient::request_pairing`.
        let (sas_tx, sas_rx) = tokio::sync::oneshot::channel::<(String, String)>();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        self.pairing_attempts().request(&request_id)?.cancel_tx = Some(cancel_tx);
        let (result_tx, result_rx) = tokio::sync::oneshot::channel::<
            Result<ow_remote::client::PairResult, ow_remote::RemoteError>,
        >();
        let host_bg = host.clone();
        let dev_bg = device_name.clone();
        let sas_tx_slot = std::sync::Mutex::new(Some(sas_tx));
        tokio::spawn(async move {
            let outcome = client
                .request_pairing_with_identity(
                    &host_bg,
                    port,
                    &dev_bg,
                    move |sas_raw, host_fp| {
                        if let Some(tx) = sas_tx_slot
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take()
                        {
                            let _ = tx.send((sas_raw.to_owned(), host_fp.to_owned()));
                        }
                    },
                    Some(cancel_rx),
                )
                .await;
            let _ = result_tx.send(outcome);
        });

        // A fast host can answer before the UI receives the comparison digits.
        // Always deliver the authenticated challenge first. The result is kept
        // for the approval waiter until the host answers or the page closes.
        let (sas_raw, fingerprint) =
            match tokio::time::timeout(Duration::from_secs(8), sas_rx).await {
                Ok(Ok(pair)) => pair,
                Ok(Err(_)) => {
                    self.pairing_attempts().cancel(&request_id);
                    let message = match result_rx.await {
                        Ok(Err(err)) => format!("Remote pairing failed: {err}"),
                        _ => "Remote host closed the pairing request.".to_owned(),
                    };
                    return Err(ControllerError::InvalidInput(message));
                }
                Err(_) => {
                    self.pairing_attempts().cancel(&request_id);
                    return Err(ControllerError::InvalidInput(
                        "Timed out waiting for the host to show a pairing code.".to_owned(),
                    ));
                }
            };

        let resolved_name = host_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| host.clone());
        let host_id = fingerprint.clone();
        let sas_code = format_sas(&sas_raw);

        {
            let mut attempts = self.pairing_attempts();
            let request = attempts.request(&request_id)?;
            request.host_name.clone_from(&resolved_name);
            request.address = format_address(&host, port);
            request.result_rx = Some(result_rx);
        }

        Ok(RemotePairChallenge {
            request_id,
            host_id,
            host_name: resolved_name,
            address: format_address(&host, port),
            sas_code,
            fingerprint,
            expires_in_sec: 90,
            status: "awaiting_sas".to_owned(),
        })
    }

    /// Complete or cancel an in-flight client pairing request (`a18-pairing-request-ends-with-page`).
    pub fn confirm_remote_pair(
        &self,
        request_id: &str,
        approve: bool,
    ) -> ControllerResult<RemoteStatusSummary> {
        let canceled =
            || ControllerError::InvalidInput("This pairing request is no longer active.".into());
        if !approve {
            self.pairing_attempts().cancel(request_id);
            return Ok(self.emit_remote_status());
        }
        // The host owner makes the decision. Keep cancellation available for
        // the entire wait, including while the user is looking at the other PC.
        let (rx, host_name, address) = {
            let mut attempts = self.pairing_attempts();
            let request = attempts.request(request_id)?;
            let rx = request.result_rx.take().ok_or_else(canceled)?;
            (rx, request.host_name.clone(), request.address.clone())
        };
        let result = run_future_sync(rx)
            .and_then(Result::ok)
            .ok_or_else(canceled)
            .and_then(|reply| {
                reply.map_err(|err| ControllerError::InvalidInput(format!("Pairing failed: {err}")))
            });
        let pair = match result {
            Ok(pair) => pair,
            Err(error) => {
                let mut attempts = self.pairing_attempts();
                attempts.request(request_id)?;
                attempts.cancel(request_id);
                return Err(error);
            }
        };
        let name = if pair.host_name.trim().is_empty() {
            &host_name
        } else {
            &pair.host_name
        };
        self.persist_client_pairing(request_id, name, &address, &pair)?;
        Ok(self.emit_remote_status())
    }

    /// Forget the paired remote host, clear its keyring token, and revoke active peer sessions.
    pub fn forget_remote_host(&self) -> ControllerResult<RemoteStatusSummary> {
        let mut saves = self.pairing_attempts();
        saves.forget();
        self.speech_router.clear_remote_pairing();
        self.meeting_speech.speech.revoke_host();
        self.peer_history_store.close_session();
        *self
            .peer_history_custom_expiry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.peer_mcp_manager.revoke();
        *self
            .peer_mcp_custom_expiry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let service = AppIdentity::openwhisper().credential_service;
        let legacy = self
            .core_settings_snapshot()
            .remote
            .remote_engine_client
            .is_some_and(|client| client.contains_key("via_tailscale"));
        let key = if legacy {
            "remote_engine_token".to_owned()
        } else {
            profile_credential(&self.paths)
        };
        let _ = self.credential_store.remove(service, &key);
        {
            let mut s = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.replace_paired_client(None);
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &s)?;
            }
        }
        drop(saves);
        let settings = self.get_settings();
        self.emit_ui_event("openwhisper://settings-updated", json!(settings));
        if settings.selected_backend == "remote" {
            self.emit_ui_event("speech:status", json!(self.get_runtime_status()));
        }
        Ok(self.emit_remote_status())
    }

    /// Enable or disable Remote Engine Host Mode (TLS + UDP `OWHISPER?1` discovery).
    pub async fn set_remote_host_mode(
        self: &Arc<Self>,
        enabled: bool,
    ) -> ControllerResult<RemoteStatusSummary> {
        self.servers
            .set_server_enabled(self, "remote_host", enabled)
            .await
            .map_err(ControllerError::InvalidInput)?;
        Ok(self.emit_remote_status())
    }

    /// Share again if this computer was sharing when it last closed.
    pub fn resume_sharing(self: &Arc<Self>) {
        if ow_platform::edition::client_only()
            || !self.core_settings_snapshot().remote.remote_host_enabled
        {
            return;
        }
        let app = Arc::clone(self);
        crate::hotkeys_runtime::spawn_async(async move {
            if let Err(err) = app.set_remote_host_mode(true).await {
                warn!("Could not share this computer again: {err}");
            }
        });
    }

    /// Remember whether to share again after a restart.
    pub(crate) fn remember_sharing(&self, sharing: bool) {
        let saved = self.commit_core_settings(|now| {
            let mut next = now.clone();
            next.remote.remote_host_enabled = sharing;
            Ok(next)
        });
        if let Err(err) = saved {
            warn!("Could not save whether this computer shares: {err}");
        }
    }

    /// Computers paired with this one, from the settings file.
    #[must_use]
    pub fn saved_paired_computers(&self) -> Vec<ow_remote::PairedDevice> {
        paired_in(&self.core_settings_snapshot())
    }

    pub(crate) fn save_paired_computers(
        &self,
        devices: &[ow_remote::PairedDevice],
    ) -> ControllerResult<()> {
        self.commit_core_settings(|now| {
            let mut next = now.clone();
            next.remote.remote_host_devices = devices.iter().map(|d| json!(d)).collect();
            Ok(next)
        })
    }

    pub fn rename_remote_computer(
        self: &Arc<Self>,
        client_id: Option<&str>,
        name: &str,
    ) -> ControllerResult<RemoteStatusSummary> {
        if let Some(id) = client_id {
            if !self.servers.host_devices(self).rename_device(id, name) {
                return Err(ControllerError::InvalidInput(
                    "Check the computer name and pairing.".into(),
                ));
            }
        } else {
            self.commit_core_settings(|s| {
                let pairing = ow_remote::pairing::load_client_pairing(
                    &json!({"remote_engine_client":s.remote.remote_engine_client}),
                )
                .ok_or_else(|| ControllerError::InvalidInput("No computer is paired.".into()))?;
                let (updated, _) =
                    ow_remote::pairing::rename_client_host_pairing(&pairing, Some(name));
                let mut next = s.clone();
                if let Some(saved) = &mut next.remote.remote_engine_client {
                    saved.insert("host_name".into(), json!(updated.host_name));
                    if let Some(original) = updated.paired_name {
                        saved.insert("paired_name".into(), json!(original));
                    } else {
                        saved.remove("paired_name");
                    }
                }
                Ok(next)
            })?;
        }
        Ok(self.emit_remote_status())
    }

    pub fn cancel_remote_pair_code(&self) -> RemoteStatusSummary {
        self.servers.cancel_pair_code();
        self.emit_remote_status()
    }

    /// Generate a host-side 6-digit pairing code (valid 5 minutes).
    pub fn generate_remote_pair_code(&self) -> ControllerResult<RemotePairCodeResult> {
        self.servers.close_invite();
        let (code, expires_at) = self
            .servers
            .generate_remote_pair_code(Duration::from_secs(300))
            .map_err(ControllerError::InvalidInput)?;
        let _ = self.emit_remote_status();
        Ok(RemotePairCodeResult { code, expires_at })
    }

    /// Approve or deny a pending incoming SAS pairing request on the running Remote Host.
    pub fn respond_remote_pair_approval(
        &self,
        request_id: &str,
        approve: bool,
    ) -> ControllerResult<RemoteStatusSummary> {
        let _ = self
            .servers
            .respond_remote_approval(request_id, approve)
            .map_err(ControllerError::InvalidInput)?;
        Ok(self.emit_remote_status())
    }

    /// Forget the pairing and its grants. Its records stay on this host.
    pub fn revoke_remote_client(self: &Arc<Self>, client_id: &str) -> RemoteStatusSummary {
        self.servers.host_devices(self).remove_device(client_id);
        self.emit_remote_status()
    }

    /// Grant a time-bounded read-only peer history or peer MCP session (`a17-direct-history`, `a17-paired-mcp`).
    pub fn grant_remote_session(
        &self,
        kind: &str,
        peer_id: Option<String>,
        duration_minutes: Option<u32>,
    ) -> ControllerResult<RemoteStatusSummary> {
        let resolved_peer = peer_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.get_remote_status().paired_host_name)
            .unwrap_or_else(|| "paired-peer".to_owned());
        let mins = duration_minutes.unwrap_or(15).clamp(1, 60);
        let custom_deadline = Instant::now() + Duration::from_secs(u64::from(mins) * 60);

        match kind.trim().to_ascii_lowercase().as_str() {
            "history" => {
                // Refresh in-memory snapshot from local DB: dictations (capped at 20 per `a17-direct-history`)
                // AND local meeting metadata.
                let latest = self
                    .history_repo
                    .list(&HistoryFilter {
                        source: Some("dictation".to_owned()),
                        limit: PEER_HISTORY_MAX_DICTATIONS,
                        ..HistoryFilter::default()
                    })?
                    .entries
                    .into_iter()
                    .map(|entry| PeerHistoryDictation {
                        text: entry.effective_text().to_owned(),
                        id: entry.id,
                        timestamp: entry.created_at.to_rfc3339(),
                        model: entry.model.unwrap_or_else(|| "parakeet".to_owned()),
                        title: entry.title,
                    })
                    .collect();
                self.peer_history_source.replace_dictations(latest);

                let existing_meeting_ids: std::collections::HashSet<String> = self
                    .peer_history_source
                    .meeting_metadata(100)
                    .into_iter()
                    .map(|m| m.id)
                    .collect();
                if let Ok(meetings) = self.meetings_repo.list(&MeetingFilter::default()) {
                    for m in meetings.into_iter().take(20) {
                        if existing_meeting_ids.contains(&m.id) {
                            continue;
                        }
                        let seg_count = self
                            .meetings_repo
                            .list_segments(&m.id)
                            .map(|s| s.len())
                            .unwrap_or(0);
                        self.peer_history_source
                            .push_meeting(PeerHistoryMeetingMeta {
                                id: m.id,
                                title: m.title,
                                started_at: m.started_at.to_rfc3339(),
                                ended_at: m.ended_at.map(|t| t.to_rfc3339()),
                                status: m.status,
                                segment_count: seg_count,
                            });
                    }
                }

                let _ = self
                    .peer_history_store
                    .open_session(&resolved_peer, &resolved_peer, None);
                *self
                    .peer_history_custom_expiry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(custom_deadline);
            }
            "mcp" => {
                let _ = self.peer_mcp_manager.grant(&resolved_peer);
                *self
                    .peer_mcp_custom_expiry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(custom_deadline);
            }
            other => {
                return Err(ControllerError::InvalidInput(format!(
                    "Unknown remote session grant kind: {other}"
                )));
            }
        }
        Ok(self.emit_remote_status())
    }

    /// Revoke an active peer history or peer MCP grant.
    pub fn revoke_remote_session(&self, kind: &str) -> ControllerResult<RemoteStatusSummary> {
        match kind.trim().to_ascii_lowercase().as_str() {
            "history" => {
                self.peer_history_store.close_session();
                *self
                    .peer_history_custom_expiry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            "mcp" => {
                self.peer_mcp_manager.revoke();
                *self
                    .peer_mcp_custom_expiry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            other => {
                return Err(ControllerError::InvalidInput(format!(
                    "Unknown remote session grant kind: {other}"
                )));
            }
        }
        Ok(self.emit_remote_status())
    }

    /// Query up to 20 dictations from the currently active read-only peer history session.
    pub fn list_peer_history(&self, limit: Option<usize>) -> ControllerResult<Vec<UiHistoryEntry>> {
        // Enforce custom duration expiry before querying.
        {
            let mut exp = self
                .peer_history_custom_expiry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(deadline) = *exp
                && Instant::now() >= deadline
            {
                *exp = None;
                self.peer_history_store.close_session();
            }
        }
        let Some(sess) = self.peer_history_store.active_session() else {
            return Ok(Vec::new());
        };
        let cap = limit
            .unwrap_or(PEER_HISTORY_MAX_DICTATIONS)
            .min(PEER_HISTORY_MAX_DICTATIONS);
        let val = self
            .peer_history_store
            .query(&sess.device_id, "transcriptions", &json!({ "limit": cap }))
            .map_err(ControllerError::InvalidInput)?;
        let items = val
            .get("entries")
            .or_else(|| val.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| text.chars().take(48).collect());
            let created_at = item
                .get("timestamp")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let duration_ms = (item
                .get("duration_s")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                * 1000.0)
                .round() as i64;
            let model_id = item
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("parakeet")
                .to_owned();
            let word_count = text.split_whitespace().count() as i64;
            out.push(UiHistoryEntry {
                dictation_stats: None,
                source_name: item
                    .get("source_name")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                origin_device_id: None,
                origin_device_name: None,
                id,
                reference: None,
                title,
                text: text.clone(),
                raw_text: text,
                version: None,
                ai_text: None,
                created_at,
                duration_ms,
                word_count,
                source: "dictation".to_owned(),
                model_id,
                app_context: item
                    .get("app_name")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                tags: vec!["peer-history".to_owned()],
                starred: false,
                cleaned_up: false,
                annotations: None,
                audio_path: None,
            });
        }
        Ok(out)
    }

    /// Manually transfer selected dictations, meetings or Walkthroughs to the paired host via real
    /// `ow_remote::records::ManualRecordSync` over TLS (`a17-retention`).
    pub fn transfer_remote_records(
        &self,
        record_ids: Vec<String>,
        kind: &str,
        include_audio: bool,
    ) -> ControllerResult<TransferRemoteRecordsResult> {
        let _guard = match self
            .backup_gate
            .try_acquire_activity(GateActivity::RemoteHostTransfer)
        {
            Ok(g) => g,
            Err(err) => {
                return Ok(TransferRemoteRecordsResult {
                    transferred: 0,
                    busy: true,
                    message: err.to_string(),
                });
            }
        };

        let Some((pairing, token)) = self.load_active_remote_pairing_and_token() else {
            return Ok(TransferRemoteRecordsResult {
                transferred: 0,
                busy: false,
                message: "No paired remote host configured.".to_owned(),
            });
        };
        let host_name = pairing.host_name.clone();
        let kind_norm = match kind.trim().to_ascii_lowercase().as_str() {
            "walkthrough" | "walkthroughs" => "walkthrough",
            "meeting" | "meetings" => "meeting",
            "dictation" | "dictations" => "dictation",
            _ => return Err(ControllerError::InvalidInput("Unknown record type.".into())),
        };

        let mut payloads = Vec::new();
        for rid in record_ids {
            let payload = if kind_norm == "walkthrough" {
                let ready = self
                    .walkthroughs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|w| {
                        w.detail.id == rid && w.detail.status == "ready" && w.session.is_none()
                    });
                if !ready {
                    return Err(ControllerError::InvalidInput(
                        "Choose a finished Walkthrough.".into(),
                    ));
                }
                self.manual_record_sync
                    .prepare_walkthrough(&self.save_folders().captures, &rid)
            } else {
                let export = if kind_norm == "meeting" {
                    let Some(m) = self.meetings_repo.get(&rid)? else {
                        continue;
                    };
                    ow_db::remote_records::meeting(&self.meetings_repo, &m, include_audio)?
                } else {
                    let Some(entry) = self.history_repo.get(&rid)? else {
                        continue;
                    };
                    ow_db::remote_records::dictation(&entry, include_audio)
                };
                self.manual_record_sync.prepare_file_upload(
                    kind_norm,
                    &rid,
                    export.manifest,
                    export.files,
                    include_audio,
                )
            }
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
            payloads.push(payload);
        }

        if payloads.is_empty() {
            return Ok(TransferRemoteRecordsResult {
                transferred: 0,
                busy: false,
                message: format!("No matching {kind_norm} records found to transfer."),
            });
        }

        let sync = Arc::clone(&self.manual_record_sync);
        let options = self.remote_options.clone();
        let upload_outcome = run_future_sync(async move {
            let conn = RemoteConnection::connect(&pairing, &token, options)
                .await
                .map_err(|e| e.to_string())?;
            let mut uploaded = 0usize;
            for payload in &payloads {
                sync.upload_over_connection(&conn, payload)
                    .await
                    .map_err(|e| e.to_string())?;
                uploaded += 1;
            }
            conn.close();
            Ok::<usize, String>(uploaded)
        });

        match upload_outcome {
            Some(Ok(transferred)) => Ok(TransferRemoteRecordsResult {
                transferred,
                busy: false,
                message: format!("Copied {transferred} {kind_norm} record(s) to {host_name}."),
            }),
            Some(Err(err)) => {
                let is_busy = err.to_ascii_lowercase().contains("busy")
                    || err.to_ascii_lowercase().contains("backup");
                Ok(TransferRemoteRecordsResult {
                    transferred: 0,
                    busy: is_busy,
                    message: format!("Remote transfer failed: {err}"),
                })
            }
            None => Err(ControllerError::InvalidInput(
                "Async runtime unavailable for remote record transfer.".to_owned(),
            )),
        }
    }

    /// Bring back transferred dictations from the paired host over TLS via
    /// `ow_remote::records::ManualRecordSync::restore_missing_dictations` (`a17-retention`: dictations only).
    pub fn bring_back_remote_dictations(
        &self,
    ) -> ControllerResult<BringBackRemoteDictationsResult> {
        let _guard = self
            .backup_gate
            .try_acquire_activity(GateActivity::RemoteHostTransfer)?;
        let Some((pairing, token)) = self.load_active_remote_pairing_and_token() else {
            return Ok(BringBackRemoteDictationsResult {
                returned: 0,
                message: "No paired remote host configured.".to_owned(),
            });
        };

        let sync = Arc::clone(&self.manual_record_sync);
        let repo = self.history_repo.clone();
        let recordings = self.save_folders().recordings;
        let options = self.remote_options.clone();
        let (saved, error) = run_future_sync(async move {
            let mut saved = Vec::new();
            let result = async {
                let conn = RemoteConnection::connect(&pairing, &token, options).await?;
                let db_error =
                    |e: ow_db::DbError| ow_remote::RemoteError::HistoryUnavailable(e.to_string());
                let outcome = sync
                    .restore_missing_dictations(
                        &conn,
                        &recordings,
                        |id| repo.contains_id(id).map_err(db_error),
                        |id, manifest, audio| {
                            let mut entry = ow_db::remote_records::restored_dictation(id, manifest)
                                .map_err(db_error)?;
                            entry.audio_path = audio.map(|path| path.display().to_string());
                            saved.push(repo.insert(entry).map_err(db_error)?.id);
                            Ok(())
                        },
                    )
                    .await;
                conn.close();
                outcome
            }
            .await;
            (saved, result.err())
        })
        .ok_or_else(|| {
            ControllerError::InvalidInput(
                "Async runtime unavailable for remote bring-back.".to_owned(),
            )
        })?;
        for id in &saved {
            self.event_emitter
                .emit("history:changed", json!({"action":"created","entryId":id}));
        }
        let returned = saved.len();
        let message = match (returned, error) {
            (0, Some(err)) => format!("Could not bring back dictations. {err}"),
            (n, Some(err)) => format!("Restored {n} before the transfer stopped. {err}"),
            (0, None) => "No new dictations to bring back.".to_owned(),
            (1, None) => "Brought back one dictation to this computer.".to_owned(),
            (n, None) => format!("Brought back {n} dictations to this computer."),
        };
        Ok(BringBackRemoteDictationsResult { returned, message })
    }

    // -----------------------------------------------------------------------
    // 2.4 Walkthrough Disk Persistence, Real Snap Capture, Markup & AI Write-up
    // -----------------------------------------------------------------------

    pub fn edit_walkthrough_prompt(
        &self,
        edit: wt_library::PromptEdit,
    ) -> ControllerResult<wt_library::PromptState> {
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            wt_library::PromptState::apply(&mut next.walkthroughs, edit)?;
            Ok(next)
        })?;
        Ok(wt_library::PromptState::read(
            &self.core_settings_snapshot().walkthroughs,
        ))
    }

    pub fn walkthrough_retention(&self) -> wt_library::RetentionPolicy {
        wt_library::RetentionPolicy::read(&self.save_folders().captures)
    }

    /// Share the same exclusion as document publication and capture storage
    /// moves. Never rebuild the in-memory list over a live session.
    pub fn prune_walkthroughs(
        &self,
        change: Option<(&wt_library::RetentionPolicy, u32)>,
    ) -> ControllerResult<wt_library::PruneReport> {
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;
        let _publish = self.walkthrough_publish.try_lock().map_err(|_| {
            ControllerError::Busy(
                "A walkthrough is being saved. Try again when it finishes.".into(),
            )
        })?;
        let root = self.save_folders().captures;
        let report = match change {
            Some((expected, days)) => expected.change(&root, days)?,
            None => wt_library::prune_report(&root, None),
        };
        if !report.removed.is_empty() {
            let deleted: std::collections::HashSet<_> = report.removed.iter().collect();
            self.walkthroughs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|item| !deleted.contains(&item.detail.id));
            self.emit_ui_event("walkthrough:removed", json!({"ids":report.removed}));
        }
        Ok(report)
    }

    pub(crate) fn walkthrough_folder(&self, id: &str) -> PathBuf {
        self.save_folders().captures.join(id)
    }

    /// Read one preview on demand. The compact manifest has no image bytes,
    /// and listing recent sessions should not serialize an entire storyboard.
    pub fn walkthrough_preview(
        &self,
        id: &str,
        shot_id: Option<&str>,
    ) -> Option<UiWalkthroughShot> {
        self.walkthrough_preview_for_display(id, shot_id, false)
    }

    pub fn walkthrough_preview_for_display(
        &self,
        id: &str,
        shot_id: Option<&str>,
        thumbnail: bool,
    ) -> Option<UiWalkthroughShot> {
        if Path::new(id).file_name()?.to_str()? != id {
            return None;
        }
        let mut shot = {
            let list = self
                .walkthroughs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = list.iter().find(|w| w.detail.id == id)?;
            let shots = &entry.detail.shots;
            let mut shot = match shot_id {
                Some(key) => shots.iter().find(|s| s.id == key),
                None => shots.iter().find(|s| s.included).or_else(|| shots.first()),
            }?
            .clone();
            if thumbnail
                && let Some((key, url)) = &entry.latest_thumbnail
                && key == &shot.id
            {
                shot.image_data_url = Some(url.clone());
            }
            shot
        };
        if shot.image_data_url.is_none()
            && let Some(name) = shot
                .image_path
                .as_deref()
                .and_then(|path| Path::new(path).file_name()?.to_str())
            && name.starts_with("shot-")
            && name.ends_with(".png")
            && let Ok(file) =
                ow_walkthrough::storage::local_file(&self.walkthrough_folder(id), name)
            && let Ok(bytes) = fs::read(file)
            && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        {
            let preview = if thumbnail {
                RgbaImage::from_png_bytes(&bytes)
                    .ok()?
                    .walkthrough_thumbnail()
                    .ok()?
            } else {
                None
            };
            shot.image_data_url = Some(format!(
                "data:image/png;base64,{}",
                encode_base64(preview.as_deref().unwrap_or(&bytes))
            ));
        }
        Some(shot)
    }

    pub(crate) fn persist_walkthrough_detail(&self, detail: &UiWalkthroughDetail) {
        if let Err(err) = detail.save_metadata(&self.walkthrough_folder(&detail.id)) {
            warn!("Could not save walkthrough metadata: {err}");
        }
    }

    pub(crate) fn load_persisted_walkthroughs(root: &Path) -> Vec<StoredWalkthrough> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(root) else {
            return out;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir()
                && let Ok(detail) = UiWalkthroughDetail::load(&dir)
            {
                out.push(StoredWalkthrough {
                    latest_thumbnail: None,
                    observer: None,
                    writeup_style: None,
                    detail,
                    session: None,
                    recorder: None,
                    recording_guard: None,
                });
            }
        }
        out.sort_by(|a, b| b.detail.created_at.cmp(&a.detail.created_at));
        out
    }

    pub fn take_screenshot(&self) -> ControllerResult<()> {
        self.request_snap(ow_walkthrough::snap_session::Source::Shortcut, None, None)
    }

    /// Resolve the destination once. A late request must never enter a different guide.
    pub fn request_snap(
        &self,
        source: ow_walkthrough::snap_session::Source,
        expected: Option<&str>,
        choice: Option<ow_core::WalkthroughSnapMode>,
    ) -> ControllerResult<()> {
        let recording = self
            .list_walkthroughs()
            .into_iter()
            .find(|w| matches!(w.status.as_str(), "capturing" | "paused"));
        if recording.as_ref().is_some_and(|w| w.status == "paused")
            || expected.is_some_and(|id| recording.as_ref().is_none_or(|w| w.id != id))
        {
            return Err(ControllerError::Busy(
                "Start or resume the walkthrough to take a screenshot.".into(),
            ));
        }
        if let Some(mode) = choice {
            if recording.is_none() {
                return Err(ControllerError::Busy("No active walkthrough.".into()));
            }
            self.commit_core_settings(|current| {
                let mut next = current.clone();
                next.walkthroughs.walkthrough_snap_mode = mode;
                Ok(next)
            })?;
        }
        let req = ow_walkthrough::snap_session::Request::new(
            recording.map(|w| w.id),
            source,
            self.core_settings_snapshot()
                .walkthroughs
                .walkthrough_snap_mode,
            choice,
        );
        self.emit_ui_event("snap:requested", json!(req));
        Ok(())
    }

    /// Only a confirmed, already-frozen selection enters the storyboard.
    pub fn keep_snap(&self, id: &str, data_url: &str) -> ControllerResult<UiWalkthroughDetail> {
        let bytes = decode_base64(data_url).map_err(ControllerError::InvalidInput)?;
        let image = RgbaImage::from_png_bytes(&bytes)?;
        self.capture_shot(id, || Ok(image), true)
    }

    pub fn standalone_snapshot(
        &self,
        region: Option<CaptureRegionInput>,
    ) -> ControllerResult<String> {
        Ok(format!(
            "data:image/png;base64,{}",
            encode_base64(&self.capture_frame(region)?.to_png_bytes()?)
        ))
    }

    pub(crate) fn capture_frame(
        &self,
        region: Option<CaptureRegionInput>,
    ) -> ControllerResult<RgbaImage> {
        let rect = match region {
            Some(r) if r.width > 0 && r.height > 0 => CaptureRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            },
            _ => {
                let monitors = self.screen_capture.list_monitors().unwrap_or_default();
                monitors
                    .into_iter()
                    .find(|m| m.is_primary)
                    .map(|m| m.bounds)
                    .unwrap_or(CaptureRect {
                        x: 0,
                        y: 0,
                        width: 1280,
                        height: 720,
                    })
            }
        };

        let frame = self
            .screen_capture
            .grab_region(rect)
            .map_err(ControllerError::Platform)?;
        Ok(RgbaImage::from_rgba(frame.width, frame.height, frame.rgba)?)
    }

    /// Capture a real desktop screenshot via `ow_platform::capture::ScreenCapturePort`, save PNG to
    /// the walkthrough folder, attach it to the storyboard, and return the updated detail.
    pub fn capture_walkthrough_shot(
        &self,
        id: &str,
        region: Option<CaptureRegionInput>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        self.capture_shot(id, || self.capture_frame(region), false)
    }

    pub(crate) fn capture_drawing(
        &self,
        id: &str,
        shot: ow_walkthrough::live::Shot,
    ) -> ControllerResult<UiWalkthroughDetail> {
        self.capture_shot(
            id,
            || {
                let monitors = self
                    .screen_capture
                    .list_monitors()
                    .map_err(ControllerError::Platform)?;
                if !monitors.iter().any(|m| {
                    m.name == shot.display_name
                        && crate::snap_windows::geometry(m.bounds) == shot.display
                }) {
                    return Err(ControllerError::Busy(
                        "The display layout changed. Select the capture area again.".into(),
                    ));
                }
                let mut image =
                    self.capture_frame(Some(crate::snap_windows::region(shot.bounds)))?;
                shot.paint(&mut image);
                Ok(image)
            },
            true,
        )
    }

    /// Live controls never need the full-resolution PNG over IPC.
    pub(crate) fn capture_live_shot(
        &self,
        id: &str,
        region: Option<CaptureRegionInput>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        self.capture_shot(id, || self.capture_frame(region), true)
    }

    fn capture_shot(
        &self,
        id: &str,
        frame: impl FnOnce() -> ControllerResult<RgbaImage>,
        thumbnail: bool,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = list
            .iter_mut()
            .find(|w| w.detail.id == id)
            .ok_or_else(|| ControllerError::NotFound(format!("Walkthrough `{id}` not found")))?;
        if entry.recorder.is_none() || entry.detail.status != "capturing" {
            return Err(ControllerError::Busy(
                "Start or resume the walkthrough before capturing a screenshot.".into(),
            ));
        }
        let prev_ts = entry
            .detail
            .shots
            .iter()
            .map(|s| s.timestamp_sec)
            .fold(0.0, f64::max);
        let timestamp_sec = entry
            .recorder
            .as_ref()
            .map_or(prev_ts, |r| r.elapsed_seconds().max(prev_ts));
        let frame = frame()?;
        let png_bytes = frame.to_png_bytes()?;

        let window_title = self
            .focus_context
            .capture_focus()
            .ok()
            .flatten()
            .map(|f| {
                if !f.window_title.trim().is_empty() {
                    f.window_title
                } else if !f.app_name.trim().is_empty() {
                    f.app_name
                } else {
                    "Desktop Capture".to_owned()
                }
            })
            .unwrap_or_else(|| "Desktop Capture".to_owned());

        let step_number = (entry.detail.shots.len() + 1) as u32;
        let shot_id = format!("shot-{}", Uuid::new_v4());
        let small = if thumbnail {
            frame.walkthrough_thumbnail()?
        } else {
            None
        };
        let data_url = format!(
            "data:image/png;base64,{}",
            encode_base64(small.as_deref().unwrap_or(&png_bytes))
        );
        let shot_path = entry
            .session
            .as_mut()
            .ok_or_else(|| ControllerError::Busy("No capture session".into()))?
            .add_png(&png_bytes, timestamp_sec)?
            .ok_or_else(|| {
                ControllerError::Busy("This walkthrough is no longer recording.".into())
            })?
            .path;
        entry.detail.duration_sec = entry.detail.duration_sec.max(timestamp_sec.ceil() as u64);
        let shot = UiWalkthroughShot {
            id: shot_id,
            step_number,
            timestamp_sec,
            title: format!("Step {step_number}"),
            narration: String::new(),
            agent_notes: Vec::new(),
            window_title,
            annotation_summary: "Original capture".to_owned(),
            aspect_color: "linear-gradient(135deg, rgba(10,132,255,0.18), rgba(48,209,88,0.14))"
                .to_owned(),
            included: true,
            image_data_url: None,
            image_path: Some(shot_path.display().to_string()),
        };
        // The panel and main window request the same new thumbnail. Share
        // only the latest one, keeping native memory bounded for long guides.
        entry.latest_thumbnail = thumbnail.then(|| (shot.id.clone(), data_url.clone()));
        entry.detail.shots.push(shot);
        entry.detail.shot_count = entry.detail.shots.iter().filter(|s| s.included).count();
        // Keep the full PNG on disk. Only the new frame travels back on the
        // capture command, so a long recording does not resend every prior PNG.
        let mut detail = entry.detail.clone();
        // Do not expose the new count until the atomic checkpoint is closed.
        // Immediate Cancel must never race the checkpoint's temporary file.
        self.persist_walkthrough_detail(&detail);
        drop(list);
        if let Some(last) = detail.shots.last_mut() {
            last.image_data_url = Some(data_url);
        }
        self.publish_event(
            ow_core::AppEvent::WalkthroughShotAdded {
                job_id: ow_core::JobId::from(detail.id.clone()),
                shot_count: u32::try_from(detail.shot_count).unwrap_or(u32::MAX),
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

    pub fn edit_walkthrough_board(
        &self,
        id: &str,
        edit: ow_walkthrough::desktop::LiveBoardEdit,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = list
            .iter_mut()
            .find(|w| w.detail.id == id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        let session = entry
            .session
            .as_mut()
            .filter(|_| entry.recorder.is_some())
            .ok_or_else(|| {
                ControllerError::Busy("This walkthrough is no longer recording.".into())
            })?;
        entry.detail.edit_live_board(session, edit)?;
        entry
            .latest_thumbnail
            .take_if(|(id, _)| !entry.detail.shots.iter().any(|s| &s.id == id));
        let detail = entry.detail.clone();
        self.persist_walkthrough_detail(&detail);
        drop(list);
        self.emit_ui_event(
            "walkthrough:updated",
            json!({
                "walkthroughId":id, "shotCount":detail.shot_count, "status":detail.status
            }),
        );
        Ok(detail)
    }

    /// Persist annotated PNG markup for a walkthrough shot onto disk so exports embed it.
    pub fn save_walkthrough_shot_markup(
        &self,
        id: &str,
        shot_id: &str,
        image_data_url: String,
        annotation_summary: String,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let png_bytes = decode_base64(&image_data_url)
            .map_err(|e| ControllerError::InvalidInput(format!("invalid PNG data URL: {e}")))?;
        if !png_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(ControllerError::InvalidInput(
                "Expected a PNG screenshot".into(),
            ));
        }
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folder = self.walkthrough_folder(id);
        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Err(ControllerError::NotFound(format!(
                "Walkthrough `{id}` not found"
            )));
        };
        entry.detail.require_editable()?;
        let Some(shot) = entry.detail.shots.iter_mut().find(|s| s.id == shot_id) else {
            return Err(ControllerError::NotFound(format!(
                "Shot `{shot_id}` not found"
            )));
        };
        let out_path =
            wt_storage::save_frame(&folder, shot.step_number.saturating_add(1), &png_bytes)?;
        entry.latest_thumbnail = None;
        shot.image_data_url = None;
        shot.image_path = Some(out_path.display().to_string());
        shot.annotation_summary = annotation_summary;
        let mut detail = entry.detail.clone();
        drop(list);
        if detail.status == "ready" {
            let spoken = detail.publish(&folder, &self.core_settings_snapshot().walkthroughs)?;
            detail.refresh_spoken(&spoken)?;
            if let Some(entry) = self
                .walkthroughs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter_mut()
                .find(|w| w.detail.id == id)
            {
                entry.detail.clone_from(&detail);
            }
        }
        detail.save_metadata(&folder)?;
        if let Some(shot) = detail.shots.iter_mut().find(|s| s.id == shot_id) {
            shot.image_data_url = Some(image_data_url);
        }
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

    pub fn hold_walkthrough_note(&self, id: &str, held: bool) -> ControllerResult<()> {
        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Err(ControllerError::NotFound("Walkthrough not found".into()));
        };
        let Some((session, recorder)) = entry.session.as_mut().zip(entry.recorder.as_ref()) else {
            return Err(ControllerError::Busy(
                "This walkthrough is no longer recording.".into(),
            ));
        };
        let at = recorder.elapsed_seconds();
        if !held {
            session.release_note(at);
        } else if entry.detail.notes_enabled && entry.detail.status == "capturing" {
            session.hold_note(at);
        } else {
            return Err(ControllerError::Busy(
                "Start a walkthrough with Write-up on to record a note.".into(),
            ));
        }
        drop(list);
        self.emit_note_state(id, held, at);
        Ok(())
    }

    fn emit_note_state(&self, id: &str, held: bool, at: f64) {
        self.emit_ui_event(
            "walkthrough:note",
            json!({"walkthroughId": id, "held": held, "atSec": at}),
        );
    }

    pub fn pause_walkthrough(
        &self,
        id: &str,
        paused: bool,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Ok(None);
        };
        if entry.recorder.is_none() {
            return Err(ControllerError::Busy(
                "This walkthrough is no longer recording.".into(),
            ));
        }
        let mut release_at = None;
        if let Some(ref mut sess) = entry.session {
            if paused {
                if let Some(r) = entry.recorder.as_mut() {
                    let at = r.elapsed_seconds();
                    sess.release_note(at);
                    release_at = Some(at);
                    r.pause();
                }
                sess.pause()?;
                entry.detail.status = "paused".into();
            } else {
                sess.resume()?;
                if let Some(r) = entry.recorder.as_mut() {
                    r.resume();
                }
                entry.detail.status = "capturing".into();
            }
        }
        if let Some(observer) = &entry.observer {
            observer.timer.set_paused(paused);
        }
        entry.detail.status = if paused {
            "paused".to_owned()
        } else {
            "capturing".to_owned()
        };
        if let Some(recorder) = &entry.recorder {
            entry.detail.duration_sec = recorder.elapsed_seconds() as u64;
        }
        let detail = entry.detail.clone();
        self.persist_walkthrough_detail(&detail);
        drop(list);
        if let Some(at) = release_at {
            self.emit_note_state(id, false, at);
        }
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

    pub fn cancel_walkthrough(&self, id: &str) -> ControllerResult<bool> {
        self.discard_walkthrough(id, true)
    }

    fn discard_walkthrough(&self, id: &str, recording_only: bool) -> ControllerResult<bool> {
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pos) = list.iter().position(|w| w.detail.id == id) else {
            return Ok(false);
        };
        let removed = &mut list[pos];
        if recording_only && removed.recorder.is_none() {
            return Ok(false);
        }
        let folder = self.walkthrough_folder(id);
        if removed.recorder.is_some()
            && removed
                .session
                .as_ref()
                .is_some_and(|s| s.is_continuation())
        {
            removed.observer = None;
            if let Some(mut recorder) = removed.recorder.take() {
                recorder.cancel()?;
            }
            removed.recording_guard = None;
            let _ = fs::remove_dir(ow_audio::journal::recovery_directory(
                &folder.join(wt_storage::AUDIO_NAME),
            ));
            if let Some(mut session) = removed.session.take() {
                session.discard()?;
            }
            let mut restored = UiWalkthroughDetail::load(&folder)?;
            restored.reference.clone_from(&removed.detail.reference);
            removed.detail = restored.clone();
            removed.writeup_style = None;
            self.persist_walkthrough_detail(&restored);
            drop(list);
            self.event_emitter.emit(
                "walkthrough:updated",
                json!({
                    "walkthroughId": id, "shotCount": restored.shot_count, "status": restored.status
                }),
            );
            return Ok(true);
        }
        removed.observer = None;
        if let Some(mut recorder) = removed.recorder.take() {
            recorder.cancel()?;
        }
        if let Some(ref mut sess) = removed.session {
            sess.end();
        }
        if removed.detail.status != "ready" {
            removed.detail.status = "interrupted".into();
        }
        removed.recording_guard = None;
        if folder.exists() {
            // Acknowledged or canceled journals leave their empty parent behind.
            // remove_dir refuses nonempty directories, including recoverable audio.
            let _ = fs::remove_dir(ow_audio::journal::recovery_directory(
                &folder.join(wt_storage::AUDIO_NAME),
            ));
            if wt_library::legacy_id(id) {
                let _ = fs::remove_dir(ow_audio::journal::recovery_directory(
                    &folder.join("narration.wav"),
                ));
            }
            wt_library::delete_entry(&folder)?;
        }
        list.remove(pos);
        drop(list);
        self.emit_ui_event("walkthrough:removed", json!({"ids":[id]}));
        self.event_emitter.emit(
            "walkthrough:updated",
            json!({
                "walkthroughId": id,
                "shotCount": 0,
                "status": "ready",
            }),
        );
        Ok(true)
    }

    pub fn delete_walkthrough(&self, id: &str) -> ControllerResult<bool> {
        self.discard_walkthrough(id, false)
    }

    /// Generate a new versioned write-up (`Version N of M`) via `ow_walkthrough::write_up` + `ow-ai`.
    pub(crate) fn write_walkthrough_version(
        &self,
        id: &str,
        style: String,
        custom_prompt: Option<String>,
        cancel: AiCancelToken,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        if cancel.is_cancelled() {
            return Err(ControllerError::Busy("canceled".into()));
        }
        let snapshot = {
            let list = self
                .walkthroughs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            list.iter()
                .find(|w| w.detail.id == id)
                .map(|w| w.detail.clone())
        };
        let Some(wt) = snapshot else {
            return Ok(None);
        };
        wt.require_editable()?;

        let folder = self.walkthrough_folder(id);
        let prefs = self.core_settings_snapshot().walkthroughs;
        let styles = wt_library::load_styles(&prefs);
        let instructions = custom_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if style == "Default" || style == "Your own" || style == "Walkthrough" {
                    Some(prefs.walkthrough_write_up_instructions.as_str()).filter(|s| !s.is_empty())
                } else {
                    None
                }
            })
            .or_else(|| wt_library::style_named(&style, &styles).map(|s| s.instructions.as_str()))
            .unwrap_or(&style)
            .to_owned();
        let (spoken, doc) = {
            let _publish = self
                .walkthrough_publish
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let spoken = wt.result(&folder, Some(1), &prefs)?;
            (spoken, wt_storage::load_document(&folder)?)
        };
        let shots: Vec<_> = doc.sections.iter().filter_map(|s| s.shot.clone()).collect();
        let names: Vec<_> = shots
            .iter()
            .map(|p| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let notes = wt_library::held_notes(&doc)
            .into_iter()
            .map(|n| (n.text, n.section))
            .collect();
        let markdown = fs::read_to_string(&spoken.markdown)?;
        let follow_notes = prefs.walkthrough_write_up_notes;
        let duration_s = doc.duration_s;
        let (generated_md, look) = if prefs.walkthrough_write_up_agent == REMOTE_HOST {
            let job = RemoteWriteUp {
                markdown,
                instructions,
                follow_notes,
                duration_s,
                shots,
                notes,
            };
            let host = Arc::clone(&self.remote_ai);
            let done =
                run_future_sync(
                    async move { host.write_up_cancellable(job, cancel.cancelled()).await },
                )
                .ok_or_else(|| ControllerError::Busy("OpenWhisper is shutting down.".to_owned()))?
                .map_err(writeup_error)?;
            (
                parse_document_text(done["markdown"].as_str().unwrap_or_default(), &names).0,
                serde_json::from_value(done["look"].clone()).unwrap_or_default(),
            )
        } else {
            let job = ow_remote::ai_host::WriteUpJob {
                folder: folder.clone(),
                markdown,
                instructions,
                follow_notes,
                duration_s,
                shots: names,
                notes,
            };
            let runner = self.agent_runner();
            let agent = prefs.walkthrough_write_up_agent;
            let done = run_future_sync(async move {
                crate::host_ai::write_document(runner, &agent, job, cancel).await
            })
            .ok_or_else(|| ControllerError::Busy("OpenWhisper is shutting down.".into()))?
            .map_err(writeup_error)?;
            (
                done.markdown,
                wt_storage::Look {
                    text_color: done.text_color,
                    heading_color: done.heading_color,
                    font: done.font,
                },
            )
        };
        if generated_md.trim().is_empty() {
            return Err(ControllerError::Busy(
                "The agent returned an empty document".into(),
            ));
        }
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.get_walkthrough_detail(id).as_ref() != Some(&wt) {
            return Err(ControllerError::Busy(
                "The guide changed during the write-up. Try again.".into(),
            ));
        }
        self.finish_writeup_operation()?;
        publish_write_up(
            &spoken,
            &generated_md,
            &look,
            prefs.walkthrough_page_size,
            None,
            true,
        )?;
        let mut list = self
            .walkthroughs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Ok(None);
        };
        if entry.detail.writeup_versions.is_empty() {
            entry
                .detail
                .writeup_versions
                .push(UiWalkthroughWriteupVersion {
                    version: 1,
                    style: "As-spoken".to_owned(),
                    created_at: entry.detail.created_at.clone(),
                    markdown: entry.detail.writeup_markdown.clone(),
                });
        }
        let next_ver = (entry.detail.writeup_versions.len() + 1) as u32;
        entry
            .detail
            .writeup_versions
            .push(UiWalkthroughWriteupVersion {
                version: next_ver,
                style,
                created_at: Utc::now().to_rfc3339(),
                markdown: generated_md.clone(),
            });
        entry.detail.active_writeup_version = Some(next_ver);
        entry.detail.writeup_markdown = generated_md;
        let detail = entry.detail.clone();
        drop(list);

        self.persist_walkthrough_detail(&detail);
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

    /// Export walkthrough to PDF, DOCX, or Markdown embedding real captured/annotated PNG shots.
    pub fn export_walkthrough_aligned(
        &self,
        id: &str,
        format: &str,
        output_path: Option<String>,
        version: Option<u32>,
    ) -> ControllerResult<WalkthroughExportOutcome> {
        let _publish = self
            .walkthrough_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound(format!("Walkthrough `{id}` not found")))?;
        let result = detail.result(
            &self.walkthrough_folder(id),
            version,
            &self.core_settings_snapshot().walkthroughs,
        )?;
        Ok(detail.export(&result, format, output_path.as_deref())?)
    }

    // -----------------------------------------------------------------------
    // 2.5 Meeting Live Controls, Edits, Export, Reports, Reruns, Q&A & Recovery
    // -----------------------------------------------------------------------

    pub fn pause_meeting(&self, id: &str) -> ControllerResult<Option<UiMeetingDetail>> {
        if self.meeting_engine.active_meeting_id().as_deref() == Some(id) {
            self.meeting_engine.pause()?;
            self.publish_event(
                ow_core::AppEvent::MeetingPaused {
                    meeting_id: id.to_owned(),
                },
                None,
            );
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": "paused" }),
            );
        }
        self.get_meeting_detail(id)
    }

    pub fn resume_meeting(&self, id: &str) -> ControllerResult<Option<UiMeetingDetail>> {
        if self.meeting_engine.active_meeting_id().as_deref() == Some(id) {
            self.meeting_engine.resume()?;
            self.publish_event(
                ow_core::AppEvent::MeetingResumed {
                    meeting_id: id.to_owned(),
                },
                None,
            );
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": "live" }),
            );
        }
        self.get_meeting_detail(id)
    }

    /// Toggle AI insights mid-meeting with fresh per-meeting consent (`a24-insights-on-after-approval`).
    pub async fn set_meeting_insights_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> ControllerResult<SetMeetingInsightsResult> {
        if self.meeting_engine.active_meeting_id().as_deref() != Some(id) {
            return Err(ControllerError::InvalidInput(
                "AI insights can only be toggled on the active live meeting.".to_owned(),
            ));
        }
        if !enabled {
            self.meeting_engine.set_cloud_enabled(false)?;
            self.publish_meeting_insights(id, false);
            return Ok(SetMeetingInsightsResult {
                enabled: false,
                message: "AI insights turned off for this meeting.".to_owned(),
            });
        }

        let dest = self.configured_meeting_insights_destination();
        match self
            .meeting_engine
            .enable_live_intelligence(dest, false)
            .await
        {
            Ok(_) => {
                self.publish_meeting_insights(id, true);
                Ok(SetMeetingInsightsResult {
                    enabled: true,
                    message: "AI insights enabled for this meeting.".to_owned(),
                })
            }
            Err(err) => Ok(SetMeetingInsightsResult {
                enabled: false,
                message: err.to_string(),
            }),
        }
    }

    pub(crate) fn publish_meeting_insights(&self, id: &str, enabled: bool) {
        if self.meeting_engine.active_meeting_id().as_deref() != Some(id) {
            return;
        }
        let status = match self.meeting_engine.lifecycle_state() {
            ow_core::MeetingState::Paused => "paused",
            ow_core::MeetingState::Ending | ow_core::MeetingState::Finalizing => "processing",
            ow_core::MeetingState::Ended => "completed",
            _ => "live",
        };
        self.meeting_insights_flags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_owned(), enabled);
        self.event_emitter.emit(
            "meeting:updated",
            json!({ "meetingId": id, "status": status, "hasInsights": enabled }),
        );
    }

    /// Say who spoke one line, adding the person when the meeting does not know them yet.
    fn assign_line_speaker(&self, meeting: &str, line: &str, name: &str) -> ControllerResult<()> {
        if name.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Enter who said it.".to_owned(),
            ));
        }
        let known = self
            .meetings_repo
            .list_speakers(meeting)?
            .into_iter()
            .find(|s| s.display_name.eq_ignore_ascii_case(name));
        let speaker = match known {
            Some(speaker) => speaker,
            None => self.meetings_repo.upsert_speaker(UpsertSpeaker {
                meeting_id: meeting.to_owned(),
                speaker_key: format!("p_{}", &Uuid::new_v4().simple().to_string()[..12]),
                display_name: name.to_owned(),
                role: "participant".to_owned(),
                is_provisional: false,
                color: None,
            })?,
        };
        self.meetings_repo.assign_segment_speaker(
            line,
            Some(&speaker.id),
            Some(&speaker.display_name),
            true,
        )?;
        Ok(())
    }

    /// Edit a meeting's title, notes, one transcript line, or a speaker's name throughout.
    pub fn update_meeting(
        &self,
        id: &str,
        patch: MeetingUpdatePatch,
    ) -> ControllerResult<Option<UiMeetingDetail>> {
        if self.refinalize_coordinator.is_busy(id) {
            return Err(ControllerError::Busy(
                "Wait for processing to finish before editing this meeting.".into(),
            ));
        }
        let Some(saved) = self.meetings_repo.get(id)? else {
            return Ok(None);
        };
        let live = self.meeting_engine.active_meeting_id().as_deref() == Some(id);
        if let Some(edit) = patch.reader_edit {
            if live
                || patch.title.is_some()
                || patch.notes.is_some()
                || patch.rename_speaker.is_some()
                || patch.edit_line.is_some()
                || patch.add_live_note.is_some()
                || patch.meeting_brief.is_some()
            {
                return Err(ControllerError::InvalidInput(
                    "Reader edits require a saved meeting and a single draft.".into(),
                ));
            }
            ow_meeting::state::reader::save(&self.meetings_repo, &saved, &edit)?;
            let detail = self.get_meeting_detail(id)?;
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": "completed" }),
            );
            return Ok(detail);
        }
        if live && patch.notes.is_some() {
            return Err(ControllerError::InvalidInput(
                "Use a timestamped note while recording.".into(),
            ));
        }
        if patch.add_live_note.is_some()
            || patch.meeting_brief.is_some()
            || (live && patch.title.is_some())
        {
            self.meeting_engine.edit_live_meeting(
                id,
                patch.title.as_deref(),
                patch.meeting_brief.as_deref(),
                patch.add_live_note.as_deref(),
            )?;
        } else if let Some(title) = patch.title
            && !title.trim().is_empty()
        {
            self.meetings_repo.rename(id, title.trim())?;
        }
        if let Some(notes) = patch.notes {
            self.meetings_repo.save_user_notes(id, &notes)?;
        }

        if let Some(rename) = patch.rename_speaker
            && !rename.from.trim().is_empty()
            && !rename.to.trim().is_empty()
        {
            let speakers = self.meetings_repo.list_speakers(id).unwrap_or_default();
            for sp in speakers {
                if sp.display_name.eq_ignore_ascii_case(rename.from.trim())
                    || sp.speaker_key.eq_ignore_ascii_case(rename.from.trim())
                {
                    let _ = self.meetings_repo.rename_speaker(&sp.id, rename.to.trim());
                }
            }
        }

        if let Some(edit) = patch.edit_line {
            let known = self.meetings_repo.list_segments(id)?;
            if !known.iter().any(|s| s.id == edit.id) {
                return Err(ControllerError::NotFound(
                    "This meeting changed while you were editing. Reload it first.".to_owned(),
                ));
            }
            if let Some(text) = edit.text {
                self.meetings_repo
                    .update_segment_text(&edit.id, text.trim())?;
            }
            if let Some(name) = edit.speaker.map(|s| s.trim().to_owned()) {
                self.assign_line_speaker(id, &edit.id, &name)?;
            }
        }

        let detail = self.get_meeting_detail(id)?;
        let status = detail
            .as_ref()
            .map(|d| d.status.as_str())
            .unwrap_or("completed");
        self.event_emitter.emit(
            "meeting:updated",
            json!({ "meetingId": id, "status": status }),
        );
        Ok(detail)
    }

    /// Delete a local meeting and its spool directory (`a28-delete-keeps-host-copy`).
    pub fn delete_meeting(&self, id: &str) -> ControllerResult<bool> {
        if self.refinalize_coordinator.is_busy(id) {
            return Err(ControllerError::Busy(
                "Wait for processing to finish before deleting this meeting.".into(),
            ));
        }
        if self.meeting_engine.active_meeting_id().as_deref() == Some(id) {
            return Err(ControllerError::Busy(
                "Stop the active meeting before deleting it.".to_owned(),
            ));
        }
        if let Some(key) = ow_db::host_index::source(
            &self.database,
            ow_core::host_records::HostedKind::Meeting,
            id,
        )? {
            return self
                .remote_host_record_store
                .delete_indexed(&key)
                .map_err(|e| ControllerError::InvalidInput(e.to_string()));
        }
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Meeting)?;
        let _claim = self.refinalize_coordinator.claim(id)?;
        let Some(meeting) = self.meetings_repo.get(id)? else {
            return Ok(false);
        };
        let deleted = delete_local_meeting(
            &self.meeting_folders()?,
            &self.meetings_repo,
            id,
            meeting
                .spool_dir
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(std::path::Path::new),
        )?;
        if deleted {
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": "completed", "deleted": true }),
            );
        }
        Ok(deleted)
    }

    fn build_meeting_state_for_export(&self, m: &StoredMeeting) -> MeetingState {
        let mut state = MeetingStateStore::open_from_db(Arc::clone(&self.meetings_repo), &m.id)
            .map(|store| store.snapshot())
            .unwrap_or_else(|_| MeetingState::new(&m.id, &m.title));
        if state.rolling_summary.is_empty() {
            state.rolling_summary.clone_from(&m.summary);
        }
        state.edited_notes = ow_meeting::state::editable_notes(m, &state.topic);
        state
    }

    fn stored_segments_for_meeting(&self, id: &str) -> ControllerResult<Vec<StoredSegment>> {
        let raw = self.meetings_repo.list_segments(id)?;
        let keys = ow_meeting::state::speaker_keys(&self.meetings_repo, id)?;
        Ok(raw
            .into_iter()
            .enumerate()
            .map(|(idx, seg)| StoredSegment {
                id: seg.id,
                seq: (idx + 1) as i64,
                start_s: seg.start_ms as f64 / 1000.0,
                end_s: seg.end_ms as f64 / 1000.0,
                text: seg.text,
                channel: seg.channel,
                speaker_participant_id: seg.speaker_id.and_then(|id| keys.get(&id).cloned()),
                speaker_label: seg.speaker_label,
                speaker_pinned: false,
                speaker_source: "local".to_owned(),
            })
            .collect())
    }

    /// Export a meeting as Markdown, Transcript TXT, JSON, or ZIP archive (`ow_meeting::export`).
    pub fn export_meeting(
        &self,
        id: &str,
        format: &str,
        output_path: Option<String>,
    ) -> ControllerResult<MeetingExportOutcome> {
        let m = self
            .meetings_repo
            .get_by_origin(id, ow_db::OriginFilter::All)?
            .ok_or_else(|| ControllerError::NotFound(format!("Meeting `{id}` not found")))?;
        let segments = self.stored_segments_for_meeting(id)?;
        let state = self.build_meeting_state_for_export(&m);

        let fmt_lower = format.trim().to_ascii_lowercase();
        let safe_title = sanitize_filename(&m.title);
        let export_dir = self.save_folders().meetings.join("exports");
        fs::create_dir_all(&export_dir)?;

        if fmt_lower == "zip" {
            let dest = output_path
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| export_dir.join(format!("{safe_title}.zip")));
            let _count = export_bulk_zip(&[(state, segments)], MeetingExportFmt::Markdown, &dest)?;
            let bytes_written = fs::metadata(&dest).map_or(0, |meta| meta.len());
            let file_name = dest
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("{safe_title}.zip"));
            return Ok(MeetingExportOutcome {
                meeting_id: m.id,
                format: "zip".to_owned(),
                output_path: dest.display().to_string(),
                file_name,
                bytes_written,
                content: None,
            });
        }

        let export_fmt = MeetingExportFmt::parse(&fmt_lower).ok_or_else(|| {
            ControllerError::InvalidInput(format!("Unsupported meeting export format: {format}"))
        })?;
        let ext = match export_fmt {
            MeetingExportFmt::Markdown => "md",
            MeetingExportFmt::Txt => "txt",
            MeetingExportFmt::Json => "json",
        };
        let content = export_meeting(export_fmt, &state, &segments)?;
        let dest = output_path
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| export_dir.join(format!("{safe_title}.{ext}")));
        fs::write(&dest, content.as_bytes())?;
        let file_name = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{safe_title}.{ext}"));

        Ok(MeetingExportOutcome {
            meeting_id: m.id,
            format: ext.to_owned(),
            output_path: dest.display().to_string(),
            file_name,
            bytes_written: content.len() as u64,
            content: Some(content),
        })
    }

    pub(crate) fn report_runner(
        &self,
        dest: &ConsentDestination,
    ) -> ControllerResult<CustomReportRunner> {
        match dest.kind.as_str() {
            "external_mcp" => {
                let bus = self.event_bus().clone();
                let emitter = self.event_emitter.clone();
                Ok(CustomReportRunner::external(move |event| {
                    emitter.emit(
                        "openwhisper://event",
                        bus.publish_app_event(event).to_wire_value(),
                    );
                }))
            }
            "installed_agent" => Ok(CustomReportRunner::installed(
                self.agent_runner(),
                &dest.provider_id,
                &dest.model,
            )),
            REMOTE_HOST => Ok(CustomReportRunner::paired(Arc::new(
                crate::remote_ai::NotesLink::new(&self.remote_ai, dest)?,
            ))),
            "builtin_llm" => {
                let (profile, key) = crate::meeting_runtime::notes_model(
                    dest,
                    &self.core_settings_snapshot(),
                    self.credential_store.as_ref(),
                )?;
                let client = self.llm_client.clone().ok_or_else(|| {
                    ControllerError::InvalidInput(
                        "Configure a meeting model before requesting a report.".into(),
                    )
                })?;
                Ok(CustomReportRunner::new(client, profile, key, &dest.model))
            }
            _ => Err(ControllerError::InvalidInput(
                "No report writer configured.".into(),
            )),
        }
    }

    pub(crate) fn local_report_runner(
        &self,
        id: &str,
        dest: &ConsentDestination,
    ) -> ControllerResult<Arc<CustomReportRunner>> {
        Ok(Arc::new(
            self.report_runner(dest)?
                .with_sources(self.build_meeting_read_sources(id)),
        ))
    }

    /// Generate a custom report for a meeting with fresh desktop consent.
    pub async fn generate_meeting_report(
        &self,
        id: &str,
        prompt: String,
    ) -> ControllerResult<MeetingCustomReport> {
        self.write_meeting_report(id, &prompt, None).await
    }

    pub(crate) async fn write_meeting_report(
        &self,
        id: &str,
        prompt: &str,
        queued: Option<&str>,
    ) -> ControllerResult<MeetingCustomReport> {
        let request = prompt.trim();
        if request.is_empty() || request.chars().count() > MAX_REPORT_REQUEST_CHARS {
            return Err(ControllerError::InvalidInput(
                "Report request must be between 1 and 2000 characters.".into(),
            ));
        }
        let m = self
            .meetings_repo
            .get(id)?
            .ok_or_else(|| ControllerError::NotFound(format!("Meeting {id} not found")))?;
        let dest = ow_meeting::consent::saved_destination(&self.core_settings_snapshot(), &m)
            .ok_or_else(|| {
                ControllerError::InvalidInput("The meeting's report writer is unavailable.".into())
            })?;
        if dest.requires_external_approval() {
            let decision = self
                .meeting_consent_gate
                .request_insights_consent(&InsightsConsentRequest {
                    meeting_id: m.id,
                    meeting_title: m.title,
                    purpose: ConsentPurpose::CustomReport,
                    destination: dest.clone(),
                    from_dashboard: false,
                })
                .await;
            if decision != ConsentDecision::Approved {
                return Err(ControllerError::InvalidInput(
                    "Custom report declined by user.".into(),
                ));
            }
        }
        let runner = self.local_report_runner(id, &dest)?;
        // Consent can take time. A queued request may have been deleted or the
        // meeting may have ended while the approval dialog was open.
        let store = match self
            .meeting_engine
            .active_store()
            .filter(|store| store.snapshot().meeting_id == id)
        {
            Some(store) => store,
            None => Arc::new(MeetingStateStore::open_from_db(
                self.meetings_repo.clone(),
                id,
            )?),
        };
        let out = if let Some(report_id) = queued {
            runner.generate_requested(&store, report_id).await?
        } else {
            runner.generate(&store, request).await?
        };
        Ok(MeetingCustomReport {
            status: out.status,
            report_id: out.report_id,
            title: out.title,
            markdown: out.markdown,
        })
    }

    /// Re-run a post-meeting step (`retranscribe`, `insights`, or desktop-only `openai_speakers`).
    pub async fn rerun_meeting_step(
        &self,
        id: &str,
        step: &str,
    ) -> ControllerResult<RerunMeetingStepResult> {
        let m = self
            .meetings_repo
            .get(id)?
            .ok_or_else(|| ControllerError::NotFound(format!("Meeting `{id}` not found")))?;
        if self.refinalize_coordinator.is_busy(id) {
            return Ok(RerunMeetingStepResult {
                ok: false,
                message: "This meeting is already being processed.".into(),
                detail: None,
            });
        }
        if self.meeting_engine.active_meeting_id().as_deref() == Some(id) {
            return Ok(RerunMeetingStepResult {
                ok: false,
                message: "End the active meeting before re-running post-meeting steps.".to_owned(),
                detail: None,
            });
        }
        if self.backup_gate.is_backup_active() {
            return Ok(RerunMeetingStepResult {
                ok: false,
                message: "Cannot re-run meeting steps while a backup is in progress.".to_owned(),
                detail: None,
            });
        }

        let coordinator = &self.refinalize_coordinator;
        match step.trim().to_ascii_lowercase().as_str() {
            "openai_speakers" => {
                // `a25-openai-speakers-desktop-only` / `a31-speaker-pass-explicit`:
                // Explicit fresh desktop confirmation required every single time; system audio only.
                let spool_dir = m
                    .spool_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.save_folders().meetings.join(&m.id));
                let _claim = coordinator.claim(id)?;
                let Some(system_audio_path) = ow_meeting::playback::system_audio_track(&spool_dir)
                else {
                    return Ok(RerunMeetingStepResult {
                        ok: false,
                        message:
                            "No system audio recording is available for speaker identification."
                                .into(),
                        detail: self.get_meeting_detail(id)?,
                    });
                };
                let grant = match confirm_desktop_openai_speaker_pass(
                    self.meeting_consent_gate.as_ref(),
                    &m.id,
                    &m.title,
                    &system_audio_path,
                )
                .await
                {
                    Ok(g) => g,
                    Err(err) => {
                        return Ok(RerunMeetingStepResult {
                            ok: false,
                            message: err.to_string(),
                            detail: self.get_meeting_detail(id)?,
                        });
                    }
                };

                let injected_uploader = self
                    .openai_speaker_uploader
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let uploader: Arc<dyn OpenAiSpeakerUploader> = match injected_uploader {
                    Some(u) => u,
                    None => {
                        let Some(api_key) =
                            self.resolve_provider_api_key("openai", Some("OPENAI_API_KEY"))
                        else {
                            return Ok(RerunMeetingStepResult {
                                ok: false,
                                message: "Add an OpenAI API key in Settings -> API Keys first."
                                    .to_owned(),
                                detail: self.get_meeting_detail(id)?,
                            });
                        };
                        Arc::new(ReqwestOpenAiSpeakerUploader::new(api_key))
                    }
                };

                let store =
                    MeetingStateStore::open_from_db(Arc::clone(&self.meetings_repo), &m.id)?;
                match run_explicit_openai_speaker_pass(
                    &grant,
                    &store,
                    &system_audio_path,
                    uploader.as_ref(),
                )
                .await
                {
                    Ok(outcome) => {
                        self.event_emitter.emit(
                            "meeting:updated",
                            json!({ "meetingId": id, "status": "completed" }),
                        );
                        Ok(RerunMeetingStepResult {
                            ok: true,
                            message: outcome.message,
                            detail: self.get_meeting_detail(id)?,
                        })
                    }
                    Err(err) => Ok(RerunMeetingStepResult {
                        ok: false,
                        message: err.to_string(),
                        detail: self.get_meeting_detail(id)?,
                    }),
                }
            }
            "retranscribe" => {
                let spool_dir = m
                    .spool_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.save_folders().meetings.join(&m.id));
                let asr = self.saved_meeting_worker();
                let cancel = self.root_speech_cancel.token();
                let repo = Arc::clone(&self.meetings_repo);
                let meeting_id = m.id.clone();
                let worker = coordinator.clone();
                let result = tokio::task::spawn_blocking(move || {
                    worker.rerun_redecode(repo, &meeting_id, &spool_dir, &asr, &cancel)
                })
                .await
                .map_err(|e| {
                    ControllerError::InvalidInput(format!("Meeting worker stopped: {e}"))
                })?;
                match result {
                    Ok(out) => {
                        self.event_emitter.emit(
                            "meeting:updated",
                            json!({ "meetingId": id, "status": "completed" }),
                        );
                        Ok(RerunMeetingStepResult {
                            ok: out.ok,
                            message: out.error.unwrap_or_else(|| {
                                format!("Re-transcribed meeting ({} updates applied).", out.applied)
                            }),
                            detail: self.get_meeting_detail(id)?,
                        })
                    }
                    Err(err) => Ok(RerunMeetingStepResult {
                        ok: false,
                        message: err.to_string(),
                        detail: self.get_meeting_detail(id)?,
                    }),
                }
            }
            "insights" => {
                let dest =
                    ow_meeting::consent::saved_destination(&self.core_settings_snapshot(), &m)
                        .ok_or_else(|| {
                            ControllerError::InvalidInput(
                                "The meeting's note taker is unavailable.".into(),
                            )
                        })?;
                let Some(factory) = self.build_meeting_core_factory() else {
                    return Ok(RerunMeetingStepResult {
                        ok: false,
                        message: "Configure an AI model provider before re-running insights."
                            .to_owned(),
                        detail: self.get_meeting_detail(id)?,
                    });
                };
                match factory(&dest) {
                    Ok(core) => {
                        let read_sources = self.build_meeting_read_sources(&m.id);
                        match coordinator
                            .rerun_insights(
                                Arc::clone(&self.meetings_repo),
                                &m.id,
                                &dest,
                                self.meeting_consent_gate.as_ref(),
                                false,
                                core,
                                read_sources,
                                false,
                            )
                            .await
                        {
                            Ok(out) => {
                                self.event_emitter.emit(
                                    "meeting:updated",
                                    json!({ "meetingId": id, "status": "completed" }),
                                );
                                Ok(RerunMeetingStepResult {
                                    ok: out.ok,
                                    message: out.error.unwrap_or_else(|| {
                                        format!(
                                            "Re-ran AI insights ({} updates applied).",
                                            out.applied
                                        )
                                    }),
                                    detail: self.get_meeting_detail(id)?,
                                })
                            }
                            Err(err) => Ok(RerunMeetingStepResult {
                                ok: false,
                                message: err.to_string(),
                                detail: self.get_meeting_detail(id)?,
                            }),
                        }
                    }
                    Err(err) => Ok(RerunMeetingStepResult {
                        ok: false,
                        message: err.to_string(),
                        detail: self.get_meeting_detail(id)?,
                    }),
                }
            }
            other => Err(ControllerError::InvalidInput(format!(
                "Unsupported meeting rerun step: {other}"
            ))),
        }
    }

    /// Answer a question against a saved meeting's transcript & notes using
    /// `MeetingRecallService` + strictly local `FastJudge` (with lexical fallback when offline).
    pub async fn ask_meeting_question(
        &self,
        id: &str,
        question: String,
    ) -> ControllerResult<MeetingQuestionAnswer> {
        let q = question.trim().to_owned();
        if q.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Question cannot be empty.".to_owned(),
            ));
        }
        let m = self
            .meetings_repo
            .get(id)?
            .ok_or_else(|| ControllerError::NotFound(format!("Meeting `{id}` not found")))?;

        let segments = self.meetings_repo.list_segments(id)?;
        let recall = MeetingRecallService::new(Arc::clone(&self.meetings_repo));
        let local_judge = self
            .core_settings_snapshot()
            .meetings
            .typesafe_semantic_search_enabled
            .then(|| self.build_local_fast_judge())
            .flatten();

        // 1. Try MeetingRecallService semantic/keyword search filtered to this meeting first.
        let mut ranked_excerpts: Vec<(f64, String, String)> = Vec::new();
        if let Ok(sem) = recall.semantic_search(&q, local_judge.clone(), 12).await {
            for (idx, hit) in sem
                .hits
                .into_iter()
                .filter(|h| h.meeting_id == id)
                .enumerate()
            {
                let score = 10.0 - (idx as f64 * 0.5);
                let citation_id = if !hit.item_id.trim().is_empty() {
                    hit.item_id.clone()
                } else {
                    format!("note:{}", hit.meeting_id)
                };
                ranked_excerpts.push((score, citation_id, hit.snippet));
            }
        }

        // 2. Complement with direct segment matching & optional local FastJudge relevance scoring.
        let terms: Vec<String> = q
            .to_ascii_lowercase()
            .split_whitespace()
            .filter(|w| w.len() >= 3)
            .map(ToOwned::to_owned)
            .collect();
        let mut seen_ids: std::collections::HashSet<String> = ranked_excerpts
            .iter()
            .map(|(_, cid, _)| cid.clone())
            .collect();
        for seg in &segments {
            if seen_ids.contains(&seg.id) {
                continue;
            }
            let lower = seg.text.to_ascii_lowercase();
            let lex_hits = terms.iter().filter(|t| lower.contains(t.as_str())).count();
            if lex_hits > 0 {
                let mut score = lex_hits as f64;
                if let Some(ref judge) = local_judge {
                    let rel = judge
                        .noul(
                            &json!({
                                "question": q,
                                "meeting_title": m.title,
                                "segment": seg.text,
                            }),
                            "How relevant is this transcript segment to answering the user's question?",
                            None,
                            Some(4.0),
                            &AiCancelToken::new(),
                        )
                        .await
                        .unwrap_or(0.5);
                    score += rel * 4.0;
                }
                let speaker = seg.speaker_label.as_deref().unwrap_or("Speaker");
                seen_ids.insert(seg.id.clone());
                ranked_excerpts.push((score, seg.id.clone(), format!("[{speaker}] {}", seg.text)));
            }
        }

        ranked_excerpts.sort_by(|a, b| b.0.total_cmp(&a.0));
        ranked_excerpts.truncate(5);

        let citations: Vec<String> = ranked_excerpts
            .iter()
            .map(|(_, cid, _)| cid.clone())
            .collect();
        let answer = if ranked_excerpts.is_empty() {
            format!(
                "No direct transcript excerpts in \"{}\" matched \"{q}\".",
                m.title
            )
        } else {
            let excerpts = ranked_excerpts
                .iter()
                .map(|(_, _, line)| format!("- {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            format!("Relevant excerpts from \"{}\":\n{excerpts}", m.title)
        };
        Ok(MeetingQuestionAnswer { answer, citations })
    }

    /// Scan current and retained recordings for meetings that can be recovered or discarded.
    pub fn list_recoverable_meetings(&self) -> ControllerResult<Vec<RecoverableMeeting>> {
        let found = self.interrupted_meetings()?;
        let mut out = Vec::with_capacity(found.len());
        for item in found {
            let row = self.meetings_repo.get(&item.meeting_id)?;
            let (title, started_at) = match row {
                Some(m) => (m.title, m.started_at.to_rfc3339()),
                None => (item.title, item.started_at),
            };
            let audio_bytes = fs::read_dir(&item.spool_dir)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum();
            out.push(RecoverableMeeting {
                id: item.meeting_id,
                title,
                started_at,
                spool_path: item.spool_dir.display().to_string(),
                audio_bytes,
            });
        }
        Ok(out)
    }

    fn interrupted_meetings(
        &self,
    ) -> ControllerResult<Vec<ow_meeting::recovery::InterruptedMeeting>> {
        let mut found = scan_profile_meetings(&self.meeting_folders()?, &self.meetings_repo)?;
        // A live spool and a crashed spool both have an "active" manifest.
        // During startup the new ID may not yet be visible on the session.
        if self.meeting_engine.lifecycle_state() == ow_core::MeetingState::Starting {
            return Ok(Vec::new());
        }
        if let Some(active) = self.meeting_engine.active_meeting_id() {
            found.retain(|item| item.meeting_id != active);
        }
        Ok(found)
    }

    /// Recover or discard an interrupted meeting found in the spool directory.
    pub fn resolve_recoverable_meeting(
        &self,
        id: &str,
        action: &str,
    ) -> ControllerResult<ResolveRecoverableMeetingResult> {
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Meeting)?;
        let _claim = self.refinalize_coordinator.claim(id)?;
        let found = self.interrupted_meetings()?;
        let Some(target) = found.into_iter().find(|m| m.meeting_id == id) else {
            return Ok(ResolveRecoverableMeetingResult {
                ok: false,
                message: format!("No recoverable meeting found with id `{id}`."),
                detail: None,
            });
        };

        match action.trim().to_ascii_lowercase().as_str() {
            "discard" => {
                delete_local_meeting(
                    &self.meeting_folders()?,
                    &self.meetings_repo,
                    id,
                    Some(&target.spool_dir),
                )?;
                self.event_emitter.emit(
                    "meeting:updated",
                    json!({ "meetingId": id, "status": "completed", "deleted": true }),
                );
                Ok(ResolveRecoverableMeetingResult {
                    ok: true,
                    message: "Discarded interrupted meeting recording.".to_owned(),
                    detail: None,
                })
            }
            "recover" => {
                let asr = self.saved_meeting_worker();
                let cancel = self.root_speech_cancel.token();
                let outcome = finalize_recovered_meeting(
                    &target,
                    Arc::clone(&self.meetings_repo),
                    &asr,
                    &cancel,
                )?;
                let detail = self.get_meeting_detail(id)?;
                self.event_emitter.emit(
                    "meeting:updated",
                    json!({ "meetingId": id, "status": "completed" }),
                );
                Ok(ResolveRecoverableMeetingResult {
                    ok: true,
                    message: format!(
                        "Recovered meeting ({} salvaged segments).",
                        outcome.recovered_segments
                    ),
                    detail,
                })
            }
            other => Err(ControllerError::InvalidInput(format!(
                "Unsupported recovery action: {other} (expected 'recover' or 'discard')"
            ))),
        }
    }

    // -----------------------------------------------------------------------
    // 2.6 Personalize Installed Agents & Updater Download/Apply
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn list_installed_agents(&self) -> Vec<InstalledAgentInfo> {
        discover_installed_agents_list()
    }

    /// Staged cleanup runner apply with explicit named-destination consent for installed agents
    /// (`a13-cleanup-agent-apply-and-consent`).
    pub fn apply_cleanup_runner(
        &self,
        provider: String,
        model: String,
        agent_id: Option<String>,
        consent_approved: bool,
    ) -> ControllerResult<ApplyCleanupRunnerResult> {
        let prov_norm = provider.trim().to_ascii_lowercase();
        let is_agent = prov_norm == "installed-agent"
            || prov_norm == "installed_agent"
            || agent_id.as_deref().is_some_and(|a| !a.trim().is_empty());

        let dest_label = if is_agent {
            let aid = agent_id
                .as_deref()
                .filter(|a| !a.trim().is_empty())
                .unwrap_or("installed-agent");
            let label = ow_ai::agents::AGENT_SPECS
                .iter()
                .find(|s| s.id == aid)
                .map(|s| s.name)
                .unwrap_or(aid);
            if model.trim().is_empty() {
                format!("{label} CLI")
            } else {
                format!("{label} ({})", model.trim())
            }
        } else if model.trim().is_empty() {
            provider.clone()
        } else {
            format!("{provider} ({})", model.trim())
        };

        if is_agent && !consent_approved {
            return Ok(ApplyCleanupRunnerResult {
                applied: false,
                requires_consent: true,
                destination_label: dest_label,
                settings: self.get_settings(),
            });
        }

        let updated = {
            let mut s = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.ai.transcript_cleanup_provider = provider.trim().to_owned();
            s.ai.transcript_cleanup_model = model.trim().to_owned();
            if is_agent {
                if let Some(aid) = agent_id.filter(|a| !a.trim().is_empty()) {
                    s.extra
                        .insert("cleanup_installed_agent_id".to_owned(), Value::String(aid));
                    s.extra.insert(
                        "cleanup_installed_agent_approved".to_owned(),
                        Value::Bool(true),
                    );
                }
            } else {
                // Applying a built-in API / local model clears installed-agent approval.
                s.extra.remove("cleanup_installed_agent_id");
                s.extra.insert(
                    "cleanup_installed_agent_approved".to_owned(),
                    Value::Bool(false),
                );
            }
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &s)?;
            }
            self.ui_settings(&s)
        };

        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&updated).unwrap_or(Value::Null),
        );
        Ok(ApplyCleanupRunnerResult {
            applied: true,
            requires_consent: false,
            destination_label: dest_label,
            settings: updated,
        })
    }

    /// Download a verified update archive, run `ow_platform::updater::prepare_transaction` (extract,
    /// verify manifest, snapshot data, write journal), and launch the updater helper cleanly.
    pub fn download_and_apply_update(
        &self,
        download_url: String,
        expected_sha256: String,
        target_version: String,
    ) -> DownloadAndApplyUpdateResult {
        let url = download_url.trim().to_owned();
        let sha = expected_sha256.trim().to_ascii_lowercase();
        let ver = target_version.trim().to_owned();

        let loopback = ow_platform::updater::is_loopback_feed_url(&url);
        if !url.starts_with("https://") && !loopback {
            return DownloadAndApplyUpdateResult {
                started: false,
                transaction_id: None,
                message: "Update download URL must use HTTPS (or loopback feed).".to_owned(),
            };
        }
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return DownloadAndApplyUpdateResult {
                started: false,
                transaction_id: None,
                message: "Expected SHA-256 checksum must be a 64-character hex digest.".to_owned(),
            };
        }
        if parse_strict_version(&ver).is_none() {
            return DownloadAndApplyUpdateResult {
                started: false,
                transaction_id: None,
                message: format!("Invalid target version: {ver}"),
            };
        }

        let tx_id = format!("upd-{}", Uuid::new_v4().simple());
        let tx_id_bg = tx_id.clone();
        let data_dir = self.paths.data_dir.clone();
        let cancel = self.root_platform_cancel.clone();
        let emitter = Arc::clone(&self.event_emitter);
        let from_version = ow_core::AppInfo::current().version;
        let custom_launcher = self
            .updater_helper_launcher
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        // Only the injected fake launcher can stage an isolated loopback fixture.
        let expected_size = if custom_launcher.is_some() && loopback {
            None
        } else {
            let track = if self
                .core_settings_snapshot()
                .updates
                .update_beta_track_enabled
            {
                ow_platform::updater::ReleaseTrack::Beta
            } else {
                ow_platform::updater::ReleaseTrack::Stable
            };
            let feed = Self::update_feed();
            let mut offer = self
                .update_offer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(checked) = offer.take_if(|o| o.matches(&feed, track, &ver, &url, &sha)) else {
                return DownloadAndApplyUpdateResult {
                    started: false,
                    transaction_id: None,
                    message: "Check for updates again to verify this download.".into(),
                };
            };
            Some(checked.asset().size_bytes)
        };

        if custom_launcher.is_none() {
            let eligible = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_owned))
                .is_some_and(|dir| {
                    ow_platform::updater::probe_install(
                        &ow_platform::updater::WindowsRegistryReader,
                        DEFAULT_APP_ID,
                        dir,
                    )
                    .eligible_for_native_update()
                });
            if !eligible {
                return DownloadAndApplyUpdateResult {
                    started: false,
                    transaction_id: None,
                    message: "Use the installer or your package manager to update this copy."
                        .into(),
                };
            }
        }

        emitter.emit(
            "download:progress",
            json!({
                "id": "app-update",
                "bytesDownloaded": 0u64,
                "totalBytes": 0u64,
                "percent": 0u8,
                "status": "downloading",
                "message": format!("Downloading OpenWhisper {ver}…"),
            }),
        );

        let ver_bg = ver.clone();
        let _ = std::thread::Builder::new()
            .name(format!("ow-upd-{tx_id_bg}"))
            .spawn(move || {
                let transfer = match ReqwestHttpTransfer::new() {
                    Ok(t) => t,
                    Err(err) => {
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": "app-update",
                                "bytesDownloaded": 0u64,
                                "totalBytes": 0u64,
                                "percent": 0u8,
                                "status": "error",
                                "message": format!("Update downloader error: {err}"),
                            }),
                        );
                        return;
                    }
                };
                let updates_dir = data_dir.join("updates");
                let _ = fs::create_dir_all(&updates_dir);
                let archive_path = updates_dir.join(format!("OpenWhisper-{ver_bg}-{tx_id_bg}.zip"));
                let part_path = archive_path.with_extension("zip.part");

                let dl_res: Result<(), String> = (|| {
                    let mut resp = transfer
                        .get_range(&url, None)
                        .map_err(|e| e.to_string())?;
                    if !(200..300).contains(&resp.status) {
                        return Err(format!("HTTP status {}", resp.status));
                    }
                    let limit = expected_size.unwrap_or(ow_platform::updater::MAX_RELEASE_ASSET_BYTES);
                    let total = resp.content_length.or(expected_size).unwrap_or(0);
                    if total > limit {
                        return Err("The update is larger than expected.".into());
                    }
                    let mut file = fs::File::create(&part_path).map_err(|e| e.to_string())?;
                    let mut buf = [0u8; 65_536];
                    let mut downloaded = 0u64;
                    loop {
                        if cancel.is_canceled() {
                            drop(file);
                            let _ = fs::remove_file(&part_path);
                            return Err("Download canceled.".to_owned());
                        }
                        let n = std::io::Read::read(&mut resp.body, &mut buf)
                            .map_err(|e| e.to_string())?;
                        if n == 0 {
                            break;
                        }
                        if downloaded.saturating_add(n as u64) > limit {
                            return Err("The update is larger than expected.".into());
                        }
                        std::io::Write::write_all(&mut file, &buf[..n])
                            .map_err(|e| e.to_string())?;
                        downloaded = downloaded.saturating_add(n as u64);
                        let pct = if total > 0 {
                            ((downloaded as f64 / total as f64) * 100.0)
                                .round()
                                .clamp(0.0, 100.0) as u8
                        } else {
                            0
                        };
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": "app-update",
                                "bytesDownloaded": downloaded,
                                "totalBytes": total,
                                "percent": pct,
                                "status": "downloading",
                                "message": format!("downloading OpenWhisper {ver_bg} ({pct}%)"),
                            }),
                        );
                    }
                    drop(file);

                    if expected_size.is_some_and(|size| downloaded != size) {
                        return Err("The update size does not match the release.".into());
                    }

                    emitter.emit(
                        "download:progress",
                        json!({
                            "id": "app-update",
                            "bytesDownloaded": downloaded,
                            "totalBytes": total.max(downloaded),
                            "percent": 100u8,
                            "status": "verifying",
                            "message": format!("verifying OpenWhisper {ver_bg}…"),
                        }),
                    );
                    let actual_sha =
                        sha256_file_cancelable(&part_path, &cancel).map_err(|e| e.to_string())?;
                    if actual_sha != sha {
                        let _ = fs::remove_file(&part_path);
                        return Err(format!(
                            "SHA-256 mismatch: expected {sha}, got {actual_sha}"
                        ));
                    }
                    fs::rename(&part_path, &archive_path).map_err(|e| e.to_string())?;
                    Ok(())
                })();

                match dl_res {
                    Ok(_) => {
                        let install_dir = std::env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(Path::to_path_buf))
                            .unwrap_or_else(|| data_dir.clone());
                        // Unify `app_id` with `bootstrap.rs` via `ow_platform::updater::DEFAULT_APP_ID`.
                        let ctx = JournalContext {
                            data_root: data_dir.clone(),
                            install_dir: install_dir.clone(),
                            app_id: DEFAULT_APP_ID.to_owned(),
                        };
                        let journal = match prepare_transaction(
                            &ctx,
                            &tx_id_bg,
                            &archive_path,
                            &from_version,
                            &ver_bg,
                            std::process::id(),
                            &cancel,
                        ) {
                            Ok(j) => j,
                            Err(err) => {
                                emitter.emit(
                                    "download:progress",
                                    json!({
                                        "id": "app-update",
                                        "bytesDownloaded": 0u64,
                                        "totalBytes": 0u64,
                                        "percent": 0u8,
                                        "status": "error",
                                        "message": format!("Failed to prepare update transaction: {err}"),
                                    }),
                                );
                                return;
                            }
                        };

                        let launch_note = match ctx.paths(&tx_id_bg) {
                            Ok(paths) => {
                                if let Some(ref launcher) = custom_launcher {
                                    launcher(&paths, &journal)
                                } else {
                                    ow_platform::updater::launch_prepared_helper(&paths, &tx_id_bg)
                                        .map(|()| "Quit OpenWhisper within 30 seconds to finish installing the update.".to_owned())
                                        .map_err(|err| err.to_string())
                                }
                            }
                            Err(err) => Err(err.to_string()),
                        };

                        match launch_note {
                            Ok(detail_msg) => {
                                info!(
                                    transaction_id = %tx_id_bg,
                                    version = %ver_bg,
                                    detail = %detail_msg,
                                    "Prepared verified update transaction and launched helper"
                                );
                                emitter.emit(
                                    "download:progress",
                                    json!({
                                        "id": "app-update",
                                        "bytesDownloaded": 100u64,
                                        "totalBytes": 100u64,
                                        "percent": 100u8,
                                        "status": "applying",
                                        "message": format!(
                                            "OpenWhisper {ver_bg} is ready. {detail_msg}"
                                        ),
                                    }),
                                );
                            }
                            Err(err) => {
                                info!(
                                    transaction_id = %tx_id_bg,
                                    version = %ver_bg,
                                    helper_error = %err,
                                    "Update verified but helper failed to start"
                                );
                                emitter.emit(
                                    "download:progress",
                                    json!({
                                        "id": "app-update",
                                        "bytesDownloaded": 100u64,
                                        "totalBytes": 100u64,
                                        "percent": 100u8,
                                        "status": "error",
                                        "message": format!(
                                            "Could not start the updater for OpenWhisper {ver_bg}. {err}"
                                        ),
                                    }),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        let _ = fs::remove_file(&part_path);
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": "app-update",
                                "bytesDownloaded": 0u64,
                                "totalBytes": 0u64,
                                "percent": 0u8,
                                "status": "error",
                                "message": format!("Update download failed: {err}"),
                            }),
                        );
                    }
                }
            });

        DownloadAndApplyUpdateResult {
            started: true,
            transaction_id: Some(tx_id),
            message: format!("Started verified download for OpenWhisper {ver}."),
        }
    }

    /// Synchronize active `SwitchableSpeechBackend` route when settings change.
    pub(crate) fn sync_speech_route_from_settings(&self, s: &AppSettings) {
        let route =
            crate::speech_router::ActiveSpeechRoute::from_backend_setting(&s.speech.selected_model);
        self.speech_router.set_route(route);
        if route == crate::speech_router::ActiveSpeechRoute::Cloud {
            let mut cfg = ow_engine::cloud::CloudEndpointConfig {
                api_key: self.resolve_provider_api_key("openai", Some("OPENAI_API_KEY")),
                ..ow_engine::cloud::CloudEndpointConfig::default()
            };
            if let Some(m) = s.speech.local_asr_models.get(&s.speech.selected_model)
                && !m.trim().is_empty()
            {
                cfg.model = m.clone();
            }
            if let Err(err) = self.speech_router.configure_cloud(cfg) {
                self.speech_router.set_cloud_backend(None);
                tracing::warn!("Cloud speech setup failed: {err}");
            }
        }
        self.servers
            .set_remote_host_keep_records(s.remote.remote_host_keep_records);
        self.servers
            .set_remote_host_model_management(s.remote.remote_host_model_management);
        self.servers
            .set_remote_host_tailscale_trust(s.remote.remote_host_tailscale_trust);
    }

    /// Report scan errors separately so the studio can offer a retry.
    pub fn notify_recoverable_meetings_if_any(&self) {
        let payload = match self.list_recoverable_meetings() {
            Ok(list) if list.is_empty() => return,
            Ok(list) => json!({ "count": list.len(), "meetings": list }),
            Err(error) => json!({ "count": 0, "meetings": [], "error": error.to_string() }),
        };
        self.event_emitter.emit("meeting:recoverable", payload);
    }

    /// The queue pins the selected route for the lifetime of this upload.
    pub(crate) fn transcribe_upload_path(
        &self,
        path: &Path,
        job_id: &str,
        cancel: &ow_engine::CancellationToken,
        decode_on_host: bool,
    ) -> Result<(String, f64), String> {
        cancel.check().map_err(|e| e.to_string())?;
        use ow_audio::media::{DecodeMode, decode_media};
        let settings = self.core_settings_snapshot();
        let lang = settings.speech.local_asr_language.trim();
        let phrases = self.recognition_phrases();
        if decode_on_host {
            if self.speech_router.active_route() != crate::speech_router::ActiveSpeechRoute::Remote
            {
                return Err("Select the paired engine before sending original files.".into());
            }
            let (pairing, token) = self
                .load_active_remote_pairing_and_token()
                .ok_or("The paired host is unavailable.")?;
            let path = path.to_path_buf();
            let id = job_id.to_owned();
            let emitter = self.event_emitter.clone();
            let opts = TranscribeOptions {
                language: (!lang.is_empty()).then(|| lang.to_owned()),
                cancel: cancel.clone(),
                phrases,
            };
            let options = self.remote_options.clone();
            return run_future_sync(async move {
                let connection = RemoteConnection::connect(&pairing, &token, options)
                    .await.map_err(|err| err.to_string())?;
                let result = ow_remote::file_decode::transcribe_file(&connection, &path, &opts, |fraction| {
                    emitter.emit("upload:progress",json!({"jobId":id,"status":"transcribing","progress":10+(55.*fraction) as u8}));
                }).await;
                connection.close();
                result.map_err(|err|err.to_string())
            }).ok_or("Could not start remote file transcription.")?;
        }
        let mode = if self.speech_router.active_route()
            == crate::speech_router::ActiveSpeechRoute::Cloud
        {
            DecodeMode::CloudUpload
        } else {
            DecodeMode::SpeechWindows
        };
        let total = crate::adapters::probe_upload_file(path)
            .ok()
            .map(|info| info.duration_sec);
        let mut parts = Vec::new();
        let duration_s = decode_media(
            path,
            crate::adapters::media_decoder().as_deref(),
            mode,
            || cancel.is_canceled(),
            |window| {
                cancel.check().map_err(|e| e.to_string())?;
                let offset = window.start_secs;
                let length = window.samples.len() as f64 / f64::from(ow_engine::TARGET_SAMPLE_RATE);
                let id = job_id.to_owned();
                let emitter = self.event_emitter.clone();
                let job = SpeechJob {
                    lane: SpeechLane::FileUpload,
                    pcm_16k: window.samples,
                    options: TranscribeOptions {
                        cancel: cancel.clone(),
                        language: (!lang.is_empty()).then(|| lang.to_owned()),
                        phrases: phrases.clone(),
                    },
                    coalesce_key: None,
                    progress_cb: Some(std::sync::Arc::new(move |update| {
                        if let (Some(fraction), Some(seconds)) = (update.fraction, total) {
                            let done = offset + f64::from(fraction) * length;
                            let progress = 10 + (84. * (done / seconds).clamp(0., 1.)) as u8;
                            emitter.emit(
                                "upload:progress",
                                json!({"jobId":id,"status":"transcribing","progress":progress}),
                            );
                        }
                    })),
                };
                let part = self
                    .speech_scheduler
                    .submit(job)
                    .wait()
                    .map_err(|e| e.to_string())?;
                if !part.text.trim().is_empty() {
                    parts.push(part.text.trim().to_owned());
                }
                Ok(())
            },
        )?;
        cancel.check().map_err(|e| e.to_string())?;
        Ok((parts.join(" "), duration_s))
    }

    pub(crate) fn finish_upload(
        &self,
        job: &crate::controller::UiUploadJob,
        path: Option<&str>,
        transcript: &ow_engine::batch::UploadTranscript,
        profile: Option<&ow_ai::text::profiles::CleanupProfile>,
        force_cleanup: bool,
        cancel: &ow_engine::CancellationToken,
    ) -> Result<(String, Option<String>), String> {
        cancel.check().map_err(|e| e.to_string())?;
        if transcript.raw_text.is_empty() {
            return Ok((String::new(), None));
        }
        let settings = self.core_settings_snapshot();
        let language = settings.speech.local_asr_language.trim();
        let started = std::time::Instant::now();
        let prepared = self
            .prepare_personalized_text(&transcript.raw_text, None)
            .map_err(|err| err.to_string())?;
        let do_cleanup = (force_cleanup || settings.ai.transcript_cleanup_enabled)
            && !cleanup_is_an_agent(&settings);
        let cleaned = if do_cleanup {
            self.try_ai_transcript_cleanup(
                &prepared,
                settings.ai.transcript_cleanup_level,
                None,
                profile,
                crate::controller::CleanupJob::Upload {
                    cancel,
                    context: transcript.batch_context.as_deref(),
                },
            )
        } else {
            None
        };
        let by_ai = cleaned.is_some();
        let final_text = cleaned.unwrap_or_else(|| prepared.local()).plain;
        let was_cleaned = by_ai || final_text != transcript.raw_text;
        let cleanup_time_s = started.elapsed().as_secs_f64();
        cancel.check().map_err(|e| e.to_string())?;
        let saved_id = match self.history_repo.insert(NewHistoryEntry {
            id: Some(job.id.clone()),
            created_at: Some(Utc::now()),
            raw_text: transcript.raw_text.clone(),
            cleaned_text: was_cleaned.then(|| final_text.clone()),
            show_original: false,
            title: Some(transcript.title.clone()),
            source: Some("upload".to_owned()),
            duration_ms: Some((transcript.duration_s * 1000.0).round() as i64),
            word_count: None,
            engine: Some(self.speech_scheduler.runtime_info().backend_id),
            model: Some(job.model_id.clone()),
            language: (!language.is_empty()).then(|| language.to_owned()),
            app_name: None,
            window_title: None,
            audio_path: if transcript.combined {
                None
            } else {
                path.map(str::to_owned)
            },
            tags: Vec::new(),
            starred: false,
            archived: false,
            metadata_json: Some(
                json!({
                    "file_size": transcript.file_size,
                    "transcription_time_s": transcript.transcription_time_s,
                    "cleanup_time_s": cleanup_time_s,
                })
                .to_string(),
            ),
        }) {
            Ok(saved) => {
                let _ = self
                    .stats_repo
                    .record(StatRecordInput::from_history_entry(&saved));
                Some(saved.id)
            }
            Err(err) => {
                warn!("Failed to persist uploaded file transcription to history: {err}");
                None
            }
        };

        Ok((final_text, saved_id))
    }

    /// Whether `AppController` is currently shutting down (used by Phase 8 helpers).
    #[allow(dead_code)]
    pub(crate) fn shutdown_flag_set(&self) -> bool {
        self.root_cancel_flag.load(Ordering::Acquire)
    }
}

fn paired_in(settings: &AppSettings) -> Vec<ow_remote::PairedDevice> {
    settings
        .remote
        .remote_host_devices
        .iter()
        .filter_map(|device| serde_json::from_value(device.clone()).ok())
        .collect()
}
