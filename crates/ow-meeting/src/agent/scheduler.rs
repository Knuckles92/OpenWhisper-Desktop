//! Adaptive Meeting Checkpoint Scheduler: durable transcript delivery cursor,
//! local-only topic-shift trigger, failure backoff, mid-meeting watermark seeding,
//! note adjustment requests, and backup-agent failover.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

mod cadence;
use cadence::Progress;

use ow_ai::error::CancelToken;
use ow_ai::judge::{FastJudge, LocalJudgePurpose, require_local_judge};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::agent::charter::{ActivityTick, ReportView};
use crate::agent::loop_runner::{AgentPassResult, CheckpointPayload, MeetingAgentCore};
use crate::agent::tools::{MeetingToolHost, ReadSourceProvider, StoreToolHost};
use crate::state::{MeetingStateStore, StoredSegment};

const CHECKPOINT_PAGE: usize = 300;
const GUIDANCE_BACKOFF_S: [u64; 4] = [30, 60, 120, 300];

/// Configuration for [`CheckpointScheduler`].
#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    /// Minimum uncommitted segments before a normal cadence checkpoint triggers.
    pub min_segments_per_checkpoint: usize,
    /// Minimum interval between normal cadence checkpoints.
    pub min_interval: Duration,
    /// Consecutive failures before marking live intelligence offline.
    pub max_consecutive_failures: usize,
    /// Enabled final report views.
    pub report_views: Vec<ReportView>,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            min_segments_per_checkpoint: 1,
            min_interval: Duration::from_secs(5),
            max_consecutive_failures: 3,
            report_views: vec![ReportView::Ribbon, ReportView::Brief, ReportView::Signal],
        }
    }
}

/// Observable health snapshot of the live checkpoint scheduler.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerHealth {
    pub online: bool,
    pub delivered_seq: i64,
    pub consecutive_failures: usize,
    pub last_error: Option<String>,
    pub completed_checkpoints: usize,
    pub using_backup: bool,
}

struct SchedulerState {
    delivered_seq: i64,
    private_seq: i64,
    private_through_s: Option<f64>,
    retry_guidance_at: Option<Instant>,
    progress: Progress,
    consecutive_failures: usize,
    last_error: Option<String>,
    completed_checkpoints: usize,
    last_run_at: Option<Instant>,
    stopped: bool,
    using_backup: bool,
    active_host: Option<Arc<dyn MeetingToolHost>>,
}

/// Coordinates incremental transcript delivery to the active [`MeetingAgentCore`].
pub struct CheckpointScheduler {
    store: Arc<MeetingStateStore>,
    core: Mutex<Arc<dyn MeetingAgentCore>>,
    sources: Arc<dyn ReadSourceProvider>,
    local_topic_judge: Option<Arc<dyn FastJudge>>,
    config: SchedulerConfig,
    installed: bool,
    state: Mutex<SchedulerState>,
    pass: tokio::sync::Mutex<()>,
}

impl CheckpointScheduler {
    #[must_use]
    pub fn new(
        store: Arc<MeetingStateStore>,
        core: Arc<dyn MeetingAgentCore>,
        sources: Arc<dyn ReadSourceProvider>,
        local_topic_judge: Option<Arc<dyn FastJudge>>,
        config: SchedulerConfig,
    ) -> Self {
        // Strictly filter any non-local judge at construction (`a29-local-meeting-judgments`).
        let verified_judge =
            require_local_judge(local_topic_judge, LocalJudgePurpose::LiveMeetingSignals).ok();

        Self {
            store,
            core: Mutex::new(core),
            sources,
            local_topic_judge: verified_judge,
            installed: false,
            config,
            pass: tokio::sync::Mutex::new(()),
            state: Mutex::new(SchedulerState {
                delivered_seq: 0,
                private_seq: 0,
                private_through_s: None,
                retry_guidance_at: None,
                progress: Progress::default(),
                consecutive_failures: 0,
                last_error: None,
                completed_checkpoints: 0,
                last_run_at: None,
                stopped: false,
                using_backup: false,
                active_host: None,
            }),
        }
    }

    /// Advance the delivery cursor to the current transcript high-water mark so nothing
    /// spoken while AI insights were off is ever sent when insights are turned on
    /// (`a24-insights-on-after-approval`).
    pub fn seed_watermark_to_current(&self) -> i64 {
        self.seed_after_capture(0.0).0
    }

    /// ASR can commit an older microphone or system-audio window after opt-in.
    /// Sequence numbers alone cannot distinguish that speech from new audio.
    pub(crate) fn seed_after_capture(&self, captured_s: f64) -> (i64, f64) {
        let committed = self.store.segments();
        let high_water = committed.iter().map(|s| s.seq).max().unwrap_or(0);
        let through = committed.iter().map(|s| s.end_s).fold(captured_s, f64::max);
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.delivered_seq = guard.delivered_seq.max(high_water);
        guard.private_seq = guard.private_seq.max(high_water);
        guard.progress.notes_seq = guard.progress.notes_seq.max(high_water);
        let through = through.max(guard.private_through_s.unwrap_or_default());
        guard.private_through_s = Some(through);
        (guard.delivered_seq, through)
    }

    /// Swap in an approved backup agent core after failover confirmation (`a31-ai-insights-consent-per-meeting`).
    /// Advances the watermark if `forward_only` is true so only new segments reach the backup.
    pub fn switch_to_backup(&self, backup_core: Arc<dyn MeetingAgentCore>, forward_only: bool) {
        if let Ok(mut core) = self.core.lock() {
            *core = backup_core;
        }
        if forward_only {
            self.seed_watermark_to_current();
        }
        if let Ok(mut st) = self.state.lock() {
            st.using_backup = true;
            st.progress.retry_at = None;
            st.consecutive_failures = 0;
            st.last_error = None;
            if st.retry_guidance_at.is_some() {
                st.retry_guidance_at = Some(Instant::now());
            }
        }
    }

    /// Snapshot current scheduler health.
    #[must_use]
    pub fn health(&self) -> SchedulerHealth {
        let st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let core_online = self.core.lock().map(|c| c.is_online()).unwrap_or(false);
        SchedulerHealth {
            online: !st.stopped
                && core_online
                && st.consecutive_failures < self.config.max_consecutive_failures,
            delivered_seq: st.delivered_seq,
            consecutive_failures: st.consecutive_failures,
            last_error: st.last_error.clone(),
            completed_checkpoints: st.completed_checkpoints,
            using_backup: st.using_backup,
        }
    }

    /// Collect all transcript segments strictly after `delivered_seq`.
    #[must_use]
    pub fn pending_segments(&self) -> Vec<StoredSegment> {
        self.permitted_segments(false)
    }

    /// An adjustment may target old notes. It must still respect the recording
    /// boundary at which the current assistant was approved.
    fn permitted_segments(&self, include_delivered: bool) -> Vec<StoredSegment> {
        let (cursor, private_through_s) = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cursor = if include_delivered {
                state.private_seq
            } else {
                state.delivered_seq
            };
            (cursor, state.private_through_s)
        };
        self.store
            .segments()
            .into_iter()
            .filter(|s| s.seq > cursor && private_through_s.is_none_or(|end| s.start_s >= end))
            .collect()
    }

    fn recent_context(&self) -> Vec<StoredSegment> {
        let highest = self.health().delivered_seq;
        if highest == 0 {
            return Vec::new();
        }
        let mut recent = self.permitted_segments(true);
        recent.retain(|s| s.seq <= highest);
        let through = recent.iter().map(|s| s.start_s).fold(0.0, f64::max);
        recent.retain(|s| s.start_s >= through - 180.0);
        recent.sort_by(|a, b| {
            a.start_s
                .total_cmp(&b.start_s)
                .then_with(|| a.id.cmp(&b.id))
        });
        recent.drain(..recent.len().saturating_sub(24));
        recent
    }

    /// Trigger a live checkpoint pass if cadence/topic-shift warrants it (or when `force` is true).
    pub async fn run_checkpoint(
        &self,
        force: bool,
        note_adjustment: Option<String>,
        on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
    ) -> Option<AgentPassResult> {
        self.run_counted(force, note_adjustment, on_activity)
            .await
            .map(|(result, _, _)| result)
    }

    pub(crate) async fn run_counted(
        &self,
        force: bool,
        note_adjustment: Option<String>,
        on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
    ) -> Option<(AgentPassResult, usize, usize)> {
        self.run_cards(force, note_adjustment, on_activity, None)
            .await
    }

    async fn run_cards(
        &self,
        force: bool,
        note_adjustment: Option<String>,
        on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
        meeting_s: Option<f64>,
    ) -> Option<(AgentPassResult, usize, usize)> {
        // Forced passes can race the heartbeat. Read the cursor after acquiring
        // the slot so the same chunk is never delivered twice.
        let _pass = if force {
            self.pass.lock().await
        } else {
            self.pass.try_lock().ok()?
        };
        if !self.health().online {
            return None;
        }
        let adjustment = note_adjustment.is_some();
        let fresh = !adjustment && self.store.take_guidance();
        let guidance = {
            let st = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !force
                && !adjustment
                && !fresh
                && (st.retry_guidance_at.is_some_and(|at| Instant::now() < at)
                    || st.progress.retry_at.is_some_and(|at| Instant::now() < at))
            {
                return None;
            }
            fresh || (!adjustment && st.retry_guidance_at.is_some())
        };
        let replay = guidance || adjustment;
        let mut pending = self.permitted_segments(replay);
        if !replay && pending.len() > CHECKPOINT_PAGE {
            // A late earlier chunk is new by commit sequence, not by timestamp.
            pending.sort_unstable_by_key(|row| row.seq);
            pending.truncate(CHECKPOINT_PAGE);
        }
        pending.sort_by(|a, b| {
            a.start_s
                .total_cmp(&b.start_s)
                .then_with(|| a.id.cmp(&b.id))
        });
        if guidance && pending.len() > CHECKPOINT_PAGE {
            pending.drain(..pending.len() - CHECKPOINT_PAGE);
        }
        if !force && !replay && !self.cards_due(pending.len(), meeting_s).await {
            return None;
        }
        if pending.is_empty() && !guidance && note_adjustment.is_none() {
            return None;
        }

        // Human requests and guidance replay context independently of the
        // automatic delivery cursor. A request must never swallow new speech.
        let max_seq = pending.iter().map(|s| s.seq).max().filter(|_| !replay);
        let snapshot = self.store.snapshot();
        let scoped = Arc::new(
            StoreToolHost::new(
                Arc::clone(&self.store),
                "meeting_agent",
                Arc::clone(&self.sources),
            )
            .for_pass(if note_adjustment.is_some() {
                "notes"
            } else {
                "cards"
            }),
        );
        let host: Arc<dyn MeetingToolHost> = scoped.clone();
        {
            let mut st = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.stopped {
                return None;
            }
            st.active_host = Some(Arc::clone(&host));
        }

        let core = self
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let payload = CheckpointPayload {
            request_id: Uuid::new_v4().simple().to_string(),
            state_snapshot: snapshot,
            recent_segments: if replay {
                Vec::new()
            } else {
                self.recent_context()
            },
            new_segments: pending,
            is_polish: false,
            is_consolidation: false,
            is_note_taker: note_adjustment.is_some(),
            note_adjustment,
            report_views: self.config.report_views.clone(),
        };

        let result = core.run_pass(payload, host, on_activity).await;

        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.active_host = None;
        let (applied, rejected) = scoped.op_counts();
        if adjustment {
            return Some((result, applied, rejected));
        }
        st.last_run_at = Some(Instant::now());
        st.progress.retry_at = (!result.ok && !result.canceled).then(|| {
            let delay =
                GUIDANCE_BACKOFF_S[st.consecutive_failures.min(GUIDANCE_BACKOFF_S.len() - 1)];
            Instant::now() + Duration::from_secs(delay)
        });
        if guidance {
            st.retry_guidance_at = (!result.ok).then(|| {
                let delay =
                    GUIDANCE_BACKOFF_S[st.consecutive_failures.min(GUIDANCE_BACKOFF_S.len() - 1)];
                Instant::now() + Duration::from_secs(delay)
            });
        }
        if result.ok {
            if let Some(seq) = max_seq {
                st.delivered_seq = st.delivered_seq.max(seq);
            }
            st.consecutive_failures = 0;
            st.last_error = None;
            st.completed_checkpoints += 1;
            if guidance {
                st.progress.notes_guidance = true;
                st.progress.notes_retry_at = None;
            }
        } else if !result.canceled {
            st.consecutive_failures += 1;
            st.last_error = result.error.clone();
        }
        Some((result, applied, rejected))
    }

    pub(crate) fn shutdown(&self) {
        self.stop_and_revoke();
        if let Ok(core) = self.core.lock() {
            core.shutdown();
        }
    }

    /// Stop live scheduling, revoke any active tool host, and cancel in-flight passes (`prepare_for_end`).
    pub fn stop_and_revoke(&self) {
        let host = {
            let mut st = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            st.stopped = true;
            st.active_host.take()
        };
        if let Some(h) = host {
            h.revoke();
        }
        if let Ok(core) = self.core.lock() {
            core.cancel();
        }
    }
}
