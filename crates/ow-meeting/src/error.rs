//! Error types for `ow-meeting`.

use thiserror::Error;

/// Unified error type returned by `ow-meeting` operations.
#[derive(Debug, Error)]
pub enum MeetingError {
    #[error("core error: {0}")]
    Core(#[from] ow_core::CoreError),

    #[error("database error: {0}")]
    Db(#[from] ow_db::DbError),

    #[error("speech engine error: {0}")]
    Engine(#[from] ow_engine::EngineError),

    #[error("ai error: {0}")]
    Ai(#[from] ow_ai::AiError),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("meeting not found: {0}")]
    NotFound(String),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("consent declined: {0}")]
    ConsentDeclined(String),

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("finalization busy: {0}")]
    Busy(String),

    #[error("meeting state error: {0}")]
    InvalidState(String),

    #[error("local fast judge required: {0}")]
    LocalJudgeRequired(String),

    #[error("agent error: {0}")]
    Agent(String),

    #[error("diarization error: {0}")]
    Diarize(String),

    #[error("capture error: {0}")]
    Capture(String),

    #[error("System audio became unavailable while starting. Retry or use the microphone only.")]
    SystemAudioUnavailable,

    #[error("export error: {0}")]
    Export(String),

    #[error("canceled")]
    Canceled,
}

/// Convenient result alias for `ow-meeting`.
pub type MeetingResult<T> = Result<T, MeetingError>;
