//! One-way data import from an existing Python OpenWhisper (or legacy FioriVoce)
//! data directory into an OpenWhisper data root.
//!
//! Safety & behavioral contracts:
//! - Acquires an exclusive data-root lease (`DataLease`) before reading source data
//!   so a running OpenWhisper/FioriVoce instance is never imported mid-write.
//! - Copies source SQLite DB (+ `-wal`/`-journal` sidecars) to a temporary workspace
//!   before opening so SQLite never mutates or creates sidecars inside the source folder.
//! - Hard-links immutable media folders (`recordings/`, `meetings/`, `captures/`) when on
//!   the same volume, automatically falling back to byte copy across volumes or when
//!   hard linking is unavailable.
//! - Copies mutable files (`scratchpad.txt`, `recorded_audio.wav`, `.recorded_audio-recovery`,
//!   `meetings.json`, `meetings.json.bak`) so neither installation mutates the other's files.
//! - Follows `docs/port/differences.md` (`a10-import-unreadable-settings`):
//!   - Unreadable settings JSON falls back to default settings with a logged warning.
//!   - A directory (or symlink) in place of the settings file still refuses the import.
//!   - Unreadable legacy `transcription_history.json` is skipped with a logged warning.
//! - Runs the restore sanitizer (`AppSettings::sanitize_for_restore` + secret/URL scrubbing),
//!   records migration metadata in `import_metadata`, and publishes a standard restore stage
//!   compatible with [`crate::backup::apply_staged_restore`].

mod media;
pub use media::ImportFolders;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use chrono::Utc;
use ow_core::identity::AppIdentity;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tracing::{info, warn};

use crate::backup::{
    AppliedRestore, BACKUP_FORMAT_VERSION, BackupError, BackupNames, BackupResult,
    LEGACY_HISTORY_FILE, MAX_MANIFEST_BYTES, MemberChecksum, RECORDING_NAMES, REMOTE_RECORDS_NAME,
    TempDirGuard, apply_staged_restore, check_cancel, check_restore_slot, collect_owned_files,
    file_sha256_and_size, has_table, is_path_inside, is_regular_file, is_symlink_or_reparse,
    meeting_is_live, merge_legacy_history_into_db, new_stage_name, path_exists_no_follow,
    pending_restore_exists_for, publish_stage, quick_check_db, read_settings_json, rebase_database,
    resolve_path, restore_home, safe_path, sanitize_database, sanitize_settings_value,
    serialize_settings_pretty, snapshot_readonly_connection, write_bytes_atomic,
};
use crate::connection::Database;

/// Immutable media folders whose files are hard-linked on same-volume imports
/// (falling back to copy across volumes).
const IMMUTABLE_MEDIA_FOLDERS: &[&str] = &["recordings", "meetings", "captures"];

/// Supported local/cloud speech model IDs preserved verbatim during import.
/// Anything else maps to `"parakeet"`.
const SUPPORTED_IMPORT_MODELS: &[&str] = &[
    "parakeet",
    "parakeet_unified",
    "nemotron",
    "cohere_transcribe",
    "qwen_asr",
    "moonshine",
    "local_whisper",
    "parakeet_v3",
    "parakeet_tdt",
    "orukeet",
    "api",
    "remote",
    "groq",
    "openai",
];

// =============================================================================
// Data-root file lease (cross-process & in-process, zero unsafe)
// =============================================================================

/// Lock mode for [`DataLease`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseMode {
    /// Shared lock held by running OpenWhisper instances.
    Shared,
    /// Exclusive lock held during import staging or startup restore application.
    Exclusive,
}

/// RAII file lock over `<data_root>/<identity.lease_file>`.
///
/// Uses `std::fs::File::try_lock` / `try_lock_shared` (zero `unsafe`).
#[derive(Debug)]
pub struct DataLease {
    file: Option<File>,
    path: PathBuf,
    mode: LeaseMode,
}

impl DataLease {
    /// Acquire a shared or exclusive lease on `data_root` for `identity`.
    pub fn acquire(
        data_root: impl AsRef<Path>,
        identity: AppIdentity,
        mode: LeaseMode,
    ) -> BackupResult<Self> {
        let root = resolve_path(data_root.as_ref());
        if is_symlink_or_reparse(&root) {
            return Err(BackupError::Message(format!(
                "The {} data folder is a symbolic link or junction",
                AppIdentity::DISPLAY_NAME
            )));
        }
        fs::create_dir_all(&root)?;
        let lock_path = root.join(identity.lease_file);
        if is_symlink_or_reparse(&lock_path) {
            return Err(BackupError::Message(
                "Data lease lock file is a symbolic link".to_owned(),
            ));
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;

        let lock_res = match mode {
            LeaseMode::Shared => file.try_lock_shared(),
            LeaseMode::Exclusive => file.try_lock(),
        };

        match lock_res {
            Ok(()) => Ok(Self {
                file: Some(file),
                path: lock_path,
                mode,
            }),
            Err(TryLockError::WouldBlock) => Err(BackupError::SourceRunning(format!(
                "{0} is running. Close {0}, then import again.",
                AppIdentity::DISPLAY_NAME
            ))),
            Err(TryLockError::Error(err)) => Err(BackupError::Io(err)),
        }
    }

    /// Lock file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Mode under which this lease was acquired.
    #[must_use]
    pub const fn mode(&self) -> LeaseMode {
        self.mode
    }

    /// Explicitly unlock and close the lease before drop.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
    }
}

impl Drop for DataLease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

/// Probe whether `source_root` currently has an active running process holding its lease.
///
/// Never creates a lock file if one does not already exist.
#[must_use]
pub fn is_source_running(source_root: impl AsRef<Path>, identity: AppIdentity) -> bool {
    let root = resolve_path(source_root.as_ref());
    let lock_path = root.join(identity.lease_file);
    if !root.is_dir() || !is_regular_file(&lock_path) {
        return false;
    }
    match DataLease::acquire(&root, identity, LeaseMode::Exclusive) {
        Ok(lease) => {
            lease.release();
            false
        }
        Err(BackupError::SourceRunning(_)) => true,
        Err(_) => false,
    }
}

// =============================================================================
// Public import data types
// =============================================================================

/// Summary of an existing OpenWhisper or FioriVoce data directory eligible for import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSource {
    pub root: PathBuf,
    pub identity: AppIdentity,
    pub has_settings: bool,
    pub has_database: bool,
    pub has_legacy_history: bool,
    pub history_entries: u64,
    pub recordings_bytes: u64,
    pub suggested_folders: ImportFolders,
}

/// Metadata recorded under `import_metadata` in the imported `openwhisper_settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportMetadata {
    pub source: String,
    pub source_product: String,
    pub at: String,
    pub version: String,
}

impl ImportMetadata {
    /// Convert into the `BTreeMap<String, Value>` layout stored by `AppSettings.updates.import_metadata`.
    #[must_use]
    pub fn to_map(&self) -> BTreeMap<String, Value> {
        let mut map = BTreeMap::new();
        map.insert("source".to_owned(), json!(self.source));
        map.insert("source_product".to_owned(), json!(self.source_product));
        map.insert("at".to_owned(), json!(self.at));
        map.insert("version".to_owned(), json!(self.version));
        map
    }
}

/// Options controlling [`stage_import`] / [`import_and_apply`].
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// Identity of the source installation (Python OpenWhisper or legacy FioriVoce).
    pub source_identity: AppIdentity,
    /// Only folders the user chose to include in this import.
    pub folders: ImportFolders,
    /// Identity of the destination installation (defaults to [`AppIdentity::openwhisper`]).
    pub target_identity: AppIdentity,
    /// Application version string recorded in migration metadata and stage manifest.
    pub app_version: String,
    /// Optional cooperative cancellation flag.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Force copy fallback instead of attempting `std::fs::hard_link` (useful for tests
    /// simulating cross-volume imports).
    pub force_copy_fallback: bool,
    /// Read-only liveness probe for a recent local Python capture heartbeat.
    /// An unknown result blocks the import until the heartbeat expires.
    pub pid_is_alive: fn(u32) -> Option<bool>,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            source_identity: AppIdentity::openwhisper(),
            folders: ImportFolders::default(),
            target_identity: AppIdentity::openwhisper(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            cancel: None,
            force_copy_fallback: false,
            pid_is_alive: |_| None,
        }
    }
}

impl ImportOptions {
    /// Convenience options for importing from a legacy FioriVoce data directory.
    #[must_use]
    pub fn from_fiorivoce_legacy() -> Self {
        Self {
            source_identity: AppIdentity::fiorivoce_legacy(),
            ..Self::default()
        }
    }
}

/// Result returned by [`stage_import`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub stage_dir: PathBuf,
    pub stage_name: String,
    pub warnings: Vec<String>,
    pub hard_linked_files: usize,
    pub copied_files: usize,
    pub legacy_history_merged: usize,
    pub history_entries: u64,
    pub meetings: u64,
    pub dictionary_terms: u64,
    pub migration_metadata: ImportMetadata,
}

/// Result returned by [`import_and_apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedImport {
    pub report: ImportReport,
    pub applied: AppliedRestore,
}

// =============================================================================
// Source inspection (strictly read-only)
// =============================================================================

fn tree_regular_bytes(path: &Path) -> u64 {
    if is_symlink_or_reparse(path) {
        return 0;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_file() {
        return meta.len();
    }
    if !meta.file_type().is_dir() {
        return 0;
    }
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        total = total.saturating_add(tree_regular_bytes(&entry.path()));
    }
    total
}

fn has_sqlite_journal_sidecars(db_path: &Path) -> bool {
    let base = db_path.as_os_str();
    for suffix in ["-wal", "-journal"] {
        let mut s = base.to_os_string();
        s.push(suffix);
        let sidecar = PathBuf::from(s);
        if is_symlink_or_reparse(&sidecar) {
            return true;
        }
        if let Ok(meta) = fs::symlink_metadata(&sidecar)
            && (!meta.file_type().is_file() || meta.len() > 0)
        {
            return true;
        }
    }
    false
}

fn copy_db_and_sidecars_out(source_db: &Path, dest_dir: &Path) -> BackupResult<Option<PathBuf>> {
    if !path_exists_no_follow(source_db) {
        return Ok(None);
    }
    if !is_regular_file(source_db) {
        return Err(BackupError::Message("Database path is unsafe".to_owned()));
    }
    let file_name = source_db
        .file_name()
        .ok_or_else(|| BackupError::Message("Database path is unsafe".to_owned()))?;
    let copied = dest_dir.join(file_name);
    fs::copy(source_db, &copied)?;

    let src_base = source_db.as_os_str();
    let dst_base = copied.as_os_str();
    for suffix in ["-wal", "-journal"] {
        let mut src_s = src_base.to_os_string();
        src_s.push(suffix);
        let src_sidecar = PathBuf::from(src_s);
        if is_regular_file(&src_sidecar) {
            let mut dst_s = dst_base.to_os_string();
            dst_s.push(suffix);
            fs::copy(&src_sidecar, PathBuf::from(dst_s))?;
        }
    }
    Ok(Some(copied))
}

fn count_db_history_rows(db_path: &Path, read_only: bool) -> BackupResult<u64> {
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let conn = Connection::open_with_flags(db_path, flags)?;
    if !has_table(&conn, "transcription_history")? {
        return Ok(0);
    }
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM transcription_history", [], |row| {
        row.get(0)
    })?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

fn count_legacy_json_entries(path: &Path) -> u64 {
    if !is_regular_file(path) {
        return 0;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.len() > MAX_MANIFEST_BYTES {
        return 0;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return 0;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
        return 0;
    };
    let Some(entries) = parsed
        .as_object()
        .and_then(|o| o.get("entries"))
        .and_then(Value::as_array)
    else {
        return 0;
    };
    entries
        .iter()
        .filter(|e| {
            e.as_object()
                .and_then(|o| o.get("id"))
                .and_then(Value::as_str)
                .is_some()
        })
        .count() as u64
}

/// Inspect a candidate OpenWhisper or FioriVoce data directory without writing to it.
///
/// Returns `None` if the directory does not exist, is a symlink, or holds no settings,
/// database, or legacy history JSON file.
#[must_use]
pub fn inspect_import_source(
    source_root: impl AsRef<Path>,
    identity: AppIdentity,
) -> Option<ImportSource> {
    let root = resolve_path(source_root.as_ref());
    if is_symlink_or_reparse(&root) || !root.is_dir() {
        return None;
    }
    let names = BackupNames::for_identity(identity);
    let settings_path = root.join(&names.settings_file);
    let db_path = root.join(&names.database_file);
    let legacy_path = root.join(LEGACY_HISTORY_FILE);

    let has_settings = is_regular_file(&settings_path);
    let has_database = is_regular_file(&db_path);
    let has_legacy_history = is_regular_file(&legacy_path);

    if !has_settings && !has_database && !has_legacy_history {
        return None;
    }

    let mut history_entries = 0u64;
    if has_database {
        let count_result = if has_sqlite_journal_sidecars(&db_path) {
            TempDirGuard::new_temp(".ow-import-probe-").and_then(|tmp| {
                if let Some(copied) = copy_db_and_sidecars_out(&db_path, tmp.path())? {
                    count_db_history_rows(&copied, false)
                } else {
                    Ok(0)
                }
            })
        } else {
            count_db_history_rows(&db_path, true)
        };
        match count_result {
            Ok(n) => history_entries = n,
            Err(err) => {
                warn!(error = %err, "could not count history entries in import source");
            }
        }
    }
    if history_entries == 0 && has_legacy_history {
        history_entries = count_legacy_json_entries(&legacy_path);
    }

    let mut recordings_bytes = 0u64;
    for name in RECORDING_NAMES {
        if *name != REMOTE_RECORDS_NAME {
            recordings_bytes =
                recordings_bytes.saturating_add(tree_regular_bytes(&root.join(name)));
        }
    }

    let suggested_folders = if has_settings {
        read_settings_json(&settings_path)
            .map(|settings| ImportFolders::suggested(&settings, &root))
            .unwrap_or_default()
    } else {
        ImportFolders::default()
    };
    Some(ImportSource {
        suggested_folders,
        root,
        identity,
        has_settings,
        has_database,
        has_legacy_history,
        history_entries,
        recordings_bytes,
    })
}

// =============================================================================
// Settings transformation & file link/copy helpers
// =============================================================================

fn is_immutable_media_relative(relative_posix: &str) -> bool {
    let Some((top, _rest)) = relative_posix.split_once('/') else {
        return false;
    };
    IMMUTABLE_MEDIA_FOLDERS.contains(&top)
}

/// Map legacy settings JSON onto sanitized OpenWhisper settings with migration metadata.
#[must_use]
pub fn transform_imported_settings(legacy_settings: &Value, metadata: &ImportMetadata) -> Value {
    let mut mapped = legacy_settings.as_object().cloned().unwrap_or_default();

    // Speech choices this app does not have become `parakeet`.
    if let Some(model) = mapped.get("selected_model").and_then(Value::as_str) {
        let trimmed = model.trim();
        let is_api_alias = matches!(trimmed, "api_whisper" | "api_gpt4o" | "api_gpt4o_mini");
        if is_api_alias {
            mapped.insert("selected_model".to_owned(), json!("api"));
        } else if !SUPPORTED_IMPORT_MODELS.contains(&trimmed) {
            mapped.insert("selected_model".to_owned(), json!("parakeet"));
        }
    }

    let mut sanitized = sanitize_settings_value(&Value::Object(mapped));
    if let Some(obj) = sanitized.as_object_mut() {
        obj.insert(
            "import_metadata".to_owned(),
            Value::Object(metadata.to_map().into_iter().collect()),
        );
    }
    sanitized
}

/// Attempt to hard-link `src` to `dst`; if hard linking fails (e.g., cross-volume) or
/// `force_copy_fallback` is set, fall back to copying bytes.
/// Returns `Ok(true)` if hard-linked, `Ok(false)` if copied.
fn link_or_copy_file(src: &Path, dst: &Path, force_copy_fallback: bool) -> BackupResult<bool> {
    if !force_copy_fallback {
        match fs::hard_link(src, dst) {
            Ok(()) => return Ok(true),
            Err(err) => {
                warn!(
                    src = %src.display(),
                    dst = %dst.display(),
                    error = %err,
                    "hard link failed; falling back to file copy"
                );
                let _ = fs::remove_file(dst);
            }
        }
    }
    fs::copy(src, dst)?;
    Ok(false)
}

fn build_member_checksum(member: &str, file_path: &Path) -> BackupResult<MemberChecksum> {
    let (sha256, size) = file_sha256_and_size(file_path)?;
    Ok(MemberChecksum {
        path: member.to_owned(),
        size,
        sha256,
    })
}

// =============================================================================
// Staging one-way import (`stage_import`) & one-shot (`import_and_apply`)
// =============================================================================

/// Python's seconds_since uses local wall time for old, naive timestamps,
/// but elapsed UTC time for newer captures which include an offset.
fn recent_heartbeat(raw: &str, now: chrono::DateTime<chrono::FixedOffset>) -> bool {
    let elapsed = if let Ok(stamp) = chrono::DateTime::parse_from_rfc3339(raw.trim()) {
        now - stamp
    } else {
        let Some(wall) = crate::local_wall_time(Some(raw), crate::CalendarTimezone::Local) else {
            return false;
        };
        now.naive_local() - wall
    };
    elapsed < chrono::Duration::seconds(60)
}

/// Only the disposable snapshot may be changed. Native live meetings and
/// hosted records stay subject to the normal backup/restore checks.
fn prepare_python_recovery(
    conn: &Connection,
    selected: &Path,
    source: &Path,
    external: &[(String, PathBuf)],
    options: &ImportOptions,
) -> BackupResult<BTreeSet<String>> {
    use crate::backup::{read_db_schema_version, table_columns};
    let mut interrupted = BTreeSet::new();
    if !read_db_schema_version(conn)?.1 || !has_table(conn, "meeting_sessions")? {
        return Ok(interrupted);
    }
    let cols = table_columns(conn, "meeting_sessions")?;
    if !["id", "status", "spool_dir"]
        .iter()
        .all(|&key| cols.contains(key))
    {
        return Ok(interrupted);
    }
    let column = |name: &'static str| if cols.contains(name) { name } else { "NULL" };
    let chunk_cols = table_columns(conn, "meeting_audio_chunks")?;
    let pending = if chunk_cols.contains("asr_status") && chunk_cols.contains("meeting_id") {
        "OR id IN (SELECT meeting_id FROM meeting_audio_chunks WHERE asr_status != 'done')"
    } else {
        ""
    };
    let sql = format!(
        "SELECT id,spool_dir,{},{} FROM meeting_sessions
        WHERE {} IS NULL AND (status IN ('active','paused','ending','needs_recovery') {pending})",
        column("app_heartbeat_at"),
        column("app_pid"),
        column("origin_device_id")
    );
    let mut query = conn.prepare(&sql)?;
    let mut rows = query.query([])?;
    let mut ids = Vec::new();
    let now = chrono::Local::now().fixed_offset();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let dir = PathBuf::from(row.get::<_, String>(1)?);
        let heartbeat: Option<String> = row.get(2)?;
        let pid: Option<i64> = row.get(3)?;
        if !ow_core::host_records::valid_record_id(&id) {
            return Err(BackupError::Message(
                "Invalid interrupted meeting ID.".into(),
            ));
        }
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        // A trusted profile can have two spellings, e.g. /var and /private/var
        // on macOS. Never resolve an arbitrary absolute path from the database.
        let relative = Path::new("meetings").join(name);
        let local = dir == source.join(&relative)
            || (selected.is_absolute() && dir == selected.join(&relative))
            || external.iter().any(|(group, root)| {
                group == "meetings"
                    && (dir == root.join(name)
                        || options
                            .folders
                            .meetings
                            .as_ref()
                            .is_some_and(|chosen| dir == chosen.join(name)))
            });
        if !crate::storage::meeting_folder_name(&id, name) || (!local && dir != relative) {
            return Err(BackupError::Message(
                "An interrupted meeting is outside its local recording folder.".into(),
            ));
        }
        // PIDs belong to this computer only for the original absolute path.
        // Never infer that a copied profile's owner is dead from a local PID.
        if heartbeat
            .as_deref()
            .is_some_and(|raw| recent_heartbeat(raw, now))
            && let Some(pid) = pid.filter(|&p| p > 0)
            && (!local || u32::try_from(pid).ok().and_then(options.pid_is_alive) != Some(false))
        {
            return Err(BackupError::SourceRunning(
                "A meeting may still be recording. Close RustyWhisper and try the import again."
                    .into(),
            ));
        }
        interrupted.insert(name.to_owned());
        ids.push(id);
    }
    for id in ids {
        conn.execute(
            "UPDATE meeting_sessions SET status='needs_recovery' WHERE id=?1",
            [id],
        )?;
    }
    Ok(interrupted)
}

/// Stage a one-way import from an existing Python OpenWhisper (or FioriVoce) data
/// directory into `<target_root>/.openwhisper-restore/stage-*`.
///
/// After staging succeeds, call [`apply_staged_restore`] at startup (or directly via
/// [`import_and_apply`]) to atomically swap the staged data into place with rollback protection.
pub fn stage_import(
    source_root: impl AsRef<Path>,
    target_root: impl AsRef<Path>,
    options: &ImportOptions,
) -> BackupResult<ImportReport> {
    let from = options.source_identity;
    let to = options.target_identity;
    let from_names = BackupNames::for_identity(from);
    let to_names = BackupNames::for_identity(to);
    let cancel = options.cancel.as_ref();

    let source = resolve_path(source_root.as_ref());
    if is_symlink_or_reparse(&source) {
        return Err(BackupError::Message(format!(
            "The {} data folder is a symbolic link or junction",
            from.product
        )));
    }
    if !source.is_dir() {
        return Err(BackupError::Message(format!(
            "No {} data folder was found at {}",
            from.product,
            source.display()
        )));
    }

    let root = resolve_path(target_root.as_ref());
    fs::create_dir_all(&root)?;
    if is_symlink_or_reparse(&root) {
        return Err(BackupError::Message(
            "The data directory is a symbolic link or junction".to_owned(),
        ));
    }
    if is_path_inside(&root, &source) || is_path_inside(&source, &root) {
        return Err(BackupError::Message(format!(
            "The {} data folder must be separate from the {} data folder",
            from.product, to.product
        )));
    }
    check_cancel(cancel)?;

    // Acquire exclusive data lock on source so no running process mutates it during import.
    let lease = DataLease::acquire(&source, from, LeaseMode::Exclusive)?;

    if pending_restore_exists_for(&source, from)? {
        return Err(BackupError::Message(format!(
            "{0} has a restore waiting for its next start. Start {0} once and close it, then import again.",
            from.product
        )));
    }

    // Read settings JSON with `a10-import-unreadable-settings` semantics:
    // - Missing settings file -> default empty object
    // - Directory or symlink in place of settings file -> REFUSE import
    // - Unreadable/corrupt regular settings file -> default settings + logged warning
    let settings_file = safe_path(&source, &from_names.settings_file, &from_names)?;
    let mut warnings = Vec::new();
    let legacy_settings = match read_settings_json(&settings_file) {
        Ok(val) => val,
        Err(err) => {
            if is_symlink_or_reparse(&settings_file) || !is_regular_file(&settings_file) {
                return Err(err);
            }
            let warning = format!(
                "{}'s settings could not be read; the default settings were imported",
                from.product
            );
            warn!(path = %settings_file.display(), error = %err, "{warning}");
            warnings.push(warning);
            Value::Object(Map::new())
        }
    };

    check_restore_slot(&root, &to_names)?;
    let source_db = safe_path(&source, &from_names.database_file, &from_names)?;
    if !is_regular_file(&source_db)
        && !is_regular_file(&settings_file)
        && !is_regular_file(&source.join(LEGACY_HISTORY_FILE))
    {
        return Err(BackupError::Message(
            "Choose a folder containing OpenWhisper data.".to_owned(),
        ));
    }
    let external = options.folders.approved(&source, &root, &from_names)?;
    let mut owned = collect_owned_files(&source, &from_names, true)?;
    check_cancel(cancel)?;

    let stage_name = new_stage_name();
    let home = restore_home(&root, &to_names);
    let stage = home.join(&stage_name);
    fs::create_dir(&stage)?;

    let imported_at = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let migration_metadata = ImportMetadata {
        source: source.to_string_lossy().into_owned(),
        source_product: from.product.to_owned(),
        at: imported_at.clone(),
        version: options.app_version.clone(),
    };

    let stage_outcome = (|| -> BackupResult<_> {
        let data_stage = stage.join("data");
        fs::create_dir(&data_stage)?;

        // 1. Copy source DB (+ sidecars) out to temp dir, check live meetings, snapshot cleanly.
        let staged_db = data_stage.join(&to_names.database_file);
        let mut interrupted = BTreeSet::new();
        {
            // The stage is already unique. Avoid a second UUID in SQLite paths
            // so Windows still has room for the journal and WAL suffixes.
            let tmp_snap = TempDirGuard::create(stage.join("snap"))?;
            if let Some(copied_db) = copy_db_and_sidecars_out(&source_db, tmp_snap.path())? {
                let check_conn = Connection::open(&copied_db)?;
                interrupted = prepare_python_recovery(
                    &check_conn,
                    source_root.as_ref(),
                    &source,
                    &external,
                    options,
                )?;
                if meeting_is_live(&check_conn)? {
                    return Err(BackupError::Message(format!(
                        "{0} has a meeting that was never ended. Open {0}, end the meeting and close {0}, then import again.",
                        from.product
                    )));
                }
                drop(check_conn);
                snapshot_readonly_connection(&copied_db, &staged_db)?;
            } else {
                let fresh = Database::open(&staged_db)?;
                fresh.close()?;
            }
        }
        check_cancel(cancel)?;
        {
            let verify_conn = Connection::open(&staged_db)?;
            quick_check_db(&verify_conn)?;
        }

        // 2. Merge legacy `transcription_history.json` (warn instead of failing on unreadable JSON).
        let legacy_history_merged = match merge_legacy_history_into_db(&staged_db, &source) {
            Ok(n) => n,
            Err(err) => {
                let warning = format!("Could not merge {LEGACY_HISTORY_FILE}: {err}");
                warn!(source = %source.display(), error = %err, "{warning}");
                warnings.push(warning);
                0
            }
        };

        // 3. Sanitize DB paths & rebase onto target root.
        let sanitized_db = sanitize_database(&staged_db, &source, &external, true, &to_names)?;
        let extra = media::collect_extra(&external, &sanitized_db, &to_names, &mut owned)?;
        warnings.extend(sanitized_db.warnings);
        rebase_database(
            &staged_db,
            &root,
            sanitized_db.schema_version,
            true,
            &to_names,
        )?;

        // 4. Write transformed & sanitized settings with migration metadata.
        let staged_settings = data_stage.join(&to_names.settings_file);
        let safe_settings = transform_imported_settings(&legacy_settings, &migration_metadata);
        let (history_entries, meetings, dictionary_terms) = {
            let conn = Connection::open_with_flags(&staged_db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let (entries, meetings) = crate::backup::count_db_entries_and_meetings(&conn)?;
            let dictionary = crate::backup::count_db_dictionary_terms(&conn)?;
            let words = safe_settings
                .get("dictation_dictionary")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            (entries, meetings, dictionary.max(words as u64))
        };
        let settings_text = serialize_settings_pretty(&safe_settings)?;
        write_bytes_atomic(&staged_settings, settings_text.as_bytes())?;

        // 5. Stage owned media (hard-link immutable, copy mutable) and verify required assets.
        let listed_owned: BTreeSet<&str> = owned.iter().map(|(m, _)| m.as_str()).collect();
        for req in &sanitized_db.required_assets {
            if !listed_owned.contains(req.as_str()) {
                return Err(BackupError::Message(
                    "A database-referenced recording changed during backup".to_owned(),
                ));
            }
        }

        let mut members = Vec::with_capacity(owned.len() + 2);
        members.push(build_member_checksum(
            &to_names.settings_member,
            &staged_settings,
        )?);
        members.push(build_member_checksum(
            &to_names.database_member,
            &staged_db,
        )?);

        let mut hard_linked_files = 0usize;
        let mut copied_files = 0usize;

        for (member, src_path) in &owned {
            check_cancel(cancel)?;
            let rel = member
                .strip_prefix("data/")
                .ok_or_else(|| BackupError::Message("Unsafe archive member name".to_owned()))?;
            let dst_path = safe_path(&data_stage, rel, &to_names)?;
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let interrupted_recording = rel
                .strip_prefix("meetings/")
                .and_then(|path| path.split_once('/'))
                .is_some_and(|(folder, _)| interrupted.contains(folder));
            if is_immutable_media_relative(rel) && !interrupted_recording && !extra.contains(member)
            {
                if link_or_copy_file(src_path, &dst_path, options.force_copy_fallback)? {
                    hard_linked_files += 1;
                } else {
                    copied_files += 1;
                }
            } else {
                fs::copy(src_path, &dst_path)?;
                copied_files += 1;
            }
            members.push(build_member_checksum(member, &dst_path)?);
        }

        let manifest = json!({
            "format": to_names.format,
            "format_version": BACKUP_FORMAT_VERSION,
            "created_at": imported_at,
            "app_version": options.app_version,
            "schema_version": sanitized_db.schema_version,
            "include_recordings": true,
            "files": members,
            "warnings": warnings,
        });
        check_cancel(cancel)?;
        publish_stage(
            &root,
            &stage_name,
            manifest,
            &imported_at,
            &to_names,
            cancel,
        )?;

        Ok((
            hard_linked_files,
            copied_files,
            legacy_history_merged,
            history_entries,
            meetings,
            dictionary_terms,
        ))
    })();

    lease.release();

    let (
        hard_linked_files,
        copied_files,
        legacy_history_merged,
        history_entries,
        meetings,
        dictionary_terms,
    ) = match stage_outcome {
        Ok(stats) => stats,
        Err(err) => {
            let _ = fs::remove_dir_all(&stage);
            return Err(err);
        }
    };

    info!(
        source = %source.display(),
        stage = %stage.display(),
        hard_linked_files,
        copied_files,
        legacy_history_merged,
        warnings = warnings.len(),
        "staged one-way data import"
    );

    Ok(ImportReport {
        stage_dir: stage,
        stage_name,
        warnings,
        hard_linked_files,
        copied_files,
        legacy_history_merged,
        history_entries,
        meetings,
        dictionary_terms,
        migration_metadata,
    })
}

/// Convenience helper that stages a one-way import and immediately applies it atomically.
pub fn import_and_apply(
    source_root: impl AsRef<Path>,
    target_root: impl AsRef<Path>,
    options: &ImportOptions,
) -> BackupResult<CompletedImport> {
    let report = stage_import(source_root, &target_root, options)?;
    let applied = apply_staged_restore(&target_root)?.ok_or_else(|| {
        BackupError::Message("Staged import did not produce a pending restore".to_owned())
    })?;
    Ok(CompletedImport { report, applied })
}

#[cfg(test)]
mod tests {
    use super::recent_heartbeat;

    #[test]
    fn python_meeting_recovery_compares_naive_heartbeats_on_the_local_clock() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-01T10:21:00-08:00").unwrap();
        assert!(recent_heartbeat("2026-12-01T10:20:01", now));
        assert!(recent_heartbeat("2026-12-01T18:20:01Z", now));
        assert!(!recent_heartbeat("2026-12-01T10:20:00", now));
        assert!(!recent_heartbeat("2026-12-01T10:20:01Z", now));
        assert!(!recent_heartbeat("unreadable", now));
    }
}
