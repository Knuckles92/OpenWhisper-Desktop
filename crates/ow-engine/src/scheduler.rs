//! Multi-lane speech job scheduler and exclusive [`EngineLease`] arbiter.
//!
//! Enforces priority lane ordering (`Dictation` > `Meeting` > `FileUpload` > `StreamingPreview`),
//! exclusive workflow slot leasing with busy refusal gates, cooperative cancellation, coalescing
//! for live preview windows, and clean preview shutdown on refused stops
//! (`docs/port/differences.md` `a04-refused-stop-ends-preview` & `a04-refused-preview-no-fallback`).

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use serde::{Deserialize, Serialize};

use crate::backend::{
    ModelLoadConfig, ProgressCallback, RuntimeInfo, SpeechBackend, TranscribeOptions,
};
use crate::streaming::{StopPreviewOutcome, StreamingPreviewMachine};
use crate::{CancellationSource, CancellationToken, EngineError, Transcript};

/// Priority-ordered scheduling lanes for speech inference jobs.
///
/// Dispatch order is strictly `Dictation` > `Meeting` > `FileUpload` > `StreamingPreview`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechLane {
    Dictation = 0,
    Meeting = 1,
    FileUpload = 2,
    StreamingPreview = 3,
}

impl SpeechLane {
    const COUNT: usize = 4;

    #[must_use]
    const fn index(self) -> usize {
        self as usize
    }
}

/// External operational gates checked before claiming the exclusive engine slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClaimGates {
    pub shutting_down: bool,
    pub backup_in_progress: bool,
    pub host_update_active: bool,
    pub recorder_busy: bool,
}

/// Reason why an exclusive slot claim or engine reload was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusyReason {
    SlotHeld { holder: String, lane: SpeechLane },
    ShuttingDown,
    BackupInProgress,
    HostUpdateActive,
    RecorderBusy,
}

impl fmt::Display for BusyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SlotHeld { holder, lane } => {
                write!(f, "Speech slot is busy ({lane:?} held by '{holder}').")
            }
            Self::ShuttingDown => write!(f, "Application is shutting down."),
            Self::BackupInProgress => write!(f, "A backup or restore is in progress."),
            Self::HostUpdateActive => write!(f, "A host update is currently active."),
            Self::RecorderBusy => write!(f, "Recorder is currently active."),
        }
    }
}

impl From<BusyReason> for EngineError {
    fn from(reason: BusyReason) -> Self {
        Self::Busy(reason.to_string())
    }
}

/// Result of attempting to cancel the currently leased workflow slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelLeaseResult {
    /// True if a lease was held and still in the cancelable working phase (not yet settled).
    pub working: bool,
    /// True if a previous cancel had already been requested on this lease.
    pub repeat: bool,
    /// Holder identifier of the active lease, if any.
    pub holder: Option<String>,
}

/// Result of stopping a dictation recording and attempting to claim the final `Dictation` slot.
pub enum StopRecordingOutcome {
    /// Exclusive `Dictation` slot was claimed; the caller owns `lease` for final transcription.
    Claimed {
        lease: EngineLease,
        preview: StopPreviewOutcome,
    },
    /// Slot claim was refused as busy (e.g. backup, host update, or another active job).
    /// Per `differences.md` (`a04-refused-stop-ends-preview`), the recording's live preview has
    /// STILL been stopped cleanly so the next recording can start its own preview.
    RefusedBusy {
        reason: BusyReason,
        preview: StopPreviewOutcome,
    },
}

/// A speech transcription request queued on a [`SpeechScheduler`] lane.
pub struct SpeechJob {
    pub lane: SpeechLane,
    pub pcm_16k: Vec<f32>,
    pub options: TranscribeOptions,
    /// Optional key used to coalesce queued jobs in the same lane (e.g. `"preview:<rec-id>"`).
    /// When set, a newly submitted job replaces any older queued job with the same key.
    pub coalesce_key: Option<String>,
    pub progress_cb: Option<ProgressCallback>,
}

struct ActiveLeaseState {
    id: u64,
    lane: SpeechLane,
    holder: String,
    settled: bool,
    cancel: CancellationSource,
}

struct QueuedJob {
    id: u64,
    generation: u64,
    job: SpeechJob,
    // A speculative recording window must never follow a route change to a network backend.
    local: Option<Arc<dyn SpeechBackend>>,
    cancel: CancellationSource,
    done: AtomicBool,
    reply: Mutex<Option<mpsc::Sender<Result<Transcript, EngineError>>>>,
}

impl QueuedJob {
    fn complete(&self, outcome: Result<Transcript, EngineError>) {
        if self.done.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(tx) = self
            .reply
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = tx.send(outcome);
        }
    }
}

struct SchedulerInner {
    lanes: [VecDeque<Arc<QueuedJob>>; SpeechLane::COUNT],
    running: Option<Arc<QueuedJob>>,
    active_lease: Option<ActiveLeaseState>,
    next_job_id: u64,
    next_lease_id: u64,
    generation: u64,
    reloading: bool,
    stopping: bool,
}

impl SchedulerInner {
    fn has_queued_jobs(&self) -> bool {
        self.lanes.iter().any(|lane| !lane.is_empty())
    }

    fn pop_highest_priority(&mut self) -> Option<Arc<QueuedJob>> {
        for lane in &mut self.lanes {
            if let Some(job) = lane.pop_front() {
                return Some(job);
            }
        }
        None
    }

    fn drain_all_queued(&mut self) -> Vec<Arc<QueuedJob>> {
        let mut drained = Vec::new();
        for lane in &mut self.lanes {
            drained.extend(lane.drain(..));
        }
        drained
    }
}

struct SchedulerShared {
    backend: Arc<dyn SpeechBackend>,
    state: Mutex<SchedulerInner>,
    wake: Condvar,
}

/// RAII exclusive lease over the active speech workflow slot.
///
/// While an [`EngineLease`] is alive, competing exclusive slot claims are refused with
/// [`BusyReason::SlotHeld`], and engine reloads are blocked so the active workflow does not have
/// the model swapped underneath it. Dropping the lease automatically releases the slot.
pub struct EngineLease {
    shared: Arc<SchedulerShared>,
    id: u64,
    lane: SpeechLane,
    holder: String,
    cancel: CancellationSource,
    released: bool,
}

impl EngineLease {
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub const fn lane(&self) -> SpeechLane {
        self.lane
    }

    #[must_use]
    pub fn holder(&self) -> &str {
        &self.holder
    }

    /// Cooperative cancellation token tied to this lease.
    #[must_use]
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.token()
    }

    /// Requests cooperative cancellation of this lease's work.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Marks the leased job as settled (e.g. entering final persistence/paste).
    ///
    /// Returns `true` if a cancel arrived *before* settling, or `false` if the job settled cleanly
    /// (after which `cancel_active_lease` will no longer cancel it).
    pub fn settle(&self) -> bool {
        let mut inner = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = inner.active_lease.as_mut()
            && active.id == self.id
        {
            active.settled = true;
            return active.cancel.is_canceled();
        }
        self.cancel.is_canceled()
    }

    /// Explicitly releases the slot lease.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut inner = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = &inner.active_lease
            && active.id == self.id
        {
            inner.active_lease = None;
        }
    }
}

impl Drop for EngineLease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

/// Handle to a job submitted to [`SpeechScheduler`].
///
/// Dropping a `JobHandle` does NOT cancel the job; call [`Self::cancel`] explicitly to cancel.
pub struct JobHandle {
    id: u64,
    shared: Arc<SchedulerShared>,
    cancel: CancellationSource,
    rx: mpsc::Receiver<Result<Transcript, EngineError>>,
}

impl JobHandle {
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Cooperatively cancels this job (removing it immediately if still queued, or signaling its
    /// [`CancellationToken`] if already running).
    pub fn cancel(&self) {
        self.cancel.cancel();
        let removed = {
            let mut inner = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut found = None;
            for lane in &mut inner.lanes {
                if let Some(pos) = lane.iter().position(|j| j.id == self.id) {
                    found = lane.remove(pos);
                    break;
                }
            }
            found
        };
        if let Some(job) = removed {
            job.complete(Err(EngineError::Canceled));
        }
    }

    /// Blocks until the job completes or is canceled.
    pub fn wait(self) -> Result<Transcript, EngineError> {
        self.rx
            .recv()
            .unwrap_or(Err(EngineError::WorkerDisconnected))
    }

    /// Non-blocking check for job completion.
    pub fn try_recv(&self) -> Result<Option<Result<Transcript, EngineError>>, EngineError> {
        match self.rx.try_recv() {
            Ok(outcome) => Ok(Some(outcome)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(EngineError::WorkerDisconnected),
        }
    }
}

/// Multi-lane speech job scheduler and exclusive slot lease arbiter.
pub struct SpeechScheduler {
    shared: Arc<SchedulerShared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl SpeechScheduler {
    /// Creates a new [`SpeechScheduler`] dispatching queued jobs to `backend` in strict lane
    /// priority order on a dedicated `"ow-scheduler"` thread.
    #[must_use]
    pub fn new(backend: Arc<dyn SpeechBackend>) -> Self {
        let shared = Arc::new(SchedulerShared {
            backend,
            state: Mutex::new(SchedulerInner {
                lanes: std::array::from_fn(|_| VecDeque::new()),
                running: None,
                active_lease: None,
                next_job_id: 1,
                next_lease_id: 1,
                generation: 0,
                reloading: false,
                stopping: false,
            }),
            wake: Condvar::new(),
        });

        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("ow-scheduler".to_owned())
            .spawn(move || scheduler_loop(&worker_shared))
            .expect("spawn ow-scheduler thread");

        Self {
            shared,
            worker: Mutex::new(Some(handle)),
        }
    }

    /// Attempts to claim the exclusive workflow slot for `lane` and `holder`.
    ///
    /// Refuses with [`BusyReason`] if any operational gate in `gates` is active or another
    /// [`EngineLease`] currently holds the slot.
    pub fn try_acquire_lease(
        &self,
        lane: SpeechLane,
        holder: impl Into<String>,
        gates: ClaimGates,
    ) -> Result<EngineLease, BusyReason> {
        let mut inner = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if gates.shutting_down || inner.stopping {
            return Err(BusyReason::ShuttingDown);
        }
        if gates.backup_in_progress {
            return Err(BusyReason::BackupInProgress);
        }
        if gates.host_update_active {
            return Err(BusyReason::HostUpdateActive);
        }
        if gates.recorder_busy {
            return Err(BusyReason::RecorderBusy);
        }
        if let Some(existing) = &inner.active_lease {
            return Err(BusyReason::SlotHeld {
                holder: existing.holder.clone(),
                lane: existing.lane,
            });
        }

        let id = inner.next_lease_id;
        inner.next_lease_id += 1;
        let holder = holder.into();
        let cancel = CancellationSource::new();
        inner.active_lease = Some(ActiveLeaseState {
            id,
            lane,
            holder: holder.clone(),
            settled: false,
            cancel: cancel.clone(),
        });

        Ok(EngineLease {
            shared: Arc::clone(&self.shared),
            id,
            lane,
            holder,
            cancel,
            released: false,
        })
    }

    /// Stops live preview for `recording_id` and attempts to claim the exclusive `Dictation` slot.
    ///
    /// Enforces `docs/port/differences.md`:
    /// - `a04-refused-stop-ends-preview`: even when the slot claim is refused as busy (backup,
    ///   host update, another active job), `preview.stop_recording(recording_id)` STILL runs so
    ///   the preview worker is shut down and the next recording can start its own preview.
    /// - `a04-refused-preview-no-fallback`: when `recording_id`'s preview start had been refused,
    ///   `preview.owned_preview` is `false` and the previous recording retains its own fallback.
    pub fn stop_recording_and_claim(
        &self,
        recording_id: &str,
        gates: ClaimGates,
        preview: &mut StreamingPreviewMachine,
    ) -> StopRecordingOutcome {
        match self.try_acquire_lease(SpeechLane::Dictation, recording_id.to_owned(), gates) {
            Ok(lease) => {
                let preview_outcome = preview.stop_recording(recording_id);
                StopRecordingOutcome::Claimed {
                    lease,
                    preview: preview_outcome,
                }
            }
            Err(reason) => {
                // `a04-refused-stop-ends-preview`: always end the live preview on a refused stop,
                // and cancel any queued StreamingPreview jobs for this recording.
                let preview_outcome = preview.stop_recording(recording_id);
                if preview_outcome.owned_preview {
                    self.cancel_lane(SpeechLane::StreamingPreview);
                }
                StopRecordingOutcome::RefusedBusy {
                    reason,
                    preview: preview_outcome,
                }
            }
        }
    }

    /// Requests cooperative cancellation on the currently active [`EngineLease`] if it is still
    /// working (not yet settled).
    #[must_use]
    pub fn cancel_active_lease(&self) -> CancelLeaseResult {
        let inner = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(active) = &inner.active_lease else {
            return CancelLeaseResult {
                working: false,
                repeat: false,
                holder: None,
            };
        };
        let working = !active.settled;
        let repeat = working && active.cancel.is_canceled();
        if working {
            active.cancel.cancel();
        }
        CancelLeaseResult {
            working,
            repeat,
            holder: Some(active.holder.clone()),
        }
    }

    /// A canceled job can still be decoding after its owner drops the lease.
    #[must_use]
    pub fn has_active_work(&self) -> bool {
        let inner = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.active_lease.is_some()
            || inner.running.is_some()
            || inner.has_queued_jobs()
            || inner.reloading
    }

    /// Returns `(lane, holder)` if an exclusive [`EngineLease`] is currently held.
    #[must_use]
    pub fn active_lease_info(&self) -> Option<(SpeechLane, String)> {
        let inner = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner
            .active_lease
            .as_ref()
            .map(|l| (l.lane, l.holder.clone()))
    }

    /// Live windows and the optional last window share language, hints, lane
    /// and backend policy. Neither should run as a full offline job.
    pub fn submit_preview(
        &self,
        recording_id: &str,
        pcm_16k: Vec<f32>,
        options: TranscribeOptions,
    ) -> JobHandle {
        self.submit(SpeechJob {
            lane: SpeechLane::StreamingPreview,
            pcm_16k,
            options,
            coalesce_key: Some(recording_id.to_owned()),
            progress_cb: None,
        })
    }

    /// Only an empty result should pay for decoding the remaining audio.
    /// A stalled peer must not keep the desktop busy indefinitely.
    pub fn finish_empty_preview(
        &self,
        preview: &Mutex<StreamingPreviewMachine>,
        recording_id: &str,
        options: &TranscribeOptions,
    ) -> Option<String> {
        StreamingPreviewMachine::finish_empty_result(preview, recording_id, |pcm| {
            options.cancel.check()?;
            let job = self.submit_preview(recording_id, pcm, options.clone());
            match job.rx.recv_timeout(std::time::Duration::from_secs(5)) {
                Ok(result) => result.map(|t| t.text),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    job.cancel();
                    Err(EngineError::Canceled)
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(EngineError::WorkerDisconnected),
            }
        })
    }

    /// Submits a transcription job onto its priority lane.
    ///
    /// If `job.coalesce_key` matches a job already waiting in the same lane, the older queued job
    /// is replaced and immediately completed with [`EngineError::Canceled`].
    #[must_use]
    pub fn submit(&self, job: SpeechJob) -> JobHandle {
        self.submit_to(job, None)
    }

    pub(crate) fn submit_to(
        &self,
        job: SpeechJob,
        local: Option<Arc<dyn SpeechBackend>>,
    ) -> JobHandle {
        let (tx, rx) = mpsc::channel();
        let cancel = CancellationSource::new();
        let mut replaced = None;
        let mut preempt_preview = None;

        let id = {
            let mut inner = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = inner.next_job_id;
            inner.next_job_id += 1;

            if inner.stopping || job.options.cancel.is_canceled() {
                let _ = tx.send(Err(EngineError::Canceled));
                return JobHandle {
                    id,
                    shared: Arc::clone(&self.shared),
                    cancel,
                    rx,
                };
            }

            let lane = job.lane;
            let lane_idx = lane.index();
            let generation = inner.generation;

            if let Some(ref key) = job.coalesce_key
                && let Some(pos) = inner.lanes[lane_idx]
                    .iter()
                    .position(|queued| queued.job.coalesce_key.as_deref() == Some(key.as_str()))
            {
                replaced = inner.lanes[lane_idx].remove(pos);
            }

            // A14-47: live preview is best-effort and must never block a real speech job.
            // Cooperatively cancel a running speculative preview window when higher-priority work arrives.
            if lane != SpeechLane::StreamingPreview
                && let Some(running) = inner.running.as_ref()
                && running.job.lane == SpeechLane::StreamingPreview
            {
                preempt_preview = Some(running.cancel.clone());
            }

            let queued = Arc::new(QueuedJob {
                id,
                generation,
                job,
                local,
                cancel: cancel.clone(),
                done: AtomicBool::new(false),
                reply: Mutex::new(Some(tx)),
            });
            inner.lanes[lane_idx].push_back(queued);
            self.shared.wake.notify_one();
            id
        };

        if let Some(c) = preempt_preview {
            c.cancel();
        }
        if let Some(old) = replaced {
            old.cancel.cancel();
            old.complete(Err(EngineError::Canceled));
        }

        JobHandle {
            id,
            shared: Arc::clone(&self.shared),
            cancel,
            rx,
        }
    }

    /// Cancels every queued and currently running job in `lane`.
    pub fn cancel_lane(&self, lane: SpeechLane) {
        let (drained, running_cancel) = {
            let mut inner = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let drained: Vec<Arc<QueuedJob>> = inner.lanes[lane.index()].drain(..).collect();
            let running_cancel = inner
                .running
                .as_ref()
                .filter(|r| r.job.lane == lane)
                .map(|r| r.cancel.clone());
            (drained, running_cancel)
        };
        if let Some(c) = running_cancel {
            c.cancel();
        }
        for job in drained {
            job.cancel.cancel();
            job.complete(Err(EngineError::Canceled));
        }
    }

    /// Cancels all queued and running jobs across all lanes.
    pub fn cancel_all(&self) {
        let (drained, running_cancel) = {
            let mut inner = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let drained = inner.drain_all_queued();
            let running_cancel = inner.running.as_ref().map(|r| r.cancel.clone());
            (drained, running_cancel)
        };
        if let Some(c) = running_cancel {
            c.cancel();
        }
        for job in drained {
            job.cancel.cancel();
            job.complete(Err(EngineError::Canceled));
        }
    }

    /// Reloads the underlying backend model if no exclusive [`EngineLease`] currently holds the
    /// engine. Bumps the scheduler generation, cancels stale jobs submitted before the reload, and
    /// holds new dispatch until `load_model` completes so post-reload jobs never run on the old model.
    pub fn reload_model(&self, config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        struct ReloadGuard<'a> {
            shared: &'a SchedulerShared,
        }
        impl Drop for ReloadGuard<'_> {
            fn drop(&mut self) {
                let mut inner = self
                    .shared
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                inner.reloading = false;
                self.shared.wake.notify_all();
            }
        }

        let (stale_queued, running_cancel) = {
            let mut inner = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.stopping {
                return Err(BusyReason::ShuttingDown.into());
            }
            if inner.reloading {
                return Err(EngineError::Busy(
                    "Speech model reload is already in progress.".to_owned(),
                ));
            }
            if let Some(active) = &inner.active_lease {
                return Err(BusyReason::SlotHeld {
                    holder: active.holder.clone(),
                    lane: active.lane,
                }
                .into());
            }
            inner.reloading = true;
            inner.generation += 1;
            let stale = inner.drain_all_queued();
            let running = inner.running.as_ref().map(|r| r.cancel.clone());
            (stale, running)
        };

        let _reload_guard = ReloadGuard {
            shared: &self.shared,
        };

        if let Some(c) = running_cancel {
            c.cancel();
        }
        for job in stale_queued {
            job.cancel.cancel();
            job.complete(Err(EngineError::Canceled));
        }

        self.shared.backend.load_model(config)
    }

    /// Current generation counter (incremented on every model reload).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }

    /// Snapshot of the underlying backend's [`RuntimeInfo`].
    #[must_use]
    pub fn runtime_info(&self) -> RuntimeInfo {
        self.shared.backend.runtime_info()
    }
}

impl Drop for SpeechScheduler {
    fn drop(&mut self) {
        let (drained, running_cancel) = {
            let mut inner = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.stopping = true;
            let drained = inner.drain_all_queued();
            let running_cancel = inner.running.as_ref().map(|r| r.cancel.clone());
            self.shared.wake.notify_all();
            (drained, running_cancel)
        };

        if let Some(c) = running_cancel {
            c.cancel();
        }
        for job in drained {
            job.cancel.cancel();
            job.complete(Err(EngineError::Canceled));
        }

        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
    }
}

fn scheduler_loop(shared: &SchedulerShared) {
    loop {
        let next_job = {
            let mut inner = shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while !inner.stopping && (inner.reloading || !inner.has_queued_jobs()) {
                inner = shared
                    .wake
                    .wait(inner)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if inner.stopping {
                return;
            }
            let job = inner.pop_highest_priority();
            inner.running = job.clone();
            job
        };

        let Some(job) = next_job else {
            continue;
        };

        let combined_cancel = job.job.options.cancel.linked(&job.cancel);
        let outcome = if combined_cancel.is_canceled() {
            Err(EngineError::Canceled)
        } else {
            let opts = TranscribeOptions {
                language: job.job.options.language.clone(),
                phrases: job.job.options.phrases.clone(),
                cancel: combined_cancel.clone(),
            };
            let result = if job.job.lane == SpeechLane::StreamingPreview {
                shared
                    .backend
                    .preview(&job.job.pcm_16k, &opts, job.job.progress_cb.clone())
            } else {
                job.local.as_ref().unwrap_or(&shared.backend).transcribe(
                    &job.job.pcm_16k,
                    &opts,
                    job.job.progress_cb.clone(),
                )
            };
            let stale_gen = {
                let inner = shared
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                inner.generation != job.generation || inner.stopping
            };
            if stale_gen || combined_cancel.is_canceled() {
                Err(EngineError::Canceled)
            } else {
                result
            }
        };

        {
            let mut inner = shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.running = None;
        }
        job.complete(outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DevicePreference;
    use crate::backend::FakeSpeechBackend;
    use crate::streaming::{PreviewStartOutcome, StreamingConfig};
    use std::sync::Barrier;
    use std::time::Duration;

    #[test]
    fn exclusive_lease_enforces_busy_refusal_gates_and_raii_release() {
        let backend = Arc::new(FakeSpeechBackend::ready());
        let scheduler = SpeechScheduler::new(backend);

        // Operational gates refuse before acquiring.
        assert_eq!(
            scheduler
                .try_acquire_lease(
                    SpeechLane::Dictation,
                    "rec-1",
                    ClaimGates {
                        backup_in_progress: true,
                        ..ClaimGates::default()
                    }
                )
                .err(),
            Some(BusyReason::BackupInProgress)
        );
        assert_eq!(
            scheduler
                .try_acquire_lease(
                    SpeechLane::Dictation,
                    "rec-1",
                    ClaimGates {
                        host_update_active: true,
                        ..ClaimGates::default()
                    }
                )
                .err(),
            Some(BusyReason::HostUpdateActive)
        );

        let lease = scheduler
            .try_acquire_lease(SpeechLane::Meeting, "meeting-1", ClaimGates::default())
            .expect("initial lease succeeds");
        assert!(scheduler.has_active_work());

        // Competing claim is refused with SlotHeld.
        assert_eq!(
            scheduler
                .try_acquire_lease(SpeechLane::Dictation, "rec-2", ClaimGates::default())
                .err(),
            Some(BusyReason::SlotHeld {
                holder: "meeting-1".to_owned(),
                lane: SpeechLane::Meeting,
            })
        );

        // Reload is blocked while lease is held.
        let reload_err = scheduler
            .reload_model(ModelLoadConfig::default())
            .expect_err("reload must fail while leased");
        assert!(matches!(reload_err, EngineError::Busy(_)));

        // Cooperative cancel and settle semantics.
        assert!(!lease.cancel_token().is_canceled());
        let cancel_res = scheduler.cancel_active_lease();
        assert!(cancel_res.working);
        assert!(!cancel_res.repeat);
        assert!(lease.cancel_token().is_canceled());
        assert!(lease.settle(), "cancel arrived before settle");

        // After drop, slot is immediately claimable again.
        drop(lease);
        assert!(scheduler.active_lease_info().is_none());
        assert!(!scheduler.has_active_work());
        let lease2 = scheduler
            .try_acquire_lease(SpeechLane::Dictation, "rec-2", ClaimGates::default())
            .expect("slot free after RAII drop");
        assert_eq!(lease2.holder(), "rec-2");
    }

    #[test]
    fn priority_lanes_dispatch_dictation_before_meeting_upload_and_preview() {
        let backend = Arc::new(FakeSpeechBackend::ready());
        let gate_started = Arc::new(Barrier::new(2));
        let gate_release = Arc::new(Barrier::new(2));
        let execution_order = Arc::new(Mutex::new(Vec::<String>::new()));

        let gs = Arc::clone(&gate_started);
        let gr = Arc::clone(&gate_release);
        let order = Arc::clone(&execution_order);

        backend.set_responder(move |pcm, opts| {
            let tag = opts.language.clone().unwrap_or_default();
            if tag == "blocker" {
                gs.wait();
                gr.wait();
            }
            order.lock().expect("lock").push(tag.clone());
            Ok(Transcript {
                text: tag,
                audio_processed_s: pcm.len() as f64 / 16000.0,
                ..Transcript::default()
            })
        });

        let scheduler = SpeechScheduler::new(backend);

        // Occupy the scheduler worker with a blocker job so subsequent submissions queue up.
        let blocker = scheduler.submit(SpeechJob {
            lane: SpeechLane::FileUpload,
            pcm_16k: vec![0.1; 160],
            options: TranscribeOptions {
                language: Some("blocker".to_owned()),
                ..TranscribeOptions::default()
            },
            coalesce_key: None,
            progress_cb: None,
        });
        gate_started.wait();
        let busy_without_lease = scheduler.has_active_work();

        // Queue in reverse priority order: Preview, FileUpload, Meeting, Dictation.
        let preview_old = scheduler.submit(SpeechJob {
            lane: SpeechLane::StreamingPreview,
            pcm_16k: vec![0.1; 160],
            options: TranscribeOptions {
                language: Some("preview-stale".to_owned()),
                ..TranscribeOptions::default()
            },
            coalesce_key: Some("preview:rec-1".to_owned()),
            progress_cb: None,
        });
        let preview_new = scheduler.submit(SpeechJob {
            lane: SpeechLane::StreamingPreview,
            pcm_16k: vec![0.1; 160],
            options: TranscribeOptions {
                language: Some("preview-fresh".to_owned()),
                ..TranscribeOptions::default()
            },
            coalesce_key: Some("preview:rec-1".to_owned()),
            progress_cb: None,
        });
        let upload = scheduler.submit(SpeechJob {
            lane: SpeechLane::FileUpload,
            pcm_16k: vec![0.1; 160],
            options: TranscribeOptions {
                language: Some("upload".to_owned()),
                ..TranscribeOptions::default()
            },
            coalesce_key: None,
            progress_cb: None,
        });
        let meeting = scheduler.submit(SpeechJob {
            lane: SpeechLane::Meeting,
            pcm_16k: vec![0.1; 160],
            options: TranscribeOptions {
                language: Some("meeting".to_owned()),
                ..TranscribeOptions::default()
            },
            coalesce_key: None,
            progress_cb: None,
        });
        let dictation = scheduler.submit(SpeechJob {
            lane: SpeechLane::Dictation,
            pcm_16k: vec![0.1; 160],
            options: TranscribeOptions {
                language: Some("dictation".to_owned()),
                ..TranscribeOptions::default()
            },
            coalesce_key: None,
            progress_cb: None,
        });

        // Stale coalesced preview was canceled immediately.
        assert!(matches!(preview_old.wait(), Err(EngineError::Canceled)));

        // Unblock worker and wait for all remaining jobs.
        gate_release.wait();
        assert!(busy_without_lease);
        assert_eq!(blocker.wait().expect("blocker").text, "blocker");
        assert_eq!(dictation.wait().expect("dictation").text, "dictation");
        assert_eq!(meeting.wait().expect("meeting").text, "meeting");
        assert_eq!(upload.wait().expect("upload").text, "upload");
        assert_eq!(
            preview_new.wait().expect("preview_new").text,
            "preview-fresh"
        );

        assert_eq!(
            *execution_order.lock().expect("lock"),
            vec![
                "blocker".to_owned(),
                "dictation".to_owned(),
                "meeting".to_owned(),
                "upload".to_owned(),
                "preview-fresh".to_owned(),
            ]
        );
    }

    #[test]
    fn refused_stop_ends_preview_so_next_recording_gets_its_own_preview() {
        let backend = Arc::new(FakeSpeechBackend::ready());
        let scheduler = SpeechScheduler::new(backend);
        let mut preview = StreamingPreviewMachine::new(StreamingConfig {
            chunk_duration_s: 1.0,
            ..StreamingConfig::default()
        });

        assert!(matches!(
            preview.start_recording("rec-1"),
            PreviewStartOutcome::Started { .. }
        ));
        assert!(preview.is_running());

        // Stop rec-1 while backup is running -> slot claim refused, BUT preview MUST stop!
        let outcome = scheduler.stop_recording_and_claim(
            "rec-1",
            ClaimGates {
                backup_in_progress: true,
                ..ClaimGates::default()
            },
            &mut preview,
        );
        match outcome {
            StopRecordingOutcome::RefusedBusy {
                reason,
                preview: p_out,
            } => {
                assert_eq!(reason, BusyReason::BackupInProgress);
                assert!(p_out.preview_stopped);
                assert!(p_out.owned_preview);
            }
            StopRecordingOutcome::Claimed { .. } => panic!("expected refused busy"),
        }
        assert!(!preview.is_running());

        // Next recording can immediately start a fresh preview of its own (`a04-refused-stop-ends-preview`).
        assert!(matches!(
            preview.start_recording("rec-2"),
            PreviewStartOutcome::Started { .. }
        ));
        assert_eq!(preview.active_recording_id(), Some("rec-2"));
    }

    #[test]
    fn job_handle_cancel_interrupts_running_job() {
        let backend = Arc::new(FakeSpeechBackend::ready());
        backend.set_latency(Duration::from_millis(250));
        let scheduler = SpeechScheduler::new(backend);

        let handle = scheduler.submit(SpeechJob {
            lane: SpeechLane::Dictation,
            pcm_16k: vec![0.1; 1600],
            options: TranscribeOptions::default(),
            coalesce_key: None,
            progress_cb: None,
        });

        thread::sleep(Duration::from_millis(20));
        handle.cancel();
        let err = handle.wait().expect_err("canceled job must error");
        assert!(matches!(err, EngineError::Canceled));
    }

    #[test]
    fn refused_preview_stopped_as_busy_preserves_previous_recording_fallback() {
        let backend = Arc::new(FakeSpeechBackend::ready());
        let scheduler = SpeechScheduler::new(backend);
        let mut preview = StreamingPreviewMachine::new(StreamingConfig {
            chunk_duration_s: 1.0,
            overlap_s: 0.25,
            ..StreamingConfig::default()
        });

        let PreviewStartOutcome::Started { session_id: s1 } = preview.start_recording("rec-1")
        else {
            panic!("rec-1 should start");
        };
        let _w1 = preview
            .push_audio("rec-1", &vec![0.2; 16_000])
            .expect("window 1");
        let _stop1 = preview.stop_recording("rec-1");

        // rec-2 starts while rec-1's window is still decoding -> refused preview.
        assert!(matches!(
            preview.start_recording("rec-2"),
            PreviewStartOutcome::RefusedPreviousActive { .. }
        ));

        // rec-1's late decode completes and populates rec-1's fallback.
        let _ = preview.on_window_decoded(s1, "previous recording words");

        // Now rec-2 stops while a backup is running -> refused busy stop!
        let outcome = scheduler.stop_recording_and_claim(
            "rec-2",
            ClaimGates {
                backup_in_progress: true,
                ..ClaimGates::default()
            },
            &mut preview,
        );
        match outcome {
            StopRecordingOutcome::RefusedBusy { reason, preview: p } => {
                assert_eq!(reason, BusyReason::BackupInProgress);
                assert!(!p.owned_preview);
                assert!(p.text_so_far.is_empty());
            }
            StopRecordingOutcome::Claimed { .. } => panic!("expected refused busy"),
        }

        // `a04-refused-preview-no-fallback`: rec-1 keeps its fallback, rec-2 has none.
        assert_eq!(
            preview.fallback_text_for("rec-1"),
            Some("previous recording words")
        );
        assert_eq!(preview.fallback_text_for("rec-2"), None);
    }

    #[test]
    fn settled_lease_ignores_late_cancel_and_reload_bumps_generation() {
        let backend = Arc::new(FakeSpeechBackend::ready());
        let scheduler = SpeechScheduler::new(backend);

        let lease = scheduler
            .try_acquire_lease(SpeechLane::Dictation, "rec-settle", ClaimGates::default())
            .expect("claim");
        assert!(!lease.settle(), "settled before any cancel");

        let late_cancel = scheduler.cancel_active_lease();
        assert!(
            !late_cancel.working,
            "settled lease is no longer cancelable"
        );
        assert!(!lease.cancel_token().is_canceled());
        lease.release();

        let gen_before = scheduler.generation();
        let info = scheduler
            .reload_model(ModelLoadConfig {
                requested_device: DevicePreference::Cpu,
                ..ModelLoadConfig::default()
            })
            .expect("reload succeeds once lease is released");
        assert_eq!(info.state, crate::backend::ReadyState::Ready);
        assert_eq!(scheduler.generation(), gen_before + 1);
    }
}
