//! Error types for the `ow-automation` crate.

use thiserror::Error;

/// Result alias for `ow-automation` operations.
pub type AutomationResult<T> = Result<T, AutomationError>;

/// Errors produced across actions, hooks, HTTP/SSE API, MCP server, and channel bridge.
#[derive(Debug, Error)]
pub enum AutomationError {
    /// User-facing validation error (invalid action, webhook, filter, cursor, or parameter).
    #[error("{0}")]
    Validation(String),

    /// Caller lacks an OpenWhisper API/MCP permission switch.
    #[error("{message}")]
    PermissionDenied { permission: String, message: String },

    /// User or consent gate declined an action or routing judgment.
    #[error("{0}")]
    ConsentDeclined(String),

    /// Requested record, action, meeting, or lease was not found.
    #[error("{0}")]
    NotFound(String),

    /// Application control refusal (busy, refused, not_found, unavailable).
    #[error("{message}")]
    Control { code: String, message: String },

    /// Standard Webhooks signing or secret validation failure.
    #[error("{0}")]
    Signing(String),

    /// Outbound HTTP or subprocess transport failure.
    #[error("{0}")]
    Transport(String),

    /// Database persistence failure.
    #[error("database error: {0}")]
    Database(#[from] ow_db::DbError),

    /// Core domain or settings error.
    #[error("core error: {0}")]
    Core(#[from] ow_core::CoreError),

    /// JSON serialization/deserialization error.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// I/O error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// Unexpected internal error (never expose raw internals to external HTTP/MCP clients).
    #[error("internal error: {0}")]
    Internal(String),
}

impl AutomationError {
    /// Construct a validation error.
    #[must_use]
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation(message.into())
    }

    /// Construct a not-found error.
    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    /// Construct an app-control error with wire code (`busy`, `not_found`, `refused`, `unavailable`).
    #[must_use]
    pub fn control(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Control {
            code: code.into(),
            message: message.into(),
        }
    }
}
