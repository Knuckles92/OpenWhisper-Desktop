//! Error types for `ow-audio`.

use thiserror::Error;

/// Unified error type for audio capture, DSP, WAV I/O, and recording journals.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("recording canceled")]
    Canceled,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("WAV error: {0}")]
    Wav(String),

    #[error("WAV metadata error: {0}")]
    WavMetadata(String),

    #[error("audio device not found: {0}")]
    DeviceNotFound(String),

    #[error("audio backend unavailable: {0}")]
    BackendUnavailable(String),

    #[error("failed to open audio stream: {0}")]
    StreamOpenFailed(String),

    #[error("invalid audio format: {0}")]
    InvalidFormat(String),

    #[error("recording journal error: {0}")]
    Journal(String),

    #[error("audio capture failed: {0}")]
    CaptureFailed(String),

    #[error("operation timed out: {0}")]
    Timeout(String),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Convenience result alias for `ow-audio`.
pub type AudioResult<T> = Result<T, AudioError>;
