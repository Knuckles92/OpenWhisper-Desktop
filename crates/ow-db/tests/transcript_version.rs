//! History's displayed text, the original and the AI alternative are independent.
use chrono::{Duration, Utc};
use ow_db::{
    Database, ExportFormat, ExportOptions, HistoryRepository, HistoryUpdate, LegacyImportOptions,
    NewHistoryEntry, export_entries,
    history::TranscriptVersion::{self, Ai, Original},
    host_index::preview_dictation,
    last_dictation::RecentDictation,
    remote_records,
};
use serde_json::json;

fn select(version: TranscriptVersion) -> HistoryUpdate {
    HistoryUpdate {
        version: Some(version),
        ..Default::default()
    }
}

#[test]
fn python_database_and_paired_copies_preserve_the_displayed_version() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("history.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE transcription_history (
            id TEXT PRIMARY KEY, text TEXT NOT NULL, raw_text TEXT, cleaned_text TEXT,
            timestamp TEXT NOT NULL, model TEXT NOT NULL, entry_kind TEXT
        );
        INSERT INTO transcription_history VALUES
          ('r','um one more','um one more','One more.','2026-02-25T10:00:00Z','speech','dictation'),
          ('a','One more.','um one more',NULL,'2026-02-25T11:00:00Z','speech','dictation');",
        )
        .unwrap();
    let open = || HistoryRepository::new(Database::open(&path).unwrap());
    let repo = open();
    let row = repo.get("r").unwrap().unwrap();
    assert_eq!(row.version(), Some(Original));
    assert_eq!(row.word_count, 3);
    assert_eq!(repo.get("a").unwrap().unwrap().version(), Some(Ai));
    let wire = remote_records::dictation(&row, false).manifest;
    assert_eq!(wire["entry"]["text"], "um one more");
    assert_eq!(wire["entry_ext"]["cleaned_text"], "One more.");
    let preview = preview_dictation("r", &wire).unwrap();
    assert_eq!(preview.version(), Some(Original));
    assert_eq!(preview.word_count, 3);
    let copy = HistoryRepository::new(Database::in_memory().unwrap())
        .insert(remote_records::restored_dictation("r", &wire).unwrap())
        .unwrap();
    assert_eq!(copy.version(), Some(Original));
    assert_eq!(copy.effective_text(), "um one more");

    let ai = repo.update("r", select(Ai)).unwrap();
    assert_eq!(ai.word_count, 2);
    assert_eq!(ai.effective_text(), "One more.");
    assert_eq!(ai.raw_text, "um one more");
    let persisted = repo.get("r").unwrap().unwrap();
    assert_eq!(persisted, repo.update("r", select(Ai)).unwrap());
    drop(repo);
    assert_eq!(open().get("r").unwrap().unwrap().version(), Some(Ai));
}

#[test]
fn exports_and_json_import_follow_selection_without_losing_either_version() {
    let repo = HistoryRepository::new(Database::in_memory().unwrap());
    let input = json!([{"id":"q","text":"just wow","raw_text":"just wow","cleaned_text":"Wow!"}]);
    repo.import_legacy_json_str(&input.to_string(), &LegacyImportOptions::default())
        .unwrap();
    let entry = repo.get("q").unwrap().unwrap();
    assert_eq!(entry.version(), Some(Original));
    let export = |format| {
        export_entries(
            std::slice::from_ref(&entry),
            format,
            &ExportOptions::default(),
        )
        .unwrap()
    };
    for format in [
        ExportFormat::Txt,
        ExportFormat::Markdown,
        ExportFormat::Srt,
        ExportFormat::Vtt,
    ] {
        let text = export(format);
        assert!(text.contains("just wow"), "{text}");
        assert!(!text.contains("Wow!"), "{text}");
        assert!(!text.contains("### Raw"), "{text}");
    }
    assert!(export(ExportFormat::Csv).trim_end().ends_with(",just wow"));
    let saved = export(ExportFormat::Json);
    let data: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(data["entries"][0]["text"], "just wow");
    let restored = HistoryRepository::new(Database::in_memory().unwrap());
    restored
        .import_legacy_json_str(&saved, &LegacyImportOptions::default())
        .unwrap();
    assert_eq!(
        restored.get("q").unwrap().unwrap().version(),
        Some(Original)
    );
    assert_eq!(
        restored.update("q", select(Ai)).unwrap().effective_text(),
        "Wow!"
    );
    let retry = repo
        .update(
            "q",
            HistoryUpdate {
                raw_text: Some("new take".into()),
                cleaned_text: Some(Some("New take.".into())),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(retry.version(), Some(Ai));
}

#[test]
fn newest_live_take_wins_even_when_unchanged_and_host_moves_are_session_only() {
    let repo = HistoryRepository::new(Database::in_memory().unwrap());
    let session = RecentDictation::default();
    let now = Utc::now();
    let add = |tick, kind: &str, changed, model: &str, origin| {
        repo.insert(NewHistoryEntry {
            created_at: Some(now + Duration::seconds(tick)),
            source: Some(kind.into()),
            model: Some(model.into()),
            raw_text: format!("take {tick}"),
            cleaned_text: if changed {
                Some("Edited.".into())
            } else {
                None
            },
            metadata_json: origin,
            ..Default::default()
        })
        .unwrap()
    };
    add(0, "dictation", true, "speech", None);
    let newest = add(1, "dictation", false, "speech", None);
    add(2, "dictation", true, "scratchpad", None);
    add(3, "file", true, "speech", None);
    add(4, "command", true, "speech", None);
    let mirror = add(
        5,
        "dictation",
        true,
        "speech",
        Some(json!({"origin_device_id":"another"}).to_string()),
    );
    assert!(repo.update(&mirror.id, select(Original)).is_err());
    let last = session.latest(&repo, false).unwrap().unwrap();
    assert_eq!(last.id, newest.id);
    assert!(!last.edited);
    assert!(repo.update(&newest.id, select(Original)).is_err());
    assert!(session.latest(&repo, true).unwrap().is_none());
    let take = add(6, "dictation", true, "speech", None);
    session.saved(&take);
    assert!(!session.latest(&repo, true).unwrap().unwrap().on_host);
    repo.delete(&take.id).unwrap();
    let moved = session.latest(&repo, true).unwrap().unwrap();
    assert!(moved.edited && moved.on_host);
    assert_eq!(moved.raw, "take 6");
    assert!(
        RecentDictation::default()
            .latest(&repo, true)
            .unwrap()
            .is_none()
    );
    session.forget(&take.id);
    assert!(session.latest(&repo, true).unwrap().is_none());
}

#[test]
fn cold_lookup_limits_local_rows_before_filtering_by_kind() {
    let repo = HistoryRepository::new(Database::in_memory().unwrap());
    let now = Utc::now();
    let session = RecentDictation::default();
    for i in 0..=50 {
        repo.insert(NewHistoryEntry {
            created_at: Some(now + Duration::seconds(i)),
            raw_text: i.to_string(),
            source: Some(if i == 0 { "dictation" } else { "upload" }.into()),
            ..Default::default()
        })
        .unwrap();
        if i == 49 {
            assert_eq!(session.latest(&repo, false).unwrap().unwrap().raw, "0");
        }
    }
    assert!(session.latest(&repo, false).unwrap().is_none());
}
