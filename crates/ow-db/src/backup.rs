//! Portable backup creation, validation, staged atomic restore, scheduled
//! backup retention, and shared backup lock coordination for OpenWhisper.
//!
//! Primary archive format: `.owbackup` (`format_id = "openwhisper-backup"`,
//! `data/openwhisper_settings.json`, `data/openwhisper.db`,
//! `OpenWhisper-auto-*.owbackup`, `PATH_MARKER = "__OW_BACKUP_DATA__/"`).
//!
//! Legacy compatibility: inspection, validation, and staged restore also accept
//! `.fvbackup` (`format_id = "fiorivoce-backup"`, `data/fiorivoce_settings.json`,
//! `data/fiorivoce.db`) and transparently map them onto OpenWhisper paths.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use chrono::{DateTime, Utc};
use ow_core::identity::{AppIdentity, BackupKind};
use ow_core::settings::AppSettings;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tracing::{debug, info, warn};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::connection::Database;
use crate::error::DbError;
use crate::history::{HistoryRepository, LegacyImportOptions};
use crate::migrations::LATEST_SCHEMA_VERSION;

// =============================================================================
// Format constants & limits
// =============================================================================

/// Current portable backup manifest format version.
pub const BACKUP_FORMAT_VERSION: u32 = 1;

/// Manifest JSON member path inside a backup archive.
pub const MANIFEST_NAME: &str = "manifest.json";

/// Pending restore pointer filename inside `.openwhisper-restore/`.
pub const PENDING_NAME: &str = "pending.json";

/// Apply/rollback journal filename inside `.openwhisper-restore/`.
pub const JOURNAL_NAME: &str = "journal.json";

/// Metadata file recording the previous-data directory after a successful restore.
pub const LAST_RESTORE_NAME: &str = "last_restore.json";

/// Scheduled backup preferences filename inside the data root.
pub const PREFERENCES_FILE: &str = "backup-preferences.json";

/// Portable path prefix stored inside archived SQLite databases.
pub const PATH_MARKER: &str = "__OW_BACKUP_DATA__/";

/// Exit code signaling the desktop shell to restart and apply a staged restore.
pub const RESTART_EXIT_CODE: i32 = 73;

/// Maximum number of data files allowed inside a single backup archive.
pub const MAX_FILES: usize = 100_000;

/// Maximum total uncompressed size across all archive members (1 TiB).
pub const MAX_TOTAL_BYTES: u64 = 1u64 << 40;

/// Maximum uncompressed size of any single archive member (64 GiB).
pub const MAX_FILE_BYTES: u64 = 1u64 << 36;

/// Maximum allowed size of `manifest.json`, `settings.json`, or legacy JSON (8 MiB).
pub const MAX_MANIFEST_BYTES: u64 = 8u64 << 20;

/// Maximum allowed uncompressed-to-compressed ratio (zip bomb defense).
pub const MAX_RATIO: u64 = 10_000;

/// Maximum character length of a single manifest warning string.
pub const MAX_WARNING_CHARS: usize = 500;

/// Maximum size of `backup-preferences.json` (1 MiB).
pub const MAX_PREFERENCES_BYTES: u64 = 1u64 << 20;

/// Maximum recorded scheduled archive paths retained in preferences.
pub const MAX_SCHEDULED_ARCHIVES: usize = 1_000;

/// Maximum supported legacy Python OpenWhisper / FioriVoce SQLite schema version
/// (covers Python OpenWhisper 2.9.16 through v24 schemas with `record_annotations` and `host_stats`).
pub const MAX_LEGACY_SCHEMA_VERSION: i64 = 24;

/// Unix file permissions stored on archived regular files (`0o100600`).
pub const REGULAR_FILE_UNIX_MODE: u32 = 0o100_600;

/// Chunk size used when streaming files into/out of archives and SHA-256 hashers.
const IO_CHUNK_BYTES: usize = 64 * 1024;

/// Owned top-level names holding audio/media recordings (excluded from text-only backups,
/// and the only owned entries permitted to contain nested subdirectories).
pub const RECORDING_NAMES: &[&str] = &[
    "recorded_audio.wav",
    ".recorded_audio-recovery",
    "recordings",
    "meetings",
    "remote_records",
    "captures",
];

/// Legacy history JSON files merged into the database snapshot and never archived raw.
pub const LEGACY_HISTORY_NAMES: &[&str] = &[
    "transcription_history.json",
    "transcription_history.json.bak",
];

/// Primary legacy JSON history filename.
pub const LEGACY_HISTORY_FILE: &str = "transcription_history.json";

/// Transient remote-records sync directory (excluded from portable backups).
pub const REMOTE_RECORDS_NAME: &str = "remote_records";

/// Audio file suffixes stored uncompressed inside the ZIP archive.
const STORED_AUDIO_SUFFIXES: &[&str] = &[".wav", ".mp3", ".flac", ".ogg", ".m4a", ".mp4"];

/// Settings key exempt from URL scrubbing because its strings are user paste snippets.
const URL_SCRUB_EXEMPT_KEY: &str = "dictation_snippets";

/// Saved automation lists whose entries are disabled upon backup/restore.
const AUTOMATION_LIST_KEYS: &[&str] = &[
    "automation_webhooks",
    "automation_programs",
    "automation_filters",
];

/// Substrings marking a JSON object key as secret material to strip during sanitization.
const SECRET_KEY_WORDS: &[&str] = &[
    "password",
    "secret",
    "private_key",
    "api_key",
    "credential",
    "token",
    "authorization",
    "header",
    "cookie",
];

/// Action kinds that execute external side effects and must be disabled on restore.
const ACTIVE_ACTION_KINDS: &[&str] = &["webhook", "program", "agent"];

// =============================================================================
// Error types
// =============================================================================

/// Unified error type for backup, restore, scheduling, lock gate, and data import.
#[derive(Debug, Error)]
pub enum BackupError {
    /// Domain, security, or format validation failure.
    #[error("{0}")]
    Message(String),

    /// Operation was canceled cooperatively via a cancellation token.
    #[error("backup operation canceled")]
    Canceled,

    /// Operation was refused because another incompatible activity or backup is active.
    #[error("busy: {0}")]
    Busy(String),

    /// Source application is currently running and holds its data lease.
    #[error("{0}")]
    SourceRunning(String),

    /// Underlying `ow-db` error.
    #[error("database error: {0}")]
    Db(#[from] DbError),

    /// Underlying SQLite driver error.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// Filesystem I/O error.
    #[error("io error: {0}")]
    Io(#[from] io::Error),

    /// JSON serialization or parsing error.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// ZIP archive read/write error.
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
}

/// Convenience result alias for backup and import operations.
pub type BackupResult<T> = Result<T, BackupError>;

// =============================================================================
// Product-scoped backup names
// =============================================================================

/// Concrete file, directory, and archive member names derived from an [`AppIdentity`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupNames {
    pub kind: BackupKind,
    pub identity: AppIdentity,
    pub format: String,
    pub extension: String,
    pub settings_file: String,
    pub database_file: String,
    pub restore_dir: String,
    pub owned: Vec<String>,
    pub sqlite_sidecars: Vec<String>,
    pub restore_names: Vec<String>,
    pub settings_member: String,
    pub database_member: String,
}

impl BackupNames {
    /// Build backup names for an [`AppIdentity`].
    #[must_use]
    pub fn for_identity(identity: AppIdentity) -> Self {
        let kind =
            BackupKind::from_format_id(identity.backup_format).unwrap_or(BackupKind::OpenWhisper);
        let settings_file = identity.settings_file.to_owned();
        let database_file = identity.database_file.to_owned();
        let owned = vec![
            settings_file.clone(),
            database_file.clone(),
            "transcription_history.json".to_owned(),
            "transcription_history.json.bak".to_owned(),
            "meetings.json".to_owned(),
            "meetings.json.bak".to_owned(),
            "recorded_audio.wav".to_owned(),
            ".recorded_audio-recovery".to_owned(),
            "recordings".to_owned(),
            "meetings".to_owned(),
            "captures".to_owned(),
            "remote_records".to_owned(),
            "scratchpad.txt".to_owned(),
        ];
        let sqlite_sidecars = vec![
            format!("{database_file}-wal"),
            format!("{database_file}-shm"),
            format!("{database_file}-journal"),
        ];
        let mut restore_names = owned.clone();
        restore_names.extend(sqlite_sidecars.iter().cloned());
        let settings_member = format!("data/{settings_file}");
        let database_member = format!("data/{database_file}");

        Self {
            kind,
            identity,
            format: identity.backup_format.to_owned(),
            extension: identity.backup_extension.to_owned(),
            settings_file,
            database_file,
            restore_dir: identity.restore_dir.to_owned(),
            owned,
            sqlite_sidecars,
            restore_names,
            settings_member,
            database_member,
        }
    }

    /// Build backup names for a [`BackupKind`].
    #[must_use]
    pub fn for_kind(kind: BackupKind) -> Self {
        Self::for_identity(kind.identity())
    }

    /// Primary OpenWhisper `.owbackup` names.
    #[must_use]
    pub fn openwhisper() -> Self {
        Self::for_identity(AppIdentity::openwhisper())
    }

    /// Legacy FioriVoce `.fvbackup` names.
    #[must_use]
    pub fn fiorivoce_legacy() -> Self {
        Self::for_identity(AppIdentity::fiorivoce_legacy())
    }

    /// Returns `true` if `name` is a top-level owned data entry.
    #[must_use]
    pub fn is_owned(&self, name: &str) -> bool {
        self.owned.iter().any(|candidate| candidate == name)
    }

    /// Returns `true` if `name` is one of the database's SQLite sidecar files (`-wal`, `-shm`, `-journal`).
    #[must_use]
    pub fn is_sqlite_sidecar(&self, name: &str) -> bool {
        self.sqlite_sidecars
            .iter()
            .any(|candidate| candidate == name)
    }

    /// Returns `true` if `name` is moved during restore application.
    #[must_use]
    pub fn is_restore_name(&self, name: &str) -> bool {
        self.restore_names.iter().any(|candidate| candidate == name)
    }
}

/// Returns `true` if `name` is a recording/media top-level entry.
#[must_use]
pub fn is_recording_name(name: &str) -> bool {
    RECORDING_NAMES.contains(&name)
}

/// Returns `true` if `name` is a legacy `transcription_history.json` file or `.bak`.
#[must_use]
pub fn is_legacy_history_name(name: &str) -> bool {
    LEGACY_HISTORY_NAMES.contains(&name)
}

// =============================================================================
// Public data structures
// =============================================================================

/// Per-member checksum record stored in `manifest.json` and returned in [`BackupInspection`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MemberChecksum {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// Structured result returned by [`inspect_backup`], [`validate_backup`], and [`BackupArchive::create`].
///
/// Serializes with camelCase keys for direct Tauri/UI consumption while accepting both camelCase
/// and legacy snake_case keys during deserialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct BackupInspection {
    pub path: PathBuf,
    #[serde(default, alias = "file_name")]
    pub file_name: String,
    pub kind: BackupKind,
    pub format: String,
    #[serde(alias = "format_version")]
    pub format_version: u32,
    #[serde(alias = "created_at")]
    pub created_at: String,
    #[serde(alias = "app_version")]
    pub app_version: String,
    #[serde(alias = "schema_version")]
    pub schema_version: i64,
    #[serde(alias = "include_recordings")]
    pub include_recordings: bool,
    #[serde(alias = "entry_count")]
    pub entry_count: u64,
    #[serde(alias = "meeting_count")]
    pub meeting_count: u64,
    #[serde(default, alias = "dictionary_count")]
    pub dictionary_count: u64,
    #[serde(alias = "file_count")]
    pub file_count: u64,
    #[serde(alias = "total_bytes")]
    pub total_bytes: u64,
    #[serde(alias = "archive_bytes")]
    pub archive_bytes: u64,
    #[serde(default, alias = "size_bytes")]
    pub size_bytes: u64,
    #[serde(default = "default_true", alias = "checksum_valid")]
    pub checksum_valid: bool,
    #[serde(default, alias = "sanitizer_notes")]
    pub sanitizer_notes: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub members: Vec<MemberChecksum>,
    #[serde(default, alias = "legacy_format")]
    pub legacy_format: bool,
}

fn default_true() -> bool {
    true
}

/// UI-facing backup archive summary DTO matching `ui/src/lib/ipc.ts::BackupArchiveInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct BackupArchiveInfo {
    pub file_path: String,
    pub file_name: String,
    /// Short archive format tag: `"owbackup"` or `"fvbackup"`.
    pub format: String,
    pub schema_version: i64,
    pub created_at: String,
    pub size_bytes: u64,
    pub entry_count: u64,
    pub meeting_count: u64,
    pub dictionary_count: u64,
    pub checksum_valid: bool,
    pub sanitizer_notes: Vec<String>,
}

impl BackupInspection {
    /// Convert this full inspection result into the compact camelCase [`BackupArchiveInfo`] DTO.
    #[must_use]
    pub fn to_archive_info(&self) -> BackupArchiveInfo {
        let file_path = self.path.to_string_lossy().into_owned();
        let file_name = if !self.file_name.is_empty() {
            self.file_name.clone()
        } else {
            self.path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let format = if self.legacy_format || self.kind == BackupKind::FioriVoceLegacy {
            "fvbackup".to_owned()
        } else {
            "owbackup".to_owned()
        };
        let size_bytes = if self.size_bytes > 0 {
            self.size_bytes
        } else {
            self.archive_bytes
        };
        BackupArchiveInfo {
            file_path,
            file_name,
            format,
            schema_version: self.schema_version,
            created_at: self.created_at.clone(),
            size_bytes,
            entry_count: self.entry_count,
            meeting_count: self.meeting_count,
            dictionary_count: self.dictionary_count,
            checksum_valid: self.checksum_valid,
            sanitizer_notes: self.sanitizer_notes.clone(),
        }
    }
}

impl From<&BackupInspection> for BackupArchiveInfo {
    fn from(value: &BackupInspection) -> Self {
        value.to_archive_info()
    }
}

/// Options controlling [`BackupArchive::create`] / [`create_backup`].
#[derive(Debug, Clone)]
pub struct BackupCreateOptions {
    pub data_root: PathBuf,
    pub include_recordings: bool,
    pub app_version: String,
    /// Save folders outside `data_root`, each with the group it is archived under
    /// (`recordings`, `meetings` or `walkthroughs`).
    pub external: Vec<(String, PathBuf)>,
    /// Optional open [`Database`] handle to snapshot via [`Database::backup_to_path`].
    /// When `None`, the database under `data_root` is opened via [`Database::open`].
    pub database: Option<Database>,
    /// Optional cooperative cancellation token checked during snapshotting and streaming.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Product identity used to name archive members (defaults to [`AppIdentity::openwhisper`]).
    pub identity: AppIdentity,
}

impl BackupCreateOptions {
    /// Construct default options for backing up `data_root` as `.owbackup`.
    #[must_use]
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self {
            data_root: data_root.into(),
            include_recordings: true,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            external: Vec::new(),
            database: None,
            cancel: None,
            identity: AppIdentity::openwhisper(),
        }
    }
}

/// Result returned by [`stage_restore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedRestore {
    pub stage_dir: PathBuf,
    pub stage_name: String,
    pub inspection: BackupInspection,
}

/// Result returned by [`apply_staged_restore`] when a pending restore was applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedRestore {
    pub previous_dir: PathBuf,
    pub stage_name: String,
}

/// Handle / namespace for creating, inspecting, and validating backup archives.
#[derive(Debug, Clone)]
pub struct BackupArchive {
    path: PathBuf,
}

impl BackupArchive {
    /// Wrap an existing archive path for inspection or validation.
    #[must_use]
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Return the filesystem path of this archive.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Create a verified Zip64 `.owbackup` archive at `destination`.
    pub fn create(
        destination: impl AsRef<Path>,
        options: &BackupCreateOptions,
    ) -> BackupResult<BackupInspection> {
        create_backup(destination, options)
    }

    /// Inspect and validate this archive (supports both `.owbackup` and `.fvbackup`).
    pub fn inspect(&self) -> BackupResult<BackupInspection> {
        inspect_backup(&self.path)
    }

    /// Validate this archive's manifest, paths, zip limits, checksums, settings, and SQLite DB.
    pub fn validate(&self) -> BackupResult<BackupInspection> {
        validate_backup(&self.path)
    }
}

// =============================================================================
// Internal manifest & restore metadata structs
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RestorePendingFile {
    stage: String,
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RestoreJournalFile {
    phase: String,
    stage: String,
    previous: String,
    stage_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LastRestoreFile {
    previous: String,
}

/// RAII temporary directory guard removed on drop.
pub(crate) struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    pub(crate) fn new_in(parent: &Path, prefix: &str) -> BackupResult<Self> {
        fs::create_dir_all(parent)?;
        let name = format!("{prefix}{}", Uuid::new_v4().simple());
        Self::create(parent.join(name))
    }

    pub(crate) fn create(path: PathBuf) -> BackupResult<Self> {
        fs::create_dir(&path)?;
        Ok(Self { path })
    }

    pub(crate) fn new_temp(prefix: &str) -> BackupResult<Self> {
        Self::new_in(&std::env::temp_dir(), prefix)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// =============================================================================
// Path, symlink, and archive member security validation
// =============================================================================

pub(crate) fn check_cancel(cancel: Option<&Arc<AtomicBool>>) -> BackupResult<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(BackupError::Canceled);
    }
    Ok(())
}

fn is_link_or_special(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    let kind = meta.file_type();
    kind.is_symlink() || (!kind.is_file() && !kind.is_dir())
}

/// Returns `true` if `path` is a symbolic link or Windows junction/reparse point.
pub(crate) fn is_symlink_or_reparse(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| is_link_or_special(&m))
}

/// Returns `true` if `path` exists and is a regular file (never a symlink/junction/dir).
pub(crate) fn is_regular_file(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => !is_link_or_special(&meta) && meta.file_type().is_file(),
        Err(_) => false,
    }
}

/// Returns `true` if `path` exists (without following symlinks).
pub(crate) fn path_exists_no_follow(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Normalize a path lexically (resolving `.` and `..` without hitting the filesystem).
pub(crate) fn normalize_lexical(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve a path cleanly (mirroring `std::filesystem::weakly_canonical` / Python `Path.resolve`):
/// canonicalizes the deepest existing ancestor and appends any non-existent normalized suffix.
/// Use the same spelling when comparing trusted profile paths to rebased database rows.
/// On Windows this removes the verbatim prefix added by canonicalization.
#[must_use]
pub fn resolve_path(path: &Path) -> PathBuf {
    let abs = normalize_lexical(path);
    if let Ok(canon) = fs::canonicalize(&abs) {
        return strip_windows_verbatim_prefix(canon);
    }
    let mut tail = Vec::new();
    let mut cursor = abs.as_path();
    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            let mut out = strip_windows_verbatim_prefix(canon_parent);
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        cursor = parent;
    }
    abs
}

fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{stripped}"));
        }
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn path_key_components(path: &Path) -> Vec<String> {
    let norm = resolve_path(path);
    norm.components()
        .map(|c| {
            let s = c.as_os_str().to_string_lossy().into_owned();
            if cfg!(windows) {
                s.to_ascii_lowercase()
            } else {
                s
            }
        })
        .collect()
}

/// Returns `true` if `candidate` is equal to or strictly inside `base`.
pub(crate) fn is_path_inside(candidate: &Path, base: &Path) -> bool {
    let cand = path_key_components(candidate);
    let root = path_key_components(base);
    cand.len() >= root.len() && cand[..root.len()] == root[..]
}

/// Returns relative POSIX path segments if `candidate` is strictly inside `base`.
pub(crate) fn relative_parts_under(candidate: &Path, base: &Path) -> Option<Vec<String>> {
    let cand_norm = resolve_path(candidate);
    let root_norm = resolve_path(base);
    let cand_keys = path_key_components(&cand_norm);
    let root_keys = path_key_components(&root_norm);
    if cand_keys.len() <= root_keys.len() || cand_keys[..root_keys.len()] != root_keys[..] {
        return None;
    }
    let raw_comps: Vec<String> = cand_norm
        .components()
        .skip(root_keys.len())
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if raw_comps.is_empty() {
        None
    } else {
        Some(raw_comps)
    }
}

/// Split and validate an archive member path against zip-slip, backslashes, NULs,
/// control characters, drive prefixes, `.` / `..`, and noncanonical paths.
pub fn member_parts(name: &str) -> BackupResult<Vec<&str>> {
    if name.is_empty()
        || name.contains('\\')
        || name.contains('\0')
        || name.starts_with('/')
        || name.bytes().any(|b| b < 32)
    {
        return Err(BackupError::Message(
            "Unsafe archive member name".to_owned(),
        ));
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(':'))
    {
        return Err(BackupError::Message(
            "Unsafe archive member name".to_owned(),
        ));
    }
    if parts.join("/") != name {
        return Err(BackupError::Message(
            "Noncanonical archive member name".to_owned(),
        ));
    }
    Ok(parts)
}

/// Validate that an archive member name is either `manifest.json` or an allowed owned `data/...` path.
pub fn safe_member(name: &str, names: &BackupNames) -> BackupResult<String> {
    let parts = member_parts(name)?;
    if name == MANIFEST_NAME {
        return Ok(name.to_owned());
    }
    check_owned_member(&parts, names)?;
    Ok(name.to_owned())
}

fn check_owned_member(parts: &[&str], names: &BackupNames) -> BackupResult<()> {
    if parts.len() < 2 || parts[0] != "data" || !names.is_owned(parts[1]) {
        return Err(BackupError::Message(
            "Archive contains a file outside owned data".to_owned(),
        ));
    }
    if is_legacy_history_name(parts[1]) || parts[1] == REMOTE_RECORDS_NAME {
        return Err(BackupError::Message(
            "Archive contains transient or raw legacy data".to_owned(),
        ));
    }
    if parts.len() > 2 && !is_recording_name(parts[1]) {
        return Err(BackupError::Message(
            "Archive contains an unexpected nested file".to_owned(),
        ));
    }
    if parts[1] == REMOTE_RECORDS_NAME && parts.len() > 2 && parts[2] == "cache" {
        return Err(BackupError::Message(
            "Archive contains remote cache".to_owned(),
        ));
    }
    if parts[1] == names.restore_dir {
        return Err(BackupError::Message(
            "Archive contains internal restore data".to_owned(),
        ));
    }
    Ok(())
}

/// Resolve a relative POSIX path under `root`, rejecting traversal and symlink components.
pub(crate) fn safe_path(root: &Path, relative: &str, names: &BackupNames) -> BackupResult<PathBuf> {
    if !names.is_sqlite_sidecar(relative)
        && !is_legacy_history_name(relative)
        && relative != REMOTE_RECORDS_NAME
    {
        safe_member(&format!("data/{relative}"), names)?;
    } else {
        member_parts(relative)?;
    }

    let mut cursor = root.to_path_buf();
    for part in relative.split('/') {
        cursor.push(part);
        if is_symlink_or_reparse(&cursor) {
            return Err(BackupError::Message(format!(
                "Symbolic links are not supported in backed-up data: {relative}"
            )));
        }
    }
    if !is_path_inside(&cursor, root) {
        return Err(BackupError::Message(
            "Path escapes the data directory".to_owned(),
        ));
    }
    Ok(cursor)
}

fn archived_separately(name: &str, include_recordings: bool, names: &BackupNames) -> bool {
    if name == names.database_file || name == names.settings_file {
        return true;
    }
    if is_legacy_history_name(name) || name == REMOTE_RECORDS_NAME {
        return true;
    }
    !include_recordings && is_recording_name(name)
}

/// Collect all owned data files (excluding DB, settings, legacy JSON, remote_records)
/// as `(archive_member_path, filesystem_path)` pairs in deterministic order.
pub(crate) fn collect_owned_files(
    root: &Path,
    names: &BackupNames,
    include_recordings: bool,
) -> BackupResult<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for name in &names.owned {
        if archived_separately(name, include_recordings, names) {
            continue;
        }
        let base = safe_path(root, name, names)?;
        if is_symlink_or_reparse(&base) {
            return Err(BackupError::Message(format!(
                "Symbolic links are not supported in backed-up data: {name}"
            )));
        }
        let Ok(meta) = fs::symlink_metadata(&base) else {
            continue;
        };
        if meta.file_type().is_file() {
            files.push((format!("data/{name}"), base));
        } else if meta.file_type().is_dir() {
            walk_owned_dir(&base, name, name, true, names, &mut files)?;
        } else {
            return Err(BackupError::Message(format!(
                "Unsupported data path: {name}"
            )));
        }
    }
    Ok(files)
}

pub(crate) fn walk_owned_dir(
    folder: &Path,
    relative: &str,
    top_name: &str,
    at_base: bool,
    names: &BackupNames,
    out: &mut Vec<(String, PathBuf)>,
) -> BackupResult<()> {
    let entries = fs::read_dir(folder)?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let meta = fs::symlink_metadata(&path)?;
        if is_link_or_special(&meta) {
            if meta.file_type().is_dir() {
                return Err(BackupError::Message(
                    "Symbolic links are not supported in backed-up data".to_owned(),
                ));
            }
            return Err(BackupError::Message(
                "Symbolic links and special files cannot be backed up".to_owned(),
            ));
        }
        if meta.file_type().is_dir() {
            if top_name == REMOTE_RECORDS_NAME && at_base && file_name == "cache" {
                continue;
            }
            dirs.push((file_name, path));
        } else if meta.file_type().is_file() {
            files.push((file_name, path));
        } else {
            return Err(BackupError::Message(
                "Symbolic links and special files cannot be backed up".to_owned(),
            ));
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    files.sort_by(|a, b| a.0.cmp(&b.0));

    for (file_name, path) in files {
        let member = format!("data/{relative}/{file_name}");
        safe_member(&member, names)?;
        out.push((member, path));
    }
    for (dir_name, path) in dirs {
        let child_rel = format!("{relative}/{dir_name}");
        walk_owned_dir(&path, &child_rel, top_name, false, names, out)?;
    }
    Ok(())
}

// =============================================================================
// Settings sanitization & secret/URL scrubbing
// =============================================================================

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SECRET_KEY_WORDS.iter().any(|word| lower.contains(word))
}

fn scrub_url_string(value: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let Some(scheme_len) = (if lower.starts_with("http://") {
        Some(4)
    } else if lower.starts_with("https://") {
        Some(5)
    } else {
        None
    }) else {
        return value.to_owned();
    };
    let scheme = &lower[..scheme_len];
    let rest = &value[scheme_len + 3..];
    // Split authority from path/query/fragment.
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() {
        return String::new();
    }
    let host_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    if host_port.is_empty() || host_port.chars().any(char::is_whitespace) {
        return String::new();
    }
    let after_auth = &rest[auth_end..];
    let path_end = after_auth.find(['?', '#']).unwrap_or(after_auth.len());
    let path = &after_auth[..path_end];
    format!("{scheme}://{host_port}{path}")
}

/// Recursively scrub secret-named keys and endpoint URL credentials/queries.
/// Strings below `dictation_snippets` are exempt from URL scrubbing.
#[must_use]
pub fn scrub_json_value(value: &Value, keep_urls: bool) -> Value {
    match value {
        Value::Object(map) => {
            let mut cleaned = Map::new();
            for (k, v) in map {
                if !is_secret_key(k) {
                    cleaned.insert(
                        k.clone(),
                        scrub_json_value(v, keep_urls || k == URL_SCRUB_EXEMPT_KEY),
                    );
                }
            }
            Value::Object(cleaned)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| scrub_json_value(item, keep_urls))
                .collect(),
        ),
        Value::String(s) if !keep_urls => Value::String(scrub_url_string(s)),
        other => other.clone(),
    }
}

fn sanitize_actions_value(raw: &Value) -> Value {
    let Some(items) = raw.as_array() else {
        return Value::Array(Vec::new());
    };
    let mut rows = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let mut scrubbed = scrub_json_value(item, false);
        if let Some(scrubbed_obj) = scrubbed.as_object_mut() {
            if kind == "open_link"
                && let Some(template) = obj
                    .get("params")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get("template"))
            {
                let params_entry = scrubbed_obj
                    .entry("params".to_owned())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(params_obj) = params_entry.as_object_mut() {
                    params_obj.insert("template".to_owned(), template.clone());
                }
            }
            if ACTIVE_ACTION_KINDS.contains(&kind) {
                scrubbed_obj.insert("enabled".to_owned(), Value::Bool(false));
            }
        }
        rows.push(scrubbed);
    }
    Value::Array(rows)
}

/// Sanitize a raw settings JSON object for portable backup or cross-machine restore.
///
/// Combines [`AppSettings::sanitize_for_restore`] with recursive secret/URL scrubbing,
/// disabling saved webhooks/programs/filters and active actions while preserving
/// `dictation_snippets` URLs and unknown `extra` keys.
#[must_use]
pub fn sanitize_settings_value(settings: &Value) -> Value {
    let mut map = settings.as_object().cloned().unwrap_or_default();

    // Remove machine-specific pairings, consent grants, and local folder paths.
    for key in [
        "remote_engine_client",
        "remote_host_devices",
        "remote_host_save_directory",
        "remote_host_client_directories",
        "rust_previous_host_directories",
        "rust_previous_device_folders",
        "meeting_context_folder_path",
        "save_directory",
        "recordings_directory",
        "meetings_directory",
        "captures_directory",
        "fv_cleanup_agent_consent",
        "cleanup_agent_consent",
        "fv_meeting_remote_fingerprint",
    ] {
        map.remove(key);
    }

    let forced = [
        ("remote_host_enabled", json!(false)),
        ("remote_host_model_management", json!(false)),
        ("remote_host_tailscale_trust", json!(false)),
        ("remote_host_keep_records", json!(false)),
        ("remote_host_manage_mcp", json!(false)),
        ("remote_client_history", json!(false)),
        ("remote_records_location", json!("local")),
        ("mcp_enabled", json!(false)),
        ("mcp_tailscale_enabled", json!(false)),
        ("meeting_server_bind", json!("localhost")),
        ("meeting_web_ui_enabled", json!(false)),
        ("meeting_context_folder_enabled", json!(false)),
        ("meeting_context_folder_path", json!("")),
        ("meeting_remote_fingerprint", json!("")),
        ("api_run_actions", json!(false)),
        ("api_control_recording", json!(false)),
        ("api_text_filters", json!(false)),
        ("api_agent_prompts", json!(false)),
        ("api_manage_personalization", json!(false)),
        ("api_control_meetings", json!(false)),
        ("api_meeting_intelligence", json!(false)),
        ("api_read_walkthroughs", json!(false)),
        ("api_control_walkthroughs", json!(false)),
        ("api_manage_cleanup_rules", json!(false)),
        ("api_control_app", json!(false)),
        ("mcp_events_enabled", json!(false)),
        ("meeting_cloud_consent_given", json!(false)),
        ("meeting_insight_review", json!(false)),
        ("meeting_insight_review_consent", json!("")),
    ];
    for (k, v) in forced {
        map.insert(k.to_owned(), v);
    }
    map.insert(
        "meeting_audio_upload_consent_given".to_owned(),
        json!(false),
    );

    for list_key in AUTOMATION_LIST_KEYS {
        if let Some(Value::Array(items)) = map.get_mut(*list_key) {
            for item in items {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("enabled".to_owned(), Value::Bool(false));
                }
            }
        }
    }

    let raw_actions = map.remove("actions");
    let mut cleaned = scrub_json_value(&Value::Object(map), false);
    if let Some(actions) = raw_actions
        && !actions.is_null()
        && let Some(obj) = cleaned.as_object_mut()
    {
        obj.insert("actions".to_owned(), sanitize_actions_value(&actions));
    }

    // Run typed `AppSettings::sanitize_for_restore` when the JSON conforms to `AppSettings`
    // while keeping any extra/unknown keys intact.
    if let Ok(mut typed) = serde_json::from_value::<AppSettings>(cleaned.clone()) {
        typed.sanitize_for_restore();
        if let Ok(serialized) = serde_json::to_value(&typed) {
            // Re-apply URL/secret scrub on the serialized output in case defaults or extra keys remain.
            let mut merged = match serialized {
                Value::Object(mut obj) => {
                    // Preserve scrubbed actions (already sanitized above).
                    if let Some(actions) = cleaned.get("actions") {
                        obj.insert("actions".to_owned(), actions.clone());
                    }
                    Value::Object(obj)
                }
                other => other,
            };
            if let Some(obj) = merged.as_object_mut() {
                for list_key in AUTOMATION_LIST_KEYS {
                    if let Some(Value::Array(items)) = obj.get_mut(*list_key) {
                        for item in items {
                            if let Some(item_obj) = item.as_object_mut() {
                                item_obj.insert("enabled".to_owned(), Value::Bool(false));
                            }
                        }
                    }
                }
            }
            return merged;
        }
    }

    cleaned
}

/// Read a settings JSON file from disk, enforcing regular-file and object-root constraints.
pub(crate) fn read_settings_json(path: &Path) -> BackupResult<Value> {
    if !path_exists_no_follow(path) {
        return Ok(Value::Object(Map::new()));
    }
    if is_symlink_or_reparse(path) || !is_regular_file(path) {
        return Err(BackupError::Message("Settings path is unsafe".to_owned()));
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(BackupError::Message(
            "Settings file is too large".to_owned(),
        ));
    }
    let text = fs::read_to_string(path)
        .map_err(|_| BackupError::Message("Settings JSON cannot be read".to_owned()))?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|_| BackupError::Message("Settings JSON cannot be read".to_owned()))?;
    if !parsed.is_object() {
        return Err(BackupError::Message(
            "Settings JSON must be an object".to_owned(),
        ));
    }
    Ok(parsed)
}

pub(crate) fn serialize_settings_pretty(settings: &Value) -> BackupResult<String> {
    let mut text = serde_json::to_string_pretty(settings)?;
    text.push('\n');
    Ok(text)
}

// =============================================================================
// SQLite inspection, snapshotting, sanitizing, and rebasing
// =============================================================================

pub(crate) fn has_table(conn: &Connection, table: &str) -> BackupResult<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            params![table],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub(crate) fn table_columns(conn: &Connection, table: &str) -> BackupResult<BTreeSet<String>> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut cols = BTreeSet::new();
    for row in rows {
        cols.insert(row?);
    }
    Ok(cols)
}

/// Determine the schema version of either a native `ow-db` (`schema_migrations`) or
/// legacy OpenWhisper/FioriVoce (`schema_version`) SQLite database.
pub(crate) fn read_db_schema_version(conn: &Connection) -> BackupResult<(i64, bool)> {
    if has_table(conn, "schema_migrations")? {
        let v: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?;
        return Ok((v, false));
    }
    if has_table(conn, "schema_version")? {
        let v: Option<i64> = conn
            .query_row("SELECT version FROM schema_version LIMIT 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        return Ok((v.unwrap_or(0), true));
    }
    Ok((0, false))
}

fn validate_schema_version(version: i64, is_legacy: bool) -> BackupResult<()> {
    let max_supported = if is_legacy {
        MAX_LEGACY_SCHEMA_VERSION
    } else {
        LATEST_SCHEMA_VERSION
    };
    if version < 0 || version > max_supported {
        return Err(BackupError::Message(
            "Database schema is newer than this app".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) fn quick_check_db(conn: &Connection) -> BackupResult<()> {
    let status: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if status != "ok" {
        return Err(BackupError::Message(
            "Backup database failed SQLite integrity check".to_owned(),
        ));
    }
    let mut fk_stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = fk_stmt.query([])?;
    if rows.next()?.is_some() {
        return Err(BackupError::Message(
            "Backup database has broken foreign keys".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) fn meeting_is_live(conn: &Connection) -> BackupResult<bool> {
    for table in ["meetings", "meeting_sessions"] {
        if has_table(conn, table)? && table_columns(conn, table)?.contains("status") {
            let sql = format!("SELECT 1 FROM {table} WHERE status IN ('active', 'paused') LIMIT 1");
            let found: Option<i64> = conn.query_row(&sql, [], |row| row.get(0)).optional()?;
            if found.is_some() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn count_db_entries_and_meetings(conn: &Connection) -> BackupResult<(u64, u64)> {
    let entries = if has_table(conn, "transcription_history")? {
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM transcription_history", [], |row| {
            row.get(0)
        })?;
        u64::try_from(n.max(0)).unwrap_or(0)
    } else {
        0
    };

    let meetings = if has_table(conn, "meetings")? {
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM meetings", [], |row| row.get(0))?;
        u64::try_from(n.max(0)).unwrap_or(0)
    } else if has_table(conn, "meeting_sessions")? {
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM meeting_sessions", [], |row| {
            row.get(0)
        })?;
        u64::try_from(n.max(0)).unwrap_or(0)
    } else {
        0
    };

    Ok((entries, meetings))
}

pub(crate) fn count_db_dictionary_terms(conn: &Connection) -> BackupResult<u64> {
    if has_table(conn, "dictionary_terms")? {
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM dictionary_terms", [], |row| {
            row.get(0)
        })?;
        Ok(u64::try_from(n.max(0)).unwrap_or(0))
    } else {
        Ok(0)
    }
}

/// Snapshot a database to `output` using [`Database::backup_to_path`] when possible,
/// refusing if a live meeting is active.
pub(crate) fn snapshot_database_via_handle(
    source_path: &Path,
    open_db: Option<&Database>,
    output: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> BackupResult<i64> {
    check_cancel(cancel)?;
    if let Some(db) = open_db {
        let live = db.with_conn(|conn| Ok(meeting_is_live(conn).unwrap_or(false)))?;
        if live {
            return Err(BackupError::Message(
                "End the live meeting before creating a backup".to_owned(),
            ));
        }
        db.backup_to_path(output)?;
    } else if path_exists_no_follow(source_path) {
        if is_symlink_or_reparse(source_path) || !is_regular_file(source_path) {
            return Err(BackupError::Message("Database path is unsafe".to_owned()));
        }
        // Inspect read-only first to check live meetings and detect whether this is a legacy DB.
        let ro_conn = Connection::open_with_flags(
            source_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        ro_conn.busy_timeout(std::time::Duration::from_secs(30))?;
        if meeting_is_live(&ro_conn)? {
            return Err(BackupError::Message(
                "End the live meeting before creating a backup".to_owned(),
            ));
        }
        let (_, is_legacy) = read_db_schema_version(&ro_conn)?;
        drop(ro_conn);

        if is_legacy {
            snapshot_readonly_connection(source_path, output)?;
        } else {
            let db = Database::open(source_path)?;
            db.backup_to_path(output)?;
            db.close()?;
        }
    } else {
        let db = Database::open(output)?;
        db.close()?;
    }

    check_cancel(cancel)?;
    let verify = Connection::open(output)?;
    quick_check_db(&verify)?;
    let (schema_version, _) = read_db_schema_version(&verify)?;
    Ok(schema_version)
}

pub(crate) fn snapshot_readonly_connection(source: &Path, output: &Path) -> BackupResult<()> {
    let src = Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    src.busy_timeout(std::time::Duration::from_secs(30))?;
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut dst = Connection::open(output)?;
    let backup = rusqlite::backup::Backup::new(&src, &mut dst)?;
    backup.run_to_completion(256, std::time::Duration::from_millis(50), None)?;
    Ok(())
}

/// Merge legacy `transcription_history.json` into `db_path` when `transcription_history` is empty.
/// Returns the number of entries merged.
pub(crate) fn merge_legacy_history_into_db(
    db_path: &Path,
    source_root: &Path,
) -> BackupResult<usize> {
    let legacy = source_root.join(LEGACY_HISTORY_FILE);
    if !path_exists_no_follow(&legacy) {
        return Ok(0);
    }
    if is_symlink_or_reparse(&legacy) || !is_regular_file(&legacy) {
        return Err(BackupError::Message(
            "Legacy history JSON is unsafe or too large".to_owned(),
        ));
    }
    if fs::symlink_metadata(&legacy)?.len() > MAX_MANIFEST_BYTES {
        return Err(BackupError::Message(
            "Legacy history JSON is unsafe or too large".to_owned(),
        ));
    }

    let conn = Connection::open(db_path)?;
    if !has_table(&conn, "transcription_history")? {
        return Err(BackupError::Message(
            "Cannot merge legacy history into this database schema".to_owned(),
        ));
    }
    let has_rows: Option<i64> = conn
        .query_row("SELECT 1 FROM transcription_history LIMIT 1", [], |row| {
            row.get(0)
        })
        .optional()?;
    if has_rows.is_some() {
        return Ok(0);
    }
    let (_, is_legacy_schema) = read_db_schema_version(&conn)?;
    drop(conn);

    let text = fs::read_to_string(&legacy)
        .map_err(|_| BackupError::Message("Legacy history JSON is invalid".to_owned()))?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|_| BackupError::Message("Legacy history JSON is invalid".to_owned()))?;
    let entries = parsed
        .as_object()
        .and_then(|o| o.get("entries"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            BackupError::Message("Legacy history JSON has no valid entries list".to_owned())
        })?;
    for entry in entries {
        let valid_id = entry
            .as_object()
            .and_then(|o| o.get("id"))
            .and_then(Value::as_str)
            .is_some();
        if !valid_id {
            return Err(BackupError::Message(
                "Legacy history entry is invalid".to_owned(),
            ));
        }
    }

    if !is_legacy_schema {
        let db = Database::open(db_path)?;
        let report = HistoryRepository::new(db.clone())
            .import_legacy_json_str(&text, &LegacyImportOptions::default())?;
        db.close()?;
        Ok(report.imported)
    } else {
        let mut conn = Connection::open(db_path)?;
        let cols = table_columns(&conn, "transcription_history")?;
        for req in ["id", "text", "timestamp", "model"] {
            if !cols.contains(req) {
                return Err(BackupError::Message(
                    "Cannot merge legacy history into this database schema".to_owned(),
                ));
            }
        }
        let allowed = [
            "id",
            "text",
            "raw_text",
            "timestamp",
            "model",
            "audio_file",
            "transcription_time",
            "audio_duration",
            "file_size",
        ];
        let tx = conn.transaction()?;
        let mut count = 0usize;
        for entry in entries {
            let obj = entry.as_object().ok_or_else(|| {
                BackupError::Message("Legacy history entry is invalid".to_owned())
            })?;
            let mut col_names = Vec::new();
            let mut placeholders = Vec::new();
            let mut values: Vec<rusqlite::types::Value> = Vec::new();
            for col in allowed {
                if !cols.contains(col) {
                    continue;
                }
                col_names.push(col);
                placeholders.push("?");
                let raw_val = obj.get(col).unwrap_or(&Value::Null);
                let sql_val = if matches!(col, "text" | "timestamp" | "model") && raw_val.is_null()
                {
                    rusqlite::types::Value::Text(String::new())
                } else {
                    json_to_sql_value(raw_val)
                };
                values.push(sql_val);
            }
            let sql = format!(
                "INSERT OR REPLACE INTO transcription_history ({}) VALUES ({})",
                col_names.join(","),
                placeholders.join(",")
            );
            tx.execute(&sql, rusqlite::params_from_iter(values))?;
            count += 1;
        }
        tx.commit()?;
        Ok(count)
    }
}

fn json_to_sql_value(v: &Value) -> rusqlite::types::Value {
    match v {
        Value::Null => rusqlite::types::Value::Null,
        Value::Bool(b) => rusqlite::types::Value::Integer(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                rusqlite::types::Value::Integer(i)
            } else if let Some(f) = n.as_f64() {
                rusqlite::types::Value::Real(f)
            } else {
                rusqlite::types::Value::Text(n.to_string())
            }
        }
        Value::String(s) => rusqlite::types::Value::Text(s.clone()),
        other => rusqlite::types::Value::Text(other.to_string()),
    }
}

pub(crate) struct SanitizedDatabase {
    pub(crate) schema_version: i64,
    pub(crate) warnings: Vec<String>,
    pub(crate) required_assets: BTreeSet<String>,
    pub(crate) meeting_dirs: HashMap<String, String>,
}

fn relative_under_group(
    path_text: &str,
    root: &Path,
    group: &str,
    names: &BackupNames,
) -> BackupResult<Option<String>> {
    if path_text.trim().is_empty() {
        return Ok(None);
    }
    if let Some(stripped) = path_text.strip_prefix(PATH_MARKER) {
        if stripped.starts_with(&format!("{group}/")) {
            safe_member(&format!("data/{stripped}"), names)?;
            return Ok(Some(stripped.to_owned()));
        }
        return Ok(None);
    }
    let raw_path = Path::new(path_text);
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        root.join(raw_path)
    };
    let Some(parts) = relative_parts_under(&candidate, root) else {
        return Ok(None);
    };
    if parts.first().map(String::as_str) != Some(group) {
        return Ok(None);
    }
    let joined = parts.join("/");
    safe_member(&format!("data/{joined}"), names)?;
    Ok(Some(joined))
}

/// Like [`relative_under_group`], also for files in a save folder outside `root`.
fn relative_to_backup(
    path_text: &str,
    root: &Path,
    external: &[(String, PathBuf)],
    group: &str,
    names: &BackupNames,
) -> BackupResult<Option<String>> {
    if let Some(rel) = relative_under_group(path_text, root, group, names)? {
        return Ok(Some(rel));
    }
    // A retained meeting grants access to exactly one spool, never its
    // siblings. Map both the spool itself and its chunk paths.
    if group == "meetings" {
        let path = Path::new(path_text);
        for (prefix, folder) in external {
            let Some(name) = prefix.strip_prefix("meetings/") else {
                continue;
            };
            if name.contains('/') || !path.starts_with(folder) {
                continue;
            }
            let joined = if path == folder {
                prefix.clone()
            } else if let Some(parts) = relative_parts_under(path, folder) {
                format!("{prefix}/{}", parts.join("/"))
            } else {
                continue;
            };
            safe_member(&format!("data/{joined}"), names)?;
            return Ok(Some(joined));
        }
    }
    for (_, folder) in external.iter().filter(|(g, _)| g == group) {
        if let Some(parts) = relative_parts_under(Path::new(path_text), folder)
            && !parts.is_empty()
        {
            let joined = format!("{group}/{}", parts.join("/"));
            safe_member(&format!("data/{joined}"), names)?;
            return Ok(Some(joined));
        }
    }
    Ok(None)
}

/// The file behind an archive path such as `recordings/a.wav`.
fn locate_owned(root: &Path, external: &[(String, PathBuf)], relative: &str) -> PathBuf {
    external
        .iter()
        .filter_map(|(group, folder)| {
            let rest = relative.strip_prefix(group.as_str())?.strip_prefix('/')?;
            Some(join_relative_parts(folder, rest))
        })
        .find(|path| path_exists_no_follow(path))
        .unwrap_or_else(|| join_relative_parts(root, relative))
}

fn is_absolute_path_text(text: &str) -> bool {
    let p = Path::new(text);
    if p.is_absolute() {
        return true;
    }
    // Also catch cross-platform absolute paths (POSIX `/` or Windows `C:\` / `C:/`).
    if text.starts_with('/') || text.starts_with('\\') {
        return true;
    }
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn join_relative_parts(root: &Path, relative_posix: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for part in relative_posix.split('/') {
        out.push(part);
    }
    out
}

/// Sanitize a snapshotted SQLite database for portable archival:
/// - Forces `PRAGMA journal_mode=DELETE`
/// - Normalizes meeting `spool_dir` and `meeting_audio_chunks.file_path` with [`PATH_MARKER`]
/// - Clears or normalizes history audio paths (`audio_path` / `audio_file`)
/// - Regenerates legacy meeting host/guest tokens and clears transient host/sync state
pub(crate) fn sanitize_database(
    db_path: &Path,
    source_root: &Path,
    external: &[(String, PathBuf)],
    include_recordings: bool,
    names: &BackupNames,
) -> BackupResult<SanitizedDatabase> {
    let mut conn = Connection::open(db_path)?;
    conn.execute_batch("PRAGMA journal_mode = DELETE;")?;
    let (schema_version, is_legacy) = read_db_schema_version(&conn)?;
    validate_schema_version(schema_version, is_legacy)?;

    let mut warnings = Vec::new();
    let mut required_assets = BTreeSet::new();
    let mut meeting_dirs = HashMap::new();

    // A lightweight backup excludes paired bundles. Their search index
    // must not carry their content back into an otherwise empty restore.
    let strip_paired = !include_recordings
        && has_table(&conn, "host_record_index")?
        && conn.query_row("SELECT EXISTS(SELECT 1 FROM host_record_index)", [], |r| {
            r.get::<_, bool>(0)
        })?;
    if strip_paired {
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")?;
    }
    let tx = conn.transaction()?;
    if strip_paired {
        tx.execute_batch("
            DELETE FROM transcription_history WHERE id IN (SELECT local_id FROM host_record_index WHERE kind='dictation');
            DELETE FROM meetings WHERE id IN (SELECT local_id FROM host_record_index WHERE kind='meeting');
            DELETE FROM record_annotations WHERE record_id IN (SELECT local_id FROM host_record_index);
            DELETE FROM host_record_index;
            INSERT INTO transcription_history_fts(transcription_history_fts) VALUES('rebuild');
            INSERT INTO meetings_fts(meetings_fts) VALUES('rebuild');
            INSERT INTO meeting_segments_fts(meeting_segments_fts) VALUES('rebuild');
            INSERT INTO meeting_insights_fts(meeting_insights_fts) VALUES('rebuild');
            INSERT INTO meeting_cards_fts(meeting_cards_fts) VALUES('rebuild');
        ")?;
    }

    // 1. Native `meetings` table (`spool_dir`)
    if has_table(&tx, "meetings")? {
        let cols = table_columns(&tx, "meetings")?;
        if cols.contains("id") && cols.contains("spool_dir") {
            let rows: Vec<(String, Option<String>)> = {
                let mut stmt = tx.prepare("SELECT id, spool_dir FROM meetings")?;
                let iter = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                let mut out = Vec::new();
                for r in iter {
                    out.push(r?);
                }
                out
            };
            for (meeting_id, spool_dir) in rows {
                let Some(dir_text) = spool_dir.filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                let rel = match relative_to_backup(
                    &dir_text,
                    source_root,
                    external,
                    "meetings",
                    names,
                )? {
                    Some(rel) => rel,
                    None => {
                        if include_recordings {
                            return Err(BackupError::Message(
                                "A meeting stores audio outside the data directory".to_owned(),
                            ));
                        }
                        format!("meetings/{meeting_id}")
                    }
                };
                meeting_dirs.insert(rel.clone(), meeting_id.clone());
                let marked = format!("{PATH_MARKER}{rel}");
                tx.execute(
                    "UPDATE meetings SET spool_dir = ?1 WHERE id = ?2",
                    params![marked, meeting_id],
                )?;
            }
        }
    }

    // 2. Legacy `meeting_sessions` table
    if has_table(&tx, "meeting_sessions")? {
        let cols = table_columns(&tx, "meeting_sessions")?;
        if cols.contains("id") && cols.contains("spool_dir") {
            let rows: Vec<(String, Option<String>)> = {
                let mut stmt = tx.prepare("SELECT id, spool_dir FROM meeting_sessions")?;
                let iter = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                let mut out = Vec::new();
                for r in iter {
                    out.push(r?);
                }
                out
            };
            for (meeting_id, spool_dir) in rows {
                let dir_text = spool_dir.unwrap_or_default();
                let rel = match relative_to_backup(
                    &dir_text,
                    source_root,
                    external,
                    "meetings",
                    names,
                )? {
                    Some(rel) => rel,
                    None => {
                        if include_recordings {
                            return Err(BackupError::Message(
                                "A meeting stores audio outside the data directory".to_owned(),
                            ));
                        }
                        format!("meetings/{meeting_id}")
                    }
                };
                meeting_dirs.insert(rel.clone(), meeting_id.clone());
                let marked = format!("{PATH_MARKER}{rel}");
                let mut sets = vec!["spool_dir = ?".to_owned()];
                let mut vals: Vec<rusqlite::types::Value> =
                    vec![rusqlite::types::Value::Text(marked)];
                for token_col in ["host_token", "guest_token"] {
                    if cols.contains(token_col) {
                        sets.push(format!("{token_col} = ?"));
                        vals.push(rusqlite::types::Value::Text(format!(
                            "{}{}",
                            Uuid::new_v4().simple(),
                            Uuid::new_v4().simple()
                        )));
                    }
                }
                for clear_col in [
                    "asr_remote_json",
                    "agent_endpoint_json",
                    "app_pid",
                    "app_heartbeat_at",
                ] {
                    if cols.contains(clear_col) {
                        sets.push(format!("{clear_col} = NULL"));
                    }
                }
                vals.push(rusqlite::types::Value::Text(meeting_id));
                let sql = format!(
                    "UPDATE meeting_sessions SET {} WHERE id = ?",
                    sets.join(", ")
                );
                tx.execute(&sql, rusqlite::params_from_iter(vals))?;
            }
        }
    }

    // 3. Legacy `meeting_audio_chunks` table
    if has_table(&tx, "meeting_audio_chunks")? {
        if !include_recordings {
            if has_table(&tx, "meeting_segments")?
                && table_columns(&tx, "meeting_segments")?.contains("chunk_id")
            {
                tx.execute("UPDATE meeting_segments SET chunk_id = NULL", [])?;
            }
            tx.execute("DELETE FROM meeting_audio_chunks", [])?;
        } else {
            let chunks: Vec<(rusqlite::types::Value, Option<String>)> = {
                let mut stmt = tx.prepare("SELECT id, file_path FROM meeting_audio_chunks")?;
                let iter = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                let mut out = Vec::new();
                for r in iter {
                    out.push(r?);
                }
                out
            };
            for (chunk_id, file_path) in chunks {
                let path_text = file_path.unwrap_or_default();
                let Some(rel) =
                    relative_to_backup(&path_text, source_root, external, "meetings", names)?
                else {
                    return Err(BackupError::Message(
                        "A meeting chunk points outside the data directory".to_owned(),
                    ));
                };
                if !is_regular_file(&locate_owned(source_root, external, &rel)) {
                    return Err(BackupError::Message(format!(
                        "Meeting chunk {:?} has no local audio file",
                        chunk_id
                    )));
                }
                required_assets.insert(format!("data/{rel}"));
                let marked = format!("{PATH_MARKER}{rel}");
                tx.execute(
                    "UPDATE meeting_audio_chunks SET file_path = ?1 WHERE id = ?2",
                    params![marked, chunk_id],
                )?;
            }
        }
    }

    // 4. `transcription_history` audio references (`audio_path` in ow-db, `audio_file` in legacy)
    if has_table(&tx, "transcription_history")? {
        let cols = table_columns(&tx, "transcription_history")?;
        for audio_col in ["audio_path", "audio_file"] {
            if !cols.contains(audio_col) {
                continue;
            }
            if !include_recordings {
                tx.execute(
                    &format!("UPDATE transcription_history SET {audio_col} = NULL"),
                    [],
                )?;
                continue;
            }
            let rows: Vec<(String, String)> = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT id, {audio_col} FROM transcription_history WHERE {audio_col} IS NOT NULL"
                ))?;
                let iter = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                let mut out = Vec::new();
                for r in iter {
                    out.push(r?);
                }
                out
            };
            for (row_id, audio_text) in rows {
                if audio_text.trim().is_empty() {
                    tx.execute(
                        &format!(
                            "UPDATE transcription_history SET {audio_col} = NULL WHERE id = ?1"
                        ),
                        params![row_id],
                    )?;
                    continue;
                }
                if is_absolute_path_text(&audio_text) || audio_text.starts_with(PATH_MARKER) {
                    let rel = relative_to_backup(
                        &audio_text,
                        source_root,
                        external,
                        "recordings",
                        names,
                    )?;
                    match rel {
                        None => {
                            warnings
                                .push(format!("History entry {row_id} refers to external audio"));
                            tx.execute(
                                &format!(
                                    "UPDATE transcription_history SET {audio_col} = NULL WHERE id = ?1"
                                ),
                                params![row_id],
                            )?;
                        }
                        Some(rel) => {
                            if is_regular_file(&locate_owned(source_root, external, &rel)) {
                                required_assets.insert(format!("data/{rel}"));
                                let normalized = if audio_col == "audio_path" {
                                    format!("{PATH_MARKER}{rel}")
                                } else {
                                    rel.strip_prefix("recordings/").unwrap_or(&rel).to_owned()
                                };
                                tx.execute(
                                    &format!(
                                        "UPDATE transcription_history SET {audio_col} = ?1 WHERE id = ?2"
                                    ),
                                    params![normalized, row_id],
                                )?;
                            } else {
                                warnings.push(format!(
                                    "History entry {row_id} has no local audio file"
                                ));
                                tx.execute(
                                    &format!(
                                        "UPDATE transcription_history SET {audio_col} = NULL WHERE id = ?1"
                                    ),
                                    params![row_id],
                                )?;
                            }
                        }
                    }
                } else {
                    // Relative path under `recordings/` (or already starting with `recordings/`)
                    let candidate_rel = if audio_text.starts_with("recordings/") {
                        audio_text.clone()
                    } else {
                        format!("recordings/{audio_text}")
                    };
                    if safe_member(&format!("data/{candidate_rel}"), names).is_err() {
                        tx.execute(
                            &format!(
                                "UPDATE transcription_history SET {audio_col} = NULL WHERE id = ?1"
                            ),
                            params![row_id],
                        )?;
                        continue;
                    }
                    if is_regular_file(&locate_owned(source_root, external, &candidate_rel)) {
                        required_assets.insert(format!("data/{candidate_rel}"));
                    } else {
                        warnings.push(format!("History entry {row_id} has no local audio file"));
                        tx.execute(
                            &format!(
                                "UPDATE transcription_history SET {audio_col} = NULL WHERE id = ?1"
                            ),
                            params![row_id],
                        )?;
                    }
                }
            }
        }
    }

    // 5. Clear transient remote record sync table if present
    if has_table(&tx, "record_sync")? {
        tx.execute("DELETE FROM record_sync", [])?;
    }

    tx.commit()?;
    quick_check_db(&conn)?;

    Ok(SanitizedDatabase {
        schema_version,
        warnings,
        required_assets,
        meeting_dirs,
    })
}

/// Rebase `PATH_MARKER` database paths onto `target_root` during staging.
pub(crate) fn rebase_database(
    db_path: &Path,
    target_root: &Path,
    expected_schema: i64,
    include_recordings: bool,
    names: &BackupNames,
) -> BackupResult<()> {
    let mut conn = Connection::open(db_path)?;
    quick_check_db(&conn)?;
    let (schema_version, _) = read_db_schema_version(&conn)?;
    if schema_version != expected_schema || meeting_is_live(&conn)? {
        return Err(BackupError::Message(
            "Backup database has incompatible or live meeting state".to_owned(),
        ));
    }

    let tx = conn.transaction()?;

    for (table, column) in [
        ("meetings", "spool_dir"),
        ("meeting_sessions", "spool_dir"),
        ("meeting_audio_chunks", "file_path"),
    ] {
        if !has_table(&tx, table)? || !table_columns(&tx, table)?.contains(column) {
            continue;
        }
        let rows: Vec<(rusqlite::types::Value, Option<String>)> = {
            let mut stmt = tx.prepare(&format!("SELECT id, {column} FROM {table}"))?;
            let iter = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut out = Vec::new();
            for r in iter {
                out.push(r?);
            }
            out
        };
        for (row_id, val) in rows {
            let Some(text) = val else {
                if table == "meetings" {
                    continue;
                }
                return Err(BackupError::Message(
                    "Backup database contains an unsafe data path".to_owned(),
                ));
            };
            if table == "meetings" && text.trim().is_empty() {
                continue;
            }
            let Some(rel) = text.strip_prefix(PATH_MARKER) else {
                return Err(BackupError::Message(
                    "Backup database contains an unsafe data path".to_owned(),
                ));
            };
            if !rel.starts_with("meetings/") {
                return Err(BackupError::Message(
                    "Backup database contains an unsafe meeting path".to_owned(),
                ));
            }
            let rebased = safe_path(target_root, rel, names)?;
            tx.execute(
                &format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2"),
                params![rebased.to_string_lossy().into_owned(), row_id],
            )?;
        }
    }

    // Rebase marked history `audio_path` / `audio_file` entries onto `target_root`.
    if has_table(&tx, "transcription_history")? {
        let cols = table_columns(&tx, "transcription_history")?;
        for audio_col in ["audio_path", "audio_file"] {
            if !cols.contains(audio_col) {
                continue;
            }
            let rows: Vec<(String, String)> = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT id, {audio_col} FROM transcription_history WHERE {audio_col} IS NOT NULL"
                ))?;
                let iter = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                let mut out = Vec::new();
                for r in iter {
                    out.push(r?);
                }
                out
            };
            for (row_id, text) in rows {
                if let Some(rel) = text.strip_prefix(PATH_MARKER) {
                    if !rel.starts_with("recordings/") {
                        return Err(BackupError::Message(
                            "Backup database has an unsafe recording path".to_owned(),
                        ));
                    }
                    let rebased = safe_path(target_root, rel, names)?;
                    tx.execute(
                        &format!("UPDATE transcription_history SET {audio_col} = ?1 WHERE id = ?2"),
                        params![rebased.to_string_lossy().into_owned(), row_id],
                    )?;
                }
            }
        }
    }

    if !include_recordings && has_table(&tx, "meeting_audio_chunks")? {
        let has_chunk: Option<i64> = tx
            .query_row("SELECT 1 FROM meeting_audio_chunks LIMIT 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        if has_chunk.is_some() {
            return Err(BackupError::Message(
                "Text-only backup still contains audio chunks".to_owned(),
            ));
        }
    }

    tx.commit()?;
    quick_check_db(&conn)?;
    Ok(())
}

// =============================================================================
// Hashing & atomic file I/O helpers
// =============================================================================

pub(crate) fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(crate) fn file_sha256_and_size(path: &Path) -> BackupResult<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; IO_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let digest = bytes_to_hex(&hasher.finalize());
    Ok((digest, total))
}

pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> BackupResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".tmp-{}", Uuid::new_v4().simple()));
    {
        let mut f = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    replace_file_atomic(&tmp, path)?;
    Ok(())
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> BackupResult<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_bytes_atomic(path, &bytes)
}

/// Rename `from` onto `to`, replacing an existing destination file on Windows where
/// `std::fs::rename` does not overwrite.
pub(crate) fn replace_file_atomic(from: &Path, to: &Path) -> BackupResult<()> {
    if let Some(parent) = to.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(err) => {
            if cfg!(windows) && to.is_file() {
                fs::remove_file(to)?;
                fs::rename(from, to)?;
                Ok(())
            } else {
                Err(BackupError::Io(err))
            }
        }
    }
}

fn utc_now_rfc3339() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// =============================================================================
// Backup creation (`create_backup`)
// =============================================================================

fn check_destination(
    destination: &Path,
    data_root: &Path,
    names: &BackupNames,
) -> BackupResult<()> {
    let ext = destination
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    if ext != names.extension {
        return Err(BackupError::Message(format!(
            "Backup file must end in {}",
            names.extension
        )));
    }
    for recording in RECORDING_NAMES {
        if is_path_inside(destination, &data_root.join(recording)) {
            return Err(BackupError::Message(
                "Choose a backup destination outside recorded data".to_owned(),
            ));
        }
    }
    if is_path_inside(destination, &data_root.join(&names.restore_dir)) {
        return Err(BackupError::Message(
            "Choose a backup destination outside recorded data".to_owned(),
        ));
    }
    Ok(())
}

fn compression_for_path(path: &Path) -> CompressionMethod {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    if STORED_AUDIO_SUFFIXES.contains(&ext.as_str()) {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    }
}

fn stream_file_into_zip(
    zip: &mut ZipWriter<File>,
    member_name: &str,
    source: &Path,
    cancel: Option<&Arc<AtomicBool>>,
    names: &BackupNames,
) -> BackupResult<MemberChecksum> {
    safe_member(member_name, names)?;
    if is_symlink_or_reparse(source) || !is_regular_file(source) {
        return Err(BackupError::Message(
            "A source file became a symbolic link or special file".to_owned(),
        ));
    }
    let meta_before = fs::symlink_metadata(source)?;
    if meta_before.len() > MAX_FILE_BYTES {
        return Err(BackupError::Message(
            "A source file is not regular or exceeds the size limit".to_owned(),
        ));
    }

    let options = SimpleFileOptions::default()
        .compression_method(compression_for_path(source))
        .unix_permissions(REGULAR_FILE_UNIX_MODE)
        .large_file(true);
    zip.start_file(member_name, options)?;

    let mut file = File::open(source)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; IO_CHUNK_BYTES];
    let mut written = 0u64;
    loop {
        check_cancel(cancel)?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        zip.write_all(&buf[..n])?;
        written += n as u64;
        if written > MAX_FILE_BYTES {
            return Err(BackupError::Message(
                "A source file is not regular or exceeds the size limit".to_owned(),
            ));
        }
    }
    let meta_after = fs::symlink_metadata(source)?;
    if written != meta_before.len() || meta_after.len() != meta_before.len() {
        return Err(BackupError::Message(format!(
            "Data changed during backup: {member_name}"
        )));
    }

    Ok(MemberChecksum {
        path: member_name.to_owned(),
        size: written,
        sha256: bytes_to_hex(&hasher.finalize()),
    })
}

/// Create a Zip64 portable backup archive at `destination` with manifest JSON,
/// per-member SHA-256 checksums, SQLite online backup snapshot, settings sanitization,
/// and full self-validation before atomic publication.
pub fn create_backup(
    destination: impl AsRef<Path>,
    options: &BackupCreateOptions,
) -> BackupResult<BackupInspection> {
    let names = BackupNames::for_identity(options.identity);
    let cancel = options.cancel.as_ref();
    let data_root = resolve_path(&options.data_root);
    if is_symlink_or_reparse(&data_root) {
        return Err(BackupError::Message(
            "The data directory is a symbolic link or junction".to_owned(),
        ));
    }
    let requested = destination.as_ref();
    if is_symlink_or_reparse(requested) {
        return Err(BackupError::Message(
            "Choose a backup file that is not a link.".to_owned(),
        ));
    }
    let destination = resolve_path(requested);
    check_destination(&destination, &data_root, &names)?;
    let dest_parent = destination
        .parent()
        .ok_or_else(|| BackupError::Message("Invalid backup destination path".to_owned()))?;
    fs::create_dir_all(dest_parent)?;
    check_cancel(cancel)?;

    let work = TempDirGuard::new_in(dest_parent, &format!("{}-build-", names.extension))?;
    let db_copy = work.path().join(&names.database_file);
    let source_db = safe_path(&data_root, &names.database_file, &names)?;
    snapshot_database_via_handle(&source_db, options.database.as_ref(), &db_copy, cancel)?;
    merge_legacy_history_into_db(&db_copy, &data_root)?;
    let mut external = options.external.clone();
    if options.include_recordings {
        crate::storage::MeetingFolders::append_retained(
            &db_copy,
            &data_root.join("meetings"),
            &mut external,
        )?;
    }
    for (_, folder) in &external {
        if crate::storage::is_same_or_inside(&destination, folder) {
            return Err(BackupError::Message(
                "Choose a backup destination outside your save folders".to_owned(),
            ));
        }
    }
    let sanitized_db = sanitize_database(
        &db_copy,
        &data_root,
        &external,
        options.include_recordings,
        &names,
    )?;

    let mut owned = collect_owned_files(&data_root, &names, options.include_recordings)?;
    let mut taken: HashSet<String> = owned.iter().map(|(m, _)| m.clone()).collect();
    for (group, folder) in &external {
        // A paired computer contributes only its specific record folders under
        // e.g. recordings/devices/<owner>/<id>, never the entire custom drive.
        let top = group.split('/').next().unwrap_or(group);
        if archived_separately(top, options.include_recordings, &names) {
            continue;
        }
        // External record bundles have a sibling marker with the former
        // computer's name. Include that file without walking its parent.
        if group.ends_with("/owner.json")
            && group.split('/').nth(1) == Some("devices")
            && folder.ends_with("owner.json")
            && is_regular_file(folder)
        {
            let member = format!("data/{group}");
            safe_member(&member, &names)?;
            if taken.insert(member.clone()) {
                owned.push((member, folder.clone()));
            }
            continue;
        }
        if !folder.is_dir() {
            continue;
        }
        let mut found = Vec::new();
        if is_symlink_or_reparse(folder) {
            return Err(BackupError::Message(
                "A save folder is a link or junction".into(),
            ));
        }
        walk_owned_dir(folder, group, top, true, &names, &mut found)?;
        // A name kept in both the default and the custom folder: the one in use wins.
        for (member, path) in found {
            if taken.insert(member.clone()) {
                owned.push((member, path));
            } else if let Some(slot) = owned.iter_mut().find(|(m, _)| *m == member) {
                slot.1 = path;
            }
        }
    }
    let listed_owned: HashSet<&str> = owned.iter().map(|(m, _)| m.as_str()).collect();
    for required in &sanitized_db.required_assets {
        if !listed_owned.contains(required.as_str()) {
            return Err(BackupError::Message(
                "A database-referenced recording changed during backup".to_owned(),
            ));
        }
    }
    if owned.len() + 2 > MAX_FILES {
        return Err(BackupError::Message("Too many files to archive".to_owned()));
    }

    let settings_path = safe_path(&data_root, &names.settings_file, &names)?;
    let raw_settings = read_settings_json(&settings_path)?;
    let safe_settings = sanitize_settings_value(&raw_settings);
    let mut warnings = sanitized_db.warnings;
    if let Some(loc) = raw_settings
        .get("remote_records_location")
        .and_then(Value::as_str)
        && matches!(loc, "host" | "both")
    {
        warnings.push("Host-kept-only records are not in this local archive".to_owned());
    }

    let settings_copy = work.path().join(&names.settings_file);
    let settings_text = serialize_settings_pretty(&safe_settings)?;
    write_bytes_atomic(&settings_copy, settings_text.as_bytes())?;

    let mut files: Vec<(String, PathBuf)> = Vec::with_capacity(owned.len() + 2);
    files.push((names.settings_member.clone(), settings_copy));
    files.push((names.database_member.clone(), db_copy));
    files.extend(owned);

    let mut total_bytes = 0u64;
    for (_, path) in &files {
        total_bytes = total_bytes
            .checked_add(fs::symlink_metadata(path)?.len())
            .ok_or_else(|| BackupError::Message("Data exceeds backup size limit".to_owned()))?;
    }
    if total_bytes > MAX_TOTAL_BYTES {
        return Err(BackupError::Message(
            "Data exceeds backup size limit".to_owned(),
        ));
    }

    let temp_archive = work.path().join(format!("bundle{}", names.extension));
    let created_at = utc_now_rfc3339();
    let mut members = Vec::with_capacity(files.len());
    {
        let archive_file = File::create(&temp_archive)?;
        let mut zip = ZipWriter::new(archive_file);
        for (member_name, src_path) in &files {
            check_cancel(cancel)?;
            if !is_path_inside(src_path, work.path())
                && let Some(rel) = member_name.strip_prefix("data/")
            {
                safe_path(&data_root, rel, &names)?;
            }
            let record = stream_file_into_zip(&mut zip, member_name, src_path, cancel, &names)?;
            members.push(record);
        }

        let manifest = json!({
            "format": names.format,
            "format_version": BACKUP_FORMAT_VERSION,
            "created_at": created_at,
            "app_version": options.app_version,
            "schema_version": sanitized_db.schema_version,
            "include_recordings": options.include_recordings,
            "files": members,
            "warnings": warnings,
        });
        let manifest_bytes = serde_json::to_vec(&manifest)?;
        let manifest_opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(REGULAR_FILE_UNIX_MODE)
            .large_file(true);
        zip.start_file(MANIFEST_NAME, manifest_opts)?;
        zip.write_all(&manifest_bytes)?;
        let archive_file = zip.finish()?;
        archive_file.sync_all()?;
    }

    check_cancel(cancel)?;
    // Validate the exact generated bytes before publishing.
    let mut inspection = validate_backup_with_cancel(&temp_archive, cancel)?;
    check_cancel(cancel)?;
    // Both paths are on the chosen volume. Never delete a previous backup
    // if Windows refuses to replace it (for example, while it is locked).
    fs::rename(&temp_archive, &destination)?;
    inspection.path = destination.clone();
    inspection.file_name = destination
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    inspection.archive_bytes = fs::symlink_metadata(&destination)?.len();
    inspection.size_bytes = inspection.archive_bytes;

    info!(
        path = %destination.display(),
        files = inspection.file_count,
        bytes = inspection.archive_bytes,
        "created backup archive"
    );
    Ok(inspection)
}

// =============================================================================
// Archive inspection & validation (`.owbackup` and legacy `.fvbackup`)
// =============================================================================

#[derive(Debug, Clone, Copy)]
struct IndexedEntry {
    size: u64,
}

fn detect_archive_names(archive: &mut ZipArchive<File>) -> BackupResult<BackupNames> {
    let mut manifest_index = None;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i)?;
        if entry.name() == MANIFEST_NAME {
            if entry.size() > MAX_MANIFEST_BYTES {
                return Err(BackupError::Message(
                    "Archive manifest is missing or too large".to_owned(),
                ));
            }
            manifest_index = Some(i);
            break;
        }
    }
    let Some(idx) = manifest_index else {
        return Err(BackupError::Message(
            "Archive manifest is missing or too large".to_owned(),
        ));
    };
    let manifest_bytes = read_entry_bounded(archive, idx, MAX_MANIFEST_BYTES)?;
    let parsed: Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| BackupError::Message("Archive manifest is invalid".to_owned()))?;
    let format = parsed
        .as_object()
        .and_then(|o| o.get("format"))
        .and_then(Value::as_str)
        .ok_or_else(|| BackupError::Message("Unsupported backup format".to_owned()))?;
    let kind = BackupKind::from_format_id(format)
        .ok_or_else(|| BackupError::Message("Unsupported backup format".to_owned()))?;
    Ok(BackupNames::for_kind(kind))
}

fn read_entry_bounded(
    archive: &mut ZipArchive<File>,
    index: usize,
    limit: u64,
) -> BackupResult<Vec<u8>> {
    let mut entry = archive.by_index(index)?;
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = entry.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if (out.len() as u64).saturating_add(n as u64) > limit {
            return Err(BackupError::Message(
                "Archive manifest is invalid".to_owned(),
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

fn validate_manifest_and_entries(
    archive: &mut ZipArchive<File>,
    names: &BackupNames,
) -> BackupResult<(Value, Vec<MemberChecksum>, HashMap<String, usize>)> {
    let entry_count = archive.len();
    if entry_count > MAX_FILES + 1 {
        return Err(BackupError::Message(
            "Archive has too many members".to_owned(),
        ));
    }

    let mut seen_folded = HashSet::with_capacity(entry_count);
    let mut indexed: HashMap<String, (usize, IndexedEntry)> = HashMap::with_capacity(entry_count);
    let mut total_size = 0u64;

    for i in 0..entry_count {
        let entry = archive.by_index_raw(i)?;
        let raw_name = std::str::from_utf8(entry.name_raw())
            .map_err(|_| BackupError::Message("Unsafe archive member name".to_owned()))?;
        let name = safe_member(raw_name, names)?;
        let folded = name.to_lowercase();
        if !seen_folded.insert(folded) || entry.is_dir() {
            return Err(BackupError::Message(
                "Archive contains duplicate names or directories".to_owned(),
            ));
        }
        if entry.is_symlink() {
            return Err(BackupError::Message(
                "Archive contains a symbolic link or special file".to_owned(),
            ));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170_000;
            if file_type != 0 && file_type != 0o100_000 {
                return Err(BackupError::Message(
                    "Archive contains a symbolic link or special file".to_owned(),
                ));
            }
        }
        let size = entry.size();
        let compressed_size = entry.compressed_size();
        if size > MAX_FILE_BYTES {
            return Err(BackupError::Message(
                "Archive member exceeds size limit".to_owned(),
            ));
        }
        if size != 0
            && (compressed_size == 0
                || (compressed_size < size && size > MAX_RATIO.saturating_mul(compressed_size)))
        {
            return Err(BackupError::Message(
                "Archive has an unsafe compression ratio".to_owned(),
            ));
        }
        total_size = total_size
            .checked_add(size)
            .ok_or_else(|| BackupError::Message("Archive exceeds size limit".to_owned()))?;
        if total_size > MAX_TOTAL_BYTES {
            return Err(BackupError::Message(
                "Archive exceeds size limit".to_owned(),
            ));
        }
        indexed.insert(name, (i, IndexedEntry { size }));
    }

    let (manifest_idx, manifest_entry) = indexed.get(MANIFEST_NAME).ok_or_else(|| {
        BackupError::Message("Archive manifest is missing or too large".to_owned())
    })?;
    if manifest_entry.size > MAX_MANIFEST_BYTES {
        return Err(BackupError::Message(
            "Archive manifest is missing or too large".to_owned(),
        ));
    }
    let manifest_bytes = read_entry_bounded(archive, *manifest_idx, manifest_entry.size)?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| BackupError::Message("Archive manifest is invalid".to_owned()))?;
    let Some(obj) = manifest.as_object() else {
        return Err(BackupError::Message("Unsupported backup format".to_owned()));
    };

    let format_ok = obj
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|f| f == names.format);
    let version_ok = obj
        .get("format_version")
        .and_then(Value::as_u64)
        .is_some_and(|v| v == u64::from(BACKUP_FORMAT_VERSION));
    if !format_ok || !version_ok {
        return Err(BackupError::Message("Unsupported backup format".to_owned()));
    }
    if obj.get("created_at").and_then(Value::as_str).is_none()
        || obj.get("app_version").and_then(Value::as_str).is_none()
    {
        return Err(BackupError::Message(
            "Archive metadata is invalid".to_owned(),
        ));
    }
    let Some(schema_version) = obj.get("schema_version").and_then(Value::as_i64) else {
        return Err(BackupError::Message(
            "Backup database schema is incompatible with this app".to_owned(),
        ));
    };
    let max_schema = if names.kind == BackupKind::FioriVoceLegacy {
        MAX_LEGACY_SCHEMA_VERSION
    } else {
        MAX_LEGACY_SCHEMA_VERSION.max(LATEST_SCHEMA_VERSION)
    };
    if schema_version < 0 || schema_version > max_schema {
        return Err(BackupError::Message(
            "Backup database schema is incompatible with this app".to_owned(),
        ));
    }
    let Some(include_recordings) = obj.get("include_recordings").and_then(Value::as_bool) else {
        return Err(BackupError::Message(
            "Archive recording flag is invalid".to_owned(),
        ));
    };

    let Some(files_val) = obj.get("files").and_then(Value::as_array) else {
        return Err(BackupError::Message(
            "Archive file list does not match its members".to_owned(),
        ));
    };
    if files_val.len() != entry_count.saturating_sub(1) {
        return Err(BackupError::Message(
            "Archive file list does not match its members".to_owned(),
        ));
    }

    let mut expected = BTreeSet::new();
    let mut members = Vec::with_capacity(files_val.len());
    for item in files_val {
        let Some(item_obj) = item.as_object() else {
            return Err(BackupError::Message(
                "Archive file metadata is invalid".to_owned(),
            ));
        };
        let Some(path_str) = item_obj.get("path").and_then(Value::as_str) else {
            return Err(BackupError::Message(
                "Unsafe archive member name".to_owned(),
            ));
        };
        let name = safe_member(path_str, names)?;
        let Some(size) = item_obj.get("size").and_then(Value::as_u64) else {
            return Err(BackupError::Message(
                "Archive file metadata is invalid".to_owned(),
            ));
        };
        let Some(sha256) = item_obj.get("sha256").and_then(Value::as_str) else {
            return Err(BackupError::Message(
                "Archive file metadata is invalid".to_owned(),
            ));
        };
        if name == MANIFEST_NAME || !expected.insert(name.clone()) || !is_valid_sha256_hex(sha256) {
            return Err(BackupError::Message(
                "Archive file metadata is invalid".to_owned(),
            ));
        }
        let Some((_, entry_info)) = indexed.get(&name) else {
            return Err(BackupError::Message(
                "Archive file metadata is invalid".to_owned(),
            ));
        };
        if entry_info.size != size {
            return Err(BackupError::Message(
                "Archive file metadata is invalid".to_owned(),
            ));
        }
        if name == names.settings_member && size > MAX_MANIFEST_BYTES {
            return Err(BackupError::Message(
                "Settings file is too large".to_owned(),
            ));
        }
        members.push(MemberChecksum {
            path: name,
            size,
            sha256: sha256.to_owned(),
        });
    }

    let present: BTreeSet<String> = indexed
        .keys()
        .filter(|k| k.as_str() != MANIFEST_NAME)
        .cloned()
        .collect();
    if expected != present {
        return Err(BackupError::Message(
            "Archive contains unlisted files".to_owned(),
        ));
    }
    if !expected.contains(&names.database_member) || !expected.contains(&names.settings_member) {
        return Err(BackupError::Message(
            "Archive is missing core data".to_owned(),
        ));
    }
    if !include_recordings {
        for name in &expected {
            let top = name
                .strip_prefix("data/")
                .and_then(|r| r.split('/').next())
                .unwrap_or("");
            if is_recording_name(top) {
                return Err(BackupError::Message(
                    "Text-only archive contains recording assets".to_owned(),
                ));
            }
        }
    }

    if let Some(warnings_val) = obj.get("warnings") {
        let valid = warnings_val.as_array().is_some_and(|arr| {
            arr.iter().all(|w| {
                w.as_str()
                    .is_some_and(|s| s.chars().count() <= MAX_WARNING_CHARS)
            })
        });
        if !valid {
            return Err(BackupError::Message(
                "Archive warnings are invalid".to_owned(),
            ));
        }
    }

    let index_map: HashMap<String, usize> =
        indexed.into_iter().map(|(k, (idx, _))| (k, idx)).collect();
    Ok((manifest, members, index_map))
}

fn check_archived_db_paths(
    conn: &Connection,
    assets: &BTreeSet<String>,
    names: &BackupNames,
) -> BackupResult<()> {
    for (table, column) in [
        ("meetings", "spool_dir"),
        ("meeting_sessions", "spool_dir"),
        ("meeting_audio_chunks", "file_path"),
    ] {
        if !has_table(conn, table)? || !table_columns(conn, table)?.contains(column) {
            continue;
        }
        let mut stmt = conn.prepare(&format!("SELECT {column} FROM {table}"))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let val: Option<String> = row.get(0)?;
            let Some(text) = val else {
                if table == "meetings" {
                    continue;
                }
                return Err(BackupError::Message(
                    "Backup database has an unsafe data path".to_owned(),
                ));
            };
            if table == "meetings" && text.trim().is_empty() {
                continue;
            }
            let Some(rel) = text.strip_prefix(PATH_MARKER) else {
                return Err(BackupError::Message(
                    "Backup database has an unsafe data path".to_owned(),
                ));
            };
            if !rel.starts_with("meetings/") {
                return Err(BackupError::Message(
                    "Backup database has an unsafe meeting path".to_owned(),
                ));
            }
            safe_member(&format!("data/{rel}"), names)?;
            if table == "meeting_audio_chunks" && !assets.contains(&format!("data/{rel}")) {
                return Err(BackupError::Message(
                    "Backup database references missing meeting audio".to_owned(),
                ));
            }
        }
    }

    check_history_audio_in_assets(
        conn,
        assets,
        "Backup database has an unsafe recording path",
        "Backup database references missing recording audio",
        names,
    )?;
    Ok(())
}

fn check_history_audio_in_assets(
    conn: &Connection,
    available: &BTreeSet<String>,
    unsafe_message: &str,
    missing_message: &str,
    names: &BackupNames,
) -> BackupResult<()> {
    if !has_table(conn, "transcription_history")? {
        return Ok(());
    }
    let cols = table_columns(conn, "transcription_history")?;
    for audio_col in ["audio_path", "audio_file"] {
        if !cols.contains(audio_col) {
            continue;
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT {audio_col} FROM transcription_history WHERE {audio_col} IS NOT NULL"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let audio: String = row.get(0)?;
            if audio.trim().is_empty() {
                continue;
            }
            let member = if let Some(rel) = audio.strip_prefix(PATH_MARKER) {
                if !rel.starts_with("recordings/") {
                    return Err(BackupError::Message(unsafe_message.to_owned()));
                }
                safe_member(&format!("data/{rel}"), names)?
            } else if is_absolute_path_text(&audio) {
                return Err(BackupError::Message(unsafe_message.to_owned()));
            } else if audio.starts_with("recordings/") {
                safe_member(&format!("data/{audio}"), names)?
            } else {
                safe_member(&format!("data/recordings/{audio}"), names)?
            };
            if !available.contains(&member) {
                return Err(BackupError::Message(missing_message.to_owned()));
            }
        }
    }
    Ok(())
}

/// Inspect and validate a `.owbackup` or legacy `.fvbackup` archive.
pub fn inspect_backup(path: impl AsRef<Path>) -> BackupResult<BackupInspection> {
    validate_backup_with_cancel(path.as_ref(), None)
}

/// Perform full cryptographic, structural, zip-slip, settings, and SQLite integrity
/// validation on a `.owbackup` or legacy `.fvbackup` archive.
pub fn validate_backup(path: impl AsRef<Path>) -> BackupResult<BackupInspection> {
    validate_backup_with_cancel(path.as_ref(), None)
}

/// Variant of [`validate_backup`] supporting cooperative cancellation.
pub fn validate_backup_with_cancel(
    path: impl AsRef<Path>,
    cancel: Option<&Arc<AtomicBool>>,
) -> BackupResult<BackupInspection> {
    let archive_path = resolve_path(path.as_ref());
    if !is_regular_file(&archive_path) {
        return Err(BackupError::Message(
            "Backup file does not exist".to_owned(),
        ));
    }

    let work = TempDirGuard::new_temp(".owbackup-inspect-")?;
    let db_path = work.path().join("snapshot.db");

    let file = File::open(&archive_path)?;
    let mut zip = ZipArchive::new(file)
        .map_err(|_| BackupError::Message("Backup ZIP is corrupt".to_owned()))?;
    let names = detect_archive_names(&mut zip)?;
    let (manifest, members, index_map) = validate_manifest_and_entries(&mut zip, &names)?;

    let mut settings_bytes: Option<Vec<u8>> = None;
    for member in &members {
        check_cancel(cancel)?;
        let idx = *index_map.get(&member.path).ok_or_else(|| {
            BackupError::Message("Archive file list does not match its members".to_owned())
        })?;
        let mut entry = zip
            .by_index(idx)
            .map_err(|_| BackupError::Message("Backup ZIP is corrupt".to_owned()))?;

        let mut hasher = Sha256::new();
        let mut count = 0u64;
        let mut buf = vec![0u8; IO_CHUNK_BYTES];
        let mut db_out = if member.path == names.database_member {
            Some(File::create(&db_path)?)
        } else {
            None
        };
        let mut settings_buf = if member.path == names.settings_member {
            Some(Vec::new())
        } else {
            None
        };

        loop {
            check_cancel(cancel)?;
            let n = entry
                .read(&mut buf)
                .map_err(|_| BackupError::Message("Backup ZIP is corrupt".to_owned()))?;
            if n == 0 {
                break;
            }
            count = count.saturating_add(n as u64);
            if count > member.size {
                return Err(BackupError::Message(
                    "Archive member exceeds declared size".to_owned(),
                ));
            }
            hasher.update(&buf[..n]);
            if let Some(f) = db_out.as_mut() {
                f.write_all(&buf[..n])?;
            }
            if let Some(s) = settings_buf.as_mut() {
                s.extend_from_slice(&buf[..n]);
            }
        }
        if count != member.size || bytes_to_hex(&hasher.finalize()) != member.sha256 {
            return Err(BackupError::Message(format!(
                "Archive checksum mismatch: {}",
                member.path
            )));
        }
        if let Some(s) = settings_buf {
            settings_bytes = Some(s);
        }
    }

    let settings_raw = settings_bytes
        .ok_or_else(|| BackupError::Message("Backup settings JSON is invalid".to_owned()))?;
    let settings_val: Value = serde_json::from_slice(&settings_raw)
        .map_err(|_| BackupError::Message("Backup settings JSON is invalid".to_owned()))?;
    if !settings_val.is_object() {
        return Err(BackupError::Message(
            "Backup settings JSON must be an object".to_owned(),
        ));
    }

    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    check_cancel(cancel)?;
    quick_check_db(&conn)?;
    let (actual_schema, legacy) = read_db_schema_version(&conn)?;
    validate_schema_version(actual_schema, legacy)?;
    let manifest_schema = manifest
        .get("schema_version")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    if actual_schema != manifest_schema || meeting_is_live(&conn)? {
        return Err(BackupError::Message(
            "Backup database metadata or meeting state is invalid".to_owned(),
        ));
    }

    let assets: BTreeSet<String> = members.iter().map(|m| m.path.clone()).collect();
    check_archived_db_paths(&conn, &assets, &names)?;
    let (entry_count, meeting_count) = count_db_entries_and_meetings(&conn)?;
    let dictionary_count = count_db_dictionary_terms(&conn)?;
    drop(conn);

    let total_bytes: u64 = members.iter().map(|m| m.size).sum();
    let archive_bytes = fs::symlink_metadata(&archive_path)?.len();
    let warnings: Vec<String> = manifest
        .get("warnings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    let legacy_format = names.kind == BackupKind::FioriVoceLegacy;
    let file_name = archive_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut sanitizer_notes = Vec::new();
    sanitizer_notes.push(format!(
        "SHA-256 manifest verified for {} archive member(s) including {} and {}.",
        members.len(),
        names.database_member,
        names.settings_member
    ));
    if legacy_format {
        sanitizer_notes.push(
            "Legacy .fvbackup archive detected — will migrate transparently to RustyWhisper layout."
                .to_owned(),
        );
    }
    sanitizer_notes.push(
        "Credentials, API keys, and active automation/network listeners are stripped or disabled on restore."
            .to_owned(),
    );
    for warning in &warnings {
        sanitizer_notes.push(warning.clone());
    }

    Ok(BackupInspection {
        path: archive_path,
        file_name,
        kind: names.kind,
        format: names.format.clone(),
        format_version: BACKUP_FORMAT_VERSION,
        created_at: manifest
            .get("created_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        app_version: manifest
            .get("app_version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        schema_version: manifest_schema,
        include_recordings: manifest
            .get("include_recordings")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        entry_count,
        meeting_count,
        dictionary_count,
        file_count: members.len() as u64,
        total_bytes,
        archive_bytes,
        size_bytes: archive_bytes,
        checksum_valid: true,
        sanitizer_notes,
        warnings,
        members,
        legacy_format,
    })
}

// =============================================================================
// Staged restore (`stage_restore`) & atomic apply (`apply_staged_restore`)
// =============================================================================

pub(crate) fn restore_home(data_root: &Path, names: &BackupNames) -> PathBuf {
    data_root.join(&names.restore_dir)
}

pub(crate) fn new_stage_name() -> String {
    format!("stage-{}", Uuid::new_v4().simple())
}

fn is_valid_stage_name(name: &str) -> bool {
    let Some(hex) = name.strip_prefix("stage-") else {
        return false;
    };
    hex.len() == 32
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_valid_previous_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("previous-") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(crate) fn check_restore_slot(data_root: &Path, names: &BackupNames) -> BackupResult<()> {
    Database::check_profile(&data_root.join(&names.database_file))?;
    let home = restore_home(data_root, names);
    fs::create_dir_all(&home)?;
    if is_symlink_or_reparse(&home) || path_exists_no_follow(&home.join(JOURNAL_NAME)) {
        return Err(BackupError::Message(
            "An earlier restore requires recovery before staging another".to_owned(),
        ));
    }
    if path_exists_no_follow(&home.join(PENDING_NAME)) {
        return Err(BackupError::Message(
            "A restore is already waiting for restart".to_owned(),
        ));
    }
    let current_db = data_root.join(&names.database_file);
    if is_regular_file(&current_db) {
        let conn = Connection::open_with_flags(
            &current_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        if meeting_is_live(&conn)? {
            return Err(BackupError::Message(
                "End the live meeting before preparing a restore".to_owned(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn publish_stage(
    root: &Path,
    stage_name: &str,
    mut manifest: Value,
    created_at: &str,
    names: &BackupNames,
    cancel: Option<&Arc<AtomicBool>>,
) -> BackupResult<()> {
    let home = restore_home(root, names);
    let stage = home.join(stage_name);
    let data_stage = stage.join("data");
    let db_path = data_stage.join(&names.database_file);
    let settings_path = data_stage.join(&names.settings_file);
    // Both directory import and archive restore pass through this private
    // staging directory. Convert here, before publishing the pending marker.
    {
        let mut conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let (version, legacy) = read_db_schema_version(&conn)?;
        validate_schema_version(version, legacy)?;
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        let converted = if legacy {
            crate::legacy_host::convert(&mut conn, root, &data_stage, names, &mut manifest, cancel)?
        } else {
            Vec::new()
        };
        let migrated = crate::migrations::run_migrations(&mut conn)?;
        // Python stores just the recording filename. Rust playback, retry and
        // retention operate on absolute paths in the new profile.
        if legacy {
            let tx = conn.transaction()?;
            let mut query = tx.prepare("SELECT id, audio_path FROM transcription_history WHERE audio_path IS NOT NULL AND audio_path != ''")?;
            let rows =
                query.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, path) = row?;
                if !is_absolute_path_text(&path) {
                    let file = path.strip_prefix("recordings/").unwrap_or(&path);
                    let rebased = safe_path(root, &format!("recordings/{file}"), names)?;
                    tx.execute(
                        "UPDATE transcription_history SET audio_path=?1 WHERE id=?2",
                        params![rebased.to_string_lossy(), id],
                    )?;
                }
            }
            drop(query);
            for file in &converted {
                check_cancel(cancel)?;
                crate::host_index::index_staged(&tx, file)?;
            }
            tx.commit()?;
        }
        quick_check_db(&conn)?;
        manifest["schema_version"] = json!(migrated);
    }
    let (db_sha, db_size) = file_sha256_and_size(&db_path)?;
    let (settings_sha, settings_size) = file_sha256_and_size(&settings_path)?;

    if let Some(obj) = manifest.as_object_mut() {
        obj.insert("staged_db_sha256".to_owned(), json!(db_sha));
        obj.insert("staged_db_size".to_owned(), json!(db_size));
        obj.insert("staged_settings_sha256".to_owned(), json!(settings_sha));
        obj.insert("staged_settings_size".to_owned(), json!(settings_size));
    }
    write_json_atomic(&stage.join(MANIFEST_NAME), &manifest)?;
    let pending = RestorePendingFile {
        stage: stage_name.to_owned(),
        created_at: created_at.to_owned(),
    };
    write_json_atomic(&home.join(PENDING_NAME), &pending)?;
    Ok(())
}

fn map_member_relative(relative: &str, reading: &BackupNames, target: &BackupNames) -> String {
    if relative == reading.settings_file {
        target.settings_file.clone()
    } else if relative == reading.database_file {
        target.database_file.clone()
    } else {
        relative.to_owned()
    }
}

/// Stage a verified `.owbackup` or `.fvbackup` archive into
/// `<data_root>/.openwhisper-restore/stage-*` for atomic application at startup.
///
/// Rebase database paths onto `data_root` and runs the restore sanitizer
/// (`AppSettings::sanitize_for_restore` + secret/URL scrubbing) on staged settings.
pub fn stage_restore(
    archive_path: impl AsRef<Path>,
    data_root: impl AsRef<Path>,
) -> BackupResult<StagedRestore> {
    stage_restore_with_cancel(archive_path, data_root, None)
}

/// Variant of [`stage_restore`] supporting cooperative cancellation.
pub fn stage_restore_with_cancel(
    archive_path: impl AsRef<Path>,
    data_root: impl AsRef<Path>,
    cancel: Option<&Arc<AtomicBool>>,
) -> BackupResult<StagedRestore> {
    let target_names = BackupNames::openwhisper();
    let root = resolve_path(data_root.as_ref());
    fs::create_dir_all(&root)?;
    if is_symlink_or_reparse(&root) {
        return Err(BackupError::Message(
            "The data directory is a symbolic link or junction".to_owned(),
        ));
    }
    let archive = resolve_path(archive_path.as_ref());
    let inspection = validate_backup_with_cancel(&archive, cancel)?;
    check_cancel(cancel)?;
    check_restore_slot(&root, &target_names)?;

    let stage_name = new_stage_name();
    let home = restore_home(&root, &target_names);
    let stage = home.join(&stage_name);
    fs::create_dir(&stage)?;

    let stage_result: BackupResult<()> = (|| {
        let file = File::open(&archive)?;
        let mut zip = ZipArchive::new(file)
            .map_err(|_| BackupError::Message("Backup ZIP is corrupt".to_owned()))?;
        let reading = detect_archive_names(&mut zip)?;
        let (mut manifest, members, index_map) = validate_manifest_and_entries(&mut zip, &reading)?;

        let data_stage = stage.join("data");
        fs::create_dir(&data_stage)?;

        for member in &members {
            check_cancel(cancel)?;
            let idx = *index_map.get(&member.path).ok_or_else(|| {
                BackupError::Message("Archive file list does not match its members".to_owned())
            })?;
            let rel_src = member
                .path
                .strip_prefix("data/")
                .ok_or_else(|| BackupError::Message("Unsafe archive member name".to_owned()))?;
            let rel_dst = map_member_relative(rel_src, &reading, &target_names);
            let output = safe_path(&data_stage, &rel_dst, &target_names)?;
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?;
            }
            if path_exists_no_follow(&output) {
                return Err(BackupError::Message(format!(
                    "Staged destination already exists: {rel_dst}"
                )));
            }

            let mut entry = zip.by_index(idx)?;
            let mut out_file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&output)?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; IO_CHUNK_BYTES];
            let mut count = 0u64;
            loop {
                check_cancel(cancel)?;
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                count = count.saturating_add(n as u64);
                if count > member.size {
                    return Err(BackupError::Message(
                        "Archive member exceeds declared size".to_owned(),
                    ));
                }
                out_file.write_all(&buf[..n])?;
                hasher.update(&buf[..n]);
            }
            out_file.sync_all()?;
            if count != member.size || bytes_to_hex(&hasher.finalize()) != member.sha256 {
                return Err(BackupError::Message(format!(
                    "Archive checksum mismatch: {}",
                    member.path
                )));
            }
        }

        // Rebase database paths onto the target data root.
        rebase_database(
            &data_stage.join(&target_names.database_file),
            &root,
            inspection.schema_version,
            inspection.include_recordings,
            &target_names,
        )?;

        // Always re-run restore sanitizer on staged settings.
        let settings_path = data_stage.join(&target_names.settings_file);
        let raw_settings = read_settings_json(&settings_path)?;
        let safe_settings = sanitize_settings_value(&raw_settings);
        let settings_text = serialize_settings_pretty(&safe_settings)?;
        write_bytes_atomic(&settings_path, settings_text.as_bytes())?;

        check_cancel(cancel)?;
        if reading.kind != target_names.kind
            && let Some(obj) = manifest.as_object_mut()
        {
            obj.insert("format".to_owned(), json!(target_names.format));
            if let Some(Value::Array(items)) = obj.get_mut("files") {
                for item in items {
                    if let Some(item_obj) = item.as_object_mut()
                        && let Some(old_path) = item_obj.get("path").and_then(Value::as_str)
                        && let Some(rel) = old_path.strip_prefix("data/")
                    {
                        let mapped = map_member_relative(rel, &reading, &target_names);
                        item_obj.insert("path".to_owned(), json!(format!("data/{mapped}")));
                    }
                }
            }
        }

        publish_stage(
            &root,
            &stage_name,
            manifest,
            &inspection.created_at,
            &target_names,
            cancel,
        )?;
        Ok(())
    })();

    if let Err(err) = stage_result {
        let _ = fs::remove_dir_all(&stage);
        return Err(err);
    }

    info!(stage = %stage.display(), "staged backup restore");
    Ok(StagedRestore {
        stage_dir: stage,
        stage_name,
        inspection,
    })
}

/// Returns `true` if a staged restore or interrupted restore journal exists in `data_root`.
pub fn pending_restore_exists(data_root: impl AsRef<Path>) -> BackupResult<bool> {
    pending_restore_exists_for(data_root.as_ref(), AppIdentity::openwhisper())
}

pub(crate) fn pending_restore_exists_for(
    data_root: &Path,
    identity: AppIdentity,
) -> BackupResult<bool> {
    let names = BackupNames::for_identity(identity);
    let root = resolve_path(data_root);
    let home = restore_home(&root, &names);
    if is_symlink_or_reparse(&home) {
        return Err(BackupError::Message(
            "Restore directory is a symbolic link".to_owned(),
        ));
    }
    Ok(path_exists_no_follow(&home.join(PENDING_NAME))
        || path_exists_no_follow(&home.join(JOURNAL_NAME)))
}

/// Return the previous-data backup directory created by the most recent completed restore, if any.
pub fn previous_data_dir(data_root: impl AsRef<Path>) -> BackupResult<Option<PathBuf>> {
    let names = BackupNames::openwhisper();
    let root = resolve_path(data_root.as_ref());
    let home = restore_home(&root, &names);
    let last_path = home.join(LAST_RESTORE_NAME);
    if !is_regular_file(&last_path) {
        return Ok(None);
    }
    let data: LastRestoreFile = serde_json::from_slice(&fs::read(&last_path)?)
        .map_err(|_| BackupError::Message("Restore history metadata is invalid".to_owned()))?;
    if !is_valid_previous_name(&data.previous) {
        return Err(BackupError::Message(
            "Restore history metadata is invalid".to_owned(),
        ));
    }
    Ok(Some(home.join(data.previous)))
}

fn collect_staged_tree_files(
    folder: &Path,
    relative_prefix: &str,
    found: &mut BTreeSet<String>,
) -> BackupResult<()> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(BackupError::Message(
                "Staged restore has a symbolic link".to_owned(),
            ));
        }
        if meta.file_type().is_dir() {
            collect_staged_tree_files(&path, &format!("{relative_prefix}{name}/"), found)?;
        } else if meta.file_type().is_file() {
            found.insert(format!("data/{relative_prefix}{name}"));
        } else {
            return Err(BackupError::Message(
                "Staged restore has a special file".to_owned(),
            ));
        }
    }
    Ok(())
}

fn verify_staged_directory(stage: &Path, root: &Path, names: &BackupNames) -> BackupResult<()> {
    let manifest_bytes = fs::read(stage.join(MANIFEST_NAME))
        .map_err(|_| BackupError::Message("Staged restore manifest is invalid".to_owned()))?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| BackupError::Message("Staged restore manifest is invalid".to_owned()))?;
    let Some(obj) = manifest.as_object() else {
        return Err(BackupError::Message(
            "Staged restore manifest is incompatible".to_owned(),
        ));
    };

    let format_ok = obj
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|f| f == names.format);
    let version_ok = obj
        .get("format_version")
        .and_then(Value::as_u64)
        .is_some_and(|v| v == u64::from(BACKUP_FORMAT_VERSION));
    let Some(schema_version) = obj.get("schema_version").and_then(Value::as_i64) else {
        return Err(BackupError::Message(
            "Staged restore manifest is incompatible".to_owned(),
        ));
    };
    if !format_ok
        || !version_ok
        || obj
            .get("include_recordings")
            .and_then(Value::as_bool)
            .is_none()
    {
        return Err(BackupError::Message(
            "Staged restore manifest is incompatible".to_owned(),
        ));
    }
    let Some(files_val) = obj.get("files").and_then(Value::as_array) else {
        return Err(BackupError::Message(
            "Staged restore manifest is invalid".to_owned(),
        ));
    };
    if files_val.len() > MAX_FILES {
        return Err(BackupError::Message(
            "Staged restore manifest is invalid".to_owned(),
        ));
    }

    let data_stage = stage.join("data");
    if is_symlink_or_reparse(&data_stage) {
        return Err(BackupError::Message(
            "Staged data directory is a symbolic link".to_owned(),
        ));
    }

    let mut listed = BTreeSet::new();
    for item in files_val {
        let Some(item_obj) = item.as_object() else {
            return Err(BackupError::Message(
                "Staged restore manifest is invalid".to_owned(),
            ));
        };
        let Some(path_str) = item_obj.get("path").and_then(Value::as_str) else {
            return Err(BackupError::Message(
                "Staged restore manifest is invalid".to_owned(),
            ));
        };
        let name = safe_member(path_str, names)?;
        if name == MANIFEST_NAME {
            return Err(BackupError::Message(
                "Staged restore manifest is invalid".to_owned(),
            ));
        }
        if !listed.insert(name.clone()) {
            return Err(BackupError::Message(
                "Staged restore has duplicate entries".to_owned(),
            ));
        }
        let rel = name
            .strip_prefix("data/")
            .ok_or_else(|| BackupError::Message("Staged restore manifest is invalid".to_owned()))?;
        let source = safe_path(&data_stage, rel, names)?;
        let (expected_size, expected_hash) = if name == names.database_member {
            (
                obj.get("staged_db_size").and_then(Value::as_u64),
                obj.get("staged_db_sha256").and_then(Value::as_str),
            )
        } else if name == names.settings_member {
            (
                obj.get("staged_settings_size").and_then(Value::as_u64),
                obj.get("staged_settings_sha256").and_then(Value::as_str),
            )
        } else {
            (
                item_obj.get("size").and_then(Value::as_u64),
                item_obj.get("sha256").and_then(Value::as_str),
            )
        };
        let Some(exp_size) = expected_size else {
            return Err(BackupError::Message(
                "Staged restore file is missing or changed".to_owned(),
            ));
        };
        if !is_regular_file(&source) || fs::symlink_metadata(&source)?.len() != exp_size {
            return Err(BackupError::Message(
                "Staged restore file is missing or changed".to_owned(),
            ));
        }
        let (actual_hash, _) = file_sha256_and_size(&source)?;
        if expected_hash != Some(actual_hash.as_str()) {
            return Err(BackupError::Message(
                "Staged restore checksum mismatch".to_owned(),
            ));
        }
    }

    let mut found = BTreeSet::new();
    collect_staged_tree_files(&data_stage, "", &mut found)?;
    if found != listed {
        return Err(BackupError::Message(
            "Staged restore contains unlisted data".to_owned(),
        ));
    }

    let db_path = data_stage.join(&names.database_file);
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    quick_check_db(&conn)?;
    let (actual_schema, _) = read_db_schema_version(&conn)?;
    if actual_schema != schema_version || meeting_is_live(&conn)? {
        return Err(BackupError::Message(
            "Staged database metadata is invalid".to_owned(),
        ));
    }
    check_staged_db_paths(&conn, root, &found, names)?;
    Ok(())
}

fn check_staged_db_paths(
    conn: &Connection,
    root: &Path,
    found: &BTreeSet<String>,
    names: &BackupNames,
) -> BackupResult<()> {
    for (table, column) in [
        ("meetings", "spool_dir"),
        ("meeting_sessions", "spool_dir"),
        ("meeting_audio_chunks", "file_path"),
    ] {
        if !has_table(conn, table)? || !table_columns(conn, table)?.contains(column) {
            continue;
        }
        let mut stmt = conn.prepare(&format!("SELECT {column} FROM {table}"))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let val: Option<String> = row.get(0)?;
            let Some(text) = val else {
                if table == "meetings" {
                    continue;
                }
                return Err(BackupError::Message(
                    "Staged database has an unsafe path".to_owned(),
                ));
            };
            if table == "meetings" && text.trim().is_empty() {
                continue;
            }
            let Some(parts) = relative_parts_under(Path::new(&text), root) else {
                return Err(BackupError::Message(
                    "Staged database path escapes data root".to_owned(),
                ));
            };
            let rel = parts.join("/");
            if !rel.starts_with("meetings/") {
                return Err(BackupError::Message(
                    "Staged database path is outside meetings".to_owned(),
                ));
            }
            safe_member(&format!("data/{rel}"), names)?;
            if table == "meeting_audio_chunks" && !found.contains(&format!("data/{rel}")) {
                return Err(BackupError::Message(
                    "Staged database references missing meeting audio".to_owned(),
                ));
            }
        }
    }

    // Check staged history audio references (may be relative under recordings/ or rebased absolute under root/recordings/).
    if has_table(conn, "transcription_history")? {
        let cols = table_columns(conn, "transcription_history")?;
        for audio_col in ["audio_path", "audio_file"] {
            if !cols.contains(audio_col) {
                continue;
            }
            let mut stmt = conn.prepare(&format!(
                "SELECT {audio_col} FROM transcription_history WHERE {audio_col} IS NOT NULL"
            ))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let audio: String = row.get(0)?;
                if audio.trim().is_empty() {
                    continue;
                }
                let member = if is_absolute_path_text(&audio) {
                    let Some(parts) = relative_parts_under(Path::new(&audio), root) else {
                        return Err(BackupError::Message(
                            "Staged database has an unsafe recording path".to_owned(),
                        ));
                    };
                    let rel = parts.join("/");
                    if !rel.starts_with("recordings/") {
                        return Err(BackupError::Message(
                            "Staged database has an unsafe recording path".to_owned(),
                        ));
                    }
                    safe_member(&format!("data/{rel}"), names)?
                } else if audio.starts_with("recordings/") {
                    safe_member(&format!("data/{audio}"), names)?
                } else {
                    safe_member(&format!("data/recordings/{audio}"), names)?
                };
                if !found.contains(&member) {
                    return Err(BackupError::Message(
                        "Staged database references missing recording audio".to_owned(),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn move_entry_with_hook<F>(src: &Path, dst: &Path, hook: &mut F) -> BackupResult<()>
where
    F: FnMut(&Path, &Path) -> io::Result<()>,
{
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    hook(src, dst)?;
    fs::rename(src, dst)?;
    Ok(())
}

fn rollback_restore(
    root: &Path,
    stage: &Path,
    previous: &Path,
    stage_names: &BTreeSet<String>,
    names: &BackupNames,
) -> BackupResult<()> {
    let mut noop = |_src: &Path, _dst: &Path| Ok(());
    for name in names.restore_names.iter().rev() {
        let target = safe_path(root, name, names)?;
        let staged = safe_path(&stage.join("data"), name, names)?;
        let old = safe_path(previous, name, names)?;
        if path_exists_no_follow(&old) {
            if path_exists_no_follow(&target) {
                if path_exists_no_follow(&staged) {
                    return Err(BackupError::Message(
                        "Cannot roll back: both new copies exist".to_owned(),
                    ));
                }
                move_entry_with_hook(&target, &staged, &mut noop)?;
            }
            move_entry_with_hook(&old, &target, &mut noop)?;
        } else if stage_names.contains(name)
            && !path_exists_no_follow(&staged)
            && path_exists_no_follow(&target)
        {
            move_entry_with_hook(&target, &staged, &mut noop)?;
        }
    }
    Ok(())
}

fn finish_restore(
    home: &Path,
    previous_name: &str,
    pending_path: &Path,
    journal_path: &Path,
) -> BackupResult<()> {
    let last = LastRestoreFile {
        previous: previous_name.to_owned(),
    };
    write_json_atomic(&home.join(LAST_RESTORE_NAME), &last)?;
    if path_exists_no_follow(pending_path) {
        fs::remove_file(pending_path)?;
    }
    if path_exists_no_follow(journal_path) {
        fs::remove_file(journal_path)?;
    }
    Ok(())
}

fn resume_journal(
    root: &Path,
    home: &Path,
    journal_path: &Path,
    pending_path: &Path,
    names: &BackupNames,
) -> BackupResult<Option<AppliedRestore>> {
    let journal: RestoreJournalFile = serde_json::from_slice(&fs::read(journal_path)?)
        .map_err(|_| BackupError::Message("Restore journal is unsafe".to_owned()))?;
    if !is_valid_stage_name(&journal.stage) || !is_valid_previous_name(&journal.previous) {
        return Err(BackupError::Message("Restore journal is unsafe".to_owned()));
    }
    let mut stage_names = BTreeSet::new();
    for name in &journal.stage_names {
        if !names.is_restore_name(name) || !stage_names.insert(name.clone()) {
            return Err(BackupError::Message(
                "Restore journal has unsafe path metadata".to_owned(),
            ));
        }
    }
    let stage = home.join(&journal.stage);
    let previous = home.join(&journal.previous);
    if journal.phase == "committed" {
        finish_restore(home, &journal.previous, pending_path, journal_path)?;
        let _ = fs::remove_dir_all(&stage);
        return Ok(Some(AppliedRestore {
            previous_dir: previous,
            stage_name: journal.stage,
        }));
    }
    if journal.phase != "applying" || !stage.is_dir() || !previous.is_dir() {
        return Err(BackupError::Message(
            "Restore journal cannot be recovered automatically".to_owned(),
        ));
    }
    warn!(
        stage = %journal.stage,
        previous = %journal.previous,
        "rolling back interrupted restore journal"
    );
    rollback_restore(root, &stage, &previous, &stage_names, names)?;
    fs::remove_file(journal_path)?;
    Ok(None)
}

/// Apply a staged restore atomically at startup before opening settings or SQLite.
///
/// Uses a persistent rollback journal (`journal.json`) so any mid-apply I/O failure or
/// interrupted crash leaves the original data completely intact and allows retrying.
pub fn apply_staged_restore(data_root: impl AsRef<Path>) -> BackupResult<Option<AppliedRestore>> {
    apply_staged_restore_with_hook(data_root, |_src, _dst| Ok(()))
}

/// Variant of [`apply_staged_restore`] with an injectable pre-move hook for fault-injection tests.
pub fn apply_staged_restore_with_hook<F>(
    data_root: impl AsRef<Path>,
    mut before_move: F,
) -> BackupResult<Option<AppliedRestore>>
where
    F: FnMut(&Path, &Path) -> io::Result<()>,
{
    let names = BackupNames::openwhisper();
    let root = resolve_path(data_root.as_ref());
    let home = restore_home(&root, &names);
    let journal_path = home.join(JOURNAL_NAME);
    let pending_path = home.join(PENDING_NAME);

    if !path_exists_no_follow(&pending_path) && !path_exists_no_follow(&journal_path) {
        return Ok(None);
    }
    if is_symlink_or_reparse(&home) {
        return Err(BackupError::Message(
            "Restore directory is a symbolic link".to_owned(),
        ));
    }

    if path_exists_no_follow(&journal_path)
        && let Some(applied) = resume_journal(&root, &home, &journal_path, &pending_path, &names)?
    {
        return Ok(Some(applied));
    }

    if !path_exists_no_follow(&pending_path) {
        return Ok(None);
    }

    let pending: RestorePendingFile = serde_json::from_slice(&fs::read(&pending_path)?)
        .map_err(|_| BackupError::Message("Pending restore metadata is unsafe".to_owned()))?;
    if !is_valid_stage_name(&pending.stage) {
        return Err(BackupError::Message(
            "Pending restore metadata is unsafe".to_owned(),
        ));
    }
    let stage = home.join(&pending.stage);
    if is_symlink_or_reparse(&stage) || !stage.is_dir() {
        return Err(BackupError::Message(
            "Pending restore stage is missing".to_owned(),
        ));
    }

    // The destination may have changed since the restore was staged.
    Database::check_profile(&root.join(&names.database_file))?;
    verify_staged_directory(&stage, &root, &names)?;

    let stamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let previous_name = format!("previous-{stamp}-{suffix}");
    let previous = home.join(&previous_name);
    fs::create_dir(&previous)?;

    let mut stage_names = BTreeSet::new();
    for name in &names.restore_names {
        if path_exists_no_follow(&stage.join("data").join(name)) {
            stage_names.insert(name.clone());
        }
    }

    let applying_journal = RestoreJournalFile {
        phase: "applying".to_owned(),
        stage: pending.stage.clone(),
        previous: previous_name.clone(),
        stage_names: stage_names.iter().cloned().collect(),
    };
    write_json_atomic(&journal_path, &applying_journal)?;

    let install_result: BackupResult<()> = (|| {
        for name in &names.restore_names {
            let target = safe_path(&root, name, &names)?;
            let staged = safe_path(&stage.join("data"), name, &names)?;
            let old = safe_path(&previous, name, &names)?;
            if path_exists_no_follow(&target) {
                move_entry_with_hook(&target, &old, &mut before_move)?;
            }
            if path_exists_no_follow(&staged) {
                move_entry_with_hook(&staged, &target, &mut before_move)?;
            }
        }
        let committed_journal = RestoreJournalFile {
            phase: "committed".to_owned(),
            stage: pending.stage.clone(),
            previous: previous_name.clone(),
            stage_names: stage_names.iter().cloned().collect(),
        };
        write_json_atomic(&journal_path, &committed_journal)?;
        Ok(())
    })();

    if let Err(err) = install_result {
        warn!(error = %err, "staged restore apply failed; rolling back");
        rollback_restore(&root, &stage, &previous, &stage_names, &names)?;
        if path_exists_no_follow(&journal_path) {
            let _ = fs::remove_file(&journal_path);
        }
        return Err(err);
    }

    finish_restore(&home, &previous_name, &pending_path, &journal_path)?;
    let _ = fs::remove_dir_all(&stage);
    info!(previous = %previous.display(), stage = %pending.stage, "applied staged restore");

    Ok(Some(AppliedRestore {
        previous_dir: previous,
        stage_name: pending.stage,
    }))
}

// =============================================================================
// Scheduled backups & retention pruning (`BackupSchedule`)
// =============================================================================

/// Scheduled automatic backup cadence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum BackupFrequency {
    #[default]
    Off,
    Daily,
    Weekly,
}

impl BackupFrequency {
    /// Interval in seconds, or `None` when [`BackupFrequency::Off`].
    #[must_use]
    pub const fn interval_seconds(self) -> Option<i64> {
        match self {
            Self::Off => None,
            Self::Daily => Some(86_400),
            Self::Weekly => Some(7 * 86_400),
        }
    }
}

/// Summary of an executed scheduled backup pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledBackupResult {
    pub inspection: BackupInspection,
    pub pruned: Vec<PathBuf>,
}

/// Configuration and persistent state for automatic scheduled backups
/// (`OpenWhisper-auto-YYYYMMDDTHHMMSSZ-<12hex>.owbackup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupSchedule {
    pub frequency: BackupFrequency,
    pub retention_count: usize,
    pub destination: PathBuf,
    pub last_backup: Option<BackupInspection>,
    pub last_auto_at: Option<DateTime<Utc>>,
    pub scheduled_archives: Vec<PathBuf>,
}

impl Default for BackupSchedule {
    fn default() -> Self {
        Self {
            frequency: BackupFrequency::Off,
            retention_count: 5,
            destination: PathBuf::new(),
            last_backup: None,
            last_auto_at: None,
            scheduled_archives: Vec::new(),
        }
    }
}

impl BackupSchedule {
    /// Build a canonical automatic backup filename:
    /// `OpenWhisper-auto-YYYYMMDDTHHMMSSZ-<12hex>.owbackup`.
    #[must_use]
    pub fn auto_backup_name(at: DateTime<Utc>, suffix_hex12: &str) -> String {
        let id = AppIdentity::openwhisper();
        let stamp = at.format("%Y%m%dT%H%M%SZ");
        format!(
            "{}-auto-{stamp}-{suffix_hex12}{}",
            id.product, id.backup_extension
        )
    }

    /// Generate a fresh automatic backup filename for `at` with a random 12-hex suffix.
    #[must_use]
    pub fn generate_auto_backup_name(at: DateTime<Utc>) -> String {
        let hex12 = &Uuid::new_v4().simple().to_string()[..12];
        Self::auto_backup_name(at, hex12)
    }

    /// Returns `true` if `filename` matches `OpenWhisper-auto-YYYYMMDDTHHMMSSZ-<12hex>.owbackup`.
    #[must_use]
    pub fn is_auto_backup_name(filename: &str) -> bool {
        let id = AppIdentity::openwhisper();
        let prefix = format!("{}-auto-", id.product);
        let Some(rest) = filename.strip_prefix(&prefix) else {
            return false;
        };
        let Some(body) = rest.strip_suffix(id.backup_extension) else {
            return false;
        };
        // Expected: YYYYMMDDTHHMMSSZ-HHHHHHHHHHHH (16 + 1 + 12 = 29 chars)
        if body.len() != 29 {
            return false;
        }
        let b = body.as_bytes();
        b[0..8].iter().all(u8::is_ascii_digit)
            && b[8] == b'T'
            && b[9..15].iter().all(u8::is_ascii_digit)
            && b[15] == b'Z'
            && b[16] == b'-'
            && b[17..29]
                .iter()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
    }

    /// Validate schedule destination against `data_root` recording and restore folders.
    pub fn validate_destination(destination: &Path, data_root: &Path) -> BackupResult<()> {
        Self::validate_storage(destination, data_root, &[])
    }

    /// The schedule must also respect recording folders moved outside the data root.
    pub fn validate_storage(
        destination: &Path,
        data_root: &Path,
        external: &[(String, PathBuf)],
    ) -> BackupResult<()> {
        if destination.as_os_str().is_empty() {
            return Err(BackupError::Message(
                "Choose a backup destination folder.".to_owned(),
            ));
        }
        let names = BackupNames::openwhisper();
        let resolved_dest = resolve_path(destination);
        let resolved_root = resolve_path(data_root);
        for folder in RECORDING_NAMES {
            if is_path_inside(&resolved_dest, &resolved_root.join(folder)) {
                return Err(BackupError::Message(format!(
                    "Choose a backup folder outside {}'s recording folders.",
                    AppIdentity::DISPLAY_NAME
                )));
            }
        }
        if is_path_inside(&resolved_dest, &resolved_root.join(&names.restore_dir))
            || external
                .iter()
                .any(|(_, path)| is_path_inside(&resolved_dest, &resolve_path(path)))
        {
            return Err(BackupError::Message(format!(
                "Choose a backup folder outside {}'s recording folders.",
                AppIdentity::DISPLAY_NAME
            )));
        }
        Ok(())
    }

    /// Compute the next timestamp when an automatic backup should run, or `None` if off.
    #[must_use]
    pub fn next_backup_at(
        &self,
        now: DateTime<Utc>,
        retry_after: Option<DateTime<Utc>>,
    ) -> Option<DateTime<Utc>> {
        let interval = self.frequency.interval_seconds()?;
        let due = match self.last_auto_at {
            Some(last) => last + chrono::Duration::seconds(interval),
            None => now,
        };
        let mut next = due.max(now);
        if let Some(retry) = retry_after {
            next = next.max(retry);
        }
        Some(next)
    }

    /// Returns `true` if a scheduled backup is due at `now` (respecting `retry_after`).
    #[must_use]
    pub fn is_due(&self, now: DateTime<Utc>, retry_after: Option<DateTime<Utc>>) -> bool {
        let Some(interval) = self.frequency.interval_seconds() else {
            return false;
        };
        if retry_after.is_some_and(|retry| now < retry) {
            return false;
        }
        match self.last_auto_at {
            None => true,
            Some(last) => now >= last + chrono::Duration::seconds(interval),
        }
    }

    /// Compute which recorded automatic backup archives should be pruned to keep the newest
    /// `retention_count` files directly inside `self.destination`.
    ///
    /// Never selects manual archives, symlinks, or files outside `self.destination`.
    #[must_use]
    pub fn prune_candidates(&self) -> Vec<PathBuf> {
        let owned = self.owned_auto_archives();
        let keep = self.retention_count.clamp(1, 100);
        let remove_count = owned.len().saturating_sub(keep);
        owned
            .into_iter()
            .take(remove_count)
            .map(|(_, path)| path)
            .collect()
    }

    fn owned_auto_archives(&self) -> Vec<(String, PathBuf)> {
        if self.destination.as_os_str().is_empty() {
            return Vec::new();
        }
        let dest_resolved = resolve_path(&self.destination);
        let dest_key = path_key_components(&dest_resolved);
        let mut owned: Vec<(String, PathBuf)> = Vec::new();
        let mut seen = BTreeSet::new();

        for candidate in &self.scheduled_archives {
            if is_symlink_or_reparse(candidate) {
                continue;
            }
            let resolved = resolve_path(candidate);
            if is_symlink_or_reparse(&resolved) || !is_regular_file(&resolved) {
                continue;
            }
            let Some(file_name) = resolved.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !Self::is_auto_backup_name(file_name) {
                continue;
            }
            let parent = resolved.parent().unwrap_or_else(|| Path::new("."));
            if path_key_components(parent) != dest_key {
                continue;
            }
            let dedup_key = path_key_components(&resolved);
            if seen.insert(dedup_key) {
                owned.push((file_name.to_owned(), resolved));
            }
        }

        // Sort oldest -> newest by UTC timestamp in `OpenWhisper-auto-YYYYMMDDTHHMMSSZ-...`.
        owned.sort_by(|a, b| a.0.cmp(&b.0));
        owned
    }

    /// Delete stale automatic backups beyond `retention_count` (keeping newest `N`)
    /// and update `scheduled_archives` to hold only the surviving owned automatic archives.
    pub fn prune_old_backups(&mut self) -> BackupResult<Vec<PathBuf>> {
        let owned = self.owned_auto_archives();
        let keep = self.retention_count.clamp(1, 100);
        let remove_count = owned.len().saturating_sub(keep);
        let mut removed = Vec::with_capacity(remove_count);
        let mut surviving = Vec::with_capacity(owned.len().min(keep));

        for (idx, (_, path)) in owned.into_iter().enumerate() {
            if idx < remove_count {
                fs::remove_file(&path)?;
                removed.push(path);
            } else {
                surviving.push(path);
            }
        }
        self.scheduled_archives = surviving;
        Ok(removed)
    }

    /// Execute a scheduled backup if due at `now`, creating `OpenWhisper-auto-*.owbackup`,
    /// recording it, and pruning old automatic backups beyond `retention_count`.
    pub fn run_if_due(
        &mut self,
        options: &BackupCreateOptions,
        now: DateTime<Utc>,
        retry_after: Option<DateTime<Utc>>,
    ) -> BackupResult<Option<ScheduledBackupResult>> {
        if !self.is_due(now, retry_after) {
            return Ok(None);
        }
        Self::validate_destination(&self.destination, &options.data_root)?;
        fs::create_dir_all(&self.destination)?;
        let archive_name = Self::generate_auto_backup_name(now);
        let archive_path = self.destination.join(archive_name);
        let inspection = create_backup(&archive_path, options)?;
        self.last_auto_at = Some(now);
        self.last_backup = Some(inspection.clone());
        self.scheduled_archives.push(archive_path);
        if self.scheduled_archives.len() > MAX_SCHEDULED_ARCHIVES {
            let excess = self.scheduled_archives.len() - MAX_SCHEDULED_ARCHIVES;
            self.scheduled_archives.drain(..excess);
        }
        let pruned = self.prune_old_backups()?;
        Ok(Some(ScheduledBackupResult { inspection, pruned }))
    }

    /// Load `backup-preferences.json` from `data_dir` at the current wall clock, returning
    /// sanitized defaults on missing, corrupt, symlinked, or oversized files.
    #[must_use]
    pub fn load(data_dir: &Path) -> Self {
        Self::load_at(data_dir, Utc::now())
    }

    /// Load `backup-preferences.json` from `data_dir` using explicit clock `now` for
    /// future-timestamp clamping parity with `services/backup_manager.py`.
    #[must_use]
    pub fn load_at(data_dir: &Path, now: DateTime<Utc>) -> Self {
        let path = data_dir.join(PREFERENCES_FILE);
        if is_symlink_or_reparse(&path) || !is_regular_file(&path) {
            return Self::default();
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return Self::default();
        };
        if meta.len() > MAX_PREFERENCES_BYTES {
            return Self::default();
        }
        let Ok(bytes) = fs::read(&path) else {
            return Self::default();
        };
        let now_secs = now.timestamp() as f64 + f64::from(now.timestamp_subsec_nanos()) / 1e9;
        let prefs = parse_backup_preferences_bytes(&bytes, now_secs);
        Self::from_preferences(&prefs)
    }

    fn from_preferences(prefs: &BackupPreferences) -> Self {
        let last_auto_at = if prefs.last_auto_at > 0.0 && prefs.last_auto_at.is_finite() {
            let secs = prefs.last_auto_at.trunc() as i64;
            let nanos =
                ((prefs.last_auto_at - prefs.last_auto_at.trunc()).max(0.0) * 1e9).round() as u32;
            DateTime::from_timestamp(secs, nanos.min(999_999_999))
        } else {
            None
        };
        let last_backup = prefs.last_backup.clone().and_then(|mut value| {
            // Python stores BackupInfo, a summary without ZIP format or row counts.
            // This conversion is for display only. Restore always inspects the archive.
            if let Some(obj) = value.as_object_mut()
                && obj.contains_key("created_at")
                && !obj.contains_key("kind")
            {
                obj.insert(
                    "kind".into(),
                    serde_json::to_value(BackupKind::OpenWhisper).ok()?,
                );
                obj.insert(
                    "format".into(),
                    AppIdentity::openwhisper().backup_format.into(),
                );
                obj.insert("format_version".into(), BACKUP_FORMAT_VERSION.into());
                obj.insert("entry_count".into(), 0.into());
                obj.insert("meeting_count".into(), 0.into());
            }
            serde_json::from_value::<BackupInspection>(value).ok()
        });
        Self {
            frequency: prefs.frequency,
            retention_count: prefs.retention_count.clamp(1, 100),
            destination: PathBuf::from(&prefs.destination),
            last_backup,
            last_auto_at,
            scheduled_archives: prefs.scheduled_archives.iter().map(PathBuf::from).collect(),
        }
    }

    /// Atomically persist `backup-preferences.json` inside `data_dir`.
    pub fn save(&self, data_dir: &Path) -> BackupResult<()> {
        fs::create_dir_all(data_dir)?;
        let path = data_dir.join(PREFERENCES_FILE);
        if is_symlink_or_reparse(&path) {
            return Err(BackupError::Message(
                "The backup preferences file must not be a symbolic link.".to_owned(),
            ));
        }
        let prefs = self.to_preferences();
        write_json_atomic(&path, &prefs)
    }

    /// Convert this schedule into the canonical `backup-preferences.json` representation.
    #[must_use]
    pub fn to_preferences(&self) -> BackupPreferences {
        let last_auto_at = self.last_auto_at.map_or(0.0, |dt| {
            dt.timestamp() as f64 + f64::from(dt.timestamp_subsec_nanos()) / 1e9
        });
        let last_backup = self.last_backup.as_ref().and_then(|insp| {
            // A large archive's member manifest can exceed the 1 MiB preferences cap.
            let mut summary = insp.clone();
            summary.members.clear();
            serde_json::to_value(summary).ok()
        });
        BackupPreferences {
            frequency: self.frequency,
            retention_count: self.retention_count.clamp(1, 100),
            destination: self.destination.to_string_lossy().into_owned(),
            last_backup,
            last_auto_at,
            scheduled_archives: self
                .scheduled_archives
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        }
    }
}

/// Retry backoff duration (seconds) after an automatic scheduled backup failure.
pub const SCHEDULE_RETRY_BACKOFF_SECS: i64 = 600;

/// Sanitized on-disk preferences matching `services/backup_manager.py::backup-preferences.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupPreferences {
    pub frequency: BackupFrequency,
    pub retention_count: usize,
    pub destination: String,
    pub last_backup: Option<Value>,
    pub last_auto_at: f64,
    pub scheduled_archives: Vec<String>,
}

impl Default for BackupPreferences {
    fn default() -> Self {
        Self {
            frequency: BackupFrequency::Off,
            retention_count: 5,
            destination: String::new(),
            last_backup: None,
            last_auto_at: 0.0,
            scheduled_archives: Vec::new(),
        }
    }
}

/// Parse and sanitize raw `backup-preferences.json` bytes with per-field fallback parity
/// matching `services/backup_manager.py::BackupCoordinator._load_preferences`.
#[must_use]
pub fn parse_backup_preferences_bytes(bytes: &[u8], now_unix_secs: f64) -> BackupPreferences {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return BackupPreferences::default();
    };
    parse_backup_preferences_str(Some(text), now_unix_secs)
}

/// Parse and sanitize UTF-8 `backup-preferences.json` text with per-field fallback parity.
#[must_use]
pub fn parse_backup_preferences_str(text: Option<&str>, now_unix_secs: f64) -> BackupPreferences {
    let Some(raw) = text else {
        return BackupPreferences::default();
    };
    // Match Python's `json.loads` which rejects UTF-8 BOM and non-object roots.
    if raw.starts_with('\u{feff}') {
        return BackupPreferences::default();
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return BackupPreferences::default();
    };

    let mut prefs = BackupPreferences::default();

    if let Some(freq) = map.get("frequency").and_then(Value::as_str) {
        prefs.frequency = match freq {
            "daily" => BackupFrequency::Daily,
            "weekly" => BackupFrequency::Weekly,
            _ => BackupFrequency::Off,
        };
    }

    if let Some(val) = map.get("retention_count") {
        // Reject booleans and floats (e.g. `true`, `5.0`); accept only integers in `1..=100`.
        if let Some(n) = val.as_i64()
            && (1..=100).contains(&n)
        {
            prefs.retention_count = n as usize;
        }
    }

    if let Some(dest) = map.get("destination").and_then(Value::as_str) {
        prefs.destination = dest.to_owned();
    }

    if let Some(last_val) = map.get("last_backup")
        && let Some(obj) = last_val.as_object()
        && obj.get("path").and_then(Value::as_str).is_some()
    {
        prefs.last_backup = Some(last_val.clone());
    }

    if let Some(last_auto) = map.get("last_auto_at") {
        if let Some(ts) = last_auto.as_f64() {
            let max_future = now_unix_secs + 86_400.0;
            if ts.is_finite() && ts >= 0.0 && ts <= max_future {
                prefs.last_auto_at = ts;
            }
        } else if let Some(iso) = last_auto.as_str()
            && let Ok(dt) = DateTime::parse_from_rfc3339(iso)
        {
            // Support RFC3339 timestamps written by older ow-db BackupSchedule JSON.
            let ts = dt.timestamp() as f64 + f64::from(dt.timestamp_subsec_nanos()) / 1e9;
            let max_future = now_unix_secs + 86_400.0;
            if ts.is_finite() && ts >= 0.0 && ts <= max_future {
                prefs.last_auto_at = ts;
            }
        }
    }

    if let Some(arr) = map.get("scheduled_archives").and_then(Value::as_array) {
        let mut archives: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        if archives.len() > MAX_SCHEDULED_ARCHIVES {
            let excess = archives.len() - MAX_SCHEDULED_ARCHIVES;
            archives.drain(..excess);
        }
        prefs.scheduled_archives = archives;
    }

    prefs
}

/// Compute the next scheduled backup Unix timestamp (seconds), or `None` when disabled.
///
/// Mirrors `services/backup_manager.py::BackupCoordinator.snapshot()["next_backup_at"]`.
#[must_use]
pub fn next_backup_at_unix(
    frequency: BackupFrequency,
    last_auto_at: Option<f64>,
    now_unix_secs: f64,
    retry_after_unix_secs: f64,
) -> Option<f64> {
    let interval = frequency.interval_seconds()? as f64;
    let last = last_auto_at
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0);
    let due = if last > 0.0 {
        last + interval
    } else {
        now_unix_secs
    };
    let retry = if retry_after_unix_secs.is_finite() && retry_after_unix_secs > 0.0 {
        retry_after_unix_secs
    } else {
        0.0
    };
    Some(now_unix_secs.max(due).max(retry))
}

/// Read-only status snapshot returned by [`BackupManager::snapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManagerSnapshot {
    pub last_backup: Option<BackupInspection>,
    pub frequency: BackupFrequency,
    pub retention_count: usize,
    pub destination: PathBuf,
    pub busy: bool,
    pub operation: String,
    pub last_error: String,
    pub previous_data_dir: Option<PathBuf>,
    pub next_backup_at: Option<f64>,
}

/// High-level coordinator owning scheduled automatic `.owbackup` creation, retention pruning,
/// preferences persistence, retry backoff, and [`BackupLockGate`] exclusivity while preserving
/// `.owbackup` primary and legacy `.fvbackup` inspection/restore support.
#[derive(Debug)]
pub struct BackupManager {
    data_dir: PathBuf,
    schedule: BackupSchedule,
    gate: BackupLockGate,
    retry_after: Option<DateTime<Utc>>,
    last_error: String,
}

impl BackupManager {
    /// Create a [`BackupManager`] for `data_dir` backed by `gate`, loading existing
    /// `backup-preferences.json` if present.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>, gate: BackupLockGate) -> Self {
        let data_dir = data_dir.into();
        let schedule = BackupSchedule::load(&data_dir);
        Self {
            data_dir,
            schedule,
            gate,
            retry_after: None,
            last_error: String::new(),
        }
    }

    /// Data root directory managed by this coordinator.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Current schedule state.
    #[must_use]
    pub fn schedule(&self) -> &BackupSchedule {
        &self.schedule
    }

    /// Shared coordination gate.
    #[must_use]
    pub fn gate(&self) -> &BackupLockGate {
        &self.gate
    }

    /// Last recorded error string, if any.
    #[must_use]
    pub fn last_error(&self) -> &str {
        &self.last_error
    }

    /// Current retry-after deadline set after a failed scheduled backup attempt.
    #[must_use]
    pub fn retry_after(&self) -> Option<DateTime<Utc>> {
        self.retry_after
    }

    /// Return a UI/IPC-ready snapshot of schedule, busy state, and next automatic backup time.
    #[must_use]
    pub fn snapshot(&self, now: DateTime<Utc>) -> BackupManagerSnapshot {
        let now_secs = now.timestamp() as f64 + f64::from(now.timestamp_subsec_nanos()) / 1e9;
        let last_auto = self
            .schedule
            .last_auto_at
            .map(|dt| dt.timestamp() as f64 + f64::from(dt.timestamp_subsec_nanos()) / 1e9);
        let retry_secs = self.retry_after.map_or(0.0, |dt| {
            dt.timestamp() as f64 + f64::from(dt.timestamp_subsec_nanos()) / 1e9
        });
        let next_backup_at =
            next_backup_at_unix(self.schedule.frequency, last_auto, now_secs, retry_secs);
        let operation = self
            .gate
            .active_operation()
            .map(|op| op.label().to_owned())
            .unwrap_or_default();
        BackupManagerSnapshot {
            last_backup: self.schedule.last_backup.clone(),
            frequency: self.schedule.frequency,
            retention_count: self.schedule.retention_count,
            destination: self.schedule.destination.clone(),
            busy: self.gate.is_backup_active(),
            operation,
            last_error: self.last_error.clone(),
            previous_data_dir: previous_data_dir(&self.data_dir).ok().flatten(),
            next_backup_at,
        }
    }

    /// Update and persist automatic backup schedule settings with OpenWhisper validation strings.
    ///
    /// Restores the previous schedule if saving `backup-preferences.json` fails.
    pub fn set_schedule(
        &mut self,
        frequency: BackupFrequency,
        retention_count: usize,
        destination: PathBuf,
    ) -> BackupResult<()> {
        if self.gate.is_backup_active() {
            return Err(BackupError::Busy(
                "Wait for the current backup operation to finish.".to_owned(),
            ));
        }
        if !(1..=100).contains(&retention_count) {
            return Err(BackupError::Message(
                "Keep between 1 and 100 automatic backups.".to_owned(),
            ));
        }
        if frequency != BackupFrequency::Off {
            if destination.as_os_str().is_empty() || !destination.is_dir() {
                return Err(BackupError::Message(
                    "Choose an existing folder for automatic backups.".to_owned(),
                ));
            }
            BackupSchedule::validate_destination(&destination, &self.data_dir)?;
        }

        let previous = self.schedule.clone();
        self.schedule.frequency = frequency;
        self.schedule.retention_count = retention_count;
        self.schedule.destination = if frequency == BackupFrequency::Off {
            destination
        } else {
            resolve_path(&destination)
        };

        if let Err(err) = self.schedule.save(&self.data_dir) {
            self.schedule = previous;
            return Err(err);
        }
        self.retry_after = None;
        self.last_error.clear();
        Ok(())
    }

    /// Create a manual `.owbackup` archive under [`BackupLockGate`], updating `last_backup`
    /// and persisting preferences.
    pub fn create_manual_backup(
        &mut self,
        destination: impl AsRef<Path>,
        options: &BackupCreateOptions,
    ) -> BackupResult<BackupInspection> {
        let _guard = self.gate.try_acquire_backup(BackupOperation::Backup)?;
        match create_backup(destination, options) {
            Ok(inspection) => {
                self.last_error.clear();
                // A user may explicitly replace an old automatic archive. The
                // newly saved manual copy must no longer be a retention target.
                if let Some(saved) = inspection.path.file_name() {
                    self.schedule.scheduled_archives.retain(|path| {
                        path.file_name()
                            .is_none_or(|name| !name.eq_ignore_ascii_case(saved))
                            || path_key_components(path) != path_key_components(&inspection.path)
                    });
                }
                self.schedule.last_backup = Some(inspection.clone());
                if let Err(err) = self.schedule.save(&self.data_dir) {
                    self.last_error =
                        format!("Backup saved, but its history could not be updated: {err}");
                }
                Ok(inspection)
            }
            Err(err) => {
                self.last_error = err.to_string();
                Err(err)
            }
        }
    }

    /// Inspect a `.owbackup` or legacy `.fvbackup` archive (does not acquire the exclusive gate).
    pub fn inspect_archive(&self, path: impl AsRef<Path>) -> BackupResult<BackupInspection> {
        inspect_backup(path)
    }

    /// Stage a restore from a `.owbackup` or legacy `.fvbackup` archive under [`BackupLockGate`].
    pub fn stage_archive_restore(&mut self, path: impl AsRef<Path>) -> BackupResult<StagedRestore> {
        let _guard = self.gate.try_acquire_backup(BackupOperation::Restore)?;
        match stage_restore(path, &self.data_dir) {
            Ok(staged) => {
                self.last_error.clear();
                Ok(staged)
            }
            Err(err) => {
                self.last_error = err.to_string();
                Err(err)
            }
        }
    }

    /// Run a scheduled automatic backup tick at `now`.
    ///
    /// - Returns `Ok(None)` if scheduling is off, not yet due, or waiting on `retry_after`.
    /// - Acquires [`BackupLockGate`] exclusively, creates `OpenWhisper-auto-*.owbackup`,
    ///   prunes stale automatic archives beyond `retention_count`, and persists preferences.
    /// - Retry a missing drive or a busy app on the next tick. A failed archive
    ///   operation instead arms a 600-second backoff from completion.
    pub fn run_scheduled_tick(
        &mut self,
        options: &BackupCreateOptions,
        now: DateTime<Utc>,
    ) -> BackupResult<Option<ScheduledBackupResult>> {
        self.run_scheduled_tick_with_clock(options, || now)
    }

    /// A large archive may take minutes. Measure its next interval from completion.
    pub fn run_scheduled_tick_with_clock(
        &mut self,
        options: &BackupCreateOptions,
        clock: impl Fn() -> DateTime<Utc>,
    ) -> BackupResult<Option<ScheduledBackupResult>> {
        let now = clock();
        if !self.schedule.is_due(now, self.retry_after) {
            return Ok(None);
        }

        self.retry_after = None;
        if !self.schedule.destination.is_absolute() || !self.schedule.destination.is_dir() {
            let msg = "Automatic backup is waiting for its destination folder to be available."
                .to_owned();
            self.last_error = msg.clone();
            return Err(BackupError::Message(msg));
        }

        if let Err(err) = BackupSchedule::validate_storage(
            &self.schedule.destination,
            &options.data_root,
            &options.external,
        ) {
            self.last_error = err.to_string();
            return Err(err);
        }

        let _guard = match self.gate.try_acquire_backup(BackupOperation::Backup) {
            Ok(g) => g,
            Err(BackupError::Busy(_)) => return Ok(None),
            Err(err) => return Err(err),
        };

        let archive_name = BackupSchedule::generate_auto_backup_name(now);
        let archive_path = self.schedule.destination.join(archive_name);
        let retry_at = || clock() + chrono::Duration::seconds(SCHEDULE_RETRY_BACKOFF_SECS);
        let inspection = match create_backup(&archive_path, options) {
            Ok(insp) => insp,
            Err(err) => {
                self.last_error = err.to_string();
                self.retry_after = Some(retry_at());
                return Err(err);
            }
        };

        self.schedule.last_auto_at = Some(clock());
        self.schedule.last_backup = Some(inspection.clone());
        self.schedule.scheduled_archives.push(archive_path);
        if self.schedule.scheduled_archives.len() > MAX_SCHEDULED_ARCHIVES {
            let excess = self.schedule.scheduled_archives.len() - MAX_SCHEDULED_ARCHIVES;
            self.schedule.scheduled_archives.drain(..excess);
        }

        // Record the replacement before removing the previous recovery point.
        if let Err(err) = self.schedule.save(&self.data_dir) {
            self.last_error = format!("Backup saved, but its history could not be updated: {err}");
            self.retry_after = Some(retry_at());
            return Err(BackupError::Message(self.last_error.clone()));
        }
        let pruned = match self.schedule.prune_old_backups() {
            Ok(p) => p,
            Err(err) => {
                let msg = format!(
                    "Backup saved, but its history or retention could not be updated: {err}"
                );
                self.last_error = msg.clone();
                self.retry_after = Some(retry_at());
                return Err(BackupError::Message(msg));
            }
        };

        if let Err(err) = self.schedule.save(&self.data_dir) {
            let msg =
                format!("Backup saved, but its history or retention could not be updated: {err}");
            self.last_error = msg.clone();
            self.retry_after = Some(retry_at());
            return Err(BackupError::Message(msg));
        }

        self.retry_after = None;
        self.last_error.clear();
        Ok(Some(ScheduledBackupResult { inspection, pruned }))
    }

    /// Manually prune stale automatic backups beyond `retention_count` and persist preferences.
    pub fn prune_automatic_backups(&mut self) -> BackupResult<Vec<PathBuf>> {
        let removed = self.schedule.prune_old_backups()?;
        self.schedule.save(&self.data_dir)?;
        Ok(removed)
    }
}

// =============================================================================
// Shared `BackupLockGate` (a17-backup-transfer coordination)
// =============================================================================

/// Non-backup runtime activity that must coordinate with backups/restores/imports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateActivity {
    /// Active live dictation recording or finalization.
    Dictation,
    /// Active or paused Meeting Mode session.
    Meeting,
    /// Outbound remote-engine client record transfer (`a17-backup-transfer`).
    RemoteClientTransfer,
    /// Inbound/outbound remote-engine host record transfer (`a17-backup-transfer`).
    RemoteHostTransfer,
}

/// Exclusive backup subsystem operation holding the [`BackupLockGate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackupOperation {
    Backup,
    Restore,
    Import,
}

impl BackupOperation {
    const fn label(self) -> &'static str {
        match self {
            Self::Backup => "backup",
            Self::Restore => "restore",
            Self::Import => "import",
        }
    }
}

#[derive(Debug, Default)]
struct GateState {
    maintenance: Weak<Instant>,
    active_backup: Option<BackupOperation>,
    dictations: usize,
    meetings: usize,
    remote_client_transfers: usize,
    remote_host_transfers: usize,
}

impl GateState {
    fn maintenance_active(&self) -> bool {
        self.maintenance
            .upgrade()
            .is_some_and(|until| *until > Instant::now())
    }

    fn idle(&self) -> bool {
        self.active_backup.is_none()
            && self.dictations == 0
            && self.meetings == 0
            && self.remote_client_transfers == 0
            && self.remote_host_transfers == 0
            && !self.maintenance_active()
    }

    fn check_maintenance(&self) -> BackupResult<()> {
        if self.maintenance_active() {
            return Err(BackupError::Busy(
                "RustyWhisper is preparing an update. Try again shortly.".into(),
            ));
        }
        Ok(())
    }

    fn counter_mut(&mut self, activity: GateActivity) -> &mut usize {
        match activity {
            GateActivity::Dictation => &mut self.dictations,
            GateActivity::Meeting => &mut self.meetings,
            GateActivity::RemoteClientTransfer => &mut self.remote_client_transfers,
            GateActivity::RemoteHostTransfer => &mut self.remote_host_transfers,
        }
    }

    fn counter(&self, activity: GateActivity) -> usize {
        match activity {
            GateActivity::Dictation => self.dictations,
            GateActivity::Meeting => self.meetings,
            GateActivity::RemoteClientTransfer => self.remote_client_transfers,
            GateActivity::RemoteHostTransfer => self.remote_host_transfers,
        }
    }
}

/// Shared, thread-safe coordination gate between backup/restore/import operations
/// and active dictations, meetings, and remote client/host record transfers
/// (`docs/port/differences.md` `a17-backup-transfer`).
///
/// Both [`ActivityGuard`] and [`BackupGuard`] release automatically on drop,
/// guaranteeing cleanup on normal exit, errors, cancellation, or panics.
#[derive(Debug, Clone, Default)]
pub struct BackupLockGate {
    state: Arc<Mutex<GateState>>,
}

impl BackupLockGate {
    /// Reserve the idle desktop for the lifetime of a host update. The host owns the
    /// deadline so cancellation, shutdown and expiry release both gates together.
    pub fn try_reserve_maintenance(&self, deadline: &Arc<Instant>) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if !state.idle() || **deadline <= Instant::now() {
            return false;
        }
        state.maintenance = Arc::downgrade(deadline);
        true
    }

    #[must_use]
    pub fn maintenance_active(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.maintenance_active())
            .unwrap_or(true)
    }

    /// Create a new idle [`BackupLockGate`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Attempt to enter a runtime activity (dictation, meeting, or remote client/host transfer).
    ///
    /// Returns [`BackupError::Busy`] while a backup, restore, or import holds the gate so
    /// manual transfers can report busy and retry once the backup finishes.
    pub fn try_acquire_activity(&self, activity: GateActivity) -> BackupResult<ActivityGuard> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| BackupError::Message("backup gate lock poisoned".to_owned()))?;
        guard.check_maintenance()?;
        if let Some(op) = guard.active_backup {
            return Err(BackupError::Busy(format!(
                "A {} is in progress; retry when it finishes.",
                op.label()
            )));
        }
        *guard.counter_mut(activity) += 1;
        debug!(?activity, "acquired backup gate activity slot");
        Ok(ActivityGuard {
            state: Arc::clone(&self.state),
            activity,
            released: false,
        })
    }

    /// Attempt to claim exclusive backup ownership, holding both client and host record gates
    /// as well as blocking new dictations and meetings.
    ///
    /// Refuses with [`BackupError::Busy`] if any dictation, meeting, remote transfer, or
    /// other backup operation is currently active.
    pub fn try_acquire_backup(&self, op: BackupOperation) -> BackupResult<BackupGuard> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| BackupError::Message("backup gate lock poisoned".to_owned()))?;
        guard.check_maintenance()?;
        if let Some(existing) = guard.active_backup {
            return Err(BackupError::Busy(format!(
                "Another {} operation is already running.",
                existing.label()
            )));
        }
        if guard.meetings > 0 {
            return Err(BackupError::Busy(format!(
                "End the live meeting before starting a {}.",
                op.label()
            )));
        }
        if guard.dictations > 0 {
            return Err(BackupError::Busy(format!(
                "Finish or cancel the active dictation before starting a {}.",
                op.label()
            )));
        }
        if guard.remote_client_transfers > 0 || guard.remote_host_transfers > 0 {
            return Err(BackupError::Busy(format!(
                "Wait for remote record transfers to finish before starting a {}.",
                op.label()
            )));
        }
        guard.active_backup = Some(op);
        debug!(?op, "acquired exclusive backup gate");
        Ok(BackupGuard {
            state: Arc::clone(&self.state),
            op,
            released: false,
        })
    }

    /// Returns `true` if a backup, restore, or import currently holds the exclusive gate.
    #[must_use]
    pub fn is_backup_active(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.active_backup.is_some())
            .unwrap_or(false)
    }

    /// Returns the currently active backup operation, if any.
    #[must_use]
    pub fn active_operation(&self) -> Option<BackupOperation> {
        self.state.lock().ok().and_then(|g| g.active_backup)
    }

    /// Returns the current number of active holders for `activity`.
    #[must_use]
    pub fn active_count(&self, activity: GateActivity) -> usize {
        self.state.lock().map(|g| g.counter(activity)).unwrap_or(0)
    }

    /// Returns `true` when no backup operation and no activities hold the gate.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.state.lock().map(|g| g.idle()).unwrap_or(false)
    }
}

/// RAII guard for a held [`GateActivity`]; releases automatically on drop.
#[derive(Debug)]
pub struct ActivityGuard {
    state: Arc<Mutex<GateState>>,
    activity: GateActivity,
    released: bool,
}

impl ActivityGuard {
    /// Explicitly release this activity slot before drop.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if let Ok(mut guard) = self.state.lock() {
            let count = guard.counter_mut(self.activity);
            *count = count.saturating_sub(1);
        }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        self.release_inner();
    }
}

/// RAII guard for an exclusive [`BackupOperation`]; releases automatically on drop
/// (including on error or cancellation per `a17-backup-transfer`).
#[derive(Debug)]
pub struct BackupGuard {
    state: Arc<Mutex<GateState>>,
    op: BackupOperation,
    released: bool,
}

impl BackupGuard {
    /// Operation held by this guard.
    #[must_use]
    pub const fn operation(&self) -> BackupOperation {
        self.op
    }

    /// Explicitly release the exclusive backup gate before drop.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if let Ok(mut guard) = self.state.lock()
            && guard.active_backup == Some(self.op)
        {
            guard.active_backup = None;
        }
    }
}

impl Drop for BackupGuard {
    fn drop(&mut self) {
        self.release_inner();
    }
}
