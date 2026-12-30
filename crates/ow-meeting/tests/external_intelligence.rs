use ow_meeting::agent::external::{ContextQuery, apply_external_ops, intelligence_context};
use ow_meeting::state::{ActorType, MeetingState, MeetingStateStore, StoredSegment};
use serde_json::{Value, json};

fn segment(id: &str, start_s: f64) -> StoredSegment {
    StoredSegment {
        id: id.to_owned(),
        seq: 0,
        start_s,
        end_s: start_s + 1.0,
        text: "Next steps".into(),
        channel: "mic".into(),
        speaker_participant_id: None,
        speaker_label: None,
        speaker_pinned: false,
        speaker_source: String::new(),
    }
}

#[test]
fn dashboard_corrections_project_once_across_pages_reopening_and_export() {
    use ow_meeting::state::segment_fingerprint;
    let db = ow_db::Database::in_memory().unwrap();
    let repo = std::sync::Arc::new(ow_db::MeetingsRepository::new(db.clone()));
    let store = MeetingStateStore::new(MeetingState::new("m", "Planning"), Some(repo.clone()));
    store.ensure_persisted(None, None).unwrap();
    let raw = "👋 Bo met Bo today";
    let line = |id| StoredSegment {
        text: raw.into(),
        ..segment(id, 1.)
    };
    store.append_segments(vec![line("early")]).unwrap();
    let apply = |op: Value| store.apply(ActorType::Host, None, &[op]).remove(0);
    let term = apply(
        json!({"op":"add_item","card":"user_notes","text":"Use full name",
        "data":{"kind":"term_correction","selected_text":"Bo","replacement":"Bo Jones"}}),
    );
    assert!(term.ok);
    let base = "👋 Bo Jones met Bo Jones today";
    assert_eq!(store.get_segment("early").unwrap().text, base);
    assert_eq!(
        store.append_segments(vec![line("late")]).unwrap()[0].text,
        base
    );
    let once = |label, displayed, offset, replacement| {
        json!({
            "op":"add_item","card":"user_notes","text":label,"evidence":["early"],
            "data":{"kind":"occurrence_correction","selected_text":"Bo Jones","replacement":replacement,
                "display_start":offset,"display_fingerprint":segment_fingerprint(displayed)}
        })
    };
    let first = apply(once("First person", base, 3, "Suri"));
    assert!(first.ok);
    let polishing = store
        .apply(
            ActorType::Agent,
            Some("polish"),
            &[
                json!({"op":"revise_segment_text", "segment_id":"early", "evidence":["early"],
            "text":"Suri met Bo Jones today."}),
            ],
        )
        .remove(0);
    assert_eq!(polishing.reason.as_deref(), Some("human_scoped_correction"));
    assert_eq!(polishing.target_id.as_deref(), Some("early"));
    assert!(!apply(once("Stale selection", base, 16, "Leo")).ok);
    let changed = "👋 Suri met Bo Jones today";
    let second = apply(once("Second person", changed, 12, "Elijah"));
    assert!(second.ok, "{second:?}");
    let edited = "👋 Suri met Elijah today";
    let polish = ow_meeting::agent::build_polish_prompt(&store.snapshot(), &store.segments());
    assert!(polish.contains("only to its cited passage"));
    assert!(polish.contains(r#""evidence":["early"]"#));
    assert!(polish.contains(r#""replacement":"Elijah""#));
    assert_eq!(repo.list_segments("m").unwrap()[0].text, raw);
    assert_eq!(
        repo.saved_segment("m", "early").unwrap().unwrap().0.text,
        edited
    );
    assert_eq!(
        repo.transcript_page("m", None, 1).unwrap()[0].0.text,
        edited
    );
    assert_eq!(repo.displayed_segments("m").unwrap()[1].text, base);
    let opened = MeetingStateStore::open_from_db(repo.clone(), "m").unwrap();
    assert_eq!(opened.segments()[0].text, edited);
    let out = ow_meeting::export::export_meeting(
        ow_meeting::export::ExportFormat::Markdown,
        &opened.snapshot(),
        &opened.segments(),
    )
    .unwrap();
    assert!(out.contains(edited));
    let hits = ow_db::agent_search::search_records(
        &db,
        ow_db::agent_search::AgentSearch {
            text: "Elijah",
            kind: "meeting",
            origin: ow_db::OriginFilter::LocalOnly,
            from: None,
            to: None,
            limit: 5,
            offset: 0,
        },
    )
    .unwrap();
    assert!(
        hits.iter().any(|v| v.to_string().contains("Elijah")),
        "{hits:?}"
    );
    let removed = apply(json!({"op":"remove_item","id":term.target_id}));
    assert_eq!(store.segments()[0].text, raw);
    assert!(store.undo(removed.seq.unwrap(), None).ok);
    assert_eq!(store.segments()[0].text, edited);
    assert!(store.undo(second.seq.unwrap(), None).ok);
    assert_eq!(store.segments()[0].text, changed);
    let checkpoint = ow_meeting::agent::build_checkpoint_prompt(&store.snapshot(), &[], None);
    assert!(!checkpoint.contains("Elijah"));
    assert!(checkpoint.contains(r#""replacement":"Suri""#));
    assert!(store.undo(first.seq.unwrap(), None).ok);
    assert_eq!(store.segments()[0].text, base);
    assert!(store.undo(term.seq.unwrap(), None).ok);
    assert!(
        repo.displayed_segments("m")
            .unwrap()
            .iter()
            .all(|s| s.text == raw)
    );
}

#[test]
fn pages_use_capture_order_and_carry_context_across_a_cursor_reset() {
    let state = MeetingState::new("m1", "Sync");
    let segments = vec![
        segment("sg_c", 4.0),
        segment("sg_b", 3.0),
        segment("sg_a", 3.0),
    ];
    let page = |since, after| {
        intelligence_context(
            &state,
            segments.clone(),
            ContextQuery {
                since_segment_id: since,
                after_start_s: after,
                limit: 1,
                recent: 1,
                elapsed_s: 4.21,
            },
            Value::Null,
        )
    };
    let start = page("", None);
    assert_eq!(start["transcript"]["last_segment_id"], "sg_a");
    assert_eq!(start["transcript"]["has_more"], true);
    let next = page("sg_a", None);
    assert_eq!(next["transcript"]["recent_context"][0]["id"], "sg_a");
    assert_eq!(next["transcript"]["new_segments"][0]["id"], "sg_b");
    assert_eq!(next["elapsed_s"], 4.2);
    let reset = page("missing", Some(9.0));
    assert_eq!(reset["transcript"]["cursor_reset"], true);
    assert_eq!(reset["transcript"]["last_segment_id"], "sg_a");
    assert_eq!(page("", Some(3.0))["transcript"]["last_segment_id"], "sg_c");
    assert_eq!(page("sg_c", None)["transcript"]["last_segment_id"], "sg_c");
}

#[test]
fn polish_cannot_add_cards_and_removed_cards_do_not_inflate_the_saved_totals() {
    let store = MeetingStateStore::new(MeetingState::new("m1", "Sync"), None);
    store
        .append_segments(vec![segment("sg_abcdefghij", 1.2346)])
        .unwrap();
    let add = json!({"op":"add_item","card":"decisions","text":"Next steps","evidence":["sg_abcdefghij"]});
    let denied =
        apply_external_ops(&store, "assistant", "polish", std::slice::from_ref(&add)).unwrap();
    assert_eq!(denied[0].reason.as_deref(), Some("polish_only"));
    let added = apply_external_ops(&store, "assistant", "cards", &[add]).unwrap();
    assert!(added[0].ok);
    assert_eq!(store.summary_stats().decisions, 1);
    let id = &added[0].effect.as_ref().unwrap()["item"]["id"];
    let remove = json!({"op":"remove_item", "id":id, "base_revision":1});
    assert!(store.apply(ActorType::Host, None, &[remove])[0].ok);
    assert_eq!(store.summary_stats().decisions, 0);
    let timeline =
        json!({"op":"add_item","card":"timeline","text":"Next","evidence":["sg_abcdefgh"]});
    let added = apply_external_ops(&store, "assistant", "cards", &[timeline]).unwrap();
    assert!(added[0].ok);
    assert_eq!(store.snapshot().cards["timeline"][0].data["start_s"], 1.235);
}

#[test]
fn stale_agents_receive_the_current_revision_and_cannot_overwrite_host_edits() {
    let store = MeetingStateStore::new(MeetingState::new("m1", "Sync"), None);
    store.append_segments(vec![segment("sg_one", 0.0)]).unwrap();
    let run = |ops: &[Value]| apply_external_ops(&store, "My agent", "cards", ops).unwrap();
    let add = |card, text| json!({"op":"add_item","card":card,"text":text,"evidence":["sg_one"]});
    let created = run(&[
        add("decisions", "Budget approved"),
        add("key_points", "Budget approved"),
        add("key_points", "Budget approved for the marketing campaign"),
        add("live_notes", "Budget approved"),
    ]);
    assert_eq!(created[0].seq, Some(1));
    assert_eq!(created[1].reason.as_deref(), Some("duplicate_item"));
    assert!(created[2].ok && created[3].ok);
    let id = created[0].target_id.as_ref().unwrap();
    let stale = run(&[
        json!({"op":"update_item","id":id,"base_revision":99,"set":{"text":"Old version"}}),
        json!({"op":"remove_item","id":id}),
    ]);
    for r in stale {
        assert_eq!(r.reason.as_deref(), Some("revision_mismatch"));
        assert_eq!(r.current_revision, Some(1));
        assert_eq!(r.target_id.as_ref(), Some(id));
        assert!(r.seq.is_none());
    }
    let edit =
        json!({"op":"update_item","id":id,"base_revision":1,"set":{"text":"Budget pending"}});
    assert!(store.apply(ActorType::Host, None, &[edit])[0].ok);
    let locked = run(&[
        json!({"op":"update_item","id":id,"base_revision":2,"set":{"text":"Changed again"}}),
        json!({"op":"remove_item","id":id,"base_revision":2}),
    ]);
    for r in locked {
        assert_eq!(r.reason.as_deref(), Some("human_edited"));
        assert_eq!(r.target_id.as_ref(), Some(id));
    }
    assert_eq!(
        store.snapshot().find_item(id).unwrap().text,
        "Budget pending"
    );
}

#[test]
fn removed_or_undone_notes_disappear_from_search_and_undo_restores_the_index() {
    let repo = std::sync::Arc::new(ow_db::MeetingsRepository::new(
        ow_db::Database::in_memory().unwrap(),
    ));
    let store = MeetingStateStore::new(MeetingState::new("m1", "Sync"), Some(repo.clone()));
    store.ensure_persisted(None, None).unwrap();
    let found = || {
        !repo
            .search_notes("candelabra", &Default::default())
            .unwrap()
            .is_empty()
    };
    let note = json!({"op":"add_item","card":"user_notes","text":"Order the candelabra"});
    let added = store.apply(ActorType::Host, None, &[note]).remove(0);
    assert!(found());
    let remove = json!({"op":"remove_item","id":added.target_id});
    let deleted = store.apply(ActorType::Host, None, &[remove]).remove(0);
    assert!(!found());
    assert!(store.undo(deleted.seq.unwrap(), None).ok);
    assert!(found());
    assert!(store.undo(added.seq.unwrap(), None).ok);
    assert!(!found());
}

#[test]
fn question_capacity_counts_only_open_questions_and_confidence_controls_resolution() {
    let store = MeetingStateStore::new(MeetingState::new("m1", "Sync"), None);
    store.append_segments(vec![segment("sg_one", 0.0)]).unwrap();
    let ask =
        |n| json!({"op":"ask_question", "text":format!("Who owns {n}?"), "evidence":["sg_one"]});
    let questions: Vec<_> = (1..=8).map(ask).collect();
    let results = apply_external_ops(&store, "assistant", "cards", &questions).unwrap();
    assert_eq!(results.iter().filter(|r| r.ok).count(), 7);
    assert_eq!(results[7].reason.as_deref(), Some("question_limit"));
    let id = store.snapshot().questions[0].id.clone();
    for (confidence, ok, status) in [
        (0.39, false, "open"),
        (0.4, true, "open"),
        (0.799, true, "open"),
        (0.8, true, "resolved"),
    ] {
        let resolve = json!({"op":"resolve_question", "question_id":id, "answer_text":"Alex",
            "confidence":confidence,"evidence":["sg_one"]});
        let reply = apply_external_ops(&store, "assistant", "cards", &[resolve]).unwrap();
        assert_eq!(reply[0].ok, ok);
        assert_eq!(store.snapshot().questions[0].status.as_str(), status);
    }
    assert!(apply_external_ops(&store, "assistant", "cards", &[ask(8)]).unwrap()[0].ok);
    assert!(store.apply(ActorType::Host, None, &[ask(9)])[0].ok);
    assert_eq!(store.summary_stats().questions, 9);
    assert_eq!(store.summary_stats().open_questions, 8);
}
