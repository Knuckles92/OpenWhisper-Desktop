//! Error types and cancellation primitives for `ow-ai`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ow_core::CoreError;
use thiserror::Error;
use tokio::sync::Notify;

/// Convenience result alias for `ow-ai`.
pub type AiResult<T> = Result<T, AiError>;

/// Unified error type for Text AI, Personalization, LLM, FastJudge, Installed Agents,
/// and Command Mode operations.
#[derive(Debug, Error)]
pub enum AiError {
    /// Core domain error forwarded from `ow-core`.
    #[error(transparent)]
    Core(#[from] CoreError),

    /// Personal dictionary validation or mutation failure.
    #[error("{0}")]
    Dictionary(String),

    /// Adding this word would change nothing, or would repeat another entry.
    #[error("\"{0}\" is already in your dictionary.")]
    AlreadyInDictionary(String),

    /// Snippet validation or expansion failure.
    #[error("{0}")]
    Snippet(String),

    /// Validation failure (profiles, transforms, styles, endpoints, settings).
    #[error("{0}")]
    Validation(String),

    /// Model catalog or discovery error.
    #[error("{0}")]
    Catalog(String),

    /// Text generation error (refusal, incomplete output, unsupported tools, etc.).
    #[error("{0}")]
    Generation(String),

    /// Streaming or HTTP transport error carrying structured retry metadata.
    #[error("{message}")]
    Stream {
        message: String,
        status: Option<u16>,
        transient: bool,
        retry_after_s: Option<f64>,
        output_seen: bool,
        /// Cleaned provider message (`a27-provider-error-text`); never the raw response body.
        provider_message: String,
    },

    /// FastJudge / TypeSafe protocol or validation error.
    #[error("{0}")]
    Judge(String),

    /// Meeting privacy policy rejected a non-local judge (`a29-local-meeting-judgments`).
    #[error("{0}")]
    LocalJudgeRequired(String),

    /// Model context window cannot hold the requested judgment.
    #[error(
        "the model's context of {window} tokens is too small for a judgment of about {needed} tokens"
    )]
    ContextTooSmall { window: i64, needed: i64 },

    /// Installed coding agent unavailable or misconfigured.
    #[error("{0}")]
    AgentUnavailable(String),

    /// ACP JSON-RPC protocol error.
    #[error("{message}")]
    Acp { message: String, code: Option<i64> },

    /// Explicit user consent is required before sending text to an installed agent.
    #[error("{0}")]
    ConsentRequired(String),

    /// Command Mode or transform refusal (actionable by user, not a provider failure).
    #[error("{0}")]
    CommandRefused(String),

    /// Operation was canceled via [`CancelToken`].
    #[error("canceled")]
    Canceled,

    /// Operation timed out.
    #[error("timed out after {seconds:.1} s")]
    Timeout { seconds: f64 },

    /// JSON serialization/deserialization error.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Underlying I/O error (e.g. spawning local agent CLI).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl AiError {
    /// Returns `true` if this error represents cancellation.
    #[must_use]
    pub fn is_canceled(&self) -> bool {
        matches!(self, Self::Canceled)
    }

    /// Returns `true` if this error is a transient transport/provider failure suitable for retry.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Stream {
                transient: true,
                ..
            }
        )
    }

    /// Extract HTTP status code when this is a stream/HTTP error.
    #[must_use]
    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::Stream { status, .. } => *status,
            _ => None,
        }
    }

    /// Extract sanitized provider error message if present.
    #[must_use]
    pub fn provider_message(&self) -> Option<&str> {
        match self {
            Self::Stream {
                provider_message, ..
            } if !provider_message.is_empty() => Some(provider_message.as_str()),
            _ => None,
        }
    }
}

/// Cooperative cancellation token shared across async and blocking AI operations.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

#[derive(Debug, Default)]
struct CancelInner {
    cancelled: AtomicBool,
    notify: Notify,
}

impl CancelToken {
    /// Create a fresh, uncancelled token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal cancellation to all holders of this token.
    pub fn cancel(&self) {
        if !self.inner.cancelled.swap(true, Ordering::SeqCst) {
            self.inner.notify.notify_waiters();
        }
    }

    /// Returns `true` if cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Wait asynchronously until this token is cancelled.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.inner.notify.notified();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }

    /// Return `Err(AiError::Canceled)` if already cancelled.
    pub fn check(&self) -> AiResult<()> {
        if self.is_cancelled() {
            Err(AiError::Canceled)
        } else {
            Ok(())
        }
    }
}
