//! What a host tells its statistics about the work it does for paired computers.

use serde_json::Value;

/// One piece of work done for a paired computer. It never holds the words themselves.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostWork {
    /// `transcribe`, `text_cleanup`, `fast_judge`, `walkthrough`, `meeting_ai`, `meeting`,
    /// `agent_ask` or `record_stored`.
    pub kind: &'static str,
    pub device_id: String,
    pub device_name: String,
    pub words: u64,
    pub audio_seconds: f64,
    pub host_seconds: f64,
    pub engine_label: String,
    pub language: String,
    pub success: bool,
}

/// Keeps the host's statistics. Implemented by the app over its database.
pub trait HostStatsSink: Send + Sync {
    fn record(&self, work: HostWork);

    /// The summary a paired computer may see, or why it can't be read.
    fn snapshot(&self, device_id: &str) -> Result<Value, String>;
}

/// Words in a text, counted the way History counts them.
#[must_use]
pub fn count_words(text: &str) -> u64 {
    u64::try_from(ow_core::words::count_words(text)).unwrap_or(0)
}
