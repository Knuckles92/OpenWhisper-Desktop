//! SQLite + FTS5 persistence layer for OpenWhisper.
//!
//! Provides:
//! - [`connection::Database`] & [`migrations`] (WAL mode, foreign keys, busy timeout,
//!   versioned migrations, WAL checkpointing, online backup API, clean close).
//! - [`history::HistoryRepository`] (transcription CRUD, FTS5 search with snippets & BM25,
//!   filtering & pagination, retitling, `record_annotations`, bulk organize/delete,
//!   TXT/Markdown/JSON/CSV/SRT/VTT exporters, and legacy `transcription_history.json` import).
//! - [`stats::StatsRepository`] (explicit usage statistics, WPM, time saved, per-day/per-app
//!   aggregates, streaks, and milestones).
//! - [`personalize`] (`dictionary_terms`, `snippets`, `cleanup_rules`, `app_styles`).
//! - [`meetings::MeetingsRepository`] (`meetings`, `meeting_speakers`, `meeting_segments`,
//!   `meeting_insights`, `meeting_cards`, `meeting_questions`, and FTS5 search across
//!   transcripts, notes, insights, and cards).
//! - [`backup`] (`.owbackup` & legacy `.fvbackup` archive creation/inspection/validation,
//!   staged atomic restore with rollback journal, scheduled backups & retention pruning,
//!   and [`backup::BackupLockGate`] coordination).
//! - [`import`] (one-way data import from existing Python OpenWhisper or legacy FioriVoce
//!   data directories with exclusive locking, hard-link media staging, and restore sanitizing).

pub mod agent_search;
pub mod backup;
pub mod connection;
pub mod error;
pub mod first_run;
pub mod fts;
pub mod history;
pub mod history_calendar;
pub mod host_index;
pub mod host_stats;
pub mod import;
pub mod last_dictation;
mod legacy_compat;
mod legacy_host;
pub mod meeting_screenshots;
pub mod meeting_sync;
pub mod meetings;
pub mod migrations;
pub mod personalize;
mod record_origin;
pub mod refs;
pub mod remote_records;
pub mod scratchpad;
pub mod stats;
pub mod storage;
pub mod usage;

pub use backup::{
    ActivityGuard, AppliedRestore, BACKUP_FORMAT_VERSION, BackupArchive, BackupArchiveInfo,
    BackupCreateOptions, BackupError, BackupFrequency, BackupGuard, BackupInspection,
    BackupLockGate, BackupManager, BackupManagerSnapshot, BackupNames, BackupOperation,
    BackupPreferences, BackupResult, BackupSchedule, GateActivity, JOURNAL_NAME, LAST_RESTORE_NAME,
    LEGACY_HISTORY_FILE, MANIFEST_NAME, MemberChecksum, PATH_MARKER, PENDING_NAME,
    PREFERENCES_FILE, RESTART_EXIT_CODE, SCHEDULE_RETRY_BACKOFF_SECS, ScheduledBackupResult,
    StagedRestore, apply_staged_restore, apply_staged_restore_with_hook, create_backup,
    inspect_backup, member_parts, next_backup_at_unix, parse_backup_preferences_bytes,
    parse_backup_preferences_str, pending_restore_exists, previous_data_dir, safe_member,
    sanitize_settings_value, scrub_json_value, stage_restore, stage_restore_with_cancel,
    validate_backup, validate_backup_with_cancel,
};
pub use connection::{
    BackupStats, CheckpointMode, CheckpointResult, DEFAULT_BUSY_TIMEOUT, Database, DatabaseConfig,
};
pub use error::{DbError, DbResult};
pub use fts::{
    HISTORY_CONTEXT_COLUMNS, count_chars, count_words, escape_fts5_query, history_context,
    preview_text, preview_text_opt, validate_title,
};
pub use history::{
    AI_VERSION, AnnotationInput, ExportFormat, ExportOptions, ExternalRef, HistoryEntry,
    HistoryFilter, HistoryPage, HistoryRepository, HistorySearchHit, HistoryUpdate,
    LegacyImportOptions, LegacyImportReport, NewHistoryEntry, ORIGINAL_VERSION, RecordAnnotation,
    VersionSwitchOutcome, ai_text, apply_version_switch, describe_retention, entry_version,
    escape_sql_like, export_entries, export_entries_to_file, is_local_entry, kind_of,
    recordings_over_limit,
};
pub use history_calendar::{
    CalendarEntryInput, CalendarIndex, CalendarItem, CalendarKind, CalendarPlace, CalendarTimezone,
    DaySummary, Mark, MonthKey, MonthStats, PLACE_SCOPE_FROM, PLACE_SCOPE_HERE, PLACE_SCOPE_ON,
    QUICK_RECORD, classify_source, entry_item, is_milestone, local_wall_time, milestone_text,
    month_distance, month_key, month_weeks, ordinal_suffix, place_label, query_bounds,
    record_place, shift_month,
};
pub use import::{
    CompletedImport, DataLease, ImportMetadata, ImportOptions, ImportReport, ImportSource,
    LeaseMode, import_and_apply, inspect_import_source, is_source_running, stage_import,
    transform_imported_settings,
};
pub use meeting_sync::{
    LiveSegmentRef, LiveToOfflineMatch, MIN_MATCH_IOU, MeetingContentSummary, MeetingOriginStore,
    OfflineTranscriptSegment, OriginFilter, OriginOwner, base64_decode, base64_encode,
    content_summary, interval_iou, match_live_to_offline, remap_state_evidence,
};
pub use meetings::{
    Meeting, MeetingCard, MeetingFilter, MeetingInsight, MeetingQuestion, MeetingSearchHit,
    MeetingSearchKind, MeetingSearchOptions, MeetingSegment, MeetingSpeaker, MeetingUpdate,
    MeetingsRepository, NewMeeting, NewMeetingInsight, NewMeetingQuestion, NewMeetingSegment,
    UpsertMeetingCard, UpsertSpeaker,
};
pub use migrations::{AppliedMigration, LATEST_SCHEMA_VERSION};
pub use ow_core::CoreError;
pub use personalize::{
    AppStyleOverride, AppStyleRepository, CleanupRule, CleanupRuleRepository, CleanupRuleUpdate,
    DictionaryRepository, DictionaryTerm, DictionaryTermUpdate, NewCleanupRule, NewDictionaryTerm,
    NewSnippet, PersonalizeRepository, Snippet, SnippetRepository, SnippetUpdate, UpsertAppStyle,
};
pub use stats::{
    AppBreakdown, AppStats, BASELINE_TYPING_WPM, DailyStats, MIN_PACE_DURATION_MS, StatRecord,
    StatRecordInput, StatsFilter, StatsRepository, StatsSummary, StreakInfo, compute_minutes_saved,
    compute_wpm, next_milestone,
};
