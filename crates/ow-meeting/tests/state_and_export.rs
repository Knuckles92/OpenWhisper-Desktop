use std::collections::HashSet;
use std::sync::Arc;

use ow_db::{Database, MeetingsRepository};
use ow_meeting::export::{ExportFormat, export_bulk_zip, export_meeting};
use ow_meeting::state::{
    ActorType, MeetingState, MeetingStateStore, StoredSegment, repair_meeting_state,
};
use serde_json::json;
use tempfile::tempdir;

#[test]
fn state_store_enforces_actor_permissions_dedupe_undo_and_corrections() {
    let db = Database::in_memory().expect("in-memory db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let store = MeetingStateStore::new(
        MeetingState::new("m_test1", "Sync"),
        Some(Arc::clone(&repo)),
    );
    store
        .ensure_persisted(None, Some("parakeet"))
        .expect("persist");

    // Seed two segments
    let segs = store
        .append_segments(vec![
            StoredSegment {
                id: "sg_001".to_owned(),
                seq: 1,
                start_s: 1.0,
                end_s: 3.0,
                text: "We will ship Acme on Friday.".to_owned(),
                channel: "mic".to_owned(),
                speaker_participant_id: None,
                speaker_label: Some("Me".to_owned()),
                speaker_pinned: false,
                speaker_source: "channel".to_owned(),
            },
            StoredSegment {
                id: "sg_002".to_owned(),
                seq: 2,
                start_s: 4.0,
                end_s: 6.0,
                text: "Agreed on timeline.".to_owned(),
                channel: "loopback".to_owned(),
                speaker_participant_id: None,
                speaker_label: Some("Others".to_owned()),
                speaker_pinned: false,
                speaker_source: "channel".to_owned(),
            },
        ])
        .expect("append segments");
    assert_eq!(segs.len(), 2);

    // Guest can add user_notes but NOT decisions or set_title
    let guest_res = store.apply(
        ActorType::Guest,
        Some("g_1"),
        &[
            json!({ "op": "add_item", "card": "user_notes", "text": "Guest note" }),
            json!({ "op": "add_item", "card": "decisions", "text": "Not allowed" }),
            json!({ "op": "set_title", "text": "Hijacked" }),
        ],
    );
    assert!(guest_res[0].ok);
    assert!(!guest_res[1].ok);
    assert_eq!(guest_res[1].reason.as_deref(), Some("guest_forbidden_card"));
    assert!(!guest_res[2].ok);
    assert_eq!(guest_res[2].reason.as_deref(), Some("host_required"));

    // Agent requires evidence, cannot write user_notes, and duplicate items are rejected
    let agent_res = store.apply(
        ActorType::Agent,
        Some("copilot"),
        &[
            json!({ "op": "add_item", "card": "decisions", "text": "Ship Friday" }),
            json!({ "op": "add_item", "card": "decisions", "text": "Ship Friday", "evidence": ["sg_001"] }),
            json!({ "op": "add_item", "card": "decisions", "text": "  ship   friday ", "evidence": ["sg_001"] }),
            json!({ "op": "add_item", "card": "user_notes", "text": "Forbidden", "evidence": ["sg_001"] }),
            json!({ "op": "add_item", "card": "timeline", "text": "Kickoff", "evidence": ["sg_001"], "data": { "start_s": 1.0 } }),
        ],
    );
    assert!(!agent_res[0].ok);
    assert_eq!(agent_res[0].reason.as_deref(), Some("missing_evidence"));
    assert!(agent_res[1].ok);
    assert!(!agent_res[2].ok);
    assert_eq!(agent_res[2].reason.as_deref(), Some("duplicate_item"));
    assert!(!agent_res[3].ok);
    assert_eq!(
        agent_res[3].reason.as_deref(),
        Some("agent_cannot_write_user_notes")
    );
    assert!(agent_res[4].ok);

    // Host pins the decision; agent can no longer mutate or remove it
    let decision_id = store.snapshot().cards["decisions"][0].id.clone();
    let pin_res = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({ "op": "pin_item", "id": decision_id, "pinned": true })],
    );
    assert!(pin_res[0].ok);

    let agent_edit = store.apply(
        ActorType::Agent,
        Some("copilot"),
        &[json!({ "op": "update_item", "id": decision_id, "text": "Changed", "evidence": ["sg_001"] })],
    );
    assert!(!agent_edit[0].ok);
    assert_eq!(
        agent_edit[0].reason.as_deref(),
        Some("item_locked_by_human")
    );

    // Host sets title and then undoes it
    let seq_before = store.snapshot().seq;
    let rename = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({ "op": "set_title", "text": "Updated Title" })],
    );
    assert!(rename[0].ok);
    assert_eq!(store.snapshot().title, "Updated Title");
    let rename_seq = store.snapshot().seq;
    assert_eq!(rename_seq, seq_before + 1);

    let undo = store.undo(rename_seq, Some("host"));
    assert!(undo.ok);
    assert_eq!(store.snapshot().title, "Sync");

    // Reversible one-occurrence segment correction
    let rev = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({ "op": "revise_segment_text", "segment_id": "sg_001", "text": "We will ship Acme Labs on Friday." })],
    );
    assert!(rev[0].ok);
    assert_eq!(
        store.get_segment("sg_001").unwrap().text,
        "We will ship Acme Labs on Friday."
    );
    let corr_id = store.snapshot().scoped_corrections[0].id.clone();
    let revert = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({ "op": "revert_scoped_correction", "id": corr_id })],
    );
    assert!(revert[0].ok);
    assert_eq!(
        store.get_segment("sg_001").unwrap().text,
        "We will ship Acme on Friday."
    );

    // Meeting-wide term correction rule applies automatically to newly appended segments
    let rule = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({ "op": "add_term_correction", "heard": "Acme", "replacement": "Acme Labs" })],
    );
    assert!(rule[0].ok);
    let appended = store
        .append_segments(vec![StoredSegment {
            id: "sg_003".to_owned(),
            seq: 3,
            start_s: 7.0,
            end_s: 9.0,
            text: "Acme is ready.".to_owned(),
            channel: "mic".to_owned(),
            speaker_participant_id: None,
            speaker_label: Some("Me".to_owned()),
            speaker_pinned: false,
            speaker_source: "channel".to_owned(),
        }])
        .expect("append with term rule");
    assert_eq!(appended[0].text, "Acme Labs is ready.");

    // Round-trip reopen from ow-db
    let reopened = MeetingStateStore::open_from_db(repo, "m_test1").expect("reopen from db");
    assert_eq!(reopened.snapshot().cards["decisions"].len(), 1);
    assert_eq!(reopened.segments().len(), 3);
}

#[test]
fn deterministic_repair_and_exporters_work() {
    let mut state = MeetingState::new("m_exp", "Quarterly Planning");
    state.topic = "Roadmap".to_owned();
    state.rolling_summary = "Aligned on Q3 milestones.".to_owned();
    let segs = vec![StoredSegment {
        id: "sg_1".to_owned(),
        seq: 1,
        start_s: 12.0,
        end_s: 18.0,
        text: "Let's finalize the Q3 release date.".to_owned(),
        channel: "mic".to_owned(),
        speaker_participant_id: Some("p_me".to_owned()),
        speaker_label: Some("Me".to_owned()),
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    }];

    // Inject duplicate + dangling evidence and repair it
    let mut dummy_segs = segs.clone();
    ow_meeting::state::apply_single_op(
        &mut state,
        &mut dummy_segs,
        ActorType::Host,
        Some("host"),
        &json!({ "op": "add_item", "card": "decisions", "text": "Release in July", "evidence": ["sg_1", "sg_missing"] }),
    );
    let mut known = HashSet::new();
    known.insert("sg_1".to_owned());
    let repairs = repair_meeting_state(&mut state, &known);
    assert_eq!(repairs, 1);
    assert_eq!(state.cards["decisions"][0].evidence, vec!["sg_1"]);

    let md = export_meeting(ExportFormat::Markdown, &state, &segs).expect("md");
    assert!(md.contains("# Quarterly Planning"));
    assert!(md.contains("Release in July"));
    assert!(md.contains("[00:12] **Me:** Let's finalize the Q3 release date."));

    let txt = export_meeting(ExportFormat::Txt, &state, &segs).expect("txt");
    assert!(txt.contains("Quarterly Planning"));
    assert!(txt.contains("[00:12] Me: Let's finalize the Q3 release date."));

    let json_str = export_meeting(ExportFormat::Json, &state, &segs).expect("json");
    let parsed: serde_json::Value = serde_json::from_str(&json_str).expect("parse json");
    assert_eq!(parsed["meeting_id"], "m_exp");
    assert_eq!(parsed["segments"].as_array().unwrap().len(), 1);

    let tmp = tempdir().expect("tmp");
    let zip_path = tmp.path().join("bulk.zip");
    let count =
        export_bulk_zip(&[(state, segs)], ExportFormat::Markdown, &zip_path).expect("bulk zip");
    assert_eq!(count, 1);
    assert!(zip_path.is_file());
}

#[test]
fn polish_blocks_covers_large_transcripts_and_oversized_segments_with_overlap() {
    let mut segs = Vec::new();
    for i in 0..170 {
        let text = if i == 90 {
            "x".repeat(9_500) // single oversized segment stays intact!
        } else {
            format!("Segment {i} discussing milestones.")
        };
        segs.push(StoredSegment {
            id: format!("sg_{i:03}"),
            seq: (i + 1) as i64,
            start_s: i as f64,
            end_s: (i + 1) as f64,
            text,
            channel: "mic".to_owned(),
            speaker_participant_id: None,
            speaker_label: Some("Me".to_owned()),
            speaker_pinned: false,
            speaker_source: "channel".to_owned(),
        });
    }
    let blocks = ow_meeting::finalization::polish_blocks(&segs);
    assert!(blocks.len() >= 3);
    assert_eq!(blocks.first().unwrap().first().unwrap().id, "sg_000");
    assert_eq!(blocks.last().unwrap().last().unwrap().id, "sg_169");
    // Verify oversized segment sg_090 stayed intact in its own block
    assert!(
        blocks
            .iter()
            .any(|b| b.iter().any(|s| s.id == "sg_090" && s.text.len() == 9_500))
    );
}

#[test]
fn archive_includes_only_selected_finished_local_meetings() {
    use ow_meeting::export::export_saved_archive;
    use std::io::Read;
    let dir = tempdir().unwrap();
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    for (id, status) in [
        ("one", "ended"),
        ("two", "failed"),
        ("live", "active"),
        ("other", "ended"),
    ] {
        repo.create(ow_db::NewMeeting {
            id: Some(id.into()),
            title: "Review".into(),
            status: Some(status.into()),
            metadata_json: (id == "other").then(|| json!({"origin_device_id":"phone"}).to_string()),
            ..Default::default()
        })
        .unwrap();
        repo.add_segment(ow_db::NewMeetingSegment {
            meeting_id: id.into(),
            text: format!("Transcript for {id}"),
            seq: 1,
            end_ms: 1000,
            ..Default::default()
        })
        .unwrap();
    }
    for invalid in ["live", "other", "one", "missing"] {
        assert!(
            export_saved_archive(
                &repo,
                &["one".into(), invalid.into()],
                ExportFormat::Markdown,
                dir.path()
            )
            .is_err()
        );
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    for format in [
        ExportFormat::Markdown,
        ExportFormat::Txt,
        ExportFormat::Json,
    ] {
        let path =
            export_saved_archive(&repo, &["two".into(), "one".into()], format, dir.path()).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(zip.len(), 2);
        for (idx, id) in ["two", "one"].iter().enumerate() {
            let mut entry = zip.by_index(idx).unwrap();
            assert!(entry.name().ends_with(format.extension()));
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            assert!(text.contains(&format!("Transcript for {id}")), "{text}");
        }
    }
}
