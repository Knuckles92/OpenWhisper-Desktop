use ow_db::Database;
use ow_db::history::{HistoryRepository, NewHistoryEntry};
use ow_db::remote_records::{dictation, restored_dictation};
use serde_json::json;

#[test]
fn public_dictation_round_trips_without_local_context_or_unrequested_audio() {
    let temp = tempfile::tempdir().unwrap();
    let wav = temp.path().join("sensitive-local-name.wav");
    std::fs::write(&wav, b"RIFF").unwrap();
    let repo = HistoryRepository::new(Database::in_memory().unwrap());
    let row = repo
        .insert(NewHistoryEntry {
            raw_text: "one two".into(),
            cleaned_text: Some("One, two.".into()),
            model: Some("local".into()),
            duration_ms: Some(1234),
            language: Some("en".into()),
            title: Some("Counting".into()),
            app_name: Some("sensitive-app".into()),
            window_title: Some("sensitive-document".into()),
            audio_path: Some(wav.to_string_lossy().into_owned()),
            metadata_json: Some(r#"{"key":"sensitive-value"}"#.into()),
            ..Default::default()
        })
        .unwrap();
    for send_audio in [false, true] {
        let export = dictation(&row, send_audio);
        let doc = export.manifest;
        assert!(!doc.to_string().contains("sensitive"));
        assert_eq!(doc["entry"]["text"], "One, two.");
        assert_eq!(doc["entry"]["audio_duration"], 1.234);
        if send_audio {
            assert_eq!(export.files["audio/recording.wav"], wav);
            assert_eq!(doc["audio"], "audio/recording.wav");
            assert_eq!(doc["entry"]["file_size"], 4);
        } else {
            assert!(export.files.is_empty());
            assert!(doc["audio"].is_null());
            assert!(doc["entry"]["file_size"].is_null());
        }
        let restored = restored_dictation(&row.id, &doc).unwrap();
        assert_eq!(restored.raw_text, row.raw_text);
        assert_eq!(restored.cleaned_text, row.cleaned_text);
        assert_eq!(restored.duration_ms, row.duration_ms);
        assert_eq!(restored.language, row.language);
        assert_eq!(restored.created_at, Some(row.created_at));
        assert_eq!(restored.title, row.title);
        assert!(restored.audio_path.is_none());
        assert!(restored_dictation("another-id", &doc).is_err());
    }
}

#[test]
fn flat_records_stay_readable_and_wrong_kinds_are_rejected() {
    let mut old = json!({"kind":"dictation","id":"demo","raw_text":"sample","cleaned_text":"Sample.",
        "created_at":"2026-09-01T13:15:12+01:00","tags":["demo"],"duration_ms":719,
        "language":"en","engine":"whisper","app_name":"private","audio_path":"private.wav"});
    let row = restored_dictation("demo", &old).unwrap();
    assert_eq!(row.raw_text, "sample");
    assert_eq!(row.cleaned_text.as_deref(), Some("Sample."));
    assert_eq!(
        row.created_at.unwrap().to_rfc3339(),
        "2026-09-01T12:15:12+00:00"
    );
    assert_eq!(row.duration_ms, Some(719));
    assert_eq!(row.tags, ["demo"]);
    assert!(row.app_name.is_none() && row.audio_path.is_none());
    old["kind"] = json!("meeting");
    assert!(restored_dictation("demo", &old).is_err());
    assert!(restored_dictation("demo", &json!({"entry":{"id":"demo"}})).is_err());
}
