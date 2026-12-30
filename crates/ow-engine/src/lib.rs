//! Speech inference runtime layer (`NeMo-Speech.cpp`, `transcribe.cpp`, ONNX, cloud & remote backends).
//!
//! # Critical Runtime Invariants
//! 1. **Dynamic loading only:** Speech runtimes are never statically linked. They are discovered and
//!    loaded dynamically by path at runtime via `libloading` so users can switch CPU/CUDA/Vulkan
//!    builds without reinstalling.
//! 2. **Never unload `NeMo-Speech.cpp`:** A loaded `NeMo-Speech.cpp` dynamic library is kept alive
//!    for the lifetime of the process (never passed to `FreeLibrary` / `dlclose`), avoiding the
//!    access-violation crash observed in `NeMo-Speech.cpp` 0.1.0 on Windows.
//! 3. **Serialized speech worker thread:** All recognizer FFI calls (`create`, `recognize_f32`,
//!    `destroy`, `last_error`) are executed exclusively and serially on a dedicated `"ow-speech"`
//!    worker thread.

pub mod backend;
pub mod batch;
pub mod cloud;
pub mod custom_speech;
pub mod incremental;
pub mod model_files;
pub mod native_preview;
pub mod native_worker;
pub mod onnx;
pub mod runtime;
pub mod scheduler;
pub mod streaming;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Standard mono PCM sample rate expected by local speech backends (16 kHz).
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Maximum peak amplitude considered digital silence (not sent to inference).
/// Matches `fv::speech::kSilencePeak` (`0.00025f`).
pub const SILENCE_PEAK: f32 = 0.00025;

/// Maximum words grouped into a single segment before splitting without terminal punctuation.
pub const SEGMENT_MAX_WORDS: usize = 24;

/// High-level speech engine family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    ParakeetTdt,
    /// Parakeet Unified, Qwen, Cohere, Whisper and Moonshine models.
    #[serde(alias = "parakeet_unified")]
    TranscribeCpp,
    Nemotron,
    Cloud,
    Remote,
}

/// User-configured or requested execution device preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DevicePreference {
    #[default]
    Auto,
    Cpu,
    Cuda,
    Vulkan,
    Metal,
}

impl DevicePreference {
    /// Returns `true` when the user explicitly requested a GPU backend (not `Auto` or `Cpu`).
    #[must_use]
    pub const fn is_explicit_gpu(self) -> bool {
        matches!(self, Self::Cuda | Self::Vulkan | Self::Metal)
    }

    /// Canonical lowercase label matching settings serialization.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::Cuda => "cuda",
            Self::Vulkan => "vulkan",
            Self::Metal => "metal",
        }
    }
}

/// Resolved execution device actively running a loaded speech model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveDevice {
    Cpu,
    Cuda { index: i32 },
    Vulkan { index: i32 },
    Metal,
}

impl ActiveDevice {
    /// Short human-readable device name used in readiness strings (e.g. `"cpu"`, `"cuda"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Cuda { .. } => "cuda",
            Self::Vulkan { .. } => "vulkan",
            Self::Metal => "metal",
        }
    }

    /// Returns `true` if this device executes on a GPU.
    #[must_use]
    pub const fn is_gpu(self) -> bool {
        !matches!(self, Self::Cpu)
    }

    /// Converts to the `NeMo-Speech.cpp` integer GPU index (`-1` for CPU).
    #[must_use]
    pub const fn nemo_gpu_index(self) -> i32 {
        match self {
            Self::Cpu => runtime::NEMO_CPU_DEVICE,
            Self::Cuda { index } | Self::Vulkan { index } => index,
            Self::Metal => 0,
        }
    }
}

/// A single word with start and end timestamps in seconds from audio start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WordTimestamp {
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
}

/// A sentence-like segment of recognized text with start and end timestamps in seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSegment {
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
}

/// Structured speech recognition output.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    pub text: String,
    pub words: Vec<WordTimestamp>,
    pub segments: Vec<TranscriptSegment>,
    /// Seconds of audio processed to produce this transcript.
    pub audio_processed_s: f64,
}

/// Errors produced by `ow-engine`.
#[derive(Debug, Error, Serialize, Deserialize)]
pub enum EngineError {
    #[error("{0}")]
    RuntimeMissing(String),

    #[error("{0}")]
    ModelMissing(String),

    #[error("failed to load speech runtime library {path}: {reason}")]
    LibraryLoad { path: PathBuf, reason: String },

    #[error("The speech runtime at {path} is missing {symbol}.")]
    MissingSymbol { path: PathBuf, symbol: String },

    #[error("{0}")]
    NotLoaded(String),

    #[error("Transcription canceled")]
    Canceled,

    #[error("{0}")]
    Busy(String),

    /// The paired host explicitly refused this speech request before decoding.
    #[error("{0}")]
    RemoteReloading(String),

    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    Inference(String),

    #[error("{message}")]
    CloudApi {
        status: Option<u16>,
        code: Option<String>,
        message: String,
    },

    #[error("Speech worker thread has stopped.")]
    WorkerDisconnected,

    #[error("I/O error: {0}")]
    #[serde(skip)]
    Io(#[from] std::io::Error),
}

/// Cooperative cancellation source that produces cloneable [`CancellationToken`]s.
#[derive(Debug, Clone, Default)]
pub struct CancellationSource {
    flag: Arc<AtomicBool>,
}

impl CancellationSource {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn token(&self) -> CancellationToken {
        CancellationToken {
            flag: Arc::clone(&self.flag),
            parent: None,
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn is_canceled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

/// Read-only cooperative cancellation handle checked between inference steps.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    flag: Arc<AtomicBool>,
    parent: Option<Arc<CancellationToken>>,
}

impl CancellationToken {
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Creates a child token that observes cancellation from either `self` or `source`.
    #[must_use]
    pub fn linked(&self, source: &CancellationSource) -> Self {
        Self {
            flag: Arc::clone(&source.flag),
            parent: Some(Arc::new(self.clone())),
        }
    }

    #[must_use]
    pub fn is_canceled(&self) -> bool {
        if self.flag.load(Ordering::Acquire) {
            return true;
        }
        self.parent.as_deref().is_some_and(Self::is_canceled)
    }

    pub fn check(&self) -> Result<(), EngineError> {
        if self.is_canceled() {
            Err(EngineError::Canceled)
        } else {
            Ok(())
        }
    }
}

/// Returns `true` when `samples` is non-empty, contains no `NaN`, and has peak amplitude
/// strictly above [`SILENCE_PEAK`].
#[must_use]
pub fn audible(samples: &[f32]) -> bool {
    if samples.is_empty() {
        return false;
    }
    let mut peak = 0.0_f32;
    for &sample in samples {
        if sample.is_nan() {
            return false;
        }
        peak = peak.max(sample.abs());
    }
    peak > SILENCE_PEAK
}

/// Returns `true` for every character matched by Python's `str.isspace()` (Unicode `White_Space`
/// plus ASCII information separators `U+001C..=U+001F`).
#[must_use]
pub(crate) fn is_py_whitespace(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{001C}'..='\u{001F}')
}

/// Trims leading and trailing Python-compatible whitespace (`str.strip()`).
#[must_use]
pub(crate) fn trim_py(s: &str) -> &str {
    s.trim_matches(is_py_whitespace)
}

/// Trims trailing Python-compatible whitespace (`str.rstrip()`).
#[must_use]
pub(crate) fn trim_end_py(s: &str) -> &str {
    s.trim_end_matches(is_py_whitespace)
}

/// Joins chunk transcripts by trimming Python-compatible whitespace, dropping blanks, and
/// separating with `" "`.
#[must_use]
pub fn join_texts(parts: &[String]) -> String {
    let mut joined = String::new();
    for part in parts {
        let trimmed = trim_py(part);
        if trimmed.is_empty() {
            continue;
        }
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(trimmed);
    }
    joined
}

/// Groups word timings into sentence-like segments (splitting at `.`, `?`, `!` after Python
/// `rstrip()`, or after [`SEGMENT_MAX_WORDS`] words). When `words` is empty, a non-blank `text`
/// becomes one trimmed segment spanning `0.0..duration_s`.
#[must_use]
pub fn segments_from_words(
    text: &str,
    words: &[WordTimestamp],
    duration_s: f64,
) -> Vec<TranscriptSegment> {
    if words.is_empty() {
        let trimmed = trim_py(text);
        if trimmed.is_empty() {
            return Vec::new();
        }
        return vec![TranscriptSegment {
            text: trimmed.to_owned(),
            start_s: 0.0,
            end_s: duration_s,
        }];
    }

    let mut segments = Vec::new();
    let mut first = 0usize;
    for (idx, word) in words.iter().enumerate() {
        let count = idx - first + 1;
        let ends_sentence = trim_end_py(&word.text)
            .chars()
            .next_back()
            .is_some_and(|ch| matches!(ch, '.' | '?' | '!'));
        if ends_sentence || count >= SEGMENT_MAX_WORDS {
            segments.push(make_segment(&words[first..=idx]));
            first = idx + 1;
        }
    }
    if first < words.len() {
        segments.push(make_segment(&words[first..]));
    }
    segments
}

fn make_segment(words: &[WordTimestamp]) -> TranscriptSegment {
    let mut text = String::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    let start_s = words.first().map_or(0.0, |w| w.start_s);
    let end_s = words.last().map_or(0.0, |w| w.end_s);
    TranscriptSegment {
        text,
        start_s,
        end_s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audible_rejects_empty_silence_and_nan() {
        assert!(!audible(&[]));
        assert!(!audible(&[0.0, 0.00025, -0.00025]));
        assert!(!audible(&[0.5, f32::NAN, 0.5]));
        assert!(audible(&[0.0, 0.00026]));
        assert!(audible(&[-0.01]));
    }

    #[test]
    fn join_texts_trims_and_skips_blanks() {
        let parts = vec![
            "  hello ".to_owned(),
            "   ".to_owned(),
            "\tworld!\n".to_owned(),
        ];
        assert_eq!(join_texts(&parts), "hello world!");
    }

    #[test]
    fn segments_from_words_splits_on_punctuation_and_max_words() {
        let words = vec![
            WordTimestamp {
                text: "Hello".into(),
                start_s: 0.0,
                end_s: 0.4,
            },
            WordTimestamp {
                text: "world.".into(),
                start_s: 0.4,
                end_s: 0.8,
            },
            WordTimestamp {
                text: "Next".into(),
                start_s: 1.0,
                end_s: 1.3,
            },
        ];
        let segs = segments_from_words("Hello world. Next", &words, 2.0);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].text, "Hello world.");
        assert_eq!(segs[0].start_s, 0.0);
        assert_eq!(segs[0].end_s, 0.8);
        assert_eq!(segs[1].text, "Next");
        assert_eq!(segs[1].start_s, 1.0);
        assert_eq!(segs[1].end_s, 1.3);
    }

    #[test]
    fn segments_from_words_falls_back_when_no_word_timings() {
        let segs = segments_from_words("Plain text", &[], 3.5);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].text, "Plain text");
        assert_eq!(segs[0].end_s, 3.5);

        assert!(segments_from_words("   ", &[], 3.5).is_empty());
    }
}
