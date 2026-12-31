//! BackendBridge extensions and live event hooks for Meeting Mode deep parity:
//! Setup Wizard, Live Audio Check, Finalization Progress, Reruns & Custom Reports,
//! MCP Agent Access & Reasoning Effort Levels, Reader Save & Annotations,
//! Interrupted Meeting Recovery, Screenshots Gallery, Audio Playback & Archive ZIP Export.

use crate::bridge::BackendBridge;
use crate::state::{AppState, ToastTone};
use crate::state_meeting::{
    AudioCheckSample, FinishingMeetingState, LiveCaptionLine, MeetingSetupMode, MeetingSetupPhase,
    NoteTakerChoice,
};
use ow_app::controller::UiMeetingDetail;
use ow_app::phase8_dtos::{MeetingLineEdit, MeetingUpdatePatch, RecoverableMeeting};
use ow_automation::mcp::setup::MeetingAgentAction;
use ow_core::{ReasoningEffort, WalkthroughPageSize};
use ow_db::history::RecordAnnotationEdit;
use ow_meeting::capture::CaptureStatus;
use ow_meeting::export::{ExportFormat, ReaderFormat, export_saved_archive, sanitize_filename};
use ow_meeting::screenshots::MeetingScreenshot;
use ow_meeting::state::FinalizationDocument;
use ow_meeting::state::reader::ReaderEdit;
use ow_platform::clipboard::default_clipboard;
use ow_walkthrough::storage::Look;
use rune::TextEdit;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// Deterministic `MediaCache` key for a meeting screenshot.
#[must_use]
pub fn meeting_shot_media_key(meeting_id: &str, shot_id: &str) -> String {
    format!("mtg-shot:{meeting_id}:{shot_id}")
}

/// Pure helper mirroring `meeting_agent_levels` IPC command (`ow_ai::llm::catalog::agent_levels`).
#[must_use]
pub fn meeting_agent_levels_sync(agent_id: &str, model: &str) -> Vec<ReasoningEffort> {
    ow_ai::llm::catalog::agent_levels(agent_id, model)
}

/// Returns `true` when any finalization step failed or finalization status is incomplete/failed.
#[must_use]
pub fn meeting_processing_failed(detail: &UiMeetingDetail) -> bool {
    if matches!(
        detail.finalization_status.as_deref(),
        Some("failed" | "incomplete")
    ) {
        return true;
    }
    if let Some(doc) = &detail.finalization {
        if matches!(doc.status.as_str(), "failed" | "incomplete") {
            return true;
        }
        if doc.steps.iter().any(|s| s.status == "failed") {
            return true;
        }
    }
    false
}

/// Process all Meeting Mode backend events on Rune's UI thread.
pub fn on_event(s: &mut AppState, event_name: &str, payload: &Value, tx: &mut rune::Tx) {
    match event_name {
        "meeting:audio-check" => {
            let id = payload.get("id").and_then(Value::as_str);
            if id.is_some()
                && id == s.mtg_deep.setup.session_id.as_deref()
                && let Some(sample) = payload.get("sample")
            {
                let system = sample
                    .get("system")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let remaining_ms = sample
                    .get("remainingMs")
                    .or_else(|| sample.get("remaining_ms"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let level = sample
                    .get("level")
                    .and_then(Value::as_f64)
                    .map(|v| (v as f32).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                s.mtg_deep.setup.audio_sample = Some(AudioCheckSample {
                    system,
                    remaining_ms,
                    level,
                });
                tx.wake_after(Duration::ZERO);
            }
        }
        "speaker:progress" => {
            let done = payload
                .get("bytesDownloaded")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let total = payload
                .get("totalBytes")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let installing = payload
                .get("installing")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let pct = if let Some(ratio) = done.saturating_mul(100).checked_div(total) {
                ratio.min(100) as u8
            } else if installing {
                99
            } else {
                0
            };
            s.mtg_deep.setup.speaker_progress_pct = Some(pct);
            s.mtg_deep.setup.download_message = if installing {
                "Installing speaker identification runtime…".to_string()
            } else {
                format!("Downloading speaker identification files… {pct}%")
            };
            tx.wake_after(Duration::ZERO);
        }
        "download:progress" => {
            if s.mtg_deep.setup.open && s.mtg_deep.setup.phase == MeetingSetupPhase::Download {
                let status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("downloading");
                let msg = payload.get("message").and_then(Value::as_str).unwrap_or("");
                if !msg.is_empty() {
                    s.mtg_deep.setup.download_message = msg.to_string();
                }
                if matches!(status, "installed" | "error" | "canceled" | "staged") {
                    if status != "installed" && !msg.is_empty() {
                        s.mtg_deep.setup.error = Some(msg.to_string());
                    }
                    if let (Some(b), Some(sid)) =
                        (s.backend.clone(), s.mtg_deep.setup.session_id.clone())
                    {
                        b.inspect_meeting_setup(sid);
                    }
                }
                tx.wake_after(Duration::ZERO);
            }
        }
        "meeting:progress" => {
            let Some(meeting_id) = payload.get("meetingId").and_then(Value::as_str) else {
                return;
            };
            let Ok(doc) = serde_json::from_value::<FinalizationDocument>(
                payload.get("finalization").cloned().unwrap_or(Value::Null),
            ) else {
                return;
            };
            if let Some(fin) = &mut s.mtg_deep.finishing
                && fin.id == meeting_id
            {
                fin.finalization = Some(doc.clone());
            } else if !s.mtg_deep.background_dismissed.contains(meeting_id)
                && !s.meeting_recording
                && s.mtg_deep.finishing.is_none()
            {
                let title = s
                    .meetings
                    .iter()
                    .find(|m| m.id == meeting_id)
                    .map(|m| m.title.clone())
                    .or_else(|| {
                        s.selected_meeting
                            .as_ref()
                            .filter(|d| d.id == meeting_id)
                            .map(|d| d.title.clone())
                    })
                    .unwrap_or_else(|| "Meeting".to_string());
                s.mtg_deep.finishing = Some(FinishingMeetingState {
                    id: meeting_id.to_string(),
                    title,
                    background_available: false,
                    finalization: Some(doc.clone()),
                });
            }
            if let Some(sel) = &mut s.selected_meeting
                && sel.id == meeting_id
            {
                sel.finalization = Some(doc);
            }
            tx.wake_after(Duration::ZERO);
        }
        "meeting:updated" => {
            let meeting_id = payload
                .get("meetingId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let deleted = payload
                .get("deleted")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let bg_avail = payload
                .get("backgroundAvailable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(has_ins) = payload.get("hasInsights").and_then(Value::as_bool)
                && s.active_meeting_id.as_deref() == Some(meeting_id)
            {
                s.mtg_deep.live_insights_on = has_ins;
            }
            match status {
                "live" => {
                    if !meeting_id.is_empty() {
                        if s.active_meeting_id.as_deref() != Some(meeting_id) {
                            s.meeting_elapsed_secs = 0;
                            s.meeting_tick = 0.0;
                            s.mtg_deep.live_captions.clear();
                            s.mtg_deep.live_note_taker_message = None;
                        }
                        s.meeting_recording = true;
                        s.meeting_paused = false;
                        s.active_meeting_id = Some(meeting_id.to_string());
                        s.mtg_deep.recording_meeting_id = Some(meeting_id.to_string());
                    }
                }
                "paused" => {
                    if !meeting_id.is_empty() {
                        s.meeting_recording = true;
                        s.meeting_paused = true;
                        s.active_meeting_id = Some(meeting_id.to_string());
                        s.mtg_deep.recording_meeting_id = Some(meeting_id.to_string());
                        s.mtg_deep.live_captions.clear();
                    }
                }
                "processing" => {
                    if s.active_meeting_id.as_deref() == Some(meeting_id) {
                        s.meeting_recording = false;
                        s.meeting_paused = false;
                        s.active_meeting_id = None;
                        s.mtg_deep.recording_meeting_id = None;
                    }
                    if let Some(fin) = &mut s.mtg_deep.finishing
                        && fin.id == meeting_id
                    {
                        fin.background_available |= bg_avail;
                    } else if !s.mtg_deep.background_dismissed.contains(meeting_id)
                        && !meeting_id.is_empty()
                    {
                        let title = s
                            .meetings
                            .iter()
                            .find(|m| m.id == meeting_id)
                            .map(|m| m.title.clone())
                            .unwrap_or_else(|| "Meeting".to_string());
                        s.mtg_deep.finishing = Some(FinishingMeetingState {
                            id: meeting_id.to_string(),
                            title,
                            background_available: bg_avail,
                            finalization: None,
                        });
                    }
                }
                "completed" | "needs_recovery" => {
                    if s.active_meeting_id.as_deref() == Some(meeting_id) {
                        s.meeting_recording = false;
                        s.meeting_paused = false;
                        s.active_meeting_id = None;
                        s.mtg_deep.recording_meeting_id = None;
                        s.mtg_deep.live_captions.clear();
                    }
                    s.mtg_deep.background_dismissed.remove(meeting_id);
                    if s.mtg_deep
                        .finishing
                        .as_ref()
                        .is_some_and(|f| f.id == meeting_id)
                    {
                        s.mtg_deep.finishing = None;
                        if status == "completed"
                            && !deleted
                            && let Some(b) = s.backend.clone()
                        {
                            b.load_meeting_detail(meeting_id.to_string());
                            b.list_meeting_screenshots(meeting_id.to_string());
                        }
                    }
                    if deleted {
                        if s.selected_meeting
                            .as_ref()
                            .is_some_and(|m| m.id == meeting_id)
                        {
                            s.selected_meeting = None;
                        }
                        if s.mtg_deep.delete_confirm_id.as_deref() == Some(meeting_id) {
                            s.mtg_deep.delete_confirm_id = None;
                        }
                    }
                    if status == "needs_recovery"
                        && let Some(b) = s.backend.clone()
                    {
                        b.list_recoverable_meetings();
                    }
                }
                _ => {}
            }
            tx.wake_after(Duration::ZERO);
        }
        "meeting:captions" => {
            let meeting_id = payload
                .get("meetingId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if s.active_meeting_id.as_deref() == Some(meeting_id) && !s.meeting_paused {
                let mut lines = Vec::new();
                if let Some(arr) = payload.get("captions").and_then(Value::as_array) {
                    for item in arr {
                        let ch = item
                            .get("channel")
                            .and_then(Value::as_str)
                            .unwrap_or("others")
                            .to_string();
                        let txt = item
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_string();
                        if !txt.is_empty() {
                            lines.push(LiveCaptionLine {
                                channel: ch,
                                text: txt,
                            });
                        }
                    }
                }
                s.mtg_deep.live_captions = lines;
                tx.wake_after(Duration::ZERO);
            }
        }
        "meeting:capture" => {
            let meeting_id = payload
                .get("meetingId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if s.active_meeting_id.as_deref() == Some(meeting_id)
                && let Some(cap_val) = payload.get("capture")
                && let Ok(cap) = serde_json::from_value::<CaptureStatus>(cap_val.clone())
            {
                s.mtg_deep.live_capture_status = Some(cap);
                tx.wake_after(Duration::ZERO);
            }
        }
        "meeting:notes-status" => {
            let meeting_id = payload
                .get("meetingId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if s.active_meeting_id.as_deref() == Some(meeting_id) {
                s.mtg_deep.live_note_taker_message = payload
                    .get("message")
                    .and_then(Value::as_str)
                    .map(String::from);
                tx.wake_after(Duration::ZERO);
            }
        }
        "meeting:recoverable" => {
            s.mtg_deep.recovery.scanning = false;
            s.mtg_deep.recovery.error = payload
                .get("error")
                .and_then(Value::as_str)
                .map(String::from);
            if s.mtg_deep.recovery.error.is_none()
                && let Some(arr) = payload.get("meetings")
                && let Ok(list) = serde_json::from_value::<Vec<RecoverableMeeting>>(arr.clone())
            {
                let empty = list.is_empty();
                s.mtg_deep.recovery.meetings = list;
                if empty {
                    s.mtg_deep.recovery.modal_open = false;
                }
            }
            tx.wake_after(Duration::ZERO);
        }
        "meeting:screenshot" => {
            let meeting_id = payload
                .get("meetingId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(shot_val) = payload.get("shot")
                && let Ok(shot) = serde_json::from_value::<MeetingScreenshot>(shot_val.clone())
            {
                let current_id = s
                    .active_meeting_id
                    .as_deref()
                    .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.as_str()));
                if current_id == Some(meeting_id) {
                    s.mtg_deep.screenshots.for_meeting_id = Some(meeting_id.to_string());
                    if !s.mtg_deep.screenshots.shots.iter().any(|x| x.id == shot.id) {
                        let shot_id = shot.id.clone();
                        s.mtg_deep.screenshots.shots.push(shot);
                        if let Some(b) = s.backend.clone() {
                            b.read_meeting_screenshot(meeting_id.to_string(), shot_id);
                        }
                    }
                    s.mtg_deep.screenshots.error = None;
                    tx.wake_after(Duration::ZERO);
                }
            }
        }
        "meeting:setup-request" => {
            if !s.meeting_recording && s.mtg_deep.finishing.is_none() && !s.mtg_deep.setup.open {
                if let Some(h) = &s.main_handle {
                    h.show();
                    h.focus();
                }
                s.switch_window_mode(crate::app_models::WindowMode::Normal);
                s.navigate_to_page(crate::state::Page::Meeting);
                s.mtg_deep.setup.reset_for_open(MeetingSetupMode::Shortcut);
                if let Some(b) = s.backend.clone() {
                    b.open_meeting_setup(MeetingSetupMode::Shortcut);
                }
                tx.wake_after(Duration::ZERO);
            }
        }
        "audio:level" => {
            if let Some(level) = payload
                .get("level")
                .or_else(|| payload.get("rms"))
                .and_then(Value::as_f64)
            {
                let clamped = (level as f32).clamp(0.0, 1.0);
                match payload.get("source").and_then(Value::as_str) {
                    Some("loopback") => {
                        s.mtg_deep.live_loopback_level = clamped;
                        tx.wake_after(Duration::ZERO);
                    }
                    Some("mic") => {
                        s.mtg_deep.live_mic_level = clamped;
                        tx.wake_after(Duration::ZERO);
                    }
                    _ => {}
                }
            }
        }
        "openwhisper://settings-updated" => {
            if let Some(b) = s.backend.clone() {
                b.get_meeting_agent_access();
                b.meeting_agent_levels(
                    s.mtg_deep.agent.levels_agent_id.clone(),
                    s.mtg_deep.agent.levels_model.clone(),
                );
            }
        }
        _ => {}
    }
}

impl BackendBridge {
    // -------------------------------------------------------------------------
    // Tab sync & active recording query
    // -------------------------------------------------------------------------

    /// Refresh live Meeting Mode metadata off the UI thread: active recording ID,
    /// MCP agent access, recoverable interrupted meetings, speaker setup, reasoning levels,
    /// and screenshots for any currently selected meeting.
    pub fn sync_meeting_tab_state(self: &Arc<Self>) {
        self.recording_meeting_id();
        self.get_meeting_agent_access();
        self.list_recoverable_meetings();
        self.get_speaker_setup();
        self.run_blocking(
            |ctrl| {
                let core = ctrl.core_settings_snapshot();
                let live_t = core.meetings.meeting_live_thinking;
                let final_t = core.meetings.meeting_final_thinking;
                let list = ctrl.list_meetings().unwrap_or_default();
                let first_id = list.first().map(|m| m.id.clone());
                (live_t, final_t, list, first_id)
            },
            |s, _tx, (live_t, final_t, list, first_id)| {
                s.mtg_deep.agent.live_thinking = live_t;
                s.mtg_deep.agent.final_thinking = final_t;
                // Restore foreground finishing if a meeting is currently processing
                for m in &list {
                    if m.status != "processing" {
                        s.mtg_deep.background_dismissed.remove(&m.id);
                    }
                }
                if !list
                    .iter()
                    .any(|m| matches!(m.status.as_str(), "live" | "paused"))
                    && let Some(proc_row) = list.iter().find(|m| {
                        m.status == "processing" && !s.mtg_deep.background_dismissed.contains(&m.id)
                    })
                    && s.mtg_deep.finishing.is_none()
                {
                    s.mtg_deep.finishing = Some(FinishingMeetingState {
                        id: proc_row.id.clone(),
                        title: proc_row.title.clone(),
                        background_available: proc_row.background_available,
                        finalization: None,
                    });
                }
                s.meetings = list;
                let target_id = s
                    .active_meeting_id
                    .clone()
                    .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.clone()))
                    .or(first_id);
                if let (Some(id), Some(b)) = (target_id, s.backend.clone()) {
                    b.list_meeting_screenshots(id);
                }
            },
        );
    }

    pub fn recording_meeting_id(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                let engine = ctrl.meeting_engine();
                let active_id = if engine.is_active() {
                    engine.active_meeting_id()
                } else {
                    None
                };
                let detail = active_id
                    .as_deref()
                    .and_then(|id| ctrl.get_meeting_detail(id).ok().flatten());
                (active_id, detail)
            },
            |s, _tx, (active_id, detail)| {
                s.mtg_deep.recording_meeting_id = active_id.clone();
                if let Some(id) = active_id {
                    s.active_meeting_id = Some(id.clone());
                    s.meeting_recording = true;
                    if let Some(d) = detail {
                        s.meeting_paused = d.status == "paused";
                        s.mtg_deep.live_insights_on = d.has_insights;
                        s.mtg_deep.live_capture_status = d.capture.clone();
                        s.mtg_deep.live_note_taker_message = d.note_taker_message.clone();
                        s.selected_meeting = Some(d);
                    }
                } else {
                    s.meeting_recording = false;
                    s.meeting_paused = false;
                    s.active_meeting_id = None;
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Setup Wizard & Speaker Model Setup
    // -------------------------------------------------------------------------

    pub fn open_meeting_setup(self: &Arc<Self>, mode: MeetingSetupMode) {
        self.run_blocking(
            |ctrl| ctrl.open_meeting_setup(),
            move |s, tx, res| {
                s.mtg_deep.setup.open = true;
                s.mtg_deep.setup.mode = mode;
                match res {
                    Ok(session_id) => {
                        s.mtg_deep.setup.session_id = Some(session_id.clone());
                        s.mtg_deep.setup.phase = MeetingSetupPhase::Inspect;
                        s.mtg_deep.setup.error = None;
                        if let Some(b) = s.backend.clone() {
                            b.inspect_meeting_setup(session_id);
                        }
                    }
                    Err(err) => {
                        s.mtg_deep.setup.phase = MeetingSetupPhase::Idle;
                        s.mtg_deep.setup.error = Some(err.clone());
                        s.toast(err, ToastTone::Warning, tx);
                    }
                }
            },
        );
    }

    pub fn inspect_meeting_setup(self: &Arc<Self>, id: String) {
        let ctrl = Arc::clone(self.controller());
        let session_id = id.clone();
        self.run_async(
            async move { ctrl.inspect_meeting_setup(id).await },
            move |s, _tx, res| {
                if s.mtg_deep.setup.session_id.as_deref() != Some(session_id.as_str()) {
                    return;
                }
                s.mtg_deep.setup.phase = MeetingSetupPhase::Idle;
                match res {
                    Ok(models) => {
                        s.mtg_deep.setup.models = Some(models);
                        s.mtg_deep.setup.error = None;
                    }
                    Err(err) => {
                        s.mtg_deep.setup.error = Some(err);
                    }
                }
            },
        );
    }

    pub fn check_meeting_audio(self: &Arc<Self>, id: String, system: bool) {
        let session_id = id.clone();
        self.run_blocking(
            move |ctrl| ctrl.check_meeting_audio(&id, system),
            move |s, tx, res| {
                if s.mtg_deep.setup.session_id.as_deref() != Some(session_id.as_str()) {
                    return;
                }
                s.mtg_deep.setup.audio_sample = None;
                s.mtg_deep.setup.phase = MeetingSetupPhase::Idle;
                match res {
                    Ok(result) => {
                        s.mtg_deep.setup.audio_result = Some(result);
                        s.mtg_deep.setup.error = None;
                    }
                    Err(err) => {
                        s.mtg_deep.setup.error = Some(err.clone());
                        s.toast(err, ToastTone::Warning, tx);
                    }
                }
                tx.wake_after(Duration::ZERO);
            },
        );
    }

    pub fn close_meeting_setup(
        self: &Arc<Self>,
        id: String,
        complete: bool,
        start_after: bool,
        capture_only: bool,
    ) {
        self.run_blocking(
            move |ctrl| ctrl.close_meeting_setup(&id, complete),
            move |s, tx, res| match res {
                Ok(()) => {
                    let shortcut = s.mtg_deep.setup.mode == MeetingSetupMode::Shortcut;
                    s.mtg_deep.setup.close_local();
                    if complete {
                        s.settings.meeting_setup_complete = true;
                        if let Some(b) = s.backend.clone() {
                            b.refresh_settings_async();
                        }
                    }
                    if start_after && let Some(b) = s.backend.clone() {
                        let title = if shortcut {
                            "Live Meeting".to_string()
                        } else {
                            let t = s.meeting_title_input.text.trim();
                            if t.is_empty() {
                                "Team Meeting".to_string()
                            } else {
                                t.to_string()
                            }
                        };
                        let with_insights = !capture_only
                            && !shortcut
                            && s.mtg_deep.note_taker == NoteTakerChoice::BuiltIn;
                        let external_notes = Some(
                            !capture_only
                                && !shortcut
                                && s.mtg_deep.note_taker == NoteTakerChoice::OwnAgent,
                        );
                        let brief = if shortcut {
                            None
                        } else {
                            let br = s.mtg_deep.meeting_brief_input.text.trim();
                            (!br.is_empty()).then(|| br.to_string())
                        };
                        s.meeting_busy = true;
                        b.start_meeting_capture(
                            title,
                            with_insights,
                            s.mtg_deep.capture_system_audio,
                            external_notes,
                            capture_only,
                            brief,
                            false,
                        );
                    }
                }
                Err(err) => {
                    s.mtg_deep.setup.phase = MeetingSetupPhase::Idle;
                    s.mtg_deep.setup.error = Some(err.clone());
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn get_speaker_setup(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.speaker_setup(),
            |s, _tx, setup| {
                s.mtg_deep.setup.speaker_setup = Some(setup);
            },
        );
    }

    pub fn install_speaker_model(self: &Arc<Self>, hf_consent_accepted: bool) {
        self.run_blocking(
            move |ctrl| ctrl.install_speaker_model(hf_consent_accepted),
            |s, tx, res| {
                s.mtg_deep.setup.speaker_progress_pct = None;
                match res {
                    Ok(setup) => {
                        s.mtg_deep.setup.speaker_setup = Some(setup);
                        s.toast(
                            "Speaker identification files installed",
                            ToastTone::Success,
                            tx,
                        );
                    }
                    Err(err) => {
                        s.mtg_deep.setup.error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
                if let (Some(b), Some(sid)) =
                    (s.backend.clone(), s.mtg_deep.setup.session_id.clone())
                {
                    b.inspect_meeting_setup(sid);
                } else {
                    s.mtg_deep.setup.phase = MeetingSetupPhase::Idle;
                }
            },
        );
    }

    /// Download missing speech components + optional speaker model inside Meeting Setup.
    pub fn prepare_meeting_setup_files(
        self: &Arc<Self>,
        session_id: String,
        missing_ids: Vec<String>,
        install_speakers: bool,
    ) {
        self.run_blocking(
            move |ctrl| -> Result<Vec<String>, String> {
                let mut started_ids = Vec::new();
                for cid in missing_ids {
                    let res = ctrl.download_component(&cid, true);
                    if !res.started {
                        return Err(res.message);
                    }
                    started_ids.push(cid);
                }
                if install_speakers {
                    ctrl.install_speaker_model(true)?;
                }
                Ok(started_ids)
            },
            move |s, tx, res| {
                s.mtg_deep.setup.speaker_progress_pct = None;
                match res {
                    Ok(started) => {
                        if started.is_empty() {
                            s.toast("Meeting files ready", ToastTone::Success, tx);
                            if let Some(b) = s.backend.clone() {
                                b.inspect_meeting_setup(session_id);
                            }
                        } else {
                            s.mtg_deep.setup.download_message =
                                format!("Downloading {} package(s)…", started.len());
                        }
                    }
                    Err(err) => {
                        s.mtg_deep.setup.error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                        if let Some(b) = s.backend.clone() {
                            b.inspect_meeting_setup(session_id);
                        } else {
                            s.mtg_deep.setup.phase = MeetingSetupPhase::Idle;
                        }
                    }
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Full Meeting Lifecycle, Finalization, Reruns & Custom Reports
    // -------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn start_meeting_capture(
        self: &Arc<Self>,
        title: String,
        with_insights: bool,
        capture_system_audio: bool,
        external_notes: Option<bool>,
        capture_only: bool,
        meeting_brief: Option<String>,
        demo: bool,
    ) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let mut created = if demo {
                    ctrl.start_desktop_meeting_capture(
                        title,
                        with_insights,
                        false,
                        external_notes,
                        false,
                        true,
                    )
                    .await
                } else {
                    ctrl.start_meeting_capture(
                        title,
                        with_insights,
                        capture_system_audio,
                        external_notes,
                        capture_only,
                    )
                    .await
                }
                .map_err(|e| e.to_string())?;
                if let Some(brief) = meeting_brief
                    && !brief.trim().is_empty()
                {
                    let id = created.id.clone();
                    let c = Arc::clone(&ctrl);
                    if let Ok(Ok(Some(updated))) = tokio::task::spawn_blocking(move || {
                        c.update_meeting(
                            &id,
                            MeetingUpdatePatch {
                                meeting_brief: Some(brief),
                                ..Default::default()
                            },
                        )
                    })
                    .await
                    {
                        created = updated;
                    }
                }
                Ok::<_, String>((created, capture_only))
            },
            |s, tx, res| {
                s.meeting_busy = false;
                match res {
                    Ok((detail, capture_only)) => {
                        let id = detail.id.clone();
                        s.active_meeting_id = Some(id.clone());
                        s.mtg_deep.recording_meeting_id = Some(id.clone());
                        s.mtg_deep.live_insights_on = detail.has_insights;
                        s.mtg_deep.live_capture_status = detail.capture.clone();
                        s.mtg_deep.live_note_taker_message = detail.note_taker_message.clone();
                        s.mtg_deep.live_captions.clear();
                        s.mtg_deep.live_title_input = TextEdit::new(&detail.title);
                        s.mtg_deep.live_title_for_id = Some(id.clone());
                        s.mtg_deep.live_note_input = TextEdit::new("");
                        s.mtg_deep.finishing = None;
                        s.selected_meeting = Some(detail);
                        s.meeting_recording = true;
                        s.meeting_paused = false;
                        s.meeting_elapsed_secs = 0;
                        s.meeting_title_input = TextEdit::new("");
                        s.mtg_deep.meeting_brief_input = TextEdit::new("");
                        // Always reset note taker to None so future meetings remain opt-in (a04/a31).
                        s.mtg_deep.note_taker = NoteTakerChoice::None;
                        s.mtg_deep.screenshots.for_meeting_id = Some(id.clone());
                        s.mtg_deep.screenshots.shots.clear();
                        if capture_only {
                            s.toast(
                                "Recording audio only. Recover after installing speech files to transcribe.",
                                ToastTone::Info,
                                tx,
                            );
                        } else {
                            s.toast("Meeting recording started", ToastTone::Success, tx);
                        }
                        if let Some(b) = s.backend.clone() {
                            b.refresh_meetings();
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    /// End the active meeting via `AppController::stop_meeting` with live finalization progress tracking.
    pub fn end_meeting(self: &Arc<Self>, id: String) {
        let ctrl = Arc::clone(self.controller());
        let id_done = id.clone();
        self.run_async(
            async move { ctrl.stop_meeting(&id).await.map_err(|e| e.to_string()) },
            move |s, tx, res| {
                s.meeting_busy = false;
                s.meeting_recording = false;
                s.meeting_paused = false;
                if s.active_meeting_id.as_deref() == Some(id_done.as_str()) {
                    s.active_meeting_id = None;
                }
                if s.mtg_deep.recording_meeting_id.as_deref() == Some(id_done.as_str()) {
                    s.mtg_deep.recording_meeting_id = None;
                }
                s.mtg_deep.live_captions.clear();
                s.mtg_deep.background_dismissed.remove(&id_done);
                let still_foreground = s
                    .mtg_deep
                    .finishing
                    .as_ref()
                    .is_some_and(|f| f.id == id_done);
                if still_foreground {
                    s.mtg_deep.finishing = None;
                }
                match res {
                    Ok(Some(detail)) => {
                        let status = detail.status.clone();
                        let failed = meeting_processing_failed(&detail);
                        let mid = detail.id.clone();
                        if still_foreground
                            || s.selected_meeting.as_ref().is_some_and(|m| m.id == mid)
                        {
                            s.selected_meeting = Some(detail);
                        }
                        if failed {
                            s.toast(
                                "Meeting saved with processing issues. Check steps before sharing.",
                                ToastTone::Warning,
                                tx,
                            );
                        } else if status == "needs_recovery" {
                            s.toast(
                                "Recording stopped. Recover the meeting to finish transcription.",
                                ToastTone::Warning,
                                tx,
                            );
                        } else {
                            s.toast("Meeting ended and finalized", ToastTone::Success, tx);
                        }
                        if let Some(b) = s.backend.clone() {
                            b.refresh_meetings();
                            b.list_meeting_screenshots(mid);
                            if status == "needs_recovery" {
                                b.list_recoverable_meetings();
                            }
                        }
                    }
                    Ok(None) => {
                        if let Some(b) = s.backend.clone() {
                            b.refresh_meetings();
                        }
                    }
                    Err(err) => {
                        s.toast(
                            format!("Could not end meeting: {err}"),
                            ToastTone::Danger,
                            tx,
                        );
                        if let Some(b) = s.backend.clone() {
                            b.refresh_meetings();
                        }
                    }
                }
            },
        );
    }

    pub fn set_meeting_insights_enabled(self: &Arc<Self>, id: String, enabled: bool) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.set_meeting_insights_enabled(&id, enabled)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(out) => {
                    s.mtg_deep.live_insights_on = out.enabled;
                    let tone = if out.enabled {
                        ToastTone::Success
                    } else {
                        ToastTone::Info
                    };
                    s.toast(out.message, tone, tx);
                    if let Some(b) = s.backend.clone() {
                        b.refresh_meetings();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn rerun_meeting_step(self: &Arc<Self>, id: String, step: String) {
        let ctrl = Arc::clone(self.controller());
        let target_id = id.clone();
        self.run_async(
            async move {
                ctrl.rerun_meeting_step(&id, &step)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.mtg_deep.rerun_busy = None;
                match res {
                    Ok(out) => {
                        if let Some(detail) = out.detail
                            && s.selected_meeting
                                .as_ref()
                                .is_some_and(|m| m.id == target_id)
                        {
                            s.selected_meeting = Some(detail);
                        }
                        let tone = if out.ok {
                            ToastTone::Success
                        } else {
                            ToastTone::Warning
                        };
                        s.toast(out.message, tone, tx);
                        if let Some(b) = s.backend.clone() {
                            b.refresh_meetings();
                        }
                    }
                    Err(err) => {
                        s.toast(format!("Step re-run failed: {err}"), ToastTone::Danger, tx)
                    }
                }
            },
        );
    }

    pub fn generate_meeting_report(self: &Arc<Self>, id: String, prompt: String) {
        let ctrl = Arc::clone(self.controller());
        let target_id = id.clone();
        self.run_async(
            async move {
                ctrl.generate_meeting_report(&id, prompt)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.mtg_deep.report_busy = false;
                if s.selected_meeting
                    .as_ref()
                    .is_none_or(|m| m.id != target_id)
                {
                    return;
                }
                match res {
                    Ok(report) => {
                        let title = if report.title.trim().is_empty() {
                            "Custom Report".to_string()
                        } else {
                            report.title.clone()
                        };
                        s.mtg_deep.custom_reports.insert(0, report);
                        s.mtg_deep.report_prompt_input = TextEdit::new("");
                        s.toast(format!("Generated {title}"), ToastTone::Success, tx);
                        if let Some(b) = s.backend.clone() {
                            b.load_meeting_detail(target_id);
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn ask_meeting_question_deep(self: &Arc<Self>, id: String, question: String) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.ask_meeting_question(&id, question)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.mtg_deep.qa_busy = false;
                match res {
                    Ok(ans) => {
                        s.meeting_last_answer = Some(ans.answer);
                        s.mtg_deep.qa_citations = ans.citations;
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Agent Access & Reasoning Effort Levels
    // -------------------------------------------------------------------------

    pub fn get_meeting_agent_access(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| {
                ctrl.servers()
                    .meeting_agent_access(&ctrl.core_settings_snapshot())
            },
            |s, _tx, access| {
                s.mtg_deep.agent.access = Some(access);
            },
        );
    }

    pub fn configure_meeting_agent(self: &Arc<Self>, action: MeetingAgentAction) {
        let ctrl = Arc::clone(self.controller());
        let copy_kind = match &action {
            MeetingAgentAction::CopyPrompt => Some(false),
            MeetingAgentAction::EnableAndCopy {
                include_connection, ..
            } => Some(*include_connection),
            _ => None,
        };
        self.run_async(
            async move { ctrl.configure_meeting_agent(action).await },
            move |s, tx, res| {
                s.mtg_deep.agent.busy = false;
                match res {
                    Ok(next) => {
                        s.mtg_deep.agent.access = Some(next);
                        s.mtg_deep.agent.setup_modal_open = false;
                        s.mtg_deep.agent.error = None;
                        if let Some(included_conn) = copy_kind {
                            s.mtg_deep.agent.copied = true;
                            let msg = if included_conn {
                                "Copied the prompt and access token. Paste only into an assistant you trust."
                            } else {
                                "Copied the meeting prompt."
                            };
                            s.toast(msg, ToastTone::Success, tx);
                        } else {
                            s.toast("Updated meeting agent access", ToastTone::Success, tx);
                        }
                    }
                    Err(err) => {
                        s.mtg_deep.agent.error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                        if let Some(b) = s.backend.clone() {
                            b.get_meeting_agent_access();
                        }
                    }
                }
            },
        );
    }

    pub fn meeting_agent_levels(self: &Arc<Self>, agent_id: String, model: String) {
        self.run_blocking(
            move |ctrl| {
                let levels = ow_ai::llm::catalog::agent_levels(&agent_id, &model);
                let core = ctrl.core_settings_snapshot();
                (
                    agent_id,
                    model,
                    levels,
                    core.meetings.meeting_live_thinking,
                    core.meetings.meeting_final_thinking,
                )
            },
            |s, _tx, (agent_id, model, levels, live_t, final_t)| {
                s.mtg_deep.agent.levels_agent_id = agent_id;
                s.mtg_deep.agent.levels_model = model;
                s.mtg_deep.agent.levels = levels;
                s.mtg_deep.agent.live_thinking = live_t;
                s.mtg_deep.agent.final_thinking = final_t;
            },
        );
    }

    pub fn skip_meeting_finalization(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.meeting_engine()
                    .external_notes_for(&id)
                    .is_some_and(|notes| notes.skip_finalization())
            },
            |s, tx, skipped| {
                if skipped {
                    s.toast(
                        "Skipping remaining external note finalization",
                        ToastTone::Info,
                        tx,
                    );
                } else {
                    s.toast(
                        "Finalization cannot be skipped at this step",
                        ToastTone::Warning,
                        tx,
                    );
                }
            },
        );
    }

    pub fn test_meeting_connection(self: &Arc<Self>) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move { ctrl.test_meeting_connection().await },
            |s, tx, res| {
                s.mtg_deep.connection_testing = false;
                match res {
                    Ok(msg) => {
                        s.mtg_deep.connection_test_result = Some(msg.clone());
                        s.toast(msg, ToastTone::Success, tx);
                    }
                    Err(err) => {
                        s.mtg_deep.connection_test_result = Some(format!("Error: {err}"));
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn checkout_paired_meeting(
        self: &Arc<Self>,
        scope: String,
        id: String,
        include_audio: bool,
        include_screenshots: bool,
    ) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                ctrl.checkout_paired_meeting(&scope, &id, include_audio, include_screenshots)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.mtg_deep.checkout_busy = false;
                match res {
                    Ok(detail) => {
                        s.selected_meeting = Some(detail);
                        s.toast(
                            "Copied paired meeting to this computer",
                            ToastTone::Success,
                            tx,
                        );
                        if let Some(b) = s.backend.clone() {
                            b.refresh_meetings();
                        }
                    }
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn clear_past_meetings(self: &Arc<Self>, recordings: bool) {
        self.run_blocking(
            move |ctrl| {
                ctrl.clear_past_meetings(recordings)
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(cleared) => {
                    s.selected_meeting = None;
                    s.toast(
                        format!("Cleared {} past meeting(s)", cleared.deleted.len()),
                        ToastTone::Info,
                        tx,
                    );
                    if let Some(b) = s.backend.clone() {
                        b.refresh_meetings();
                    }
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn set_meeting_thinking_levels(
        self: &Arc<Self>,
        live: ReasoningEffort,
        final_pass: ReasoningEffort,
    ) {
        self.run_blocking(
            move |ctrl| {
                ctrl.commit_core_settings(|cur| {
                    let mut next = cur.clone();
                    next.meetings.meeting_live_thinking = live;
                    next.meetings.meeting_final_thinking = final_pass;
                    Ok(next)
                })
                .map_err(|e| e.to_string())
            },
            move |s, tx, res| match res {
                Ok(()) => {
                    s.mtg_deep.agent.live_thinking = live;
                    s.mtg_deep.agent.final_thinking = final_pass;
                    s.toast("Updated meeting reasoning effort", ToastTone::Success, tx);
                }
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    // -------------------------------------------------------------------------
    // Reader Document Save, Annotations & Transcript Edits
    // -------------------------------------------------------------------------

    /// Save reader document via native file picker (`ctrl.file_picker` + `ow_meeting::export::ReaderFormat`).
    /// For `ReaderFormat::Pdf`, accepts either base64-encoded PDF bytes or Markdown (rendered to PDF 1.4).
    pub fn save_reader_document(
        self: &Arc<Self>,
        title: String,
        format: ReaderFormat,
        content: String,
    ) {
        self.run_blocking(
            move |ctrl| -> Result<Option<String>, String> {
                let extension = format.extension();
                let suggestion = format!("{}.{}", sanitize_filename(&title), extension);
                let Some(path) = ctrl
                    .file_picker
                    .pick_export_destination(&suggestion, extension)?
                else {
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
                    ReaderFormat::Pdf => {
                        if content.trim_start().starts_with("JVBER") {
                            ow_app::adapters::decode_base64(&content)?
                        } else {
                            let folder = ctrl.save_folders().meetings;
                            let (pdf_bytes, _) =
                                ow_walkthrough::document::render_markdown_pdf_bytes(
                                    &content,
                                    &folder,
                                    &title,
                                    WalkthroughPageSize::Letter,
                                    &Look::default(),
                                )
                                .map_err(|e| e.to_string())?;
                            pdf_bytes
                        }
                    }
                    _ => content.into_bytes(),
                };
                ow_platform::export::save_file(&path, &bytes)?;
                Ok(Some(
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                ))
            },
            |s, tx, res| {
                s.mtg_deep.reader_saving = false;
                match res {
                    Ok(Some(file_name)) => {
                        s.toast(format!("Saved {file_name}"), ToastTone::Success, tx);
                    }
                    Ok(None) => {}
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    /// Save reader Markdown as a real OOXML `.docx` document using `ctrl.file_picker.pick_folder()`.
    pub fn save_reader_docx(self: &Arc<Self>, title: String, markdown: String) {
        self.run_blocking(
            move |ctrl| -> Result<Option<String>, String> {
                let Some(dest_dir) = ctrl.file_picker.pick_folder()? else {
                    return Ok(None);
                };
                let folder = ctrl.save_folders().meetings;
                let docx_bytes = ow_walkthrough::word::render_markdown_docx_bytes(
                    &markdown,
                    &folder,
                    &title,
                    WalkthroughPageSize::Letter,
                    &Look::default(),
                )
                .map_err(|e| e.to_string())?;
                let file_name = format!("{}.docx", sanitize_filename(&title));
                let dest = dest_dir.join(&file_name);
                ow_platform::export::save_file(&dest, &docx_bytes)?;
                Ok(Some(file_name))
            },
            |s, tx, res| {
                s.mtg_deep.reader_saving = false;
                match res {
                    Ok(Some(file_name)) => {
                        s.toast(format!("Saved {file_name}"), ToastTone::Success, tx);
                    }
                    Ok(None) => {}
                    Err(err) => s.toast(err, ToastTone::Danger, tx),
                }
            },
        );
    }

    pub fn annotate_meeting(self: &Arc<Self>, id: String, edit: RecordAnnotationEdit) {
        self.run_blocking(
            move |ctrl| {
                let annotation = ctrl
                    .annotate_meeting(&id, edit)
                    .map_err(|e| e.to_string())?;
                let detail = ctrl.get_meeting_detail(&id).ok().flatten();
                Ok::<_, String>((id, annotation, detail))
            },
            |s, tx, res| match res {
                Ok((id, annotation, detail)) => {
                    if let Some(d) = detail {
                        s.selected_meeting = Some(d);
                    } else if let Some(sel) = &mut s.selected_meeting
                        && sel.id == id
                    {
                        sel.agent_annotation = annotation;
                    }
                    s.mtg_deep.reader_editor = None;
                    s.toast("Saved agent annotations", ToastTone::Success, tx);
                }
                Err(err) => {
                    if let Some(ed) = &mut s.mtg_deep.reader_editor {
                        ed.saving = false;
                        ed.error = Some(err.clone());
                    }
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn save_reader_edit(self: &Arc<Self>, id: String, edit: ReaderEdit) {
        self.run_blocking(
            move |ctrl| {
                ctrl.update_meeting(
                    &id,
                    MeetingUpdatePatch {
                        reader_edit: Some(edit),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(Some(detail)) => {
                    s.selected_meeting = Some(detail);
                    s.mtg_deep.reader_editor = None;
                    s.toast("Saved meeting edits", ToastTone::Success, tx);
                    if let Some(b) = s.backend.clone() {
                        b.refresh_meetings();
                    }
                }
                Ok(None) => {
                    if let Some(ed) = &mut s.mtg_deep.reader_editor {
                        ed.saving = false;
                        ed.error = Some("Meeting no longer available.".to_string());
                    }
                }
                Err(err) => {
                    if let Some(ed) = &mut s.mtg_deep.reader_editor {
                        ed.saving = false;
                        ed.error = Some(err.clone());
                    }
                    s.toast(err, ToastTone::Danger, tx);
                }
            },
        );
    }

    pub fn edit_meeting_line(self: &Arc<Self>, id: String, edit: MeetingLineEdit) {
        self.run_blocking(
            move |ctrl| {
                ctrl.update_meeting(
                    &id,
                    MeetingUpdatePatch {
                        edit_line: Some(edit),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(Some(detail)) => {
                    s.selected_meeting = Some(detail);
                    s.mtg_deep.inline_edit_line_id = None;
                    s.toast("Transcript line updated", ToastTone::Success, tx);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    pub fn add_live_meeting_note(self: &Arc<Self>, id: String, note: String) {
        self.run_blocking(
            move |ctrl| {
                ctrl.update_meeting(
                    &id,
                    MeetingUpdatePatch {
                        add_live_note: Some(note),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(Some(detail)) => {
                    s.selected_meeting = Some(detail);
                    s.mtg_deep.live_note_input = TextEdit::new("");
                    s.toast("Added timestamped note", ToastTone::Success, tx);
                }
                Ok(None) => {}
                Err(err) => s.toast(err, ToastTone::Danger, tx),
            },
        );
    }

    // -------------------------------------------------------------------------
    // Interrupted Meeting Recovery
    // -------------------------------------------------------------------------

    pub fn list_recoverable_meetings(self: &Arc<Self>) {
        self.run_blocking(
            |ctrl| ctrl.list_recoverable_meetings().map_err(|e| e.to_string()),
            |s, _tx, res| {
                s.mtg_deep.recovery.scanning = false;
                match res {
                    Ok(list) => {
                        let empty = list.is_empty();
                        s.mtg_deep.recovery.error = None;
                        s.mtg_deep.recovery.meetings = list;
                        if empty {
                            s.mtg_deep.recovery.modal_open = false;
                        }
                    }
                    Err(err) => {
                        s.mtg_deep.recovery.error = Some(err);
                    }
                }
            },
        );
    }

    pub fn resolve_recoverable_meeting(self: &Arc<Self>, id: String, action: String) {
        let target_id = id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.resolve_recoverable_meeting(&id, &action)
                    .map_err(|e| e.to_string())
            },
            move |s, tx, res| {
                s.mtg_deep.recovery.pending = None;
                s.mtg_deep.recovery.discard_confirm_id = None;
                match res {
                    Ok(out) => {
                        if out.ok {
                            s.mtg_deep
                                .recovery
                                .meetings
                                .retain(|item| item.id != target_id);
                            if s.mtg_deep.recovery.meetings.is_empty() {
                                s.mtg_deep.recovery.modal_open = false;
                            }
                        }
                        let incomplete = out.detail.as_ref().is_some_and(|d| {
                            d.finalization_status.as_deref() == Some("incomplete")
                        });
                        if let Some(detail) = out.detail {
                            let mid = detail.id.clone();
                            s.selected_meeting = Some(detail);
                            if let Some(b) = s.backend.clone() {
                                b.list_meeting_screenshots(mid);
                            }
                        }
                        if incomplete {
                            s.toast(
                                "Transcription finished, but some audio was not recorded.",
                                ToastTone::Warning,
                                tx,
                            );
                        } else {
                            let tone = if out.ok {
                                ToastTone::Success
                            } else {
                                ToastTone::Warning
                            };
                            s.toast(out.message, tone, tx);
                        }
                        if let Some(b) = s.backend.clone() {
                            b.refresh_meetings();
                            b.list_recoverable_meetings();
                        }
                    }
                    Err(err) => {
                        s.toast(
                            format!("Could not resolve meeting recovery: {err}"),
                            ToastTone::Danger,
                            tx,
                        );
                    }
                }
            },
        );
    }

    // -------------------------------------------------------------------------
    // Screenshots, Meeting Audio Playback, Folder & Archive Export
    // -------------------------------------------------------------------------

    pub fn list_meeting_screenshots(self: &Arc<Self>, meeting_id: String) {
        let mid = meeting_id.clone();
        self.run_blocking(
            move |ctrl| {
                ctrl.list_meeting_screenshots(&meeting_id)
                    .map_err(|e| e.to_string())
            },
            move |s, _tx, res| match res {
                _ if s
                    .active_meeting_id
                    .as_ref()
                    .or_else(|| s.selected_meeting.as_ref().map(|m| &m.id))
                    != Some(&mid) => {}
                Ok(shots) => {
                    let to_load: Vec<String> = shots
                        .iter()
                        .filter(|sh| !s.media.contains(&meeting_shot_media_key(&mid, &sh.id)))
                        .map(|sh| sh.id.clone())
                        .collect();
                    s.mtg_deep.screenshots.for_meeting_id = Some(mid.clone());
                    s.mtg_deep.screenshots.shots = shots;
                    s.mtg_deep.screenshots.error = None;
                    if s.mtg_deep.screenshots.selected_idx >= s.mtg_deep.screenshots.shots.len() {
                        s.mtg_deep.screenshots.selected_idx =
                            s.mtg_deep.screenshots.shots.len().saturating_sub(1);
                    }
                    if let Some(b) = s.backend.clone() {
                        for sid in to_load {
                            b.read_meeting_screenshot(mid.clone(), sid);
                        }
                    }
                }
                Err(err) => {
                    if s.mtg_deep.screenshots.for_meeting_id.as_deref() == Some(mid.as_str()) {
                        s.mtg_deep.screenshots.error = Some(err);
                    }
                }
            },
        );
    }

    pub fn read_meeting_screenshot(self: &Arc<Self>, meeting_id: String, shot_id: String) {
        let ctrl = Arc::clone(self.controller());
        let mid = meeting_id.clone();
        let sid = shot_id.clone();
        self.run_async(
            async move {
                let bytes = tokio::task::spawn_blocking(move || {
                    ctrl.read_meeting_screenshot(&meeting_id, &shot_id)
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())??;
                let (w, h, rgba) = rune::decode_rgba_scaled(bytes, 1280, rune::ImageLimits::new())
                    .await
                    .map_err(|e| format!("Failed to decode screenshot: {e}"))?;
                Ok::<_, String>((w, h, rgba))
            },
            move |s, tx, res| match res {
                Ok((w, h, rgba)) => {
                    s.media
                        .insert_rgba(meeting_shot_media_key(&mid, &sid), w, h, rgba);
                    tx.wake_after(Duration::ZERO);
                }
                Err(err) => {
                    s.mtg_deep.screenshots.error = Some(err);
                }
            },
        );
    }

    /// Capture a live meeting screenshot via `begin_meeting_screenshot` + `capture_frame`
    /// + `keep_meeting_screenshot`, then load its decoded texture into `s.media`.
    pub fn request_meeting_snap(self: &Arc<Self>, meeting_id: String) {
        let mid = meeting_id.clone();
        self.run_blocking(
            move |ctrl| -> Result<(MeetingScreenshot, u32, u32, Vec<u8>), String> {
                let target = ctrl
                    .begin_meeting_screenshot(&meeting_id)
                    .map_err(|e| e.to_string())?;
                let frame = ctrl.capture_frame(None).map_err(|e| e.to_string())?;
                let png = rune::encode_png_rgba8(frame.width, frame.height, &frame.pixels)
                    .map_err(|e| format!("PNG encode failed: {e}"))?;
                let shot = ctrl
                    .keep_meeting_screenshot(&target, &png)
                    .map_err(|e| e.to_string())?;
                Ok((shot, frame.width, frame.height, frame.pixels))
            },
            move |s, tx, res| {
                s.mtg_deep.screenshots.capturing = false;
                match res {
                    Ok((shot, w, h, rgba)) => {
                        let key = meeting_shot_media_key(&mid, &shot.id);
                        s.media.insert_rgba(key, w, h, rgba);
                        s.mtg_deep.screenshots.for_meeting_id = Some(mid.clone());
                        if !s.mtg_deep.screenshots.shots.iter().any(|x| x.id == shot.id) {
                            s.mtg_deep.screenshots.shots.push(shot);
                        }
                        s.mtg_deep.screenshots.selected_idx =
                            s.mtg_deep.screenshots.shots.len().saturating_sub(1);
                        s.mtg_deep.screenshots.error = None;
                        s.toast("Saved meeting screenshot", ToastTone::Success, tx);
                    }
                    Err(err) => {
                        s.mtg_deep.screenshots.error = Some(err.clone());
                        s.toast(err, ToastTone::Warning, tx);
                    }
                }
            },
        );
    }

    pub fn save_meeting_screenshot_as(self: &Arc<Self>, meeting_id: String, shot_id: String) {
        self.run_blocking(
            move |ctrl| -> Result<bool, String> {
                let seconds = ctrl
                    .list_meeting_screenshots(&meeting_id)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|s| s.id == shot_id)
                    .ok_or_else(|| "Screenshot is no longer available.".to_string())?
                    .seconds;
                let bytes = ctrl
                    .read_meeting_screenshot(&meeting_id, &shot_id)
                    .map_err(|e| e.to_string())?;
                let name = format!(
                    "meeting-{:02}-{:02}-{:02}.png",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                );
                let Some(path) = ctrl.file_picker.pick_export_destination(&name, "png")? else {
                    return Ok(false);
                };
                ow_platform::export::save_file(&path, &bytes)?;
                Ok(true)
            },
            |s, tx, res| {
                s.mtg_deep.screenshots.saving = false;
                match res {
                    Ok(true) => {
                        s.mtg_deep.screenshots.notice = Some("Image saved".to_string());
                        s.toast("Screenshot saved", ToastTone::Success, tx);
                    }
                    Ok(false) => {}
                    Err(err) => {
                        s.mtg_deep.screenshots.error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn copy_meeting_screenshot_image(self: &Arc<Self>, meeting_id: String, shot_id: String) {
        self.run_blocking(
            move |ctrl| -> Result<(), String> {
                let bytes = ctrl
                    .read_meeting_screenshot(&meeting_id, &shot_id)
                    .map_err(|e| e.to_string())?;
                let tmp_path = std::env::temp_dir().join(format!(
                    "openwhisper-meeting-{}-{}.png",
                    sanitize_filename(&meeting_id),
                    sanitize_filename(&shot_id)
                ));
                ow_platform::export::save_file(&tmp_path, &bytes)?;
                let cb = default_clipboard();
                cb.write_image_file(&tmp_path, &bytes)
                    .map_err(|e| e.to_string())?;
                Ok(())
            },
            |s, tx, res| {
                s.mtg_deep.screenshots.saving = false;
                match res {
                    Ok(()) => {
                        s.mtg_deep.screenshots.notice = Some("Image copied".to_string());
                        s.toast("Screenshot copied to clipboard", ToastTone::Success, tx);
                    }
                    Err(err) => {
                        s.mtg_deep.screenshots.error = Some(err.clone());
                        s.toast(err, ToastTone::Warning, tx);
                    }
                }
            },
        );
    }

    pub fn play_meeting_audio(self: &Arc<Self>, id: String) {
        let mid = id.clone();
        self.run_blocking(
            move |ctrl| {
                let playing = ctrl.play_meeting_audio(&id).map_err(|e| e.to_string())?;
                let st = ctrl.audio_playback_state();
                Ok::<_, String>((playing, st))
            },
            move |s, tx, res| match res {
                Ok((playing, st)) => {
                    s.playback = st;
                    s.mtg_deep.active_audio_meeting_id = playing.then_some(mid);
                }
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    /// Play meeting audio starting/seeking at `start_ms` (for transcript timestamp click-to-seek).
    pub fn play_meeting_audio_at(
        self: &Arc<Self>,
        id: String,
        start_ms: u64,
        already_loaded: bool,
    ) {
        let mid = id.clone();
        self.run_blocking(
            move |ctrl| {
                let cur = ctrl.audio_playback_state();
                if !already_loaded || !cur.playing {
                    let _ = ctrl.play_meeting_audio(&id).map_err(|e| e.to_string())?;
                }
                if start_ms > 0 {
                    let _ = ctrl.audio_playback_seek(start_ms);
                }
                Ok::<_, String>(ctrl.audio_playback_state())
            },
            move |s, tx, res| match res {
                Ok(st) => {
                    s.playback = st;
                    s.mtg_deep.active_audio_meeting_id = Some(mid);
                }
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }

    pub fn export_past_meetings(self: &Arc<Self>, ids: Vec<String>, format: String) {
        self.run_blocking(
            move |ctrl| {
                let fmt = ExportFormat::parse(&format)
                    .ok_or_else(|| "Unsupported meeting format.".to_string())?;
                let repo = Arc::clone(ctrl.meetings_repo());
                let folder = ctrl.save_folders().meetings.join("exports");
                export_saved_archive(&repo, &ids, fmt, &folder)
                    .map(|p| p.display().to_string())
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| {
                s.mtg_deep.archive_export.busy = false;
                match res {
                    Ok(path) => {
                        s.mtg_deep.archive_export.saved_path = Some(path.clone());
                        s.mtg_deep.archive_export.error = None;
                        s.toast("Exported meetings ZIP archive", ToastTone::Success, tx);
                    }
                    Err(err) => {
                        s.mtg_deep.archive_export.error = Some(err.clone());
                        s.toast(err, ToastTone::Danger, tx);
                    }
                }
            },
        );
    }

    pub fn open_meeting_folder(self: &Arc<Self>, id: String) {
        self.run_blocking(
            move |ctrl| {
                let folder = ctrl.meeting_audio_folder(&id).map_err(|e| e.to_string())?;
                ow_app::logging::open_folder(&folder)
            },
            |s, tx, res| {
                if let Err(err) = res {
                    s.toast(err, ToastTone::Warning, tx);
                }
            },
        );
    }

    pub fn copy_meeting_guest_link(self: &Arc<Self>, meeting_id: String) {
        let ctrl = Arc::clone(self.controller());
        self.run_async(
            async move {
                let statuses = ctrl.get_server_statuses();
                if !statuses.meeting_dashboard.running {
                    return Err("Enable Share in browser to get a guest link.".to_string());
                }
                ctrl.open_meeting_dashboard(&meeting_id)
                    .await
                    .map_err(|e| e.to_string())
            },
            |s, tx, res| match res {
                Ok(links) => {
                    let guest = links.guest_url.clone();
                    let host = links.host_url.clone();
                    s.meeting_dashboard_links = Some(links);
                    if guest.is_empty() || guest == host {
                        s.toast("No guest link available yet.", ToastTone::Warning, tx);
                    } else {
                        s.copy_text("mtg-guest-link", guest, tx);
                        s.toast("Guest dashboard link copied", ToastTone::Success, tx);
                    }
                }
                Err(err) => s.toast(err, ToastTone::Warning, tx),
            },
        );
    }
}
