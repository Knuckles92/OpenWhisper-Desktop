//! Post-meeting retry pipeline, generation-scoped retry gates, single-claim busy refusal,
//! and desktop-only speaker pass guard (`A24-42`..`A24-46`, `a04-meeting-speaker-pass-desktop-only`,
//! `a24-speaker-pass-desktop-only`, `a30-dashboard-fresh-approval`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ow_core::AppSettings;
use ow_db::MeetingsRepository;
use ow_engine::CancellationToken;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent::charter::ReportView;
use crate::agent::loop_runner::{CheckpointPayload, MeetingAgentCore};
use crate::agent::tools::{MeetingToolHost, ReadSourceProvider, StoreToolHost};
use crate::asr::MeetingAsrWorker;
use crate::consent::{
    ConsentDecision, ConsentDestination, ConsentPurpose, InsightsConsentRequest,
    MeetingConsentGate, automatic_speaker_pass_refusal,
};
use crate::error::{MeetingError, MeetingResult};
use crate::finalization::{
    EndRun, FinalizationStepKey, POLISH_TIMEOUT_S, polish_transcript, run_agent_call_bounded,
};
use crate::state::{FinalizationDocument, MeetingState, MeetingStateStore, ReportStatus};

/// Translate an agent's retry request into the saved-meeting operations.
/// A failed local decode must never request new AI insights just because
/// the caller omitted the step. Speaker uploads always require the desktop.
pub fn agent_retry_steps(
    step: &str,
    document: Option<&FinalizationDocument>,
) -> MeetingResult<&'static [&'static str]> {
    match step {
        "redecode" => Ok(&["retranscribe"]),
        "all" => Ok(&["retranscribe", "insights"]),
        "insights" | "report" | "polish" => Ok(&["insights"]),
        "" | "failed" => {
            let failed = |key: &str| {
                document.is_some_and(|doc| {
                    doc.steps
                        .iter()
                        .any(|s| s.key == key && s.status == "failed")
                })
            };
            let decode = failed("redecode");
            let insights = failed("cleanup_report")
                || failed("insights")
                || failed("report")
                || failed("polish");
            match (decode, insights) {
                (true, true) => Ok(&["retranscribe", "insights"]),
                (true, false) => Ok(&["retranscribe"]),
                (false, true) => Ok(&["insights"]),
                _ => Err(MeetingError::Validation(
                    "No failed transcription or insights step is available to retry.".to_owned(),
                )),
            }
        }
        other => Err(MeetingError::Validation(format!(
            "{other} runs only from Past Meetings."
        ))),
    }
}

/// Exact busy refusal text matching `tools/parity/transcripts/meeting_api.py`.
pub const FINALIZATION_BUSY_MSG: &str = "post-meeting steps are already running for this meeting";

/// Result of a post-meeting re-finalization / re-insights run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RerunOutcome {
    pub ok: bool,
    pub state: MeetingState,
    pub applied: usize,
    pub error: Option<String>,
}

/// RAII claim ensuring at most one post-meeting retry runs per `meeting_id` at a time.
pub struct MeetingRetryClaim {
    meeting_id: String,
    generation: u64,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl MeetingRetryClaim {
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl Drop for MeetingRetryClaim {
    fn drop(&mut self) {
        if let Ok(mut set) = self.in_flight.lock() {
            set.remove(&self.meeting_id);
        }
    }
}

/// Coordinates post-meeting retries with generation-scoped gates, backup refusal,
/// busy refusal, and per-run fresh consent for cloud AI steps.
pub struct RefinalizeCoordinator {
    in_flight: Arc<Mutex<HashSet<String>>>,
    generations: Mutex<HashMap<String, u64>>,
    global_generation: AtomicU64,
    backup_in_progress: AtomicBool,
}

impl RefinalizeCoordinator {
    #[must_use]
    pub fn new() -> Self {
        Self {
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            generations: Mutex::new(HashMap::new()),
            global_generation: AtomicU64::new(1),
            backup_in_progress: AtomicBool::new(false),
        }
    }

    /// Toggle the backup/restore gate (blocks retries while a backup runs).
    pub fn set_backup_in_progress(&self, active: bool) {
        self.backup_in_progress.store(active, Ordering::Release);
    }

    /// Advance the retry generation for `meeting_id` (invalidating stale in-flight retries).
    pub fn bump_generation(&self, meeting_id: &str) -> u64 {
        let next = self.global_generation.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut map) = self.generations.lock() {
            map.insert(meeting_id.to_owned(), next);
        }
        next
    }

    /// Current generation for `meeting_id`.
    #[must_use]
    pub fn current_generation(&self, meeting_id: &str) -> u64 {
        self.generations
            .lock()
            .ok()
            .and_then(|m| m.get(meeting_id).copied())
            .unwrap_or(1)
    }

    /// Claim exclusive post-meeting retry ownership for `meeting_id`.
    pub fn claim(&self, meeting_id: &str) -> MeetingResult<MeetingRetryClaim> {
        if self.backup_in_progress.load(Ordering::Acquire) {
            return Err(MeetingError::Busy(
                "Wait for backup or restore to finish before retrying post-meeting steps."
                    .to_owned(),
            ));
        }
        let mut set = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !set.insert(meeting_id.to_owned()) {
            return Err(MeetingError::Busy(FINALIZATION_BUSY_MSG.to_owned()));
        }
        let generation = self.bump_generation(meeting_id);
        Ok(MeetingRetryClaim {
            meeting_id: meeting_id.to_owned(),
            generation,
            in_flight: Arc::clone(&self.in_flight),
        })
    }

    /// Check whether `meeting_id` currently has a post-meeting retry in flight.
    #[must_use]
    pub fn is_busy(&self, meeting_id: &str) -> bool {
        self.in_flight
            .lock()
            .map(|s| s.contains(meeting_id))
            .unwrap_or(false)
    }

    /// Return identifiers only. Read the corresponding meeting state after
    /// releasing the claim lock so a slow database read cannot stall a job.
    #[must_use]
    pub fn in_flight_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Retry speaker identification from End/dashboard/retry gates.
    ///
    /// Per `a04-meeting-speaker-pass-desktop-only`, `a24-speaker-pass-desktop-only`, and
    /// `a30-dashboard-speakers-local`, this NEVER uploads meeting audio to OpenAI — it keeps
    /// the gate check and returns the refusal reason because saved `openai` reads as `Local`.
    pub fn rerun_speakers(
        &self,
        settings: &AppSettings,
        meeting_id: &str,
        has_system_audio: bool,
    ) -> MeetingResult<()> {
        let _claim = self.claim(meeting_id)?;
        if !has_system_audio {
            return Err(MeetingError::Validation(
                "No system audio recording is available for this meeting.".to_owned(),
            ));
        }
        Err(MeetingError::Validation(
            automatic_speaker_pass_refusal(settings).to_owned(),
        ))
    }

    /// Re-run local offline audio re-transcription on a saved meeting's spooled WAVs.
    /// Local-only work: requires no cloud consent prompt (`a30-dashboard-fresh-approval`).
    pub fn rerun_redecode(
        &self,
        repo: Arc<MeetingsRepository>,
        meeting_id: &str,
        spool_dir: &Path,
        asr_worker: &MeetingAsrWorker,
        cancel: &CancellationToken,
    ) -> MeetingResult<RerunOutcome> {
        let claim = self.claim(meeting_id)?;
        let store = MeetingStateStore::open_from_db(repo, meeting_id)?;

        // Keep existing Python sessions usable without renaming their files.
        let track = |names: [&str; 3]| {
            names
                .into_iter()
                .map(|name| spool_dir.join(name))
                .find(|path| crate::playback::plain(path, false))
        };
        let mic_opt = track(["session_mic.wav", "mic_session.wav", "mic.wav"]);
        let lb_opt = crate::playback::system_audio_track(spool_dir);
        if mic_opt.is_none() && lb_opt.is_none() {
            return Err(MeetingError::Validation(
                "meeting has no recorded audio".to_owned(),
            ));
        }

        let mut outcome = asr_worker
            .redecode_saved(
                &store,
                mic_opt.as_deref(),
                lb_opt.as_deref(),
                cancel,
                |_| {},
            )
            .inspect_err(|err| {
                if !cancel.is_canceled()
                    && self.current_generation(meeting_id) == claim.generation()
                {
                    EndRun::record_retry(
                        &store,
                        FinalizationStepKey::Redecode,
                        "failed",
                        err.to_string(),
                    );
                }
            })?;
        cancel.check()?;
        if self.current_generation(meeting_id) != claim.generation() {
            return Err(MeetingError::Canceled);
        }

        let applied = if outcome.guarded_discarded {
            0
        } else {
            let identified = outcome.identified_speakers();
            let replaced = outcome.commit_saved(&store)?;
            if identified {
                EndRun::record_retry(
                    &store,
                    FinalizationStepKey::SpeakerId,
                    "done",
                    "Identified speakers locally.",
                );
            }
            replaced.len()
        };
        store.repair();
        EndRun::record_retry(
            &store,
            FinalizationStepKey::Redecode,
            if outcome.guarded_discarded {
                "failed"
            } else {
                "done"
            },
            outcome
                .reason
                .as_deref()
                .unwrap_or("Re-transcription complete."),
        );
        Ok(RerunOutcome {
            ok: !outcome.guarded_discarded,
            state: store.snapshot(),
            applied,
            error: outcome.reason,
        })
    }

    /// Re-run post-meeting AI cleanup & final report on a saved meeting.
    ///
    /// Per `a30-dashboard-fresh-approval` and `a04-meeting-insights-per-meeting`, asks
    /// `consent_gate` freshly for this meeting and destination before sending any transcript
    /// off-device (never reuses stored consent).
    #[allow(clippy::too_many_arguments)]
    pub async fn rerun_insights(
        &self,
        repo: Arc<MeetingsRepository>,
        meeting_id: &str,
        destination: &ConsentDestination,
        consent_gate: &dyn MeetingConsentGate,
        from_dashboard: bool,
        core: Arc<dyn MeetingAgentCore>,
        sources: Arc<dyn ReadSourceProvider>,
        run_polish: bool,
    ) -> MeetingResult<RerunOutcome> {
        let claim = self.claim(meeting_id)?;
        let store = Arc::new(MeetingStateStore::open_from_db(repo, meeting_id)?);
        let segments = store.segments();
        if segments.is_empty() {
            return Err(MeetingError::Validation(
                "meeting has no transcript".to_owned(),
            ));
        }

        let initial_state = store.snapshot();
        if initial_state
            .custom_reports
            .iter()
            .any(|r| r.status == ReportStatus::Running)
        {
            return Err(MeetingError::InvalidState(
                "Wait for the report being written to finish.".into(),
            ));
        }
        if destination.requires_external_approval() {
            let req = InsightsConsentRequest {
                meeting_id: meeting_id.to_owned(),
                meeting_title: initial_state.title.clone(),
                purpose: ConsentPurpose::RerunInsights,
                destination: destination.clone(),
                from_dashboard,
            };
            if let ConsentDecision::Declined { reason } =
                consent_gate.request_insights_consent(&req).await
            {
                return Err(MeetingError::ConsentDeclined(reason));
            }
        }

        core.initialize().await.inspect_err(|err| {
            EndRun::record_retry(
                &store,
                FinalizationStepKey::CleanupReport,
                "failed",
                err.to_string(),
            );
        })?;

        let seq_before = store.snapshot().seq;
        if run_polish
            && let Err(err) =
                polish_transcript(&core, &store, &sources, &segments, POLISH_TIMEOUT_S).await
        {
            core.shutdown();
            let applied = store.snapshot().seq.saturating_sub(seq_before) as usize;
            EndRun::record_retry(&store, FinalizationStepKey::CleanupReport, "failed", &err);
            return Ok(RerunOutcome {
                ok: false,
                state: store.snapshot(),
                applied,
                error: Some(err),
            });
        }

        if self.current_generation(meeting_id) != claim.generation() {
            core.shutdown();
            return Err(MeetingError::Canceled);
        }

        let refreshed_segments = store.segments();
        let host: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
            Arc::clone(&store),
            "rerun_insights",
            Arc::clone(&sources),
        ));
        let state_snapshot = store.snapshot();
        let report_views = state_snapshot
            .runtime
            .get("report_views")
            .and_then(|views| serde_json::from_value::<Vec<ReportView>>(views.clone()).ok())
            .filter(|views| !views.is_empty())
            .unwrap_or_else(|| vec![ReportView::Ribbon, ReportView::Brief, ReportView::Signal]);
        let payload = CheckpointPayload {
            request_id: Uuid::new_v4().simple().to_string(),
            state_snapshot,
            recent_segments: Vec::new(),
            new_segments: refreshed_segments,
            is_polish: false,
            is_consolidation: true,
            is_note_taker: false,
            note_adjustment: None,
            report_views,
        };

        let result = run_agent_call_bounded(&core, payload, host, Duration::from_secs(900)).await;
        core.shutdown();
        store.repair();

        let applied = store.snapshot().seq.saturating_sub(seq_before) as usize;
        let error = match result {
            Some(r) if r.ok => None,
            Some(r) => Some(
                r.error
                    .unwrap_or_else(|| "Final insights failed".to_owned()),
            ),
            None => Some("Final insights timed out.".to_owned()),
        };
        EndRun::record_retry(
            &store,
            FinalizationStepKey::CleanupReport,
            if error.is_some() { "failed" } else { "done" },
            error.as_deref().unwrap_or("Final insights ready."),
        );
        Ok(RerunOutcome {
            ok: error.is_none(),
            state: store.snapshot(),
            applied,
            error,
        })
    }
}

impl Default for RefinalizeCoordinator {
    fn default() -> Self {
        Self::new()
    }
}
