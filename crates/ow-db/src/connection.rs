//! Thread-safe SQLite `Database` wrapper with WAL mode, busy timeout,
//! schema migrations, WAL checkpointing, and online backup support.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::backup::{Backup, Progress};
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use tracing::{debug, info, warn};

use crate::error::{DbError, DbResult};
use crate::migrations::{
    AppliedMigration, LATEST_SCHEMA_VERSION, current_schema_version, list_applied_migrations,
    run_migrations,
};

/// Default busy timeout matching OpenWhisper's 30-second SQLite timeout.
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// Pages copied per SQLite online backup step.
const BACKUP_PAGES_PER_STEP: i32 = 1024;
/// Delay between online backup steps when source is temporarily locked.
const BACKUP_RETRY_PAUSE: Duration = Duration::from_millis(50);

/// WAL checkpoint mode for [`Database::checkpoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointMode {
    Passive,
    Full,
    Restart,
    Truncate,
}

impl CheckpointMode {
    fn as_pragma(self) -> &'static str {
        match self {
            Self::Passive => "PASSIVE",
            Self::Full => "FULL",
            Self::Restart => "RESTART",
            Self::Truncate => "TRUNCATE",
        }
    }
}

/// Result returned by `PRAGMA wal_checkpoint(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointResult {
    /// Non-zero if a busy handler blocked completion.
    pub busy: i64,
    /// Total number of frames in the WAL file.
    pub log_frames: i64,
    /// Total number of frames successfully checkpointed.
    pub checkpointed_frames: i64,
}

/// Progress snapshot from SQLite's online backup API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupStats {
    pub total_pages: i32,
    pub remaining_pages: i32,
}

impl From<Progress> for BackupStats {
    fn from(value: Progress) -> Self {
        Self {
            total_pages: value.pagecount,
            remaining_pages: value.remaining,
        }
    }
}

/// Configuration options when opening a [`Database`].
#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    pub busy_timeout: Duration,
    pub wal_mode: bool,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            busy_timeout: DEFAULT_BUSY_TIMEOUT,
            wal_mode: true,
        }
    }
}

struct DatabaseInner {
    path: Option<PathBuf>,
    conn: Mutex<Option<Connection>>,
    reader: Mutex<Reader>,
    busy_timeout: Duration,
}

/// The second connection, for reads that take a while. It opens on first use.
enum Reader {
    Unopened,
    Open(Connection),
    /// Reads share the main connection. An in-memory database exists only there, and without WAL
    /// a reader would lock writers out.
    Shared,
    Closed,
}

/// Cloneable, thread-safe handle to an OpenWhisper SQLite database.
#[derive(Clone)]
pub struct Database {
    inner: Arc<DatabaseInner>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("path", &self.inner.path)
            .field("is_open", &self.is_open())
            .finish()
    }
}

impl Database {
    /// Inspect the schema before any restore, WAL change or migration.
    pub fn check_profile(path: &Path) -> DbResult<()> {
        if path.try_exists()? {
            let conn = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            Self::ensure_native(&conn)?;
        }
        Ok(())
    }

    fn ensure_native(conn: &Connection) -> DbResult<()> {
        if conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_version')
             AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_migrations')", [], |row| row.get::<_,bool>(0))? {
            return Err(DbError::PythonProfile);
        }
        Ok(())
    }

    /// Open or create a file-backed SQLite database, configure pragmas, and run migrations.
    pub fn open(path: impl AsRef<Path>) -> DbResult<Self> {
        Self::open_with_config(path, DatabaseConfig::default())
    }

    /// A standalone history reader must never create a database, migrate a
    /// live profile or change its journal mode. The desktop owns those steps.
    pub fn open_read_only(path: &Path) -> DbResult<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "query_only", true)?;
        Self::ensure_native(&conn)?;
        if current_schema_version(&conn)? != LATEST_SCHEMA_VERSION {
            return Err(DbError::Validation(
                "Database schema is incompatible. Open it with this version of RustyWhisper first."
                    .into(),
            ));
        }
        conn.execute_batch(
            "SELECT * FROM transcription_history LIMIT 0;
             SELECT * FROM meetings LIMIT 0;
             SELECT * FROM meeting_segments LIMIT 0;",
        )?;
        Ok(Self {
            inner: Arc::new(DatabaseInner {
                path: Some(path.to_owned()),
                conn: Mutex::new(Some(conn)),
                reader: Mutex::new(Reader::Shared),
                busy_timeout: DEFAULT_BUSY_TIMEOUT,
            }),
        })
    }

    /// Open or create a file-backed SQLite database with custom configuration.
    pub fn open_with_config(path: impl AsRef<Path>, config: DatabaseConfig) -> DbResult<Self> {
        let path_buf = path.as_ref().to_path_buf();
        if let Some(parent) = path_buf.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Connection::open_with_flags(&path_buf, flags)?;
        conn.busy_timeout(config.busy_timeout)?;
        Self::ensure_native(&conn)?;
        configure_connection(&conn, &config, true)?;
        let version = run_migrations(&mut conn)?;
        info!(path = %path_buf.display(), schema_version = version, "opened database");

        Ok(Self {
            inner: Arc::new(DatabaseInner {
                path: Some(path_buf),
                conn: Mutex::new(Some(conn)),
                reader: Mutex::new(if config.wal_mode {
                    Reader::Unopened
                } else {
                    Reader::Shared
                }),
                busy_timeout: config.busy_timeout,
            }),
        })
    }

    /// Open a fresh in-memory SQLite database with all migrations applied (ideal for tests).
    pub fn in_memory() -> DbResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        configure_connection(&conn, &DatabaseConfig::default(), false)?;
        run_migrations(&mut conn)?;
        Ok(Self {
            inner: Arc::new(DatabaseInner {
                path: None,
                conn: Mutex::new(Some(conn)),
                reader: Mutex::new(Reader::Shared),
                busy_timeout: DEFAULT_BUSY_TIMEOUT,
            }),
        })
    }

    /// Returns the filesystem path of the database, or `None` if in-memory.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.inner.path.as_deref()
    }

    /// Returns `true` if the underlying SQLite connection is still open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner
            .conn
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    /// Execute a closure with exclusive access to the underlying `rusqlite::Connection`.
    pub fn with_conn<T, F>(&self, f: F) -> DbResult<T>
    where
        F: FnOnce(&Connection) -> DbResult<T>,
    {
        let guard = self.inner.conn.lock().map_err(|_| DbError::LockPoisoned)?;
        let conn = guard.as_ref().ok_or(DbError::Closed)?;
        f(conn)
    }

    /// Run searches and long lists on a read-only connection, so saving never waits for them.
    ///
    /// The closure sees everything committed before it starts, and one consistent state
    /// throughout. Use [`Self::with_conn`] for a read that decides a following write.
    pub fn with_read<T, F>(&self, f: F) -> DbResult<T>
    where
        F: FnOnce(&Connection) -> DbResult<T>,
    {
        let mut reader = self
            .inner
            .reader
            .lock()
            .map_err(|_| DbError::LockPoisoned)?;
        if matches!(*reader, Reader::Unopened) {
            let path = self.inner.path.as_deref().ok_or(DbError::Closed)?;
            let conn = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.busy_timeout(self.inner.busy_timeout)?;
            *reader = Reader::Open(conn);
        }
        match &*reader {
            Reader::Open(conn) => {
                let snapshot = conn.unchecked_transaction()?;
                f(&snapshot)
            }
            Reader::Closed => Err(DbError::Closed),
            Reader::Shared | Reader::Unopened => {
                drop(reader);
                self.with_conn(f)
            }
        }
    }

    /// Execute a closure with mutable access to the underlying `rusqlite::Connection`.
    pub fn with_conn_mut<T, F>(&self, f: F) -> DbResult<T>
    where
        F: FnOnce(&mut Connection) -> DbResult<T>,
    {
        let mut guard = self.inner.conn.lock().map_err(|_| DbError::LockPoisoned)?;
        let conn = guard.as_mut().ok_or(DbError::Closed)?;
        f(conn)
    }

    /// Execute a closure inside a SQLite transaction (`BEGIN IMMEDIATE`),
    /// committing automatically if the closure returns `Ok`.
    pub fn with_tx<T, F>(&self, f: F) -> DbResult<T>
    where
        F: FnOnce(&Transaction<'_>) -> DbResult<T>,
    {
        self.with_conn_mut(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })
    }

    /// Current applied schema version.
    pub fn schema_version(&self) -> DbResult<i64> {
        self.with_conn(current_schema_version)
    }

    /// List all applied migrations in ascending version order.
    pub fn applied_migrations(&self) -> DbResult<Vec<AppliedMigration>> {
        self.with_conn(list_applied_migrations)
    }

    /// Read the active SQLite journal mode (e.g. `"wal"` or `"memory"`).
    pub fn journal_mode(&self) -> DbResult<String> {
        self.with_conn(|conn| {
            let mode: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
            Ok(mode)
        })
    }

    /// Returns `true` if `PRAGMA foreign_keys` is currently enabled.
    pub fn foreign_keys_enabled(&self) -> DbResult<bool> {
        self.with_conn(|conn| {
            let enabled: i64 = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
            Ok(enabled != 0)
        })
    }

    /// Run a WAL checkpoint on the database.
    pub fn checkpoint(&self, mode: CheckpointMode) -> DbResult<CheckpointResult> {
        self.with_conn(|conn| {
            let sql = format!("PRAGMA wal_checkpoint({})", mode.as_pragma());
            let result = conn.query_row(&sql, [], |row| {
                Ok(CheckpointResult {
                    busy: row.get(0)?,
                    log_frames: row.get(1)?,
                    checkpointed_frames: row.get(2)?,
                })
            })?;
            Ok(result)
        })
    }

    /// Create a consistent, backup-safe snapshot of this database at `dest_path`
    /// using SQLite's Online Backup API (`sqlite3_backup_*`).
    ///
    /// Safe to call while the database is in WAL mode without copying `-wal`/`-shm`
    /// sidecar files directly.
    pub fn backup_to_path(&self, dest_path: impl AsRef<Path>) -> DbResult<BackupStats> {
        let dest = dest_path.as_ref();
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut dst_conn = Connection::open(dest)?;
        self.backup_to_connection(&mut dst_conn)
    }

    /// Create a consistent snapshot of this database into another open `rusqlite::Connection`
    /// using SQLite's Online Backup API.
    pub fn backup_to_connection(&self, dst: &mut Connection) -> DbResult<BackupStats> {
        self.with_read(|src| {
            // Fix the snapshot first. SQLite restarts a copy whenever another connection saves.
            src.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))?;
            let backup = Backup::new(src, dst)?;
            backup.run_to_completion(BACKUP_PAGES_PER_STEP, BACKUP_RETRY_PAUSE, None)?;
            Ok(BackupStats::from(backup.progress()))
        })
    }

    /// Checkpoint WAL (when file-backed) and close the database connection cleanly.
    ///
    /// Calling `close()` on an already-closed database is a no-op.
    pub fn close(&self) -> DbResult<()> {
        // An open reader would keep the checkpoint below from emptying the WAL.
        *self
            .inner
            .reader
            .lock()
            .map_err(|_| DbError::LockPoisoned)? = Reader::Closed;
        let mut guard = self.inner.conn.lock().map_err(|_| DbError::LockPoisoned)?;
        let Some(conn) = guard.take() else {
            return Ok(());
        };
        if self.inner.path.is_some() {
            match conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            }) {
                Ok((busy, log, ckpt)) => {
                    debug!(busy, log, ckpt, "checkpointed WAL before close");
                }
                Err(err) => {
                    warn!(error = %err, "WAL checkpoint on close returned error");
                }
            }
        }
        if let Err((_conn, err)) = conn.close() {
            return Err(DbError::Sqlite(err));
        }
        Ok(())
    }
}

fn configure_connection(conn: &Connection, config: &DatabaseConfig, is_file: bool) -> DbResult<()> {
    conn.busy_timeout(config.busy_timeout)?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;

    if is_file && config.wal_mode {
        // Switching to WAL can return SQLITE_BUSY under concurrent first opens without
        // invoking the busy handler, so retry until the busy_timeout deadline.
        let deadline = Instant::now() + config.busy_timeout;
        loop {
            match conn.pragma_update(None, "journal_mode", "WAL") {
                Ok(()) => break,
                Err(rusqlite::Error::SqliteFailure(err, _))
                    if err.code == ErrorCode::DatabaseBusy && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => return Err(DbError::Sqlite(err)),
            }
        }
        conn.pragma_update(None, "synchronous", "NORMAL")?;
    }

    Ok(())
}
