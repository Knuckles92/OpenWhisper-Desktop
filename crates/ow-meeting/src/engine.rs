//! Meeting Mode Engine: full lifecycle orchestration (`start`, `pause`, `resume`, `end`),
//! per-meeting AI insights consent, mid-meeting live intelligence opt-in/opt-out,
//! audio ingestion -> ASR -> diarization -> state store, local-only fast features,
//! guest admission & token rotation, and post-meeting finalization pipeline.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use ow_ai::judge::FastJudge;
use ow_core::{InsightReviewSensitivity, MeetingState as LifecycleState, MeetingStateMachine};
use ow_db::MeetingsRepository;
use ow_engine::CancellationToken;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::agent::charter::{ActivityTick, ReportView};
use crate::agent::external::ExternalNotes;
use crate::agent::external::NoteOutcome;
use crate::agent::loop_runner::{CheckpointPayload, MeetingAgentCore};
use crate::agent::scheduler::{CheckpointScheduler, SchedulerConfig};
use crate::agent::tools::{
    DisabledReadSources, MeetingToolHost, ReadSourceProvider, StoreToolHost,
};
use crate::asr::{LivePreviewEvent, MeetingAsrWorker};
use crate::capture::{
    AudioChannel, AudioFrame, CaptureStatus, MeetingAudioPort, MeetingClock, MeetingSpool,
    RegisteredChunk,
};
use crate::consent::{
    ConsentDecision, ConsentDestination, ConsentPurpose, InsightsConsentRequest, MeetingConsentGate,
};
use crate::diarize::{OnlineDiarizer, assign_segment_speakers, slice_audio_for_segment};
use crate::echo::{EchoCanceller, SpeakerAudio};
use crate::error::{MeetingError, MeetingResult};
use crate::finalization::{
    EndRun, FinalizationPlanOptions, FinalizationStepKey, MeetingSummaryStats, POLISH_TIMEOUT_S,
    polish_transcript_with_activity, run_agent_call_bounded_with_activity, summary_stats,
};
use crate::intel::citations::CitationVerifier;
use crate::intel::highlights::LiveHighlightsWorker;
use crate::intel::review::InsightReviewer;
use crate::intel::voice::{LiveVoice, VoiceCommandListener};
use crate::live::{ActivityLog, CaptionFeed, Captions, PreviewWorker};
use crate::state::{
    ActorType, FinalizationDocument, MeetingState, MeetingStateStore, OpResult, Participant,
    StoredSegment,
};

/// Periodic heartbeat interval for refreshing local highlights status & scheduled live checkpoints.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);

/// Exact refusal sentence when `set_cloud_enabled(true)` is called without per-meeting
/// destination approval (`a24-insights-on-after-approval`).
pub const INSIGHTS_APPROVAL_REQUIRED_MSG: &str =
    "Start the meeting with AI insights to authorize its destination.";

/// Exact refusal sentence when a note adjustment is requested without active AI insights.
pub const NOTE_ADJUSTMENT_REQUIRES_INSIGHTS_MSG: &str =
    "Turn on AI insights in an active meeting first.";

/// Factory creating fresh throwaway [`MeetingAgentCore`] instances for live vs final passes
/// (`a24-native-agent-cores`).
pub type AgentCoreFactory =
    Arc<dyn Fn(&ConsentDestination) -> MeetingResult<Arc<dyn MeetingAgentCore>> + Send + Sync>;

/// An accepted notes pass can outlive an MCP caller's wait budget.
pub enum QueuedNote {
    External(tokio::sync::oneshot::Receiver<NoteOutcome>),
    Builtin {
        scheduler: Arc<CheckpointScheduler>,
        text: String,
        activity: Arc<dyn Fn(ActivityTick) + Send + Sync>,
    },
}

impl QueuedNote {
    pub async fn finish(self) -> MeetingResult<NoteOutcome> {
        match self {
            Self::External(done) => done
                .await
                .map_err(|_| MeetingError::InvalidState("The meeting ended first.".to_owned())),
            Self::Builtin {
                scheduler,
                text,
                activity,
            } => {
                let (result, applied, rejected) = scheduler
                    .run_counted(true, Some(text), Some(activity))
                    .await
                    .ok_or_else(|| {
                        MeetingError::InvalidState(NOTE_ADJUSTMENT_REQUIRES_INSIGHTS_MSG.to_owned())
                    })?;
                Ok(NoteOutcome {
                    ok: result.ok,
                    applied,
                    rejected,
                    error: result.error,
                })
            }
        }
    }
}

/// Options passed to [`MeetingEngine::start`].
#[derive(Debug, Clone)]
pub struct MeetingStartOptions {
    pub title: String,
    pub meeting_brief: String,
    pub spool_root: PathBuf,
    pub request_ai_insights: bool,
    pub insights_destination: Option<ConsentDestination>,
    /// Snapshot the spoken language at Start. None keeps the worker's own default.
    pub asr_language: Option<String>,
    pub redecode_at_end: bool,
    pub redecode_coverage_guard: bool,
    pub polish_at_end: bool,
    /// Write the final report at End (transcript cleanup has its own switch).
    pub report_at_end: bool,
    pub citations_enabled: bool,
    pub topic_shift_enabled: bool,
    pub highlights_enabled: bool,
    /// Collect questions nobody has answered yet.
    pub questions_enabled: bool,
    /// Tell apart the people on the other side of the call.
    pub speakers_enabled: bool,
    /// The user's own assistant takes the notes over MCP.
    pub external_notes: bool,
    pub voice_commands_enabled: bool,
    pub voice_wake_names: Option<Vec<String>>,
    pub insight_review_enabled: bool,
    pub insight_review_sensitivity: InsightReviewSensitivity,
    /// Explicit setup override. Preserve untranscribed audio for local recovery.
    pub capture_only: bool,
    pub engine_name: String,
    pub report_views: Vec<ReportView>,
}

impl Default for MeetingStartOptions {
    fn default() -> Self {
        Self {
            title: "Meeting".to_owned(),
            meeting_brief: String::new(),
            spool_root: PathBuf::from("meetings"),
            request_ai_insights: false,
            insights_destination: None,
            asr_language: None,
            redecode_at_end: false,
            redecode_coverage_guard: false,
            polish_at_end: true,
            report_at_end: true,
            citations_enabled: false,
            topic_shift_enabled: true,
            highlights_enabled: false,
            questions_enabled: false,
            speakers_enabled: true,
            external_notes: false,
            voice_commands_enabled: false,
            voice_wake_names: None,
            insight_review_enabled: false,
            insight_review_sensitivity: InsightReviewSensitivity::Normal,
            capture_only: false,
            engine_name: "Parakeet".to_owned(),
            report_views: vec![ReportView::Ribbon, ReportView::Brief, ReportView::Signal],
        }
    }
}

/// Result of starting a meeting session.
#[derive(Debug, Clone)]
pub struct MeetingStartOutcome {
    pub meeting_id: String,
    pub host_token: String,
    pub guest_token: String,
    pub cloud_enabled: bool,
    pub consent_declined_reason: Option<String>,
}

/// Result of ingesting one live audio frame.
#[derive(Debug, Clone, Default)]
pub struct IngestFrameOutcome {
    pub preview: Option<LivePreviewEvent>,
    pub committed_segments: Vec<StoredSegment>,
    pub voice_command_triggered: bool,
}

/// Result of ending a meeting session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeetingEndOutcome {
    pub capture_warning: Option<String>,
    pub meeting_id: String,
    pub finalization: FinalizationDocument,
    pub stats: MeetingSummaryStats,
}

/// Rotated host and guest capability tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotatedTokens {
    pub host_token: String,
    pub guest_token: String,
}

/// Dependencies injected into [`MeetingEngine`].
pub struct MeetingEngineDeps {
    pub repo: Arc<MeetingsRepository>,
    pub audio_port: Arc<dyn MeetingAudioPort>,
    pub asr_worker: Arc<MeetingAsrWorker>,
    pub diarizer: Option<Arc<OnlineDiarizer>>,
    pub consent_gate: Arc<dyn MeetingConsentGate>,
    pub core_factory: Option<AgentCoreFactory>,
    pub read_sources: Option<Arc<dyn ReadSourceProvider>>,
    /// Optional FastJudge; non-local judges are automatically rejected by every local fast feature!
    pub fast_judge: Option<Arc<dyn FastJudge>>,
}

mod demo;
mod notes;
pub mod screenshots;

pub use demo::TITLE as DEMO_TITLE;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionInput {
    Live,
    Desktop,
    Demo,
}

/// Capture can be ahead of both the transcript and the last processed callback.
/// Keep the pause-aware clock and the latest sample time on the same timeline.
struct CaptureClock {
    clock: MeetingClock,
    captured_end_s: f64,
}

struct ActiveSession {
    meeting_id: String,
    demo: bool,
    screenshot_epoch: Uuid,
    options: MeetingStartOptions,
    diarizer: Option<Arc<OnlineDiarizer>>,
    asr_worker: Arc<MeetingAsrWorker>,
    captions: Arc<CaptionFeed>,
    store: Arc<MeetingStateStore>,
    spool: Arc<MeetingSpool>,
    host_token: String,
    guest_token: String,
    notes: Arc<notes::LiveNotes>,
    voice_listener: Option<Arc<LiveVoice>>,
    highlights_worker: Arc<LiveHighlightsWorker>,
    accepting_frames: Arc<AtomicBool>,
    bg_stop_tx: watch::Sender<bool>,
    audio_task: Option<JoinHandle<()>>,
    heartbeat_task: Option<JoinHandle<()>>,
    citation_task: Option<JoinHandle<()>>,
    external_notes: Arc<ExternalNotes>,
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        self.external_notes.close_requests();
        if let Some(scheduler) = self.notes.finish().scheduler {
            scheduler.shutdown();
        }
        self.accepting_frames.store(false, Ordering::Release);
        self.captions.set_paused(true);
        let _ = self.bg_stop_tx.send(true);
        if let Some(h) = self.audio_task.take() {
            h.abort();
        }
        if let Some(h) = self.citation_task.take() {
            h.abort();
        }
        if let Some(h) = self.heartbeat_task.take() {
            h.abort();
        }
    }
}

/// The links and store must come from the same session, including during handoff.
pub(crate) struct DashboardSession {
    pub captions: Arc<CaptionFeed>,
    pub activity: Arc<ActivityLog>,
    pub id: String,
    pub host: String,
    pub guest: String,
    pub store: Arc<MeetingStateStore>,
    voice_names: Option<Vec<String>>,
    voice_enabled: bool,
}

impl DashboardSession {
    pub(crate) fn voice_guide(&self) -> Value {
        let mut guide = crate::intel::voice::voice_command_guide(
            self.voice_names.as_deref().unwrap_or_default(),
        );
        guide["enabled"] = json!(self.voice_enabled);
        guide
    }
}

/// Core Meeting Mode orchestration engine.
pub struct MeetingEngine {
    deps: MeetingEngineDeps,
    saved_asr: Arc<MeetingAsrWorker>,
    segments: Option<crate::state::SegmentListener>,
    events: Option<crate::state::MeetingEventListener>,
    lifecycle: Mutex<MeetingStateMachine>,
    session: Mutex<Option<ActiveSession>>,
    archive_host: Mutex<Option<String>>,
    recent_activity: Mutex<Arc<ActivityLog>>,
    capture: Mutex<Option<CaptureWorker>>,
    echo: Mutex<Option<Arc<dyn EchoCanceller>>>,
}

#[derive(Default)]
struct CaptureIntegrity {
    dropped_frames: AtomicU64,
    write_failed: AtomicBool,
}

struct CaptureWorker {
    integrity: Arc<CaptureIntegrity>,
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<Option<String>>,
}

impl MeetingEngine {
    #[must_use]
    pub fn new(deps: MeetingEngineDeps) -> Self {
        Self {
            saved_asr: Arc::clone(&deps.asr_worker),
            segments: None,
            events: None,
            deps,
            lifecycle: Mutex::new(MeetingStateMachine::default()),
            session: Mutex::new(None),
            archive_host: Mutex::new(None),
            recent_activity: Mutex::default(),
            capture: Mutex::new(None),
            echo: Mutex::new(None),
        }
    }

    /// Use a separate local recognizer for saved audio. A live remote
    /// connection is authorized for the capture stream only.
    #[must_use]
    pub fn with_saved_asr(mut self, worker: Arc<MeetingAsrWorker>) -> Self {
        self.saved_asr = worker;
        self
    }

    /// Forward committed live batches without polling or replaying the entire transcript.
    #[must_use]
    pub fn with_segment_listener(mut self, listener: crate::state::SegmentListener) -> Self {
        self.segments = Some(listener);
        self
    }

    /// Deliver live assistant events to the desktop bus, even without a dashboard.
    #[must_use]
    pub fn with_event_listener(mut self, listener: crate::state::MeetingEventListener) -> Self {
        self.events = Some(listener);
        self
    }

    fn publish(&self, event: ow_core::AppEvent) {
        if let Some(listener) = &self.events {
            listener(event);
        }
    }

    /// Clean the microphone of meetings started from now on. `None` leaves it as recorded.
    pub fn set_echo_canceller(&self, echo: Option<Arc<dyn EchoCanceller>>) {
        *self
            .echo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = echo;
    }

    fn echo_canceller(&self) -> Option<Arc<dyn EchoCanceller>> {
        self.echo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The user's own assistant for the running meeting, when it takes the notes.
    #[must_use]
    pub fn external_notes(&self) -> Option<Arc<ExternalNotes>> {
        self.external_notes_for(&self.active_meeting_id()?)
    }

    /// Resolve against the requested meeting, even if a different meeting has
    /// started while a client was reading a saved transcript.
    #[must_use]
    pub fn external_notes_for(&self, id: &str) -> Option<Arc<ExternalNotes>> {
        let session = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        session
            .as_ref()
            .filter(|s| s.meeting_id == id && s.options.external_notes && !s.options.capture_only)
            .map(|s| Arc::clone(&s.external_notes))
    }

    fn activity_callback(&self) -> Arc<dyn Fn(ActivityTick) + Send + Sync> {
        make_activity_callback(self.activity_log())
    }

    fn activity_log(&self) -> Arc<ActivityLog> {
        self.recent_activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Current lifecycle state (`Idle`, `Starting`, `Active`, `Paused`, `Ending`, `Finalizing`, `Ended`, `Failed`).
    #[must_use]
    pub fn lifecycle_state(&self) -> LifecycleState {
        self.lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state()
    }

    /// Returns `true` while a meeting is live (`Active` or `Paused`).
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(
            self.lifecycle_state(),
            LifecycleState::Active | LifecycleState::Paused
        )
    }

    /// Active meeting ID, if a session is open.
    #[must_use]
    pub fn active_meeting_id(&self) -> Option<String> {
        self.session
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.meeting_id.clone()))
    }

    /// Borrow the active session's [`MeetingStateStore`], if any.
    #[must_use]
    pub fn active_store(&self) -> Option<Arc<MeetingStateStore>> {
        self.session
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| Arc::clone(&s.store)))
    }

    pub(crate) fn dashboard_session(&self) -> Option<DashboardSession> {
        let guard = self.session.lock().ok()?;
        let s = guard.as_ref()?;
        Some(DashboardSession {
            id: s.meeting_id.clone(),
            host: s.host_token.clone(),
            guest: s.guest_token.clone(),
            store: s.store.clone(),
            captions: s.captions.clone(),
            activity: self.activity_log(),
            voice_names: s.options.voice_wake_names.clone(),
            voice_enabled: s
                .voice_listener
                .as_ref()
                .is_some_and(|listener| listener.enabled()),
        })
    }

    /// Project only live recording status. Avoid carrying device names, links
    /// or other meeting data into a dashboard that is finishing a saved pass.
    pub(crate) fn dashboard_status(&self, live: &DashboardSession, state: &MeetingState) -> Value {
        let mut frame = json!({"type":"status", "status":state.status, "seq":state.seq,
            "live_highlights_status":state.live_highlights_status, "finalization":state.finalization});
        let Ok(guard) = self.session.lock() else {
            return frame;
        };
        let Some(s) = guard
            .as_ref()
            .filter(|s| Arc::ptr_eq(&s.store, &live.store))
        else {
            return frame;
        };
        let demo = s.demo;
        let capture = self.current_capture_status(demo);
        frame["elapsed_s"] = json!(s.notes.capture().clock.elapsed_s());
        let backlog = s.captions.backlog();
        let online = s.notes.scheduler().is_some_and(|s| s.health().online);
        let diarizer = s.diarizer.clone();
        let name = s.options.engine_name.clone();
        let worker = s.asr_worker.clone();
        drop(guard);
        let diarization = diarizer.as_ref().is_some_and(|d| d.is_available());
        frame["diarization_available"] = json!(diarization);
        frame["diarization_reason"] = json!(if demo {
            "The demo meeting uses channel labels."
        } else if diarizer.is_none() {
            "disabled"
        } else if diarization {
            ""
        } else {
            "unavailable"
        });
        frame["intelligence_online"] = json!(online);
        frame["capture"] = json!(capture);
        frame["speech"] = json!({"source":worker.source(),"model":name,"outstanding":backlog});
        frame
    }

    pub(crate) fn archive_host(&self) -> Option<String> {
        self.archive_host.lock().ok()?.clone()
    }

    pub(crate) fn forget_archive_host(&self) {
        if let Ok(mut host) = self.archive_host.lock() {
            host.take();
        }
    }

    /// Current host and guest capability tokens for the active meeting.
    #[must_use]
    pub fn tokens(&self) -> Option<(String, String)> {
        self.session.lock().ok().and_then(|g| {
            g.as_ref()
                .map(|s| (s.host_token.clone(), s.guest_token.clone()))
        })
    }

    /// Recent agent activity ticks for dashboard live indicator.
    #[must_use]
    pub fn recent_agent_activity(&self) -> Vec<ActivityTick> {
        self.activity_log()
            .snapshot()
            .into_iter()
            .map(|e| e.tick)
            .collect()
    }

    /// Use the current session's host-only activity stream for MCP assistants,
    /// including while an external report is waiting for completion.
    pub fn report_external_activity(
        &self,
        id: &str,
        tick: ActivityTick,
        pass_kind: &str,
    ) -> MeetingResult<()> {
        let session = self
            .dashboard_session()
            .filter(|s| s.id == id)
            .ok_or_else(|| {
                MeetingError::InvalidState("No such meeting is open for activity updates.".into())
            })?;
        let pass = match pass_kind {
            "cards" => "cards",
            "polish" => "polish",
            "notes" => "notes",
            "consolidation" => "consolidation",
            _ => "",
        };
        session.activity.record(tick, pass);
        Ok(())
    }

    fn current_capture_status(&self, demo: bool) -> CaptureStatus {
        if demo {
            return crate::capture::CaptureHealth {
                warning: Some(demo::MESSAGE.into()),
                ..Default::default()
            }
            .status(false);
        }
        let mut health = self.deps.audio_port.health();
        let worker = self
            .capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut write_failed = false;
        if let Some(worker) = worker.as_ref() {
            health.dropped_frames += worker.integrity.dropped_frames.load(Ordering::Relaxed);
            write_failed = worker.integrity.write_failed.load(Ordering::Relaxed);
        }
        health.status(write_failed)
    }

    /// A dashboard can stay open during finalization or while a new meeting starts.
    pub fn note_taker_message(&self, meeting_id: &str) -> Option<String> {
        let session = self.session.lock().ok()?;
        session
            .as_ref()
            .filter(|s| s.meeting_id == meeting_id)?
            .notes
            .message()
    }

    /// The live timer excludes both the current pause and all completed pauses.
    pub fn elapsed_seconds(&self, meeting_id: &str) -> Option<i64> {
        let session = self.session.lock().ok()?;
        let active = session.as_ref().filter(|s| s.meeting_id == meeting_id)?;
        let elapsed = active.notes.capture().clock.elapsed_s();
        Some(elapsed as i64)
    }

    pub fn capture_status(&self, meeting_id: &str) -> Option<CaptureStatus> {
        let session = self.session.lock().ok()?;
        let s = session.as_ref().filter(|s| s.meeting_id == meeting_id)?;
        Some(self.current_capture_status(s.demo))
    }

    pub fn subscribe_captions(&self, meeting_id: &str) -> Option<watch::Receiver<Captions>> {
        let session = self.session.lock().ok()?;
        Some(
            session
                .as_ref()
                .filter(|s| s.meeting_id == meeting_id)?
                .captions
                .subscribe(),
        )
    }

    /// Dictation can use the same recognizer, and its private audio must
    /// never appear in a meeting preview.
    pub fn set_dictating(&self, busy: bool) {
        if let Ok(session) = self.session.lock()
            && let Some(live) = session.as_ref()
        {
            live.captions.set_dictating(busy);
        }
    }

    /// Start a new Meeting Mode session.
    ///
    /// Enforces `a04-meeting-insights-per-meeting`: when `options.request_ai_insights` is `true`,
    /// asks `consent_gate` freshly for this meeting & destination. If declined, the meeting
    /// still starts cleanly in transcript-only mode (`cloud_enabled = false`).
    pub async fn start(&self, options: MeetingStartOptions) -> MeetingResult<MeetingStartOutcome> {
        if options.capture_only {
            return Err(MeetingError::InvalidState(
                "Audio-only meetings require start_capturing.".into(),
            ));
        }
        self.start_session(options, SessionInput::Live).await
    }

    /// Open a sample transcript for a real End and report pass without
    /// taking ownership of any audio devices or invoking speech recognition.
    pub async fn start_demo(
        &self,
        mut options: MeetingStartOptions,
    ) -> MeetingResult<MeetingStartOutcome> {
        options.title = DEMO_TITLE.into();
        options.engine_name = "Demo meeting".into();
        options.speakers_enabled = false;
        options.voice_commands_enabled = false;
        options.redecode_at_end = false;
        options.capture_only = false;
        self.start_session(options, SessionInput::Demo).await
    }

    async fn start_session(
        &self,
        options: MeetingStartOptions,
        input: SessionInput,
    ) -> MeetingResult<MeetingStartOutcome> {
        let demo = input == SessionInput::Demo;
        {
            let mut sm = self
                .lifecycle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if sm.state().is_busy() {
                return Err(MeetingError::Busy(
                    "A meeting is already in progress.".to_owned(),
                ));
            }
            sm.transition(LifecycleState::Starting)?;
        }

        let meeting_id = format!("m_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let title = if options.title.trim().is_empty() {
            "Untitled meeting".to_owned()
        } else {
            options.title.trim().to_owned()
        };

        // Per-meeting AI insights consent (never stored across meetings!).
        let mut cloud_enabled = false;
        let mut approved_destination: Option<ConsentDestination> = None;
        let mut consent_declined_reason: Option<String> = None;

        if options.request_ai_insights
            && let Some(dest) = options.insights_destination.clone()
        {
            let approved = if dest.requires_external_approval() {
                let req = InsightsConsentRequest {
                    meeting_id: meeting_id.clone(),
                    meeting_title: title.clone(),
                    purpose: ConsentPurpose::StartLiveInsights,
                    destination: dest.clone(),
                    from_dashboard: false,
                };
                match self.deps.consent_gate.request_insights_consent(&req).await {
                    ConsentDecision::Approved => true,
                    ConsentDecision::Declined { reason } => {
                        consent_declined_reason = Some(reason);
                        false
                    }
                }
            } else {
                true
            };

            if approved {
                cloud_enabled = true;
                approved_destination = Some(dest);
            }
        }

        // A denied system audio grant must leave no empty recovery entry.
        // start_capturing already subscribed so early frames wait in its queue.
        let preopen = !demo && self.deps.audio_port.system_audio_required();
        if preopen && let Err(err) = self.deps.audio_port.start() {
            self.mark_failed();
            return Err(err);
        }
        let spool = match MeetingSpool::open(&options.spool_root, &meeting_id, &title, false) {
            Ok(sp) => Arc::new(sp),
            Err(err) => {
                if preopen {
                    let _ = self.deps.audio_port.stop();
                }
                self.mark_failed();
                return Err(err);
            }
        };

        let elapsed = if demo { demo::DURATION_SECS } else { 0 };
        let clock = MeetingClock::start_with_elapsed(Duration::from_secs(elapsed));
        if !demo
            && !preopen
            && let Err(err) = self.deps.audio_port.start()
        {
            self.mark_failed();
            return Err(err);
        }

        let mut initial_state = MeetingState::new(&meeting_id, &title);
        if demo {
            initial_state.started_at =
                (Utc::now() - chrono::Duration::seconds(elapsed as i64)).to_rfc3339();
            initial_state
                .runtime
                .insert("demo_mode".into(), json!(true));
        }
        initial_state.meeting_brief = options.meeting_brief.clone();
        initial_state.cloud_enabled = cloud_enabled;
        if options.insight_review_enabled {
            initial_state.runtime.insert(
                "insight_review_sensitivity".into(),
                json!(options.insight_review_sensitivity),
            );
        }
        initial_state
            .runtime
            .insert("report_views".into(), json!(options.report_views));

        let store = Arc::new(
            MeetingStateStore::new(initial_state, Some(Arc::clone(&self.deps.repo)))
                .with_segment_listener(self.segments.clone())
                .with_event_listener(self.events.clone()),
        );
        if let Err(err) = store.ensure_persisted(
            Some(&spool.dir().to_string_lossy()),
            Some(&options.engine_name),
        ) {
            if !demo {
                let _ = self.deps.audio_port.stop();
            }
            self.mark_failed();
            return Err(err);
        }

        if options.external_notes
            && approved_destination.is_none()
            && let Err(err) = self
                .deps
                .repo
                .set_note_taker(&meeting_id, "external_mcp", "")
        {
            tracing::warn!(%err,"Could not save external note taker");
        }

        // Seed canonical "Me" participant.
        let _ = store.apply(
            ActorType::System,
            Some("engine"),
            &[json!({
                "op": "upsert_participant",
                "id": "p_me",
                "display_name": "Me",
                "kind": "me",
                "is_provisional": false,
            })],
        );

        if demo && let Err(err) = demo::seed(&store) {
            let _ = spool.finalize();
            let _ = self.deps.repo.delete(&meeting_id);
            self.mark_failed();
            return Err(err);
        }

        let notes = Arc::new(notes::LiveNotes::new(
            store.clone(),
            &self.deps,
            &options,
            clock,
        ));
        if let Some(dest) = approved_destination {
            notes.start(dest).await;
        }

        let highlights_worker = Arc::new(
            LiveHighlightsWorker::new(
                Arc::clone(&store),
                options.highlights_enabled,
                self.deps.fast_judge.clone(),
            )
            .with_questions(options.questions_enabled),
        );

        let host_token = generate_capability_token("host");
        let guest_token = generate_capability_token("guest");

        // Final callbacks from the previous meeting retain its own log.
        *self
            .recent_activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::default();

        let external_notes = Arc::new(ExternalNotes::default());
        let captions = Arc::new(CaptionFeed::default());
        let voice_listener = options.voice_commands_enabled.then(|| {
            let destination = options.external_notes.then(|| external_notes.clone());
            let recap =
                notes.voice_recap(destination, self.events.clone(), self.activity_callback());
            Arc::new(LiveVoice::start(
                VoiceCommandListener::new(
                    store.clone(),
                    self.deps.fast_judge.clone(),
                    options.voice_wake_names.clone(),
                )
                .with_recap(recap),
                captions.clone(),
            ))
        });

        let session_diarizer = self
            .deps
            .diarizer
            .as_ref()
            .filter(|_| options.speakers_enabled)
            .map(|d| Arc::new(d.fresh()));
        let session_asr = Arc::new(
            self.deps
                .asr_worker
                .for_session(&store)
                .with_language(options.asr_language.as_deref()),
        );
        let accepting_frames = Arc::new(AtomicBool::new(true));
        let (bg_stop_tx, bg_stop_rx) = watch::channel(false);

        // Background audio consumer task subscribing to `audio_port.subscribe()` and feeding
        // incoming live frames into the exact same ingest pipeline as `ingest_frame()`. Desktop
        // capture feeds the engine itself, in longer pieces, and must not be fed twice.
        let audio_task = (input == SessionInput::Live).then(|| {
            let mut frame_rx = self.deps.audio_port.subscribe();
            let asr_worker = Arc::clone(&session_asr);
            let diarizer = session_diarizer.clone();
            let store_bg = Arc::clone(&store);
            let spool_bg = Arc::clone(&spool);
            let vl_bg = voice_listener.clone();
            let hl_bg = Arc::clone(&highlights_worker);
            let sched_bg = Arc::clone(&notes);
            let accepting_bg = Arc::clone(&accepting_frames);
            let mut stop_rx = bg_stop_rx.clone();
            tokio::spawn(async move {
                let cancel = CancellationToken::none();
                loop {
                    tokio::select! {
                        biased;
                        changed = stop_rx.changed() => {
                            if changed.is_err() || *stop_rx.borrow() {
                                break;
                            }
                        }
                        recv = frame_rx.recv() => {
                            match recv {
                                Ok(frame) => {
                                    if !accepting_bg.load(Ordering::Acquire) {
                                        continue;
                                    }
                                    sched_bg.observe_audio(frame.end_s);
                                    let _ = ingest_frame_inner(
                                        None,
                                        None,
                                        &asr_worker,
                                        diarizer.as_ref(),
                                        &store_bg,
                                        &spool_bg,
                                        vl_bg.as_ref(),
                                        &hl_bg,
                                        &frame,
                                        &cancel,
                                    )
                                    .await;
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }
            })
        });

        let citation_task = if options.citations_enabled {
            CitationVerifier::new(self.deps.fast_judge.clone())
                .start(store.clone(), bg_stop_rx.clone())
        } else {
            None
        };
        // Periodic heartbeat task refreshing `highlights_worker.refresh_status()` and running
        // scheduled (non-forced) live checkpoints cleanly until `end()` / `stop()`.
        let heartbeat_task = {
            let hl_hb = Arc::clone(&highlights_worker);
            let sched_hb = Arc::clone(&notes);
            let accepting_hb = Arc::clone(&accepting_frames);
            let activity_hb = self.activity_log();
            let mut stop_rx = bg_stop_rx;
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(HEARTBEAT_INTERVAL);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                // Consume initial immediate tick so heartbeat fires periodically after start.
                ticker.tick().await;
                loop {
                    tokio::select! {
                        biased;
                        changed = stop_rx.changed() => {
                            if changed.is_err() || *stop_rx.borrow() {
                                break;
                            }
                        }
                        _ = ticker.tick() => {
                            hl_hb.refresh_status();
                            if !accepting_hb.load(Ordering::Acquire) {
                                continue;
                            }
                            sched_hb.check_backup().await;
                            if let Some(s) = sched_hb.scheduler() {
                                let cb = make_activity_callback(Arc::clone(&activity_hb));
                                s.run_due(sched_hb.captured_through(),Some(cb)).await;
                            }
                        }
                    }
                }
            })
        };

        {
            let mut sess = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.forget_archive_host();
            *sess = Some(ActiveSession {
                meeting_id: meeting_id.clone(),
                demo,
                screenshot_epoch: Uuid::new_v4(),
                options,
                diarizer: session_diarizer,
                asr_worker: session_asr,
                captions,
                store,
                spool,
                host_token: host_token.clone(),
                guest_token: guest_token.clone(),
                notes,
                voice_listener,
                highlights_worker,
                accepting_frames,
                bg_stop_tx,
                audio_task,
                external_notes,
                heartbeat_task: Some(heartbeat_task),
                citation_task,
            });
        }

        {
            let mut sm = self
                .lifecycle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sm.transition(LifecycleState::Active)?;
        }

        Ok(MeetingStartOutcome {
            meeting_id,
            host_token,
            guest_token,
            cloud_enabled,
            consent_declined_reason,
        })
    }

    /// Desktop capture uses the port's broadcast feed. Subscribe before the
    /// port starts so the first device callback has a receiver.
    pub async fn start_capturing(
        self: &Arc<Self>,
        options: MeetingStartOptions,
        cancel: CancellationToken,
    ) -> MeetingResult<MeetingStartOutcome> {
        use tokio::sync::broadcast::error::{RecvError, TryRecvError};
        let mut rx = self.deps.audio_port.subscribe();
        let capture_only = options.capture_only;
        let outcome = self.start_session(options, SessionInput::Desktop).await?;
        let echo = self.echo_canceller();
        let (spool, asr, captions, notes) = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|s| {
                (
                    s.spool.clone(),
                    s.asr_worker.clone(),
                    s.captions.clone(),
                    s.notes.clone(),
                )
            })
            .ok_or_else(|| MeetingError::InvalidState("No active meeting.".into()))?;
        let (saved, latest) = watch::channel(None);
        let (preview, decode) = if capture_only {
            (None, None)
        } else {
            (
                PreviewWorker::start(asr, captions.clone()),
                Some(self.start_decoder(spool.clone(), latest, cancel, captions.clone())),
            )
        };
        let integrity = Arc::new(CaptureIntegrity::default());
        let losses = integrity.clone();
        let (stop, mut stopping) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut pending: [Option<AudioFrame>; 2] = [None, None];
            let mut timelines: [crate::capture::ChannelTimeline; 2] = Default::default();
            let mut speakers = SpeakerAudio::default();
            let queue = || {
                if !capture_only {
                    captions.queued();
                }
            };
            let save = |mut chunk: AudioFrame, speakers: &SpeakerAudio| -> MeetingResult<()> {
                if chunk.channel == AudioChannel::Me
                    && let Some(echo) = &echo
                    && let Some(played) = speakers.during(&chunk)
                    && let Some(clean) = echo.cancel(&chunk.samples_16k, &played)
                {
                    chunk.samples_16k = clean;
                }
                let registered = spool.register_chunk(&chunk).inspect_err(|_| {
                    losses.write_failed.store(true, Ordering::Relaxed);
                    if !capture_only {
                        captions.decoded();
                    }
                })?;
                if !capture_only {
                    saved.send_replace(Some(Arc::new((registered, chunk))));
                }
                Ok(())
            };
            let mut warning = None;
            let mut drain = false;
            loop {
                let next = if drain {
                    match rx.try_recv() {
                        Ok(frame) => Ok(frame),
                        Err(TryRecvError::Lagged(n)) => Err(RecvError::Lagged(n)),
                        Err(_) => break,
                    }
                } else {
                    tokio::select! {
                        _ = &mut stopping => {drain=true;continue;},
                        frame=rx.recv()=>frame,
                    }
                };
                let mut frame = match next {
                    Ok(frame) => frame,
                    Err(RecvError::Closed) => break,
                    Err(RecvError::Lagged(n)) => {
                        let total = losses.dropped_frames.fetch_add(n, Ordering::Relaxed) + n;
                        warning = Some(format!("Lost {total} audio frames during capture."));
                        continue;
                    }
                };
                let index = usize::from(frame.channel == AudioChannel::Others);
                let slot = &mut pending[index];
                if timelines[index].align(&mut frame)
                    && let Some(before) = slot.take()
                {
                    queue();
                    if let Err(err) = save(before, &speakers) {
                        warning.get_or_insert_with(|| err.to_string());
                    }
                }
                if frame.samples_16k.is_empty() {
                    continue;
                }
                notes.observe_audio(frame.end_s);
                if frame.channel == AudioChannel::Others && echo.is_some() {
                    speakers.push(&frame);
                }
                // CPAL emits short callbacks. Decode contiguous windows per
                // input instead of sending milliseconds of speech to ASR.
                let ready = slot.as_ref().map_or(0, |f| f.samples_16k.len())
                    + frame.samples_16k.len()
                    >= 48_000;
                if ready {
                    queue();
                }
                // Keep the final callback in the window for context, but
                // reserve the recognizer for the durable decode first.
                if !drain && let Some(worker) = &preview {
                    worker.offer(&frame);
                }
                if let Some(chunk) = slot {
                    chunk.samples_16k.extend(frame.samples_16k);
                    chunk.end_s = frame.end_s;
                } else {
                    *slot = Some(frame);
                }
                if ready
                    && let Some(chunk) = slot.take()
                    && let Err(err) = save(chunk, &speakers)
                {
                    warning.get_or_insert_with(|| err.to_string());
                }
            }
            for chunk in pending.into_iter().flatten() {
                queue();
                if let Err(err) = save(chunk, &speakers) {
                    warning.get_or_insert_with(|| err.to_string());
                }
            }
            drop(preview);
            drop(saved);
            let Some(decode) = decode else {
                return warning;
            };
            let decode_warning = decode.await.unwrap_or_else(|err| Some(err.to_string()));
            warning.or(decode_warning)
        });
        *self
            .capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(CaptureWorker {
            stop,
            task,
            integrity,
        });
        Ok(outcome)
    }

    /// The speech backend is synchronous and can spend seconds decoding
    /// or waiting for a paired computer. Keep it off the capture task. The
    /// newest frame goes straight to ASR. Older ones are already on disk.
    fn start_decoder(
        self: &Arc<Self>,
        spool: Arc<MeetingSpool>,
        mut latest: watch::Receiver<Option<Arc<(RegisteredChunk, AudioFrame)>>>,
        cancel: CancellationToken,
        captions: Arc<CaptionFeed>,
    ) -> JoinHandle<Option<String>> {
        let mut next = spool.chunk_count();
        let engine = Arc::downgrade(self);
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            runtime.block_on(async move {
                let mut warning = None;
                while latest.changed().await.is_ok() {
                    let Some(current) = latest.borrow_and_update().clone() else {
                        continue;
                    };
                    let (registered, frame) = current.as_ref();
                    let Some(engine) = engine.upgrade() else {
                        break;
                    };
                    while next < registered.index {
                        let result = match spool.read_pending(next) {
                            Ok(Some((older, audio))) => {
                                engine.process_frame(Some(&older), &audio, &cancel).await
                            }
                            Ok(None) => Ok(IngestFrameOutcome::default()),
                            Err(error) => Err(error),
                        };
                        if let Err(err) = result {
                            warning.get_or_insert_with(|| err.to_string());
                        }
                        captions.decoded();
                        next += 1;
                    }
                    next = registered.index + 1;
                    if let Err(err) = engine.process_frame(Some(registered), frame, &cancel).await {
                        warning.get_or_insert_with(|| err.to_string());
                    }
                    captions.decoded();
                }
                warning
            })
        })
    }

    /// Pause live meeting capture and clock.
    pub fn pause(&self) -> MeetingResult<()> {
        self.change_pause(true)
    }

    /// Resume live meeting capture and clock.
    pub fn resume(&self) -> MeetingResult<()> {
        self.change_pause(false)
    }

    fn change_pause(&self, paused: bool) -> MeetingResult<()> {
        // Serialize with End and screenshot publication. Validate on a copy
        // so that a failed capture or storage operation is safe to retry.
        let mut sm = self
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next = *sm;
        next.transition(if paused {
            LifecycleState::Paused
        } else {
            LifecycleState::Active
        })?;
        let mut guard = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sess = guard
            .as_mut()
            .ok_or_else(|| MeetingError::InvalidState("No active meeting.".into()))?;
        let apply_audio = if sess.demo {
            None
        } else {
            Some(self.deps.audio_port.prepare_pause(paused)?)
        };
        let store = Arc::clone(&sess.store);
        store.change_pause(paused, || {
            if let Some(apply) = apply_audio {
                apply();
            }
            if paused {
                sess.screenshot_epoch = Uuid::new_v4();
                sess.notes.capture().clock.pause();
            } else {
                sess.notes.capture().clock.resume();
            }
            sess.captions.set_paused(paused);
            sess.accepting_frames.store(!paused, Ordering::Release);
            *sm = next;
        })
    }

    /// Toggle AI insights off (`false`).
    ///
    /// Per `a24-insights-on-after-approval`, passing `true` is ALWAYS refused with
    /// [`INSIGHTS_APPROVAL_REQUIRED_MSG`] — callers must use [`Self::enable_live_intelligence`]
    /// with a named destination and fresh approval instead.
    pub fn set_cloud_enabled(&self, enabled: bool) -> MeetingResult<()> {
        if enabled {
            return Err(MeetingError::ConsentDeclined(
                INSIGHTS_APPROVAL_REQUIRED_MSG.to_owned(),
            ));
        }
        let notes = self.live_notes()?;
        notes.disable();
        Ok(())
    }

    /// Enable AI insights mid-meeting after fresh approval naming the exact destination
    /// (`a24-insights-on-after-approval`, `a30-dashboard-fresh-approval`).
    ///
    /// Advances the transcript delivery watermark to the current high-water mark so nothing
    /// spoken while AI insights were off is ever transmitted.
    pub async fn enable_live_intelligence(
        &self,
        destination: ConsentDestination,
        from_dashboard: bool,
    ) -> MeetingResult<i64> {
        self.live_notes()?.enable(destination, from_dashboard).await
    }

    fn live_notes(&self) -> MeetingResult<Arc<notes::LiveNotes>> {
        self.session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|session| session.notes.clone())
            .ok_or_else(|| MeetingError::InvalidState("No active meeting.".into()))
    }

    /// Validate and enqueue a request before telling the client it was accepted.
    pub fn queue_note_adjustment(&self, id: &str, text: &str) -> MeetingResult<QueuedNote> {
        let trimmed = text.trim();
        if trimmed.is_empty() || text.chars().count() > 4_000 {
            return Err(MeetingError::Validation(
                "Note request must be between 1 and 4000 characters.".to_owned(),
            ));
        }
        if !self.is_active() {
            return Err(MeetingError::InvalidState(
                NOTE_ADJUSTMENT_REQUIRES_INSIGHTS_MSG.into(),
            ));
        }
        let (scheduler, external) = {
            let guard = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(sess) = guard.as_ref().filter(|session| session.meeting_id == id) else {
                return Err(MeetingError::InvalidState(
                    NOTE_ADJUSTMENT_REQUIRES_INSIGHTS_MSG.to_owned(),
                ));
            };
            if sess.store.snapshot().cloud_enabled {
                (sess.notes.scheduler(), None)
            } else if sess.options.external_notes && !sess.options.capture_only {
                (None, Some(sess.external_notes.ask(text)?))
            } else {
                (None, None)
            }
        };
        if let Some((request_id, done)) = external {
            self.publish(ow_core::AppEvent::MeetingNoteAdjustmentRequested {
                meeting_id: id.to_owned(),
                request_id,
                text: trimmed.to_owned(),
            });
            return Ok(QueuedNote::External(done));
        }
        let inactive =
            || MeetingError::InvalidState(NOTE_ADJUSTMENT_REQUIRES_INSIGHTS_MSG.to_owned());
        Ok(QueuedNote::Builtin {
            scheduler: scheduler.ok_or_else(inactive)?,
            text: trimmed.to_owned(),
            activity: self.activity_callback(),
        })
    }

    /// Ingest one live dual-channel audio frame: spool -> ASR -> diarize -> store ->
    /// local voice commands & highlights -> optional live checkpoint.
    pub async fn ingest_frame(
        &self,
        frame: &AudioFrame,
        cancel: &CancellationToken,
    ) -> MeetingResult<IngestFrameOutcome> {
        if self.lifecycle_state() != LifecycleState::Active {
            return Ok(IngestFrameOutcome::default());
        }

        self.process_frame(None, frame, cancel).await
    }

    async fn process_frame(
        &self,
        registered: Option<&RegisteredChunk>,
        frame: &AudioFrame,
        cancel: &CancellationToken,
    ) -> MeetingResult<IngestFrameOutcome> {
        let (store, spool, voice_listener, highlights_worker, diarizer, asr, captions) = {
            let guard = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(sess) = guard.as_ref() else {
                return Ok(IngestFrameOutcome::default());
            };
            if sess.demo {
                return Ok(IngestFrameOutcome::default());
            }
            if registered.is_none() {
                sess.notes.observe_audio(frame.end_s);
            }
            (
                Arc::clone(&sess.store),
                Arc::clone(&sess.spool),
                sess.voice_listener.clone(),
                Arc::clone(&sess.highlights_worker),
                sess.diarizer.clone(),
                sess.asr_worker.clone(),
                sess.captions.clone(),
            )
        };

        ingest_frame_inner(
            registered,
            Some(&captions),
            &asr,
            diarizer.as_ref(),
            &store,
            &spool,
            voice_listener.as_ref(),
            &highlights_worker,
            frame,
            cancel,
        )
        .await
    }

    /// Trigger a live checkpoint pass manually (useful in deterministic tests and heartbeats).
    pub async fn run_live_checkpoint(&self) -> MeetingResult<bool> {
        let sched = {
            let guard = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.as_ref().and_then(|s| s.notes.scheduler())
        };
        let Some(s) = sched else {
            return Ok(false);
        };
        let res = s
            .run_checkpoint(true, None, Some(self.activity_callback()))
            .await;
        Ok(res.is_some_and(|r| r.ok))
    }

    /// End the active meeting and run the full post-meeting finalization pipeline
    /// (`A24-20`..`A24-35`, `a24-native-agent-cores`, `a24-speaker-pass-desktop-only`).
    pub async fn end(&self, cancel: &CancellationToken) -> MeetingResult<MeetingEndOutcome> {
        self.end_with_handoff(cancel, None, || {}).await
    }

    /// Handoff is the last point that can use the speech model or the live
    /// session. Everything after it belongs to this saved meeting alone.
    pub async fn end_with_handoff(
        &self,
        cancel: &CancellationToken,
        progress: Option<crate::finalization::ProgressListener>,
        handoff: impl FnOnce(),
    ) -> MeetingResult<MeetingEndOutcome> {
        {
            let mut sm = self
                .lifecycle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !matches!(sm.state(), LifecycleState::Active | LifecycleState::Paused) {
                return Err(MeetingError::InvalidState(
                    "No active meeting to end.".to_owned(),
                ));
            }
            sm.transition(LifecycleState::Ending)?;
        }

        // Pull active session handles out while keeping store visible for finalization updates.
        let (
            meeting_id,
            demo,
            options,
            store,
            spool,
            approved_dest,
            private_through_s,
            live_healthy,
            live_err,
            scheduler,
            highlights_worker,
            audio_task,
            heartbeat_task,
            citation_task,
        ) = {
            let mut guard = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(sess) = guard.as_mut() else {
                return Err(MeetingError::InvalidState("No active meeting.".to_owned()));
            };
            sess.accepting_frames.store(false, Ordering::Release);
            sess.external_notes.close_requests();
            if let Some(voice) = &sess.voice_listener {
                voice.stop();
            }
            sess.captions.set_paused(true);
            let _ = sess.bg_stop_tx.send(true);
            let end_time = Utc::now().to_rfc3339();
            let paused = sess.notes.capture().clock.paused_total_ms();
            if paused > 0
                && let Err(err) = self.deps.repo.set_paused_total(&sess.meeting_id, paused)
            {
                tracing::warn!(%err, "Could not save paused time");
            }
            sess.store.update_runtime(|s| {
                s.status = "ending".to_owned();
                s.ended_at = Some(end_time);
            });
            let route = sess.notes.finish();
            (
                sess.meeting_id.clone(),
                sess.demo,
                sess.options.clone(),
                Arc::clone(&sess.store),
                Arc::clone(&sess.spool),
                route.destination,
                route.private_through_s,
                route.online,
                route.error,
                route.scheduler,
                Arc::clone(&sess.highlights_worker),
                sess.audio_task.take(),
                sess.heartbeat_task.take(),
                sess.citation_task.take(),
            )
        };

        // 1. Drain capture, stop background consumer & heartbeat tasks, and stop live core/scheduler (`a24-native-agent-cores`).
        let mut capture_warning = if demo {
            None
        } else {
            self.deps.audio_port.stop().err().map(|e| e.to_string())
        };
        let worker = self
            .capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(worker) = worker {
            let _ = worker.stop.send(());
            let warning = worker
                .task
                .await
                .unwrap_or_else(|err| Some(err.to_string()));
            capture_warning = warning.or(capture_warning);
        }
        if let Some(s) = scheduler {
            s.shutdown();
        }
        if let Some(mut handle) = audio_task
            && tokio::time::timeout(Duration::from_secs(2), &mut handle)
                .await
                .is_err()
        {
            handle.abort();
        }
        if let Some(task) = citation_task {
            task.abort();
            let _ = task.await;
        }
        if let Some(mut handle) = heartbeat_task
            && tokio::time::timeout(Duration::from_secs(2), &mut handle)
                .await
                .is_err()
        {
            handle.abort();
        }
        // Never run cloud passes over a partial live transcript. Keep the
        // spool recoverable until every captured chunk has been committed.
        if capture_warning.is_none() && spool.has_pending_chunks() {
            capture_warning = Some("Some recorded audio still needs transcription.".to_owned());
        }
        let sealed = if let Some(warning) = &capture_warning {
            Err(MeetingError::Capture(warning.clone()))
        } else {
            // Sealing a long recording can involve hundreds of MiB of disk I/O.
            tokio::task::spawn_blocking(move || spool.finalize())
                .await
                .unwrap_or_else(|err| Err(MeetingError::Capture(err.to_string())))
        };
        let (mic_wav, lb_wav) = match sealed {
            Ok(paths) => paths,
            Err(err) => {
                // Capture is already stopped. Leave the original PCM and active
                // manifest intact for recovery without blocking the next session.
                let now = Utc::now().to_rfc3339();
                let state = store.update_runtime(|s| {
                    s.status = "needs_recovery".to_owned();
                    s.finalization.status = "failed".to_owned();
                    s.finalization.headline = "Meeting audio needs recovery".to_owned();
                    s.finalization.detail = err.to_string();
                    s.finalization.updated_at = now;
                });
                self.archive_session();
                self.mark_failed();
                if capture_warning.is_some() {
                    return Ok(MeetingEndOutcome {
                        capture_warning,
                        meeting_id,
                        stats: summary_stats(&state, &store.segments()),
                        finalization: state.finalization,
                    });
                }
                return Err(err);
            }
        };

        {
            let mut sm = self
                .lifecycle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = sm.transition(LifecycleState::Finalizing);
        }

        let cloud_enabled = store.snapshot().cloud_enabled && approved_dest.is_some();
        let external = self.external_notes_for(&meeting_id).filter(|_| {
            approved_dest.is_none() && (options.polish_at_end || options.report_at_end)
        });
        let mut end_run = EndRun::plan(&FinalizationPlanOptions {
            engine_name: options.engine_name.clone(),
            redecode_enabled: options.redecode_at_end,
            cloud_insights_enabled: cloud_enabled || external.is_some(),
            highlights_enabled: options.highlights_enabled,
            insight_review_enabled: cloud_enabled && options.insight_review_enabled,
        });
        end_run.observe(progress);
        end_run.sync(&store);

        // Step 1: Audio Re-transcription (local offline clean re-decode).
        if options.redecode_at_end {
            end_run.set_step(
                FinalizationStepKey::Redecode,
                "running",
                "Transcribing saved audio on this computer…",
                Some(&store),
            );
            let saved_store = Arc::clone(&store);
            let asr = self
                .saved_asr
                .for_saved_audio(options.redecode_coverage_guard, options.speakers_enabled)
                .with_language(options.asr_language.as_deref());
            let token = cancel.clone();
            let mut updates = end_run.clone();
            let result = tokio::task::spawn_blocking(move || {
                asr.redecode_saved(
                    &saved_store,
                    mic_wav.as_deref(),
                    lb_wav.as_deref(),
                    &token,
                    |detail| updates.window_progress(detail),
                )
            })
            .await
            .unwrap_or_else(|err| Err(MeetingError::Capture(err.to_string())));
            match result.and_then(|mut out| {
                cancel.check()?;
                if !out.guarded_discarded && !out.segments.is_empty() {
                    let identified = out.identified_speakers();
                    out.commit_saved(&store)?;
                    if identified {
                        end_run.set_step(
                            FinalizationStepKey::SpeakerId,
                            "done",
                            "Identified speakers locally.",
                            Some(&store),
                        );
                    }
                }
                Ok(out)
            }) {
                Ok(out) => {
                    let detail = out
                        .reason
                        .unwrap_or_else(|| "Re-transcription complete.".to_owned());
                    let status = if out.guarded_discarded {
                        "failed"
                    } else {
                        "done"
                    };
                    end_run.set_step(FinalizationStepKey::Redecode, status, detail, Some(&store));
                }
                Err(err) => {
                    end_run.set_step(
                        FinalizationStepKey::Redecode,
                        "failed",
                        err.to_string(),
                        Some(&store),
                    );
                }
            }
        }

        // Local speaker identification runs on the new intervals during re-decode.
        // Sending system audio to OpenAI remains a separate desktop action.

        // Step 3: State Finalization (deterministic repair).
        end_run.set_step(
            FinalizationStepKey::StateFinalize,
            "running",
            "Repairing and saving meeting state…",
            Some(&store),
        );
        let repairs = store.repair();
        end_run.set_step(
            FinalizationStepKey::StateFinalize,
            "done",
            format!("Meeting state finalized ({repairs} repair(s))."),
            Some(&store),
        );

        store.update_runtime(|s| s.status = "finalizing".to_owned());
        if let Some(notes) = external {
            let redecoded = end_run.document().steps.iter().any(|step| {
                step.key == FinalizationStepKey::Redecode.as_str() && step.status == "done"
            });
            end_run
                .await_external(&store, &notes, cancel, || {
                    self.publish(ow_core::AppEvent::MeetingFinalizationReady {
                        meeting_id: meeting_id.clone(),
                        want_polish: options.polish_at_end,
                        want_report: options.report_at_end,
                        redecoded,
                        timeout_s: crate::agent::external::FINALIZATION_TIMEOUT.as_secs_f64(),
                    });
                })
                .await;
        }

        // Release capture and speech exactly once. A new meeting can now
        // start while this meeting's built-in notes and local review finish.
        let log = self.activity_log();
        let activity_cb: Arc<dyn Fn(ActivityTick) + Send + Sync> =
            Arc::new(move |tick| log.record(tick, "final"));
        self.archive_session();
        self.lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .transition(LifecycleState::Ended)?;
        handoff();

        // Step 4: Final Cleanup & Report (through a throwaway core when live core was consented & healthy).
        if cloud_enabled && !options.polish_at_end && !options.report_at_end {
            end_run.set_step(
                FinalizationStepKey::CleanupReport,
                "skipped",
                "Transcript cleanup and the final report are turned off in Settings.",
                Some(&store),
            );
        } else if cloud_enabled {
            let sources: Arc<dyn ReadSourceProvider> = self
                .deps
                .read_sources
                .clone()
                .unwrap_or_else(|| Arc::new(DisabledReadSources));
            if !live_healthy {
                let why = live_err.unwrap_or_else(|| "Live agent did not stay online.".to_owned());
                end_run.set_step(
                    FinalizationStepKey::CleanupReport,
                    "failed",
                    format!(
                        "Meeting intelligence is offline; final cloud insights could not run. {why}"
                    ),
                    Some(&store),
                );
            } else if let (Some(dest), Some(factory)) = (&approved_dest, &self.deps.core_factory) {
                end_run.set_step(
                    FinalizationStepKey::CleanupReport,
                    "running",
                    "Running final transcript cleanup and consolidation…",
                    Some(&store),
                );
                match factory(dest) {
                    Ok(throwaway) => {
                        if let Err(err) = throwaway.initialize().await {
                            end_run.set_step(
                                FinalizationStepKey::CleanupReport,
                                "failed",
                                err.to_string(),
                                Some(&store),
                            );
                        } else {
                            let mut step_err: Option<String> = None;
                            let approved_segments = || {
                                let mut segments = store.segments();
                                if let Some(end) = private_through_s {
                                    segments.retain(|s| s.start_s >= end);
                                }
                                segments
                            };
                            if options.polish_at_end {
                                let segs = approved_segments();
                                if let Err(e) = polish_transcript_with_activity(
                                    &throwaway,
                                    &store,
                                    &sources,
                                    &segs,
                                    POLISH_TIMEOUT_S,
                                    Some(activity_cb.clone()),
                                )
                                .await
                                {
                                    step_err = Some(e);
                                }
                            }
                            if step_err.is_none() && options.report_at_end {
                                let host: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
                                    Arc::clone(&store),
                                    "final_consolidation",
                                    Arc::clone(&sources),
                                ));
                                let payload = CheckpointPayload {
                                    request_id: Uuid::new_v4().simple().to_string(),
                                    state_snapshot: store.snapshot(),
                                    recent_segments: Vec::new(),
                                    new_segments: approved_segments(),
                                    is_polish: false,
                                    is_consolidation: true,
                                    is_note_taker: false,
                                    note_adjustment: None,
                                    report_views: options.report_views.clone(),
                                };
                                match run_agent_call_bounded_with_activity(
                                    &throwaway,
                                    payload,
                                    host,
                                    Duration::from_secs(900),
                                    Some(activity_cb),
                                )
                                .await
                                {
                                    Some(r) if r.ok => {}
                                    Some(r) => {
                                        step_err =
                                            Some(r.error.unwrap_or_else(|| {
                                                "Final report failed".to_owned()
                                            }));
                                    }
                                    None => {
                                        step_err = Some("Final report timed out.".to_owned());
                                    }
                                }
                            }
                            throwaway.shutdown();
                            store.repair();

                            if let Some(err) = step_err {
                                end_run.set_step(
                                    FinalizationStepKey::CleanupReport,
                                    "failed",
                                    err,
                                    Some(&store),
                                );
                            } else {
                                end_run.set_step(
                                    FinalizationStepKey::CleanupReport,
                                    "done",
                                    "Final cleanup and report complete.",
                                    Some(&store),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        end_run.set_step(
                            FinalizationStepKey::CleanupReport,
                            "failed",
                            err.to_string(),
                            Some(&store),
                        );
                    }
                }
            }
        }

        // Verify card citations locally after Step 4 final report/cleanup (`a29-local-meeting-judgments`).
        // Cleanly skips when no local FastJudge is configured.
        if options.citations_enabled {
            let _ = CitationVerifier::new(self.deps.fast_judge.clone())
                .verify_store(&store)
                .await;
        }

        // Step 5: Final Highlights (local-only catch-up including partial last minute).
        if options.highlights_enabled {
            end_run.set_step(
                FinalizationStepKey::FinalHighlights,
                "running",
                "Catching up final highlights…",
                Some(&store),
            );
            let added = highlights_worker.finalize().await;
            end_run.set_step(
                FinalizationStepKey::FinalHighlights,
                "done",
                format!("Added {} final highlight(s).", added.len()),
                Some(&store),
            );
        }

        // Step 6: Insight Review (strictly local Fast Judgments).
        if cloud_enabled && options.insight_review_enabled {
            end_run.set_step(
                FinalizationStepKey::InsightReview,
                "running",
                "Checking insights with local Fast Judgments…",
                Some(&store),
            );
            let reviewer = InsightReviewer::new(
                self.deps.fast_judge.clone(),
                options.insight_review_sensitivity,
                12.0,
            );
            let review_out = reviewer.run(&store).await;
            let step_status = match review_out.status.as_str() {
                "unavailable" => "skipped",
                "failed" | "partial" => "failed",
                _ => "done",
            };
            end_run.set_step(
                FinalizationStepKey::InsightReview,
                step_status,
                review_out.message,
                Some(&store),
            );
        }

        let final_doc = end_run.finish(Some(&store));
        store.update_runtime(|s| s.status = "ended".to_owned());
        let stats = final_doc.summary_stats.clone().unwrap_or_default();

        Ok(MeetingEndOutcome {
            capture_warning,
            meeting_id,
            finalization: final_doc,
            stats,
        })
    }

    /// Register a browser guest participant in the active meeting store.
    pub fn add_guest(&self, display_name: &str) -> MeetingResult<Participant> {
        let store = self
            .active_store()
            .ok_or_else(|| MeetingError::InvalidState("No active meeting.".to_owned()))?;
        Self::add_guest_to(&store, display_name)
    }

    pub(crate) fn add_guest_to(
        store: &MeetingStateStore,
        display_name: &str,
    ) -> MeetingResult<Participant> {
        let trimmed: String = display_name.trim().chars().take(80).collect();
        let name = if trimmed.is_empty() {
            "Guest".to_owned()
        } else {
            trimmed
        };
        let results = store.apply(
            ActorType::System,
            Some("ws"),
            &[json!({
                "op": "upsert_participant",
                "display_name": name,
                "kind": "guest",
                "is_provisional": false,
            })],
        );
        let first = results
            .first()
            .ok_or_else(|| MeetingError::Validation("guest_rejected".to_owned()))?;
        if !first.ok {
            return Err(MeetingError::Validation(
                first
                    .reason
                    .clone()
                    .unwrap_or_else(|| "guest_rejected".to_owned()),
            ));
        }
        let p_val = first
            .effect
            .as_ref()
            .and_then(|e| e.get("participant"))
            .cloned()
            .ok_or_else(|| MeetingError::Validation("guest_rejected".to_owned()))?;
        Ok(serde_json::from_value(p_val)?)
    }

    /// Scope desktop edits to the recording the host was looking at, including
    /// during handoff. The clock, participant and store all belong to that session.
    pub fn edit_live_meeting(
        &self,
        meeting_id: &str,
        title: Option<&str>,
        brief: Option<&str>,
        note: Option<&str>,
    ) -> MeetingResult<()> {
        if !self.is_active() {
            return Err(MeetingError::InvalidState("No active meeting.".into()));
        }
        let guard = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = guard
            .as_ref()
            .filter(|s| s.meeting_id == meeting_id)
            .ok_or_else(|| {
                MeetingError::InvalidState("This meeting is no longer active.".into())
            })?;
        let mut ops = Vec::new();
        if let Some(text) = title {
            ops.push(json!({"op": "set_title", "text": text}));
        }
        if let Some(text) = brief {
            ops.push(json!({"op": "set_meeting_intent", "text": text}));
        }
        if let Some(text) = note {
            let seconds = session.notes.capture().clock.elapsed_s();
            ops.push(json!({
                "op": "add_item", "card": "user_notes", "text": text,
                "data": {"start_s": (seconds * 10.0).round() / 10.0}
            }));
        }
        for result in session.store.apply(ActorType::Host, Some("p_me"), &ops) {
            if !result.ok {
                return Err(MeetingError::Validation(
                    result
                        .reason
                        .unwrap_or_else(|| "Meeting edit failed.".into()),
                ));
            }
        }
        Ok(())
    }

    /// Apply one dashboard client action (host or guest) to the active meeting store.
    pub fn apply_client_action(
        &self,
        actor_type: ActorType,
        actor_id: Option<&str>,
        op: Value,
    ) -> MeetingResult<Vec<OpResult>> {
        self.apply_action_for(None, actor_type, actor_id, op)
    }

    fn edit_target(
        &self,
        expected: Option<&DashboardSession>,
    ) -> MeetingResult<(Arc<MeetingStateStore>, Option<Arc<OnlineDiarizer>>)> {
        let guard = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = guard
            .as_ref()
            .filter(|s| {
                expected.is_none_or(|e| Arc::ptr_eq(&s.store, &e.store) && s.host_token == e.host)
            })
            .ok_or_else(|| MeetingError::InvalidState("No active meeting.".into()))?;
        Ok((session.store.clone(), session.diarizer.clone()))
    }

    pub(crate) fn apply_action_for(
        &self,
        expected: Option<&DashboardSession>,
        actor_type: ActorType,
        actor_id: Option<&str>,
        op: Value,
    ) -> MeetingResult<Vec<OpResult>> {
        let (store, diarizer) = self.edit_target(expected)?;
        let results = store.apply(actor_type, actor_id, std::slice::from_ref(&op));
        // A rejected or rolled-back edit must never become a voice anchor.
        if results.first().is_some_and(|r| r.ok)
            && actor_type == ActorType::Host
            && op.get("op").and_then(Value::as_str) == Some("reassign_segment_speaker")
            && let Some(seg_id) = op.get("segment_id").and_then(Value::as_str)
            && let Some(diarizer) = diarizer
        {
            if let Some(pid) = op.get("participant_id").and_then(Value::as_str) {
                diarizer.pin(seg_id, pid);
            } else {
                diarizer.restore_labels(&store.segments());
            }
        }
        Ok(results)
    }

    /// Host-only undo on the active meeting store.
    pub fn undo(&self, seq: u64, actor_id: Option<&str>) -> MeetingResult<OpResult> {
        self.undo_for(None, seq, actor_id)
    }

    pub(crate) fn undo_for(
        &self,
        expected: Option<&DashboardSession>,
        seq: u64,
        actor_id: Option<&str>,
    ) -> MeetingResult<OpResult> {
        let (store, diarizer) = self.edit_target(expected)?;
        let result = store.undo(seq, actor_id);
        if result.ok
            && let Some(diarizer) = diarizer
        {
            diarizer.restore_labels(&store.segments());
        }
        Ok(result)
    }

    /// Rotate both host and guest capability tokens for the active meeting (`A24-66`).
    pub fn regenerate_tokens(&self) -> MeetingResult<RotatedTokens> {
        let mut guard = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(sess) = guard.as_mut() else {
            return Err(MeetingError::InvalidState("No active meeting.".to_owned()));
        };
        sess.host_token = generate_capability_token("host");
        sess.guest_token = generate_capability_token("guest");
        Ok(RotatedTokens {
            host_token: sess.host_token.clone(),
            guest_token: sess.guest_token.clone(),
        })
    }

    fn archive_session(&self) {
        let mut session = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Guest links expire immediately. The host can follow the recording into
        // history until the next start or until the dashboard server shuts down.
        *self
            .archive_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            session.take().map(|s| s.host_token.clone());
    }

    fn mark_failed(&self) {
        if let Ok(mut sm) = self.lifecycle.lock() {
            let _ = sm.transition(LifecycleState::Failed);
        }
    }
}

fn generate_capability_token(prefix: &str) -> String {
    format!("{prefix}-{}", Uuid::new_v4().simple())
}

fn make_activity_callback(log: Arc<ActivityLog>) -> Arc<dyn Fn(ActivityTick) + Send + Sync> {
    Arc::new(move |tick| log.record(tick, "live"))
}

#[allow(clippy::too_many_arguments)]
async fn ingest_frame_inner(
    registered: Option<&RegisteredChunk>,
    captions: Option<&CaptionFeed>,
    asr_worker: &MeetingAsrWorker,
    diarizer: Option<&Arc<OnlineDiarizer>>,
    store: &Arc<MeetingStateStore>,
    spool: &Arc<MeetingSpool>,
    voice_listener: Option<&Arc<LiveVoice>>,
    highlights_worker: &Arc<LiveHighlightsWorker>,
    frame: &AudioFrame,
    cancel: &CancellationToken,
) -> MeetingResult<IngestFrameOutcome> {
    let background_voice = registered.is_some();
    let saved;
    let registered = match registered {
        Some(chunk) => chunk,
        None => {
            saved = spool.register_chunk(frame)?;
            &saved
        }
    };
    // A completed chunk is decoded exactly once. Live captions arrive
    // independently while this chunk is still being captured.
    let mut decoded = asr_worker.decode_live(frame, cancel, |_, ordinal| {
        crate::asr::stable_segment_id(&registered.meeting_id, registered.number, ordinal)
    })?;

    if !decoded.is_empty() {
        // Assign Me participant for mic segments or run OnlineDiarizer for loopback.
        if frame.channel == AudioChannel::Me {
            for seg in &mut decoded {
                seg.speaker_participant_id = Some("p_me".to_owned());
                seg.speaker_label = Some("Me".to_owned());
            }
        } else if let Some(diarizer) = diarizer {
            let mut audio_map = HashMap::new();
            for seg in &decoded {
                // Slice `frame.samples_16k` to each segment's exact `[seg.start_s, seg.end_s]` window
                // rather than attributing the entire frame to every segment.
                let slice = slice_audio_for_segment(
                    &frame.samples_16k,
                    ow_engine::TARGET_SAMPLE_RATE,
                    frame.start_s,
                    seg.start_s,
                    seg.end_s,
                );
                audio_map.insert(seg.id.clone(), slice.to_vec());
            }
            assign_segment_speakers(
                diarizer,
                store,
                &mut decoded,
                &audio_map,
                ow_engine::TARGET_SAMPLE_RATE,
            );
        }
    }

    let committed = store.append_segments(decoded)?;
    spool.mark_chunk_committed(&registered.record.id)?;
    if let Some(feed) = captions {
        feed.committed(frame);
    }

    let mut voice_triggered = false;
    if let Some(vl) = voice_listener {
        for seg in &committed {
            if vl.observe(seg, background_voice).await {
                voice_triggered = true;
            }
        }
    }

    highlights_worker.observe(&committed);

    // The heartbeat owns all scheduled work. Audio ingestion must never wait for an agent.

    Ok(IngestFrameOutcome {
        preview: None,
        committed_segments: committed,
        voice_command_triggered: voice_triggered,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use async_trait::async_trait;
    use ow_ai::agents::{FakeAgentRunner, InstalledAgent, InstalledAgentRunner, PassOutcome};
    use ow_ai::error::CancelToken;
    use ow_db::Database;
    use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend};
    use ow_engine::{Transcript, TranscriptSegment};

    use crate::agent::loop_runner::InstalledAgentCore;
    use crate::asr::MeetingAsrConfig;
    use crate::capture::FakeMeetingAudioPort;
    use crate::consent::ScriptedConsentGate;
    use crate::diarize::SpeakerEmbedder;

    struct RecordingSliceEmbedder {
        lengths: Mutex<Vec<usize>>,
    }

    impl SpeakerEmbedder for RecordingSliceEmbedder {
        fn embed(&self, pcm_16k: &[f32]) -> MeetingResult<Option<Vec<f32>>> {
            self.lengths.lock().unwrap().push(pcm_16k.len());
            if pcm_16k.len() < crate::diarize::MIN_EMBED_SAMPLES {
                return Ok(None);
            }
            Ok(Some(vec![1.0, 0.0, 0.0, 0.0]))
        }

        fn is_available(&self) -> bool {
            true
        }
    }

    struct LocalJudgeAlwaysYes;

    #[async_trait]
    impl FastJudge for LocalJudgeAlwaysYes {
        async fn judge(
            &self,
            _state: &Value,
            _questions: &Value,
            _timeout_s: Option<f64>,
            _cancel: &CancelToken,
        ) -> Option<Value> {
            if _questions["q"]["type"] == "choice" {
                return Some(json!({"q":{"choice":"supported","confidence":0.92}}));
            }
            Some(json!({ "q": 0.92 }))
        }

        fn model(&self) -> String {
            "local-test-judge".to_owned()
        }

        fn is_local(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn failed_pause_and_resume_keep_capture_clock_storage_and_subscribers_in_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Database::in_memory().unwrap();
        let repo = Arc::new(MeetingsRepository::new(db.clone()));
        let audio = Arc::new(FakeMeetingAudioPort::new());
        let engine = MeetingEngine::new(MeetingEngineDeps {
            repo: repo.clone(),
            audio_port: audio.clone(),
            asr_worker: Arc::new(MeetingAsrWorker::new(
                Arc::new(FakeSpeechBackend::new()),
                MeetingAsrConfig::default(),
            )),
            diarizer: None,
            consent_gate: Arc::new(ScriptedConsentGate::with_insights_sequence(vec![])),
            core_factory: None,
            read_sources: None,
            fast_judge: None,
        });
        let started = engine
            .start(MeetingStartOptions {
                spool_root: tmp.path().to_path_buf(),
                ..Default::default()
            })
            .await
            .unwrap();
        let store = engine.active_store().unwrap();
        let mut events = store.subscribe();
        let selection = engine
            .begin_meeting_screenshot(&started.meeting_id)
            .unwrap();
        let check = |paused: bool, seq: u64| {
            let status = if paused { "paused" } else { "active" };
            let lifecycle = if paused {
                LifecycleState::Paused
            } else {
                LifecycleState::Active
            };
            assert_eq!(engine.lifecycle_state(), lifecycle);
            assert_eq!(audio.is_paused(), paused);
            let state = store.snapshot();
            assert_eq!(state.status, status);
            assert_eq!(state.seq, seq);
            let row = repo.get(&started.meeting_id).unwrap().unwrap();
            assert_eq!(row.status, status);
            let doc: Value = serde_json::from_str(row.state_json.as_deref().unwrap()).unwrap();
            assert_eq!(doc["status"], status);
            assert_eq!(doc["seq"], seq);
            let session = engine.session.lock().unwrap();
            let live = session.as_ref().unwrap();
            assert_eq!(live.notes.capture().clock.is_paused(), paused);
            assert_eq!(live.accepting_frames.load(Ordering::Acquire), !paused);
        };
        for paused in [true, false] {
            let change = || {
                if paused {
                    engine.pause()
                } else {
                    engine.resume()
                }
            };
            let seq = store.snapshot().seq;
            audio.fail_next_pause_change();
            assert!(matches!(change(), Err(MeetingError::Capture(_))));
            check(!paused, seq);
            assert!(events.try_recv().is_err());

            db.with_conn(|conn| {
                conn.execute_batch(
                    "CREATE TEMP TRIGGER fail_status BEFORE UPDATE OF status ON meetings
                    BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
                )?;
                Ok(())
            })
            .unwrap();
            assert!(
                change()
                    .unwrap_err()
                    .to_string()
                    .contains("Could not persist")
            );
            check(!paused, seq);
            assert!(events.try_recv().is_err());
            assert_eq!(engine.meeting_screenshot_is_current(&selection), paused);

            db.with_conn(|conn| {
                conn.execute_batch("DROP TRIGGER fail_status;")?;
                Ok(())
            })
            .unwrap();
            change().unwrap();
            check(paused, seq + 1);
            assert_eq!(events.try_recv().unwrap().seq, seq + 1);
            assert!(events.try_recv().is_err());
        }
        assert!(!engine.meeting_screenshot_is_current(&selection));
        engine.end(&CancellationToken::none()).await.unwrap();
        assert!(engine.pause().is_err());
        assert_eq!(
            repo.get(&started.meeting_id).unwrap().unwrap().status,
            "ended"
        );
    }

    #[tokio::test]
    async fn captured_audio_is_saved_and_transcribed_once() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = Arc::new(MeetingsRepository::new(Database::in_memory().expect("db")));
        let audio_port = Arc::new(FakeMeetingAudioPort::new());
        let speech = Arc::new(FakeSpeechBackend::new());
        speech.load_model(ModelLoadConfig::default()).expect("load");
        let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
            repo,
            audio_port: Arc::clone(&audio_port) as Arc<dyn MeetingAudioPort>,
            asr_worker: Arc::new(MeetingAsrWorker::new(
                speech as Arc<dyn SpeechBackend>,
                MeetingAsrConfig::default(),
            )),
            diarizer: None,
            consent_gate: Arc::new(ScriptedConsentGate::with_insights_sequence(vec![])),
            core_factory: None,
            read_sources: None,
            fast_judge: None,
        }));
        let started = engine
            .start_capturing(
                MeetingStartOptions {
                    spool_root: tmp.path().to_path_buf(),
                    ..Default::default()
                },
                CancellationToken::none(),
            )
            .await
            .expect("start");
        for second in 0..4 {
            assert!(audio_port.push_frame(AudioFrame {
                channel: AudioChannel::Me,
                samples_16k: vec![0.25; 16_000],
                start_s: f64::from(second),
                end_s: f64::from(second + 1),
            }));
            // Give the capture tasks the time a real meeting does.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        engine.end(&CancellationToken::none()).await.expect("end");
        let wav = tmp.path().join(&started.meeting_id).join("session_mic.wav");
        let saved = (std::fs::metadata(wav).expect("wav").len() as f64 / 2.0 / 16_000.0).round();
        assert_eq!(saved, 4.0, "four seconds were spoken");
    }

    #[tokio::test]
    async fn engine_consumes_audio_port_slices_segments_records_activity_and_verifies_citations() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db = Database::in_memory().expect("db");
        let repo = Arc::new(MeetingsRepository::new(db));
        let audio_port = Arc::new(FakeMeetingAudioPort::new());

        let speech = Arc::new(FakeSpeechBackend::new());
        speech.load_model(ModelLoadConfig::default()).expect("load");
        // Queue a 2-segment loopback decode covering [0.0..1.0] and [1.0..2.0] inside a 2.0s frame
        let two_seg_transcript = Transcript {
            text: "First speaker. Second speaker.".to_owned(),
            words: Vec::new(),
            audio_processed_s: 2.0,
            segments: vec![
                TranscriptSegment {
                    start_s: 0.0,
                    end_s: 1.0,
                    text: "First speaker.".to_owned(),
                },
                TranscriptSegment {
                    start_s: 1.0,
                    end_s: 2.0,
                    text: "Second speaker.".to_owned(),
                },
            ],
        };
        speech.push_response(Ok(two_seg_transcript));
        let asr = Arc::new(MeetingAsrWorker::new(
            Arc::clone(&speech) as Arc<dyn SpeechBackend>,
            MeetingAsrConfig::default(),
        ));

        let slice_embedder = Arc::new(RecordingSliceEmbedder {
            lengths: Mutex::new(Vec::new()),
        });
        let diarizer = Arc::new(OnlineDiarizer::new(
            Arc::clone(&slice_embedder) as Arc<dyn SpeakerEmbedder>
        ));

        let runner = Arc::new(FakeAgentRunner::new());
        runner.register_agent(InstalledAgent {
            id: "claude_code".to_owned(),
            path: PathBuf::from("claude"),
            version: "2.1.5".to_owned(),
            account: "Pro".to_owned(),
            signed_in: Some(true),
            problem: String::new(),
        });
        runner.push_outcome(PassOutcome {
            ok: true,
            text: "Live checkpoint done.".to_owned(),
            error: String::new(),
            usage: json!({}),
            canceled: false,
        });
        runner.push_outcome(PassOutcome {
            ok: true,
            text: "Final consolidation done.".to_owned(),
            error: String::new(),
            usage: json!({}),
            canceled: false,
        });

        let runner_for_factory: Arc<dyn InstalledAgentRunner> =
            Arc::clone(&runner) as Arc<dyn InstalledAgentRunner>;
        let core_factory: AgentCoreFactory = Arc::new(move |_| {
            Ok(Arc::new(InstalledAgentCore::new(
                "claude_code",
                "haiku",
                "low",
                Arc::clone(&runner_for_factory),
            )) as Arc<dyn MeetingAgentCore>)
        });

        let consent = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![
            ConsentDecision::Approved,
        ]));
        let engine = MeetingEngine::new(MeetingEngineDeps {
            repo: Arc::clone(&repo),
            audio_port: Arc::clone(&audio_port) as Arc<dyn MeetingAudioPort>,
            asr_worker: asr,
            diarizer: Some(diarizer),
            consent_gate: consent,
            core_factory: Some(core_factory),
            read_sources: None,
            fast_judge: Some(Arc::new(LocalJudgeAlwaysYes)),
        });

        let dest = ConsentDestination::installed_agent("claude_code", "Claude Code", "haiku");
        let started = engine
            .start(MeetingStartOptions {
                title: "Background Consumer Test".to_owned(),
                citations_enabled: true,
                spool_root: tmp.path().to_path_buf(),
                request_ai_insights: true,
                insights_destination: Some(dest),
                polish_at_end: false,
                highlights_enabled: true,
                ..Default::default()
            })
            .await
            .expect("start");
        assert!(started.cloud_enabled);

        // Push a 2.0-second (32,000 samples @ 16 kHz) loopback frame through `audio_port`
        // and let the background consumer task ingest it!
        let frame = AudioFrame {
            channel: AudioChannel::Others,
            samples_16k: vec![0.25f32; 32_000],
            start_s: 0.0,
            end_s: 2.0,
        };
        assert!(audio_port.push_frame(frame));

        let store = engine.active_store().expect("active store");
        let mut committed = Vec::new();
        for _ in 0..40 {
            committed = store.segments();
            if committed.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            committed.len(),
            2,
            "background audio consumer must commit both segments"
        );

        // Each segment received ONLY its own 1.0s (16,000-sample) slice instead of all 32,000 samples!
        let lengths = slice_embedder.lengths.lock().unwrap().clone();
        assert_eq!(lengths, vec![16_000, 16_000]);

        // Add a cited decision so `CitationVerifier::verify_store` verifies it on `end()`.
        let seg_id = committed[0].id.clone();
        let added = store.apply(
            ActorType::Agent,
            Some("agent"),
            &[json!({
                "op": "add_item",
                "card": "decisions",
                "text": "First speaker approved the launch",
                "evidence": [seg_id],
            })],
        );
        assert!(added[0].ok);
        let item_id = store.snapshot().cards["decisions"][0].id.clone();

        tokio::time::timeout(Duration::from_secs(2), async {
            while !store.snapshot().citation_checks.contains_key(&item_id) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("citation check must be visible before End");
        // Live checkpoint populates `recent_agent_activity`
        assert!(engine.run_live_checkpoint().await.expect("live checkpoint"));
        assert!(
            !engine.recent_agent_activity().is_empty(),
            "recent_agent_activity must record live agent ticks"
        );

        let before_end_ticks = engine.recent_agent_activity().len();
        let end_out = engine.end(&CancellationToken::none()).await.expect("end");
        assert_eq!(end_out.finalization.status, "complete");

        // Final pass recorded additional activity ticks
        assert!(
            engine.recent_agent_activity().len() > before_end_ticks,
            "recent_agent_activity must also record final agent ticks"
        );

        // CitationVerifier ran after Step 4 and marked the cited decision supported
        let final_state = store.snapshot();
        let check = final_state
            .citation_checks
            .get(&item_id)
            .expect("citation check must be populated by end()");
        assert!(check.supported);
        assert!(!check.invalidated);
    }
}
