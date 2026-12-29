//! Error types for the `ow-db` SQLite persistence crate.

use thiserror::Error;

/// Unified error type returned by all `ow-db` operations.
#[derive(Debug, Error)]
pub enum DbError {
    /// Underlying SQLite driver error.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// Filesystem I/O error (e.g., creating parent dirs, exporting files, importing JSON).
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization or deserialization error.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// Caller attempted to operate on a closed database handle.
    #[error("database is closed")]
    Closed,

    /// Internal mutex was poisoned by a panic on another thread.
    #[error("database lock poisoned")]
    LockPoisoned,

    /// Requested record was not found.
    #[error("{kind} not found: {id}")]
    NotFound { kind: &'static str, id: String },

    /// Input failed domain validation (e.g. title, annotation, snippet, dictionary term).
    #[error("validation error: {0}")]
    Validation(String),

    /// Uniqueness conflict (e.g. duplicate snippet trigger or dictionary phrase).
    #[error("duplicate {kind}: {value}")]
    Duplicate { kind: &'static str, value: String },

    #[error(
        "This is an OpenWhisper Python profile. Choose a separate Rust profile and import a backup instead."
    )]
    PythonProfile,

    /// Database file has a newer schema version than this binary understands.
    #[error("unsupported schema version {found} (max supported: {max_supported})")]
    UnsupportedSchemaVersion { found: i64, max_supported: i64 },

    /// Legacy JSON import encountered an invalid root structure.
    #[error("invalid legacy history json: {0}")]
    InvalidLegacyJson(String),
}

/// Convenience result alias for `ow-db`.
pub type DbResult<T> = Result<T, DbError>;
