//! Review patches must not lose the original entry or duplicate a clarification.
use std::sync::Arc;

use async_trait::async_trait;
use ow_ai::{error::CancelToken, judge::FastJudge};
use ow_core::InsightReviewSensitivity;
use ow_meeting::{
    intel::InsightReviewer,
    state::{ActorType, MeetingState, MeetingStateStore, StoredSegment, apply_single_op},
};
use serde_json::{Value, json};

fn fixture(field: &str) -> MeetingState {
    let mut s = MeetingState::new("mt_1", "Planning");
    s.status = "ended".into();
    let mut turns = vec![];
    for card in ["action_items", "live_notes"] {
        let added = apply_single_op(
            &mut s,
            &mut turns,
            ActorType::Agent,
            None,
            &json!({"op":"add_item","card":card,"text":"Deliver by Friday","data":{"due_date":"Friday"},"evidence":["sg_1"]}),
        );
        assert!(added.ok, "{added:?}");
    }
    let task = &s.cards["action_items"][0];
    s.review=serde_json::from_value(json!({"status":"ready","message":"Review","items":[{
        "id":"q1","item_id":task.id,"field":field,"prompt":"Check","score":0.33,"evidence":task.evidence,
        "revision":task.revision,"status":"open"
    }]})).unwrap();
    s
}

fn change(s: &mut MeetingState, op: Value) {
    let r = apply_single_op(s, &mut [], ActorType::Host, Some("p_me"), &op);
    assert!(r.ok, "{r:?}");
}

#[test]
fn deadline_requires_corrected_wording_and_maintains_a_single_note() {
    let mut s = fixture("deadline");
    let before = s.clone();
    let mut op =
        json!({"op":"review_answer","question_id":"q1","answer":"edit","deadline":"Monday"});
    let bad = apply_single_op(&mut s, &mut [], ActorType::Host, None, &op);
    assert_eq!(bad.reason.as_deref(), Some("review_wording_required"));
    assert_eq!(s, before);
    op["text"] = json!("Deliver on Monday");
    change(&mut s, op.clone());
    assert_eq!(s.cards["action_items"][0].data["deadline"], "Monday");
    assert!(s.cards["action_items"][0].data.get("due_date").is_none());
    let note_id = s.cards["user_notes"][0].id.clone();
    change(&mut s, json!({"op":"review_reopen","question_id":"q1"}));
    op["deadline"] = json!("");
    op["text"] = json!("Deliver when ready");
    change(&mut s, op);
    assert_eq!(s.cards["user_notes"].len(), 1);
    assert_eq!(s.cards["user_notes"][0].id, note_id);
    assert!(s.cards["user_notes"][0].text.contains("None agreed"));
    let md = ow_meeting::export::export_markdown(&s, &[]);
    let corrections = md
        .split_once("## User Clarifications")
        .unwrap()
        .1
        .split("## ")
        .next()
        .unwrap();
    assert!(corrections.contains("None agreed"));
    assert!(!corrections.contains("Monday"));
    s.rolling_summary = "Old summary".repeat(5_000);
    let prompt = ow_meeting::agent::charter::render_compact_state(&s);
    assert!(
        prompt
            .split_once("Rolling summary")
            .unwrap()
            .0
            .contains("None agreed")
    );
    assert!(!s.cards["live_notes"][0].text.contains("Monday"));
    assert_eq!(
        s.cards["live_notes"][0]
            .text
            .matches("User clarification")
            .count(),
        1
    );
}

#[test]
fn role_revision_evidence_and_status_reject_stale_answers() {
    let original = fixture("support");
    let op = json!({"op":"review_skip","question_id":"q1"});
    for case in [
        "guest",
        "item",
        "evidence",
        "finishing",
        "missing",
        "skipped",
    ] {
        let mut s = original.clone();
        let mut actor = ActorType::Host;
        match case {
            "guest" => actor = ActorType::Guest,
            "item" => s.cards.get_mut("action_items").unwrap()[0].revision += 1,
            "evidence" => s.review.items[0].evidence.push("other".into()),
            "finishing" => s.finalization.status = "running".into(),
            "missing" => s.review.items.clear(),
            _ => change(&mut s, op.clone()),
        }
        let before = s.clone();
        assert!(!apply_single_op(&mut s, &mut [], actor, None, &op).ok);
        assert_eq!(s, before);
    }
}

#[test]
fn corrections_change_meaning_only_when_the_host_answers() {
    for (field, first, next, prefix) in [
        ("resolution", "resolved", "open", "Resolved: "),
        ("acceptance", "offered", "accepted", "Offered, not agreed: "),
    ] {
        let mut s = fixture(field);
        let answer = |value: &str| json!({"op":"review_answer","question_id":"q1","answer":value});
        change(&mut s, answer(first));
        assert!(s.cards["action_items"][0].text.starts_with(prefix));
        change(&mut s, json!({"op":"review_reopen","question_id":"q1"}));
        change(&mut s, answer(next));
        assert_eq!(s.cards["action_items"][0].text, "Deliver by Friday");
        assert_eq!(s.cards["user_notes"].len(), 1);
    }
}

struct Local;
#[async_trait]
impl FastJudge for Local {
    async fn judge(
        &self,
        input: &Value,
        questions: &Value,
        _timeout: Option<f64>,
        _cancel: &CancelToken,
    ) -> Option<Value> {
        assert_eq!(input["transcript"][0]["id"], "sg_1");
        assert_eq!(input["transcript"][1]["id"], "sg_2");
        assert!(questions.get("deadline").is_some());
        Some(
            json!({"support":1.0,"contradiction":0.0,"asr_uncertain":0.0,"acceptance":0.7,"owner":0.1,"deadline":0.1}),
        )
    }
    fn is_local(&self) -> bool {
        true
    }
    fn model(&self) -> String {
        "test".into()
    }
}

#[tokio::test]
async fn unaccepted_action_checks_agreement_first_and_skip_survives_retry() {
    let mut s = fixture("support");
    s.review.items.clear();
    let store = MeetingStateStore::new(s, None);
    let rows:Vec<StoredSegment>=["Deliver by Friday","Actually, that was a proposal."].iter().enumerate().map(|(i,text)|
        serde_json::from_value(json!({"id":format!("sg_{}",i+1),"seq":i,"text":text,"channel":"mic","start_s":i,"end_s":i+1})).unwrap()).collect();
    store.append_segments(rows).unwrap();
    let reviewer =
        InsightReviewer::new(Some(Arc::new(Local)), InsightReviewSensitivity::Normal, 12.);
    let result = reviewer.run(&store).await;
    assert_eq!(result.flagged_count, 1);
    let q = &store.snapshot().review.items[0];
    assert_eq!(q.field, "acceptance");
    assert!(
        store.apply(
            ActorType::Host,
            None,
            &[json!({"op":"review_skip","question_id":q.id})]
        )[0]
        .ok
    );
    reviewer.run(&store).await;
    assert_eq!(store.snapshot().review.items[0].status, "skipped");
}
