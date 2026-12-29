//! Local-only citation verifier for meeting cards (`a29-local-meeting-judgments`).

use std::collections::HashMap;
use std::sync::Arc;

use ow_ai::error::CancelToken;
use ow_ai::judge::{FastJudge, LocalJudgePurpose, require_local_judge};
use serde_json::json;

use crate::error::{MeetingError, MeetingResult};
use crate::state::{ActorType, MeetingStateStore};

/// Minimum probability for a cited card claim to be marked supported.
pub const CITATION_SUPPORTED_THRESHOLD: f64 = 0.65;

/// Verifies that card items are grounded in their cited `sg_...` transcript segments
/// using ONLY a local `FastJudge`.
pub struct CitationVerifier {
    judge: Option<Arc<dyn FastJudge>>,
}

impl CitationVerifier {
    #[must_use]
    pub fn new(judge: Option<Arc<dyn FastJudge>>) -> Self {
        Self { judge }
    }

    /// Verify all unverified (or invalidated) card items with citations in `store`.
    pub async fn verify_store(&self, store: &MeetingStateStore) -> MeetingResult<usize> {
        let local_judge =
            require_local_judge(self.judge.clone(), LocalJudgePurpose::LiveMeetingSignals)
                .map_err(|e| MeetingError::LocalJudgeRequired(e.to_string()))?;

        let state = store.snapshot();
        let seg_map: HashMap<String, String> = store
            .segments()
            .into_iter()
            .map(|s| (s.id, s.text))
            .collect();

        let mut checked = 0usize;
        for (card_key, items) in &state.cards {
            if card_key == "user_notes" {
                continue;
            }
            for item in items {
                if item.evidence.is_empty() {
                    continue;
                }
                if let Some(existing) = state.citation_checks.get(&item.id)
                    && !existing.invalidated
                {
                    continue;
                }
                let quotes: Vec<&str> = item
                    .evidence
                    .iter()
                    .filter_map(|id| seg_map.get(id).map(String::as_str))
                    .collect();
                if quotes.is_empty() {
                    let _ = store.apply(
                        ActorType::System,
                        Some("citation_verifier"),
                        &[json!({
                            "op": "citation_check",
                            "item_id": item.id,
                            "supported": false,
                            "score": 0.0,
                        })],
                    );
                    checked += 1;
                    continue;
                }
                let payload = json!({
                    "claim": item.text,
                    "cited_segments": quotes,
                });
                if let Some(score) = local_judge
                    .noul(
                        &payload,
                        "Is the claim directly supported by the cited transcript segments?",
                        None,
                        Some(4.0),
                        &CancelToken::new(),
                    )
                    .await
                {
                    let supported = score >= CITATION_SUPPORTED_THRESHOLD;
                    let _ = store.apply(
                        ActorType::System,
                        Some("citation_verifier"),
                        &[json!({
                            "op": "citation_check",
                            "item_id": item.id,
                            "supported": supported,
                            "score": score,
                        })],
                    );
                    checked += 1;
                }
            }
        }
        Ok(checked)
    }

    /// Invalidate every existing citation check in `store` (e.g. after transcript re-decode).
    pub fn invalidate_all(store: &MeetingStateStore) {
        let _ = store.apply(
            ActorType::System,
            Some("citation_verifier"),
            &[json!({ "op": "invalidate_citations" })],
        );
    }
}
