//! Shared domain error types for OpenWhisper.

use thiserror::Error;

use crate::state::{DictationState, MeetingState};

/// Result alias for `ow-core` operations.
pub type CoreResult<T> = Result<T, CoreError>;

/// A slow OS handoff may still complete. Only a definite failure allows another attempt.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LinkOpenError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    NoAnswer(String),
}

/// Shared domain error type returned across core crate boundaries.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Invalid or malformed configuration value.
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    /// Structured field-level validation failure.
    #[error("validation failed for '{field}': {message}")]
    Validation { field: String, message: String },

    /// Illegal transition in the dictation lifecycle state machine.
    #[error("invalid state transition from {from:?} to {to:?}")]
    InvalidTransition {
        from: DictationState,
        to: DictationState,
    },

    /// Illegal transition in the meeting lifecycle state machine.
    #[error("invalid meeting state transition from {from:?} to {to:?}")]
    InvalidMeetingTransition {
        from: MeetingState,
        to: MeetingState,
    },

    /// Unknown speech model key.
    #[error("unknown speech model: {0}")]
    UnknownModel(String),

    /// Unknown speech backend identifier.
    #[error("unknown speech backend: {0}")]
    UnknownBackend(String),

    /// Requested compute device is unsupported for the selected backend.
    #[error("unsupported device '{device}' for backend '{backend}': {reason}")]
    UnsupportedDevice {
        backend: String,
        device: String,
        reason: String,
    },

    /// Speech runtime is missing, incompatible, or cannot be loaded.
    #[error("runtime unavailable for '{backend}': {message}")]
    RuntimeUnavailable { backend: String, message: String },

    /// Unrecognized or invalid backup archive format or extension.
    #[error("invalid backup format: {0}")]
    BackupFormat(String),

    /// An operation was refused by an activity gate (e.g. meeting or backup active).
    #[error("action '{action}' refused: {reason}")]
    Refused { action: String, reason: String },

    /// JSON serialization or deserialization error.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

impl CoreError {
    /// Construct a field-level validation error.
    #[must_use]
    pub fn validation(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Validation {
            field: field.into(),
            message: message.into(),
        }
    }

    /// Construct a refusal error from an activity gate.
    #[must_use]
    pub fn refused(action: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Refused {
            action: action.into(),
            reason: reason.into(),
        }
    }
}
