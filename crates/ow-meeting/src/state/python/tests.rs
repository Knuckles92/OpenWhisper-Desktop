use std::sync::Arc;

use ow_db::{Database, MeetingsRepository, NewMeeting, NewMeetingSegment};
use serde_json::{Value, json};

use crate::state::{
    CARD_KEYS, MeetingState, MeetingStateStore, parse_saved_state, public_meeting_summary,
    saved_finalization, saved_finalization_status, saved_notes,
};

fn fixture() -> Value {
    json!({
        "meeting_id":"legacy", "title":"Design", "status":"ended", "seq":53, "cloud_enabled":true,
        "topic":{"current":"Release", "history":[{"text":"Draft","ts":"2026-02-04T12:09:31Z"},{"text":"Release"}]},
        "intent":{"text":"Find risks"}, "rolling_summary":"Brief summary", "rolling_summary_evidence":["seg"],
        "participants":{"host":{"id":"host","kind":"me","display_name":"Ari"},
            "other":{"display_name":"Zoe","is_provisional":true}},
        "cards":{
            "user_notes":[{"id":"n","text":"Agenda","data":{"start_s":125}},
                {"id":"rule","text":"Name","author_type":"host","data":{"kind":"term_correction","selected_text":"airy","replacement":"Ari"}},
                {"id":"old","status":"removed","text":"Hidden note"}],
            "action_items":[{"id":"a","card":"action_items","text":"Send memo","status":"confirmed",
                "revision":2,"data":{"owner_participant_id":"host","deadline":"Friday"},"evidence":["seg"],
                "review":{"state":"human"},"citation_check":{"status":"supported","revision":2,"confidence":0.82}}],
            "decisions":[null,{"id":"d","text":"Approved","pinned":true}]
        },
        "questions":[{"id":"q","text":"When?","status":"resolved","answer":"Tomorrow","asked_at":"Friday"}],
        "custom_reports":[{"id":"r","status":"ready","request":"Show actions","markdown":"Send the memo.",
            "sources":{"transcript_lines":12,"tools_used":{"read_transcript":2},"past_meetings":false}}],
        "report_views":["brief","signal"],"live_highlights":[{"id":"pulse","kind":"decision","text":"Approved",
            "start_s":11.5,"segment_id":"seg","probability":0.8}],
        "insight_review":{"status":"ready","questions":[
            {"id":"rv","item_id":"a","text":"Deadline?","status":"answered","correction":"Friday"},
            {"id":"stale","item_id":"a","superseded":true,"correction":"Saturday"}
        ]},
        "finalization":{"status":"completed","message":"Final report ready","summary_stats":{"words":51,"segments":2},
            "steps":[{"id":"redecode","name":"Audio","status":"completed"},{"id":"finalize","name":"Save","status":"done"}]}
    })
}

fn stored(doc: &Value) -> (Arc<MeetingsRepository>, ow_db::Meeting) {
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let row = repo
        .create(NewMeeting {
            id: Some("legacy".into()),
            title: "Edited title".into(),
            status: Some("ended".into()),
            notes: "Release\nBrief summary".into(),
            summary: "Brief summary".into(),
            state_json: Some(doc.to_string()),
            ..Default::default()
        })
        .unwrap();
    (repo, row)
}

#[test]
fn imported_cards_people_reports_and_guidance_survive_load_and_native_roundtrip() {
    let (repo, row) = stored(&fixture());
    repo.add_segment(NewMeetingSegment {
        meeting_id: row.id.clone(),
        text: "Thanks airy".into(),
        seq: 1,
        end_ms: 1000,
        ..Default::default()
    })
    .unwrap();
    let store = MeetingStateStore::open_from_db(repo, &row.id).unwrap();
    let state = store.snapshot();
    assert_eq!(state.title, "Edited title");
    assert_eq!(state.seq, 53);
    assert_eq!(state.topic, "Release");
    assert_eq!(state.runtime["topic_history"][0]["text"], "Draft");
    assert_eq!(state.runtime["report_views"], json!(["brief", "signal"]));
    assert_eq!(state.meeting_brief, "Find risks");
    assert_eq!(state.rolling_summary_evidence, ["seg"]);
    assert_eq!(state.cards.len(), CARD_KEYS.len());
    assert_eq!(state.cards["decisions"].len(), 1);
    assert!(state.find_item("d").unwrap().pinned);
    assert_eq!(state.find_item("old").unwrap().status.as_str(), "removed");
    let item = state.find_item("a").unwrap();
    assert!(item.confirmed && item.is_protected());
    assert_eq!(item.data["deadline"], "Friday");
    assert_eq!(item.data["review"]["state"], "human");
    assert_eq!(item.data["citation_check"]["revision"], 2);
    assert_eq!(item.evidence, ["seg"]);
    assert!(state.citation_checks["a"].supported);
    assert_eq!(state.participants.len(), 2);
    assert!(
        state
            .participants
            .iter()
            .any(|p| p.id == "other" && p.display_name == "Zoe" && p.is_provisional)
    );
    assert_eq!(state.questions[0].answer_text.as_deref(), Some("Tomorrow"));
    assert_eq!(state.questions[0].created_at, "Friday");
    assert_eq!(state.highlights[0].confidence, 0.8);
    assert_eq!(state.review.items.len(), 1);
    assert_eq!(state.review.items[0].note.as_deref(), Some("Friday"));
    assert_eq!(state.review.items[0].status, "resolved");
    let report = &state.custom_reports[0];
    assert_eq!(report.markdown, "Send the memo.");
    assert!(report.sources.contains(&"read_transcript: 2".into()));
    assert_eq!(store.segments()[0].text, "Thanks Ari");
    let (user, captured) = saved_notes(&row);
    assert!(user.is_empty());
    assert!(captured.contains("### Meeting Brief\nFind risks"));
    assert!(captured.contains("[02:05] Agenda"));
    assert!(!captured.contains("Hidden note"));
    let summary = public_meeting_summary(&row);
    assert_eq!(summary["has_actions"], true);
    assert_eq!(summary["has_decisions"], true);
    assert_eq!(summary["insights_pill"], "Ready");
    assert_eq!(saved_finalization_status(&row).as_deref(), Some("complete"));
    let doc = saved_finalization(&row).unwrap();
    assert_eq!(doc, state.finalization);
    assert_eq!(doc.steps[0].status, "done");
    assert_eq!(doc.steps[1].key, "state_finalize");
    assert_eq!(doc.summary_stats.unwrap().words, 51);
    assert_eq!(
        parse_saved_state(&serde_json::to_string(&state).unwrap()).unwrap(),
        state
    );
}

#[test]
fn historical_interruption_does_not_leave_persisted_work_running_or_grant_consent() {
    let mut doc = fixture();
    doc["finalization"] = json!({"status":"running","can_skip":true,"card_deferred":"yes",
        "steps":[{"id":"consolidation","name":"Insights","status":"running"}]});
    doc["insight_review"]["status"] = json!("running");
    doc["insight_review"]["consent"] = json!("private-reader-consent");
    doc["runtime"] = json!({"host_token":"private-runtime"});
    doc["cards"]["user_notes"][0]["data"]["host_token"] = json!("private-card-token");
    doc["custom_reports"][0]["sources"]["knowledge_folder"] = json!("private-folder");
    doc["custom_reports"][0]["status"] = json!("running");
    let (_, row) = stored(&doc);
    let state = parse_saved_state(&doc.to_string()).unwrap();
    let archived = serde_json::to_string(&state).unwrap();
    assert!(!archived.contains("private-"));
    assert_eq!(state.review.status, "unavailable");
    assert_eq!(state.custom_reports[0].status.as_str(), "failed");
    assert_eq!(state.finalization.status, "failed");
    assert!(!state.finalization.can_skip);
    assert_eq!(state.finalization.steps[0].key, "cleanup_report");
    assert_eq!(state.finalization.steps[0].status, "failed");
    assert_eq!(
        state.finalization.steps[0].detail,
        "Interrupted before this step finished."
    );
    assert_eq!(saved_finalization_status(&row).as_deref(), Some("failed"));
    assert_eq!(
        public_meeting_summary(&row)["insights_pill"],
        "Saved for later"
    );
    doc["status"] = json!("active");
    let live = parse_saved_state(&doc.to_string()).unwrap();
    assert!(live.finalization.can_skip);
    assert_eq!(live.finalization.status, "running");
}

#[test]
fn native_job_embedded_in_an_imported_snapshot_stays_finishable() {
    let mut doc = fixture();
    doc["custom_reports"] = json!([{"id":"new","status":"running","title":"","request":"Ask",
        "created_at":"","updated_at":"","sources":[],"markdown":"","error":null}]);
    let state = parse_saved_state(&doc.to_string()).unwrap();
    assert_eq!(state.custom_reports[0].status.as_str(), "running");
    assert_eq!(state.find_item("d").unwrap().text, "Approved");
}

#[test]
fn legacy_omissions_never_invent_success_and_invalid_native_json_still_fails() {
    for (cloud, expected) in [(true, "unavailable"), (false, "disabled")] {
        let doc = json!({"meeting_id":"legacy","status":"ended","topic":{"current":"Saved"},"cloud_enabled":cloud});
        let (_, row) = stored(&doc);
        assert_eq!(
            parse_saved_state(&doc.to_string())
                .unwrap()
                .finalization
                .status,
            expected
        );
        assert_eq!(saved_finalization_status(&row).as_deref(), Some(expected));
        assert_eq!(saved_finalization(&row).unwrap().status, expected);
    }
    for bad in [
        "{}",
        "broken",
        "null",
        r#"{"topic":{}}"#,
        r#"{"meeting_id":"x","cards":42}"#,
    ] {
        assert!(parse_saved_state(bad).is_err());
    }
    let mut native = MeetingState::new("native", "Native");
    native.finalization.status = "running".into();
    native.status = "ended".into();
    native
        .runtime
        .insert("untouched".into(), json!({"data":42}));
    assert_eq!(
        parse_saved_state(&serde_json::to_string(&native).unwrap()).unwrap(),
        native
    );
}
