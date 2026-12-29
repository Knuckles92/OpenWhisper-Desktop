//! Real FTS5 history plus scripted on-device ranking.
use std::sync::Arc;

use ow_ai::judge::{FakeJudge, FastJudge, FollowingJudge};
use ow_db::{Database, MeetingsRepository, NewMeeting, NewMeetingSegment};
use ow_meeting::intel::MeetingRecallService;
use serde_json::{Value, json};

fn repo() -> Arc<MeetingsRepository> {
    let db = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    for id in ["current", "other", "host"] {
        db.create(NewMeeting {
            id: Some(id.into()),
            title: "Title".repeat(35),
            status: Some("ended".into()),
            metadata_json: (id == "host").then(|| json!({"origin_device_id":"host-2"}).to_string()),
            state_json: Some(
                json!({"term_corrections":[{"heard":"Akmie","replacement":"Acme"}]}).to_string(),
            ),
            ..Default::default()
        })
        .unwrap();
    }
    db
}

fn append(db: &MeetingsRepository, id: &str, seq: i64, minute: i64, text: &str) {
    let start_ms = minute * 60_000 + seq * 10;
    db.add_segment(NewMeetingSegment {
        meeting_id: id.into(),
        seq,
        start_ms,
        end_ms: start_ms + 8,
        text: text.into(),
        ..Default::default()
    })
    .unwrap();
}

#[tokio::test]
async fn local_semantic_matches_paraphrases_projects_corrections_and_honors_scope() {
    let db = repo();
    append(&db, "host", 1, 0, "Secret launch from a different device");
    append(&db, "other", 1, 0, "Other meeting discusses the launch");
    append(&db, "current", 1, 0, "Launch");
    append(&db, "current", 2, 1, "A shorter passage in the same minute");
    append(
        &db,
        "current",
        3,
        1,
        &format!("Akmie ships next week {}", "春".repeat(1000)),
    );
    let recall = MeetingRecallService::new(db);
    let judge = Arc::new(FakeJudge::new("local", true));
    judge.push_answer(Some(json!({"p0":0.49,"p1":0.96})));
    let search = recall
        .semantic_search_in(
            &format!("What about launch? {}", "z".repeat(550)),
            Some(judge.clone()),
            5,
            Some("current"),
        )
        .await
        .unwrap();
    assert!(search.used_semantic);
    assert_eq!(search.hits.len(), 1);
    assert_eq!(search.hits[0].rank, 0.96);
    assert!(search.hits[0].snippet.starts_with("Acme ships"));
    assert_eq!(search.hits[0].snippet.chars().count(), 260);
    let calls = judge.recorded_calls();
    assert_eq!(calls.len(), 1);
    let (data, questions) = &calls[0];
    assert_eq!(data["query"].as_str().unwrap().chars().count(), 500);
    assert_eq!(questions.as_object().unwrap().len(), 2);
    let passages = &data["passages"];
    assert_eq!(passages["p0"]["text"], "Launch");
    assert_eq!(
        passages["p1"]["text"].as_str().unwrap().chars().count(),
        900
    );
    assert_eq!(
        passages["p1"]["title"].as_str().unwrap().chars().count(),
        120
    );
    assert!(!data.to_string().contains("Secret"));

    judge.push_answer(Some(json!({"p0":0.5,"p1":0.8,"p2":0.75})));
    let all = recall
        .semantic_search("launch", Some(judge.clone()), 10)
        .await
        .unwrap();
    assert_eq!(
        all.hits.iter().map(|h| h.rank).collect::<Vec<_>>(),
        [0.8, 0.75, 0.5]
    );
    assert!(!judge.recorded_calls()[1].0.to_string().contains("Secret"));
}

fn scores() -> Value {
    json!({"p0":0.8,"p1":0.8,"p2":0.8,"p3":0.8,"p4":0.8,"p5":0.8,"p6":0.8,"p7":0.8})
}

#[tokio::test]
async fn bounded_batches_reserve_recent_slots_and_fall_back_on_failure_or_revocation() {
    let db = repo();
    for i in 1..=60 {
        append(
            &db,
            "current",
            i,
            i,
            &format!("Launch day planned at minute {i}"),
        );
    }
    append(&db, "other", 1, 1, "Paraphrased release commitment");
    let recall = MeetingRecallService::new(db);
    let judge = Arc::new(FakeJudge::new("local", true));
    for _ in 0..6 {
        judge.push_answer(Some(scores()));
    }
    let result = recall
        .semantic_search("launch", Some(judge.clone()), 100)
        .await
        .unwrap();
    assert!(result.used_semantic);
    assert_eq!(result.hits.len(), 48);
    assert!(result.hits.iter().any(|hit| hit.meeting_id == "other"));
    assert_eq!(judge.recorded_calls().len(), 6);
    for (_, questions) in judge.recorded_calls() {
        assert_eq!(questions.as_object().unwrap().len(), 8);
    }
    for failure in [None, Some(json!({"p0":0.9})), Some(json!({"p0":2.0}))] {
        judge.push_answer(Some(scores()));
        judge.push_answer(failure);
        let fallback = recall
            .semantic_search("launch", Some(judge.clone()), 5)
            .await
            .unwrap();
        assert!(!fallback.used_semantic);
        assert_eq!(fallback.mode, "keyword");
        assert!(fallback.message.unwrap().contains("unavailable"));
        assert_eq!(fallback.hits, recall.keyword_search("launch", 5).unwrap());
    }

    let first = Arc::new(FakeJudge::new("local", true));
    first.push_answer(Some(scores()));
    let active = first.clone();
    let following = FollowingJudge::new(Arc::new(move || {
        active
            .recorded_calls()
            .is_empty()
            .then(|| active.clone() as Arc<dyn FastJudge>)
    }));
    let revoked = recall
        .semantic_search("launch", Some(Arc::new(following)), 3)
        .await
        .unwrap();
    assert!(!revoked.used_semantic);
    assert_eq!(first.recorded_calls().len(), 1);
    assert_eq!(revoked.hits, recall.keyword_search("launch", 3).unwrap());
}
