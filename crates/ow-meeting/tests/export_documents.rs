//! Counterparts to Python tests/test_meeting_export_features.py.
use std::sync::Arc;

use ow_db::{Database, MeetingsRepository};
use ow_meeting::export::{
    export_json_from_store, export_markdown, export_markdown_with_options, export_txt,
    resolve_title,
};
use ow_meeting::state::{ActorType, MeetingState, MeetingStateStore, StoredSegment};
use serde_json::{Value, json};

fn segment() -> StoredSegment {
    serde_json::from_value(json!({
        "id":"sg_1", "seq":1, "start_s":4.9, "end_s":12.2, "text":"Myra will send it.",
        "channel":"mic", "speaker_participant_id":"p_me"
    }))
    .unwrap()
}

fn sample() -> MeetingState {
    serde_json::from_value(json!({
        "meeting_id":"m_test", "title":"Meeting", "topic":"Roadmap",
        "meeting_brief":"Keep this brief.", "started_at":"2026-09-19T09:00:00",
        "participants":[
            {"id":"p_sam","kind":"others_cluster","display_name":"Sam"},
            {"id":"p_me","kind":"me","display_name":"Alex"}
        ],
        "highlights":[
            {"id":"p1","kind":"number","text":"Budget is 5000","start_s":90.0,"segment_id":"sg_1","confidence":0.95,"created_at":""},
            {"id":"p2","kind":"decision","text":"Choose June","start_s":5.0,"segment_id":"sg_1","confidence":0.93,"created_at":""}
        ],
        "cards":{
            "live_notes":[
                {"id":"a","card":"live_notes","text":"Keep the budget","data":{"heading":"Budget","start_s":90},"author_type":"system","author_id":"voice_command","created_at":"","updated_at":""},
                {"id":"b","card":"live_notes","text":"Opening note","data":{"start_s":5},"created_at":"","updated_at":""},
                {"id":"c","card":"live_notes","text":"Removed note","status":"removed","created_at":"","updated_at":""}
            ],
            "action_items":[
                {"id":"rfc","card":"action_items","text":"Draft RFC","data":{"deadline":"Friday","due_date":"Thursday","owner_participant_id":"p_me"},"created_at":"","updated_at":"","evidence":["sg_1"]},
                {"id":"review","card":"action_items","text":"Review RFC","data":{"due_date":"Monday","owner_participant_id":"p_sam"},"created_at":"","updated_at":""},
                {"id":"publish","card":"action_items","text":"Publish","created_at":"","updated_at":""}
            ],
            "key_points":[{"id":"key","card":"key_points","text":"Beta soon","evidence":["missing","sg_1"],"created_at":"","updated_at":""}],
            "risks":[{"id":"risk","card":"risks","text":"Delays","data":{"severity":"high"},"created_at":"","updated_at":""}]
        },
        "review":{"status":"done","message":"","items":[
            {"id":"fix","item_id":"rfc","status":"resolved","prompt":"When?","note":"Due Friday.","score":0.1},
            {"id":"old","item_id":"review","status":"skipped","prompt":"Why?","note":"Old answer.","score":0.1}
        ]},
        "citation_checks":{
            "rfc":{"item_id":"rfc","score":0.7,"supported":true,"checked_at":""},
            "key":{"item_id":"key","score":0.2,"supported":false,"invalidated":true,"checked_at":""}
        },
        "questions":[
            {"id":"ask","text":"Firm?","status":"open","suggested_answer":"Yes","confidence":0.6,"created_at":""},
            {"id":"q","text":"Who?","status":"resolved","answer_text":"Sam","resolved_by":"p_sam","created_at":""}
        ],
        "custom_reports":[{"id":"r1","title":"Plan","status":"ready","request":"What changed?",
            "markdown":"# Plan\n\n## Next step\nPrepare launch","created_at":"","updated_at":""}]
    })).unwrap()
}

#[test]
fn markdown_includes_current_advisories_owners_and_timestamps_and_respects_filters() {
    let state = sample();
    let segments = [segment()];
    let md = export_markdown(&state, &segments);
    for expected in [
        "Participants: Alex, Sam",
        "Duration 00:00:12",
        "## User Clarifications",
        "Due Friday.",
        "[00:05] **Decision:** Choose June",
        "[01:30] **Number:** Budget is 5000",
        "**01:30 Budget** — Spoken note: Keep the budget",
        "User clarified: Draft RFC",
        "Advisory: Citation supports claim",
        "**Mine**",
        "Due: Friday",
        "**Others**",
        "Review RFC — Due: Monday — Sam",
        "**Unassigned**",
        "[00:04] Beta soon",
        "**[high]** Delays",
        "Suggested answer (60% confidence): Yes",
        "answered by Sam",
        "> Requested: What changed?",
        "##### Next step",
    ] {
        assert!(md.contains(expected), "{expected:?} missing from {md}");
    }
    assert!(md.find("Choose June").unwrap() < md.find("Budget is 5000").unwrap());
    assert!(md.find("Opening note").unwrap() < md.find("Keep the budget").unwrap());
    assert_eq!(md.matches("# Plan").count(), 1);
    for rejected in ["Old answer.", "Thursday", "Removed note", "Check citation"] {
        assert!(!md.contains(rejected));
    }
    let filtered = export_markdown_with_options(&state, &segments, true, false);
    assert!(filtered.contains("Myra will send it.") && filtered.contains("Keep this brief."));
    for private in [
        "Roadmap",
        "Clarifications",
        "Advisory",
        "Budget",
        "RFC",
        "Who?",
        "Plan",
    ] {
        assert!(!filtered.contains(private));
    }
    let notes = export_markdown_with_options(&state, &segments, false, true);
    assert!(!notes.contains("Myra will send it."));
    assert!(notes.contains("[00:04] Beta soon"));
}

#[test]
fn topic_trail_and_imported_citation_verdicts_follow_the_current_claim_only() {
    let mut state = sample();
    state.runtime.insert(
        "topic_history".into(),
        json!([
            {"text":"Kickoff", "ts":"2026-09-19T09:00:00"},
            {"text":"Roadmap", "ts":"2026-09-19T09:12:00"}
        ]),
    );
    let card = &mut state.cards.get_mut("risks").unwrap()[0];
    card.revision = 3;
    card.data["review"] = json!({"state":"unsupported"});
    for (status, label) in [
        ("supported", "Citation supports claim"),
        ("contradicted", "Citation conflicts with claim"),
        ("unsupported", "Check citation"),
        ("missing", "Missing citation"),
        ("uncertain", "Citation uncertain"),
        ("unavailable", "Citation check unavailable"),
        ("stale", "Citation needs recheck"),
    ] {
        for revision in [2, 3] {
            state.cards.get_mut("risks").unwrap()[0].data["citation_check"] =
                json!({"revision":revision,"status":status});
            let md = export_markdown(&state, &[]);
            assert!(md.contains("Kickoff (09:00)"));
            assert_eq!(md.matches("Roadmap").count(), 1);
            assert_eq!(
                md.contains(&format!("Needs verification: Delays _(Advisory: {label})_")),
                revision == 3
            );
        }
    }
}

#[test]
fn text_header_uses_local_time_and_current_names_and_preserves_long_clock_offsets() {
    let mut state = sample();
    state.title.clear();
    assert_eq!(resolve_title(&state), "Meeting 2026-09-19");
    let header = "Meeting 2026-09-19\n2026-09-19 09:00\nParticipants: Alex, Sam\n\n";
    assert_eq!(
        export_txt(&state, &[]),
        format!("{header}(no transcript)\n")
    );
    let mut seg = segment();
    assert_eq!(
        export_txt(&state, &[seg.clone()]),
        format!("{header}[00:00:04] Alex: Myra will send it.\n")
    );
    seg.start_s = 360005.7;
    assert!(export_txt(&state, &[seg]).contains("[100:00:05]"));
    let end = "2026-09-19T09:30:00"
        .parse::<chrono::NaiveDateTime>()
        .unwrap()
        .and_local_timezone(chrono::Local)
        .earliest()
        .unwrap()
        .to_utc();
    state.ended_at = Some(end.to_rfc3339());
    assert!(export_markdown(&state, &[]).contains("Duration 00:30:00"));
}

#[test]
fn corrected_json_preserves_original_words_and_only_shareable_row_fields() {
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let store = MeetingStateStore::new(MeetingState::new("m_test", "Meeting"), Some(repo.clone()));
    store
        .ensure_persisted(Some("private spool"), Some("small"))
        .unwrap();
    store.append_segments(vec![segment()]).unwrap();
    let results = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({"op":"add_term_correction", "heard":"Myra", "replacement":"Maya"})],
    );
    assert!(results[0].ok);
    let mut row = repo.get("m_test").unwrap().unwrap();
    row.metadata_json = Some(r#"{"host_token":"secret","agent_note":"private annotation"}"#.into());
    row.agent_model = Some("qwen".into());
    row.agent_provider = Some("ollama".into());
    let doc = export_json_from_store(&store, &store.snapshot(), &row).unwrap();
    let data: Value = serde_json::from_str(&doc).unwrap();
    assert_eq!(data["format_version"], 1);
    assert_eq!(data["meeting"]["state_seq"], data["state"]["seq"]);
    assert_eq!(data["meeting"]["agent_model"], "qwen");
    assert_eq!(data["meeting"]["agent_provider"], "ollama");
    assert_eq!(data["meeting"]["asr_model"], "small");
    assert_eq!(data["segments"][0]["text"], "Maya will send it.");
    assert_eq!(data["segments"][0]["original_text"], "Myra will send it.");
    for private in ["private", "host_token", "secret", "state_json"] {
        assert!(!doc.contains(private));
    }
}
