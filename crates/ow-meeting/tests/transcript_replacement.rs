//! End, retry and recovery share this draft-to-final transcript commit.
use ow_db::{Database, MeetingsRepository};
use ow_meeting::state::{ActorType, MeetingState, MeetingStateStore, StoredSegment};
use serde_json::json;
use std::sync::Arc;

fn line(id: &str, start_s: f64, end_s: f64) -> StoredSegment {
    StoredSegment {
        id: id.into(),
        seq: 0,
        channel: "loopback".into(),
        start_s,
        end_s,
        text: format!("Words at {start_s}"),
        speaker_participant_id: None,
        speaker_label: None,
        speaker_pinned: false,
        speaker_source: "channel".into(),
    }
}

fn fixture() -> (Arc<MeetingsRepository>, MeetingStateStore) {
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let store = MeetingStateStore::new(MeetingState::new("m", "Review"), Some(repo.clone()));
    store.ensure_persisted(None, None).unwrap();
    store
        .append_segments(vec![
            line("sg_a", 0., 4.),
            line("sg_b", 6., 7.),
            line("sg_c", 9., 10.),
        ])
        .unwrap();
    let ops = [
        json!({"op":"upsert_participant","id":"p_a","display_name":"Amal","kind":"others_cluster"}),
        json!({"op":"reassign_segment_speaker","segment_id":"sg_a","participant_id":"p_a"}),
        json!({"op":"reassign_segment_speaker","segment_id":"sg_b","participant_id":"p_a"}),
        json!({"op":"set_rolling_summary","text":"Project review","evidence":["sg_a","sg_b","sg_c","sg_a"]}),
    ];
    let results = store.apply(ActorType::Host, None, &ops);
    assert!(results.iter().all(|r| r.ok), "{results:?}");
    (repo, store)
}

#[test]
fn strongest_match_gets_the_pin_once_and_unmatched_pins_survive_reopen() {
    let (repo, store) = fixture();
    let mut other_channel = line("sg_mic", 6., 7.);
    other_channel.channel = "mic".into();
    let mut inferred = line("sg_best", 1., 4.);
    inferred.speaker_participant_id = Some("spk_3".into());
    inferred.speaker_source = "diarizer".into();
    let final_rows = store
        .replace_segments(vec![line("sg_first", 0., 1.), inferred, other_channel])
        .unwrap();
    assert_eq!(final_rows.len(), 4);
    assert!(!final_rows[0].speaker_pinned);
    assert_eq!(final_rows[1].speaker_label.as_deref(), Some("Amal"));
    assert_eq!(final_rows[2].id, "sg_mic");
    assert!(!final_rows[2].speaker_pinned);
    assert_eq!(final_rows[3].id, "sg_b");
    assert!(final_rows[3].speaker_pinned);
    // Exercise cached JSON persistence after replacement.
    store.update_runtime(|s| {
        s.runtime.insert("finished".into(), json!(true));
    });
    let saved = MeetingStateStore::open_from_db(repo.clone(), "m").unwrap();
    assert_eq!(saved.segments(), final_rows);
    assert_eq!(
        saved.snapshot().rolling_summary_evidence,
        ["sg_best", "sg_b"]
    );
    assert_eq!(repo.list_speakers("m").unwrap().len(), 1);
}

#[test]
fn failed_replacement_cannot_overwrite_a_concurrent_pin_or_create_phantom_participants() {
    let (repo, store) = fixture();
    let stale = MeetingStateStore::open_from_db(repo.clone(), "m").unwrap();
    assert!(
        store.apply(
            ActorType::Host,
            None,
            &[json!({"op":"reassign_segment_speaker","segment_id":"sg_c","participant_id":"p_a"})]
        )[0]
        .ok
    );
    let before = repo.get("m").unwrap().unwrap().state_json;
    let mut inferred = line("sg_new", 12., 14.);
    inferred.speaker_participant_id = Some("spk_2".into());
    inferred.speaker_source = "diarizer".into();
    let original = stale.segments();
    assert!(stale.replace_segments(vec![inferred]).is_err());
    assert_eq!(stale.segments(), original);
    assert_eq!(repo.get("m").unwrap().unwrap().state_json, before);
    assert_eq!(repo.list_speakers("m").unwrap().len(), 1);
    assert!(repo.list_segments("m").unwrap()[2].speaker_pinned);
}

#[test]
fn cards_questions_highlights_and_summary_follow_replaced_rows_and_survive_cache_writes() {
    let (repo, store) = fixture();
    store.update_runtime(|state| {
        for (key,id,status,author,pinned,ev) in [
            ("decisions","kept","proposed","agent",false,"sg_a"),
            ("risks","stale","proposed","agent",false,"sg_c"),
            ("key_points","pinned","proposed","agent",true,"sg_c"),
            ("decisions","edited","edited","user",false,"sg_c"),
            ("action_items","voice","proposed","system",false,"sg_c"),
            ("live_notes","live","proposed","agent",false,"sg_c"),
            ("user_notes","mine","proposed","user",false,"sg_c"),
        ] {
            state.cards.get_mut(key).unwrap().push(serde_json::from_value(json!({
                "id":id, "card":key,"text":id,"status":status,"author_type":author,
                "author_id": if author=="system" {"voice_command"} else {"test"},
                "pinned":pinned, "evidence":[ev,ev,"bad"],"created_at":"now","updated_at":"now"
            })).unwrap());
        }
        state.questions.push(serde_json::from_value(json!({
            "id":"q","text":"When?","status":"open","evidence":["sg_b","sg_a","sg_c"],"created_at":"now"
        })).unwrap());
        for id in ["sg_a","sg_c"] {
            state.highlights.push(serde_json::from_value(json!({
                "id":id,"kind":"decision","text":"Next meeting","segment_id":id,"start_s":0.0,"confidence":0.9,"created_at":"now"
            })).unwrap());
        }
        state.citation_checks.insert("kept".into(),serde_json::from_value(json!({
            "item_id":"kept","supported":true,"score":1.0,"checked_at":"now"
        })).unwrap());
    });
    // Exactly 25% overlap is sufficient.
    store
        .replace_segments(vec![line("sg_new", 0., 1.)])
        .unwrap();
    store.update_runtime(|state| state.topic = "Another tick".into());
    let saved = MeetingStateStore::open_from_db(repo.clone(), "m")
        .unwrap()
        .snapshot();
    assert_eq!(saved.cards["decisions"][0].evidence, ["sg_new"]);
    assert_eq!(saved.cards["risks"][0].status.as_str(), "removed");
    assert_eq!(saved.cards["decisions"][1].status.as_str(), "edited");
    for key in ["live_notes", "user_notes", "action_items", "key_points"] {
        assert_eq!(saved.cards[key][0].status.as_str(), "proposed");
        assert!(saved.cards[key][0].evidence.is_empty());
    }
    assert_eq!(saved.questions[0].evidence, ["sg_b", "sg_new"]);
    assert_eq!(saved.highlights.len(), 1);
    assert_eq!(saved.highlights[0].segment_id, "sg_new");
    assert!(saved.citation_checks.is_empty());
    let cards = repo.list_cards("m").unwrap();
    let card = cards.iter().find(|c| c.id == "kept").unwrap();
    assert_eq!(card.evidence_json, r#"["sg_new"]"#);
    assert_eq!(
        cards.iter().find(|c| c.id == "stale").unwrap().status,
        "removed"
    );
}

#[test]
fn a_desktop_rename_survives_the_next_local_pass() {
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let store = MeetingStateStore::new(MeetingState::new("m", "Review"), Some(repo.clone()));
    store.ensure_persisted(None, None).unwrap();
    let mut identified = line("sg_a", 1., 3.);
    identified.speaker_source = "diarizer".into();
    identified.speaker_participant_id = Some("spk_1".into());
    store.replace_segments(vec![identified.clone()]).unwrap();
    let speaker = repo.list_speakers("m").unwrap().remove(0);
    repo.rename_speaker(&speaker.id, "Ana").unwrap();
    assert!(store.replace_segments(vec![identified.clone()]).is_err());
    let retry = MeetingStateStore::open_from_db(repo.clone(), "m").unwrap();
    identified.id = "sg_final".into();
    retry.replace_segments(vec![identified]).unwrap();
    let after = MeetingStateStore::open_from_db(repo, "m").unwrap();
    assert_eq!(after.segments()[0].speaker_label.as_deref(), Some("Ana"));
    assert!(
        after
            .snapshot()
            .participants
            .iter()
            .any(|p| p.id == "spk_1" && p.display_name == "Ana" && !p.is_provisional)
    );
}

/// Compare the actual store (including retained rows) with the Python
/// implementation on interleaved, overlapping and split transcript turns.
#[test]
#[ignore = "requires the Python reference checkout and its virtual environment"]
fn compare_transcript_replacements_with_python() {
    let code = r#"
import json, random
from types import SimpleNamespace
from meeting.persist.repository import (_match_live_to_offline,
    _retained_pinned_ids, _remap_state_evidence)
r = random.Random(927)
for trial in range(100):
    def row(i, old):
        start = r.randrange(20) / 2
        pin = old and r.randrange(5) == 0
        pid = f'p_{r.randrange(3)}' if pin or r.randrange(2) else None
        return dict(id=f'sg_{int(old)}_{i}', seq=i+1,
                    start_s=start, end_s=start+r.randrange(1, 10)/2,
                    channel=r.choice(['mic','loopback']),text='test',
                    speaker_participant_id=pid, speaker_label=pid,
                    speaker_source='human' if pin else 'channel',speaker_pinned=pin)
    draft=[row(i, True) for i in range(r.randrange(1,36))]
    fresh=[row(i, False) for i in range(r.randrange(1,36))]
    old=[dict(d,pinned=d['speaker_pinned']) for d in draft]
    new=[SimpleNamespace(**d,segment_id=d['id']) for d in fresh]
    references=[d['id'] for d in draft]*2
    state={'rolling_summary_evidence':references}
    mapping,used=_match_live_to_offline(old,new)
    retained=_retained_pinned_ids(old,used)
    _remap_state_evidence(state,mapping,old,new,frozenset(retained))
    labels={d.segment_id:[d.speaker_participant_id,d.speaker_pinned] for d in new}
    labels.update({d['id']:[d['speaker_participant_id'],True] for d in draft if d['id'] in retained})
    print(json.dumps([draft,fresh,references,labels,state['rolling_summary_evidence']]))
"#;
    let run = std::process::Command::new(std::env::var_os("OW_QT_PYTHON").unwrap())
        .current_dir(std::env::var_os("OW_QT_SOURCE").unwrap())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-c", code])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8(run.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 100);
    type Trial = (
        Vec<StoredSegment>,
        Vec<StoredSegment>,
        Vec<String>,
        serde_json::Value,
        Vec<String>,
    );
    for (trial, line) in stdout.lines().enumerate() {
        let (draft, fresh, evidence, expected, anchors): Trial =
            serde_json::from_str(line).unwrap();
        let mut state = MeetingState::new("m", "Reprocessing");
        state.rolling_summary_evidence = evidence;
        let store = MeetingStateStore::new(state, None);
        store.append_segments(draft).unwrap();
        let rows = store.replace_segments(fresh).unwrap();
        let mut actual = json!({});
        for row in rows {
            actual[&row.id] = json!([row.speaker_participant_id, row.speaker_pinned]);
        }
        assert_eq!(actual, expected, "labels in case {trial}");
        assert_eq!(
            store.snapshot().rolling_summary_evidence,
            anchors,
            "evidence in case {trial}"
        );
    }
}

#[test]
fn a_conflict_during_insert_rolls_back_the_deleted_draft_and_new_people() {
    let (repo, store) = fixture();
    let other = MeetingStateStore::new(
        MeetingState::new("other", "Another meeting"),
        Some(repo.clone()),
    );
    other.ensure_persisted(None, None).unwrap();
    other
        .append_segments(vec![line("sg_taken", 0., 1.)])
        .unwrap();
    let before = store.snapshot();
    let before_json = repo.get("m").unwrap().unwrap().state_json;
    let original = repo.list_segments("m").unwrap();
    let mut first = line("sg_valid", 11., 12.);
    first.speaker_source = "diarizer".into();
    first.speaker_participant_id = Some("spk_6".into());
    // The second INSERT fails after the speaker upsert and first INSERT.
    assert!(
        store
            .replace_segments(vec![first, line("sg_taken", 14., 15.)])
            .is_err()
    );
    assert_eq!(store.snapshot(), before);
    assert_eq!(repo.get("m").unwrap().unwrap().state_json, before_json);
    assert_eq!(repo.list_segments("m").unwrap(), original);
    assert_eq!(repo.list_speakers("m").unwrap().len(), 1);
    assert_eq!(repo.list_segments("other").unwrap()[0].id, "sg_taken");
}
