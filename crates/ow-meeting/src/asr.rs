//! Meeting ASR worker: hallucination filtering, digital-silence skip, live caption preview,
//! backlog refill, mic echo suppression, and offline clean re-decode with coverage guard.
//!
//! Mirrors OpenWhisper's `meeting/asr/` (`engine.py`, `hallucination.py`, `preview.py`,
//! `offline.py`). Uses `ow_engine::SpeechBackend` and always passes `"auto"` language unless
//! explicitly configured.

pub(crate) mod offline;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use ow_engine::backend::{SpeechBackend, TranscribeOptions};
use ow_engine::{CancellationToken, TARGET_SAMPLE_RATE, audible};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::capture::{AudioChannel, AudioFrame, read_wav_pcm16, resample_to_16k};
use crate::error::{MeetingError, MeetingResult};
use crate::state::{MeetingStateStore, StoredSegment};

/// Known ASR hallucination phrases produced over silence or background noise.
const HALLUCINATION_PHRASES: &[&str] = &[
    "thank you for watching",
    "thanks for watching",
    "please subscribe",
    "like and subscribe",
    "subtitles by",
    "captions by",
    "amara.org",
    "you",
    "thank you.",
    "thanks.",
    "bye.",
    "bye-bye.",
    "[music]",
    "(music)",
    "[applause]",
    "[silence]",
];

/// Returns `true` when `text` is empty, punctuation-only, or a known ASR hallucination phrase.
#[must_use]
pub fn is_hallucination(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let has_alnum = trimmed.chars().any(char::is_alphanumeric);
    if !has_alnum {
        return true;
    }
    let lower = trimmed
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if HALLUCINATION_PHRASES.contains(&lower.as_str()) {
        return true;
    }
    // Repeated identical single-word loops ("the the the the").
    let words: Vec<&str> = lower.split_whitespace().collect();
    words.len() >= 4 && words.iter().all(|&w| w == words[0])
}

/// Live preview caption snapshot pushed to dashboard clients while speech is still ongoing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LivePreviewEvent {
    pub channel: String,
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
}

/// Bounded sliding window buffer for live caption preview (`meeting/asr/preview.py`).
#[derive(Debug, Default)]
pub struct LivePreviewBuffer {
    max_samples: usize,
    samples: Vec<f32>,
    window_start_s: f64,
    last_text: String,
}

impl LivePreviewBuffer {
    #[must_use]
    pub fn new(window_seconds: f64) -> Self {
        let max_samples =
            ((window_seconds.clamp(2.0, 30.0)) * f64::from(TARGET_SAMPLE_RATE)) as usize;
        Self {
            max_samples,
            samples: Vec::new(),
            window_start_s: 0.0,
            last_text: String::new(),
        }
    }

    /// Push new 16 kHz audio into the sliding preview window.
    pub fn push(&mut self, frame: &AudioFrame) {
        if self.samples.is_empty() {
            self.window_start_s = frame.start_s;
        }
        self.samples.extend_from_slice(&frame.samples_16k);
        if self.samples.len() > self.max_samples {
            let excess = self.samples.len() - self.max_samples;
            self.samples.drain(..excess);
            self.window_start_s += excess as f64 / f64::from(TARGET_SAMPLE_RATE);
        }
    }

    /// Clear preview state once a committed chunk supersedes it.
    pub fn clear(&mut self) {
        self.samples.clear();
        self.last_text.clear();
    }

    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    #[must_use]
    pub fn window_start_s(&self) -> f64 {
        self.window_start_s
    }

    pub fn update_text(&mut self, text: &str) -> bool {
        if text == self.last_text {
            return false;
        }
        self.last_text = text.to_owned();
        true
    }
}

/// Configuration for [`MeetingAsrWorker`].
#[derive(Debug, Clone)]
pub struct MeetingAsrConfig {
    /// Language code (`"auto"` by default per M7 amendment 17).
    pub language: String,
    /// Minimum word-count ratio for the optional offline coverage guard.
    pub coverage_guard_min_ratio: f64,
    /// Whether the coverage guard is enforced during offline re-decode.
    pub coverage_guard_enabled: bool,
    /// Enable live preview decoding.
    pub preview_enabled: bool,
}

impl Default for MeetingAsrConfig {
    fn default() -> Self {
        Self {
            language: "auto".to_owned(),
            coverage_guard_min_ratio: 0.80,
            coverage_guard_enabled: false,
            preview_enabled: true,
        }
    }
}

impl MeetingAsrConfig {
    /// A manual rerun uses the current language and guard settings. A live
    /// session uses the preferences it captured when the meeting started.
    pub fn for_rerun(settings: &ow_core::settings::MeetingSettings) -> Self {
        Self {
            language: settings.meeting_language.clone(),
            coverage_guard_enabled: settings.meeting_redecode_coverage_guard,
            preview_enabled: false,
            ..Self::default()
        }
    }
}

/// Outcome of an offline full-session re-decode pass.
#[derive(Debug, Clone)]
pub struct OfflineRedecodeOutcome {
    pub segments: Vec<StoredSegment>,
    pub guarded_discarded: bool,
    pub reason: Option<String>,
}

impl OfflineRedecodeOutcome {
    pub(crate) fn commit_saved(
        &mut self,
        store: &crate::state::MeetingStateStore,
    ) -> MeetingResult<Vec<StoredSegment>> {
        store.replace_segments(std::mem::take(&mut self.segments))
    }

    pub(crate) fn identified_speakers(&self) -> bool {
        !self.guarded_discarded && self.segments.iter().any(|s| s.speaker_source == "diarizer")
    }
}

/// Meeting ASR worker driving `ow_engine::SpeechBackend` for live chunks, live preview,
/// backlog refill, and offline clean re-decode.
pub struct MeetingAsrWorker {
    backend: Arc<dyn SpeechBackend>,
    config: MeetingAsrConfig,
    previews: Mutex<(LivePreviewBuffer, LivePreviewBuffer)>,
    local_speakers: Option<Arc<crate::diarize::LocalSpeakerModel>>,
    live_store: Weak<MeetingStateStore>,
}

impl MeetingAsrWorker {
    #[must_use]
    pub fn new(backend: Arc<dyn SpeechBackend>, config: MeetingAsrConfig) -> Self {
        Self {
            backend,
            config,
            local_speakers: None,
            live_store: Weak::new(),
            previews: Mutex::new((LivePreviewBuffer::new(8.0), LivePreviewBuffer::new(8.0))),
        }
    }

    pub(crate) fn for_session(&self, store: &Arc<MeetingStateStore>) -> Self {
        let mut worker = Self::new(self.backend.clone(), self.config.clone());
        worker.live_store = Arc::downgrade(store);
        worker
    }

    pub(crate) fn with_language(mut self, language: Option<&str>) -> Self {
        if let Some(code) = language {
            self.config.language = code.to_owned();
        }
        self
    }

    fn options(&self, cancel: &CancellationToken) -> TranscribeOptions {
        // A grant for live audio does not grant access to written user notes.
        let phrases = match self.live_store.upgrade() {
            Some(store) if self.source() == "local" => store.vocabulary(),
            _ => Vec::new(),
        };
        TranscribeOptions {
            language: Some(self.config.language.clone()),
            phrases,
            cancel: cancel.clone(),
        }
    }

    /// Only the local CPU embedder can be attached to a saved-audio pass.
    #[must_use]
    pub fn with_local_speakers(mut self, model: Arc<crate::diarize::LocalSpeakerModel>) -> Self {
        self.local_speakers = Some(model);
        self
    }

    pub(crate) fn for_saved_audio(&self, guard: bool, speakers: bool) -> Self {
        let mut worker = Self::new(self.backend.clone(), self.config.clone());
        worker.config.coverage_guard_enabled = guard;
        if speakers {
            worker.local_speakers.clone_from(&self.local_speakers);
        }
        worker
    }

    pub(crate) fn redecode_saved(
        &self,
        store: &crate::state::MeetingStateStore,
        mic: Option<&Path>,
        system: Option<&Path>,
        cancel: &CancellationToken,
        mut progress: impl FnMut(String),
    ) -> MeetingResult<OfflineRedecodeOutcome> {
        let existing = store.segments();
        let mut outcome = self.redecode_meeting(
            &store.snapshot().meeting_id,
            mic,
            system,
            &existing,
            cancel,
            &mut progress,
        )?;
        if outcome.guarded_discarded {
            return Ok(outcome);
        }
        for line in &mut outcome.segments {
            if line.channel == AudioChannel::Me.wire_name() {
                line.speaker_participant_id = Some("p_me".into());
            }
        }
        if let (Some(model), Some(path)) = (&self.local_speakers, system) {
            crate::diarize::label_saved_track(
                model.clone(),
                path,
                &mut outcome.segments,
                &existing,
                cancel,
                &mut progress,
            )?;
        }
        Ok(outcome)
    }

    /// Decode one live audio chunk into zero or more committed [`StoredSegment`]s.
    ///
    /// Skips digital silence before calling inference and filters hallucinated outputs.
    pub fn transcribe_chunk(
        &self,
        frame: &AudioFrame,
        cancel: &CancellationToken,
    ) -> MeetingResult<Vec<StoredSegment>> {
        self.decode_live(frame, cancel, |_, _| {
            format!("sg_{}", &Uuid::new_v4().simple().to_string()[..12])
        })
    }

    pub(crate) fn decode_live(
        &self,
        frame: &AudioFrame,
        cancel: &CancellationToken,
        id: impl Fn(f64, usize) -> String,
    ) -> MeetingResult<Vec<StoredSegment>> {
        let out = self.decode_frame(frame, cancel, id)?;
        // Saved audio can be re-transcribed while live captions are active.
        // Only a live commit may clear the preview buffer.
        if let Ok(mut guard) = self.previews.lock() {
            match frame.channel {
                AudioChannel::Me => guard.0.clear(),
                AudioChannel::Others => guard.1.clear(),
            }
        }
        Ok(out)
    }

    pub(crate) fn decode_frame(
        &self,
        frame: &AudioFrame,
        cancel: &CancellationToken,
        id: impl Fn(f64, usize) -> String,
    ) -> MeetingResult<Vec<StoredSegment>> {
        cancel.check()?;
        if !audible(&frame.samples_16k) {
            return Ok(Vec::new());
        }
        let opts = self.options(cancel);
        let transcript = self.backend.transcribe(&frame.samples_16k, &opts, None)?;
        let mut out = Vec::new();
        if transcript.segments.is_empty() {
            let text = transcript.text.trim();
            if !is_hallucination(text) {
                out.push(make_segment(
                    id(frame.start_s, 0),
                    frame.channel,
                    frame.start_s,
                    frame.end_s,
                    text,
                ));
            }
        } else {
            for (ordinal, seg) in transcript.segments.into_iter().enumerate() {
                let text = seg.text.trim();
                if is_hallucination(text) {
                    continue;
                }
                let start_s = frame.start_s + seg.start_s.max(0.0);
                let end_s = (frame.start_s + seg.end_s.max(seg.start_s)).max(start_s);
                out.push(make_segment(
                    id(start_s, ordinal),
                    frame.channel,
                    start_s,
                    end_s,
                    text,
                ));
            }
        }

        Ok(out)
    }

    pub(crate) fn source(&self) -> &'static str {
        if self.backend.runtime_info().backend_id == "remote" {
            "remote"
        } else {
            "local"
        }
    }

    pub(crate) fn can_preview(&self) -> bool {
        if !self.config.preview_enabled {
            return false;
        }
        let info = self.backend.runtime_info();
        info.backend_id != "remote"
            && self.backend.capabilities().live_preview
            && info
                .model_key
                .as_deref()
                .and_then(ow_core::catalog::find_speech_model)
                .is_some_and(|m| {
                    matches!(m.backend, "parakeet" | "parakeet_unified" | "parakeet_mlx")
                        || m.streaming
                })
    }

    pub(crate) fn preview_window(
        &self,
        samples: &[f32],
        cancel: &CancellationToken,
    ) -> MeetingResult<String> {
        cancel.check()?;
        let options = self.options(cancel);
        let result = self.backend.preview(samples, &options, None)?;
        let text = result.text.trim();
        Ok(if is_hallucination(text) {
            String::new()
        } else if let Some(store) = self.live_store.upgrade() {
            store.preview_text(text)
        } else {
            text.to_owned()
        })
    }

    /// Update the live preview buffer with incoming audio and return a preview caption if changed.
    pub fn decode_preview(
        &self,
        frame: &AudioFrame,
        cancel: &CancellationToken,
    ) -> MeetingResult<Option<LivePreviewEvent>> {
        if !self.config.preview_enabled {
            return Ok(None);
        }
        cancel.check()?;
        let (window_samples, window_start_s) = {
            let mut guard = self
                .previews
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let buf = match frame.channel {
                AudioChannel::Me => &mut guard.0,
                AudioChannel::Others => &mut guard.1,
            };
            buf.push(frame);
            (buf.samples().to_vec(), buf.window_start_s())
        };
        if !audible(&window_samples) {
            return Ok(None);
        }
        let text = self.preview_window(&window_samples, cancel)?;
        if text.is_empty() {
            return Ok(None);
        }
        let changed = {
            let mut guard = self
                .previews
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let buf = match frame.channel {
                AudioChannel::Me => &mut guard.0,
                AudioChannel::Others => &mut guard.1,
            };
            buf.update_text(&text)
        };
        if !changed {
            return Ok(None);
        }
        let end_s = window_start_s + (window_samples.len() as f64 / f64::from(TARGET_SAMPLE_RATE));
        Ok(Some(LivePreviewEvent {
            channel: frame.channel.wire_name().to_owned(),
            text: text.to_owned(),
            start_s: window_start_s,
            end_s,
        }))
    }

    /// Transcribe any uncommitted backlog chunks from disk (used on End drain or crash recovery).
    pub fn refill_backlog(
        &self,
        chunks: &[(AudioChannel, &Path, f64, f64)],
        cancel: &CancellationToken,
    ) -> MeetingResult<Vec<StoredSegment>> {
        let mut all = Vec::new();
        for &(channel, path, start_s, end_s) in chunks {
            cancel.check()?;
            if !path.exists() {
                continue;
            }
            let (raw, rate) = read_wav_pcm16(path)?;
            let pcm_16k = resample_to_16k(&raw, rate);
            let frame = AudioFrame {
                channel,
                samples_16k: pcm_16k,
                start_s,
                end_s,
            };
            let mut segs = self.transcribe_chunk(&frame, cancel)?;
            all.append(&mut segs);
        }
        all.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
        Ok(all)
    }

    /// Run an offline clean full-session re-decode over the finalized mic and loopback WAVs.
    ///
    /// Applies mic echo suppression (drops mic segments that duplicate simultaneous loopback
    /// speech) and enforces the optional coverage guard against `existing_segments` so a failed
    /// or truncated re-decode never wipes out a fuller live transcript.
    pub fn offline_redecode(
        &self,
        mic_wav: Option<&Path>,
        loopback_wav: Option<&Path>,
        existing_segments: &[StoredSegment],
        cancel: &CancellationToken,
    ) -> MeetingResult<OfflineRedecodeOutcome> {
        self.redecode_meeting("", mic_wav, loopback_wav, existing_segments, cancel, |_| {})
    }

    pub(crate) fn redecode_meeting(
        &self,
        meeting_id: &str,
        mic_wav: Option<&Path>,
        loopback_wav: Option<&Path>,
        existing_segments: &[StoredSegment],
        cancel: &CancellationToken,
        mut progress: impl FnMut(String),
    ) -> MeetingResult<OfflineRedecodeOutcome> {
        cancel.check()?;
        let mut decoded = Vec::new();
        for (channel, track) in [
            (AudioChannel::Me, mic_wav),
            (AudioChannel::Others, loopback_wav),
        ] {
            if let Some(path) = track {
                decoded.extend(self.decode_session(
                    meeting_id,
                    channel,
                    path,
                    cancel,
                    &mut progress,
                )?);
            }
        }

        cancel.check()?;
        decoded.sort_by(|a, b| {
            a.start_s
                .total_cmp(&b.start_s)
                .then_with(|| a.channel.cmp(&b.channel))
                .then_with(|| a.id.cmp(&b.id))
        });
        let cleaned = remove_mic_echo(decoded);
        if cleaned.is_empty() && !existing_segments.is_empty() {
            return Ok(OfflineRedecodeOutcome {
                segments: existing_segments.to_vec(),
                guarded_discarded: true,
                reason: Some("No speech was found. The original transcript was kept.".into()),
            });
        }

        // Coverage guard: refuse replacing a rich live transcript with an unexpectedly sparse re-decode.
        if self.config.coverage_guard_enabled && !existing_segments.is_empty() {
            let old_words = total_word_count(existing_segments);
            let new_words = total_word_count(&cleaned);
            if old_words > 0 {
                let ratio = new_words as f64 / old_words as f64;
                if ratio < self.config.coverage_guard_min_ratio {
                    return Ok(OfflineRedecodeOutcome {
                        segments: existing_segments.to_vec(),
                        guarded_discarded: true,
                        reason: Some(format!(
                            "Kept the live transcript. Re-transcription produced {new_words} words versus {old_words}, below the {:.0}% coverage threshold.",
                            self.config.coverage_guard_min_ratio * 100.0
                        )),
                    });
                }
            }
        }

        Ok(OfflineRedecodeOutcome {
            segments: cleaned,
            guarded_discarded: false,
            reason: None,
        })
    }
}

/// Returns `true` when PCM16 samples are empty or strictly within digital silence (`|s| <= 8`,
/// matching `meeting.asr.engine.py` `_is_digital_silence`).
#[must_use]
pub fn is_digital_silence_pcm16(samples: &[i16]) -> bool {
    samples.is_empty() || samples.iter().all(|&s| s.unsigned_abs() <= 8)
}

fn segment_id(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    use std::fmt::Write;
    let mut id = String::with_capacity(23);
    id.push_str("sg_");
    for byte in &digest[..10] {
        write!(id, "{byte:02x}").expect("writing to a String");
    }
    id
}

/// Stable evidence anchor shared with Python's live ASR worker.
#[must_use]
pub fn stable_segment_id(meeting_id: &str, chunk_id: i64, ordinal: usize) -> String {
    segment_id(&format!("{meeting_id}:{chunk_id}:{ordinal}"))
}

/// Python's offline evidence anchors use round-to-even millisecond timestamps.
#[must_use]
pub fn offline_segment_id(meeting_id: &str, channel: &str, start_s: f64, ordinal: usize) -> String {
    let ms = (start_s * 1000.0).round_ties_even() as i64;
    segment_id(&format!("{meeting_id}:offline:{channel}:{ms}:{ordinal}"))
}

/// Drop segments that end at or before `keep_from_s` when stitching overlapped offline windows
/// (`meeting.asr.offline.py` `drop_overlapped_prefix`).
#[must_use]
pub fn drop_overlapped_prefix(
    segments: Vec<StoredSegment>,
    keep_from_s: f64,
) -> Vec<StoredSegment> {
    segments
        .into_iter()
        .filter(|seg| seg.end_s > keep_from_s)
        .collect()
}

/// Remove mic segments that are acoustic bleed/echo of an overlapping loopback segment
/// (`meeting.asr.offline.py` `drop_mic_echo`):
/// - Temporal overlap with strict `< 1.0 s` slack (`seg.start_s < lb.end_s + 1.0 && seg.end_s > lb.start_s - 1.0`).
/// - Unicode case-insensitive `\w+` word tokenization.
/// - Requires at least 3 words in the mic segment and `>= 60%` of the mic segment's words
///   present in the overlapping loopback segment(s).
#[must_use]
pub fn remove_mic_echo(segments: Vec<StoredSegment>) -> Vec<StoredSegment> {
    let loopback_segs: Vec<(&StoredSegment, HashSet<String>)> = segments
        .iter()
        .filter(|s| s.channel == "loopback")
        .map(|s| {
            let set: HashSet<String> = unicode_words(&s.text).into_iter().collect();
            (s, set)
        })
        .collect();
    let mut keep = Vec::with_capacity(segments.len());

    for seg in &segments {
        if seg.channel == "mic" {
            let mic_words = unicode_words(&seg.text);
            if mic_words.len() >= 3 {
                let is_echo = loopback_segs.iter().any(|(lb, lb_set)| {
                    if lb_set.is_empty() {
                        return false;
                    }
                    let overlaps = seg.start_s < lb.end_s + 1.0 && seg.end_s > lb.start_s - 1.0;
                    if !overlaps {
                        return false;
                    }
                    let shared = mic_words.iter().filter(|w| lb_set.contains(*w)).count();
                    (shared as f64 / mic_words.len() as f64) >= 0.60
                });
                if is_echo {
                    continue;
                }
            }
        }
        keep.push(seg.clone());
    }
    keep
}

fn unicode_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    for ch in text.to_lowercase().chars() {
        if ch.is_alphanumeric() || ch == '_' {
            cur.push(ch);
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn total_word_count(segments: &[StoredSegment]) -> usize {
    segments
        .iter()
        .map(|s| s.text.split_whitespace().count())
        .sum()
}

fn make_segment(
    id: String,
    channel: AudioChannel,
    start_s: f64,
    end_s: f64,
    text: &str,
) -> StoredSegment {
    StoredSegment {
        id,
        seq: 0,
        start_s,
        end_s,
        text: text.to_owned(),
        channel: channel.wire_name().to_owned(),
        speaker_participant_id: None,
        speaker_label: Some(channel.default_speaker_label().to_owned()),
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    }
}

/// Convenience helper for mapping an `EngineError` into a `MeetingError`.
#[allow(dead_code)]
fn _assert_engine_err_conversion(err: ow_engine::EngineError) -> MeetingError {
    MeetingError::from(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ActorType, MeetingState};
    use ow_engine::Transcript;
    use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig};
    use serde_json::json;

    #[test]
    fn live_vocabulary_follows_edits_and_never_leaks_to_another_session() {
        let backend = Arc::new(FakeSpeechBackend::new());
        backend.load_model(ModelLoadConfig::default()).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let observed = calls.clone();
        backend.set_responder(move |_, options| {
            observed.lock().unwrap().push(options.phrases.clone());
            Ok(Transcript {
                text: "Bo spoke".into(),
                ..Default::default()
            })
        });
        let factory = MeetingAsrWorker::new(backend, MeetingAsrConfig::default());
        let store = Arc::new(MeetingStateStore::new(
            MeetingState::new("first", "One"),
            None,
        ));
        let live = factory.for_session(&store);
        let samples = vec![0.4; 16_000];
        let cancel = CancellationToken::none();
        let change = |replacement: &str| {
            let edit = json!({"op":"add_item","card":"user_notes","text":replacement,
                "data":{"kind":"term_correction","selected_text":"Bo","replacement":replacement}});
            let result = store.apply(ActorType::Host, None, &[edit]).remove(0);
            assert!(result.ok);
            result.seq.unwrap()
        };
        change("Bo Jones");
        assert_eq!(
            live.preview_window(&samples, &cancel).unwrap(),
            "Bo Jones spoke"
        );
        let seq = change("Beau");
        let frame = AudioFrame {
            channel: AudioChannel::Me,
            start_s: 0.,
            end_s: 1.,
            samples_16k: samples,
        };
        let raw = live.transcribe_chunk(&frame, &cancel).unwrap();
        assert_eq!(raw[0].text, "Bo spoke");
        assert_eq!(store.append_segments(raw).unwrap()[0].text, "Beau spoke");
        assert!(store.undo(seq, None).ok);
        assert_eq!(
            live.preview_window(&frame.samples_16k, &cancel).unwrap(),
            "Bo Jones spoke"
        );
        let other = Arc::new(MeetingStateStore::new(
            MeetingState::new("other", "Two"),
            None,
        ));
        let fresh = factory.for_session(&other);
        assert_eq!(
            fresh.preview_window(&frame.samples_16k, &cancel).unwrap(),
            "Bo spoke"
        );
        assert_eq!(
            *calls.lock().unwrap(),
            [vec!["Bo Jones"], vec!["Beau"], vec!["Bo Jones"], vec![]]
        );
    }
}
