//! Versioned SQLite schema migrations for `ow-db`.
//!
//! Migrations are additive, transactional (`BEGIN IMMEDIATE`), and idempotent.
//! Every FTS5 virtual table uses external content synced via explicit triggers.

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension};
use tracing::info;

use crate::error::{DbError, DbResult};
use crate::fts::format_utc;
use crate::legacy_compat;

/// Current latest schema version applied by `ow-db`.
pub const LATEST_SCHEMA_VERSION: i64 = 9;

struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "history_and_annotations",
        sql: r#"
CREATE TABLE IF NOT EXISTS transcription_history (
    id TEXT PRIMARY KEY NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    raw_text TEXT NOT NULL,
    cleaned_text TEXT,
    title TEXT,
    source TEXT NOT NULL DEFAULT 'dictation',
    duration_ms INTEGER,
    word_count INTEGER NOT NULL DEFAULT 0,
    engine TEXT,
    model TEXT,
    language TEXT,
    app_name TEXT,
    window_title TEXT,
    audio_path TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    tags_text TEXT NOT NULL DEFAULT '',
    starred INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    metadata_json TEXT
);

CREATE INDEX IF NOT EXISTS idx_history_created_at
    ON transcription_history (created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_history_source
    ON transcription_history (source);
CREATE INDEX IF NOT EXISTS idx_history_starred
    ON transcription_history (starred);
CREATE INDEX IF NOT EXISTS idx_history_archived
    ON transcription_history (archived);

CREATE TABLE IF NOT EXISTS transcription_history_tags (
    entry_id TEXT NOT NULL,
    tag TEXT NOT NULL,
    tag_lower TEXT NOT NULL,
    PRIMARY KEY (entry_id, tag_lower),
    FOREIGN KEY (entry_id) REFERENCES transcription_history(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_history_tags_lower
    ON transcription_history_tags (tag_lower, entry_id);

CREATE VIRTUAL TABLE IF NOT EXISTS transcription_history_fts USING fts5(
    raw_text,
    cleaned_text,
    title,
    app_name,
    window_title,
    tags_text,
    content='transcription_history',
    content_rowid='rowid',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS transcription_history_fts_ai
AFTER INSERT ON transcription_history BEGIN
    INSERT INTO transcription_history_fts(
        rowid, raw_text, cleaned_text, title, app_name, window_title, tags_text
    ) VALUES (
        new.rowid,
        new.raw_text,
        COALESCE(new.cleaned_text, ''),
        COALESCE(new.title, ''),
        COALESCE(new.app_name, ''),
        COALESCE(new.window_title, ''),
        new.tags_text
    );
END;

CREATE TRIGGER IF NOT EXISTS transcription_history_fts_ad
AFTER DELETE ON transcription_history BEGIN
    INSERT INTO transcription_history_fts(
        transcription_history_fts, rowid, raw_text, cleaned_text, title, app_name, window_title, tags_text
    ) VALUES (
        'delete',
        old.rowid,
        old.raw_text,
        COALESCE(old.cleaned_text, ''),
        COALESCE(old.title, ''),
        COALESCE(old.app_name, ''),
        COALESCE(old.window_title, ''),
        old.tags_text
    );
END;

CREATE TRIGGER IF NOT EXISTS transcription_history_fts_au
AFTER UPDATE OF raw_text, cleaned_text, title, app_name, window_title, tags_text ON transcription_history BEGIN
    INSERT INTO transcription_history_fts(
        transcription_history_fts, rowid, raw_text, cleaned_text, title, app_name, window_title, tags_text
    ) VALUES (
        'delete',
        old.rowid,
        old.raw_text,
        COALESCE(old.cleaned_text, ''),
        COALESCE(old.title, ''),
        COALESCE(old.app_name, ''),
        COALESCE(old.window_title, ''),
        old.tags_text
    );
    INSERT INTO transcription_history_fts(
        rowid, raw_text, cleaned_text, title, app_name, window_title, tags_text
    ) VALUES (
        new.rowid,
        new.raw_text,
        COALESCE(new.cleaned_text, ''),
        COALESCE(new.title, ''),
        COALESCE(new.app_name, ''),
        COALESCE(new.window_title, ''),
        new.tags_text
    );
END;

CREATE TABLE IF NOT EXISTS record_annotations (
    record_kind TEXT NOT NULL,
    record_id TEXT NOT NULL,
    summary TEXT,
    notes TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    external_refs_json TEXT NOT NULL DEFAULT '[]',
    author TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (record_kind, record_id)
);

CREATE INDEX IF NOT EXISTS idx_record_annotations_updated
    ON record_annotations (updated_at DESC);
"#,
    },
    Migration {
        version: 2,
        name: "dictation_stats",
        sql: r#"
CREATE TABLE IF NOT EXISTS dictation_stats (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    entry_id TEXT UNIQUE,
    recorded_at TEXT NOT NULL,
    recorded_date TEXT NOT NULL,
    entry_kind TEXT NOT NULL DEFAULT 'dictation',
    word_count INTEGER NOT NULL DEFAULT 0,
    final_word_count INTEGER NOT NULL DEFAULT 0,
    char_count INTEGER NOT NULL DEFAULT 0,
    words_edited INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    app_name TEXT,
    app_category TEXT,
    cleanup_level TEXT,
    language TEXT,
    target TEXT,
    snippets_used INTEGER NOT NULL DEFAULT 0,
    snippet_words INTEGER NOT NULL DEFAULT 0,
    corrections INTEGER NOT NULL DEFAULT 0,
    shots INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_dictation_stats_recorded_at
    ON dictation_stats (recorded_at);
CREATE INDEX IF NOT EXISTS idx_dictation_stats_recorded_date
    ON dictation_stats (recorded_date);
CREATE INDEX IF NOT EXISTS idx_dictation_stats_app_name
    ON dictation_stats (app_name);
CREATE INDEX IF NOT EXISTS idx_dictation_stats_entry_kind
    ON dictation_stats (entry_kind);
"#,
    },
    Migration {
        version: 3,
        name: "personalize_tables",
        sql: r#"
CREATE TABLE IF NOT EXISTS dictionary_terms (
    id TEXT PRIMARY KEY NOT NULL,
    phrase TEXT NOT NULL,
    phrase_lower TEXT NOT NULL,
    replacement TEXT NOT NULL,
    case_sensitive INTEGER NOT NULL DEFAULT 0,
    starred INTEGER NOT NULL DEFAULT 0,
    learned INTEGER NOT NULL DEFAULT 0,
    protected INTEGER NOT NULL DEFAULT 0,
    notes TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_dictionary_phrase_lower
    ON dictionary_terms (phrase_lower);

CREATE TABLE IF NOT EXISTS snippets (
    id TEXT PRIMARY KEY NOT NULL,
    trigger TEXT NOT NULL,
    trigger_norm TEXT NOT NULL UNIQUE,
    expansion TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    formatted INTEGER NOT NULL DEFAULT 0,
    notes TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS cleanup_rules (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    pattern TEXT,
    replacement TEXT,
    instruction TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 0,
    app_scope TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_cleanup_rules_priority
    ON cleanup_rules (priority ASC, created_at ASC);

CREATE TABLE IF NOT EXISTS app_styles (
    id TEXT PRIMARY KEY NOT NULL,
    app_pattern TEXT NOT NULL,
    app_pattern_lower TEXT NOT NULL UNIQUE,
    category TEXT NOT NULL,
    tone TEXT NOT NULL,
    custom_prompt TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#,
    },
    Migration {
        version: 4,
        name: "meetings_and_fts",
        sql: r#"
CREATE TABLE IF NOT EXISTS meetings (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    started_at TEXT NOT NULL,
    ended_at TEXT,
    paused_total_ms INTEGER NOT NULL DEFAULT 0,
    notes TEXT NOT NULL DEFAULT '',
    summary TEXT NOT NULL DEFAULT '',
    asr_model TEXT,
    agent_provider TEXT,
    agent_model TEXT,
    spool_dir TEXT,
    state_json TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    metadata_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_meetings_started_at
    ON meetings (started_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_meetings_status
    ON meetings (status);

CREATE TABLE IF NOT EXISTS meeting_speakers (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    speaker_key TEXT NOT NULL,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'participant',
    is_provisional INTEGER NOT NULL DEFAULT 1,
    color TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (meeting_id, speaker_key),
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_meeting_speakers_meeting
    ON meeting_speakers (meeting_id);

CREATE TABLE IF NOT EXISTS meeting_segments (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    channel TEXT NOT NULL DEFAULT 'mixed',
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL,
    text TEXT NOT NULL,
    speaker_id TEXT,
    speaker_label TEXT,
    speaker_pinned INTEGER NOT NULL DEFAULT 0,
    confidence REAL,
    created_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE,
    FOREIGN KEY (speaker_id) REFERENCES meeting_speakers(id) ON DELETE SET NULL
);

CREATE INDEX IF NOT EXISTS idx_meeting_segments_order
    ON meeting_segments (meeting_id, start_ms ASC, seq ASC);

CREATE TABLE IF NOT EXISTS meeting_insights (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    confidence REAL,
    evidence_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_meeting_insights_meeting
    ON meeting_insights (meeting_id);

CREATE TABLE IF NOT EXISTS meeting_cards (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    card_type TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    data_json TEXT,
    status TEXT NOT NULL DEFAULT 'proposed',
    author_type TEXT NOT NULL DEFAULT 'agent',
    pinned INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 1,
    evidence_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_meeting_cards_meeting
    ON meeting_cards (meeting_id);

CREATE TABLE IF NOT EXISTS meeting_questions (
    id TEXT PRIMARY KEY NOT NULL,
    meeting_id TEXT NOT NULL,
    question TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open',
    answer_text TEXT,
    answer_source TEXT,
    answer_confidence REAL,
    suggested_answer TEXT,
    evidence_json TEXT NOT NULL DEFAULT '[]',
    asked_at TEXT NOT NULL,
    resolved_at TEXT,
    resolved_by TEXT,
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_meeting_questions_meeting
    ON meeting_questions (meeting_id);

CREATE VIRTUAL TABLE IF NOT EXISTS meeting_segments_fts USING fts5(
    text,
    speaker_label,
    content='meeting_segments',
    content_rowid='rowid',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS meeting_segments_fts_ai
AFTER INSERT ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(rowid, text, speaker_label)
    VALUES (new.rowid, new.text, COALESCE(new.speaker_label, ''));
END;

CREATE TRIGGER IF NOT EXISTS meeting_segments_fts_ad
AFTER DELETE ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(meeting_segments_fts, rowid, text, speaker_label)
    VALUES ('delete', old.rowid, old.text, COALESCE(old.speaker_label, ''));
END;

CREATE TRIGGER IF NOT EXISTS meeting_segments_fts_au
AFTER UPDATE OF text, speaker_label ON meeting_segments BEGIN
    INSERT INTO meeting_segments_fts(meeting_segments_fts, rowid, text, speaker_label)
    VALUES ('delete', old.rowid, old.text, COALESCE(old.speaker_label, ''));
    INSERT INTO meeting_segments_fts(rowid, text, speaker_label)
    VALUES (new.rowid, new.text, COALESCE(new.speaker_label, ''));
END;

CREATE VIRTUAL TABLE IF NOT EXISTS meetings_fts USING fts5(
    title,
    notes,
    summary,
    content='meetings',
    content_rowid='rowid',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS meetings_fts_ai
AFTER INSERT ON meetings BEGIN
    INSERT INTO meetings_fts(rowid, title, notes, summary)
    VALUES (new.rowid, new.title, new.notes, new.summary);
END;

CREATE TRIGGER IF NOT EXISTS meetings_fts_ad
AFTER DELETE ON meetings BEGIN
    INSERT INTO meetings_fts(meetings_fts, rowid, title, notes, summary)
    VALUES ('delete', old.rowid, old.title, old.notes, old.summary);
END;

CREATE TRIGGER IF NOT EXISTS meetings_fts_au
AFTER UPDATE OF title, notes, summary ON meetings BEGIN
    INSERT INTO meetings_fts(meetings_fts, rowid, title, notes, summary)
    VALUES ('delete', old.rowid, old.title, old.notes, old.summary);
    INSERT INTO meetings_fts(rowid, title, notes, summary)
    VALUES (new.rowid, new.title, new.notes, new.summary);
END;

CREATE VIRTUAL TABLE IF NOT EXISTS meeting_insights_fts USING fts5(
    title,
    content,
    content='meeting_insights',
    content_rowid='rowid',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS meeting_insights_fts_ai
AFTER INSERT ON meeting_insights BEGIN
    INSERT INTO meeting_insights_fts(rowid, title, content)
    VALUES (new.rowid, new.title, new.content);
END;

CREATE TRIGGER IF NOT EXISTS meeting_insights_fts_ad
AFTER DELETE ON meeting_insights BEGIN
    INSERT INTO meeting_insights_fts(meeting_insights_fts, rowid, title, content)
    VALUES ('delete', old.rowid, old.title, old.content);
END;

CREATE TRIGGER IF NOT EXISTS meeting_insights_fts_au
AFTER UPDATE OF title, content ON meeting_insights BEGIN
    INSERT INTO meeting_insights_fts(meeting_insights_fts, rowid, title, content)
    VALUES ('delete', old.rowid, old.title, old.content);
    INSERT INTO meeting_insights_fts(rowid, title, content)
    VALUES (new.rowid, new.title, new.content);
END;

CREATE VIRTUAL TABLE IF NOT EXISTS meeting_cards_fts USING fts5(
    title,
    body,
    content='meeting_cards',
    content_rowid='rowid',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS meeting_cards_fts_ai
AFTER INSERT ON meeting_cards BEGIN
    INSERT INTO meeting_cards_fts(rowid, title, body)
    VALUES (new.rowid, new.title, new.body);
END;

CREATE TRIGGER IF NOT EXISTS meeting_cards_fts_ad
AFTER DELETE ON meeting_cards BEGIN
    INSERT INTO meeting_cards_fts(meeting_cards_fts, rowid, title, body)
    VALUES ('delete', old.rowid, old.title, old.body);
END;

CREATE TRIGGER IF NOT EXISTS meeting_cards_fts_au
AFTER UPDATE OF title, body ON meeting_cards BEGIN
    INSERT INTO meeting_cards_fts(meeting_cards_fts, rowid, title, body)
    VALUES ('delete', old.rowid, old.title, old.body);
    INSERT INTO meeting_cards_fts(rowid, title, body)
    VALUES (new.rowid, new.title, new.body);
END;
"#,
    },
    Migration {
        version: 5,
        name: "record_references",
        sql: crate::refs::MIGRATION,
    },
    Migration {
        version: 6,
        name: "host_stats",
        sql: crate::host_stats::MIGRATION,
    },
    Migration {
        version: 7,
        name: "host_record_index",
        sql: crate::host_index::MIGRATION,
    },
    Migration {
        version: 8,
        name: "history_transcript_version",
        sql: "ALTER TABLE transcription_history ADD COLUMN show_original INTEGER NOT NULL DEFAULT 0",
    },
    Migration {
        version: 9,
        name: "history_retry_kept",
        sql: "ALTER TABLE transcription_history ADD COLUMN retry_kept INTEGER",
    },
];

/// Record of an applied migration stored in `schema_migrations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMigration {
    pub version: i64,
    pub name: String,
    pub applied_at: String,
}

/// Apply all pending migrations up to [`LATEST_SCHEMA_VERSION`].
///
/// Runs inside a `BEGIN IMMEDIATE` transaction so concurrent first opens
/// serialize safely without racing on DDL. Automatically performs non-destructive
/// schema upgrades when opening an existing Python OpenWhisper (`schema_version`
/// v6–v23) or legacy FioriVoce SQLite database.
pub fn run_migrations(conn: &mut Connection) -> DbResult<i64> {
    // Fast path for already-current databases (avoids toggling PRAGMAs or taking a write lock).
    if let Some(current) = read_existing_schema_migrations_version(conn)? {
        if current > LATEST_SCHEMA_VERSION {
            return Err(DbError::UnsupportedSchemaVersion {
                found: current,
                max_supported: LATEST_SCHEMA_VERSION,
            });
        }
        if current == LATEST_SCHEMA_VERSION {
            return Ok(current);
        }
    }

    // SQLite ignores `PRAGMA foreign_keys = OFF` inside a transaction; disable it
    // outside `BEGIN IMMEDIATE` so non-destructive legacy table rebuilds succeed,
    // verify foreign keys before commit, and unconditionally restore the pragma.
    let fk_was_enabled: i64 = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    if fk_was_enabled != 0 {
        conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    }

    let result = run_migrations_tx(conn);

    if fk_was_enabled != 0 {
        let restore = conn.execute_batch("PRAGMA foreign_keys = ON;");
        if let Err(err) = restore
            && result.is_ok()
        {
            return Err(DbError::Sqlite(err));
        }
    }

    result
}

fn read_existing_schema_migrations_version(conn: &Connection) -> DbResult<Option<i64>> {
    let has_table: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if has_table.is_none() {
        return Ok(None);
    }
    let version: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;
    Ok(Some(version))
}

fn run_migrations_tx(conn: &mut Connection) -> DbResult<i64> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

    tx.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    applied_at TEXT NOT NULL
);
"#,
    )?;

    let current: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;

    if current > LATEST_SCHEMA_VERSION {
        return Err(DbError::UnsupportedSchemaVersion {
            found: current,
            max_supported: LATEST_SCHEMA_VERSION,
        });
    }

    let mut did_legacy_upgrade = false;

    for migration in MIGRATIONS {
        if migration.version > current {
            match migration.version {
                1 => {
                    let plan = legacy_compat::prepare_migration_v1(&tx)?;
                    did_legacy_upgrade |= plan.did_legacy_upgrade;
                    tx.execute_batch(migration.sql)?;
                    legacy_compat::finalize_migration_v1(&tx, &plan)?;
                }
                2 => {
                    let plan = legacy_compat::prepare_migration_v2(&tx)?;
                    did_legacy_upgrade |= plan.did_legacy_upgrade;
                    tx.execute_batch(migration.sql)?;
                }
                3 => {
                    legacy_compat::prepare_migration_v3(&tx)?;
                    tx.execute_batch(migration.sql)?;
                }
                4 => {
                    let plan = legacy_compat::prepare_migration_v4(&tx)?;
                    did_legacy_upgrade |= plan.did_legacy_upgrade;
                    tx.execute_batch(migration.sql)?;
                    legacy_compat::finalize_migration_v4(&tx, &plan)?;
                }
                5 => {
                    tx.execute_batch(migration.sql)?;
                    crate::refs::backfill(&tx)?;
                }
                6 => {
                    tx.execute_batch(migration.sql)?;
                    crate::host_stats::backfill(&tx)?;
                }
                7 => {
                    tx.execute_batch(migration.sql)?;
                    tx.execute_batch(crate::refs::MIGRATION)?;
                }
                8 => {
                    let columns = legacy_compat::table_columns(&tx, "transcription_history")?;
                    if !columns.iter().any(|c| c.name == "show_original") {
                        tx.execute_batch(migration.sql)?;
                        // v1 preserves Python's display column as an extra column.
                        if columns.iter().any(|c| c.name == "text") {
                            let mut stmt = tx.prepare(
                                "SELECT id, raw_text FROM transcription_history
                                 WHERE text = raw_text AND raw_text <> ''
                                   AND cleaned_text <> '' AND cleaned_text <> raw_text",
                            )?;
                            let mut update = tx.prepare(
                                "UPDATE transcription_history SET show_original = 1,
                                    word_count = ?1 WHERE id = ?2",
                            )?;
                            let mut rows = stmt.query([])?;
                            while let Some(row) = rows.next()? {
                                let raw: String = row.get(1)?;
                                update.execute(rusqlite::params![
                                    crate::fts::count_words(&raw),
                                    row.get::<_, String>(0)?
                                ])?;
                            }
                        }
                    }
                }
                9 => {
                    // Python already tracks this choice. Preserve it across profile imports.
                    let columns = legacy_compat::table_columns(&tx, "transcription_history")?;
                    if !columns.iter().any(|c| c.name == "retry_kept") {
                        tx.execute_batch(migration.sql)?;
                    }
                    tx.execute_batch(
                        "CREATE INDEX IF NOT EXISTS idx_pending_recordings
                        ON transcription_history(created_at DESC, id DESC)
                        WHERE source='failed_recording' AND retry_kept IS NULL",
                    )?;
                }
                _ => {
                    tx.execute_batch(migration.sql)?;
                }
            }

            let now = format_utc(Utc::now());
            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![migration.version, migration.name, now],
            )?;
            info!(
                version = migration.version,
                name = migration.name,
                "applied database migration"
            );
        }
    }

    if did_legacy_upgrade {
        legacy_compat::verify_ow_foreign_keys(&tx)?;
    }

    let final_version: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;

    tx.commit()?;
    Ok(final_version)
}

/// Read the current schema version from `schema_migrations`.
pub fn current_schema_version(conn: &Connection) -> DbResult<i64> {
    let version: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;
    Ok(version)
}

/// List all applied migrations in ascending version order.
pub fn list_applied_migrations(conn: &Connection) -> DbResult<Vec<AppliedMigration>> {
    let mut stmt = conn
        .prepare("SELECT version, name, applied_at FROM schema_migrations ORDER BY version ASC")?;
    let rows = stmt.query_map([], |row| {
        Ok(AppliedMigration {
            version: row.get(0)?,
            name: row.get(1)?,
            applied_at: row.get(2)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}
