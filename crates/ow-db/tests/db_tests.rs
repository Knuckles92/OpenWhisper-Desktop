//! Comprehensive unit & integration tests for `ow-db` using both in-memory
//! and temp-file SQLite databases.

use std::sync::Arc;
use std::thread;

use chrono::{Duration, NaiveDate, TimeZone, Utc};
use ow_db::{
    AnnotationInput, CheckpointMode, CleanupRuleUpdate, Database, DbError, DictionaryTermUpdate,
    ExportFormat, ExportOptions, ExternalRef, HistoryFilter, HistoryRepository, HistoryUpdate,
    LATEST_SCHEMA_VERSION, LegacyImportOptions, MeetingFilter, MeetingSearchKind,
    MeetingSearchOptions, MeetingsRepository, NewCleanupRule, NewDictionaryTerm, NewHistoryEntry,
    NewMeeting, NewMeetingInsight, NewMeetingQuestion, NewMeetingSegment, NewSnippet,
    PersonalizeRepository, SnippetUpdate, StatRecordInput, StatsFilter, StatsRepository,
    UpsertAppStyle, UpsertMeetingCard, UpsertSpeaker, compute_minutes_saved, compute_wpm,
    count_words, escape_fts5_query, export_entries, export_entries_to_file, next_milestone,
    preview_text, validate_title,
};
use tempfile::TempDir;

// =============================================================================
// 1. Connection, Migrations, Concurrency, Checkpoint, Close, Online Backup
// =============================================================================

#[test]
fn file_database_enables_wal_foreign_keys_and_runs_migrations() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("nested").join("openwhisper.db");

    let db = Database::open(&db_path).expect("open db");
    assert!(db.is_open());
    assert_eq!(db.path(), Some(db_path.as_path()));
    assert_eq!(
        db.journal_mode().expect("journal_mode").to_lowercase(),
        "wal"
    );
    assert!(db.foreign_keys_enabled().expect("foreign_keys"));
    assert_eq!(db.schema_version().expect("version"), LATEST_SCHEMA_VERSION);

    let applied = db.applied_migrations().expect("migrations");
    assert_eq!(applied.len(), LATEST_SCHEMA_VERSION as usize);
    assert_eq!(applied.first().unwrap().version, 1);
    assert_eq!(applied.last().unwrap().version, LATEST_SCHEMA_VERSION);

    let ckpt = db.checkpoint(CheckpointMode::Truncate).expect("checkpoint");
    assert_eq!(ckpt.busy, 0);

    db.close().expect("close");
    assert!(!db.is_open());
    // Closing twice is a no-op.
    db.close().expect("second close");

    // Further operations fail cleanly with DbError::Closed.
    let err = db.schema_version().expect_err("closed db must error");
    assert!(matches!(err, DbError::Closed));

    // Reopening the same file is idempotent and preserves schema version.
    let reopened = Database::open(&db_path).expect("reopen");
    assert_eq!(
        reopened.schema_version().expect("version"),
        LATEST_SCHEMA_VERSION
    );
    assert_eq!(
        reopened.applied_migrations().expect("migrations").len(),
        LATEST_SCHEMA_VERSION as usize
    );
}

#[test]
fn concurrent_first_opens_migrate_safely() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = Arc::new(dir.path().join("concurrent.db"));

    let mut handles = Vec::new();
    for i in 0..8 {
        let p = Arc::clone(&db_path);
        handles.push(thread::spawn(move || {
            let db = Database::open(&*p).expect("concurrent open");
            assert_eq!(db.schema_version().expect("ver"), LATEST_SCHEMA_VERSION);
            let history = HistoryRepository::new(db);
            history
                .insert(NewHistoryEntry {
                    raw_text: format!("concurrent entry {i}"),
                    ..Default::default()
                })
                .expect("insert");
        }));
    }

    for h in handles {
        h.join().expect("thread join");
    }

    let db = Database::open(&*db_path).expect("final open");
    let page = HistoryRepository::new(db)
        .list(&HistoryFilter::default())
        .expect("list");
    assert_eq!(page.total, 8);
}

#[test]
fn unsupported_future_schema_version_is_rejected() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("future.db");
    let db = Database::open(&db_path).expect("open");
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (999, 'future', '2099-01-01T00:00:00Z')",
            [],
        )?;
        Ok(())
    })
    .expect("inject future version");
    db.close().expect("close");

    let err = Database::open(&db_path).expect_err("future version should fail");
    assert!(matches!(
        err,
        DbError::UnsupportedSchemaVersion {
            found: 999,
            max_supported: LATEST_SCHEMA_VERSION
        }
    ));
}

#[test]
fn online_backup_creates_consistent_wal_safe_snapshot() {
    let dir = TempDir::new().expect("tempdir");
    let src_path = dir.path().join("live.db");
    let backup_path = dir.path().join("backups").join("snapshot.db");

    let src = Database::open(&src_path).expect("open live");
    let history = HistoryRepository::new(src.clone());
    let stats = StatsRepository::new(src.clone());
    let meetings = MeetingsRepository::new(src.clone());

    let entry = history
        .insert(NewHistoryEntry {
            raw_text: "Backup verification transcript with quantum flux".to_owned(),
            title: Some("Backup Note".to_owned()),
            tags: vec!["important".to_owned()],
            ..Default::default()
        })
        .expect("insert history");
    stats
        .record(StatRecordInput::from_history_entry(&entry))
        .expect("record stats");

    let meeting = meetings
        .create(NewMeeting {
            title: "Backup Sync".to_owned(),
            notes: "Confirmed online backup safety".to_owned(),
            ..Default::default()
        })
        .expect("create meeting");
    meetings
        .add_segment(NewMeetingSegment {
            meeting_id: meeting.id.clone(),
            seq: 1,
            start_ms: 0,
            end_ms: 2_500,
            text: "SQLite online backup runs while WAL is active".to_owned(),
            ..Default::default()
        })
        .expect("add segment");

    // Take backup without closing or manually copying WAL files.
    let backup_stats = src.backup_to_path(&backup_path).expect("online backup");
    assert!(backup_stats.total_pages > 0);
    assert_eq!(backup_stats.remaining_pages, 0);

    // Mutate source after backup to prove backup is an independent snapshot.
    history.delete(&entry.id).expect("delete from source");

    let restored = Database::open(&backup_path).expect("open backup");
    let r_hist = HistoryRepository::new(restored.clone());
    let r_stats = StatsRepository::new(restored.clone());
    let r_meetings = MeetingsRepository::new(restored);

    assert!(r_hist.get(&entry.id).expect("get").is_some());
    let hits = r_hist
        .search("quantum flux", &HistoryFilter::default(), false)
        .expect("fts on backup");
    assert_eq!(hits.len(), 1);
    assert_eq!(
        r_stats.list(&StatsFilter::default()).expect("stats").len(),
        1
    );
    let m_hits = r_meetings
        .search_all("online backup", &MeetingSearchOptions::default())
        .expect("meeting fts on backup");
    assert_eq!(m_hits.len(), 2); // segment + notes
}

// =============================================================================
// 2. History CRUD, Filtering, Pagination, Retitling, Bulk Ops, Invariants
// =============================================================================

#[test]
fn history_crud_retitling_and_stats_decoupling() {
    let db = Database::in_memory().expect("in-memory db");
    let history = HistoryRepository::new(db.clone());
    let stats = StatsRepository::new(db);

    let entry = history
        .insert(NewHistoryEntry {
            raw_text: "um hello world this is a test".to_owned(),
            cleaned_text: Some("Hello world, this is a test.".to_owned()),
            title: Some("First Dictation".to_owned()),
            source: Some("dictation".to_owned()),
            duration_ms: Some(3_500),
            engine: Some("parakeet".to_owned()),
            model: Some("parakeet-tdt-0.6b-v2".to_owned()),
            language: Some("en".to_owned()),
            app_name: Some("VS Code".to_owned()),
            window_title: Some("lib.rs - openwhisper-rs".to_owned()),
            audio_path: Some("recordings/rec_001.wav".to_owned()),
            tags: vec!["#Rust".to_owned(), "dev".to_owned(), "rust".to_owned()],
            starred: true,
            archived: false,
            metadata_json: Some(r#"{"cleanup_level":"medium"}"#.to_owned()),
            ..Default::default()
        })
        .expect("insert");

    // Tags normalized & deduplicated case-insensitively.
    assert_eq!(entry.tags, vec!["Rust", "dev"]);
    assert_eq!(entry.word_count, 6);
    assert_eq!(entry.effective_text(), "Hello world, this is a test.");

    // ARCHITECTURE.md invariant: inserting history MUST NOT implicitly write stats.
    assert!(
        stats
            .list(&StatsFilter::default())
            .expect("list stats")
            .is_empty()
    );

    let fetched = history.get(&entry.id).expect("get").expect("exists");
    assert_eq!(fetched.id, entry.id);
    assert_eq!(
        fetched.window_title.as_deref(),
        Some("lib.rs - openwhisper-rs")
    );

    // Retitle validation
    let retitled = history
        .retitle(&entry.id, "  Renamed Entry  ")
        .expect("retitle");
    assert_eq!(retitled.title.as_deref(), Some("Renamed Entry"));
    assert!(history.retitle(&entry.id, "   ").is_err());
    assert!(history.retitle(&entry.id, &"a".repeat(201)).is_err());
    assert!(history.retitle(&entry.id, "bad\ntitle").is_err());
    assert!(validate_title("ok title").is_ok());

    // Partial update
    let updated = history
        .update(
            &entry.id,
            HistoryUpdate {
                cleaned_text: Some(Some("Updated polished transcript.".to_owned())),
                starred: Some(false),
                archived: Some(true),
                ..Default::default()
            },
        )
        .expect("update");
    assert_eq!(updated.word_count, 3);
    assert!(!updated.starred);
    assert!(updated.archived);

    assert!(history.delete(&entry.id).expect("delete"));
    assert!(!history.delete(&entry.id).expect("delete missing"));
    assert!(history.get(&entry.id).expect("get after delete").is_none());
}

#[test]
fn history_filtering_pagination_and_bulk_operations() {
    let db = Database::in_memory().expect("in-memory");
    let history = HistoryRepository::new(db);
    let base = Utc.with_ymd_and_hms(2026, 6, 1, 10, 0, 0).unwrap();

    let mut ids = Vec::new();
    for i in 0..7 {
        let entry = history
            .insert(NewHistoryEntry {
                id: Some(format!("entry-{i:02}")),
                created_at: Some(base + Duration::hours(i)),
                raw_text: format!("Transcript number {i}"),
                source: Some(if i % 2 == 0 { "dictation" } else { "file" }.to_owned()),
                app_name: Some(if i < 3 { "Slack" } else { "Notepad" }.to_owned()),
                audio_path: if i % 3 == 0 {
                    Some(format!("rec_{i}.wav"))
                } else {
                    None
                },
                tags: if i < 4 {
                    vec!["alpha".to_owned()]
                } else {
                    vec!["beta".to_owned()]
                },
                starred: i == 6,
                archived: i == 0,
                ..Default::default()
            })
            .expect("insert");
        ids.push(entry.id);
    }

    // Pagination newest-first
    let page1 = history
        .list(&HistoryFilter {
            limit: 3,
            offset: 0,
            ..Default::default()
        })
        .expect("page1");
    assert_eq!(page1.total, 7);
    assert_eq!(page1.entries.len(), 3);
    assert!(page1.has_more);
    assert_eq!(page1.entries[0].id, "entry-06");
    assert_eq!(page1.entries[2].id, "entry-04");

    let page3 = history
        .list(&HistoryFilter {
            limit: 3,
            offset: 6,
            ..Default::default()
        })
        .expect("page3");
    assert_eq!(page3.entries.len(), 1);
    assert!(!page3.has_more);
    assert_eq!(page3.entries[0].id, "entry-00");

    // Filter by source
    let files = history
        .list(&HistoryFilter {
            source: Some("file".to_owned()),
            ..Default::default()
        })
        .expect("files");
    assert_eq!(files.total, 3);

    // Filter by tag (case-insensitive + `#` prefix)
    let alphas = history
        .list(&HistoryFilter {
            tag: Some("#ALPHA".to_owned()),
            ..Default::default()
        })
        .expect("tag filter");
    assert_eq!(alphas.total, 4);

    // Filter by date range
    let range = history
        .list(&HistoryFilter {
            from: Some(base + Duration::hours(2)),
            to: Some(base + Duration::hours(4)),
            ..Default::default()
        })
        .expect("date range");
    assert_eq!(range.total, 3);

    // Filter by starred, archived, has_audio, app_name
    assert_eq!(
        history
            .list(&HistoryFilter {
                starred: Some(true),
                ..Default::default()
            })
            .expect("starred")
            .total,
        1
    );
    assert_eq!(
        history
            .list(&HistoryFilter {
                archived: Some(true),
                ..Default::default()
            })
            .expect("archived")
            .total,
        1
    );
    assert_eq!(
        history
            .list(&HistoryFilter {
                has_audio: Some(true),
                ..Default::default()
            })
            .expect("has_audio")
            .total,
        3
    );
    assert_eq!(
        history
            .list(&HistoryFilter {
                app_name: Some("slack".to_owned()),
                ..Default::default()
            })
            .expect("app_name")
            .total,
        3
    );

    // Bulk organize: star, archive, tag add/remove, delete
    let refs: Vec<&str> = vec!["entry-01", "entry-02"];
    assert_eq!(history.bulk_set_starred(&refs, true).expect("bulk star"), 2);
    assert_eq!(
        history
            .bulk_set_archived(&refs, true)
            .expect("bulk archive"),
        2
    );
    assert_eq!(
        history
            .bulk_add_tag(&refs, "reviewed")
            .expect("bulk add tag"),
        2
    );
    // Adding same tag again is idempotent (0 touched)
    assert_eq!(
        history
            .bulk_add_tag(&refs, "REVIEWED")
            .expect("bulk add dup"),
        0
    );
    assert_eq!(
        history
            .list(&HistoryFilter {
                tag: Some("reviewed".to_owned()),
                ..Default::default()
            })
            .expect("reviewed tag")
            .total,
        2
    );
    assert_eq!(
        history
            .bulk_remove_tag(&refs, "reviewed")
            .expect("bulk remove tag"),
        2
    );
    assert_eq!(history.bulk_delete(&refs).expect("bulk delete"), 2);
    assert_eq!(
        history
            .list(&HistoryFilter::default())
            .expect("remaining")
            .total,
        5
    );
}

// =============================================================================
// 3. FTS5 Search Edge Cases (Quotes, Operators, Punctuation, Unicode, Sync)
// =============================================================================

#[test]
fn fts5_search_handles_quotes_operators_punctuation_unicode_and_updates() {
    let db = Database::in_memory().expect("in-memory");
    let history = HistoryRepository::new(db);

    let e1 = history
        .insert(NewHistoryEntry {
            raw_text: r#"She said "don't forget the 6" copper pipe" AND OR NOT NEAR"#.to_owned(),
            title: Some("Plumbing Notes".to_owned()),
            app_name: Some("Obsidian".to_owned()),
            tags: vec!["home-repair".to_owned()],
            ..Default::default()
        })
        .expect("e1");

    let e2 = history
        .insert(NewHistoryEntry {
            raw_text: "Café résumé naïve 東京 日本語テスト 🚀 launch sequence".to_owned(),
            cleaned_text: Some(
                "Café résumé naïve 東京 日本語テスト 🚀 launch sequence.".to_owned(),
            ),
            title: Some("Internationalization".to_owned()),
            ..Default::default()
        })
        .expect("e2");

    let _e3 = history
        .insert(NewHistoryEntry {
            raw_text: "Parakeet transcription engine delivers fast local dictation".to_owned(),
            ..Default::default()
        })
        .expect("e3");

    let filter = HistoryFilter::default();

    // Quotes, apostrophes, FTS5 boolean keywords, column colons, parens, wildcards must NEVER error.
    for tricky in [
        r#""copper pipe""#,
        "don't",
        "AND OR NOT NEAR",
        "title:Plumbing",
        "copper*",
        "-copper",
        "(copper) [pipe] {test}",
        "6\" copper",
        "http://example.com/foo?bar=1",
    ] {
        let _ = history
            .search(tricky, &filter, false)
            .unwrap_or_else(|e| panic!("FTS5 failed on `{tricky}`: {e}"));
    }

    // Punctuation-only / empty queries safely return empty results.
    for empty_like in ["", "   ", "!!!", "---", r#""""#, "???", "@#$%^&*()"] {
        assert_eq!(escape_fts5_query(empty_like, false), None);
        assert!(
            history
                .search(empty_like, &filter, false)
                .expect("empty search")
                .is_empty()
        );
    }

    // Exact match + snippet check
    let hits = history
        .search("copper pipe", &filter, false)
        .expect("copper");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.id, e1.id);
    assert!(hits[0].snippet.contains("[copper]"));

    // Unicode accented & CJK search
    let uni = history
        .search("café", &filter, false)
        .expect("unicode cafe");
    assert_eq!(uni.len(), 1);
    assert_eq!(uni[0].entry.id, e2.id);

    let cjk = history.search("東京", &filter, false).expect("unicode cjk");
    assert_eq!(cjk.len(), 1);
    assert_eq!(cjk[0].entry.id, e2.id);

    // Prefix search
    let prefix = history.search("parak", &filter, true).expect("prefix");
    assert_eq!(prefix.len(), 1);
    assert!(prefix[0].entry.raw_text.contains("Parakeet"));

    // Update syncs FTS5 immediately
    history
        .update(
            &e1.id,
            HistoryUpdate {
                raw_text: Some("Switched to titanium tubing instead".to_owned()),
                ..Default::default()
            },
        )
        .expect("update e1");
    assert!(
        history
            .search("copper", &filter, false)
            .expect("old term gone")
            .is_empty()
    );
    assert_eq!(
        history
            .search("titanium", &filter, false)
            .expect("new term indexed")
            .len(),
        1
    );

    // Delete removes from FTS5 immediately
    history.delete(&e1.id).expect("delete e1");
    assert!(
        history
            .search("titanium", &filter, false)
            .expect("deleted gone")
            .is_empty()
    );
}

// =============================================================================
// 4. Annotations (`record_annotations`)
// =============================================================================

#[test]
fn record_annotations_crud_and_validation() {
    let db = Database::in_memory().expect("in-memory");
    let history = HistoryRepository::new(db);

    let saved = history
        .save_annotation(
            "transcription",
            "rec-123",
            AnnotationInput {
                summary: Some("  Key   architecture   decision  ".to_owned()),
                notes: Some("Line 1\r\nLine 2\r\n".to_owned()),
                tags: vec!["#arch".to_owned(), "Arch".to_owned(), "backend".to_owned()],
                external_refs: vec![
                    ExternalRef {
                        system: "obsidian".to_owned(),
                        id: "note-1".to_owned(),
                        label: Some("Old label".to_owned()),
                        url: Some("obsidian://open?vault=work&file=note-1".to_owned()),
                    },
                    ExternalRef {
                        system: "Obsidian".to_owned(),
                        id: "note-1".to_owned(),
                        label: Some("Updated label".to_owned()),
                        url: Some("obsidian://open?vault=work&file=note-1".to_owned()),
                    },
                ],
                author: Some("  Agent  ".to_owned()),
            },
        )
        .expect("save annotation")
        .expect("non-empty");

    assert_eq!(saved.summary.as_deref(), Some("Key architecture decision"));
    assert_eq!(saved.notes.as_deref(), Some("Line 1\nLine 2"));
    assert_eq!(saved.tags, vec!["arch", "backend"]);
    // Duplicate (system, id) deduplicated with latest metadata winning.
    assert_eq!(saved.external_refs.len(), 1);
    assert_eq!(
        saved.external_refs[0].label.as_deref(),
        Some("Updated label")
    );
    assert_eq!(saved.author.as_deref(), Some("Agent"));

    let fetched = history
        .get_annotation("transcription", "rec-123")
        .expect("get")
        .expect("exists");
    assert_eq!(fetched.summary, saved.summary);

    let batch = history
        .list_annotations("transcription", Some(&["rec-123", "missing"]))
        .expect("batch");
    assert_eq!(batch.len(), 1);

    // Validation failures
    assert!(
        history
            .save_annotation("invalid_kind", "rec-1", AnnotationInput::default())
            .is_err()
    );
    assert!(
        history
            .save_annotation("transcription", "bad/id", AnnotationInput::default())
            .is_err()
    );
    assert!(
        history
            .save_annotation(
                "transcription",
                "rec-123",
                AnnotationInput {
                    external_refs: vec![ExternalRef {
                        system: "web".to_owned(),
                        id: "1".to_owned(),
                        label: None,
                        url: Some("javascript:alert(1)".to_owned()),
                    }],
                    ..Default::default()
                },
            )
            .is_err()
    );

    // Saving all-empty fields removes the annotation.
    let cleared = history
        .save_annotation("transcription", "rec-123", AnnotationInput::default())
        .expect("clear");
    assert!(cleared.is_none());
    assert!(
        history
            .get_annotation("transcription", "rec-123")
            .expect("after clear")
            .is_none()
    );
}

// =============================================================================
// 5. Exporters (TXT, Markdown, JSON, CSV, SRT, VTT)
// =============================================================================

#[test]
fn exporters_produce_valid_txt_markdown_json_csv_srt_vtt() {
    let db = Database::in_memory().expect("in-memory");
    let history = HistoryRepository::new(db);

    let t0 = Utc.with_ymd_and_hms(2026, 7, 10, 14, 30, 0).unwrap();
    let e1 = history
        .insert(NewHistoryEntry {
            id: Some("exp-1".to_owned()),
            created_at: Some(t0),
            raw_text: "hello \"world\", line one\nline two".to_owned(),
            cleaned_text: Some("Hello \"world\", line one.".to_owned()),
            title: Some("Greeting".to_owned()),
            duration_ms: Some(2_500),
            model: Some("parakeet".to_owned()),
            app_name: Some("Notes".to_owned()),
            tags: vec!["demo".to_owned()],
            ..Default::default()
        })
        .expect("e1");
    let e2 = history
        .insert(NewHistoryEntry {
            id: Some("exp-2".to_owned()),
            created_at: Some(t0 + Duration::seconds(10)),
            raw_text: "Second cue without duration".to_owned(),
            duration_ms: None,
            ..Default::default()
        })
        .expect("e2");

    let entries = vec![e1, e2];
    let opts = ExportOptions::default();

    // TXT
    let txt = export_entries(&entries, ExportFormat::Txt, &opts).expect("txt");
    assert!(txt.contains("Title: Greeting"));
    assert!(txt.contains("Raw:\nhello \"world\""));
    assert!(txt.contains(&"-".repeat(60)));

    // Markdown
    let md = export_entries(&entries, ExportFormat::Markdown, &opts).expect("md");
    assert!(md.starts_with("# Transcription History Export"));
    assert!(md.contains("## Greeting"));
    assert!(md.contains("### Raw"));

    let md_no_raw = export_entries(
        &entries,
        ExportFormat::Markdown,
        &ExportOptions {
            include_raw: false,
            ..Default::default()
        },
    )
    .expect("md no raw");
    assert!(!md_no_raw.contains("### Raw"));

    // JSON
    let json = export_entries(&entries, ExportFormat::Json, &opts).expect("json");
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    assert_eq!(parsed["format_version"], 1);
    assert_eq!(parsed["entries"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["entries"][0]["id"], "exp-1");

    // CSV (RFC 4180 escaping of commas, quotes, newlines)
    let csv = export_entries(&entries, ExportFormat::Csv, &opts).expect("csv");
    assert!(csv.starts_with("id,created_at,title,"));
    assert!(csv.contains("\"hello \"\"world\"\", line one\nline two\""));

    // SRT
    let srt = export_entries(&entries, ExportFormat::Srt, &opts).expect("srt");
    assert!(srt.contains("1\n00:00:00,000 --> 00:00:02,500\nHello \"world\", line one.\n"));
    assert!(srt.contains("2\n00:00:02,500 --> 00:00:06,500\nSecond cue without duration\n"));

    // VTT
    let vtt = export_entries(&entries, ExportFormat::Vtt, &opts).expect("vtt");
    assert!(vtt.starts_with("WEBVTT\n\n"));
    assert!(vtt.contains("00:00:00.000 --> 00:00:02.500\nHello \"world\", line one.\n"));
    assert!(vtt.contains("00:00:02.500 --> 00:00:06.500\nSecond cue without duration\n"));

    // File export helper
    let dir = TempDir::new().expect("tempdir");
    let out_file = dir.path().join("exports").join("history.vtt");
    export_entries_to_file(&entries, ExportFormat::Vtt, &opts, &out_file).expect("write file");
    assert_eq!(std::fs::read_to_string(&out_file).expect("read"), vtt);

    // Preview text helper
    assert_eq!(preview_text("   "), "Empty transcript");
    let long = format!("{} tailword", "word ".repeat(25));
    let preview = preview_text(&long);
    assert!(preview.ends_with("..."));
    assert!(preview.len() <= 103);
}

// =============================================================================
// 6. Legacy `transcription_history.json` Import
// =============================================================================

#[test]
fn legacy_history_json_import_is_safe_idempotent_and_indexed() {
    let db = Database::in_memory().expect("in-memory");
    let history = HistoryRepository::new(db);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("transcription_history.json");

    let payload = r#"{
        "entries": [
            {
                "id": "legacy-1",
                "text": "Polished legacy sentence.",
                "raw_text": "uh polished legacy sentence",
                "timestamp": "2025-11-10T09:15:00+00:00",
                "model": "parakeet",
                "audio_file": "recording_20251110_091500.wav",
                "audio_duration": 4.25,
                "transcription_time": 0.42,
                "file_size": 136000,
                "cleanup_level": "medium",
                "cleanup_provider": "openai",
                "cleanup_model": "gpt-4o-mini",
                "source_name": "Quick Record",
                "app_name": "Notepad",
                "language": "en"
            },
            "not-an-object-should-be-skipped",
            {
                "id": "legacy-2",
                "text": "Uploaded podcast transcript",
                "timestamp": "2025-11-11T12:00:00",
                "model": "api_whisper",
                "source_name": "episode01.mp3"
            }
        ]
    }"#;
    std::fs::write(&json_path, payload).expect("write legacy json");

    let report = history
        .import_legacy_json_file(&json_path, &LegacyImportOptions::default())
        .expect("import");
    assert_eq!(report.imported, 2);
    assert_eq!(report.updated, 0);
    assert_eq!(report.skipped, 1);
    assert_eq!(report.errors.len(), 1);
    assert!(report.backup_path.is_some());
    assert!(!json_path.exists());
    assert!(dir.path().join("transcription_history.json.bak").exists());

    let e1 = history.get("legacy-1").expect("get").expect("present");
    assert_eq!(e1.raw_text, "uh polished legacy sentence");
    assert_eq!(
        e1.cleaned_text.as_deref(),
        Some("Polished legacy sentence.")
    );
    assert_eq!(e1.duration_ms, Some(4_250));
    assert_eq!(e1.source, "dictation");
    assert_eq!(
        e1.audio_path.as_deref(),
        Some("recording_20251110_091500.wav")
    );
    assert!(e1.metadata_json.as_deref().unwrap().contains("file_size"));
    assert_eq!(
        serde_json::to_value(e1.details()).unwrap(),
        serde_json::json!({
            "transcriptionMs": 420,
            "fileSizeBytes": 136000,
            "cleanupLevel": "medium",
            "cleanupProvider": "openai",
            "cleanupModel": "gpt-4o-mini",
        })
    );

    let e2 = history.get("legacy-2").expect("get").expect("present");
    assert_eq!(e2.source, "file");
    assert_eq!(e2.details(), None);

    // FTS5 indexed imported entries automatically
    let hits = history
        .search("podcast", &HistoryFilter::default(), false)
        .expect("search imported");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.id, "legacy-2");

    // Re-importing with overwrite_existing=false skips existing IDs
    let dup = history
        .import_legacy_json_str(
            payload,
            &LegacyImportOptions {
                overwrite_existing: false,
                rename_to_bak: false,
            },
        )
        .expect("reimport skip");
    assert_eq!(dup.imported, 0);
    assert_eq!(dup.skipped, 3);

    // Re-importing with overwrite_existing=true updates existing IDs
    let upd = history
        .import_legacy_json_str(
            payload,
            &LegacyImportOptions {
                overwrite_existing: true,
                rename_to_bak: false,
            },
        )
        .expect("reimport overwrite");
    assert_eq!(upd.updated, 2);
    assert_eq!(upd.skipped, 1);
}

// =============================================================================
// 7. Stats Repository (Aggregations, WPM, Saved Time, Streaks, Survival)
// =============================================================================

#[test]
fn stats_recording_aggregations_streaks_and_history_independence() {
    let db = Database::in_memory().expect("in-memory");
    let history = HistoryRepository::new(db.clone());
    let stats = StatsRepository::new(db);

    // CJK-aware word count check
    assert_eq!(count_words("hello world 東京テスト"), 7);

    let day1 = Utc.with_ymd_and_hms(2026, 8, 1, 9, 0, 0).unwrap();
    let day2 = Utc.with_ymd_and_hms(2026, 8, 2, 10, 0, 0).unwrap();
    let day3 = Utc.with_ymd_and_hms(2026, 8, 3, 11, 0, 0).unwrap();
    // Gap on Aug 4, then active Aug 5 and Aug 6
    let day5 = Utc.with_ymd_and_hms(2026, 8, 5, 14, 0, 0).unwrap();
    let day6 = Utc.with_ymd_and_hms(2026, 8, 6, 15, 0, 0).unwrap();

    let h = history
        .insert(NewHistoryEntry {
            id: Some("hist-stat-1".to_owned()),
            created_at: Some(day1),
            raw_text: "one two three four".to_owned(),
            duration_ms: Some(3_000),
            app_name: Some("VS Code".to_owned()),
            ..Default::default()
        })
        .expect("hist");

    // Explicit stats recording is idempotent per entry_id
    let rec1 = stats
        .record(StatRecordInput::from_history_entry(&h))
        .expect("record 1");
    assert!(rec1.is_some());
    let rec1_dup = stats
        .record(StatRecordInput::from_history_entry(&h))
        .expect("dup record");
    assert!(rec1_dup.is_none());

    // Clearing history does NOT delete stats!
    history.clear_all().expect("clear history");
    assert_eq!(
        stats
            .list(&StatsFilter::default())
            .expect("still there")
            .len(),
        1
    );

    // Add more records across days and apps
    for (ts, words, chars, dur_ms, app) in [
        (day2, 120, 620, 60_000, "VS Code"), // 120 WPM
        (day3, 80, 410, 30_000, "Slack"),    // 160 WPM
        (day5, 60, 300, 30_000, "Slack"),    // 120 WPM
        (day6, 20, 100, 500, "Browser"),     // < 1s -> excluded from pace WPM
    ] {
        stats
            .record(StatRecordInput {
                recorded_at: Some(ts),
                entry_kind: "dictation".to_owned(),
                word_count: words,
                final_word_count: words,
                char_count: chars,
                duration_ms: dur_ms,
                app_name: Some(app.to_owned()),
                ..Default::default()
            })
            .expect("record");
    }

    // Evaluate streaks on Aug 7 (yesterday Aug 6 was active -> streak still alive at 2 days!)
    let today = NaiveDate::from_ymd_opt(2026, 8, 7).unwrap();
    let summary = stats
        .summary(&StatsFilter::default(), today, 5)
        .expect("summary");

    assert_eq!(summary.total_entries, 5);
    assert_eq!(summary.total_words, 4 + 120 + 80 + 60 + 20);
    assert_eq!(summary.per_day.len(), 5);
    assert_eq!(summary.streak.current_days, 2);
    assert_eq!(summary.streak.longest_days, 3);
    assert!(!summary.streak.dictated_today);
    assert_eq!(summary.next_milestone, 1_000);

    // WPM: pace words = 4+120+80+60 = 264, pace ms = 3000+60000+30000+30000 = 123000ms (2.05 min) -> ~128.8 WPM
    assert_eq!(summary.average_wpm, compute_wpm(264, 123_000));
    assert!(summary.average_wpm > 120.0);
    assert_eq!(
        summary.estimated_minutes_saved,
        compute_minutes_saved(summary.total_words, summary.average_wpm)
    );
    assert!(summary.estimated_minutes_saved > 0.0);

    // Top apps ordered by word count: Slack (140) > VS Code (124) > Browser (20)
    assert_eq!(summary.per_app[0].app_name, "Slack");
    assert_eq!(summary.per_app[0].words, 140);
    assert_eq!(summary.per_app[1].app_name, "VS Code");
    assert_eq!(summary.per_app[1].words, 124);

    // Milestones & saved-time edge cases
    assert_eq!(compute_minutes_saved(100, 35.0), 0.0);
    assert_eq!(next_milestone(999), 1_000);
    assert_eq!(next_milestone(1_000), 5_000);
    assert_eq!(next_milestone(1_000_000), 2_000_000);

    // Reset clears stats cleanly
    assert_eq!(stats.reset().expect("reset"), 5);
    assert!(
        stats
            .list(&StatsFilter::default())
            .expect("empty")
            .is_empty()
    );
}

// =============================================================================
// 8. Personalize Repositories (Dictionary, Snippets, Cleanup Rules, App Styles)
// =============================================================================

#[test]
fn personalize_dictionary_snippets_rules_and_app_styles() {
    let db = Database::in_memory().expect("in-memory");
    let personalize = PersonalizeRepository::new(db);

    // --- Dictionary ---
    let dict = personalize.dictionary();
    let d1 = dict
        .add(NewDictionaryTerm {
            phrase: "open whisper".to_owned(),
            replacement: "OpenWhisper".to_owned(),
            case_sensitive: false,
            starred: true,
            notes: Some("100% product_name".to_owned()),
            ..Default::default()
        })
        .expect("add dict 1");

    // Case-insensitive duplicate rejected
    let dup = dict.add(NewDictionaryTerm {
        phrase: "OPEN WHISPER".to_owned(),
        replacement: "OpenWhisper".to_owned(),
        ..Default::default()
    });
    assert!(matches!(dup, Err(DbError::Duplicate { .. })));

    // Two distinct case-sensitive variants coexist
    let d2 = dict
        .add(NewDictionaryTerm {
            phrase: "API".to_owned(),
            replacement: "API".to_owned(),
            case_sensitive: true,
            ..Default::default()
        })
        .expect("add cs 1");
    let d3 = dict
        .add(NewDictionaryTerm {
            phrase: "api".to_owned(),
            replacement: "api_v2".to_owned(),
            case_sensitive: true,
            ..Default::default()
        })
        .expect("add cs 2");
    assert_ne!(d2.id, d3.id);

    // Search escapes LIKE wildcards (`100%` and `_` are literal)
    let found = dict.search("100% product_name").expect("search dict");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, d1.id);

    let updated_d1 = dict
        .update(
            &d1.id,
            DictionaryTermUpdate {
                replacement: Some("RustyWhisper RS".to_owned()),
                ..Default::default()
            },
        )
        .expect("update dict");
    assert_eq!(updated_d1.replacement, "RustyWhisper RS");
    assert!(dict.delete(&d3.id).expect("delete dict"));

    // --- Snippets ---
    let snippets = personalize.snippets();
    let s1 = snippets
        .add(NewSnippet {
            trigger: "My Email".to_owned(),
            expansion: "dev@example.com".to_owned(),
            enabled: true,
            formatted: false,
            notes: Some("Personal email".to_owned()),
        })
        .expect("add snippet");
    assert_eq!(
        snippets
            .find_by_trigger("  my   email ")
            .expect("find")
            .unwrap()
            .id,
        s1.id
    );
    assert!(matches!(
        snippets.add(NewSnippet {
            trigger: "my email".to_owned(),
            expansion: "other@example.com".to_owned(),
            ..Default::default()
        }),
        Err(DbError::Duplicate { .. })
    ));

    snippets.set_enabled(&s1.id, false).expect("disable");
    assert!(snippets.list(true).expect("enabled only").is_empty());
    assert_eq!(snippets.list(false).expect("all snippets").len(), 1);
    snippets
        .update(
            &s1.id,
            SnippetUpdate {
                expansion: Some("updated@example.com".to_owned()),
                enabled: Some(true),
                ..Default::default()
            },
        )
        .expect("update snippet");
    assert_eq!(snippets.list(true).expect("re-enabled").len(), 1);
    assert!(snippets.delete(&s1.id).expect("delete snippet"));

    // --- Cleanup Rules ---
    let rules = personalize.cleanup_rules();
    let r_low = rules
        .add(NewCleanupRule {
            name: "Late rule".to_owned(),
            instruction: Some("Keep bullet lists compact".to_owned()),
            priority: 20,
            ..Default::default()
        })
        .expect("r_low");
    let r_high = rules
        .add(NewCleanupRule {
            name: "Slack rule".to_owned(),
            pattern: Some("btw".to_owned()),
            replacement: Some("by the way".to_owned()),
            priority: 5,
            app_scope: Some("Slack".to_owned()),
            ..Default::default()
        })
        .expect("r_high");
    let r_other = rules
        .add(NewCleanupRule {
            name: "Mail rule".to_owned(),
            instruction: Some("Use formal sign-off".to_owned()),
            priority: 1,
            app_scope: Some("Outlook".to_owned()),
            ..Default::default()
        })
        .expect("r_other");

    let all_rules = rules.list(true).expect("list rules");
    assert_eq!(all_rules[0].id, r_other.id);
    assert_eq!(all_rules[1].id, r_high.id);
    assert_eq!(all_rules[2].id, r_low.id);

    let slack_rules = rules.list_for_app("slack").expect("slack rules");
    assert_eq!(slack_rules.len(), 2); // Slack rule + global Late rule
    assert_eq!(slack_rules[0].id, r_high.id);
    assert_eq!(slack_rules[1].id, r_low.id);

    rules
        .update(
            &r_low.id,
            CleanupRuleUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .expect("disable rule");
    assert_eq!(rules.list_for_app("slack").expect("after disable").len(), 1);
    assert!(rules.delete(&r_other.id).expect("delete rule"));

    // --- App Style Overrides ---
    let styles = personalize.app_styles();
    let st1 = styles
        .upsert(UpsertAppStyle {
            app_pattern: "Slack".to_owned(),
            category: "work".to_owned(),
            tone: "casual".to_owned(),
            custom_prompt: Some("Keep it concise".to_owned()),
            enabled: true,
        })
        .expect("upsert style");

    // Upserting same pattern (different case) updates in place.
    let st1_updated = styles
        .upsert(UpsertAppStyle {
            app_pattern: "slack".to_owned(),
            category: "work".to_owned(),
            tone: "very_casual".to_owned(),
            custom_prompt: None,
            enabled: true,
        })
        .expect("upsert update");
    assert_eq!(st1_updated.id, st1.id);
    assert_eq!(st1_updated.tone, "very_casual");

    assert!(styles.find_for_app("SLACK").expect("find").is_some());
    assert!(
        styles
            .upsert(UpsertAppStyle {
                app_pattern: "BadApp".to_owned(),
                category: "invalid_cat".to_owned(),
                tone: "formal".to_owned(),
                ..Default::default()
            })
            .is_err()
    );
    assert!(styles.delete_by_pattern("Slack").expect("delete style"));
    assert!(styles.find_for_app("Slack").expect("gone").is_none());
}

// =============================================================================
// 9. Meetings Persistence & FTS5 Search Across Transcripts and Notes
// =============================================================================

#[test]
fn meetings_full_lifecycle_and_fts5_search_without_orphans() {
    let db = Database::in_memory().expect("in-memory");
    let meetings = MeetingsRepository::new(db);

    let m1 = meetings
        .create(NewMeeting {
            title: "Q3 Architecture Review".to_owned(),
            notes: "Discussed SQLite FTS5 indexing strategy and telemetry budget.".to_owned(),
            summary: "Approved Rust rewrite with rusqlite bundled WAL.".to_owned(),
            tags: vec!["architecture".to_owned()],
            ..Default::default()
        })
        .expect("m1");

    let m2 = meetings
        .create(NewMeeting {
            title: "Weekly Standup".to_owned(),
            notes: "Routine sprint check-in".to_owned(),
            ..Default::default()
        })
        .expect("m2");

    // Speakers & propagation on rename
    let alice = meetings
        .upsert_speaker(UpsertSpeaker {
            meeting_id: m1.id.clone(),
            speaker_key: "speaker_0".to_owned(),
            display_name: "Speaker 1".to_owned(),
            role: "host".to_owned(),
            is_provisional: true,
            color: Some("#4f46e5".to_owned()),
        })
        .expect("alice");

    let segs = meetings
        .add_segments_batch(vec![
            NewMeetingSegment {
                meeting_id: m1.id.clone(),
                seq: 1,
                channel: Some("mic".to_owned()),
                start_ms: 0,
                end_ms: 4_000,
                text: "Let's finalize the FTS5 tokenizer for Japanese and English.".to_owned(),
                speaker_id: Some(alice.id.clone()),
                ..Default::default()
            },
            NewMeetingSegment {
                meeting_id: m1.id.clone(),
                seq: 2,
                channel: Some("loopback".to_owned()),
                start_ms: 4_200,
                end_ms: 9_000,
                text: "Agreed, unicode61 handles punctuation safely.".to_owned(),
                speaker_label: Some("Bob".to_owned()),
                ..Default::default()
            },
        ])
        .expect("segments");
    assert_eq!(segs.len(), 2);
    assert_eq!(segs[0].speaker_label.as_deref(), Some("Speaker 1"));

    // Rename speaker propagates to segments and updates FTS5 speaker_label!
    let renamed_alice = meetings
        .rename_speaker(&alice.id, "Alice Chen")
        .expect("rename speaker");
    assert!(!renamed_alice.is_provisional);
    let refreshed_segs = meetings.list_segments(&m1.id).expect("list segs");
    assert_eq!(
        refreshed_segs[0].speaker_label.as_deref(),
        Some("Alice Chen")
    );

    // Insights
    let insight = meetings
        .add_insight(NewMeetingInsight {
            meeting_id: m1.id.clone(),
            kind: "decision".to_owned(),
            title: "Use FTS5 external content tables".to_owned(),
            content: "Explicit child deletes prevent orphaned FTS5 entries.".to_owned(),
            confidence: Some(0.95),
            ..Default::default()
        })
        .expect("insight");
    assert_eq!(
        meetings
            .list_insights(&m1.id, Some("decision"))
            .expect("list insights")
            .len(),
        1
    );
    meetings
        .update_insight(&insight.id, None, None, Some("confirmed"))
        .expect("confirm insight");

    // Cards (upsert increments revision)
    let card_v1 = meetings
        .upsert_card(UpsertMeetingCard {
            meeting_id: m1.id.clone(),
            card_type: "actions".to_owned(),
            title: "Action Items".to_owned(),
            body: "Implement FTS5 benchmarks before release.".to_owned(),
            pinned: true,
            ..Default::default()
        })
        .expect("card v1");
    assert_eq!(card_v1.revision, 1);

    let card_v2 = meetings
        .upsert_card(UpsertMeetingCard {
            id: Some(card_v1.id.clone()),
            meeting_id: m1.id.clone(),
            card_type: "actions".to_owned(),
            title: "Action Items".to_owned(),
            body: "Implement FTS5 benchmarks and telemetry dashboards.".to_owned(),
            pinned: true,
            ..Default::default()
        })
        .expect("card v2");
    assert_eq!(card_v2.revision, 2);
    assert_eq!(meetings.list_cards(&m1.id).expect("cards").len(), 1);

    // Questions (open -> resolved, dismissed)
    let q1 = meetings
        .add_question(NewMeetingQuestion {
            meeting_id: m1.id.clone(),
            question: "Do we support online SQLite backups?".to_owned(),
            suggested_answer: Some("Yes, via sqlite3_backup API.".to_owned()),
            ..Default::default()
        })
        .expect("q1");
    let q2 = meetings
        .add_question(NewMeetingQuestion {
            meeting_id: m1.id.clone(),
            question: "Should we drop legacy v1 tables?".to_owned(),
            ..Default::default()
        })
        .expect("q2");
    assert_eq!(
        meetings
            .list_questions(&m1.id, Some("open"))
            .expect("open")
            .len(),
        2
    );

    let resolved = meetings
        .resolve_question(
            &q1.id,
            "Yes, via rusqlite backup module.",
            "user",
            Some(1.0),
            Some("Alice"),
        )
        .expect("resolve");
    assert_eq!(resolved.status, "resolved");
    assert!(resolved.resolved_at.is_some());

    let dismissed = meetings
        .dismiss_question(&q2.id, Some("Alice"))
        .expect("dismiss");
    assert_eq!(dismissed.status, "dismissed");

    // End meeting & list filter by status
    let ended = meetings.end_meeting(&m1.id, None).expect("end");
    assert_eq!(ended.status, "completed");
    assert!(ended.ended_at.is_some());
    assert_eq!(
        meetings
            .list(&MeetingFilter {
                status: Some("completed".to_owned()),
                ..Default::default()
            })
            .expect("completed list")
            .len(),
        1
    );

    // Unified FTS5 search across segments, notes, insights, and cards!
    let all_fts = meetings
        .search_all("FTS5", &MeetingSearchOptions::default())
        .expect("search_all");
    let kinds: Vec<MeetingSearchKind> = all_fts.iter().map(|h| h.kind).collect();
    assert!(kinds.contains(&MeetingSearchKind::Segment));
    assert!(kinds.contains(&MeetingSearchKind::MeetingNotes));
    assert!(kinds.contains(&MeetingSearchKind::Insight));
    assert!(kinds.contains(&MeetingSearchKind::Card));

    // Excluding m1 yields zero hits for "FTS5"
    let excluded = meetings
        .search_all(
            "FTS5",
            &MeetingSearchOptions {
                exclude_meeting_id: Some(m1.id.clone()),
                ..Default::default()
            },
        )
        .expect("excluded");
    assert!(excluded.is_empty());

    // Search by renamed speaker label finds segment
    let by_speaker = meetings
        .search_transcripts("Alice Chen", &MeetingSearchOptions::default())
        .expect("search speaker");
    assert_eq!(by_speaker.len(), 1);
    assert_eq!(by_speaker[0].speaker_label.as_deref(), Some("Alice Chen"));

    // Deleting m1 must delete all child rows AND leave zero orphaned FTS5 entries!
    assert!(meetings.delete(&m1.id).expect("delete m1"));
    assert!(meetings.get(&m1.id).expect("gone").is_none());
    assert!(
        meetings
            .list_segments(&m1.id)
            .expect("segs gone")
            .is_empty()
    );
    assert!(
        meetings
            .list_insights(&m1.id, None)
            .expect("insights gone")
            .is_empty()
    );
    assert!(meetings.list_cards(&m1.id).expect("cards gone").is_empty());
    assert!(
        meetings
            .list_questions(&m1.id, None)
            .expect("qs gone")
            .is_empty()
    );
    assert!(
        meetings
            .search_all("FTS5", &MeetingSearchOptions::default())
            .expect("no FTS orphans")
            .is_empty()
    );

    // Unrelated meeting m2 remains intact
    assert!(meetings.get(&m2.id).expect("m2 intact").is_some());
}

#[test]
fn fts5_bm25_ranks_title_and_density_and_meeting_segment_edits_sync() {
    let db = Database::in_memory().expect("in-memory");
    let history = HistoryRepository::new(db.clone());
    let meetings = MeetingsRepository::new(db);

    let weak = history
        .insert(NewHistoryEntry {
            id: Some("weak".to_owned()),
            raw_text: "General notes mentioning telemetry once at the very end of a long note."
                .to_owned(),
            ..Default::default()
        })
        .expect("weak");
    let strong = history
        .insert(NewHistoryEntry {
            id: Some("strong".to_owned()),
            title: Some("Telemetry Spec".to_owned()),
            raw_text: "Telemetry pipeline telemetry metrics telemetry budget.".to_owned(),
            ..Default::default()
        })
        .expect("strong");

    let hits = history
        .search("telemetry", &HistoryFilter::default(), false)
        .expect("rank search");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].entry.id, strong.id);
    assert_eq!(hits[1].entry.id, weak.id);
    assert!(hits[0].rank < hits[1].rank);

    // Meeting segment text update + speaker assignment syncs FTS5
    let m = meetings
        .create(NewMeeting {
            title: "Design Sync".to_owned(),
            ..Default::default()
        })
        .expect("meeting");
    let spk = meetings
        .upsert_speaker(UpsertSpeaker {
            meeting_id: m.id.clone(),
            speaker_key: "mic".to_owned(),
            display_name: "Dana".to_owned(),
            role: "host".to_owned(),
            is_provisional: false,
            color: None,
        })
        .expect("spk");
    let seg = meetings
        .add_segment(NewMeetingSegment {
            meeting_id: m.id.clone(),
            seq: 1,
            start_ms: 0,
            end_ms: 1_500,
            text: "Initial draft wording".to_owned(),
            ..Default::default()
        })
        .expect("seg");

    let edited = meetings
        .update_segment_text(&seg.id, "Finalized consensus wording")
        .expect("edit seg");
    assert_eq!(edited.text, "Finalized consensus wording");
    let assigned = meetings
        .assign_segment_speaker(&seg.id, Some(&spk.id), None, true)
        .expect("assign speaker");
    assert_eq!(assigned.speaker_label.as_deref(), Some("Dana"));
    assert!(assigned.speaker_pinned);

    assert!(
        meetings
            .search_transcripts("Initial", &MeetingSearchOptions::default())
            .expect("old text gone")
            .is_empty()
    );
    let found = meetings
        .search_transcripts("Finalized Dana", &MeetingSearchOptions::default())
        .expect("updated text & speaker");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].item_id, seg.id);
}

#[test]
fn desktop_cards_match_corrected_text_and_visible_content_without_returning_transcripts() {
    let repo = MeetingsRepository::new(Database::in_memory().unwrap());
    let meeting = repo
        .create(NewMeeting {
            title: "Design meeting".into(),
            status: Some("ended".into()),
            state_json: Some(
                serde_json::json!({
                        "topic": {"current": "Session topic"},
                        "term_corrections": [{"heard":"Red hill", "replacement":"Redhill"}],
                "meeting_brief": "Release to production",
                        "cards": {"user_notes":[
                            {"status":"removed","text":"hiddenTombstone"},
                            {"status":"active","text":"Visible quote"},
                            {"data":{"kind":"occurrence_correction","replacement":"inactiveChange"}}
                        ]},
                    })
                .to_string(),
            ),
            ..Default::default()
        })
        .unwrap();
    let query = |q| {
        repo.desktop_overviews_search(101, 0, ow_db::OriginFilter::All, q)
            .unwrap()
            .pop()
            .unwrap()
    };
    assert_eq!(query("").preview_text, "Session topic");
    repo.add_segments_batch(vec![
        NewMeetingSegment {
            meeting_id: meeting.id.clone(),
            seq: 2,
            start_ms: 2000,
            end_ms: 3000,
            text: "Red hill 62%_target".into(),
            ..Default::default()
        },
        NewMeetingSegment {
            meeting_id: meeting.id.clone(),
            seq: 1,
            start_ms: 500,
            end_ms: 1500,
            text: format!("Red hill {}", "Ä".repeat(100)),
            ..Default::default()
        },
    ])
    .unwrap();
    let card = query("redhill 62%_");
    assert!(card.content_match);
    assert!(card.meeting.state_json.is_none());
    assert_eq!(card.preview_text, format!("Redhill {}…", "Ä".repeat(92)));
    for needle in [
        "RED HILL",
        "visible quote",
        "session topic",
        "ended",
        "release to production",
    ] {
        assert!(query(needle).content_match, "{needle}");
    }
    for needle in ["hiddenTombstone", "inactiveChange", "62%ztarget", ""] {
        assert!(!query(needle).content_match, "{needle}");
    }
}

#[test]
fn reader_batch_reindexes_each_corrected_turn_once() {
    use ow_db::meetings::{SegmentAssignment, SegmentEdit, TranscriptChange};

    let db = Database::in_memory().unwrap();
    let repo = MeetingsRepository::new(db.clone());
    let meeting = repo
        .create(NewMeeting {
            title: "Four hours".into(),
            status: Some("ended".into()),
            ..Default::default()
        })
        .unwrap();
    let lines = repo
        .add_segments_batch(
            (0..2400)
                .map(|seq| NewMeetingSegment {
                    meeting_id: meeting.id.clone(),
                    seq,
                    start_ms: seq * 6000,
                    end_ms: (seq + 1) * 6000,
                    text: format!("Original {seq}"),
                    speaker_label: Some("Alex".into()),
                    ..Default::default()
                })
                .collect(),
        )
        .unwrap();
    // Observe the exact columns watched by the FTS trigger without a timing threshold.
    db.with_conn(|conn| {
        conn.execute_batch(
            "CREATE TEMP TABLE edited_turns (id TEXT);
             CREATE TEMP TRIGGER count_updates AFTER UPDATE OF text, speaker_label ON meeting_segments
             BEGIN INSERT INTO edited_turns VALUES (new.id); END;"
        )?;
        Ok(())
    }).unwrap();
    let edits: Vec<_> = lines
        .iter()
        .map(|line| SegmentEdit {
            id: line.id.clone(),
            text: (line.seq != 0).then(|| format!("Corrected {}", line.seq)),
            speaker: (line.seq != 1).then(|| SegmentAssignment {
                key: None,
                label: Some("Pat".into()),
                pinned: true,
                was_pinned: false,
            }),
        })
        .collect();
    repo.write_state_and_segments(
        &meeting.id,
        None,
        &meeting.status,
        None,
        None,
        None,
        "{}",
        &[],
        &[],
        TranscriptChange::ReaderEdit {
            previous: &meeting,
            edits: &edits,
        },
    )
    .unwrap();
    let updates: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row("SELECT count(*) FROM edited_turns", [], |row| row.get(0))?)
        })
        .unwrap();
    assert_eq!(updates, 2400);
    for (query, index) in [
        ("Original Pat", 0),
        ("Corrected Alex", 1),
        ("Corrected Pat 2399", 2399),
    ] {
        let hits = repo
            .search_transcripts(query, &MeetingSearchOptions::default())
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].item_id, lines[index].id);
    }
}

#[test]
fn legacy_import_supports_bare_array_and_rejects_invalid_root() {
    let db = Database::in_memory().expect("in-memory");
    let history = HistoryRepository::new(db);

    let bare = r#"[
        {"id": "arr-1", "text": "Bare array entry", "timestamp": "2026-01-01T00:00:00Z"}
    ]"#;
    let rep = history
        .import_legacy_json_str(bare, &LegacyImportOptions::default())
        .expect("bare array");
    assert_eq!(rep.imported, 1);
    assert!(history.get("arr-1").expect("get").is_some());

    let bad = history.import_legacy_json_str("42", &LegacyImportOptions::default());
    assert!(matches!(bad, Err(DbError::InvalidLegacyJson(_))));
}

#[test]
fn correction_badges_can_be_imported_after_the_original_list_without_reimporting_terms() {
    use ow_core::domain::DictionaryEntry;
    let db = Database::in_memory().unwrap();
    let repo = ow_db::PersonalizeRepository::new(db.clone());
    let words = [DictionaryEntry {
        id: "original".into(),
        term: "Ksenia".into(),
        heard: vec![],
        learned: true,
        new: true,
        protected: false,
        starred: false,
    }];
    assert_eq!(repo.import_python_lists(&words, &[]).unwrap(), (1, 0));
    // Simulate a profile opened by a version that predated correction review.
    db.with_conn(|conn| {
        conn.execute_batch(
            "DELETE FROM python_list_imports WHERE collection='dictation_dictionary_reviews';
             DROP TRIGGER dictionary_review_after_edit;
             DROP TABLE dictionary_reviews;",
        )?;
        Ok(())
    })
    .unwrap();
    let dictionary = repo.dictionary();
    assert!(dictionary.pending_corrections().unwrap().is_empty());
    assert_eq!(repo.import_python_lists(&words, &[]).unwrap(), (0, 0));
    assert!(
        dictionary
            .pending_corrections()
            .unwrap()
            .contains("original")
    );
    assert_eq!(dictionary.keep_corrections().unwrap(), 1);
    assert_eq!(repo.import_python_lists(&words, &[]).unwrap(), (0, 0));
    assert!(!dictionary.undo_correction("original").unwrap());
    assert_eq!(dictionary.list().unwrap().len(), 1);
}

#[test]
fn python_lists_are_imported_once_and_keep_local_edits_and_deletions() {
    use ow_core::domain::{DictionaryEntry, SnippetEntry};
    let db = Database::in_memory().unwrap();
    let repo = ow_db::PersonalizeRepository::new(db.clone());
    let words = [DictionaryEntry {
        id: "python-word".into(),
        term: "OpenWhisper".into(),
        heard: vec!["open whisper".into(), "open wisper".into()],
        learned: false,
        new: false,
        protected: true,
        starred: true,
    }];
    let snippets = [SnippetEntry {
        id: "python-snippet".into(),
        trigger: "my name".into(),
        text: "**Alex**".into(),
        formatted: true,
    }];
    assert_eq!(repo.import_python_lists(&words, &snippets).unwrap(), (1, 1));
    let word = repo.dictionary().get("python-word").unwrap().unwrap();
    assert!(word.starred && word.protected);
    assert_eq!(word.phrase, "open whisper, open wisper");
    assert!(
        repo.snippets()
            .get("python-snippet")
            .unwrap()
            .unwrap()
            .formatted
    );
    assert!(
        repo.dictionary()
            .learn_spelling("openwhisper", false)
            .unwrap()
            .is_none()
    );
    let learned = repo
        .dictionary()
        .learn_spelling("Ksenia", false)
        .unwrap()
        .unwrap();
    assert!(learned.learned && !learned.protected);
    let protected = repo
        .dictionary()
        .learn_spelling("Ksenia", true)
        .unwrap()
        .unwrap();
    assert_eq!(protected.id, learned.id);
    assert!(protected.protected);
    repo.dictionary().delete("python-word").unwrap();
    repo.snippets().delete("python-snippet").unwrap();
    let reopened = ow_db::PersonalizeRepository::new(db);
    assert_eq!(
        reopened.import_python_lists(&words, &snippets).unwrap(),
        (0, 0)
    );
    assert!(reopened.dictionary().get("python-word").unwrap().is_none());
    assert!(reopened.snippets().list(false).unwrap().is_empty());
}
