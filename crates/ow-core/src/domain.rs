//! Core domain models shared across storage, audio, AI, meeting, walkthrough, remote, and UI crates.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{CoreError, CoreResult};
use crate::state::MeetingState;

/// Personal dictionary limits matching OpenWhisper's `dictionary.py`.
pub const MAX_DICTIONARY_TERMS: usize = 500;
pub const MAX_DICTIONARY_TERM_CHARS: usize = 64;
pub const MAX_DICTIONARY_HEARD_VARIANTS: usize = 5;

/// Snippet limits matching OpenWhisper's `snippets.py`.
pub const MAX_SNIPPETS: usize = 200;
pub const MIN_SNIPPET_TRIGGER_CHARS: usize = 2;
pub const MAX_SNIPPET_TRIGGER_CHARS: usize = 60;
pub const MAX_SNIPPET_TEXT_CHARS: usize = 10_000;

/// Learned cleanup rules limit matching `config.MAX_TRANSCRIPT_CLEANUP_RULES`.
pub const MAX_CLEANUP_RULES: usize = 50;

/// Average typist speed (WPM) used as baseline for dictation time-saved calculations.
pub const TYPING_BASELINE_WPM: f64 = 40.0;

/// Word count milestones shown in the Stats view.
pub const WORD_MILESTONES: &[u64] = &[
    1_000, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000,
];

// ---------------------------------------------------------------------------
// Job Identifiers & Execution Lanes
// ---------------------------------------------------------------------------

/// Unique identifier for a dictation, upload, walkthrough, or rewrite job.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(pub String);

impl JobId {
    /// Wrap a string as a `JobId`.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Borrow the underlying string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns `true` when the identifier is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for JobId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for JobId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Execution lane classifying a unit of work across OpenWhisper runtimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobLane {
    #[default]
    Dictation,
    Upload,
    Meeting,
    Walkthrough,
    Command,
    Transform,
    Action,
    RuleDictation,
}

// ---------------------------------------------------------------------------
// Transcription History
// ---------------------------------------------------------------------------

/// Kind of entry persisted in `transcription_history`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    #[default]
    Dictation,
    File,
    Command,
    Transform,
    Action,
    Walkthrough,
    FailedRecording,
}

/// A saved transcription record mirroring OpenWhisper's `TranscriptionHistory`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptionRecord {
    pub id: String,
    pub text: String,
    pub raw_text: Option<String>,
    pub cleaned_text: Option<String>,
    pub timestamp: String,
    pub model: String,
    pub audio_file: Option<String>,
    pub transcription_time: Option<f64>,
    pub audio_duration: Option<f64>,
    pub file_size: Option<u64>,
    pub cleanup_provider: Option<String>,
    pub cleanup_model: Option<String>,
    pub cleanup_level: Option<String>,
    pub source_name: Option<String>,
    pub title: Option<String>,
    pub entry_kind: Option<EntryKind>,
    pub language: Option<String>,
    pub app_id: Option<String>,
    pub app_name: Option<String>,
    pub app_category: Option<String>,
    pub ref_prefix: Option<String>,
    pub record_number: Option<u64>,
    pub origin_device_id: Option<String>,
    pub origin_device_name: Option<String>,
}

impl TranscriptionRecord {
    /// Human-friendly local reference (e.g. `R-001`, `U-001`, `W-001`), or empty for remote copies.
    #[must_use]
    pub fn formatted_ref(&self) -> String {
        if self.origin_device_id.is_some() {
            return String::new();
        }
        match (&self.ref_prefix, self.record_number) {
            (Some(prefix), Some(num)) if !prefix.is_empty() => format!("{prefix}-{num:03}"),
            _ => String::new(),
        }
    }

    /// Short preview text (up to 100 chars, matching `TranscriptionHistory.preview_text`).
    #[must_use]
    pub fn preview_text(&self) -> String {
        let trimmed = self.text.trim();
        if trimmed.is_empty() {
            return "Empty transcript".to_owned();
        }
        if trimmed.chars().count() <= 100 {
            return trimmed.to_owned();
        }
        let truncated: String = trimmed.chars().take(100).collect();
        match truncated.rsplit_once(' ') {
            Some((head, _)) if !head.is_empty() => format!("{head}..."),
            _ => format!("{truncated}..."),
        }
    }
}

// ---------------------------------------------------------------------------
// Meetings
// ---------------------------------------------------------------------------

/// Summary record of a Meeting Mode session mirroring `MeetingSession`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeetingRecord {
    pub id: String,
    pub meeting_number: Option<u64>,
    pub title: String,
    pub status: MeetingState,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub paused_total_s: f64,
    pub cloud_enabled: bool,
    pub asr_model: Option<String>,
    pub agent_provider: Option<String>,
    pub agent_model: Option<String>,
    pub spool_dir: String,
    pub state_seq: u64,
    pub origin_device_id: Option<String>,
    pub origin_device_name: Option<String>,
}

impl MeetingRecord {
    /// Human-friendly local meeting reference (e.g. `M-001`), or empty for remote copies.
    #[must_use]
    pub fn formatted_ref(&self) -> String {
        if self.origin_device_id.is_some() {
            return String::new();
        }
        match self.meeting_number {
            Some(num) => format!("M-{num:03}"),
            None => String::new(),
        }
    }
}

/// Origin of a speaker attribution label on a meeting transcript segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakerSource {
    #[default]
    Channel,
    Diarizer,
    Human,
}

/// A timestamped transcript segment in a meeting mirroring `MeetingSegment`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeetingSegment {
    pub id: String,
    pub meeting_id: String,
    pub chunk_id: Option<i64>,
    pub channel: String,
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
    pub speaker_participant_id: Option<String>,
    pub speaker_name: Option<String>,
    pub speaker_source: SpeakerSource,
    pub speaker_pinned: bool,
    pub created_at: String,
}

/// Lifecycle status of a meeting dashboard insight item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingInsightStatus {
    #[default]
    Proposed,
    Edited,
    Confirmed,
    Removed,
}

/// A structured meeting dashboard card item (summary, decision, action item, risk, etc.).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeetingInsight {
    pub id: String,
    pub meeting_id: String,
    pub card: String,
    pub text: String,
    pub status: MeetingInsightStatus,
    pub author_type: String,
    pub author_id: Option<String>,
    pub pinned: bool,
    pub revision: u32,
    pub evidence_segment_ids: Vec<String>,
    pub data: Option<Value>,
    pub created_at: String,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// Walkthroughs
// ---------------------------------------------------------------------------

/// One captured screenshot frame within a walkthrough session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WalkthroughShot {
    pub id: String,
    pub index: u32,
    pub timestamp_s: f64,
    pub image_file: String,
    pub caption: String,
    pub markup: Option<Value>,
}

/// A recorded screen walkthrough session with screenshots, transcript, and optional write-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WalkthroughSession {
    pub id: String,
    pub walkthrough_number: Option<u64>,
    pub title: String,
    pub folder_name: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub duration_s: f64,
    pub auto_mode: bool,
    pub shots: Vec<WalkthroughShot>,
    pub transcript: String,
    pub writeup_markdown: Option<String>,
    pub written_up: bool,
}

impl WalkthroughSession {
    /// Human-friendly local reference (e.g. `W-001`).
    #[must_use]
    pub fn formatted_ref(&self) -> String {
        match self.walkthrough_number {
            Some(num) => format!("W-{num:03}"),
            None => String::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Personalization: Dictionary, Snippets, App Styles, Cleanup Rules
// ---------------------------------------------------------------------------

/// A personal dictionary entry matching OpenWhisper's `DictionaryTerm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictionaryEntry {
    pub id: String,
    pub term: String,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub heard: Vec<String>,
    #[serde(default)]
    pub learned: bool,
    #[serde(default)]
    pub new: bool,
    #[serde(default)]
    pub protected: bool,
}

impl DictionaryEntry {
    /// Validate term length and heard-variant limits.
    pub fn validate(&self) -> CoreResult<()> {
        let term = self.term.trim();
        if term.is_empty() {
            return Err(CoreError::validation("term", "Type a word or name first."));
        }
        if term.chars().count() > MAX_DICTIONARY_TERM_CHARS {
            return Err(CoreError::validation(
                "term",
                format!("Keep words under {MAX_DICTIONARY_TERM_CHARS} characters."),
            ));
        }
        if self.heard.len() > MAX_DICTIONARY_HEARD_VARIANTS {
            return Err(CoreError::validation(
                "heard",
                format!(
                    "Up to {MAX_DICTIONARY_HEARD_VARIANTS} \"sounds like\" spellings per word."
                ),
            ));
        }
        for variant in &self.heard {
            if variant.trim().chars().count() > MAX_DICTIONARY_TERM_CHARS {
                return Err(CoreError::validation(
                    "heard",
                    format!(
                        "Keep each \"sounds like\" under {MAX_DICTIONARY_TERM_CHARS} characters."
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// A spoken-trigger text expansion snippet matching OpenWhisper's `Snippet`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SnippetEntry {
    pub id: String,
    pub trigger: String,
    pub text: String,
    #[serde(default)]
    pub formatted: bool,
}

impl SnippetEntry {
    /// Validate trigger and expansion text constraints.
    pub fn validate(&self) -> CoreResult<()> {
        let trigger = self.trigger.trim();
        if trigger.is_empty() {
            return Err(CoreError::validation(
                "trigger",
                "Add a trigger phrase to say.",
            ));
        }
        let trigger_len = trigger.chars().count();
        if !(MIN_SNIPPET_TRIGGER_CHARS..=MAX_SNIPPET_TRIGGER_CHARS).contains(&trigger_len) {
            return Err(CoreError::validation(
                "trigger",
                format!(
                    "Use {MIN_SNIPPET_TRIGGER_CHARS} to {MAX_SNIPPET_TRIGGER_CHARS} characters for the trigger."
                ),
            ));
        }
        if self.text.trim().is_empty() {
            return Err(CoreError::validation("text", "Add the text to insert."));
        }
        if self.text.chars().count() > MAX_SNIPPET_TEXT_CHARS {
            return Err(CoreError::validation(
                "text",
                format!("Keep the text to {MAX_SNIPPET_TEXT_CHARS} characters or fewer."),
            ));
        }
        Ok(())
    }
}

/// App category used by writing styles (`app_styles.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppCategory {
    Email,
    Work,
    Personal,
    #[default]
    Other,
}

/// Writing tone applied during AI cleanup (`app_styles.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WritingTone {
    #[default]
    Formal,
    Casual,
    VeryCasual,
}

/// Target editor surface type (`app_styles.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppSurface {
    #[default]
    Text,
    Code,
    Terminal,
}

/// Per-application writing style override or resolved rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStyleRule {
    pub match_pattern: String,
    pub category: AppCategory,
    pub tone: WritingTone,
    #[serde(default)]
    pub surface: AppSurface,
}

/// A user-taught imperative rule appended to the AI cleanup prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupRule {
    pub id: String,
    pub instruction: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Dictation Statistics
// ---------------------------------------------------------------------------

/// Per-feature usage counts over a statistics period (`dictation_stats.py::FeatureStats`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FeatureStatsSummary {
    pub key: String,
    pub count: u64,
    pub seconds: f64,
    pub words: u64,
    pub shots: u64,
    pub top: Vec<(String, u64)>,
    pub trend: Vec<u64>,
}

/// Aggregated statistics for one time window (`week`, `month`, or `all`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PeriodStatsSummary {
    pub key: String,
    pub days: Option<u32>,
    pub words: u64,
    pub previous_words: Option<u64>,
    pub dictations: u64,
    pub rewrites: u64,
    pub average_wpm: f64,
    pub words_cleaned_up: u64,
    pub top_apps: Vec<(String, u64)>,
    pub bars: Vec<(String, u64)>,
    pub categories: Vec<(String, u64)>,
    pub cleanup_levels: Vec<(String, u64)>,
    pub languages: Vec<(String, u64)>,
    pub features: Vec<FeatureStatsSummary>,
}

impl PeriodStatsSummary {
    /// Minutes saved relative to typing at `TYPING_BASELINE_WPM` (0 when pace <= baseline).
    #[must_use]
    pub fn minutes_saved(&self) -> f64 {
        if self.average_wpm <= TYPING_BASELINE_WPM {
            return 0.0;
        }
        let words = self.words as f64;
        words / TYPING_BASELINE_WPM - words / self.average_wpm
    }
}

/// Top-level dictation statistics summary mirroring `dictation_stats.py::StatsSummary`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DictationStatsSummary {
    pub words_all_time: u64,
    pub entries: u64,
    pub day_streak: u32,
    pub longest_streak: u32,
    pub dictated_today: bool,
    pub first_day: Option<String>,
    pub activity: Vec<(String, u64)>,
    pub periods: Vec<PeriodStatsSummary>,
}

impl DictationStatsSummary {
    /// Smallest milestone strictly above `words_all_time`.
    #[must_use]
    pub fn next_milestone(&self) -> u64 {
        next_word_milestone(self.words_all_time)
    }
}

/// Compute the smallest word-count milestone strictly above `words`.
#[must_use]
pub fn next_word_milestone(words: u64) -> u64 {
    for &milestone in WORD_MILESTONES {
        if milestone > words {
            return milestone;
        }
    }
    (words / 1_000_000 + 1) * 1_000_000
}

// ---------------------------------------------------------------------------
// Hotkeys, Audio Devices, Remote Hosts, Annotations
// ---------------------------------------------------------------------------

/// Named global hotkey actions supported by OpenWhisper.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAction {
    RecordToggle,
    Cancel,
    EnableDisable,
    MinimizeTray,
    MeetingToggle,
    CommandMode,
    ScratchpadToggle,
    CycleLanguage,
    PasteLastOriginal,
    RouteRecord,
    Walkthrough,
    Screenshot,
    PasteWalkthrough,
    Custom(String),
}

/// A bound global shortcut for an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyBinding {
    pub action: HotkeyAction,
    pub accelerator: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Audio input or loopback device metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub host_api: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub is_default: bool,
    pub is_loopback: bool,
}

/// Paired Remote Engine host metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHostInfo {
    pub device_id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub fingerprint: String,
    pub tailscale: bool,
    pub connected: bool,
    pub model_label: Option<String>,
    pub engine_family: Option<String>,
    pub languages: Vec<String>,
}

/// Agent or user annotation attached to a transcription, meeting, or walkthrough.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RecordAnnotation {
    pub record_kind: String,
    pub record_id: String,
    pub summary: Option<String>,
    pub notes: Option<String>,
    pub tags: Vec<String>,
    pub author: Option<String>,
    pub updated_at: String,
}
