//! Error types for the `ow-walkthrough` crate.

use thiserror::Error;

/// Crate-local error type covering walkthrough sessions, storage, Snap, and exports.
#[derive(Debug, Error)]
pub enum WalkthroughError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("{0}")]
    InvalidInput(String),

    #[error("invalid walkthrough state transition: cannot {action} while {current}")]
    InvalidState { current: String, action: String },

    #[error("not found: {0}")]
    NotFound(String),

    #[error("screenshot could not be saved: {0}")]
    ScreenshotNotSaved(String),

    #[error("audio format error: {0}")]
    AudioFormat(String),

    #[error("canceled")]
    Canceled,

    #[error("{0}")]
    WriteUpFailed(String),

    #[error("document export error: {0}")]
    DocumentExport(String),

    #[error("core error: {0}")]
    Core(#[from] ow_core::CoreError),
}

impl WalkthroughError {
    /// Construct a validation / invalid-input error.
    pub fn invalid_input(msg: impl Into<String>) -> Self {
        Self::InvalidInput(msg.into())
    }

    /// Construct a state-transition error.
    pub fn invalid_state(current: impl Into<String>, action: impl Into<String>) -> Self {
        Self::InvalidState {
            current: current.into(),
            action: action.into(),
        }
    }

    /// Construct a not-found error.
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }

    /// Construct a screenshot-save error.
    pub fn screenshot_not_saved(msg: impl Into<String>) -> Self {
        Self::ScreenshotNotSaved(msg.into())
    }

    /// Construct an audio format error.
    pub fn audio_format(msg: impl Into<String>) -> Self {
        Self::AudioFormat(msg.into())
    }

    /// Construct a write-up failure error.
    pub fn write_up_failed(msg: impl Into<String>) -> Self {
        Self::WriteUpFailed(msg.into())
    }

    /// Construct a document export error.
    pub fn document_export(msg: impl Into<String>) -> Self {
        Self::DocumentExport(msg.into())
    }
}

/// Convenience result alias for `ow-walkthrough`.
pub type Result<T> = std::result::Result<T, WalkthroughError>;
