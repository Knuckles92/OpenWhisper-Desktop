//! Shared error types for `ow-platform`.

use thiserror::Error;

/// Errors returned by platform subsystems.
#[derive(Debug, Error)]
pub enum PlatformError {
    /// Input validation failed (e.g. embedded NUL byte, empty name, malformed hotkey).
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Credential blob could not be decoded as UTF-16 or UTF-8.
    #[error("credential decode error: {0}")]
    DecodeError(String),

    /// Subsystem is unavailable on this platform or in this session.
    #[error("platform subsystem unavailable: {0}")]
    Unavailable(String),

    /// Underlying OS API returned an error.
    #[error("OS error ({operation}): {message}")]
    OsError {
        operation: &'static str,
        code: Option<i32>,
        message: String,
    },

    /// Clipboard operation failed (locked, empty, or verification mismatch).
    #[error("clipboard error: {0}")]
    Clipboard(String),

    /// Hotkey hook or registration failed.
    #[error("hotkey error: {0}")]
    Hotkey(String),

    /// Synthetic key injection or auto-paste failed.
    #[error("auto-paste error: {0}")]
    AutoPaste(String),

    /// Single-instance lock is already held by another running instance.
    #[error("another instance is already running for lock '{0}'")]
    AlreadyRunning(String),

    /// Child process launch, control, or sanitization error.
    #[error("process error: {0}")]
    Process(String),

    /// Screen capture or window exclusion error.
    #[error("screen capture error: {0}")]
    Capture(String),

    /// Component download, extraction, adoption, or staging error.
    #[error("component error: {0}")]
    Component(String),

    /// Updater feed, verification, or transaction error.
    #[error("updater error: {0}")]
    Updater(String),

    /// The release channel answered, but nothing has been published on it yet.
    #[error("no release has been published on this channel yet")]
    NoPublishedRelease,

    /// Updater requires falling back to the full installer setup.
    #[error("update requires setup installer: {0}")]
    UpdateRequiresSetup(String),

    /// Cooperative cancellation interrupted the operation.
    #[error("operation canceled: {0}")]
    Canceled(String),

    /// Filesystem / I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience result alias for platform operations.
pub type PlatformResult<T> = Result<T, PlatformError>;
