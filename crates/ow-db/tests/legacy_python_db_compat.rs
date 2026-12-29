//! Regression tests verifying seamless, non-destructive compatibility when
//! explicitly migrating staged Python OpenWhisper (schema v12, v18 /
//! 2.8.92, and v23) SQLite databases.
//!
//! All tests construct synthetic databases in temporary directories — they never
//! touch any user profile or real `%LOCALAPPDATA%\OpenWhisper` files.

use chrono::{NaiveDate, Utc};
use ow_db::{
    AnnotationInput, BackupCreateOptions, Database, HistoryFilter, HistoryRepository,
    HistoryUpdate, LATEST_SCHEMA_VERSION, MeetingFilter, MeetingSearchKind, MeetingSearchOptions,
    MeetingsRepository, NewCleanupRule, NewDictionaryTerm, NewHistoryEntry, NewMeeting,
    NewMeetingInsight, NewMeetingQuestion, NewMeetingSegment, NewSnippet, PersonalizeRepository,
    StatRecordInput, StatsFilter, StatsRepository, UpsertAppStyle, UpsertMeetingCard,
    UpsertSpeaker, create_backup, validate_backup,
};
use rusqlite::Connection;
use tempfile::TempDir;

mod common;
use common::migrate_fixture;

/// Exact SQLite schema v18 DDL produced by Python OpenWhisper 2.8.92
/// (`services/storage/models.py` + `services/storage/database.py` + `fiorivoce_cpp/src/db/schema.cpp`).
const PYTHON_OPENWHISPER_V18_DDL: &str = r#"
CREATE TABLE schema_version (
    version INTEGER NOT NULL,
    PRIMARY KEY (version)
);

CREATE TABLE transcription_history (
    id VARCHAR NOT NULL,
    text TEXT NOT NULL,
    raw_text TEXT,
    timestamp VARCHAR NOT NULL,
    model VARCHAR NOT NULL,
    audio_file VARCHAR,
    transcription_time FLOAT,
    audio_duration FLOAT,
    file_size INTEGER,
    cleanup_provider VARCHAR,
    cleanup_model VARCHAR,
    source_name VARCHAR,
    title VARCHAR,
    origin_device_id VARCHAR,
    origin_device_name VARCHAR,
    app_id VARCHAR,
    app_name VARCHAR,
    app_category VARCHAR,
    cleanup_level VARCHAR,
    entry_kind VARCHAR,
    cleaned_text TEXT,
    language VARCHAR,
    PRIMARY KEY (id)
);
CREATE INDEX idx_history_timestamp ON transcription_history (timestamp);

CREATE TABLE dictation_stats (
    id INTEGER NOT NULL,
    entry_id VARCHAR,
    timestamp VARCHAR NOT NULL,
    entry_kind VARCHAR NOT NULL,
    app_name VARCHAR,
    app_category VARCHAR,
    cleanup_level VARCHAR,
    spoken_words INTEGER NOT NULL,
    final_words INTEGER NOT NULL,
    words_edited INTEGER NOT NULL,
    audio_seconds FLOAT,
    language VARCHAR,
    target VARCHAR,
    snippets INTEGER DEFAULT '0' NOT NULL,
    snippet_words INTEGER DEFAULT '0' NOT NULL,
    corrections INTEGER DEFAULT '0' NOT NULL,
    shots INTEGER DEFAULT '0' NOT NULL,
    PRIMARY KEY (id)
);
CREATE INDEX idx_dictation_stats_timestamp ON dictation_stats (timestamp);

CREATE TABLE meeting_sessions (
    id VARCHAR NOT NULL,
    title VARCHAR NOT NULL,
    status VARCHAR NOT NULL,
    started_at VARCHAR NOT NULL,
    ended_at VARCHAR,
    paused_total_s FLOAT NOT NULL,
    host_token VARCHAR NOT NULL,
    guest_token VARCHAR NOT NULL,
    cloud_enabled BOOLEAN NOT NULL,
    asr_model VARCHAR,
    asr_remote_json TEXT,
    agent_provider VARCHAR,
    agent_model VARCHAR,
    agent_endpoint_json TEXT,
    spool_dir VARCHAR NOT NULL,
    state_json TEXT,
    state_seq INTEGER NOT NULL,
    app_pid INTEGER,
    app_heartbeat_at VARCHAR,
    origin_device_id VARCHAR,
    origin_device_name VARCHAR,
    PRIMARY KEY (id)
);
CREATE INDEX idx_msessions_started ON meeting_sessions (started_at);

CREATE TABLE record_sync (
    kind VARCHAR NOT NULL,
    record_id VARCHAR NOT NULL,
    host_fingerprint VARCHAR NOT NULL,
    action VARCHAR NOT NULL,
    state VARCHAR NOT NULL,
    attempts INTEGER NOT NULL,
    last_error TEXT,
    content_digest VARCHAR,
    created_at VARCHAR NOT NULL,
    updated_at VARCHAR NOT NULL,
    PRIMARY KEY (kind, record_id)
);
CREATE INDEX idx_record_sync_state ON record_sync (state);

CREATE TABLE meeting_audio_chunks (
    id INTEGER NOT NULL,
    meeting_id VARCHAR NOT NULL,
    channel VARCHAR NOT NULL,
    seq INTEGER NOT NULL,
    file_path VARCHAR NOT NULL,
    start_s FLOAT NOT NULL,
    duration_s FLOAT NOT NULL,
    sample_rate INTEGER NOT NULL,
    asr_status VARCHAR NOT NULL,
    asr_attempts INTEGER NOT NULL,
    asr_error TEXT,
    PRIMARY KEY (id),
    CONSTRAINT uq_mchunks_seq UNIQUE (meeting_id, channel, seq),
    FOREIGN KEY(meeting_id) REFERENCES meeting_sessions (id) ON DELETE CASCADE
);
CREATE INDEX idx_mchunks_pending ON meeting_audio_chunks (meeting_id, asr_status);

CREATE TABLE meeting_agent_delivery_cursors (
    meeting_id VARCHAR NOT NULL,
    consumer VARCHAR NOT NULL,
    seq INTEGER NOT NULL,
    PRIMARY KEY (meeting_id, consumer),
    FOREIGN KEY(meeting_id) REFERENCES meeting_sessions (id) ON DELETE CASCADE
);

CREATE TABLE meeting_participants (
    id VARCHAR NOT NULL,
    meeting_id VARCHAR NOT NULL,
    display_name VARCHAR NOT NULL,
    kind VARCHAR NOT NULL,
    name_source VARCHAR NOT NULL,
    is_provisional BOOLEAN NOT NULL,
    created_at VARCHAR NOT NULL,
    updated_at VARCHAR NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(meeting_id) REFERENCES meeting_sessions (id) ON DELETE CASCADE
);

CREATE TABLE meeting_state_items (
    id VARCHAR NOT NULL,
    meeting_id VARCHAR NOT NULL,
    card VARCHAR NOT NULL,
    text TEXT NOT NULL,
    data_json TEXT,
    status VARCHAR NOT NULL,
    author_type VARCHAR NOT NULL,
    author_id VARCHAR,
    pinned BOOLEAN NOT NULL,
    revision INTEGER NOT NULL,
    evidence_json TEXT NOT NULL,
    created_at VARCHAR NOT NULL,
    updated_at VARCHAR NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(meeting_id) REFERENCES meeting_sessions (id) ON DELETE CASCADE
);
CREATE INDEX idx_mitems_meeting ON meeting_state_items (meeting_id);

CREATE TABLE meeting_questions (
    id VARCHAR NOT NULL,
    meeting_id VARCHAR NOT NULL,
    text TEXT NOT NULL,
    status VARCHAR NOT NULL,
    answer_text TEXT,
    answer_source VARCHAR,
    answer_confidence FLOAT,
    suggested_answer_text TEXT,
    suggested_confidence FLOAT,
    thread_json TEXT NOT NULL,
    evidence_json TEXT NOT NULL,
    asked_at VARCHAR NOT NULL,
    resolved_at VARCHAR,
    resolved_by VARCHAR,
    PRIMARY KEY (id),
    FOREIGN KEY(meeting_id) REFERENCES meeting_sessions (id) ON DELETE CASCADE
);

CREATE TABLE meeting_events (
    id INTEGER NOT NULL,
    meeting_id VARCHAR NOT NULL,
    seq INTEGER NOT NULL,
    ts VARCHAR NOT NULL,
    actor_type VARCHAR NOT NULL,
    actor_id VARCHAR,
    action VARCHAR NOT NULL,
    target_id VARCHAR,
    payload_json TEXT NOT NULL,
    inverse_json TEXT,
    PRIMARY KEY (id),
    FOREIGN KEY(meeting_id) REFERENCES meeting_sessions (id) ON DELETE CASCADE
);
CREATE INDEX idx_mevents_meeting ON meeting_events (meeting_id, seq);

CREATE TABLE meeting_segments (
    id VARCHAR NOT NULL,
    meeting_id VARCHAR NOT NULL,
    chunk_id INTEGER,
    channel VARCHAR NOT NULL,
    start_s FLOAT NOT NULL,
    end_s FLOAT NOT NULL,
    text TEXT NOT NULL,
    speaker_participant_id VARCHAR,
    speaker_source VARCHAR NOT NULL,
    speaker_pinned BOOLEAN NOT NULL,
    embedding BLOB,
    created_at VARCHAR NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(meeting_id) REFERENCES meeting_sessions (id) ON DELETE CASCADE,
    FOREIGN KEY(chunk_id) REFERENCES meeting_audio_chunks (id)
);
CREATE INDEX idx_msegments_time ON meeting_segments (meeting_id, start_s);

CREATE TABLE meeting_segment_delivery (
    seq INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    segment_id VARCHAR NOT NULL,
    meeting_id VARCHAR NOT NULL,
    UNIQUE (segment_id),
    FOREIGN KEY(segment_id) REFERENCES meeting_segments (id) ON DELETE CASCADE,
    FOREIGN KEY(meeting_id) REFERENCES meeting_sessions (id) ON DELETE CASCADE
);
CREATE INDEX idx_msegment_delivery_page ON meeting_segment_delivery (meeting_id, seq);

CREATE VIRTUAL TABLE meeting_segments_fts USING fts5(
    text, content='meeting_segments', content_rowid='rowid'
);
CREATE TRIGGER meeting_segments_fts_ai AFTER INSERT ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(rowid, text) VALUES (new.rowid, new.text);
END;
CREATE TRIGGER meeting_segments_fts_ad AFTER DELETE ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(meeting_segments_fts, rowid, text) VALUES ('delete', old.rowid, old.text);
END;
CREATE TRIGGER meeting_segments_fts_au AFTER UPDATE OF text ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(meeting_segments_fts, rowid, text) VALUES ('delete', old.rowid, old.text);
    INSERT INTO meeting_segments_fts(rowid, text) VALUES (new.rowid, new.text);
END;

CREATE TRIGGER meeting_segments_delivery_ai AFTER INSERT ON meeting_segments BEGIN
    INSERT INTO meeting_segment_delivery(segment_id, meeting_id)
    VALUES (new.id, new.meeting_id);
END;
"#;

fn populate_sample_python_v18_db(db_path: &std::path::Path) {
    let conn = Connection::open(db_path).expect("create synthetic v18 db");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("fk on");
    conn.execute_batch(PYTHON_OPENWHISPER_V18_DDL)
        .expect("apply exact v18 DDL");

    conn.execute("INSERT INTO schema_version (version) VALUES (18)", [])
        .expect("insert schema_version");

    // 1. Transcription history rows covering cleaned, uncleaned (raw_text NULL), and file upload.
    conn.execute_batch(
        r#"
        INSERT INTO transcription_history (
            id, text, raw_text, timestamp, model, audio_file, transcription_time,
            audio_duration, file_size, cleanup_provider, cleanup_model, source_name,
            title, origin_device_id, origin_device_name, app_id, app_name, app_category,
            cleanup_level, entry_kind, cleaned_text, language
        ) VALUES
        (
            'py-hist-1',
            'Ship the Rust rewrite by Friday.',
            'um ship the rust rewrite by friday',
            '2026-03-10T14:22:10+00:00',
            'parakeet-tdt-0.6b-v2',
            'recordings/rec_001.wav',
            0.42,
            4.25,
            136000,
            'openai',
            'gpt-4o-mini',
            'Quick Record',
            'Release Deadline',
            NULL,
            NULL,
            'code.exe',
            'VS Code',
            'work',
            'medium',
            'dictation',
            'Ship the Rust rewrite by Friday.',
            'en'
        ),
        (
            'py-hist-2',
            'Legacy uncleaned dictation with nebula telemetry',
            NULL,
            '2026-03-09T09:15:30.500000',
            'parakeet',
            'recordings/rec_002.wav',
            0.30,
            3.0,
            96000,
            NULL,
            NULL,
            'Quick Record',
            NULL,
            NULL,
            NULL,
            NULL,
            'Slack',
            'work',
            NULL,
            NULL,
            NULL,
            'en'
        ),
        (
            'py-hist-3',
            'Uploaded interview transcript about 東京 architecture',
            NULL,
            '2026-03-08T18:00:00Z',
            'whisper-large-v3',
            'recordings/interview.wav',
            5.10,
            120.5,
            3856000,
            NULL,
            NULL,
            'interview.mp3',
            'Tokyo Interview',
            NULL,
            NULL,
            NULL,
            NULL,
            NULL,
            NULL,
            NULL,
            NULL,
            'ja'
        );
        "#,
    )
    .expect("seed transcription_history");

    // 2. Dictation stats rows (including walkthrough + duplicate/empty entry_id marker rows).
    conn.execute_batch(
        r#"
        INSERT INTO dictation_stats (
            id, entry_id, timestamp, entry_kind, app_name, app_category, cleanup_level,
            spoken_words, final_words, words_edited, audio_seconds, language, target,
            snippets, snippet_words, corrections, shots
        ) VALUES
        (
            1, 'py-hist-1', '2026-03-10T14:22:10+00:00', 'dictation', 'VS Code', 'work',
            'medium', 7, 6, 1, 4.25, 'en', 'paste', 1, 3, 2, 0
        ),
        (
            2, 'py-wt-1', '2026-03-10T16:00:00+00:00', 'walkthrough', 'Chrome', 'work',
            NULL, 42, 40, 0, 18.0, 'en', NULL, 0, 0, 0, 4
        ),
        (
            3, '', '2026-03-09T09:00:00Z', 'marker', NULL, NULL,
            NULL, 0, 0, 0, NULL, NULL, 'v18_baseline', 0, 0, 0, 0
        ),
        (
            4, '', '2026-03-09T09:15:30Z', 'dictation', 'Slack', 'work',
            NULL, 6, 6, 0, 3.0, 'en', 'paste', 0, 0, 0, 0
        );
        "#,
    )
    .expect("seed dictation_stats");

    // 3. Meetings: sessions, audio chunks, participants, segments, state items, questions, events.
    conn.execute_batch(
        r#"
        INSERT INTO meeting_sessions (
            id, title, status, started_at, ended_at, paused_total_s,
            host_token, guest_token, cloud_enabled, asr_model, asr_remote_json,
            agent_provider, agent_model, agent_endpoint_json, spool_dir,
            state_json, state_seq, app_pid, app_heartbeat_at,
            origin_device_id, origin_device_name
        ) VALUES
        (
            'py-meet-1',
            'Architecture Sync',
            'ended',
            '2026-03-10T10:00:00+00:00',
            '2026-03-10T10:45:00+00:00',
            12.5,
            'host-tok-1',
            'guest-tok-1',
            1,
            'parakeet',
            NULL,
            'openai',
            'gpt-4o',
            NULL,
            'meetings/py-meet-1',
            '{"title":"Architecture Sync","seq":5}',
            5,
            NULL,
            NULL,
            NULL,
            NULL
        ),
        (
            'py-meet-2',
            '   ',
            'ended',
            '2026-03-09T11:00:00+00:00',
            NULL,
            0.0,
            'host-tok-2',
            'guest-tok-2',
            0,
            'parakeet',
            NULL,
            NULL,
            NULL,
            NULL,
            'meetings/py-meet-2',
            NULL,
            0,
            NULL,
            NULL,
            NULL,
            NULL
        );

        INSERT INTO meeting_audio_chunks (
            id, meeting_id, channel, seq, file_path, start_s, duration_s,
            sample_rate, asr_status, asr_attempts, asr_error
        ) VALUES
        (1, 'py-meet-1', 'mic', 0, 'meetings/py-meet-1/mic_0000.wav', 0.0, 5.0, 16000, 'done', 1, NULL);

        INSERT INTO meeting_participants (
            id, meeting_id, display_name, kind, name_source, is_provisional, created_at, updated_at
        ) VALUES
        ('part-alice', 'py-meet-1', 'Alice', 'me', 'human', 0, '2026-03-10T10:00:00Z', '2026-03-10T10:00:00Z'),
        ('part-bob', 'py-meet-1', 'Bob', 'others_cluster', 'default', 1, '2026-03-10T10:01:00Z', '2026-03-10T10:01:00Z');

        INSERT INTO meeting_segments (
            id, meeting_id, chunk_id, channel, start_s, end_s, text,
            speaker_participant_id, speaker_source, speaker_pinned, embedding, created_at
        ) VALUES
        (
            'seg-1', 'py-meet-1', 1, 'mic', 0.5, 4.25,
            'We must preserve legacy SQLite migration compatibility.',
            'part-alice', 'human', 1, X'01020304', '2026-03-10T10:00:05Z'
        ),
        (
            'seg-2', 'py-meet-1', 1, 'loopback', 5.0, 9.75,
            'Agreed, let us validate quantum waveform streaming too.',
            'part-bob', 'diarizer', 0, NULL, '2026-03-10T10:00:10Z'
        ),
        (
            'seg-3', 'py-meet-2', NULL, 'mic', 0.0, 2.0,
            'Quick untitled meeting note.',
            NULL, 'channel', 0, NULL, '2026-03-09T11:00:02Z'
        );

        INSERT INTO meeting_state_items (
            id, meeting_id, card, text, data_json, status, author_type, author_id,
            pinned, revision, evidence_json, created_at, updated_at
        ) VALUES
        (
            'item-1', 'py-meet-1', 'decisions',
            'Keep Python schema v18 tables readable non-destructively',
            '{"owner":"Alice"}', 'confirmed', 'agent', NULL,
            1, 2, '["seg-1"]', '2026-03-10T10:15:00Z', '2026-03-10T10:16:00Z'
        );

        INSERT INTO meeting_questions (
            id, meeting_id, text, status, answer_text, answer_source, answer_confidence,
            suggested_answer_text, suggested_confidence, thread_json, evidence_json,
            asked_at, resolved_at, resolved_by
        ) VALUES
        (
            'q-1', 'py-meet-1', 'Does WAL mode stay enabled after upgrade?', 'open',
            NULL, NULL, NULL,
            'Yes, configure_connection enforces WAL mode.', 0.92,
            '[{"role":"user","text":"Check WAL"}]', '["seg-1"]',
            '2026-03-10T10:20:00Z', NULL, NULL
        ),
        (
            'q-2', 'py-meet-1', 'Should legacy tables be dropped?', 'resolved',
            'No, keep them intact.', 'user', 1.0,
            NULL, NULL,
            '[]', '[]',
            '2026-03-10T10:21:00Z', '2026-03-10T10:22:00Z', 'Alice'
        );

        INSERT INTO meeting_events (
            id, meeting_id, seq, ts, actor_type, actor_id, action, target_id, payload_json, inverse_json
        ) VALUES
        (1, 'py-meet-1', 1, '2026-03-10T10:15:00Z', 'agent', NULL, 'add_item', 'item-1', '{}', NULL);

        INSERT INTO meeting_agent_delivery_cursors (meeting_id, consumer, seq)
        VALUES ('py-meet-1', 'default', 2);

        INSERT INTO record_sync (
            kind, record_id, host_fingerprint, action, state, attempts,
            last_error, content_digest, created_at, updated_at
        ) VALUES
        ('dictation', 'py-hist-1', 'fp-abc', 'copy', 'done', 1, NULL, 'sha256:123', '2026-03-10T14:23:00Z', '2026-03-10T14:23:05Z');
        "#,
    )
    .expect("seed meeting and sync tables");
}

fn assert_integrity_and_foreign_keys(db: &Database) {
    db.with_conn(|conn| {
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        assert_eq!(integrity, "ok", "SQLite integrity_check failed");

        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let mut rows = stmt.query([])?;
        let mut violations = Vec::new();
        while let Some(row) = rows.next()? {
            let tbl: String = row.get(0)?;
            let rowid: i64 = row.get(1)?;
            let parent: String = row.get(2)?;
            violations.push(format!("{tbl}(rowid={rowid}) -> {parent}"));
        }
        assert!(
            violations.is_empty(),
            "unexpected foreign_key_check violations: {violations:?}"
        );
        Ok(())
    })
    .expect("integrity check");
}

#[test]
fn python_v18_exact_ddl_full_compat_and_crud_roundtrip() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("openwhisper.db");
    populate_sample_python_v18_db(&db_path);

    // Direct open must reject the original. Only upgrade disposable staged copies.
    assert!(matches!(
        Database::open(&db_path),
        Err(ow_db::DbError::PythonProfile)
    ));
    let db = migrate_fixture(&db_path).expect("Database::open must migrate Python v18 cleanly");
    assert_eq!(
        db.schema_version().expect("schema_version"),
        LATEST_SCHEMA_VERSION
    );
    assert!(db.foreign_keys_enabled().expect("fk enabled"));
    assert_eq!(
        db.journal_mode().expect("journal_mode").to_lowercase(),
        "wal"
    );
    assert_integrity_and_foreign_keys(&db);

    // Verify legacy Python metadata & tables remain completely intact.
    db.with_conn(|conn| {
        let py_ver: i64 =
            conn.query_row("SELECT version FROM schema_version LIMIT 1", [], |r| {
                r.get(0)
            })?;
        assert_eq!(py_ver, 18);

        let legacy_text: String = conn.query_row(
            "SELECT text FROM transcription_history WHERE id = 'py-hist-1'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(legacy_text, "Ship the Rust rewrite by Friday.");

        let legacy_embedding: Vec<u8> = conn.query_row(
            "SELECT embedding FROM meeting_segments WHERE id = 'seg-1'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(legacy_embedding, vec![1, 2, 3, 4]);

        let legacy_thread: String = conn.query_row(
            "SELECT thread_json FROM meeting_questions WHERE id = 'q-1'",
            [],
            |r| r.get(0),
        )?;
        assert!(legacy_thread.contains("Check WAL"));

        let legacy_sessions: i64 =
            conn.query_row("SELECT COUNT(*) FROM meeting_sessions", [], |r| r.get(0))?;
        assert_eq!(legacy_sessions, 2);
        Ok(())
    })
    .expect("legacy preservation checks");

    // 2. HistoryRepository: read legacy rows, FTS5 search, insert, update, delete.
    let history = HistoryRepository::new(db.clone());
    let page = history
        .list(&HistoryFilter::default())
        .expect("list legacy history");
    assert_eq!(page.total, 3);
    assert_eq!(page.entries[0].id, "py-hist-1");
    assert_eq!(
        page.entries[0].raw_text,
        "um ship the rust rewrite by friday"
    );
    assert_eq!(
        page.entries[0].cleaned_text.as_deref(),
        Some("Ship the Rust rewrite by Friday.")
    );
    assert_eq!(page.entries[0].title.as_deref(), Some("Release Deadline"));
    assert_eq!(page.entries[0].duration_ms, Some(4_250));
    assert_eq!(
        page.entries[0].audio_path.as_deref(),
        Some("recordings/rec_001.wav")
    );
    assert_eq!(page.entries[0].app_name.as_deref(), Some("VS Code"));
    assert_eq!(page.entries[0].source, "dictation");
    assert!(
        page.entries[0]
            .metadata_json
            .as_deref()
            .unwrap()
            .contains("gpt-4o-mini")
    );

    let hist2 = history.get("py-hist-2").expect("get py-hist-2").unwrap();
    assert_eq!(
        hist2.raw_text,
        "Legacy uncleaned dictation with nebula telemetry"
    );
    assert_eq!(hist2.cleaned_text, None);
    assert_eq!(hist2.source, "dictation");
    assert_eq!(hist2.duration_ms, Some(3_000));

    let hist3 = history.get("py-hist-3").expect("get py-hist-3").unwrap();
    assert_eq!(hist3.source, "file");
    assert_eq!(hist3.duration_ms, Some(120_500));

    // FTS5 search finds legacy rows across raw_text, cleaned_text, title, app_name, and CJK.
    let fts_hits = history
        .search("nebula telemetry", &HistoryFilter::default(), false)
        .expect("fts search legacy");
    assert_eq!(fts_hits.len(), 1);
    assert_eq!(fts_hits[0].entry.id, "py-hist-2");

    let cjk_hits = history
        .search("東京", &HistoryFilter::default(), false)
        .expect("fts search legacy CJK");
    assert_eq!(cjk_hits.len(), 1);
    assert_eq!(cjk_hits[0].entry.id, "py-hist-3");

    // Insert new entry with model = None (would fail Python's NOT NULL without our upgrade).
    let inserted_hist = history
        .insert(NewHistoryEntry {
            raw_text: "Brand new Rust dictation after migration".to_owned(),
            model: None,
            tags: vec!["rust".to_owned()],
            ..Default::default()
        })
        .expect("insert new history row into migrated DB");
    assert_eq!(
        history
            .search("Brand new Rust", &HistoryFilter::default(), false)
            .expect("fts search new")
            .len(),
        1
    );

    // Update & delete legacy history entries cleanly (syncing FTS5 triggers).
    let updated_hist2 = history
        .update(
            "py-hist-2",
            HistoryUpdate {
                title: Some(Some("Updated Nebula Note".to_owned())),
                starred: Some(true),
                ..Default::default()
            },
        )
        .expect("update legacy history entry");
    assert!(updated_hist2.starred);
    assert_eq!(
        history
            .search("Updated Nebula Note", &HistoryFilter::default(), false)
            .expect("fts updated title")
            .len(),
        1
    );
    assert!(history.delete("py-hist-3").expect("delete legacy history"));
    assert!(
        history
            .search("東京", &HistoryFilter::default(), false)
            .expect("fts deleted")
            .is_empty()
    );

    // Annotations on migrated DB.
    history
        .save_annotation(
            "transcription",
            "py-hist-1",
            AnnotationInput {
                summary: Some("Key milestone".to_owned()),
                tags: vec!["release".to_owned()],
                ..Default::default()
            },
        )
        .expect("save annotation");

    // 3. StatsRepository: read legacy stats + insert new stats.
    let stats = StatsRepository::new(db.clone());
    let stat_rows = stats.list(&StatsFilter::default()).expect("list stats");
    assert_eq!(stat_rows.len(), 4);
    assert!(
        stat_rows
            .iter()
            .any(|r| r.entry_kind == "marker" && r.target.as_deref() == Some("v18_baseline"))
    );
    let first_dict_stat = stat_rows
        .iter()
        .find(|r| r.entry_id.as_deref() == Some("py-hist-1"))
        .expect("py-hist-1 stat");
    assert_eq!(first_dict_stat.word_count, 7);
    assert_eq!(first_dict_stat.final_word_count, 6);
    assert_eq!(first_dict_stat.words_edited, 1);
    assert_eq!(first_dict_stat.duration_ms, 4_250);
    assert_eq!(first_dict_stat.snippets_used, 1);
    assert_eq!(first_dict_stat.snippet_words, 3);
    assert_eq!(first_dict_stat.corrections, 2);
    assert_eq!(first_dict_stat.target.as_deref(), Some("paste"));

    let wt_stat = stat_rows
        .iter()
        .find(|r| r.entry_kind == "walkthrough")
        .expect("walkthrough stat");
    assert_eq!(wt_stat.shots, 4);

    let summary = stats
        .summary(
            &StatsFilter::default(),
            NaiveDate::from_ymd_opt(2026, 3, 10).unwrap(),
            5,
        )
        .expect("stats summary");
    assert_eq!(summary.total_entries, 4);
    assert_eq!(summary.total_words, 7 + 42 + 6);
    assert_eq!(summary.streak.current_days, 2);

    // Record new stat row (would fail Python's NOT NULL on timestamp/spoken_words/final_words).
    let new_stat = stats
        .record(StatRecordInput::from_history_entry(&inserted_hist))
        .expect("record new stat")
        .expect("inserted");
    assert_eq!(
        new_stat.entry_id.as_deref(),
        Some(inserted_hist.id.as_str())
    );
    // Duplicate entry_id is deduplicated cleanly.
    assert!(
        stats
            .record(StatRecordInput::from_history_entry(&inserted_hist))
            .expect("dup stat")
            .is_none()
    );

    // 4. MeetingsRepository: read legacy meetings/speakers/segments/cards/questions + FTS5 + CRUD.
    let meetings = MeetingsRepository::new(db.clone());
    let all_meetings = meetings
        .list(&MeetingFilter::default())
        .expect("list meetings");
    assert_eq!(all_meetings.len(), 2);

    let meet1 = meetings.get("py-meet-1").expect("get py-meet-1").unwrap();
    assert_eq!(meet1.title, "Architecture Sync");
    assert_eq!(meet1.paused_total_ms, 12_500);
    assert_eq!(meet1.asr_model.as_deref(), Some("parakeet"));
    assert_eq!(meet1.agent_provider.as_deref(), Some("openai"));

    let meet2 = meetings.get("py-meet-2").expect("get py-meet-2").unwrap();
    assert_eq!(meet2.title, "Untitled meeting");

    let speakers = meetings
        .list_speakers("py-meet-1")
        .expect("list legacy speakers");
    assert_eq!(speakers.len(), 2);
    assert!(
        speakers
            .iter()
            .any(|s| s.id == "part-alice" && s.display_name == "Alice")
    );
    assert!(
        speakers
            .iter()
            .any(|s| s.id == "part-bob" && s.display_name == "Bob")
    );

    let segs = meetings
        .list_segments("py-meet-1")
        .expect("list legacy segments");
    assert_eq!(segs.len(), 2);
    assert_eq!(segs[0].id, "seg-1");
    assert_eq!(segs[0].start_ms, 500);
    assert_eq!(segs[0].end_ms, 4_250);
    assert_eq!(segs[0].speaker_id.as_deref(), Some("part-alice"));
    assert_eq!(segs[0].speaker_label.as_deref(), Some("Alice"));
    assert!(segs[0].speaker_pinned);
    assert_eq!(segs[1].id, "seg-2");
    assert_eq!(segs[1].speaker_label.as_deref(), Some("Bob"));

    let cards = meetings.list_cards("py-meet-1").expect("list legacy cards");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, "item-1");
    assert_eq!(cards[0].card_type, "decisions");
    assert!(cards[0].body.contains("non-destructively"));
    assert!(cards[0].pinned);

    let questions = meetings
        .list_questions("py-meet-1", None)
        .expect("list legacy questions");
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0].id, "q-1");
    assert_eq!(
        questions[0].question,
        "Does WAL mode stay enabled after upgrade?"
    );
    assert_eq!(
        questions[0].suggested_answer.as_deref(),
        Some("Yes, configure_connection enforces WAL mode.")
    );
    assert_eq!(questions[1].status, "resolved");

    // FTS5 search finds legacy segments by text AND by speaker_label (2-column FTS5!).
    let seg_hits = meetings
        .search_transcripts("quantum waveform", &MeetingSearchOptions::default())
        .expect("fts search legacy segment text");
    assert_eq!(seg_hits.len(), 1);
    assert_eq!(seg_hits[0].item_id, "seg-2");
    assert_eq!(seg_hits[0].speaker_label.as_deref(), Some("Bob"));

    let speaker_hits = meetings
        .search_transcripts("Alice", &MeetingSearchOptions::default())
        .expect("fts search legacy speaker label");
    assert_eq!(speaker_hits.len(), 1);
    assert_eq!(speaker_hits[0].item_id, "seg-1");

    let note_hits = meetings
        .search_notes("non-destructively", &MeetingSearchOptions::default())
        .expect("fts search legacy card");
    assert_eq!(note_hits.len(), 1);
    assert_eq!(note_hits[0].kind, MeetingSearchKind::Card);

    // Create a brand-new meeting + speaker + segment + insight + card + question.
    // (This exercises FK -> meetings(id) and proves meeting_segments_delivery_ai is gone.)
    let fresh_meeting = meetings
        .create(NewMeeting {
            title: "Post-Migration Planning".to_owned(),
            notes: "Verify all new writes succeed cleanly.".to_owned(),
            ..Default::default()
        })
        .expect("create new meeting");
    let fresh_speaker = meetings
        .upsert_speaker(UpsertSpeaker {
            meeting_id: fresh_meeting.id.clone(),
            speaker_key: "spk-0".to_owned(),
            display_name: "Charlie".to_owned(),
            role: "host".to_owned(),
            is_provisional: false,
            color: Some("#38bdf8".to_owned()),
        })
        .expect("upsert speaker");
    let fresh_seg = meetings
        .add_segment(NewMeetingSegment {
            meeting_id: fresh_meeting.id.clone(),
            seq: 0,
            channel: Some("mic".to_owned()),
            start_ms: 0,
            end_ms: 3_000,
            text: "Everything works smoothly after Python v18 migration.".to_owned(),
            speaker_id: Some(fresh_speaker.id.clone()),
            ..Default::default()
        })
        .expect("add new segment to new meeting");
    assert_eq!(fresh_seg.speaker_label.as_deref(), Some("Charlie"));
    meetings
        .add_insight(NewMeetingInsight {
            meeting_id: fresh_meeting.id.clone(),
            kind: "summary".to_owned(),
            title: "Migration Complete".to_owned(),
            content: "Zero data loss confirmed.".to_owned(),
            ..Default::default()
        })
        .expect("add insight");
    meetings
        .upsert_card(UpsertMeetingCard {
            meeting_id: fresh_meeting.id.clone(),
            card_type: "action_items".to_owned(),
            title: "Follow-up".to_owned(),
            body: "Monitor startup metrics.".to_owned(),
            ..Default::default()
        })
        .expect("upsert card");
    let fresh_q = meetings
        .add_question(NewMeetingQuestion {
            meeting_id: fresh_meeting.id.clone(),
            question: "Are all unit tests green?".to_owned(),
            ..Default::default()
        })
        .expect("add new question");
    meetings
        .resolve_question(&fresh_q.id, "Yes!", "user", Some(1.0), Some("Charlie"))
        .expect("resolve new question");

    // Mutate legacy segment & delete legacy meeting (including meeting_segment_delivery cascade).
    meetings
        .update_segment_text("seg-1", "Updated legacy compatibility segment.")
        .expect("update legacy segment");
    assert!(
        meetings
            .delete("py-meet-2")
            .expect("delete legacy meeting py-meet-2")
    );
    assert!(meetings.get("py-meet-2").expect("get deleted").is_none());

    // 5. PersonalizeRepository: full CRUD on dictionary, snippets, cleanup rules, app styles.
    let personalize = PersonalizeRepository::new(db.clone());
    let term = personalize
        .dictionary()
        .add(NewDictionaryTerm {
            phrase: "open whisper".to_owned(),
            replacement: "OpenWhisper".to_owned(),
            ..Default::default()
        })
        .expect("add dictionary term");
    assert_eq!(personalize.dictionary().list().expect("list dict").len(), 1);
    assert_eq!(term.replacement, "OpenWhisper");

    personalize
        .snippets()
        .add(NewSnippet {
            trigger: "sig".to_owned(),
            expansion: "Best regards,".to_owned(),
            ..Default::default()
        })
        .expect("add snippet");
    assert_eq!(
        personalize
            .snippets()
            .list(false)
            .expect("list snippets")
            .len(),
        1
    );

    personalize
        .cleanup_rules()
        .add(NewCleanupRule {
            name: "Strip filler".to_owned(),
            instruction: Some("Remove filler words.".to_owned()),
            ..Default::default()
        })
        .expect("add cleanup rule");
    assert_eq!(
        personalize
            .cleanup_rules()
            .list(false)
            .expect("list rules")
            .len(),
        1
    );

    personalize
        .app_styles()
        .upsert(UpsertAppStyle {
            app_pattern: "Slack".to_owned(),
            category: "work".to_owned(),
            tone: "casual".to_owned(),
            custom_prompt: None,
            enabled: true,
        })
        .expect("upsert app style");
    assert_eq!(
        personalize
            .app_styles()
            .list(false)
            .expect("list styles")
            .len(),
        1
    );

    assert_integrity_and_foreign_keys(&db);
    db.close().expect("close first handle");

    // 6. Re-open the DB a second time — must be completely idempotent and preserve state!
    let reopened = Database::open(&db_path).expect("second open must succeed cleanly");
    assert_eq!(
        reopened.schema_version().expect("schema_version"),
        LATEST_SCHEMA_VERSION
    );
    assert_integrity_and_foreign_keys(&reopened);

    let r_hist = HistoryRepository::new(reopened.clone());
    assert_eq!(
        r_hist.list(&HistoryFilter::default()).expect("list").total,
        3 // 2 remaining legacy + 1 newly inserted
    );
    assert_eq!(
        r_hist
            .search("Updated Nebula Note", &HistoryFilter::default(), false)
            .expect("search after reopen")
            .len(),
        1
    );

    let r_meetings = MeetingsRepository::new(reopened.clone());
    // Deleted legacy meeting `py-meet-2` must stay deleted and NOT be re-imported!
    assert!(r_meetings.get("py-meet-2").expect("get deleted").is_none());
    assert_eq!(
        r_meetings
            .list(&MeetingFilter::default())
            .expect("list meetings")
            .len(),
        2 // py-meet-1 + fresh_meeting
    );
    assert_eq!(
        r_meetings
            .search_transcripts(
                "Updated legacy compatibility",
                &MeetingSearchOptions::default()
            )
            .expect("fts segment after reopen")
            .len(),
        1
    );

    let r_stats = StatsRepository::new(reopened.clone());
    assert_eq!(
        r_stats.list(&StatsFilter::default()).expect("stats").len(),
        5
    );

    let r_pers = PersonalizeRepository::new(reopened);
    assert_eq!(r_pers.dictionary().list().expect("dict").len(), 1);
    assert_eq!(r_pers.snippets().list(false).expect("snippets").len(), 1);
}

#[test]
fn python_v23_with_record_annotations_and_host_stats_is_compatible() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("openwhisper_v23.db");
    populate_sample_python_v18_db(&db_path);

    // Upgrade synthetic DB to Python OpenWhisper schema v23 (adds record_annotations,
    // ref_prefix/record_number, meeting_number, host_stats).
    {
        let conn = Connection::open(&db_path).expect("open v18 to extend to v23");
        conn.execute_batch(
            r#"
            UPDATE schema_version SET version = 23;
            ALTER TABLE transcription_history ADD COLUMN ref_prefix TEXT;
            ALTER TABLE transcription_history ADD COLUMN record_number INTEGER;
            UPDATE transcription_history SET ref_prefix = 'R', record_number = 1 WHERE id = 'py-hist-1';
            CREATE INDEX idx_history_ref ON transcription_history (ref_prefix, record_number);

            ALTER TABLE meeting_sessions ADD COLUMN meeting_number INTEGER;
            UPDATE meeting_sessions SET meeting_number = 1 WHERE id = 'py-meet-1';

            CREATE TABLE record_annotations (
                record_kind VARCHAR NOT NULL,
                record_id VARCHAR NOT NULL,
                summary TEXT,
                notes TEXT,
                tags_json TEXT NOT NULL,
                external_refs_json TEXT NOT NULL,
                author VARCHAR,
                updated_at VARCHAR NOT NULL,
                PRIMARY KEY (record_kind, record_id)
            );
            CREATE INDEX idx_record_annotations_updated ON record_annotations (updated_at);
            INSERT INTO record_annotations (
                record_kind, record_id, summary, notes, tags_json, external_refs_json, author, updated_at
            ) VALUES (
                'transcription', 'py-hist-1', 'Existing Python annotation', 'Keep me intact',
                '["important"]', '[]', 'claude', '2026-03-10T15:00:00Z'
            );

            CREATE TABLE host_stats (
                id INTEGER NOT NULL,
                source_key VARCHAR,
                timestamp VARCHAR NOT NULL,
                kind VARCHAR NOT NULL,
                device_id VARCHAR,
                device_name VARCHAR,
                words INTEGER NOT NULL,
                audio_seconds FLOAT,
                host_seconds FLOAT,
                engine_label VARCHAR,
                language VARCHAR,
                success BOOLEAN NOT NULL,
                PRIMARY KEY (id)
            );
            INSERT INTO host_stats (
                id, source_key, timestamp, kind, device_id, device_name,
                words, audio_seconds, host_seconds, engine_label, language, success
            ) VALUES (
                1, 'history:py-hist-1', '2026-03-10T14:22:10Z', 'transcribe',
                'dev-1', 'Laptop', 7, 4.25, 0.42, 'parakeet', 'en', 1
            );
            "#,
        )
        .expect("apply v23 additions");
    }

    let db = migrate_fixture(&db_path).expect("open Python v23 DB");
    assert_eq!(db.schema_version().expect("ver"), LATEST_SCHEMA_VERSION);
    assert_integrity_and_foreign_keys(&db);

    let history = HistoryRepository::new(db.clone());
    let ann = history
        .get_annotation("transcription", "py-hist-1")
        .expect("get legacy annotation")
        .expect("annotation exists");
    assert_eq!(ann.summary.as_deref(), Some("Existing Python annotation"));
    assert_eq!(ann.tags, vec!["important"]);

    // Verify v23 extra columns & host_stats table are preserved verbatim.
    db.with_conn(|conn| {
        let (prefix, num): (Option<String>, Option<i64>) = conn.query_row(
            "SELECT ref_prefix, record_number FROM transcription_history WHERE id = 'py-hist-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(prefix.as_deref(), Some("R"));
        assert_eq!(num, Some(1));

        let host_stat_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM host_stats", [], |r| r.get(0))?;
        assert_eq!(host_stat_count, 1);
        Ok(())
    })
    .expect("v23 preservation check");
}

#[test]
fn python_older_v12_minimal_schema_upgrades_cleanly() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("openwhisper_v12.db");

    // Older Python OpenWhisper v12 DB: no `title`, no `cleaned_text`, no `app_name`,
    // no `entry_kind`, no `dictation_stats` table yet.
    {
        let conn = Connection::open(&db_path).expect("create v12 db");
        conn.execute_batch(
            r#"
            CREATE TABLE schema_version (version INTEGER PRIMARY KEY NOT NULL);
            INSERT INTO schema_version (version) VALUES (12);

            CREATE TABLE transcription_history (
                id VARCHAR PRIMARY KEY NOT NULL,
                text TEXT NOT NULL,
                raw_text TEXT,
                timestamp VARCHAR NOT NULL,
                model VARCHAR NOT NULL,
                audio_file VARCHAR,
                transcription_time FLOAT,
                audio_duration FLOAT,
                file_size INTEGER,
                cleanup_provider VARCHAR,
                cleanup_model VARCHAR,
                source_name VARCHAR
            );
            CREATE INDEX idx_history_timestamp ON transcription_history (timestamp);

            INSERT INTO transcription_history (
                id, text, raw_text, timestamp, model, audio_file, audio_duration, source_name
            ) VALUES (
                'v12-1', 'Old v12 entry works seamlessly', 'old v12 entry works seamlessly',
                '2025-11-01T12:00:00', 'parakeet', 'recordings/old.wav', 2.5, 'Quick Record'
            );
            "#,
        )
        .expect("seed v12 db");
    }

    let db = migrate_fixture(&db_path).expect("open v12 db");
    assert_eq!(db.schema_version().expect("ver"), LATEST_SCHEMA_VERSION);
    assert_integrity_and_foreign_keys(&db);

    let history = HistoryRepository::new(db.clone());
    let entry = history.get("v12-1").expect("get v12-1").expect("exists");
    assert_eq!(entry.raw_text, "old v12 entry works seamlessly");
    assert_eq!(
        entry.cleaned_text.as_deref(),
        Some("Old v12 entry works seamlessly")
    );
    assert_eq!(entry.duration_ms, Some(2_500));
    assert_eq!(entry.source, "dictation");

    let hits = history
        .search("seamlessly", &HistoryFilter::default(), false)
        .expect("fts on v12");
    assert_eq!(hits.len(), 1);

    // Stats table was absent in v12 and must now be usable.
    let stats = StatsRepository::new(db);
    let rec = stats
        .record(StatRecordInput {
            recorded_at: Some(Utc::now()),
            entry_kind: "dictation".to_owned(),
            word_count: 5,
            final_word_count: 5,
            duration_ms: 2_500,
            ..Default::default()
        })
        .expect("record stats on upgraded v12");
    assert!(rec.is_some());
}

#[test]
fn migrated_python_v18_db_passes_backup_and_validation() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");
    std::fs::write(
        data_dir.join("openwhisper_settings.json"),
        r#"{"selected_model":"parakeet","ui_theme":"dark"}"#,
    )
    .expect("write settings");

    let db_path = data_dir.join("openwhisper.db");
    populate_sample_python_v18_db(&db_path);

    let db = migrate_fixture(&db_path).expect("migrate v18 db");
    let archive_path = dir.path().join("migrated.owbackup");

    let mut opts = BackupCreateOptions::new(&data_dir);
    opts.include_recordings = false;
    opts.database = Some(db.clone());
    let created = create_backup(&archive_path, &opts).expect("create backup from migrated v18 DB");
    assert_eq!(created.schema_version, LATEST_SCHEMA_VERSION);
    assert!(created.entry_count >= 3);

    validate_backup(&archive_path).expect("validate backup of migrated v18 DB");
}

#[test]
fn concurrent_first_opens_on_python_v18_db_migrate_safely() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = std::sync::Arc::new(dir.path().join("concurrent_v18.db"));
    populate_sample_python_v18_db(&db_path);

    let mut handles = Vec::new();
    for i in 0..6 {
        let p = std::sync::Arc::clone(&db_path);
        handles.push(std::thread::spawn(move || {
            let db = migrate_fixture(&p).expect("concurrent open of v18 db");
            assert_eq!(db.schema_version().expect("version"), LATEST_SCHEMA_VERSION);
            assert!(db.foreign_keys_enabled().expect("fk enabled"));
            HistoryRepository::new(db)
                .insert(NewHistoryEntry {
                    raw_text: format!("concurrent post-v18 entry {i}"),
                    ..Default::default()
                })
                .expect("insert");
        }));
    }

    for h in handles {
        h.join().expect("thread join");
    }

    let db = Database::open(&*db_path).expect("final open");
    assert_integrity_and_foreign_keys(&db);
    let page = HistoryRepository::new(db)
        .list(&HistoryFilter::default())
        .expect("list");
    assert_eq!(page.total, 3 + 6);
}
