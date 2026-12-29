//! Post-meeting Insight Review (`a29-local-meeting-judgments`, `a30-dashboard-local-judgments`).
//!
//! Strictly local-only: checks generated insights ONLY with a local `FastJudge`
//! (`is_local() == true`), waiting `max(12.0, route_budget)` seconds per question.
//! Without a local judge, sets status `"unavailable"` with the exact copy
//! `"Choose a local Fast Judgments model to check this meeting."`.

use std::collections::HashMap;
use std::sync::Arc;

use ow_ai::error::CancelToken;
use ow_ai::judge::{FastJudge, LocalJudgePurpose, REVIEW_NEEDS_LOCAL_JUDGE, require_local_judge};
use ow_core::InsightReviewSensitivity;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::state::{ActorType, InsightReviewItem, MeetingStateStore};

/// Minimum per-question judge timeout (seconds) matching `a29-local-meeting-judgments`.
pub const MIN_REVIEW_QUESTION_TIMEOUT_S: f64 = 12.0;

/// Result of running post-meeting insight review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsightReviewOutcome {
    pub status: String,
    pub message: String,
    pub flagged_count: usize,
}

/// Checks post-meeting cards against cited transcript evidence using ONLY a local `FastJudge`.
pub struct InsightReviewer {
    judge: Option<Arc<dyn FastJudge>>,
    sensitivity: InsightReviewSensitivity,
    route_timeout_s: f64,
}

impl InsightReviewer {
    #[must_use]
    pub fn new(
        judge: Option<Arc<dyn FastJudge>>,
        sensitivity: InsightReviewSensitivity,
        route_timeout_s: f64,
    ) -> Self {
        Self {
            judge,
            sensitivity,
            route_timeout_s,
        }
    }

    #[must_use]
    fn flag_threshold(&self) -> f64 {
        match self.sensitivity {
            InsightReviewSensitivity::Thorough => 0.45,
            InsightReviewSensitivity::Normal => 0.60,
        }
    }

    #[must_use]
    pub fn per_question_timeout_s(&self) -> f64 {
        self.route_timeout_s.max(MIN_REVIEW_QUESTION_TIMEOUT_S)
    }

    /// Run insight review over `store` and record the review state.
    pub async fn run(&self, store: &MeetingStateStore) -> InsightReviewOutcome {
        let local_judge =
            match require_local_judge(self.judge.clone(), LocalJudgePurpose::InsightReview) {
                Ok(j) => j,
                Err(_) => {
                    let _ = store.apply(
                        ActorType::System,
                        Some("insight_review"),
                        &[json!({
                            "op": "update_review",
                            "status": "unavailable",
                            "message": REVIEW_NEEDS_LOCAL_JUDGE,
                            "items": [],
                        })],
                    );
                    return InsightReviewOutcome {
                        status: "unavailable".to_owned(),
                        message: REVIEW_NEEDS_LOCAL_JUDGE.to_owned(),
                        flagged_count: 0,
                    };
                }
            };

        let _ = store.apply(
            ActorType::System,
            Some("insight_review"),
            &[json!({
                "op": "update_review",
                "status": "running",
                "message": "Reviewing meeting insights…",
            })],
        );

        let state = store.snapshot();
        let seg_map: HashMap<String, String> = store
            .segments()
            .into_iter()
            .map(|s| (s.id, s.text))
            .collect();

        let timeout_s = self.per_question_timeout_s();
        let threshold = self.flag_threshold();
        let mut flagged = Vec::new();

        for card_key in ["decisions", "action_items", "key_points", "risks"] {
            let Some(items) = state.cards.get(card_key) else {
                continue;
            };
            for item in items {
                let evidence_text: Vec<&str> = item
                    .evidence
                    .iter()
                    .filter_map(|id| seg_map.get(id).map(String::as_str))
                    .collect();
                let payload = json!({
                    "card": card_key,
                    "item": item.text,
                    "evidence": evidence_text,
                });
                let prob = local_judge
                    .noul(
                        &payload,
                        "Does this meeting insight overstate, misattribute, or lack grounding in the cited transcript?",
                        None,
                        Some(timeout_s),
                        &CancelToken::new(),
                    )
                    .await;
                if let Some(score) = prob
                    && score >= threshold
                {
                    flagged.push(InsightReviewItem {
                        id: format!("rv_{}", &Uuid::new_v4().simple().to_string()[..12]),
                        item_id: item.id.clone(),
                        prompt: format!("Verify {card_key}: \"{}\"", item.text),
                        status: "open".to_owned(),
                        score,
                        note: None,
                        evidence: item.evidence.clone(),
                    });
                }
            }
        }

        let count = flagged.len();
        let message = if count == 0 {
            "No issues flagged.".to_owned()
        } else {
            format!("Flagged {count} item(s) for review.")
        };

        let _ = store.apply(
            ActorType::System,
            Some("insight_review"),
            &[json!({
                "op": "update_review",
                "status": "done",
                "message": message,
                "items": flagged,
            })],
        );

        InsightReviewOutcome {
            status: "done".to_owned(),
            message,
            flagged_count: count,
        }
    }
}
