//! Past-meeting recall and local-only semantic search (`a29-local-meeting-judgments`,
//! `a30-dashboard-local-judgments`).

use std::sync::Arc;

use ow_ai::error::CancelToken;
use ow_ai::judge::{FastJudge, LocalJudgePurpose, require_local_judge};
use ow_db::{MeetingSearchHit, MeetingSearchOptions, MeetingsRepository};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::MeetingResult;

/// Message returned alongside keyword fallback results when semantic search has no local judge.
pub const SEMANTIC_SEARCH_LOCAL_MESSAGE: &str = "Semantic search requires Fast judgments on a local model in Settings; showing keyword matches.";

/// Outcome of a meeting history search (`mode=keyword` or `mode=semantic`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticSearchResult {
    pub mode: String,
    pub used_semantic: bool,
    pub message: Option<String>,
    pub hits: Vec<MeetingSearchHit>,
}

/// Provides cross-meeting FTS5 recall for agents (`search_past_meetings`) and
/// local-only semantic history search for the dashboard (`GET /api/search?mode=semantic`).
pub struct MeetingRecallService {
    repo: Arc<MeetingsRepository>,
}

impl MeetingRecallService {
    #[must_use]
    pub fn new(repo: Arc<MeetingsRepository>) -> Self {
        Self { repo }
    }

    /// Search past meetings excluding `exclude_meeting_id`, formatted for agent read tool answers.
    ///
    /// Every hit carries a `past:<meeting_id>:<item_id>` reference (context only — never valid
    /// as current-meeting `sg_...` evidence).
    #[must_use]
    pub fn recall_for_agent(
        &self,
        query: &str,
        meeting_id: Option<&str>,
        exclude_meeting_id: Option<&str>,
        limit: usize,
    ) -> Value {
        let cap = limit.clamp(1, 20);
        let excluded = exclude_meeting_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(target_id) = meeting_id.map(str::trim).filter(|s| !s.is_empty()) {
            if excluded == Some(target_id) {
                return json!({
                    "ok": true,
                    "hits": [],
                    "text": "Cannot recall the current meeting as a past meeting."
                });
            }
            let segs = self.repo.list_segments(target_id).unwrap_or_default();
            let hits: Vec<Value> = segs
                .into_iter()
                .filter(|s| !s.text.trim().is_empty())
                .take(cap)
                .map(|s| {
                    json!({
                        "ref": format!("past:{}:{}", target_id, s.id),
                        "meeting_id": target_id,
                        "speaker": s.speaker_label.unwrap_or_else(|| "Speaker".to_owned()),
                        "text": crate::intel::knowledge::sanitize_foreign_segment_ids(&s.text),
                    })
                })
                .collect();
            return json!({
                "ok": true,
                "hits": hits,
                "text": format!("Returned {} segment(s) from past meeting {target_id}.", hits.len()),
            });
        }

        let trimmed_query = query.trim();
        if trimmed_query.is_empty() {
            return json!({
                "ok": true,
                "hits": [],
                "text": "No matching past meetings found."
            });
        }

        let opts = MeetingSearchOptions {
            meeting_id: None,
            exclude_meeting_id: excluded.map(str::to_owned),
            limit: cap,
            prefix_last: true,
        };
        let mut hits = self
            .repo
            .search_transcripts(trimmed_query, &opts)
            .unwrap_or_default();
        if hits.len() < cap {
            let mut note_hits = self
                .repo
                .search_notes(trimmed_query, &opts)
                .unwrap_or_default();
            hits.append(&mut note_hits);
            hits.truncate(cap);
        }

        let formatted: Vec<Value> = hits
            .iter()
            .map(|h| {
                json!({
                    "ref": format!("past:{}:{}", h.meeting_id, h.item_id),
                    "meeting_id": h.meeting_id,
                    "meeting_title": crate::intel::knowledge::sanitize_foreign_segment_ids(&h.meeting_title),
                    "snippet": crate::intel::knowledge::sanitize_foreign_segment_ids(&h.snippet),
                })
            })
            .collect();

        json!({
            "ok": true,
            "hits": formatted,
            "text": if formatted.is_empty() {
                "No matching past meetings found.".to_owned()
            } else {
                format!("Found {} past meeting hit(s).", formatted.len())
            }
        })
    }

    /// Keyword search across transcripts and notes.
    pub fn keyword_search(
        &self,
        query: &str,
        limit: usize,
    ) -> MeetingResult<Vec<MeetingSearchHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let cap = limit.clamp(1, 100);
        let opts = MeetingSearchOptions {
            meeting_id: None,
            exclude_meeting_id: None,
            limit: cap,
            prefix_last: true,
        };
        let mut hits = self.repo.search_transcripts(trimmed, &opts)?;
        let mut notes = self.repo.search_notes(trimmed, &opts)?;
        hits.append(&mut notes);
        hits.sort_by(|a, b| a.rank.total_cmp(&b.rank));
        hits.truncate(cap);
        Ok(hits)
    }

    /// Semantic history search strictly gated on a local `FastJudge` (`a30-dashboard-local-judgments`).
    ///
    /// When no local judge is available (or the judge is cloud-hosted), returns keyword matches
    /// alongside [`SEMANTIC_SEARCH_LOCAL_MESSAGE`] without sending any meeting text off-device.
    pub async fn semantic_search(
        &self,
        query: &str,
        judge: Option<Arc<dyn FastJudge>>,
        limit: usize,
    ) -> MeetingResult<SemanticSearchResult> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(SemanticSearchResult {
                mode: "semantic".to_owned(),
                used_semantic: false,
                message: None,
                hits: Vec::new(),
            });
        }

        let candidates = self.keyword_search(trimmed, limit.max(20))?;
        let Ok(local_judge) = require_local_judge(judge, LocalJudgePurpose::LiveMeetingSignals)
        else {
            return Ok(SemanticSearchResult {
                mode: "semantic".to_owned(),
                used_semantic: false,
                message: Some(SEMANTIC_SEARCH_LOCAL_MESSAGE.to_owned()),
                hits: candidates.into_iter().take(limit.clamp(1, 100)).collect(),
            });
        };

        // Re-rank keyword candidates with the local judge.
        let mut scored: Vec<(f64, MeetingSearchHit)> = Vec::with_capacity(candidates.len());
        for hit in candidates {
            let state = json!({
                "query": trimmed,
                "meeting_title": hit.meeting_title,
                "excerpt": hit.snippet,
            });
            let rel = local_judge
                .noul(
                    &state,
                    "Is this meeting excerpt relevant to the user's search query?",
                    None,
                    Some(4.0),
                    &CancelToken::new(),
                )
                .await
                .unwrap_or(0.5);
            scored.push((rel, hit));
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let ranked = scored
            .into_iter()
            .take(limit.clamp(1, 100))
            .map(|(_, h)| h)
            .collect();

        Ok(SemanticSearchResult {
            mode: "semantic".to_owned(),
            used_semantic: true,
            message: None,
            hits: ranked,
        })
    }
}
