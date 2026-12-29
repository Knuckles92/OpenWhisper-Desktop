//! Walkthrough recording session state machine, storyboard editing, Auto Mode
//! click/delay state machine, crash recovery, and injectable port traits with fakes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset, Local};
use ow_core::{
    WalkthroughCopyFormat, WalkthroughSession as CoreWalkthroughSession,
    WalkthroughShot as CoreWalkthroughShot,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Result, WalkthroughError};
use crate::sections::{
    Stretch, TranscriptSegment, check_wav_complete, clip_stretches, piece_for_time, split_recording,
};
use crate::snap::{MonitorInfo, Point, Rect, RgbaImage, WindowInfo};
use crate::storage::{
    AUDIO_NAME, DRAFT_NAME, FIXED_WALKTHROUGH_FILES, MANIFEST_NAME, atomic_json, is_symlink,
    is_valid_resumed_audio_name, is_valid_shot_name, local_file, new_capture_folder_naive,
    parse_timestamp, read_json_value, replace_file,
};

/// Standard agent duty text included in walkthrough copy/send prompts.
pub const AGENT_DUTY: &str = "Use the words and screenshots together to understand the intended result. \
Implement the requested work rather than only summarizing the document. Ask for clarification \
if a required detail is missing; otherwise proceed, verify the result, and report \
what you changed and anything still unresolved.";

/// Default Auto Mode click settle delay in milliseconds (350 ms).
pub const DEFAULT_AUTO_CLICK_SETTLE_MS: u64 = 350;
/// Default Auto Mode minimum cooldown between captures in milliseconds.
pub const DEFAULT_AUTO_MIN_INTERVAL_MS: u64 = 250;

// ---------------------------------------------------------------------------
// Recording Session Lifecycle State Machine
// ---------------------------------------------------------------------------

/// High-level lifecycle state of a walkthrough recording session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalkthroughSessionState {
    #[default]
    Idle,
    Recording,
    Paused,
    Finalizing,
    Ready,
}

impl WalkthroughSessionState {
    /// Human-readable lowercase name for diagnostics and error messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Recording => "recording",
            Self::Paused => "paused",
            Self::Finalizing => "finalizing",
            Self::Ready => "ready",
        }
    }

    /// True while screenshots and held notes may still be captured (`Recording` or `Paused`).
    #[must_use]
    pub const fn accepts_captures(self) -> bool {
        matches!(self, Self::Recording | Self::Paused)
    }
}

// ---------------------------------------------------------------------------
// Shots, Notes, Storyboard & Results
// ---------------------------------------------------------------------------

/// One kept screenshot in a walkthrough session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shot {
    /// 1-based sequence number.
    pub number: u32,
    /// Path to `shot-N.png` inside the walkthrough folder.
    pub path: PathBuf,
    /// Seconds into the recording when this screenshot was kept.
    pub kept_at_s: f64,
}

/// Words spoken while holding "Hold for note" — sent to the AI write-up only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    /// Board section index (0-based; `shots.len()` for notes after the last screenshot).
    pub section: usize,
}

/// Ordered screenshot board and recording cut plan for a stopped walkthrough.
#[derive(Debug, Clone, PartialEq)]
pub struct Storyboard {
    /// Surviving screenshots in board order, renumbered `1..=N`.
    pub shots: Vec<Shot>,
    /// Cut timestamps in seconds, strictly in chronological order.
    pub cuts_s: Vec<f64>,
    /// For each board section (`shots.len() + 1` sections), the recording piece indices it reads.
    pub sections: Vec<Vec<usize>>,
    /// Held-note stretches `(start_s, end_s)` excised from section clips (`end_s` may be `INFINITY`).
    pub notes_s: Vec<Stretch>,
}

impl Storyboard {
    /// The decoder returns pieces in time order. A section may contain several
    /// disjoint pieces after removing a screenshot that was moved earlier.
    #[must_use]
    pub fn arrange(
        &self,
        decoded: crate::sections::AlignedTranscript,
    ) -> crate::sections::AlignedTranscript {
        let mut owner = vec![0; self.cuts_s.len() + 1];
        let mut section_texts = Vec::with_capacity(self.sections.len());
        for (place, pieces) in self.sections.iter().enumerate() {
            let mut words = Vec::new();
            for &piece in pieces {
                if let Some(index) = owner.get_mut(piece) {
                    *index = place;
                }
                if let Some(text) = decoded
                    .section_texts
                    .get(piece)
                    .filter(|s| !s.trim().is_empty())
                {
                    words.push(text.as_str());
                }
            }
            section_texts.push(words.join(" "));
        }
        let notes = decoded
            .notes
            .into_iter()
            .filter_map(|(i, text)| owner.get(i).map(|&place| (place, text)))
            .collect();
        crate::sections::AlignedTranscript {
            section_texts,
            notes,
        }
    }

    /// Return the board section index that reads recording timestamp `at_s`.
    #[must_use]
    pub fn section_at(&self, at_s: f64) -> Option<usize> {
        let piece = piece_for_time(&self.cuts_s, at_s);
        self.sections
            .iter()
            .position(|pieces| pieces.contains(&piece))
    }
}

#[derive(Debug, Clone)]
struct BoardSection {
    pieces: Vec<usize>,
    shot: Option<usize>,
}

fn build_storyboard(board: &[BoardSection], shots: &[Shot], notes_s: Vec<Stretch>) -> Storyboard {
    // Pieces that remain contiguous within one section need no cut between them.
    let mut joined = HashSet::new();
    for section in board {
        for pair in section.pieces.windows(2) {
            if pair[1] == pair[0] + 1 {
                joined.insert(pair[0]);
            }
        }
    }
    let cuts: Vec<usize> = (0..shots.len())
        .filter(|index| !joined.contains(index))
        .collect();

    let piece_of = |clip: usize| -> usize { cuts.partition_point(|&c| c < clip) };

    let mut sections = Vec::with_capacity(board.len());
    for section in board {
        let mut pieces = Vec::new();
        for &clip in &section.pieces {
            let p = piece_of(clip);
            if pieces.last().copied() != Some(p) {
                pieces.push(p);
            }
        }
        sections.push(pieces);
    }

    let mut on_board_shots = Vec::new();
    for section in board {
        if let Some(shot_idx) = section.shot {
            let shot = &shots[shot_idx];
            on_board_shots.push(Shot {
                number: (on_board_shots.len() + 1) as u32,
                path: shot.path.clone(),
                kept_at_s: shot.kept_at_s,
            });
        }
    }

    let cuts_s = cuts.into_iter().map(|i| shots[i].kept_at_s).collect();

    Storyboard {
        shots: on_board_shots,
        cuts_s,
        sections,
        notes_s,
    }
}

fn remove_board_place(board: &mut Vec<BoardSection>, place: usize) {
    let removed = board.remove(place);
    if let Some(next) = board.get_mut(place) {
        let mut combined = removed.pieces;
        combined.extend(next.pieces.iter().copied());
        next.pieces = combined;
    }
}

/// Completed walkthrough artifact bundle delivered to the UI, clipboard, and library.
#[derive(Debug, Clone, PartialEq)]
pub struct WalkthroughResult {
    pub folder: PathBuf,
    pub pdf: PathBuf,
    pub markdown: PathBuf,
    /// Markdown with absolute image paths (for terminal agents / clipboard).
    pub clipboard_text: String,
    /// Spoken text with `[Screenshot N]` markers for History.
    pub history_text: String,
    /// Raw text before cleanup, or `None` when unchanged.
    pub history_raw: Option<String>,
    pub shots: usize,
    pub duration_s: f64,
    pub first_shot: Option<PathBuf>,
    pub written_up: bool,
    pub write_up_error: String,
    pub lost_shots: usize,
    pub number: Option<u64>,
}

impl WalkthroughResult {
    /// Short reference code (`"W-001"`), or empty string if unnumbered.
    #[must_use]
    pub fn formatted_ref(&self) -> String {
        match self.number {
            Some(n) if n >= 1 => format!("W-{n:03}"),
            _ => String::new(),
        }
    }

    /// User-facing document label (`"Write-up"` or `"Walkthrough"`).
    #[must_use]
    pub const fn display_name(&self) -> &'static str {
        if self.written_up {
            "Write-up"
        } else {
            "Walkthrough"
        }
    }

    /// Word `.docx` path beside `self.pdf`.
    #[must_use]
    pub fn docx_path(&self) -> PathBuf {
        self.pdf.with_extension("docx")
    }

    /// Files and text to place on the clipboard for `copy_format`.
    #[must_use]
    pub fn clipboard(&self, copy_format: WalkthroughCopyFormat) -> (Vec<PathBuf>, String) {
        match copy_format {
            WalkthroughCopyFormat::AgentTask => {
                let resolved = dunce::canonicalize(&self.pdf).unwrap_or_else(|_| self.pdf.clone());
                let prompt = format!(
                    "Read the attached walkthrough PDF, including its screenshots, and carry out \
the tasks and changes I describe in it. {AGENT_DUTY}\n\n\
PDF file (if the attachment is unavailable): {}",
                    resolved.display()
                );
                (Vec::new(), prompt)
            }
            WalkthroughCopyFormat::Pdf => (vec![self.pdf.clone()], String::new()),
            WalkthroughCopyFormat::Word => (vec![self.docx_path()], String::new()),
            WalkthroughCopyFormat::Both => (vec![self.pdf.clone()], self.clipboard_text.clone()),
            WalkthroughCopyFormat::Agent => (Vec::new(), self.clipboard_text.clone()),
        }
    }

    /// Full text payload sent directly to a coding agent.
    #[must_use]
    pub fn agent_message(&self) -> String {
        let resolved = dunce::canonicalize(&self.pdf).unwrap_or_else(|_| self.pdf.clone());
        format!(
            "Carry out the tasks and changes I describe in this walkthrough: what I said, \
with a screenshot after each part. Open the screenshots at the paths given. \
{AGENT_DUTY}\n\n\
The same walkthrough as a PDF: {}\n\n\
{}",
            resolved.display(),
            self.clipboard_text
        )
    }
}

// ---------------------------------------------------------------------------
// Crash-Recovery Draft Schema
// ---------------------------------------------------------------------------

/// One screenshot record inside `draft.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftShot {
    pub shot: String,
    pub kept_at_s: f64,
}

/// Crash-recovery checkpoint persisted as `draft.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftMetadata {
    pub version: u32,
    pub started_at: String,
    pub journal_id: String,
    pub shots: Vec<DraftShot>,
    #[serde(default)]
    pub notes_s: Vec<[Option<f64>; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_removals: Vec<String>,
}

/// Determine the expected audio filename for a draft (`audio.wav` for v1, `audio-<journal>.wav` for v2).
pub fn draft_audio_name(draft: &DraftMetadata) -> Result<String> {
    if draft.version == 1 {
        return Ok(AUDIO_NAME.to_owned());
    }
    if draft.version == 2 && is_hex_journal_id(&draft.journal_id) {
        return Ok(format!("audio-{}.wav", draft.journal_id));
    }
    Err(WalkthroughError::invalid_input(
        "Unsupported or invalid walkthrough draft",
    ))
}

fn is_hex_journal_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// ---------------------------------------------------------------------------
// WalkthroughSession
// ---------------------------------------------------------------------------

/// Active walkthrough recording session managing state transitions, screenshots,
/// board edits, held notes, and crash-recovery checkpoints.
#[derive(Debug, Clone)]
pub struct WalkthroughSession {
    pub started_at: DateTime<FixedOffset>,
    captures_root: PathBuf,
    folder: Option<PathBuf>,
    state: WalkthroughSessionState,
    shots: Vec<Shot>,
    board: Option<Vec<BoardSection>>,
    notes: Vec<Stretch>,
    note_from: Option<f64>,
    journal_id: String,
    pub recovering: bool,
    pub audio_name: String,
    previous_draft: Option<DraftMetadata>,
    previous_count: usize,
    pub pending_removals: HashSet<String>,
    file_number: u32,
    lost_shots: usize,
    pub result: Option<WalkthroughResult>,
    pub document_error: String,
}

impl WalkthroughSession {
    /// Create a new walkthrough session in [`WalkthroughSessionState::Idle`] state.
    ///
    /// The capture folder under `captures_root` is created lazily on the first screenshot
    /// or crash-recovery checkpoint.
    #[must_use]
    pub fn new(captures_root: PathBuf, started_at: DateTime<FixedOffset>) -> Self {
        Self {
            started_at,
            captures_root,
            folder: None,
            state: WalkthroughSessionState::Idle,
            shots: Vec::new(),
            board: None,
            notes: Vec::new(),
            note_from: None,
            journal_id: String::new(),
            recovering: false,
            audio_name: AUDIO_NAME.to_owned(),
            previous_draft: None,
            previous_count: 0,
            pending_removals: HashSet::new(),
            file_number: 0,
            lost_shots: 0,
            result: None,
            document_error: String::new(),
        }
    }

    /// Convenience constructor starting immediately in [`WalkthroughSessionState::Recording`]
    /// using the current local time.
    #[must_use]
    pub fn start_now(captures_root: PathBuf) -> Self {
        let mut session = Self::new(captures_root, Local::now().fixed_offset());
        session.state = WalkthroughSessionState::Recording;
        session
    }

    /// Construct a session bound to an existing `folder` (used by recovery and tests).
    #[must_use]
    pub fn with_folder(folder: PathBuf, started_at: DateTime<FixedOffset>) -> Self {
        let captures_root = folder
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| folder.clone());
        let mut session = Self::new(captures_root, started_at);
        session.folder = Some(folder);
        session
    }

    /// Current session lifecycle state.
    #[must_use]
    pub const fn state(&self) -> WalkthroughSessionState {
        self.state
    }

    /// Transition `Idle` -> `Recording`.
    pub fn start(&mut self) -> Result<WalkthroughSessionState> {
        match self.state {
            WalkthroughSessionState::Idle => {
                self.state = WalkthroughSessionState::Recording;
                Ok(self.state)
            }
            other => Err(WalkthroughError::invalid_state(other.as_str(), "start")),
        }
    }

    /// Transition `Recording` -> `Paused`.
    pub fn pause(&mut self) -> Result<WalkthroughSessionState> {
        match self.state {
            WalkthroughSessionState::Recording => {
                self.state = WalkthroughSessionState::Paused;
                Ok(self.state)
            }
            other => Err(WalkthroughError::invalid_state(other.as_str(), "pause")),
        }
    }

    /// Transition `Paused` -> `Recording`.
    pub fn resume(&mut self) -> Result<WalkthroughSessionState> {
        match self.state {
            WalkthroughSessionState::Paused => {
                self.state = WalkthroughSessionState::Recording;
                Ok(self.state)
            }
            other => Err(WalkthroughError::invalid_state(other.as_str(), "resume")),
        }
    }

    /// Transition `Recording` | `Paused` -> `Finalizing`, closing screenshot intake and
    /// terminating any open held note at `f64::INFINITY`.
    pub fn begin_finalizing(&mut self) -> Result<WalkthroughSessionState> {
        match self.state {
            WalkthroughSessionState::Recording | WalkthroughSessionState::Paused => {
                self.finish_open_note();
                self.state = WalkthroughSessionState::Finalizing;
                Ok(self.state)
            }
            other => Err(WalkthroughError::invalid_state(
                other.as_str(),
                "begin_finalizing",
            )),
        }
    }

    /// Transition `Finalizing` -> `Ready`.
    pub fn mark_ready(&mut self, result: WalkthroughResult) -> Result<WalkthroughSessionState> {
        match self.state {
            WalkthroughSessionState::Finalizing => {
                self.result = Some(result);
                self.state = WalkthroughSessionState::Ready;
                Ok(self.state)
            }
            other => Err(WalkthroughError::invalid_state(
                other.as_str(),
                "mark_ready",
            )),
        }
    }

    /// True if the session still accepts screenshots and board edits (`Recording` or `Paused`).
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.state.accepts_captures()
    }

    /// Close screenshot intake (moves `Recording`/`Paused` to `Finalizing` and closes any held note).
    pub fn close(&mut self) {
        self.finish_open_note();
        if self.state.accepts_captures() {
            self.state = WalkthroughSessionState::Finalizing;
        }
    }

    fn finish_open_note(&mut self) {
        if let Some(start) = self.note_from.take() {
            self.notes.push((start, f64::INFINITY));
        }
    }

    /// Ensure the capture folder exists on disk and return its path.
    pub fn ensure_folder(&mut self) -> Result<PathBuf> {
        if let Some(ref folder) = self.folder {
            fs::create_dir_all(folder)?;
            return Ok(folder.clone());
        }
        let folder = new_capture_folder_naive(&self.captures_root, self.started_at.naive_local())
            .map_err(|e| WalkthroughError::screenshot_not_saved(e.to_string()))?;
        self.folder = Some(folder.clone());
        Ok(folder)
    }

    /// Return the already-created capture folder, if any.
    #[must_use]
    pub fn existing_folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    fn ensure_board(&mut self) -> &mut Vec<BoardSection> {
        if self.board.is_none() {
            let count = self.shots.len();
            let mut board: Vec<BoardSection> = (0..count)
                .map(|i| BoardSection {
                    pieces: vec![i],
                    shot: Some(i),
                })
                .collect();
            board.push(BoardSection {
                pieces: vec![count],
                shot: None,
            });
            self.board = Some(board);
        }
        self.board.as_mut().expect("board initialized")
    }

    fn board_snapshot(&self) -> Vec<BoardSection> {
        if let Some(ref board) = self.board {
            board.clone()
        } else {
            let count = self.shots.len();
            let mut board: Vec<BoardSection> = (0..count)
                .map(|i| BoardSection {
                    pieces: vec![i],
                    shot: Some(i),
                })
                .collect();
            board.push(BoardSection {
                pieces: vec![count],
                shot: None,
            });
            board
        }
    }

    /// Number of screenshots currently on the board (excluding removed/failed ones).
    #[must_use]
    pub fn shot_count(&self) -> usize {
        self.board_snapshot()
            .iter()
            .filter(|s| s.shot.is_some())
            .count()
    }

    /// Original capture numbers in the current visual order. These are stable
    /// across moves, unlike the one-based step numbers shown in the review.
    pub(crate) fn capture_numbers(&self) -> Vec<u32> {
        self.board_snapshot()
            .into_iter()
            .filter_map(|item| item.shot.map(|i| i as u32 + 1))
            .collect()
    }

    /// Count of screenshots whose PNG write failed.
    #[must_use]
    pub const fn lost_shots(&self) -> usize {
        self.lost_shots
    }

    /// Journal ID linked via [`Self::checkpoint_recording`].
    #[must_use]
    pub fn journal_id(&self) -> &str {
        &self.journal_id
    }

    /// Begin a "Hold for note" stretch at `at_s` seconds (clamped to >= 0).
    pub fn hold_note(&mut self, at_s: f64) {
        if self.is_open() && self.note_from.is_none() {
            self.note_from = Some(at_s.max(0.0));
            let _ = self.write_checkpoint(false);
        }
    }

    /// End a "Hold for note" stretch at `at_s` seconds; zero-length stretches are dropped.
    pub fn release_note(&mut self, at_s: f64) {
        if let Some(start) = self.note_from.take() {
            if at_s > start {
                self.notes.push((start, at_s));
            }
            let _ = self.write_checkpoint(false);
        }
    }

    /// Add a captured screenshot at `kept_at_s`, writing `shot-N.png` and updating `draft.json`.
    ///
    /// Returns `Ok(None)` once the session is no longer accepting captures.
    pub fn add_shot(&mut self, image: &RgbaImage, kept_at_s: f64) -> Result<Option<Shot>> {
        if !self.is_open() {
            return Ok(None);
        }
        self.add_png(&image.to_png_bytes()?, kept_at_s)
    }

    /// Store the same encoded frame sent to the desktop preview, then checkpoint it.
    pub fn add_png(&mut self, bytes: &[u8], kept_at_s: f64) -> Result<Option<Shot>> {
        if !self.is_open() {
            return Ok(None);
        }
        let folder = self.ensure_folder()?;
        let index = self.shots.len();
        let path = crate::storage::save_frame(&folder, self.file_number.saturating_add(1), bytes)
            .map_err(|err| {
            self.lost_shots += 1;
            WalkthroughError::screenshot_not_saved(err.to_string())
        })?;
        self.file_number = self.file_number.saturating_add(1);
        let shot = Shot {
            number: (index + 1) as u32,
            path,
            kept_at_s: kept_at_s.max(0.0),
        };

        self.shots.push(shot.clone());
        if let Some(ref mut board) = self.board {
            if let Some(last) = board.last_mut() {
                last.shot = Some(index);
            }
            board.push(BoardSection {
                pieces: vec![index + 1],
                shot: None,
            });
        }
        let _ = self.write_checkpoint(false);
        Ok(Some(shot))
    }

    /// Remove screenshot `number` (1-based as kept) from the board; its words join the next section.
    pub fn remove_shot(&mut self, number: u32) -> bool {
        if !self.is_open() || number == 0 {
            return false;
        }
        let target_idx = (number - 1) as usize;
        let place = self
            .ensure_board()
            .iter()
            .position(|s| s.shot == Some(target_idx));
        let Some(place) = place else {
            return false;
        };
        remove_board_place(self.ensure_board(), place);
        if let Some(shot) = self.shots.get(target_idx).cloned() {
            if (number as usize) <= self.previous_count {
                if let Some(name) = shot.path.file_name().and_then(|n| n.to_str()) {
                    self.pending_removals.insert(name.to_owned());
                }
            } else {
                let _ = fs::remove_file(&shot.path);
            }
        }
        let _ = self.write_checkpoint(false);
        true
    }

    /// Remove the newest screenshot still on the board (wherever it was moved); returns its number.
    pub fn undo_last(&mut self) -> Option<u32> {
        if !self.is_open() {
            return None;
        }
        let newest = self.board_snapshot().iter().filter_map(|s| s.shot).max()?;
        let number = (newest + 1) as u32;
        if self.remove_shot(number) {
            Some(number)
        } else {
            None
        }
    }

    /// Move screenshot `number` (and its words) by `step` sections (`-1` up, `+1` down).
    ///
    /// The trailing still-being-spoken section always stays last.
    pub fn move_shot(&mut self, number: u32, step: i32) -> bool {
        if !self.is_open() || number == 0 || step == 0 {
            return false;
        }
        let target_idx = (number - 1) as usize;
        let board = self.ensure_board();
        let Some(place) = board.iter().position(|s| s.shot == Some(target_idx)) else {
            return false;
        };
        let dest = place as isize + step as isize;
        let max_shot_slot = board.len().saturating_sub(1) as isize;
        if dest < 0 || dest >= max_shot_slot {
            return false;
        }
        let item = board.remove(place);
        board.insert(dest as usize, item);
        true
    }

    /// Prepare a recovered draft session for continuation recording while keeping pre-resume state for Cancel.
    pub(crate) fn prepare_continuation(&mut self, draft: DraftMetadata, duration_s: f64) {
        self.previous_draft = Some(draft);
        self.previous_count = self.shots.len();
        let mut max_file_num = 0u32;
        if let Some(ref folder) = self.folder
            && let Ok(entries) = fs::read_dir(folder)
        {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if is_valid_shot_name(&name_str)
                    && let Some(num_str) = name_str
                        .strip_prefix("shot-")
                        .and_then(|s| s.strip_suffix(".png"))
                    && let Ok(n) = num_str.parse::<u32>()
                {
                    max_file_num = max_file_num.max(n);
                }
            }
        }
        self.file_number = max_file_num;
        for shot in &mut self.shots {
            shot.kept_at_s = shot.kept_at_s.min(duration_s);
        }
        self.notes = self
            .notes
            .iter()
            .copied()
            .filter(|&(start, _)| start < duration_s)
            .map(|(start, end)| (start, end.min(duration_s)))
            .collect();
    }

    /// Canceling a continuation restores its parent rather than deleting it.
    pub fn is_continuation(&self) -> bool {
        self.previous_draft.is_some()
    }

    /// Only called after the public document has been safely published.
    pub fn complete_draft(&self, folder: &Path) -> Result<()> {
        if !folder.join(MANIFEST_NAME).is_file() {
            return Err(WalkthroughError::invalid_input(
                "Walkthrough has not been published",
            ));
        }
        for name in &self.pending_removals {
            if is_valid_shot_name(name) {
                let _ = fs::remove_file(folder.join(name));
            }
        }
        fs::remove_file(folder.join(DRAFT_NAME))?;
        consolidate_resumed_audio(folder, &self.audio_name)
    }

    /// Link this session to a crash-safe recording journal and write `draft.json`.
    pub fn checkpoint_recording(&mut self, journal_id: impl Into<String>) -> Result<()> {
        let id = journal_id.into();
        self.journal_id = id.clone();
        if self.previous_draft.is_some() {
            self.audio_name = format!("audio-{id}.wav");
        }
        self.ensure_folder()?;
        self.write_checkpoint(true)
    }

    /// Persist `draft.json` atomically inside the session folder.
    pub fn write_checkpoint(&self, required: bool) -> Result<()> {
        let Some(ref folder) = self.folder else {
            return Ok(());
        };
        let board = self.board_snapshot();
        let mut on_board: Vec<usize> = board.iter().filter_map(|s| s.shot).collect();
        on_board.sort_unstable();

        let shots: Vec<DraftShot> = on_board
            .into_iter()
            .filter_map(|i| self.shots.get(i))
            .map(|s| DraftShot {
                shot: s
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                kept_at_s: s.kept_at_s,
            })
            .collect();

        let mut notes_s: Vec<[Option<f64>; 2]> = self
            .notes
            .iter()
            .map(|&(start, end)| {
                [
                    Some(start),
                    if end.is_infinite() { None } else { Some(end) },
                ]
            })
            .collect();
        if let Some(start) = self.note_from {
            notes_s.push([Some(start), None]);
        }

        let mut pending: Vec<String> = self.pending_removals.iter().cloned().collect();
        pending.sort();

        let draft = DraftMetadata {
            version: if self.previous_draft.is_some() { 2 } else { 1 },
            started_at: self.started_at.to_rfc3339(),
            journal_id: self.journal_id.clone(),
            shots,
            notes_s,
            pending_removals: pending,
        };

        let result = atomic_json(&folder.join(DRAFT_NAME), &draft);
        if required { result } else { Ok(()) }
    }

    /// Preserve the recorded WAV beside the screenshots (`<folder>/<audio_name>`).
    pub fn preserve_audio(&mut self, source: &Path) -> Result<PathBuf> {
        let folder = self.ensure_folder()?;
        let destination = folder.join(&self.audio_name);
        let same_path = fs::canonicalize(source)
            .ok()
            .zip(fs::canonicalize(&destination).ok())
            .is_some_and(|(a, b)| a == b);
        if !same_path {
            let temp = folder.join(".audio.tmp");
            let copy_res = (|| -> std::io::Result<()> {
                fs::copy(source, &temp)?;
                replace_file(&temp, &destination)?;
                Ok(())
            })();
            let _ = fs::remove_file(&temp);
            copy_res?;
        }
        self.write_checkpoint(false)?;
        Ok(destination)
    }

    /// True if both `<audio_name>` and `draft.json` exist in the session folder.
    #[must_use]
    pub fn has_recovery_audio(&self) -> bool {
        let Some(ref folder) = self.folder else {
            return false;
        };
        folder.join(&self.audio_name).is_file() && folder.join(DRAFT_NAME).is_file()
    }

    /// Produce the finalized [`Storyboard`] reflecting current board edits and held notes.
    #[must_use]
    pub fn storyboard(&self) -> Storyboard {
        let board = self.board_snapshot();
        let mut notes = self.notes.clone();
        if let Some(start) = self.note_from {
            notes.push((start, f64::INFINITY));
        }
        build_storyboard(&board, &self.shots, notes)
    }

    /// Surviving screenshots in board order.
    #[must_use]
    pub fn saved_shots(&self) -> Vec<Shot> {
        self.storyboard().shots
    }

    /// Cancel and clean up files written by this session (deleting folder if now empty).
    pub fn discard(&mut self) -> Result<()> {
        self.close();
        let Some(ref folder) = self.folder else {
            return Ok(());
        };

        if let Some(ref previous_draft) = self.previous_draft {
            if folder.join(MANIFEST_NAME).is_file() && !folder.join(DRAFT_NAME).exists() {
                return Ok(());
            }
            atomic_json(&folder.join(DRAFT_NAME), previous_draft)?;
            for shot in self.shots.iter().skip(self.previous_count) {
                let _ = fs::remove_file(&shot.path);
            }
            if self.audio_name == format!("audio-{}.wav", self.journal_id) {
                let _ = fs::remove_file(folder.join(&self.audio_name));
            }
            return Ok(());
        }

        for shot in &self.shots {
            let _ = fs::remove_file(&shot.path);
        }
        for name in FIXED_WALKTHROUGH_FILES {
            let _ = fs::remove_file(folder.join(name));
        }
        let _ = fs::remove_dir(folder);
        Ok(())
    }

    /// Finish the session while keeping all files on disk.
    pub fn end(&mut self) {
        self.close();
    }

    /// Error-status suffix indicating where screenshots/recovery audio are kept.
    #[must_use]
    pub fn kept_note(&self) -> String {
        if self.has_recovery_audio() {
            " — open Saved Walkthroughs and choose Recover draft".to_owned()
        } else if self.shot_count() == 0 {
            String::new()
        } else if let Some(ref folder) = self.folder {
            format!(" — screenshots kept in {}", folder.display())
        } else {
            String::new()
        }
    }

    /// Convert to `ow-core`'s summary [`CoreWalkthroughSession`] domain type.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn to_core_summary(
        &self,
        id: impl Into<String>,
        walkthrough_number: Option<u64>,
        title: impl Into<String>,
        duration_s: f64,
        auto_mode: bool,
        transcript: impl Into<String>,
        writeup_markdown: Option<String>,
        written_up: bool,
    ) -> CoreWalkthroughSession {
        let board = self.storyboard();
        let folder_name = self
            .folder
            .as_ref()
            .and_then(|f| f.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let shots = board
            .shots
            .iter()
            .map(|s| CoreWalkthroughShot {
                id: format!("shot-{}", s.number),
                index: s.number,
                timestamp_s: s.kept_at_s,
                image_file: s
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                caption: format!("Screenshot {}", s.number),
                markup: None,
            })
            .collect();
        CoreWalkthroughSession {
            id: id.into(),
            walkthrough_number,
            title: title.into(),
            folder_name,
            started_at: self.started_at.to_rfc3339(),
            ended_at: if matches!(
                self.state,
                WalkthroughSessionState::Finalizing | WalkthroughSessionState::Ready
            ) {
                Some(Local::now().fixed_offset().to_rfc3339())
            } else {
                None
            },
            duration_s,
            auto_mode,
            shots,
            transcript: transcript.into(),
            writeup_markdown,
            written_up,
        }
    }
}

// ---------------------------------------------------------------------------
// Crash Recovery Helpers
// ---------------------------------------------------------------------------

/// Parse `folder/draft.json` into [`DraftMetadata`].
pub fn read_draft(folder: &Path) -> Result<DraftMetadata> {
    let val = read_json_value(&local_file(folder, DRAFT_NAME)?)?;
    serde_json::from_value(val).map_err(Into::into)
}

/// Returns true if `folder` has a valid `draft.json` paired with a complete, non-empty WAV file.
#[must_use]
pub fn draft_has_audio(folder: &Path) -> bool {
    let Ok(draft) = read_draft(folder) else {
        return false;
    };
    let Ok(name) = draft_audio_name(&draft) else {
        return false;
    };
    let Ok(audio) = local_file(folder, &name) else {
        return false;
    };
    check_wav_complete(&audio).is_ok()
}

/// Replace `audio.wav` with a resumed recording `audio-<journal>.wav` and remove stale resumed WAVs.
pub fn consolidate_resumed_audio(folder: &Path, audio_name: &str) -> Result<()> {
    if is_valid_resumed_audio_name(audio_name) {
        let src = local_file(folder, audio_name)?;
        replace_file(&src, &folder.join(AUDIO_NAME))?;
        if let Ok(entries) = fs::read_dir(folder) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if is_valid_resumed_audio_name(&name_str) && !is_symlink(&entry.path()) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
    Ok(())
}

/// Atomically copy and validate a recovered PCM WAV onto an interrupted draft folder.
pub fn attach_draft_audio(folder: &Path, source: &Path) -> Result<()> {
    let draft = read_draft(folder)?;
    let dest_name = draft_audio_name(&draft)?;
    if draft_has_audio(folder) {
        return Ok(());
    }
    let destination = folder.join(dest_name);
    let temp = tempfile::Builder::new()
        .prefix(".attach-")
        .suffix(".tmp")
        .tempfile_in(folder)?;
    let temp_path = temp.into_temp_path();
    fs::copy(source, &temp_path)?;
    check_wav_complete(&temp_path)?;
    temp_path.persist(&destination).map_err(|e| e.error)?;
    Ok(())
}

/// Locate a uniquely matching `recording_*-recovered-<journal_id>.wav` in `recordings_dir`
/// and attach it to `folder`.
pub fn find_draft_audio(folder: &Path, recordings_dir: &Path) -> Result<()> {
    if draft_has_audio(folder) {
        return Ok(());
    }
    let draft = read_draft(folder)?;
    if is_hex_journal_id(&draft.journal_id) && recordings_dir.is_dir() {
        let suffix = format!("-recovered-{}.wav", draft.journal_id);
        let mut matches = Vec::new();
        for entry in fs::read_dir(recordings_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with("recording_") && name_str.ends_with(&suffix) {
                matches.push(name_str.into_owned());
            }
        }
        if matches.len() == 1 {
            let src = local_file(recordings_dir, &matches[0])?;
            attach_draft_audio(folder, &src)?;
            return Ok(());
        }
    }
    Err(WalkthroughError::not_found(
        "No matching audio is available yet. Retry recovery or choose the saved WAV.",
    ))
}

/// Scan `captures_root` and join every interrupted draft to its matching recovered WAV.
/// Returns the number of drafts successfully attached.
pub fn attach_recovered_audio(captures_root: &Path, recordings_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(captures_root) else {
        return 0;
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        let folder = entry.path();
        if !folder.is_dir() || is_symlink(&folder) {
            continue;
        }
        if folder.join(MANIFEST_NAME).exists() || !folder.join(DRAFT_NAME).is_file() {
            continue;
        }
        if draft_has_audio(&folder) {
            continue;
        }
        if find_draft_audio(&folder, recordings_dir).is_ok() {
            count += 1;
        }
    }
    count
}

/// Reconstitute a [`WalkthroughSession`] from an interrupted session folder's `draft.json`.
///
/// Missing or corrupt PNG files (when a crash occurred mid-write) are skipped gracefully.
/// When `resume = true`, the session opens in `Recording` state prepared for continuation;
/// otherwise it is closed in `Finalizing` state ready to transcribe and build documents.
pub fn recover_session(folder: &Path, resume: bool) -> Result<WalkthroughSession> {
    let draft = read_draft(folder)?;
    let audio_name = draft_audio_name(&draft)?;
    let audio_path = local_file(folder, &audio_name)?;
    let (sample_rate, _channels, frames) = check_wav_complete(&audio_path)?;
    let started_at = parse_timestamp(&draft.started_at)?;

    let mut session = WalkthroughSession::with_folder(folder.to_path_buf(), started_at);
    session.recovering = !resume;
    session.audio_name = audio_name;
    session.journal_id = draft.journal_id.clone();

    let mut last_stamp = 0.0f64;
    for item in &draft.shots {
        if !is_valid_shot_name(&item.shot) {
            return Err(WalkthroughError::invalid_input("Invalid screenshot name"));
        }
        if !item.kept_at_s.is_finite() || item.kept_at_s < 0.0 {
            return Err(WalkthroughError::invalid_input("Invalid walkthrough time"));
        }
        if item.kept_at_s < last_stamp {
            return Err(WalkthroughError::invalid_input(
                "Unordered screenshot times",
            ));
        }
        last_stamp = item.kept_at_s;

        let Ok(path) = local_file(folder, &item.shot) else {
            continue;
        };
        if RgbaImage::load_png(&path).is_err() {
            continue;
        }
        let next_num = (session.shots.len() + 1) as u32;
        session.shots.push(Shot {
            number: next_num,
            path,
            kept_at_s: item.kept_at_s,
        });
    }

    let mut last_note_end = 0.0f64;
    for pair in &draft.notes_s {
        let Some(start) = pair[0] else {
            return Err(WalkthroughError::invalid_input("Invalid walkthrough time"));
        };
        if !start.is_finite() || start < 0.0 {
            return Err(WalkthroughError::invalid_input("Invalid walkthrough time"));
        }
        let stop = match pair[1] {
            None => f64::INFINITY,
            Some(v) => {
                if !v.is_finite() || v < 0.0 {
                    return Err(WalkthroughError::invalid_input("Invalid walkthrough time"));
                }
                v
            }
        };
        if start < last_note_end || stop < start {
            return Err(WalkthroughError::invalid_input("Unordered note times"));
        }
        last_note_end = stop;
        session.notes.push((start, stop));
    }

    let kept_names: HashSet<String> = session
        .shots
        .iter()
        .filter_map(|s| s.path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    for removed in &draft.pending_removals {
        if !is_valid_shot_name(removed) || kept_names.contains(removed) {
            return Err(WalkthroughError::invalid_input(
                "Invalid removed screenshot names",
            ));
        }
        session.pending_removals.insert(removed.clone());
    }

    if resume {
        let duration_s = frames as f64 / f64::from(sample_rate);
        session.prepare_continuation(draft, duration_s);
        session.state = WalkthroughSessionState::Recording;
    } else {
        session.state = WalkthroughSessionState::Finalizing;
    }

    Ok(session)
}

// ---------------------------------------------------------------------------
// Auto Mode Click / Delay State Machine
// ---------------------------------------------------------------------------

/// Configuration for Walkthrough Auto Mode (click-triggered and live-drawing captures).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoModeConfig {
    pub enabled: bool,
    /// User-selected countdown delay in milliseconds (e.g. 0, 1000, 2000, 3000, 5000, 10000).
    pub capture_delay_ms: u64,
    /// Post-click settle window in milliseconds (default 350 ms so UI animations settle).
    pub click_settle_ms: u64,
    /// Minimum cooldown interval between completed captures in milliseconds.
    pub min_interval_ms: u64,
    /// Keep pinned live annotations across consecutive captures.
    pub keep_marks: bool,
    /// Optional locked auto-capture region (whole monitor when `None`).
    pub capture_region: Option<Rect>,
}

impl Default for AutoModeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            capture_delay_ms: 0,
            click_settle_ms: DEFAULT_AUTO_CLICK_SETTLE_MS,
            min_interval_ms: DEFAULT_AUTO_MIN_INTERVAL_MS,
            keep_marks: false,
            capture_region: None,
        }
    }
}

/// Runs only while an opted-in recording owns the sender. Idle sessions block
/// on the channel, and only a pending shot needs a timer. Screen I/O stays off
/// the input hook thread.
pub struct AutoCapture {
    tx: std::sync::mpsc::Sender<AutoModeEvent>,
}

impl AutoCapture {
    pub fn start(
        delay_secs: u16,
        capture: impl FnMut(Point) + Send + 'static,
    ) -> std::io::Result<(Self, impl Fn(i32, i32) + Send + Sync + 'static)> {
        Self::start_routed(delay_secs, |_| false, capture)
    }

    /// The live toolbar owns the timer while present, so a new stroke can
    /// postpone a pending screenshot. Never run the callback on a mouse hook.
    pub fn start_routed(
        delay_secs: u16,
        route: impl Fn(Point) -> bool + Send + 'static,
        mut capture: impl FnMut(Point) + Send + 'static,
    ) -> std::io::Result<(Self, impl Fn(i32, i32) + Send + Sync + 'static)> {
        use std::sync::mpsc::{RecvTimeoutError, channel};
        use std::time::{Duration, Instant};

        let (tx, rx) = channel();
        let origin = Instant::now();
        let now = move || origin.elapsed().as_millis() as u64;
        std::thread::Builder::new()
            .name("walkthrough-auto".into())
            .spawn(move || {
                let mut machine = AutoModeStateMachine::new(AutoModeConfig {
                    enabled: true,
                    capture_delay_ms: u64::from(delay_secs) * 1000,
                    ..AutoModeConfig::default()
                });
                loop {
                    let event = if let Some(ms) = machine.remaining_ms(now()) {
                        match rx.recv_timeout(Duration::from_millis(ms)) {
                            Ok(event) => event,
                            Err(RecvTimeoutError::Timeout) => AutoModeEvent::Tick { now_ms: now() },
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        let Ok(event) = rx.recv() else { break };
                        event
                    };
                    if let AutoModeEvent::PointerClick { pos, .. } = event
                        && machine.state() != AutoModeState::Paused
                        && route(pos)
                    {
                        continue;
                    }
                    if let AutoModeAction::CaptureNow {
                        click_pos: Some(pos),
                        ..
                    } = machine.handle(event)
                    {
                        capture(pos);
                        machine.handle(AutoModeEvent::CaptureCompleted { now_ms: now() });
                    }
                }
            })?;
        let clicks = tx.clone();
        Ok((Self { tx }, move |x, y| {
            let _ = clicks.send(AutoModeEvent::PointerClick {
                pos: Point::new(x, y),
                now_ms: now(),
                inside_own_window: false,
            });
        }))
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.tx.send(if paused {
            AutoModeEvent::Pause
        } else {
            AutoModeEvent::Resume
        });
    }
}

/// Current state of the Auto Mode click/delay state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AutoModeState {
    Disabled,
    Armed,
    PendingCapture {
        triggered_at_ms: u64,
        fire_at_ms: u64,
        click_pos: Option<Point>,
        from_drawing: bool,
    },
    Capturing,
    Paused,
}

/// Events fed into [`AutoModeStateMachine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoModeEvent {
    Enable,
    Disable,
    Pause,
    Resume,
    PointerClick {
        pos: Point,
        now_ms: u64,
        inside_own_window: bool,
    },
    LiveDrawingFinished {
        now_ms: u64,
    },
    Tick {
        now_ms: u64,
    },
    CaptureCompleted {
        now_ms: u64,
    },
    CancelPending,
}

/// Action emitted by [`AutoModeStateMachine::handle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoModeAction {
    None,
    Scheduled {
        fire_at_ms: u64,
    },
    CaptureNow {
        click_pos: Option<Point>,
        region: Option<Rect>,
        from_drawing: bool,
    },
    Canceled,
}

/// Pure deterministic state machine governing Auto Mode click triggers, settle timers,
/// cooldowns, and live-drawing captures.
#[derive(Debug, Clone)]
pub struct AutoModeStateMachine {
    config: AutoModeConfig,
    state: AutoModeState,
    last_capture_ms: Option<u64>,
    queued_drawing_capture: bool,
    pending_click_pos: Option<Point>,
}

impl AutoModeStateMachine {
    #[must_use]
    pub fn new(config: AutoModeConfig) -> Self {
        let state = if config.enabled {
            AutoModeState::Armed
        } else {
            AutoModeState::Disabled
        };
        Self {
            config,
            state,
            last_capture_ms: None,
            queued_drawing_capture: false,
            pending_click_pos: None,
        }
    }

    #[must_use]
    pub const fn state(&self) -> AutoModeState {
        self.state
    }

    #[must_use]
    pub const fn config(&self) -> &AutoModeConfig {
        &self.config
    }

    /// Update capture delay (e.g. from the live toolbar's delay chip).
    pub fn set_capture_delay_ms(&mut self, delay_ms: u64) {
        self.config.capture_delay_ms = delay_ms;
    }

    /// Update the locked capture region.
    pub fn set_capture_region(&mut self, region: Option<Rect>) {
        self.config.capture_region = region;
    }

    /// Remaining milliseconds until a pending capture fires, or `None` if not pending.
    #[must_use]
    pub fn remaining_ms(&self, now_ms: u64) -> Option<u64> {
        match self.state {
            AutoModeState::PendingCapture { fire_at_ms, .. } => {
                Some(fire_at_ms.saturating_sub(now_ms))
            }
            _ => None,
        }
    }

    /// Process one event and return the resulting action.
    pub fn handle(&mut self, event: AutoModeEvent) -> AutoModeAction {
        match event {
            AutoModeEvent::Enable => {
                self.config.enabled = true;
                if matches!(self.state, AutoModeState::Disabled) {
                    self.state = AutoModeState::Armed;
                }
                AutoModeAction::None
            }
            AutoModeEvent::Disable => {
                self.config.enabled = false;
                let was_pending = matches!(self.state, AutoModeState::PendingCapture { .. });
                self.state = AutoModeState::Disabled;
                self.queued_drawing_capture = false;
                self.pending_click_pos = None;
                if was_pending {
                    AutoModeAction::Canceled
                } else {
                    AutoModeAction::None
                }
            }
            AutoModeEvent::Pause => {
                if matches!(self.state, AutoModeState::Disabled) {
                    return AutoModeAction::None;
                }
                let was_pending = matches!(self.state, AutoModeState::PendingCapture { .. });
                self.state = AutoModeState::Paused;
                self.queued_drawing_capture = false;
                if was_pending {
                    AutoModeAction::Canceled
                } else {
                    AutoModeAction::None
                }
            }
            AutoModeEvent::Resume => {
                if matches!(self.state, AutoModeState::Paused) {
                    self.state = if self.config.enabled {
                        AutoModeState::Armed
                    } else {
                        AutoModeState::Disabled
                    };
                }
                AutoModeAction::None
            }
            AutoModeEvent::CancelPending => {
                if matches!(self.state, AutoModeState::PendingCapture { .. }) {
                    self.state = AutoModeState::Armed;
                    self.pending_click_pos = None;
                    AutoModeAction::Canceled
                } else {
                    AutoModeAction::None
                }
            }
            AutoModeEvent::PointerClick {
                pos,
                now_ms,
                inside_own_window,
            } => {
                if inside_own_window {
                    return AutoModeAction::None;
                }
                match self.state {
                    AutoModeState::Armed | AutoModeState::PendingCapture { .. } => {
                        let base_delay = self
                            .config
                            .click_settle_ms
                            .saturating_add(self.config.capture_delay_ms);
                        let min_fire = self
                            .last_capture_ms
                            .map(|last| last.saturating_add(self.config.min_interval_ms))
                            .unwrap_or(0);
                        let fire_at_ms = now_ms.saturating_add(base_delay).max(min_fire);
                        self.state = AutoModeState::PendingCapture {
                            triggered_at_ms: now_ms,
                            fire_at_ms,
                            click_pos: Some(pos),
                            from_drawing: false,
                        };
                        self.pending_click_pos = Some(pos);
                        AutoModeAction::Scheduled { fire_at_ms }
                    }
                    AutoModeState::Disabled | AutoModeState::Paused | AutoModeState::Capturing => {
                        AutoModeAction::None
                    }
                }
            }
            AutoModeEvent::LiveDrawingFinished { now_ms } => match self.state {
                AutoModeState::Armed | AutoModeState::PendingCapture { .. } => {
                    let delay = self.config.capture_delay_ms;
                    if delay == 0 {
                        self.state = AutoModeState::Capturing;
                        AutoModeAction::CaptureNow {
                            click_pos: None,
                            region: self.config.capture_region,
                            from_drawing: true,
                        }
                    } else {
                        let fire_at_ms = now_ms.saturating_add(delay);
                        self.state = AutoModeState::PendingCapture {
                            triggered_at_ms: now_ms,
                            fire_at_ms,
                            click_pos: None,
                            from_drawing: true,
                        };
                        AutoModeAction::Scheduled { fire_at_ms }
                    }
                }
                AutoModeState::Capturing => {
                    self.queued_drawing_capture = true;
                    AutoModeAction::None
                }
                AutoModeState::Disabled | AutoModeState::Paused => AutoModeAction::None,
            },
            AutoModeEvent::Tick { now_ms } => {
                if let AutoModeState::PendingCapture {
                    fire_at_ms,
                    click_pos,
                    from_drawing,
                    ..
                } = self.state
                    && now_ms >= fire_at_ms
                {
                    self.state = AutoModeState::Capturing;
                    return AutoModeAction::CaptureNow {
                        click_pos,
                        region: self.config.capture_region,
                        from_drawing,
                    };
                }
                AutoModeAction::None
            }
            AutoModeEvent::CaptureCompleted { now_ms } => {
                self.last_capture_ms = Some(now_ms);
                self.pending_click_pos = None;
                if !self.config.enabled {
                    self.state = AutoModeState::Disabled;
                    self.queued_drawing_capture = false;
                    return AutoModeAction::None;
                }
                if self.queued_drawing_capture {
                    self.queued_drawing_capture = false;
                    self.state = AutoModeState::Capturing;
                    return AutoModeAction::CaptureNow {
                        click_pos: None,
                        region: self.config.capture_region,
                        from_drawing: true,
                    };
                }
                if matches!(self.state, AutoModeState::Capturing) {
                    self.state = AutoModeState::Armed;
                }
                AutoModeAction::None
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Injectable Port Traits & In-Memory Fakes
// ---------------------------------------------------------------------------

/// Port for walkthrough audio recording (wired to `ow-audio` in `src-tauri`).
pub trait WalkthroughAudioPort: Send {
    /// Start recording and return the crash-safe recording journal ID.
    fn start_capture(&mut self) -> Result<String>;
    /// Pause active capture.
    fn pause(&mut self) -> Result<()>;
    /// Resume paused capture.
    fn resume(&mut self) -> Result<()>;
    /// Elapsed spoken audio duration in seconds (excluding paused intervals).
    fn elapsed_s(&self) -> f64;
    /// Stop recording and return the path to the saved 16-bit PCM WAV file.
    fn stop_capture(&mut self) -> Result<PathBuf>;
    /// Abort recording and discard temporary audio.
    fn cancel(&mut self);
}

/// Port for speech transcription of walkthrough clips (wired to `ow-engine` in `src-tauri`).
pub trait WalkthroughSpeechPort: Send {
    /// Decode one WAV clip to plain text.
    fn transcribe_wav(&mut self, wav_path: &Path) -> Result<String>;

    /// Optionally decode a WAV into timestamped transcript segments/words.
    fn transcribe_timed(&mut self, wav_path: &Path) -> Result<Vec<TranscriptSegment>> {
        let text = self.transcribe_wav(wav_path)?;
        if text.trim().is_empty() {
            Ok(Vec::new())
        } else {
            Ok(vec![TranscriptSegment {
                text,
                start_s: 0.0,
                end_s: 0.0,
                words: Vec::new(),
            }])
        }
    }
}

/// Port for OS screen capture & desktop enumeration (wired to `ow-platform` in `src-tauri`).
pub trait WalkthroughSnapPort: Send {
    /// Connected displays in virtual desktop coordinates.
    fn monitors(&self) -> Vec<MonitorInfo>;
    /// Top-level windows ordered front-to-back.
    fn windows(&self) -> Vec<WindowInfo>;
    /// Grab an RGBA8 bitmap from the requested monitor (or primary) and optional logical region.
    fn capture_screen(
        &mut self,
        monitor_id: Option<&str>,
        region: Option<Rect>,
    ) -> Result<RgbaImage>;
}

/// Request delivered to [`WalkthroughWriteUpPort`] for AI write-up generation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WriteUpPortRequest {
    pub agent: String,
    pub system_prompt: String,
    pub user_prompt: String,
    pub folder: PathBuf,
    pub images: Vec<PathBuf>,
    pub timeout_s: f64,
    pub stall_s: f64,
    pub metadata: Option<Value>,
}

/// Response returned by [`WalkthroughWriteUpPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteUpPortResponse {
    pub ok: bool,
    pub canceled: bool,
    pub text: String,
    pub error: String,
}

impl WriteUpPortResponse {
    #[must_use]
    pub fn success(text: impl Into<String>) -> Self {
        Self {
            ok: true,
            canceled: false,
            text: text.into(),
            error: String::new(),
        }
    }

    #[must_use]
    pub fn canceled() -> Self {
        Self {
            ok: false,
            canceled: true,
            text: String::new(),
            error: "canceled".to_owned(),
        }
    }

    #[must_use]
    pub fn failure(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            canceled: false,
            text: String::new(),
            error: error.into(),
        }
    }
}

/// Port for AI write-up generation (wired to `ow-ai` installed-agent drivers in `src-tauri`).
pub trait WalkthroughWriteUpPort: Send {
    fn run_write_up(&mut self, request: &WriteUpPortRequest) -> Result<WriteUpPortResponse>;
}

/// Transcribe each cut section clip and held-note clip through `speech_port`.
///
/// If the recording cannot be cut (e.g. corrupt header or unsupported format), falls back to
/// decoding the whole WAV into section 0 so spoken words are never lost.
pub fn transcribe_sections_with_port<F>(
    wav_path: &Path,
    board: &Storyboard,
    speech_port: &mut dyn WalkthroughSpeechPort,
    mut before_each: F,
) -> Result<(Vec<String>, Vec<Note>)>
where
    F: FnMut(usize, usize) -> Result<()>,
{
    let temp = tempfile::Builder::new()
        .prefix("openwhisper-walkthrough-")
        .tempdir()?;

    let cut_attempt = (|| -> Result<_> {
        let clips = split_recording(wav_path, &board.cuts_s, temp.path(), &board.notes_s)?;
        let held = clip_stretches(wav_path, &board.notes_s, temp.path())?;
        Ok((clips, held))
    })();

    let (clips, held) = match cut_attempt {
        Ok(pair) => pair,
        Err(_) => {
            before_each(1, 1)?;
            let whole = speech_port.transcribe_wav(wav_path)?.trim().to_owned();
            let mut texts = vec![String::new(); board.shots.len() + 1];
            if !texts.is_empty() {
                texts[0] = whole;
            }
            return Ok((texts, Vec::new()));
        }
    };

    let total = clips.len() + held.len();
    let mut decoded = Vec::with_capacity(total);
    for (idx, clip) in clips.iter().chain(held.iter()).enumerate() {
        before_each(idx + 1, total)?;
        let text = match clip.path.as_deref() {
            Some(path) => speech_port.transcribe_wav(path)?.trim().to_owned(),
            None => String::new(),
        };
        decoded.push(text);
    }

    let (words, said) = decoded.split_at(clips.len());
    let texts: Vec<String> = board
        .sections
        .iter()
        .map(|pieces| {
            pieces
                .iter()
                .filter_map(|&p| words.get(p))
                .filter(|w| !w.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();

    let mut notes = Vec::new();
    for (text, &(start, _end)) in said.iter().zip(board.notes_s.iter()) {
        if !text.is_empty()
            && let Some(section) = board.section_at(start)
        {
            notes.push(Note {
                text: text.clone(),
                section,
            });
        }
    }

    Ok((texts, notes))
}

// ---------------------------------------------------------------------------
// In-Memory Fakes for Unit & Integration Tests
// ---------------------------------------------------------------------------

/// Deterministic in-memory fake implementing [`WalkthroughAudioPort`].
#[derive(Debug, Clone)]
pub struct FakeWalkthroughAudioPort {
    pub journal_id: String,
    pub output_wav: PathBuf,
    pub elapsed_s: f64,
    pub capturing: bool,
    pub paused: bool,
    pub canceled: bool,
}

impl FakeWalkthroughAudioPort {
    #[must_use]
    pub fn new(journal_id: impl Into<String>, output_wav: PathBuf, elapsed_s: f64) -> Self {
        Self {
            journal_id: journal_id.into(),
            output_wav,
            elapsed_s,
            capturing: false,
            paused: false,
            canceled: false,
        }
    }
}

impl WalkthroughAudioPort for FakeWalkthroughAudioPort {
    fn start_capture(&mut self) -> Result<String> {
        self.capturing = true;
        self.paused = false;
        self.canceled = false;
        Ok(self.journal_id.clone())
    }

    fn pause(&mut self) -> Result<()> {
        self.paused = true;
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        self.paused = false;
        Ok(())
    }

    fn elapsed_s(&self) -> f64 {
        self.elapsed_s
    }

    fn stop_capture(&mut self) -> Result<PathBuf> {
        self.capturing = false;
        self.paused = false;
        Ok(self.output_wav.clone())
    }

    fn cancel(&mut self) {
        self.capturing = false;
        self.paused = false;
        self.canceled = true;
    }
}

/// Deterministic in-memory fake implementing [`WalkthroughSpeechPort`].
#[derive(Debug, Clone, Default)]
pub struct FakeWalkthroughSpeechPort {
    /// Map from clip filename (e.g. `"section-1.wav"`) to transcript text.
    pub responses_by_name: HashMap<String, String>,
    /// Fallback queue of responses popped in order when filename is not mapped.
    pub queued_responses: Vec<String>,
    /// Optional timed segments returned by `transcribe_timed`.
    pub timed_segments: Vec<TranscriptSegment>,
    /// Recorded WAV paths passed to `transcribe_wav`.
    pub calls: Vec<PathBuf>,
}

impl WalkthroughSpeechPort for FakeWalkthroughSpeechPort {
    fn transcribe_wav(&mut self, wav_path: &Path) -> Result<String> {
        self.calls.push(wav_path.to_path_buf());
        if let Some(name) = wav_path.file_name().and_then(|n| n.to_str())
            && let Some(text) = self.responses_by_name.get(name)
        {
            return Ok(text.clone());
        }
        if !self.queued_responses.is_empty() {
            return Ok(self.queued_responses.remove(0));
        }
        Ok(String::new())
    }

    fn transcribe_timed(&mut self, wav_path: &Path) -> Result<Vec<TranscriptSegment>> {
        self.calls.push(wav_path.to_path_buf());
        if !self.timed_segments.is_empty() {
            return Ok(self.timed_segments.clone());
        }
        let text = self.transcribe_wav(wav_path)?;
        if text.is_empty() {
            Ok(Vec::new())
        } else {
            Ok(vec![TranscriptSegment {
                text,
                start_s: 0.0,
                end_s: 0.0,
                words: Vec::new(),
            }])
        }
    }
}

/// Deterministic in-memory fake implementing [`WalkthroughSnapPort`].
#[derive(Debug, Clone)]
pub struct FakeWalkthroughSnapPort {
    pub monitors: Vec<MonitorInfo>,
    pub windows: Vec<WindowInfo>,
    pub frame: RgbaImage,
    pub capture_calls: Vec<(Option<String>, Option<Rect>)>,
    pub fail_with: Option<String>,
}

impl FakeWalkthroughSnapPort {
    #[must_use]
    pub fn new(frame: RgbaImage) -> Self {
        let bounds = Rect::new(0, 0, frame.width as i32, frame.height as i32);
        Self {
            monitors: vec![MonitorInfo {
                id: "display-1".to_owned(),
                name: "Primary".to_owned(),
                bounds,
                device_pixel_ratio: 1.0,
                primary: true,
            }],
            windows: Vec::new(),
            frame,
            capture_calls: Vec::new(),
            fail_with: None,
        }
    }
}

impl WalkthroughSnapPort for FakeWalkthroughSnapPort {
    fn monitors(&self) -> Vec<MonitorInfo> {
        self.monitors.clone()
    }

    fn windows(&self) -> Vec<WindowInfo> {
        self.windows.clone()
    }

    fn capture_screen(
        &mut self,
        monitor_id: Option<&str>,
        region: Option<Rect>,
    ) -> Result<RgbaImage> {
        self.capture_calls
            .push((monitor_id.map(ToOwned::to_owned), region));
        if let Some(ref msg) = self.fail_with {
            return Err(WalkthroughError::screenshot_not_saved(msg.clone()));
        }
        match region {
            Some(r) => Ok(self.frame.crop(r)),
            None => Ok(self.frame.clone()),
        }
    }
}

/// Deterministic in-memory fake implementing [`WalkthroughWriteUpPort`].
#[derive(Debug, Clone)]
pub struct FakeWalkthroughWriteUpPort {
    pub response: WriteUpPortResponse,
    pub requests: Vec<WriteUpPortRequest>,
}

impl FakeWalkthroughWriteUpPort {
    #[must_use]
    pub fn returning_markdown(markdown: impl Into<String>) -> Self {
        Self {
            response: WriteUpPortResponse::success(markdown),
            requests: Vec::new(),
        }
    }

    #[must_use]
    pub fn failing(error: impl Into<String>) -> Self {
        Self {
            response: WriteUpPortResponse::failure(error),
            requests: Vec::new(),
        }
    }

    #[must_use]
    pub fn canceling() -> Self {
        Self {
            response: WriteUpPortResponse::canceled(),
            requests: Vec::new(),
        }
    }
}

impl WalkthroughWriteUpPort for FakeWalkthroughWriteUpPort {
    fn run_write_up(&mut self, request: &WriteUpPortRequest) -> Result<WriteUpPortResponse> {
        self.requests.push(request.clone());
        Ok(self.response.clone())
    }
}
