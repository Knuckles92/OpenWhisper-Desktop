use ow_core::host_records::{HostIndexChange, HostedFile, HostedKey, HostedKind};
use ow_db::{
    Database, HistoryRepository, MeetingsRepository, NewHistoryEntry, NewMeeting, OriginFilter,
    host_index::{apply, origin, source},
    refs::{RecordKind, RefRepository},
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn file(dir: &Path, owner: &str, kind: HostedKind, doc: Value) -> HostedFile {
    let key = HostedKey {
        kind,
        owner: owner.into(),
        record: "shared".into(),
    };
    let manifest = dir.join(format!("{}-{}.json", owner, kind.name()));
    fs::write(&manifest, serde_json::to_vec(&doc).unwrap()).unwrap();
    HostedFile { key, manifest }
}

#[test]
fn names_and_record_ids_can_match_without_sharing_content_or_local_numbers() {
    let temp = tempfile::tempdir().unwrap();
    let db = Database::in_memory().unwrap();
    let history = HistoryRepository::new(db.clone());
    let refs = RefRepository::new(db.clone());
    let put = |owner: &str, text: &str| {
        apply(&db,HostIndexChange::Stored(file(temp.path(),owner,HostedKind::Dictation,json!({
            "kind":"dictation","origin_device_name":"Laptop 100%","origin_device_id":"spoofed",
            "entry":{"id":"shared","raw_text":"original","text":text,"timestamp":"2025-01-01T04:10:11",
                "app_name":"sensitive","audio_file":"untrusted.wav"},"entry_ext":{"entry_kind":"upload"}
        })))).unwrap().unwrap()
    };
    let a = put("first", "older quartz");
    let b = put("second", "newer jade");
    assert_ne!(a, b);
    assert_eq!(refs.get(RecordKind::Transcription, &a).unwrap(), None);
    assert!(history.get(&a).unwrap().is_none());
    assert!(
        history
            .search("quartz", &Default::default(), true)
            .unwrap()
            .is_empty()
    );
    let all = history
        .list_matching(&Default::default(), OriginFilter::All, "100%")
        .unwrap();
    assert_eq!(all.total, 2);
    let first = history
        .get_by_origin(&a, OriginFilter::Origin("first"))
        .unwrap()
        .unwrap();
    assert_eq!(first.created_at.timestamp(), 1735704611);
    assert!(first.app_name.is_none() && first.audio_path.is_none());
    assert_eq!(
        origin(first.metadata_json.as_deref()).unwrap().device,
        "first"
    );
    assert!(
        history
            .get_by_origin(&b, OriginFilter::Origin("first"))
            .unwrap()
            .is_none()
    );
    assert_eq!(a, put("first", "replacement opal"));
    assert!(
        history
            .search_by_origin("quartz", &Default::default(), true, OriginFilter::All)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        history
            .search_by_origin(
                "opal",
                &Default::default(),
                true,
                OriginFilter::Origin("first")
            )
            .unwrap()
            .len(),
        1
    );
    let local = history
        .insert(NewHistoryEntry {
            id: Some("shared".into()),
            raw_text: "local".into(),
            source: Some("upload".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        refs.get(RecordKind::Transcription, &local.id)
            .unwrap()
            .as_deref(),
        Some("U-001")
    );
    assert_eq!(history.clear_all().unwrap(), 1);
    assert_eq!(
        history
            .list_by_origin(&Default::default(), OriginFilter::All)
            .unwrap()
            .total,
        2
    );
    let key = source(&db, HostedKind::Dictation, &a).unwrap().unwrap();
    apply(&db, HostIndexChange::Removed(key)).unwrap();
    assert!(
        history
            .get_by_origin(&a, OriginFilter::All)
            .unwrap()
            .is_none()
    );
    assert!(
        history
            .get_by_origin(&b, OriginFilter::All)
            .unwrap()
            .is_some()
    );
}

#[test]
fn meeting_search_reconciles_updates_and_an_interrupted_restore() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.db");
    let db = Database::open(&path).unwrap();
    let meetings = MeetingsRepository::new(db.clone());
    let make = |device: &str, word: &str| {
        file(
            temp.path(),
            device,
            HostedKind::Meeting,
            json!({
                "kind":"meeting","origin_device_name":"Travel",
                "session":{"id":"shared","status":"ended","title":"Schedule","started_at":"2026-04-01T00:00:00Z",
                    "ended_at":"2026-04-01T00:01:00Z","spool_dir":"untrusted","host_token":"secret"},
                "participants":[{"id":"speaker","display_name":"Priya"}],
                "segments":[{"id":"seg","meeting_id":"shared","text":word,"speaker_participant_id":"speaker",
                    "start_s":1.5,"end_s":3.25,"speaker_pinned":true}],
                "state_items":[{"id":"card","card":"decision","text":"Room confirmed"}],
                "questions":[{"id":"question","text":"What time?"}]
            }),
        )
    };
    let a = apply(&db, HostIndexChange::Stored(make("one", "quartz schedule")))
        .unwrap()
        .unwrap();
    let b = apply(&db, HostIndexChange::Stored(make("two", "jade schedule")))
        .unwrap()
        .unwrap();
    let one = meetings.list_segments(&a).unwrap().remove(0);
    assert_eq!(one.start_ms, 1500);
    assert_eq!(one.speaker_label.as_deref(), Some("Priya"));
    assert_ne!(
        one.speaker_id,
        meetings.list_segments(&b).unwrap()[0].speaker_id
    );
    assert_eq!(meetings.list_insights(&a, None).unwrap().len(), 1);
    assert_eq!(meetings.list_questions(&b, None).unwrap().len(), 1);
    assert!(
        meetings
            .get_by_origin(&a, OriginFilter::All)
            .unwrap()
            .unwrap()
            .spool_dir
            .is_none()
    );
    assert!(
        meetings
            .search_all("quartz", &Default::default())
            .unwrap()
            .is_empty()
    );
    let old = meetings
        .search_all_by_origin("quartz", &Default::default(), OriginFilter::Origin("one"))
        .unwrap();
    assert_eq!(old.len(), 1);
    assert_eq!(
        meetings.desktop_overviews(1, OriginFilter::All).unwrap()[0].words,
        2
    );
    // A validation failure after the old rows were removed must roll the whole transaction back.
    let bad = file(
        temp.path(),
        "one",
        HostedKind::Meeting,
        json!({"kind":"meeting","session":{"id":"shared","status":"active"}}),
    );
    assert!(apply(&db, HostIndexChange::Stored(bad)).is_err());
    assert_eq!(
        meetings.list_segments(&a).unwrap()[0].text,
        "quartz schedule"
    );
    let local = meetings
        .create(NewMeeting {
            id: Some("shared".into()),
            title: "Personal".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        meetings
            .desktop_overviews(1, OriginFilter::LocalOnly)
            .unwrap()[0]
            .meeting
            .id,
        local.id
    );
    drop(meetings);
    drop(db);

    let reopened = Database::open(&path).unwrap();
    let meetings = MeetingsRepository::new(reopened.clone());
    apply(
        &reopened,
        HostIndexChange::Snapshot(vec![
            make("one", "revision now"),
            file(temp.path(), "bad", HostedKind::Meeting, json!({})),
        ]),
    )
    .unwrap();
    assert!(
        meetings
            .get_by_origin(&b, OriginFilter::All)
            .unwrap()
            .is_none()
    );
    assert!(meetings.list_segments(&b).unwrap().is_empty());
    assert!(
        meetings
            .search_all_by_origin("quartz", &Default::default(), OriginFilter::All)
            .unwrap()
            .is_empty()
    );
    assert!(
        meetings
            .search_all_by_origin("jade", &Default::default(), OriginFilter::All)
            .unwrap()
            .is_empty()
    );
    assert_eq!(meetings.list_segments(&a).unwrap()[0].text, "revision now");
    assert_eq!(meetings.get("shared").unwrap().unwrap().title, "Personal");
    assert_eq!(
        meetings
            .list_by_origin(&Default::default(), OriginFilter::All)
            .unwrap()
            .len(),
        2
    );
}
