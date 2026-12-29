//! Live work is serialized with manual requests. Notes have their own delivery
//! cursor, so a failed note or late microphone turn cannot be lost to a card pass.
use super::*;
use crate::finalization::{POLISH_MAX_SEGMENTS, polish_blocks};
use std::collections::HashSet;

type Activity = Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>;

#[derive(Default)]
pub(super) struct Progress {
    pub(super) notes_seq: i64,
    pub(super) notes_guidance: bool,
    pub(super) notes_retry_at: Option<Instant>,
    pub(super) retry_at: Option<Instant>,
    last_shift: Option<Instant>,
    notes_mark: usize,
    last_notes: Option<Instant>,
    polish_mark: usize,
    last_polish: Option<Instant>,
    retry_polish: bool,
    notes_backlog: bool,
}

fn words(text: &str) -> HashSet<&str> {
    const COMMON: &str = "that this with have will from they been were what when your just like know think about there their would could should because really going yeah okay right well then them than some also into over only very more most other which while where after before thing things something actually basically little kind sort want need make made doing done gonna mean maybe here these those anyway again still said says talk talking look looking good great sure does much many even back being each";
    text.split(|ch: char| !ch.is_ascii_lowercase() && ch != '\'')
        .filter(|w| w.len() >= 4 && !COMMON.split_whitespace().any(|v| v == *w))
        .collect()
}

impl CheckpointScheduler {
    pub fn with_installed_agent(mut self, installed: bool) -> Self {
        self.installed = installed;
        if installed {
            self.config.min_interval = Duration::from_secs(30);
        }
        self
    }

    /// Compare two windows, keeping the speech closest to their shared boundary.
    /// A lexical comparison is useful without a model, given enough speech.
    pub async fn detect_topic_shift(&self, recent: &[StoredSegment], previous: &str) -> bool {
        let newer = recent
            .iter()
            .map(|s| s.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        if previous.trim().is_empty() || newer.trim().is_empty() {
            return false;
        }
        if let Some(judge) = &self.local_topic_judge {
            let previous = previous.trim();
            let previous = &previous[previous
                .char_indices()
                .rev()
                .nth(5999)
                .map_or(0, |(i, _)| i)..];
            let state = json!({"previous_window":previous,"window":newer.trim().chars().take(6000).collect::<String>()});
            if let Some(score)=judge.noul(&state,"Does the discussion in `window` move on to a different agenda topic or activity than the one in `previous_window`? Elaborating the same topic, or a brief aside that returns to it, is not a change.",None,Some(5.0),&CancelToken::new()).await
                && (0.0..=1.0).contains(&score) {
                return score>=0.5;
            }
        }
        let a = previous.to_ascii_lowercase();
        let b = newer.to_ascii_lowercase();
        let (a, b) = (words(&a), words(&b));
        a.len() >= 8
            && b.len() >= 8
            && a.intersection(&b).count() as f64 / (a.union(&b).count() as f64) < 0.15
    }

    pub(super) async fn cards_due(&self, count: usize, meeting_s: Option<f64>) -> bool {
        if count < self.config.min_segments_per_checkpoint || count == 0 {
            return false;
        }
        {
            let mut st = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.stopped {
                return false;
            }
            let Some(last) = st.last_run_at else {
                return true;
            };
            if last.elapsed() < self.config.min_interval {
                return false;
            }
            let secs = match (count, self.installed) {
                (8.., _) => 0,
                (0..=2, false) => 20,
                (0..=2, true) => 90,
                (_, false) => 15,
                (_, true) => 45,
            };
            if last.elapsed() >= Duration::from_secs(secs) || meeting_s.is_none() {
                return true;
            }
            if st
                .progress
                .last_shift
                .is_some_and(|t| t.elapsed() < Duration::from_secs(10))
            {
                return false;
            }
            st.progress.last_shift = Some(Instant::now());
        }
        let now = meeting_s.unwrap_or_default();
        let recent: Vec<_> = self
            .permitted_segments(true)
            .into_iter()
            .filter(|s| s.start_s >= now - 120. && s.start_s <= now)
            .collect();
        let (a, b) = recent.split_at(recent.partition_point(|s| s.start_s < now - 60.));
        let older = a
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let newer = b
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if words(&older.to_ascii_lowercase()).len() < 8
            || words(&newer.to_ascii_lowercase()).len() < 8
        {
            return false;
        }
        self.detect_topic_shift(b, &older).await
    }

    /// A heartbeat uses the recording clock, which excludes paused time. Manual
    /// note requests are served separately and do not wait through warm-up.
    pub async fn run_due(&self, meeting_s: f64, activity: Activity) {
        if meeting_s < 120. || !self.health().online {
            return;
        }
        let cards = self
            .run_cards(false, None, activity.clone(), Some(meeting_s))
            .await;
        if cards.as_ref().is_some_and(|(r, _, _)| !r.ok)
            || (cards.is_none() && !self.pending_segments().is_empty())
        {
            return;
        }
        self.run_background(false, activity.clone()).await;
        self.run_background(true, activity).await;
    }

    async fn run_background(&self, polish: bool, activity: Activity) {
        let Ok(_pass) = self.pass.try_lock() else {
            return;
        };
        if self.store.has_guidance() || !self.health().online {
            return;
        }
        let notes_gap = Duration::from_secs(if self.installed { 120 } else { 45 });
        let (seq, guidance, completed) = {
            let st = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = &st.progress;
            if st.stopped || p.retry_at.is_some() || st.retry_guidance_at.is_some() {
                return;
            }
            let count = st.completed_checkpoints;
            if polish {
                let since = count.saturating_sub(p.polish_mark);
                if since == 0 && !p.retry_polish {
                    return;
                }
                let elapsed = match p.last_polish {
                    Some(t) => {
                        t.elapsed() >= Duration::from_secs(if self.installed { 180 } else { 45 })
                    }
                    None => st
                        .last_run_at
                        .is_some_and(|t| t.elapsed() >= Duration::from_secs(15)),
                };
                if !elapsed && since < if self.installed { 4 } else { 6 } {
                    return;
                }
            } else {
                if p.notes_retry_at.is_some_and(|t| t > Instant::now()) {
                    return;
                }
                let by_time = p.last_notes.map_or(count > 0, |t| t.elapsed() >= notes_gap);
                if !p.notes_guidance
                    && !p.notes_backlog
                    && count.saturating_sub(p.notes_mark) < 2
                    && !by_time
                {
                    return;
                }
            }
            (p.notes_seq, p.notes_guidance, count)
        };
        let mut rows = self.permitted_segments(true);
        let mut more = false;
        if polish {
            rows.reverse();
            rows.truncate(POLISH_MAX_SEGMENTS);
            rows = polish_blocks(&rows).into_iter().next().unwrap_or_default();
            rows.reverse();
        } else if guidance {
            rows.drain(..rows.len().saturating_sub(CHECKPOINT_PAGE));
        } else {
            rows.retain(|s| s.seq > seq);
            rows.sort_by_key(|s| s.seq);
            more = rows.len() > CHECKPOINT_PAGE;
            rows.truncate(CHECKPOINT_PAGE);
            rows.sort_by(|a, b| {
                a.start_s
                    .total_cmp(&b.start_s)
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        if rows.is_empty() && (polish || !guidance) {
            return;
        }
        let high = rows.iter().map(|s| s.seq).max().unwrap_or(seq);
        let scoped = Arc::new(
            StoreToolHost::new(self.store.clone(), "meeting_agent", self.sources.clone())
                .for_pass(if polish { "polish" } else { "notes" }),
        );
        let host: Arc<dyn MeetingToolHost> = scoped.clone();
        let core = self
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        {
            let mut st = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.stopped || self.store.has_guidance() {
                return;
            }
            st.active_host = Some(host.clone());
        }
        let payload = CheckpointPayload {
            request_id: Uuid::new_v4().simple().to_string(),
            state_snapshot: self.store.snapshot(),
            recent_segments: Vec::new(),
            new_segments: rows,
            is_polish: polish,
            is_consolidation: false,
            is_note_taker: !polish,
            note_adjustment: None,
            report_views: self.config.report_views.clone(),
        };
        let result = core.run_pass(payload, host, activity).await;
        scoped.revoke();
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.active_host = None;
        let p = &mut st.progress;
        if polish {
            p.last_polish = Some(Instant::now());
            p.retry_polish = !result.ok;
            p.polish_mark = completed;
            if scoped.op_counts().0 > 0 {
                self.store.request_guidance();
            }
        } else {
            p.last_notes = Some(Instant::now());
            p.notes_mark = completed;
            p.notes_retry_at = (!result.ok).then(|| Instant::now() + notes_gap);
            if result.ok {
                if !guidance {
                    p.notes_seq = p.notes_seq.max(high);
                }
                p.notes_backlog = more;
                p.notes_guidance = false;
            }
        }
    }
}
