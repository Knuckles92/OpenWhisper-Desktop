//! Post-meeting finalization step plan, `EndRun` state tracker, bounded transcript polish
//! windows, and summary statistics (`A24-22`..`A24-33`, `a24-redecode-parakeet-wording`).

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent::loop_runner::{AgentPassResult, CheckpointPayload, MeetingAgentCore};
use crate::agent::tools::{MeetingToolHost, ReadSourceProvider, StoreToolHost};
use crate::state::{
    FinalizationDocument, FinalizationStepState, ItemStatus, MeetingState, MeetingStateStore,
    QuestionStatus, StoredSegment,
};

/// Shared per-block timeout budget for transcript polish (seconds).
pub const POLISH_TIMEOUT_S: f64 = 180.0;
/// Maximum segments per polish block.
pub const POLISH_MAX_SEGMENTS: usize = 80;
/// Maximum text characters per polish block.
pub const POLISH_MAX_TEXT_CHARS: usize = 8_000;
/// Overlap segments carried between consecutive polish blocks for boundary continuity.
pub const POLISH_OVERLAP_SEGMENTS: usize = 8;

/// Canonical keys for the 6 post-meeting finalization steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalizationStepKey {
    Redecode,
    SpeakerId,
    StateFinalize,
    CleanupReport,
    FinalHighlights,
    InsightReview,
}

impl FinalizationStepKey {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Redecode => "redecode",
            Self::SpeakerId => "speaker_id",
            Self::StateFinalize => "state_finalize",
            Self::CleanupReport => "cleanup_report",
            Self::FinalHighlights => "final_highlights",
            Self::InsightReview => "insight_review",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Redecode => "Audio Re-transcription",
            Self::SpeakerId => "Speaker Identification",
            Self::StateFinalize => "State Finalization",
            Self::CleanupReport => "Final Cleanup & Report",
            Self::FinalHighlights => "Final Highlights",
            Self::InsightReview => "Insight Review",
        }
    }

    #[must_use]
    pub fn default_detail(self, engine_name: &str) -> String {
        match self {
            Self::Redecode => format!("High-accuracy full session {engine_name} decode"),
            Self::SpeakerId => "Local speaker turn refinement".to_owned(),
            Self::StateFinalize => "Repair and persist final meeting state".to_owned(),
            Self::CleanupReport => {
                "Clean transcript and consolidate final meeting report".to_owned()
            }
            Self::FinalHighlights => "Catch up final meeting highlights locally".to_owned(),
            Self::InsightReview => "Check generated insights with local Fast Judgments".to_owned(),
        }
    }
}

/// Options controlling which finalization steps are enabled for an [`EndRun`].
#[derive(Debug, Clone)]
pub struct FinalizationPlanOptions {
    pub engine_name: String,
    pub redecode_enabled: bool,
    pub cloud_insights_enabled: bool,
    pub highlights_enabled: bool,
    pub insight_review_enabled: bool,
}

impl Default for FinalizationPlanOptions {
    fn default() -> Self {
        Self {
            engine_name: "Parakeet".to_owned(),
            redecode_enabled: false,
            cloud_insights_enabled: false,
            highlights_enabled: false,
            insight_review_enabled: false,
        }
    }
}

/// Lightweight display updates, including individual decode windows.
pub type ProgressListener = Arc<dyn Fn(&FinalizationDocument) + Send + Sync>;

/// Tracks the post-meeting finalization checklist and persists updates to [`MeetingStateStore`].
#[derive(Clone)]
pub struct EndRun {
    doc: FinalizationDocument,
    listener: Option<ProgressListener>,
}

impl EndRun {
    /// Build a fresh finalization checklist plan for a meeting ending now.
    #[must_use]
    pub fn plan(opts: &FinalizationPlanOptions) -> Self {
        let engine = if opts.engine_name.trim().is_empty() {
            "Parakeet"
        } else {
            opts.engine_name.trim()
        };
        let mut steps = Vec::new();
        for key in [
            FinalizationStepKey::Redecode,
            FinalizationStepKey::SpeakerId,
            FinalizationStepKey::StateFinalize,
            FinalizationStepKey::CleanupReport,
            FinalizationStepKey::FinalHighlights,
            FinalizationStepKey::InsightReview,
        ] {
            let (status, detail) = match key {
                FinalizationStepKey::Redecode if !opts.redecode_enabled => (
                    "skipped".to_owned(),
                    "Offline re-transcription is off.".to_owned(),
                ),
                FinalizationStepKey::SpeakerId => (
                    "skipped".to_owned(),
                    "Local speaker labels kept (OpenAI upload is desktop Past Meetings only)."
                        .to_owned(),
                ),
                FinalizationStepKey::CleanupReport if !opts.cloud_insights_enabled => (
                    "skipped".to_owned(),
                    "AI insights are off for this meeting.".to_owned(),
                ),
                FinalizationStepKey::FinalHighlights if !opts.highlights_enabled => (
                    "skipped".to_owned(),
                    "Highlights are turned off.".to_owned(),
                ),
                FinalizationStepKey::InsightReview if !opts.insight_review_enabled => (
                    "skipped".to_owned(),
                    "Insight review is turned off.".to_owned(),
                ),
                _ => ("pending".to_owned(), key.default_detail(engine)),
            };
            steps.push(FinalizationStepState {
                key: key.as_str().to_owned(),
                label: key.label().to_owned(),
                detail,
                status,
            });
        }

        Self {
            listener: None,
            doc: FinalizationDocument {
                status: "running".to_owned(),
                headline: "Finalizing meeting…".to_owned(),
                detail: String::new(),
                can_skip: false,
                summary_stats: None,
                steps,
                updated_at: Utc::now().to_rfc3339(),
            },
        }
    }

    pub(crate) fn observe(&mut self, listener: Option<ProgressListener>) {
        self.listener = listener;
    }

    /// Window counters are transient. Persist only step boundaries, not the
    /// entire meeting state and all its notes for every 15–25 seconds of audio.
    pub(crate) fn window_progress(&mut self, detail: String) {
        if let Some(listener) = &self.listener {
            self.doc.detail = detail;
            listener(&self.doc);
        }
    }

    pub fn set_step(
        &mut self,
        key: FinalizationStepKey,
        status: &str,
        detail: impl Into<String>,
        store: Option<&MeetingStateStore>,
    ) {
        self.doc.can_skip = false;
        self.doc.detail.clear();
        if let Some(step) = self.doc.steps.iter_mut().find(|s| s.key == key.as_str()) {
            step.status = status.to_owned();
            let d = detail.into();
            if !d.is_empty() {
                step.detail = d;
            }
        }
        self.doc.updated_at = Utc::now().to_rfc3339();
        if let Some(s) = store {
            self.sync(s);
        }
    }

    pub(crate) async fn await_external(
        &mut self,
        store: &MeetingStateStore,
        notes: &crate::agent::external::ExternalNotes,
        cancel: &ow_engine::CancellationToken,
        ready: impl FnOnce(),
    ) {
        let key = FinalizationStepKey::CleanupReport;
        if store.segments().is_empty() {
            self.set_step(key, "skipped", "No speech was transcribed.", Some(store));
            return;
        }
        let outcome = notes
            .finalize(cancel, crate::agent::external::FINALIZATION_TIMEOUT, || {
                self.set_step(
                    key,
                    "running",
                    "Waiting for your external MCP agent to finalize insights…",
                    None,
                );
                self.doc.can_skip = true;
                self.sync(store);
                ready();
            })
            .await;
        if outcome.run_repair {
            store.repair();
        }
        self.set_step(key, outcome.step_status, outcome.message, Some(store));
    }

    /// Retrying a single pass must not clear failures in unrelated steps.
    /// Legacy meetings may have no checklist at all.
    pub fn record_retry(
        store: &MeetingStateStore,
        key: FinalizationStepKey,
        status: &str,
        detail: impl Into<String>,
    ) {
        let doc = store.snapshot().finalization;
        if !doc.steps.iter().any(|step| step.key == key.as_str()) {
            return;
        }
        let mut run = Self {
            doc,
            listener: None,
        };
        run.set_step(key, status, detail, None);
        run.finish(Some(store));
    }

    /// Saved meetings have no live waiter. Refresh the summary and the report
    /// step in place, preserving evidence from any earlier speech passes.
    pub fn complete_saved(
        store: &MeetingStateStore,
        failed: bool,
        message: &str,
        run_repair: bool,
    ) -> FinalizationDocument {
        if run_repair && !store.segments().is_empty() {
            store.repair();
        }
        let stats = store.summary_stats();
        let detail = format!("Saved {} segments ({} words)", stats.segments, stats.words);
        let mut run = Self {
            doc: store.snapshot().finalization,
            listener: None,
        };
        for (key, status, description) in [
            (
                FinalizationStepKey::CleanupReport,
                if failed { "failed" } else { "done" },
                message,
            ),
            (FinalizationStepKey::StateFinalize, "done", detail.as_str()),
        ] {
            if !run.doc.steps.iter().any(|step| step.key == key.as_str()) {
                run.doc.steps.push(FinalizationStepState {
                    key: key.as_str().to_owned(),
                    label: key.label().to_owned(),
                    detail: String::new(),
                    status: "pending".to_owned(),
                });
            }
            run.set_step(key, status, description, None);
        }
        run.doc.status = if failed { "failed" } else { "completed" }.to_owned();
        run.doc.headline = if failed {
            "Finalization failed"
        } else {
            "Meeting ready"
        }
        .to_owned();
        run.doc.detail = message.to_owned();
        run.doc.summary_stats = Some(stats);
        run.sync(store);
        run.doc
    }

    /// Finish the run and compute terminal status (`complete` vs `incomplete` vs `failed`).
    pub fn finish(&mut self, store: Option<&MeetingStateStore>) -> FinalizationDocument {
        self.doc.can_skip = false;
        if let Some(store) = store {
            self.doc.summary_stats = Some(store.summary_stats());
        }
        let any_failed = self.doc.steps.iter().any(|s| s.status == "failed");
        let state_failed = self
            .doc
            .steps
            .iter()
            .any(|s| s.key == "state_finalize" && s.status == "failed");
        if state_failed {
            self.doc.status = "failed".to_owned();
            self.doc.headline = "Finalization failed".to_owned();
        } else if any_failed {
            self.doc.status = "incomplete".to_owned();
            self.doc.headline = "Meeting finished with warnings".to_owned();
        } else {
            self.doc.status = "complete".to_owned();
            self.doc.headline = "Meeting ready".to_owned();
        }
        self.doc.updated_at = Utc::now().to_rfc3339();
        if let Some(s) = store {
            self.sync(s);
        }
        self.doc.clone()
    }

    #[must_use]
    pub fn document(&self) -> &FinalizationDocument {
        &self.doc
    }

    pub fn sync(&self, store: &MeetingStateStore) {
        let cloned = self.doc.clone();
        store.update_runtime(|s| {
            s.finalization = cloned;
        });
        if let Some(listener) = &self.listener {
            listener(&self.doc);
        }
    }
}

/// Partition transcript segments into bounded, overlapping cleanup windows (`meeting/finalization.py`).
///
/// Guarantees:
/// - Every block has at most [`POLISH_MAX_SEGMENTS`] segments and [`POLISH_MAX_TEXT_CHARS`] characters
///   (unless a single segment itself exceeds the char budget, in which case it stays intact).
/// - Consecutive blocks overlap by up to `min(POLISH_OVERLAP_SEGMENTS, block_len / 4)` segments
///   while always advancing coverage strictly forward.
#[must_use]
pub fn polish_blocks(segments: &[StoredSegment]) -> Vec<Vec<StoredSegment>> {
    let mut blocks = Vec::new();
    let mut start = 0usize;
    let mut covered = 0usize;

    while covered < segments.len() {
        let mut end = start;
        let mut chars = 0usize;
        while end < segments.len() && (end - start) < POLISH_MAX_SEGMENTS {
            let size = segments[end].text.chars().count();
            if end > start && chars + size > POLISH_MAX_TEXT_CHARS {
                break;
            }
            chars += size;
            end += 1;
        }
        if end <= covered {
            start = covered;
            continue;
        }
        blocks.push(segments[start..end].to_vec());
        covered = end;
        let overlap = POLISH_OVERLAP_SEGMENTS.min((end - start) / 4);
        start = end - overlap;
    }
    blocks
}

/// Run a bounded async agent pass, revoking `tool_host` and canceling `core` on timeout.
pub async fn run_agent_call_bounded(
    core: &Arc<dyn MeetingAgentCore>,
    payload: CheckpointPayload,
    tool_host: Arc<dyn MeetingToolHost>,
    timeout: Duration,
) -> Option<AgentPassResult> {
    run_agent_call_bounded_with_activity(core, payload, tool_host, timeout, None).await
}

/// Run a bounded async agent pass forwarding activity ticks to `on_activity`.
pub async fn run_agent_call_bounded_with_activity(
    core: &Arc<dyn MeetingAgentCore>,
    payload: CheckpointPayload,
    tool_host: Arc<dyn MeetingToolHost>,
    timeout: Duration,
    on_activity: Option<Arc<dyn Fn(crate::agent::charter::ActivityTick) + Send + Sync>>,
) -> Option<AgentPassResult> {
    let host_for_timeout = Arc::clone(&tool_host);
    match tokio::time::timeout(timeout, core.run_pass(payload, tool_host, on_activity)).await {
        Ok(res) => Some(res),
        Err(_) => {
            host_for_timeout.revoke();
            core.cancel();
            None
        }
    }
}

/// Clean a meeting transcript block-by-block, stopping at the first failure while keeping
/// edits from blocks that already completed (`meeting/finalization.py`).
pub async fn polish_transcript(
    core: &Arc<dyn MeetingAgentCore>,
    store: &Arc<MeetingStateStore>,
    sources: &Arc<dyn ReadSourceProvider>,
    segments: &[StoredSegment],
    timeout_s: f64,
) -> Result<usize, String> {
    polish_transcript_with_activity(core, store, sources, segments, timeout_s, None).await
}

/// Clean a meeting transcript block-by-block, forwarding activity ticks to `on_activity`.
pub async fn polish_transcript_with_activity(
    core: &Arc<dyn MeetingAgentCore>,
    store: &Arc<MeetingStateStore>,
    sources: &Arc<dyn ReadSourceProvider>,
    segments: &[StoredSegment],
    timeout_s: f64,
    on_activity: Option<Arc<dyn Fn(crate::agent::charter::ActivityTick) + Send + Sync>>,
) -> Result<usize, String> {
    let blocks = polish_blocks(segments);
    let total = blocks.len();
    let timeout = Duration::from_secs_f64(timeout_s.max(0.1));

    for (idx, block) in blocks.into_iter().enumerate() {
        let block_num = idx + 1;
        let request_id = Uuid::new_v4().simple().to_string();
        let payload = CheckpointPayload {
            request_id: request_id.clone(),
            state_snapshot: store.snapshot(),
            recent_segments: Vec::new(),
            new_segments: block,
            is_polish: true,
            is_consolidation: false,
            is_note_taker: false,
            note_adjustment: None,
            report_views: Vec::new(),
        };
        let host: Arc<dyn MeetingToolHost> = Arc::new(
            StoreToolHost::new(Arc::clone(store), "final_polish", Arc::clone(sources))
                .for_pass("polish"),
        );
        let Some(res) =
            run_agent_call_bounded_with_activity(core, payload, host, timeout, on_activity.clone())
                .await
        else {
            return Err(format!(
                "Transcript cleanup timed out after {timeout_s}s on block {block_num}/{total}. Request ID: {request_id}."
            ));
        };
        if !res.ok {
            let reason = res
                .error
                .unwrap_or_else(|| "transcript cleanup failed".to_owned());
            return Err(format!(
                "{reason} (block {block_num}/{total}; request ID: {request_id})"
            ));
        }
    }
    Ok(total)
}

/// Compact post-meeting summary counters (`A24-33`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingSummaryStats {
    pub segments: usize,
    pub words: usize,
    pub key_points: usize,
    pub decisions: usize,
    pub action_items: usize,
    pub risks: usize,
    pub open_questions: usize,
    pub questions: usize,
    pub duration_s: f64,
}

/// Compute summary counters from final `MeetingState` and transcript segments.
#[must_use]
pub fn summary_stats(state: &MeetingState, segments: &[StoredSegment]) -> MeetingSummaryStats {
    let live = |key: &str| {
        state.cards.get(key).map_or(0, |items| {
            items
                .iter()
                .filter(|item| item.status != ItemStatus::Removed)
                .count()
        })
    };
    let words = segments
        .iter()
        .map(|s| s.text.split_whitespace().count())
        .sum();
    MeetingSummaryStats {
        segments: segments.len(),
        words,
        key_points: live("key_points"),
        decisions: live("decisions"),
        action_items: live("action_items"),
        risks: live("risks"),
        questions: state
            .questions
            .iter()
            .filter(|q| q.status != QuestionStatus::Dismissed)
            .count(),
        duration_s: 0.0,
        open_questions: state
            .questions
            .iter()
            .filter(|q| q.status == crate::state::QuestionStatus::Open)
            .count(),
    }
}
