//! Typed cross-crate event bus payloads mirroring OpenWhisper's automation event catalog.
//!
//! Payloads intentionally omit selected text, caret context, window titles, file paths, and
//! raw audio (matching `services/automation/catalog.py`).

use serde::{Deserialize, Serialize};

use crate::domain::JobId;
use crate::state::{DictationState, OverlayState};

/// Who initiated a dictation, walkthrough, or action job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobSource {
    #[default]
    Hotkey,
    Ui,
    Api,
    Mcp,
    Dbus,
}

impl JobSource {
    /// Returns `true` when the job was initiated directly by the user rather than a program.
    #[must_use]
    pub const fn is_user_started(self) -> bool {
        matches!(self, Self::Hotkey | Self::Ui | Self::Dbus)
    }
}

/// Failure category reported by `transcription.failed` (never carries raw exception paths).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptionFailureKind {
    Canceled,
    NoSpeech,
    Refused,
    #[default]
    Failed,
}

/// Reason an event stream missed events (`events.gap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventsGapReason {
    Evicted,
    Restarted,
    Slow,
}

/// Focused app summary carried by `transcription.completed` (never window titles or text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventAppInfo {
    pub id: String,
    pub name: String,
    pub category: String,
}

/// AI cleanup provider/model summary carried by `transcription.completed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventCleanupInfo {
    pub provider: String,
    pub model: String,
    pub level: String,
}

/// Compact meeting segment summary carried by `meeting.segments`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventMeetingSegment {
    pub segment_id: String,
    pub speaker: String,
    pub text: String,
    pub start_s: Option<f64>,
    pub end_s: Option<f64>,
}

/// Typed event published over OpenWhisper's internal and automation event bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum AppEvent {
    #[serde(rename = "recording.started")]
    RecordingStarted {
        job_id: JobId,
        mode: String,
        action_id: Option<String>,
        source: JobSource,
        route: String,
    },
    #[serde(rename = "recording.stopped")]
    RecordingStopped {
        job_id: JobId,
        duration_s: Option<f64>,
    },
    #[serde(rename = "recording.canceled")]
    RecordingCanceled { job_id: JobId },
    #[serde(rename = "transcription.preview")]
    TranscriptionPreview {
        job_id: JobId,
        text: String,
        #[serde(rename = "final")]
        is_final: bool,
    },
    #[serde(rename = "transcription.completed")]
    TranscriptionCompleted {
        job_id: JobId,
        mode: String,
        action_id: Option<String>,
        source: JobSource,
        routed: bool,
        text: String,
        raw_text: Option<String>,
        language: String,
        app: Option<EventAppInfo>,
        cleanup: Option<EventCleanupInfo>,
        audio_s: Option<f64>,
    },
    #[serde(rename = "transcription.failed")]
    TranscriptionFailed {
        job_id: JobId,
        error: TranscriptionFailureKind,
        message: Option<String>,
    },
    #[serde(rename = "history.saved")]
    HistorySaved {
        job_id: JobId,
        record_id: String,
        kind: String,
    },
    #[serde(rename = "action.ran")]
    ActionRan {
        job_id: JobId,
        source: JobSource,
        action_id: String,
        name: String,
        kind: String,
        ok: bool,
        message: String,
        output: String,
        text: Option<String>,
    },
    #[serde(rename = "channel.message")]
    ChannelMessage {
        job_id: JobId,
        source: JobSource,
        origin: String,
        action_id: String,
        text: String,
        app: Option<EventAppInfo>,
    },
    #[serde(rename = "route.decided")]
    RouteDecided {
        job_id: JobId,
        action_id: Option<String>,
        confidence: Option<f64>,
        fallback: bool,
    },
    #[serde(rename = "filter.failed")]
    FilterFailed {
        filter_id: String,
        name: String,
        stage: String,
        reason: String,
    },
    #[serde(rename = "meeting.started")]
    MeetingStarted { meeting_id: String, title: String },
    #[serde(rename = "meeting.paused")]
    MeetingPaused { meeting_id: String },
    #[serde(rename = "meeting.resumed")]
    MeetingResumed { meeting_id: String },
    #[serde(rename = "meeting.ended")]
    MeetingEnded { meeting_id: String, status: String },
    #[serde(rename = "meeting.finalized")]
    MeetingFinalized {
        meeting_id: String,
        status: String,
        ok: bool,
    },
    #[serde(rename = "meeting.segments")]
    MeetingSegments {
        meeting_id: String,
        items: Vec<EventMeetingSegment>,
    },
    #[serde(rename = "meeting.voice_command")]
    MeetingVoiceCommand { meeting_id: String, command: String },
    #[serde(rename = "meeting.human_guidance")]
    MeetingHumanGuidance {
        meeting_id: String,
        kind: String,
        entity: String,
        item_id: Option<String>,
        text: String,
    },
    #[serde(rename = "meeting.note_adjustment_requested")]
    MeetingNoteAdjustmentRequested {
        meeting_id: String,
        request_id: String,
        text: String,
    },
    #[serde(rename = "meeting.redecoded")]
    MeetingRedecoded {
        meeting_id: String,
        segment_count: u64,
        removed_count: u64,
    },
    #[serde(rename = "meeting.finalization_ready")]
    MeetingFinalizationReady {
        meeting_id: String,
        want_polish: bool,
        want_report: bool,
        redecoded: bool,
        timeout_s: f64,
    },
    #[serde(rename = "meeting.custom_report_requested")]
    MeetingCustomReportRequested {
        meeting_id: String,
        report_id: String,
        request: String,
    },
    #[serde(rename = "walkthrough.started")]
    WalkthroughStarted {
        job_id: JobId,
        source: JobSource,
        auto_mode: bool,
    },
    #[serde(rename = "walkthrough.shot_added")]
    WalkthroughShotAdded { job_id: JobId, shot_count: u32 },
    #[serde(rename = "walkthrough.finished")]
    WalkthroughFinished {
        folder: String,
        number: Option<u64>,
        #[serde(rename = "ref")]
        reference: String,
        shots: u32,
        duration_s: f64,
        written_up: bool,
    },
    #[serde(rename = "walkthrough.writeup_completed")]
    WalkthroughWriteupCompleted {
        folder: String,
        number: Option<u64>,
        #[serde(rename = "ref")]
        reference: String,
        ok: bool,
        error: String,
    },
    #[serde(rename = "events.gap")]
    EventsGap {
        missed_from_seq: u64,
        reason: EventsGapReason,
    },

    // --- Internal cross-crate UI & lifecycle events (not exposed as public automation hooks) ---
    #[serde(rename = "internal.dictation_state_changed")]
    DictationStateChanged {
        from: DictationState,
        to: DictationState,
    },
    #[serde(rename = "internal.overlay_state_changed")]
    OverlayStateChanged {
        state: OverlayState,
        status_text: Option<String>,
    },
    #[serde(rename = "internal.audio_level")]
    AudioLevel { rms_db: f32, peak: f32 },
    #[serde(rename = "internal.settings_changed")]
    SettingsChanged { changed_keys: Vec<String> },
    #[serde(rename = "internal.engine_status_changed")]
    EngineStatusChanged {
        backend: String,
        model: String,
        ready: bool,
        message: Option<String>,
    },
}

impl AppEvent {
    /// Canonical dot-separated event type name matching `services/automation/catalog.py`.
    #[must_use]
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::RecordingStarted { .. } => "recording.started",
            Self::RecordingStopped { .. } => "recording.stopped",
            Self::RecordingCanceled { .. } => "recording.canceled",
            Self::TranscriptionPreview { .. } => "transcription.preview",
            Self::TranscriptionCompleted { .. } => "transcription.completed",
            Self::TranscriptionFailed { .. } => "transcription.failed",
            Self::HistorySaved { .. } => "history.saved",
            Self::ActionRan { .. } => "action.ran",
            Self::ChannelMessage { .. } => "channel.message",
            Self::RouteDecided { .. } => "route.decided",
            Self::FilterFailed { .. } => "filter.failed",
            Self::MeetingStarted { .. } => "meeting.started",
            Self::MeetingPaused { .. } => "meeting.paused",
            Self::MeetingResumed { .. } => "meeting.resumed",
            Self::MeetingEnded { .. } => "meeting.ended",
            Self::MeetingFinalized { .. } => "meeting.finalized",
            Self::MeetingSegments { .. } => "meeting.segments",
            Self::MeetingVoiceCommand { .. } => "meeting.voice_command",
            Self::MeetingHumanGuidance { .. } => "meeting.human_guidance",
            Self::MeetingNoteAdjustmentRequested { .. } => "meeting.note_adjustment_requested",
            Self::MeetingRedecoded { .. } => "meeting.redecoded",
            Self::MeetingFinalizationReady { .. } => "meeting.finalization_ready",
            Self::MeetingCustomReportRequested { .. } => "meeting.custom_report_requested",
            Self::WalkthroughStarted { .. } => "walkthrough.started",
            Self::WalkthroughShotAdded { .. } => "walkthrough.shot_added",
            Self::WalkthroughFinished { .. } => "walkthrough.finished",
            Self::WalkthroughWriteupCompleted { .. } => "walkthrough.writeup_completed",
            Self::EventsGap { .. } => "events.gap",
            Self::DictationStateChanged { .. } => "internal.dictation_state_changed",
            Self::OverlayStateChanged { .. } => "internal.overlay_state_changed",
            Self::AudioLevel { .. } => "internal.audio_level",
            Self::SettingsChanged { .. } => "internal.settings_changed",
            Self::EngineStatusChanged { .. } => "internal.engine_status_changed",
        }
    }

    /// Whether this event should be stored in a replay buffer for reconnecting subscribers.
    ///
    /// High-frequency transient events (`transcription.preview`, `internal.audio_level`, and
    /// `events.gap`) are never replayed.
    #[must_use]
    pub const fn is_replayable(&self) -> bool {
        !matches!(
            self,
            Self::TranscriptionPreview { .. } | Self::AudioLevel { .. } | Self::EventsGap { .. }
        )
    }

    /// Whether this event is part of the public automation event catalog (excluding `events.gap`
    /// and internal UI/lifecycle events).
    #[must_use]
    pub const fn is_public_automation_event(&self) -> bool {
        !matches!(
            self,
            Self::EventsGap { .. }
                | Self::DictationStateChanged { .. }
                | Self::OverlayStateChanged { .. }
                | Self::AudioLevel { .. }
                | Self::SettingsChanged { .. }
                | Self::EngineStatusChanged { .. }
        )
    }
}

/// Sequenced event envelope emitted by the event bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub event: AppEvent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_serialization_uses_openwhisper_dot_names() {
        let ev = AppEvent::TranscriptionCompleted {
            job_id: JobId::from("job-42"),
            mode: "dictation".to_owned(),
            action_id: None,
            source: JobSource::Hotkey,
            routed: false,
            text: "Hello world.".to_owned(),
            raw_text: Some("uh hello world".to_owned()),
            language: "en".to_owned(),
            app: Some(EventAppInfo {
                id: "notepad.exe".to_owned(),
                name: "Notepad".to_owned(),
                category: "other".to_owned(),
            }),
            cleanup: None,
            audio_s: Some(2.35),
        };
        assert_eq!(ev.event_type(), "transcription.completed");
        assert!(ev.is_replayable());
        assert!(ev.is_public_automation_event());

        let json = serde_json::to_string(&ev).expect("serialize event");
        assert!(json.contains("\"type\":\"transcription.completed\""));
        let decoded: AppEvent = serde_json::from_str(&json).expect("deserialize event");
        assert_eq!(decoded, ev);
    }

    #[test]
    fn preview_and_audio_levels_are_not_replayable() {
        let preview = AppEvent::TranscriptionPreview {
            job_id: JobId::from("job-1"),
            text: "testing".to_owned(),
            is_final: false,
        };
        assert!(!preview.is_replayable());
        assert!(preview.is_public_automation_event());

        let level = AppEvent::AudioLevel {
            rms_db: -18.0,
            peak: 0.42,
        };
        assert!(!level.is_replayable());
        assert!(!level.is_public_automation_event());
    }
}
