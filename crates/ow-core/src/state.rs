//! Pure state machines, activity refusal gates, and ordered shutdown planning.
//!
//! Everything here is pure, synchronous, and free of OS/UI/async runtime dependencies so
//! every transition and gate can be unit-tested exhaustively.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};

// ---------------------------------------------------------------------------
// Dictation State Machine
// ---------------------------------------------------------------------------

/// Top-level dictation lifecycle state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationState {
    #[default]
    Idle,
    Recording,
    Transcribing,
    CleaningUp,
    Pasting,
}

impl DictationState {
    /// Returns `true` when `self -> next` is a valid dictation lifecycle transition.
    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Idle, Self::Recording | Self::Transcribing)
                | (Self::Recording, Self::Transcribing | Self::Idle)
                | (
                    Self::Transcribing,
                    Self::CleaningUp | Self::Pasting | Self::Idle
                )
                | (Self::CleaningUp, Self::Pasting | Self::Idle)
                | (Self::Pasting, Self::Idle)
        )
    }

    /// Returns `true` when a dictation or transcription pipeline stage is active.
    #[must_use]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// Stateful wrapper enforcing valid [`DictationState`] transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DictationStateMachine {
    state: DictationState,
}

impl DictationStateMachine {
    /// Create a new state machine starting in [`DictationState::Idle`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: DictationState::Idle,
        }
    }

    /// Current dictation state.
    #[must_use]
    pub const fn state(&self) -> DictationState {
        self.state
    }

    /// Attempt to transition to `next`, returning an error on an illegal transition.
    pub fn transition(&mut self, next: DictationState) -> CoreResult<DictationState> {
        if !self.state.can_transition_to(next) {
            return Err(CoreError::InvalidTransition {
                from: self.state,
                to: next,
            });
        }
        self.state = next;
        Ok(self.state)
    }

    /// Cancel any in-flight work and return to [`DictationState::Idle`].
    pub fn cancel(&mut self) -> DictationState {
        self.state = DictationState::Idle;
        self.state
    }
}

// ---------------------------------------------------------------------------
// Overlay State
// ---------------------------------------------------------------------------

/// Logical overlay states independent of visual look or status copy (`appcore/overlay_state.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayState {
    #[default]
    None,
    Recording,
    Processing,
    Transcribing,
    Cleaning,
    Canceling,
    SttEnabled,
    SttDisabled,
    CommandListening,
    Rewriting,
    WalkthroughRecording,
    WalkthroughCanceled,
}

impl OverlayState {
    /// Wire and log string representation matching OpenWhisper's `OverlayState` enum.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Recording => "recording",
            Self::Processing => "processing",
            Self::Transcribing => "transcribing",
            Self::Cleaning => "cleaning",
            Self::Canceling => "canceling",
            Self::SttEnabled => "stt_enabled",
            Self::SttDisabled => "stt_disabled",
            Self::CommandListening => "command_listening",
            Self::Rewriting => "rewriting",
            Self::WalkthroughRecording => "walkthrough_recording",
            Self::WalkthroughCanceled => "walkthrough_canceled",
        }
    }

    /// Returns `true` when the overlay represents an active capture state.
    #[must_use]
    pub const fn is_listening(self) -> bool {
        matches!(
            self,
            Self::Recording | Self::CommandListening | Self::WalkthroughRecording
        )
    }

    /// Returns `true` when the overlay represents a transient moment badge.
    #[must_use]
    pub const fn is_moment(self) -> bool {
        matches!(
            self,
            Self::Canceling | Self::SttEnabled | Self::SttDisabled | Self::WalkthroughCanceled
        )
    }
}

impl fmt::Display for OverlayState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OverlayState {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "none" => Ok(Self::None),
            "recording" => Ok(Self::Recording),
            "processing" => Ok(Self::Processing),
            "transcribing" => Ok(Self::Transcribing),
            "cleaning" => Ok(Self::Cleaning),
            "canceling" => Ok(Self::Canceling),
            "stt_enabled" => Ok(Self::SttEnabled),
            "stt_disabled" => Ok(Self::SttDisabled),
            "command_listening" => Ok(Self::CommandListening),
            "rewriting" => Ok(Self::Rewriting),
            "walkthrough_recording" => Ok(Self::WalkthroughRecording),
            "walkthrough_canceled" => Ok(Self::WalkthroughCanceled),
            other => Err(CoreError::InvalidConfig(format!(
                "unknown overlay state: {other}"
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// Meeting State Machine
// ---------------------------------------------------------------------------

/// Lifecycle state of a Meeting Mode session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingState {
    #[default]
    Idle,
    Starting,
    Active,
    Paused,
    Ending,
    Finalizing,
    Ended,
    Failed,
    NeedsRecovery,
}

impl MeetingState {
    /// Returns `true` when `self -> next` is a legal meeting lifecycle transition.
    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Idle, Self::Starting | Self::NeedsRecovery)
                | (Self::Starting, Self::Active | Self::Failed | Self::Idle)
                | (Self::Active, Self::Paused | Self::Ending | Self::Failed)
                | (Self::Paused, Self::Active | Self::Ending | Self::Failed)
                | (Self::Ending, Self::Finalizing | Self::Ended | Self::Failed)
                | (Self::Finalizing, Self::Ended | Self::Failed)
                | (
                    Self::NeedsRecovery,
                    Self::Finalizing | Self::Ended | Self::Failed
                )
                | (Self::Ended | Self::Failed, Self::Idle | Self::Starting)
        )
    }

    /// Returns `true` while live capture is claimed (`starting`, `active`, `paused`, `ending`).
    #[must_use]
    pub const fn is_live(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Active | Self::Paused | Self::Ending
        )
    }

    /// Returns `true` when live capture or post-meeting finalization is running.
    #[must_use]
    pub const fn is_busy(self) -> bool {
        self.is_live() || matches!(self, Self::Finalizing)
    }
}

/// Stateful wrapper enforcing valid [`MeetingState`] transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MeetingStateMachine {
    state: MeetingState,
}

impl MeetingStateMachine {
    /// Create a meeting state machine initialized in `initial`.
    #[must_use]
    pub const fn with_state(initial: MeetingState) -> Self {
        Self { state: initial }
    }

    /// Current meeting state.
    #[must_use]
    pub const fn state(&self) -> MeetingState {
        self.state
    }

    /// Attempt to transition to `next`.
    pub fn transition(&mut self, next: MeetingState) -> CoreResult<MeetingState> {
        if !self.state.can_transition_to(next) {
            return Err(CoreError::InvalidMeetingTransition {
                from: self.state,
                to: next,
            });
        }
        self.state = next;
        Ok(self.state)
    }
}

// ---------------------------------------------------------------------------
// Activity State & Refusal Gates
// ---------------------------------------------------------------------------

/// Point-in-time snapshot of every cross-cutting app activity (`appcore/activity.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ActivitySnapshot {
    pub startup_ready: bool,
    pub shutting_down: bool,
    pub recovery_running: bool,
    pub backup_in_progress: bool,
    pub meeting_setup_open: bool,
    pub meeting_active: bool,
    pub meeting_finishing: bool,
    pub recording: bool,
    pub transcribing: bool,
    pub walkthrough_job: bool,
    pub write_up_running: bool,
    pub library_change: bool,
    pub rule_dictation_busy: bool,
    pub host_update_active: bool,
    pub component_installing: bool,
}

impl ActivitySnapshot {
    /// Reason dictation cannot start now, or `None` when allowed.
    #[must_use]
    pub const fn refuse_dictation(&self) -> Option<&'static str> {
        if self.backup_in_progress {
            return Some("Wait for backup or restore preparation to finish");
        }
        if self.meeting_setup_open {
            return Some("Close Meeting Mode setup before using Quick Record.");
        }
        None
    }

    /// Reason a dictation speech engine reload/switch is refused, or `None` when allowed.
    #[must_use]
    pub const fn refuse_engine_load(&self) -> Option<&'static str> {
        if self.meeting_active {
            Some("End the meeting before changing the engine")
        } else {
            None
        }
    }

    /// Reason a backup or restore cannot start now, or `None` when allowed.
    #[must_use]
    pub fn refuse_backup(&self, product_name: &str) -> Option<String> {
        if self.shutting_down || !self.startup_ready {
            return Some(format!(
                "Wait for {product_name} to finish starting before backing up or restoring."
            ));
        }
        if self.recovery_running {
            return Some(
                "Wait for recording recovery to finish before backing up or restoring.".to_owned(),
            );
        }
        if self.library_change || self.write_up_running {
            return Some(
                "Wait for the walkthrough to finish saving before backing up or restoring."
                    .to_owned(),
            );
        }
        if self.backup_in_progress || self.recording || self.transcribing {
            return Some(
                "Finish recording or transcription before backing up or restoring.".to_owned(),
            );
        }
        if self.meeting_active || self.meeting_finishing {
            return Some(
                "Finish the meeting and its processing before backing up or restoring.".to_owned(),
            );
        }
        if self.rule_dictation_busy {
            return Some(
                "Finish dictating the cleanup rule before backing up or restoring.".to_owned(),
            );
        }
        None
    }

    /// Reason a walkthrough library edit is refused, or `None` when allowed.
    ///
    /// Note: plain dictation never blocks walkthrough library edits.
    #[must_use]
    pub fn refuse_walkthrough_library(&self, product_name: &str) -> Option<String> {
        if self.shutting_down || !self.startup_ready {
            return Some(format!("Wait for {product_name} to finish starting."));
        }
        if self.recovery_running {
            return Some("Wait for recording recovery to finish.".to_owned());
        }
        if self.backup_in_progress {
            return Some("Wait for the backup or restore to finish.".to_owned());
        }
        if self.library_change {
            return Some("Wait for the other walkthrough change to finish.".to_owned());
        }
        if self.write_up_running {
            return Some("Wait for the AI write-up to finish.".to_owned());
        }
        if self.walkthrough_job {
            return Some("Wait for the walkthrough being transcribed to finish.".to_owned());
        }
        None
    }

    /// Active work that quitting or updating would interrupt, ordered most important first.
    #[must_use]
    pub fn busy_reasons(&self) -> Vec<&'static str> {
        let mut reasons = Vec::new();
        if self.recording {
            reasons.push("a recording");
        }
        if self.meeting_active {
            reasons.push("a meeting");
        }
        if self.transcribing {
            reasons.push("transcription");
        }
        if self.component_installing {
            reasons.push("a component install");
        }
        reasons
    }
}

/// Pure mutable container for [`ActivitySnapshot`] with change-detection helpers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityState {
    snapshot: ActivitySnapshot,
    revision: u64,
    walkthrough_review_dirty: bool,
}

/// The work covered by one Quit decision. Only generic labels go to the UI.
/// A new recording or transfer needs a fresh decision, even with the same label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuitReview {
    revision: u64,
    uploads: Vec<String>,
    walkthrough: Option<String>,
    pub component_revision: Option<u64>,
    pub walkthrough_review_dirty: bool,
    pub reasons: Vec<&'static str>,
}

impl ActivityState {
    /// Construct from an initial snapshot.
    #[must_use]
    pub const fn new(initial: ActivitySnapshot) -> Self {
        Self {
            snapshot: initial,
            revision: 0,
            walkthrough_review_dirty: false,
        }
    }

    /// Borrow the current snapshot.
    #[must_use]
    pub const fn snapshot(&self) -> ActivitySnapshot {
        self.snapshot
    }

    /// Update the snapshot via a mutator closure; returns `Some(new_snapshot)` only if changed.
    pub fn update(
        &mut self,
        mutate: impl FnOnce(&mut ActivitySnapshot),
    ) -> Option<ActivitySnapshot> {
        let before = self.snapshot;
        mutate(&mut self.snapshot);
        if self.snapshot == before {
            return None;
        }
        self.revision = self.revision.wrapping_add(1);
        Some(self.snapshot)
    }

    /// A pending storyboard edit needs protection on Quit, but must never
    /// prevent unrelated work such as starting dictation or loading a model.
    pub fn set_walkthrough_review_dirty(&mut self, dirty: bool) {
        if dirty != self.walkthrough_review_dirty {
            self.walkthrough_review_dirty = dirty;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    #[must_use]
    pub fn quit_review(
        &self,
        uploads: Vec<String>,
        walkthrough: Option<String>,
        component_revision: Option<u64>,
    ) -> QuitReview {
        let mut work = self.snapshot;
        work.transcribing |= !uploads.is_empty();
        work.recording |= walkthrough.is_some();
        work.component_installing |= component_revision.is_some();
        let mut reasons = work.busy_reasons();
        if work.backup_in_progress {
            reasons.push("a backup");
        }
        if work.write_up_running {
            reasons.push("a Walkthrough write-up");
        }
        if self.walkthrough_review_dirty {
            reasons.push("unsaved Walkthrough edits");
        }
        QuitReview {
            revision: self.revision,
            walkthrough_review_dirty: self.walkthrough_review_dirty,
            uploads,
            walkthrough,
            component_revision,
            reasons,
        }
    }

    /// Convenience check for dictation start gate.
    pub fn check_dictation_allowed(&self) -> CoreResult<()> {
        if let Some(reason) = self.snapshot.refuse_dictation() {
            return Err(CoreError::refused("dictation", reason));
        }
        Ok(())
    }

    /// Convenience check for engine reload gate.
    pub fn check_engine_load_allowed(&self) -> CoreResult<()> {
        if let Some(reason) = self.snapshot.refuse_engine_load() {
            return Err(CoreError::refused("engine_load", reason));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Ordered Shutdown Plan
// ---------------------------------------------------------------------------

/// Ordered application shutdown stages matching `appcore/shutdown_plan.h`.
///
/// Backends and network requests are interrupted before worker pools join; persistence is
/// drained (never canceled) so accepted transcripts survive Quit; database closes last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownStep {
    BackupCoordinator,
    StartupWork,
    CancelRoot,
    ModelBatchDownload,
    AutoMode,
    TranscriptionBegin,
    WalkthroughLibrary,
    CommandRuntime,
    Automation,
    PlaybackAndFocus,
    CancelTranscription,
    Timers,
    InterruptBackends,
    MeetingRuntime,
    HotkeyRuntime,
    HotkeyManager,
    Recorder,
    Streaming,
    ComponentInstalls,
    RecordSync,
    RemoteEngine,
    Strands,
    Persistence,
    Backends,
    UiController,
    Database,
}

/// One registered task inside a [`ShutdownPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownTask {
    pub step: ShutdownStep,
    pub name: String,
    /// When non-empty, errors from this task are logged as warnings and shutdown continues.
    /// When empty, an error aborts shutdown immediately.
    pub failure_label: String,
}

/// Summary produced after executing a [`ShutdownPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ShutdownReport {
    pub executed: Vec<String>,
    pub warnings: Vec<String>,
    pub aborted_error: Option<String>,
}

/// Deterministic ordered list of shutdown tasks executed at most once.
#[derive(Debug, Clone, Default)]
pub struct ShutdownPlan {
    tasks: Vec<ShutdownTask>,
    started: bool,
}

impl ShutdownPlan {
    /// Create an empty shutdown plan.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            tasks: Vec::new(),
            started: false,
        }
    }

    /// Register a task at `step`, preserving FIFO order within the same step.
    pub fn add(
        &mut self,
        step: ShutdownStep,
        name: impl Into<String>,
        failure_label: impl Into<String>,
    ) {
        let task = ShutdownTask {
            step,
            name: name.into(),
            failure_label: failure_label.into(),
        };
        let pos = self.tasks.partition_point(|existing| existing.step <= step);
        self.tasks.insert(pos, task);
    }

    /// Ordered tasks scheduled for shutdown.
    #[must_use]
    pub fn tasks(&self) -> &[ShutdownTask] {
        &self.tasks
    }

    /// Number of registered tasks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Returns `true` when no shutdown tasks have been registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Returns `true` once shutdown execution has begun.
    #[must_use]
    pub const fn started(&self) -> bool {
        self.started
    }

    /// Execute the plan once using `runner`, returning a [`ShutdownReport`].
    ///
    /// Calling `execute_with` a second time is a no-op returning an empty report.
    pub fn execute_with<F>(&mut self, mut runner: F) -> ShutdownReport
    where
        F: FnMut(&ShutdownTask) -> Result<(), String>,
    {
        if self.started {
            return ShutdownReport::default();
        }
        self.started = true;

        let snapshot = self.tasks.clone();
        let mut report = ShutdownReport::default();
        for task in &snapshot {
            report.executed.push(task.name.clone());
            if let Err(err) = runner(task) {
                if task.failure_label.is_empty() {
                    report.aborted_error = Some(err);
                    break;
                }
                report
                    .warnings
                    .push(format!("{}: {err}", task.failure_label));
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictation_state_machine_enforces_valid_transitions() {
        let mut sm = DictationStateMachine::new();
        assert_eq!(sm.state(), DictationState::Idle);
        assert!(!sm.state().is_active());

        // Cannot jump straight from Idle to Pasting
        assert!(matches!(
            sm.transition(DictationState::Pasting),
            Err(CoreError::InvalidTransition {
                from: DictationState::Idle,
                to: DictationState::Pasting
            })
        ));

        assert_eq!(
            sm.transition(DictationState::Recording).unwrap(),
            DictationState::Recording
        );
        assert_eq!(
            sm.transition(DictationState::Transcribing).unwrap(),
            DictationState::Transcribing
        );
        assert_eq!(
            sm.transition(DictationState::CleaningUp).unwrap(),
            DictationState::CleaningUp
        );
        assert_eq!(
            sm.transition(DictationState::Pasting).unwrap(),
            DictationState::Pasting
        );
        assert_eq!(
            sm.transition(DictationState::Idle).unwrap(),
            DictationState::Idle
        );

        // Cancel returns to Idle from any active state
        sm.transition(DictationState::Recording).unwrap();
        assert_eq!(sm.cancel(), DictationState::Idle);
    }

    #[test]
    fn meeting_state_machine_lifecycle() {
        let mut sm = MeetingStateMachine::default();
        sm.transition(MeetingState::Starting).unwrap();
        sm.transition(MeetingState::Active).unwrap();
        assert!(sm.state().is_live());
        sm.transition(MeetingState::Paused).unwrap();
        sm.transition(MeetingState::Active).unwrap();
        sm.transition(MeetingState::Ending).unwrap();
        sm.transition(MeetingState::Finalizing).unwrap();
        assert!(!sm.state().is_live());
        assert!(sm.state().is_busy());
        sm.transition(MeetingState::Ended).unwrap();
        assert!(!sm.state().is_busy());

        // Illegal jump: Ended -> Paused
        assert!(matches!(
            sm.transition(MeetingState::Paused),
            Err(CoreError::InvalidMeetingTransition { .. })
        ));
    }

    #[test]
    fn overlay_state_round_trips_exact_names() {
        for state in [
            OverlayState::None,
            OverlayState::Recording,
            OverlayState::Processing,
            OverlayState::Transcribing,
            OverlayState::Cleaning,
            OverlayState::Canceling,
            OverlayState::SttEnabled,
            OverlayState::SttDisabled,
            OverlayState::CommandListening,
            OverlayState::Rewriting,
            OverlayState::WalkthroughRecording,
            OverlayState::WalkthroughCanceled,
        ] {
            let parsed = OverlayState::from_str(state.as_str()).expect("parse overlay state");
            assert_eq!(parsed, state);
        }
        assert!(OverlayState::from_str("Recording").is_err());
    }

    #[test]
    fn activity_refusal_gates_match_precedence() {
        let mut activity = ActivityState::default();
        // Startup not ready refuses backup & walkthrough library
        assert!(
            activity
                .snapshot()
                .refuse_backup("OpenWhisper")
                .unwrap()
                .contains("OpenWhisper")
        );

        activity.update(|s| s.startup_ready = true);
        assert!(activity.snapshot().refuse_backup("OpenWhisper").is_none());

        // Dictation does NOT block walkthrough library edits
        activity.update(|s| s.recording = true);
        assert!(
            activity
                .snapshot()
                .refuse_walkthrough_library("OpenWhisper")
                .is_none()
        );
        assert!(activity.snapshot().refuse_backup("OpenWhisper").is_some());

        // A meeting blocks an engine reload but not dictation
        activity.update(|s| s.meeting_active = true);
        assert!(activity.check_dictation_allowed().is_ok());
        assert!(activity.check_engine_load_allowed().is_err());
        assert_eq!(
            activity.snapshot().busy_reasons(),
            vec!["a recording", "a meeting"]
        );
    }

    #[test]
    fn unsaved_walkthrough_reviews_only_gate_quit_and_invalidate_earlier_approvals() {
        let mut state = ActivityState::default();
        state.set_walkthrough_review_dirty(true);
        let before = state.quit_review(vec![], None, None);
        assert_eq!(before.reasons, ["unsaved Walkthrough edits"]);
        assert!(state.check_dictation_allowed().is_ok());
        assert!(state.check_engine_load_allowed().is_ok());
        state.set_walkthrough_review_dirty(true);
        assert_eq!(before, state.quit_review(vec![], None, None));
        state.set_walkthrough_review_dirty(false);
        assert!(state.quit_review(vec![], None, None).reasons.is_empty());
        state.set_walkthrough_review_dirty(true);
        assert_ne!(before, state.quit_review(vec![], None, None));
    }

    #[test]
    fn quit_review_tracks_replacement_work_even_if_the_description_is_unchanged() {
        let mut state = ActivityState::default();
        assert!(state.quit_review(vec![], None, None).reasons.is_empty());
        state.update(|s| s.recording = true);
        let old = state.quit_review(vec![], None, None);
        state.update(|s| s.recording = false);
        state.update(|s| s.recording = true);
        let replacement = state.quit_review(vec![], None, None);
        assert_eq!(old.reasons, replacement.reasons);
        assert_ne!(old, replacement);
        state.update(|s| {
            s.meeting_active = true;
            s.recording = false;
        });
        let review =
            state.quit_review(vec!["upload-1".into()], Some("walkthrough".into()), Some(7));
        assert_eq!(
            review.reasons,
            [
                "a recording",
                "a meeting",
                "transcription",
                "a component install"
            ]
        );
        assert_ne!(
            review,
            state.quit_review(vec!["upload-2".into()], Some("walkthrough".into()), Some(7))
        );
    }

    #[test]
    fn shutdown_plan_runs_in_step_order_once_and_handles_warnings() {
        let mut plan = ShutdownPlan::new();
        plan.add(ShutdownStep::Database, "close-db", "Error closing database");
        plan.add(ShutdownStep::CancelRoot, "cancel-root", "");
        plan.add(ShutdownStep::Persistence, "drain-db-1", "Error draining");
        plan.add(ShutdownStep::Persistence, "drain-db-2", "Error draining");
        plan.add(
            ShutdownStep::BackupCoordinator,
            "stop-backup",
            "Backup stop",
        );

        let report = plan.execute_with(|task| {
            if task.name == "drain-db-1" {
                Err("transient timeout".to_owned())
            } else {
                Ok(())
            }
        });
        assert_eq!(
            report.executed,
            vec![
                "stop-backup",
                "cancel-root",
                "drain-db-1",
                "drain-db-2",
                "close-db"
            ]
        );
        assert_eq!(report.warnings, vec!["Error draining: transient timeout"]);
        assert!(report.aborted_error.is_none());
        assert!(plan.started());

        // Second execution is a no-op
        let second = plan.execute_with(|_| Ok(()));
        assert!(second.executed.is_empty());
    }

    #[test]
    fn shutdown_plan_aborts_on_fatal_step_without_failure_label() {
        let mut plan = ShutdownPlan::new();
        plan.add(ShutdownStep::CancelRoot, "cancel", "");
        plan.add(ShutdownStep::Database, "close-db", "Error closing database");

        let report = plan.execute_with(|task| {
            if task.name == "cancel" {
                Err("fatal cancel error".to_owned())
            } else {
                Ok(())
            }
        });
        assert_eq!(report.executed, vec!["cancel"]);
        assert_eq!(report.aborted_error.as_deref(), Some("fatal cancel error"));
        assert!(report.warnings.is_empty());
    }
}
