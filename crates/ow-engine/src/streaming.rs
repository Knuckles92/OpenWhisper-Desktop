//! Incremental / windowed live-preview transcriber state machine.
//!
//! Tracks **stable prefix** vs **hypothesis tail** across overlapping decode windows while
//! strictly isolating per-recording preview ownership (`docs/port/differences.md`
//! `a04-refused-stop-ends-preview` and `a04-refused-preview-no-fallback`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::backend::SpeechBackend;
use crate::native_preview::{NativePreview, StreamUpdate};

use serde::{Deserialize, Serialize};

use crate::{EngineError, TARGET_SAMPLE_RATE, audible};

/// Maximum trailing/leading characters inspected when deduplicating overlap seams.
const LOOKBACK_CHARS: usize = 512;

/// Heuristic upper bound on words repeated per second of overlap audio.
const OVERLAP_WORDS_PER_SEC: f64 = 8.0;

/// Maximum words stripped at an overlap seam.
const MAX_OVERLAP_WORDS: usize = 12;

/// Configuration for [`StreamingPreviewMachine`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamingConfig {
    /// Input audio sample rate (16 kHz mono float32).
    pub sample_rate: u32,
    /// Seconds of newly recorded audio required to trigger each preview window.
    pub chunk_duration_s: f64,
    /// Seconds of tail audio from the previous window prepended for acoustic context.
    pub overlap_s: f64,
    /// Number of consecutive hypotheses that must agree on a leading word before it promotes
    /// from `hypothesis_tail` into `stable_prefix`.
    pub stability_agreement_n: usize,
    /// Maximum un-decoded new-audio samples buffered while a window is in flight before
    /// oldest overflow audio is dropped to prevent falling behind.
    pub max_buffered_s: f64,
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            sample_rate: TARGET_SAMPLE_RATE,
            chunk_duration_s: 3.0,
            overlap_s: 0.75,
            stability_agreement_n: 2,
            max_buffered_s: 3.0,
        }
    }
}

impl StreamingConfig {
    fn chunk_samples(&self) -> usize {
        ((self.chunk_duration_s * f64::from(self.sample_rate)).round() as usize).max(1)
    }

    fn overlap_samples(&self) -> usize {
        (self.overlap_s * f64::from(self.sample_rate)).round() as usize
    }

    fn max_buffered_samples(&self) -> usize {
        ((self.max_buffered_s * f64::from(self.sample_rate)).round() as usize)
            .max(self.chunk_samples())
    }

    fn max_overlap_words(&self) -> usize {
        if self.overlap_s <= 0.0 {
            return 0;
        }
        ((self.overlap_s * OVERLAP_WORDS_PER_SEC).ceil() as usize).min(MAX_OVERLAP_WORDS)
    }
}

/// Snapshot of the live-preview text split into committed prefix and tentative tail.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewSnapshot {
    pub recording_id: String,
    pub session_id: u64,
    /// Words that have stabilized across consecutive hypotheses or completed chunks.
    pub stable_prefix: String,
    /// Unconfirmed trailing words from the latest window hypothesis.
    pub hypothesis_tail: String,
    /// Combined display text (`stable_prefix` + `" "` + `hypothesis_tail`).
    pub full_text: String,
    /// Whether this snapshot should be pushed to the live preview UI (`false` after stop).
    pub emit_to_ui: bool,
    /// Whether the session has been finalized (all words promoted into `stable_prefix`).
    pub is_final: bool,
}

/// Outcome of attempting to attach a recording to the live preview engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewStartOutcome {
    Started {
        session_id: u64,
    },
    /// Refused because an earlier recording is still running or has an in-flight window decode.
    RefusedPreviousActive {
        active_recording_id: String,
    },
}

/// An audio window ready to be submitted to the `StreamingPreview` scheduler lane.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewWindow {
    pub session_id: u64,
    pub recording_id: String,
    /// Overlap tail + new audio samples (16 kHz mono float32).
    pub samples: Vec<f32>,
    /// Number of newly recorded samples at the end of `samples`.
    pub new_audio_samples: usize,
    /// Whether an overlap tail was prepended to this window.
    pub has_overlap: bool,
}

/// Result returned when stopping a recording's preview session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StopPreviewOutcome {
    /// True if a live preview was stopped by this call.
    pub preview_stopped: bool,
    /// Text collected so far for THIS recording (empty if this recording's preview was refused).
    pub text_so_far: String,
    /// True if this recording actually owned a started preview session.
    pub owned_preview: bool,
}

/// Tracks incremental hypothesis updates and promotes leading words into `stable_prefix` once
/// `agreement_n` consecutive hypotheses agree on them.
#[derive(Debug, Clone)]
pub struct PrefixStabilizer {
    agreement_n: usize,
    stable_words: Vec<String>,
    tail_words: Vec<String>,
    recent_hypotheses: Vec<Vec<String>>,
}

impl PrefixStabilizer {
    #[must_use]
    pub fn new(agreement_n: usize) -> Self {
        Self {
            agreement_n: agreement_n.max(1),
            stable_words: Vec::new(),
            tail_words: Vec::new(),
            recent_hypotheses: Vec::new(),
        }
    }

    /// Feeds the latest cumulative hypothesis text and returns `(stable_prefix, hypothesis_tail)`.
    pub fn update_hypothesis(&mut self, cumulative_text: &str) -> (String, String) {
        let words: Vec<String> = cumulative_text
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect();

        // Keep only the suffix after already-committed stable words (matching case-insensitively
        // so punctuation/casing tweaks inside the stable boundary don't duplicate words).
        let remainder = strip_committed_prefix(&self.stable_words, &words);
        self.recent_hypotheses.push(remainder.clone());
        if self.recent_hypotheses.len() > self.agreement_n {
            self.recent_hypotheses.remove(0);
        }

        if self.recent_hypotheses.len() == self.agreement_n {
            let agreed = longest_common_word_prefix(&self.recent_hypotheses);
            if agreed > 0 {
                // Take the newest hypothesis's casing/punctuation for the committed prefix.
                let latest = self
                    .recent_hypotheses
                    .last()
                    .expect("recent_hypotheses is non-empty");
                self.stable_words
                    .extend(latest.iter().take(agreed).cloned());
                for hyp in &mut self.recent_hypotheses {
                    hyp.drain(..agreed);
                }
            }
        }

        self.tail_words = self.recent_hypotheses.last().cloned().unwrap_or_default();
        (self.stable_prefix(), self.hypothesis_tail())
    }

    /// Promotes any remaining tentative tail into `stable_prefix` on finalization.
    pub fn finalize(&mut self) -> (String, String) {
        if !self.tail_words.is_empty() {
            self.stable_words.append(&mut self.tail_words);
        }
        self.recent_hypotheses.clear();
        (self.stable_prefix(), String::new())
    }

    #[must_use]
    pub fn stable_prefix(&self) -> String {
        self.stable_words.join(" ")
    }

    #[must_use]
    pub fn hypothesis_tail(&self) -> String {
        self.tail_words.join(" ")
    }

    #[must_use]
    pub fn full_text(&self) -> String {
        join_prefix_and_tail(&self.stable_prefix(), &self.hypothesis_tail())
    }
}

fn join_prefix_and_tail(prefix: &str, tail: &str) -> String {
    match (prefix.trim(), tail.trim()) {
        ("", t) => t.to_owned(),
        (p, "") => p.to_owned(),
        (p, t) => format!("{p} {t}"),
    }
}

/// Full Unicode casefolding matching Python's `str.casefold()` for preview seam deduplication
/// (e.g. `"Straße"` <-> `"STRASSE"`, final sigma, micro sign, Latin ligatures).
fn unicode_casefold(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{00DF}' | '\u{1E9E}' => out.push_str("ss"),
            '\u{03C2}' => out.push('\u{03C3}'),
            '\u{00B5}' => out.push('\u{03BC}'),
            '\u{017F}' => out.push('s'),
            '\u{0149}' => out.push_str("\u{02BC}n"),
            '\u{01F0}' => out.push_str("j\u{030C}"),
            '\u{0390}' => out.push_str("\u{03B9}\u{0308}\u{0301}"),
            '\u{03B0}' => out.push_str("\u{03C5}\u{0308}\u{0301}"),
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            other => {
                for lower in other.to_lowercase() {
                    out.push(lower);
                }
            }
        }
    }
    out
}

fn normalize_word_token(word: &str) -> String {
    let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}');
    unicode_casefold(&trimmed.replace('\u{2019}', "'"))
}

fn strip_committed_prefix(stable: &[String], full: &[String]) -> Vec<String> {
    if stable.is_empty() {
        return full.to_vec();
    }
    let mut matched = 0usize;
    while matched < stable.len() && matched < full.len() {
        if normalize_word_token(&stable[matched]) == normalize_word_token(&full[matched]) {
            matched += 1;
        } else {
            break;
        }
    }
    if matched == stable.len() {
        return full[matched..].to_vec();
    }
    // If a cumulative hypothesis revised an earlier word inside the already-committed prefix,
    // realign at the boundary of `stable` when its trailing word still aligns near `stable.len()`
    // so committed tail words are not duplicated into `hypothesis_tail`.
    if let Some(last_stable) = stable.last().map(|w| normalize_word_token(w))
        && !last_stable.is_empty()
    {
        let search_start = stable.len().saturating_sub(2);
        let search_end = (stable.len() + 2).min(full.len());
        for idx in (search_start..search_end).rev() {
            if normalize_word_token(&full[idx]) == last_stable {
                return full[idx + 1..].to_vec();
            }
        }
    }
    full[matched..].to_vec()
}

fn longest_common_word_prefix(hypotheses: &[Vec<String>]) -> usize {
    let Some(first) = hypotheses.first() else {
        return 0;
    };
    let min_len = hypotheses.iter().map(Vec::len).min().unwrap_or(0);
    let mut common = 0usize;
    while common < min_len {
        let target = normalize_word_token(&first[common]);
        if target.is_empty() {
            break;
        }
        if hypotheses[1..]
            .iter()
            .all(|h| normalize_word_token(&h[common]) == target)
        {
            common += 1;
        } else {
            break;
        }
    }
    common
}

struct WordSpan {
    normalized: String,
    byte_start: usize,
}

fn extract_preview_words(text: &str) -> Vec<WordSpan> {
    let mut words = Vec::new();
    let bytes = text.as_bytes();
    let mut idx = 0usize;

    while idx < bytes.len() {
        let ch = text[idx..].chars().next().expect("valid utf8");
        if is_word_char(ch) {
            let start = idx;
            idx += ch.len_utf8();
            while idx < bytes.len() {
                let next = text[idx..].chars().next().expect("valid utf8");
                let is_inner_apostrophe = (next == '\'' || next == '\u{2019}')
                    && text[idx + next.len_utf8()..]
                        .chars()
                        .next()
                        .is_some_and(is_word_char);
                if is_word_char(next) || is_inner_apostrophe {
                    idx += next.len_utf8();
                } else {
                    break;
                }
            }
            let raw = &text[start..idx];
            let normalized = unicode_casefold(&raw.replace('\u{2019}', "'"));
            words.push(WordSpan {
                normalized,
                byte_start: start,
            });
        } else {
            idx += ch.len_utf8();
        }
    }

    words
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn suffix_chars(text: &str, max_chars: usize) -> &str {
    let total = text.chars().count();
    if total <= max_chars {
        return text;
    }
    let skip = total - max_chars;
    let byte_idx = text
        .char_indices()
        .nth(skip)
        .map_or(text.len(), |(idx, _)| idx);
    &text[byte_idx..]
}

fn prefix_chars(text: &str, max_chars: usize) -> &str {
    let byte_idx = text
        .char_indices()
        .nth(max_chars)
        .map_or(text.len(), |(idx, _)| idx);
    &text[..byte_idx]
}

/// Joins an overlapping preview window's transcript onto `existing`, deduplicating the longest
/// matching word seam of length `2..=max_overlap_words` while always keeping at least one newly
/// recognized word from `chunk_text`.
///
/// Faithfully matches `services/streaming_transcriber.py::append_preview_text` and
/// `fv::speech::append_preview_text` (`window_preview.cpp`).
#[must_use]
pub fn append_preview_text(existing: &str, chunk_text: &str, max_overlap_words: usize) -> String {
    let existing = crate::trim_py(existing);
    let mut chunk = crate::trim_py(chunk_text);
    if chunk.is_empty() {
        return existing.to_owned();
    }
    if existing.is_empty() {
        return chunk.to_owned();
    }

    if max_overlap_words >= 2 {
        let tail_slice = suffix_chars(existing, LOOKBACK_CHARS);
        let head_slice = prefix_chars(chunk, LOOKBACK_CHARS);
        let tail_words = extract_preview_words(tail_slice);
        let head_words = extract_preview_words(head_slice);

        // Always preserve at least one newly recognized word so an intentional repetition is not
        // completely erased.
        let max_k = max_overlap_words
            .min(tail_words.len())
            .min(head_words.len().saturating_sub(1));

        for k in (2..=max_k).rev() {
            let tail_start = tail_words.len() - k;
            let matches =
                (0..k).all(|i| tail_words[tail_start + i].normalized == head_words[i].normalized);
            if matches {
                let cut_byte = head_words[k].byte_start;
                chunk = crate::trim_py(&chunk[cut_byte..]);
                break;
            }
        }
    }

    format!("{existing} {chunk}")
}

/// Filters common ASR silence-hallucination artifacts (such as `[BLANK_AUDIO]`, `(silence)`,
/// `[MUSIC]`) and pathological 6x+ identical short-phrase repetition loops from live preview text.
///
/// Preserves legitimate natural speech and normal 2-3x repetitions (such as `"yes yes"`).
#[must_use]
pub fn filter_preview_hallucination(text: &str) -> String {
    let trimmed = crate::trim_py(text);
    if trimmed.is_empty() {
        return String::new();
    }

    let lower = trimmed.to_ascii_lowercase();
    const ARTIFACTS: &[&str] = &[
        "[blank_audio]",
        "(blank audio)",
        "[silence]",
        "(silence)",
        "[music]",
        "(music)",
        "[applause]",
        "(applause)",
        "[no speech]",
    ];
    if ARTIFACTS.contains(&lower.as_str()) {
        return String::new();
    }

    // Detect pathological repetition loops (e.g. a 1..=3 word unit repeated >= 6 consecutive times
    // covering the whole chunk).
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.len() >= 6 {
        let normalized: Vec<String> = words.iter().map(|w| normalize_word_token(w)).collect();
        for unit_len in 1..=3 {
            if normalized.len() >= unit_len * 6 && normalized.len().is_multiple_of(unit_len) {
                let unit = &normalized[..unit_len];
                if !unit.iter().all(String::is_empty)
                    && normalized.chunks(unit_len).all(|chunk| chunk == unit)
                {
                    return String::new();
                }
            }
        }
    }

    trimmed.to_owned()
}

/// Canonical cache/matching key for an incremental dictation session's recognition context
/// (`services/incremental_dictation.py::_context_key`).
///
/// A `None` context and an empty context (`language = ""`, `phrases = []`) produce identical keys.
#[must_use]
pub fn recognition_context_key(
    language: Option<&str>,
    phrases: Option<&[String]>,
) -> (String, Vec<String>) {
    match (language, phrases) {
        (None, None) => (String::new(), Vec::new()),
        (lang, ph) => (
            lang.unwrap_or_default().to_owned(),
            ph.map(<[String]>::to_vec).unwrap_or_default(),
        ),
    }
}

#[derive(Clone, Copy, Default)]
struct Complex64 {
    re: f64,
    im: f64,
}

impl Complex64 {
    const fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    fn add(self, rhs: Self) -> Self {
        Self::new(self.re + rhs.re, self.im + rhs.im)
    }

    fn sub(self, rhs: Self) -> Self {
        Self::new(self.re - rhs.re, self.im - rhs.im)
    }

    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.re * rhs.re - self.im * rhs.im,
            self.re * rhs.im + self.im * rhs.re,
        )
    }

    fn conj(self) -> Self {
        Self::new(self.re, -self.im)
    }
}

/// In-place iterative radix-2 Cooley-Tukey FFT (`buf.len()` must be a power of 2).
fn fft_pow2_in_place(buf: &mut [Complex64], inverse: bool) {
    let n = buf.len();
    debug_assert!(n.is_power_of_two());
    if n <= 1 {
        return;
    }

    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    let sign = if inverse { 1.0_f64 } else { -1.0_f64 };
    let mut len = 2usize;
    while len <= n {
        let half = len / 2;
        let angle = sign * 2.0 * std::f64::consts::PI / (len as f64);
        let wlen = Complex64::new(angle.cos(), angle.sin());
        let mut i = 0usize;
        while i < n {
            let mut w = Complex64::new(1.0, 0.0);
            for k in 0..half {
                let u = buf[i + k];
                let v = buf[i + k + half].mul(w);
                buf[i + k] = u.add(v);
                buf[i + k + half] = u.sub(v);
                w = w.mul(wlen);
            }
            i += len;
        }
        len <<= 1;
    }

    if inverse {
        let inv_n = 1.0 / (n as f64);
        for c in buf.iter_mut() {
            c.re *= inv_n;
            c.im *= inv_n;
        }
    }
}

/// Arbitrary-length complex FFT using radix-2 for powers of two and Bluestein's chirp-z algorithm
/// for composite or prime lengths (e.g. 2039, 4093).
fn fft_arbitrary(input: &[Complex64], inverse: bool) -> Vec<Complex64> {
    let n = input.len();
    if n <= 1 {
        return input.to_vec();
    }
    if n.is_power_of_two() {
        let mut buf = input.to_vec();
        fft_pow2_in_place(&mut buf, inverse);
        return buf;
    }

    let m = (2 * n - 1).next_power_of_two();
    let sign = if inverse { 1.0_f64 } else { -1.0_f64 };
    let two_n = 2 * n;

    let mut chirp = Vec::with_capacity(n);
    for k in 0..n {
        let k2_mod = ((k as u128) * (k as u128) % (two_n as u128)) as f64;
        let angle = sign * std::f64::consts::PI * k2_mod / (n as f64);
        chirp.push(Complex64::new(angle.cos(), angle.sin()));
    }

    let mut a = vec![Complex64::default(); m];
    let mut b = vec![Complex64::default(); m];
    for k in 0..n {
        a[k] = input[k].mul(chirp[k]);
    }
    b[0] = chirp[0].conj();
    for k in 1..n {
        let c = chirp[k].conj();
        b[k] = c;
        b[m - k] = c;
    }

    fft_pow2_in_place(&mut a, false);
    fft_pow2_in_place(&mut b, false);
    for k in 0..m {
        a[k] = a[k].mul(b[k]);
    }
    fft_pow2_in_place(&mut a, true);

    let scale = if inverse { 1.0 / (n as f64) } else { 1.0 };
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let v = a[k].mul(chirp[k]);
        out.push(Complex64::new(v.re * scale, v.im * scale));
    }
    out
}

/// Resamples a mono `f32` signal to `num_samples` using Fourier-domain resampling with exact
/// `scipy.signal.resample` / `numpy.fft.rfft`+`irfft` Nyquist handling (`services/streaming_transcriber.py::fft_resample`).
///
/// Returns [`EngineError::InvalidInput`] when `samples` is empty or `num_samples == 0`.
pub fn fft_resample(samples: &[f32], num_samples: usize) -> Result<Vec<f32>, EngineError> {
    let n_in = samples.len();
    if n_in == 0 || num_samples == 0 {
        return Err(EngineError::InvalidInput(
            "fft_resample requires non-empty input and num_samples > 0".to_owned(),
        ));
    }
    if n_in == num_samples {
        return Ok(samples.to_vec());
    }

    let input: Vec<Complex64> = samples
        .iter()
        .map(|&s| Complex64::new(f64::from(s), 0.0))
        .collect();
    let spectrum = fft_arbitrary(&input, false);

    let mut target = vec![Complex64::default(); num_samples];
    let n_min = n_in.min(num_samples);
    let pos_limit = (n_min - 1) / 2;
    target[0] = spectrum[0];
    for k in 1..=pos_limit {
        target[k] = spectrum[k];
        target[num_samples - k] = spectrum[n_in - k];
    }

    if n_min.is_multiple_of(2) {
        let nyq = n_min / 2;
        if num_samples > n_in {
            let half = Complex64::new(spectrum[nyq].re * 0.5, spectrum[nyq].im * 0.5);
            target[nyq] = half;
            target[num_samples - nyq] = half.conj();
        } else {
            // Downsampling to even length: combine +nyq and -nyq into the single real Nyquist bin.
            let combined = spectrum[nyq].add(spectrum[n_in - nyq]);
            target[nyq] = Complex64::new(combined.re, 0.0);
        }
    }

    let time = fft_arbitrary(&target, true);
    let scale = (num_samples as f64) / (n_in as f64);
    Ok(time.into_iter().map(|c| (c.re * scale) as f32).collect())
}

/// Raw interleaved PCM buffer passed to [`prepare_preview_audio`].
#[derive(Debug, Clone, Copy)]
pub enum PreviewAudioInput<'a> {
    Int16(&'a [i16]),
    Float32(&'a [f32]),
}

/// Converts interleaved `int16` or `float32` PCM at `sample_rate` into 16 kHz mono `float32`
/// ready for live-preview decoding (`services/streaming_transcriber.py::prepare_preview_audio`).
///
/// Returns `None` when the buffer is empty, `channels == 0`, `sample_rate == 0`, or resampling
/// truncates to zero 16 kHz samples (`int(frames * 16000 / sample_rate) == 0`).
#[must_use]
pub fn prepare_preview_audio(
    input: PreviewAudioInput<'_>,
    channels: usize,
    sample_rate: u32,
) -> Option<Vec<f32>> {
    if channels == 0 || sample_rate == 0 {
        return None;
    }
    let mono: Vec<f32> = match input {
        PreviewAudioInput::Int16(data) => {
            let frames = data.len() / channels;
            if frames == 0 {
                return None;
            }
            if channels == 1 {
                data.iter().map(|&s| f32::from(s) / 32768.0_f32).collect()
            } else {
                let inv_ch = 1.0_f32 / (channels as f32);
                (0..frames)
                    .map(|f| {
                        let base = f * channels;
                        let sum: f32 = data[base..base + channels]
                            .iter()
                            .map(|&s| f32::from(s) / 32768.0_f32)
                            .sum();
                        sum * inv_ch
                    })
                    .collect()
            }
        }
        PreviewAudioInput::Float32(data) => {
            let frames = data.len() / channels;
            if frames == 0 {
                return None;
            }
            if channels == 1 {
                data.to_vec()
            } else {
                let inv_ch = 1.0_f32 / (channels as f32);
                (0..frames)
                    .map(|f| {
                        let base = f * channels;
                        let sum: f32 = data[base..base + channels].iter().copied().sum();
                        sum * inv_ch
                    })
                    .collect()
            }
        }
    };

    if sample_rate == TARGET_SAMPLE_RATE {
        return Some(mono);
    }

    let target_len =
        ((mono.len() as f64) * f64::from(TARGET_SAMPLE_RATE) / f64::from(sample_rate)) as usize;
    if target_len == 0 {
        return None;
    }
    fft_resample(&mono, target_len).ok()
}

struct ActiveSession {
    native: Option<NativePreview>,
    window_backend: Option<(Arc<dyn SpeechBackend>, u64)>,
    native_snapshot: Option<PreviewSnapshot>,
    session_id: u64,
    recording_id: String,
    running: bool,
    stop_requested: bool,
    discarded: bool,
    in_flight: bool,
    in_flight_audio: Vec<f32>,
    waiter: Option<mpsc::Sender<()>>,
    in_flight_had_overlap: bool,
    dropped_gap: bool,
    gathered: Vec<f32>,
    overlap_tail: Vec<f32>,
    last_chunk_text: String,
    joined_text: String,
    stabilizer: PrefixStabilizer,
    chunk_count: usize,
    finalized: bool,
}

/// The undecoded suffix of one recording. A real transcription can preempt
/// the speculative window on the scheduler, even after capture has stopped.
struct PreviewTail {
    interrupted: Vec<f32>,
    pending: Vec<f32>,
    gap: bool,
    overlap: Vec<f32>,
    previous_had_words: bool,
    text: String,
}

impl ActiveSession {
    fn take_tail(&mut self) -> PreviewTail {
        PreviewTail {
            interrupted: std::mem::take(&mut self.in_flight_audio),
            pending: std::mem::take(&mut self.gathered),
            gap: self.dropped_gap,
            overlap: std::mem::take(&mut self.overlap_tail),
            previous_had_words: !self.last_chunk_text.is_empty(),
            text: self.joined_text.clone(),
        }
    }
}

impl PreviewTail {
    fn decode(
        &mut self,
        config: &StreamingConfig,
        mut decode: impl FnMut(Vec<f32>) -> Result<String, EngineError>,
    ) -> Result<(), EngineError> {
        let interrupted = std::mem::take(&mut self.interrupted);
        if !interrupted.is_empty() {
            self.decode_window(&interrupted, config, &mut decode)?;
        }
        if self.gap {
            self.overlap.clear();
        }
        let pending = std::mem::take(&mut self.pending);
        for chunk in pending.chunks(config.chunk_samples()) {
            self.decode_window(chunk, config, &mut decode)?;
        }
        Ok(())
    }

    fn decode_window(
        &mut self,
        chunk: &[f32],
        config: &StreamingConfig,
        decode: &mut impl FnMut(Vec<f32>) -> Result<String, EngineError>,
    ) -> Result<(), EngineError> {
        let words = if self.previous_had_words && !self.overlap.is_empty() {
            config.max_overlap_words()
        } else {
            0
        };
        let mut audio = std::mem::take(&mut self.overlap);
        audio.extend_from_slice(chunk);
        self.overlap = chunk[chunk.len().saturating_sub(config.overlap_samples())..].to_vec();
        self.previous_had_words = false;
        if audible(&audio) {
            let text = filter_preview_hallucination(&decode(audio)?);
            if !text.is_empty() {
                self.text = append_preview_text(&self.text, &text, words);
                self.previous_had_words = true;
            }
        }
        Ok(())
    }
}

/// Deterministic state machine for windowed live-preview transcription with strict per-recording
/// ownership isolation.
pub struct StreamingPreviewMachine {
    config: StreamingConfig,
    next_session_id: u64,
    active: Option<ActiveSession>,
    /// Recordings whose preview start was refused (they have NO preview to fall back on).
    refused_recordings: HashSet<String>,
    /// Per-recording fallback preview text keyed by owning `recording_id`, ensuring a refused
    /// recording can never read or clobber a previous recording's fallback text.
    fallbacks_by_recording: HashMap<String, String>,
}

impl StreamingPreviewMachine {
    #[must_use]
    pub fn new(config: StreamingConfig) -> Self {
        Self {
            config,
            next_session_id: 1,
            active: None,
            refused_recordings: HashSet::new(),
            fallbacks_by_recording: HashMap::new(),
        }
    }

    #[must_use]
    pub fn config(&self) -> &StreamingConfig {
        &self.config
    }

    /// Returns `true` if a preview session is actively following a recording.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.active.as_ref().is_some_and(|s| s.running)
    }

    /// Returns `true` if a preview window decode is currently in flight.
    #[must_use]
    pub fn is_decoding(&self) -> bool {
        self.active.as_ref().is_some_and(|s| s.in_flight)
    }

    /// Returns the `recording_id` that currently owns the active session, if any.
    #[must_use]
    pub fn active_recording_id(&self) -> Option<&str> {
        self.active.as_ref().map(|s| s.recording_id.as_str())
    }

    /// Starts live preview for `recording_id`.
    ///
    /// If an earlier recording is still running or still has an in-flight window decode, this
    /// recording is refused ([`PreviewStartOutcome::RefusedPreviousActive`]) and recorded as
    /// having no preview ownership so it cannot fall back to the earlier recording's text.
    pub fn start_recording(&mut self, recording_id: impl Into<String>) -> PreviewStartOutcome {
        let recording_id = recording_id.into();
        if let Some(existing) = &self.active
            && (existing.running || existing.in_flight)
        {
            self.refused_recordings.insert(recording_id);
            return PreviewStartOutcome::RefusedPreviousActive {
                active_recording_id: existing.recording_id.clone(),
            };
        }

        // Preserve any previous session's fallback text under its own recording_id before
        // starting the new session.
        if let Some(prev) = self.active.take()
            && !prev.discarded
            && !prev.joined_text.trim().is_empty()
        {
            self.fallbacks_by_recording
                .insert(prev.recording_id, prev.joined_text.trim().to_owned());
        }

        self.refused_recordings.remove(&recording_id);
        let session_id = self.next_session_id;
        self.next_session_id += 1;

        self.active = Some(ActiveSession {
            native: None,
            window_backend: None,
            native_snapshot: None,
            session_id,
            recording_id,
            running: true,
            stop_requested: false,
            discarded: false,
            in_flight: false,
            in_flight_audio: Vec::new(),
            waiter: None,
            in_flight_had_overlap: false,
            dropped_gap: false,
            gathered: Vec::new(),
            overlap_tail: Vec::new(),
            last_chunk_text: String::new(),
            joined_text: String::new(),
            stabilizer: PrefixStabilizer::new(self.config.stability_agreement_n),
            chunk_count: 0,
            finalized: false,
        });

        PreviewStartOutcome::Started { session_id }
    }

    /// Prefer the active local or paired engine's stream when available. The ordinary
    /// window decoder remains the default for every other engine.
    pub fn start_live(
        machine: &Arc<Mutex<Self>>,
        recording_id: &str,
        chunk_duration_s: f64,
        backend: Option<Arc<dyn SpeechBackend>>,
        publish: impl Fn(PreviewSnapshot) + Send + 'static,
    ) {
        let mut preview = machine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let PreviewStartOutcome::Started { session_id } = preview.start_recording(recording_id)
        else {
            return;
        };
        // Only the session that acquired ownership can change the window cadence.
        if chunk_duration_s.is_finite() && chunk_duration_s > 0.0 {
            preview.config.chunk_duration_s = chunk_duration_s;
        }
        let (Some(backend), Some(session)) = (backend, preview.active.as_mut()) else {
            return;
        };
        let weak = Arc::downgrade(machine);
        session.native = NativePreview::start(backend.clone(), move |update| {
            let Some(machine) = weak.upgrade() else {
                return;
            };
            let snap = machine
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .on_native_update(session_id, update);
            if let Some(snapshot) = snap {
                publish(snapshot);
            }
        });
        if session.native.is_none() {
            let generation = backend.runtime_info().generation;
            session.window_backend = Some((backend, generation));
        }
    }

    fn on_native_update(&mut self, id: u64, update: StreamUpdate) -> Option<PreviewSnapshot> {
        let s = self.active.as_mut()?;
        if s.session_id != id || !s.running || s.stop_requested || s.discarded {
            return None;
        }
        // The native decoder already decides which prefix is stable. Reapplying
        // window overlap matching here would duplicate partial words on revision.
        let text = update.display();
        // The overlay places a space between the two spans. If the
        // native seam cuts a word, keep that whole word tentative.
        let seam =
            if update.tentative.is_empty() || update.tentative.starts_with(char::is_whitespace) {
                update.committed.len()
            } else {
                update.committed.rfind(char::is_whitespace).unwrap_or(0)
            };
        let (stable, rest) = update.committed.split_at(seam);
        let snapshot = PreviewSnapshot {
            recording_id: s.recording_id.clone(),
            session_id: id,
            stable_prefix: stable.trim().to_owned(),
            hypothesis_tail: format!("{rest}{}", update.tentative).trim().to_owned(),
            full_text: text.clone(),
            emit_to_ui: true,
            is_final: update.is_final,
        };
        self.fallbacks_by_recording
            .insert(s.recording_id.clone(), text);
        s.native_snapshot = Some(snapshot.clone());
        Some(snapshot)
    }

    /// Detach after the recorder drains. Finish outside the lock so the
    /// preview worker can deliver its last revision without a deadlock.
    pub fn take_native(&mut self, recording_id: &str) -> Option<NativePreview> {
        let session = self.active.as_mut()?;
        if session.recording_id != recording_id || !session.running {
            return None;
        }
        session.native.take()
    }

    /// Appends 16 kHz mono PCM samples for `recording_id`.
    ///
    /// Returns `Some(PreviewWindow)` when enough new audible audio has accumulated and no window
    /// is currently in flight. Audio for a refused or non-owning recording is ignored.
    pub fn push_audio(&mut self, recording_id: &str, samples_16k: &[f32]) -> Option<PreviewWindow> {
        let session = self.active.as_mut()?;
        if session.recording_id != recording_id
            || !session.running
            || session.stop_requested
            || session.discarded
        {
            return None;
        }

        if let Some(native) = &mut session.native {
            native.feed(samples_16k);
            return None;
        }
        session.gathered.extend_from_slice(samples_16k);

        let max_buf = self.config.max_buffered_samples();
        if session.in_flight {
            if session.gathered.len() > max_buf {
                let excess = session.gathered.len() - max_buf;
                session.gathered.drain(..excess);
                session.dropped_gap = true;
            }
            return None;
        }

        self.try_take_next_window()
    }

    fn try_take_next_window(&mut self) -> Option<PreviewWindow> {
        let chunk_samples = self.config.chunk_samples();
        let overlap_samples = self.config.overlap_samples();
        let session = self.active.as_mut()?;

        if !session.running || session.stop_requested || session.discarded || session.in_flight {
            return None;
        }
        if session.gathered.len() < chunk_samples {
            return None;
        }

        if session.dropped_gap {
            // Audio was dropped while a prior window decoded; do not splice non-contiguous tail.
            session.overlap_tail.clear();
            session.last_chunk_text.clear();
            session.dropped_gap = false;
        }

        let new_audio: Vec<f32> = session.gathered.drain(..chunk_samples).collect();
        let has_overlap = !session.overlap_tail.is_empty();
        let mut combined = Vec::with_capacity(session.overlap_tail.len() + new_audio.len());
        combined.extend_from_slice(&session.overlap_tail);
        combined.extend_from_slice(&new_audio);

        if !audible(&combined) {
            session.overlap_tail =
                new_audio[new_audio.len().saturating_sub(overlap_samples)..].to_vec();
            session.last_chunk_text.clear();
            session.chunk_count += 1;
            return None;
        }

        let new_audio_samples = new_audio.len();
        session.in_flight = true;
        session.in_flight_audio = new_audio;
        session.in_flight_had_overlap = has_overlap;

        Some(PreviewWindow {
            session_id: session.session_id,
            recording_id: session.recording_id.clone(),
            samples: combined,
            new_audio_samples,
            has_overlap,
        })
    }

    /// Feeds the decoded text of an in-flight [`PreviewWindow`] back into the state machine.
    ///
    /// Stale or discarded window results are safely ignored. When another full window was buffered
    /// while this one decoded, the caller can immediately poll [`Self::poll_next_window`].
    pub fn on_window_decoded(
        &mut self,
        session_id: u64,
        chunk_text: &str,
    ) -> Option<PreviewSnapshot> {
        let max_overlap = self.config.max_overlap_words();
        let overlap_samples = self.config.overlap_samples();
        let session = self.active.as_mut()?;
        if session.session_id != session_id || !session.in_flight {
            return None;
        }
        session.in_flight = false;
        session.waiter = None;

        if session.discarded {
            session.in_flight_audio.clear();
            return None;
        }

        let overlap_words = if session.in_flight_had_overlap && !session.last_chunk_text.is_empty()
        {
            max_overlap
        } else {
            0
        };
        let cleaned = filter_preview_hallucination(chunk_text);
        let audio = std::mem::take(&mut session.in_flight_audio);
        session.overlap_tail = audio[audio.len().saturating_sub(overlap_samples)..].to_vec();
        session.chunk_count += 1;

        if cleaned.is_empty() {
            session.last_chunk_text.clear();
            return None;
        }

        session.joined_text = append_preview_text(&session.joined_text, &cleaned, overlap_words);
        session.last_chunk_text = cleaned;

        let (stable_prefix, hypothesis_tail) =
            session.stabilizer.update_hypothesis(&session.joined_text);
        let full_text = join_prefix_and_tail(&stable_prefix, &hypothesis_tail);

        if !full_text.is_empty() {
            self.fallbacks_by_recording
                .insert(session.recording_id.clone(), full_text.clone());
        }

        Some(PreviewSnapshot {
            recording_id: session.recording_id.clone(),
            session_id: session.session_id,
            stable_prefix,
            hypothesis_tail,
            full_text,
            emit_to_ui: !session.stop_requested,
            is_final: false,
        })
    }

    /// Feeds a full cumulative window hypothesis directly (for native streaming or sliding-window
    /// backends that re-decode from the start of an utterance) to update `stable_prefix` vs
    /// `hypothesis_tail`.
    pub fn on_hypothesis_update(
        &mut self,
        session_id: u64,
        cumulative_text: &str,
    ) -> Option<PreviewSnapshot> {
        let session = self.active.as_mut()?;
        if session.session_id != session_id || session.discarded {
            return None;
        }
        session.in_flight = false;
        session.in_flight_audio.clear();
        session.waiter = None;
        session.joined_text = cumulative_text.trim().to_owned();

        let (stable_prefix, hypothesis_tail) =
            session.stabilizer.update_hypothesis(&session.joined_text);
        let full_text = join_prefix_and_tail(&stable_prefix, &hypothesis_tail);

        if !full_text.is_empty() {
            self.fallbacks_by_recording
                .insert(session.recording_id.clone(), full_text.clone());
        }

        Some(PreviewSnapshot {
            recording_id: session.recording_id.clone(),
            session_id: session.session_id,
            stable_prefix,
            hypothesis_tail,
            full_text,
            emit_to_ui: !session.stop_requested,
            is_final: false,
        })
    }

    /// Marks an in-flight window as failed/canceled so future windows are not permanently blocked.
    pub fn on_window_failed(&mut self, session_id: u64) {
        if let Some(session) = self.active.as_mut()
            && session.session_id == session_id
        {
            session.in_flight = false;
            session.waiter = None;
            if !session.stop_requested {
                session.in_flight_audio.clear();
                session.overlap_tail.clear();
                session.last_chunk_text.clear();
            }
        }
    }

    /// Pulls the next queued window if enough audio accumulated while a previous window decoded.
    pub fn poll_next_window(&mut self) -> Option<PreviewWindow> {
        self.try_take_next_window()
    }

    /// Stops live preview for `recording_id`.
    ///
    /// Enforces `differences.md`:
    /// - `a04-refused-stop-ends-preview`: stopping the owning recording (even if its final job
    ///   claim is refused as busy!) always stops live preview so the next recording can start its
    ///   own preview cleanly.
    /// - `a04-refused-preview-no-fallback`: stopping a recording whose preview start was refused
    ///   returns `owned_preview = false`, empty `text_so_far`, and leaves the previous recording's
    ///   fallback text untouched.
    pub fn stop_recording(&mut self, recording_id: &str) -> StopPreviewOutcome {
        if self.refused_recordings.contains(recording_id) {
            // Do not read or wipe the previous recording's fallback text.
            // If an orphaned earlier session is somehow still marked `running`, stop its tape
            // following so future recordings are not locked out, while keeping its fallback intact.
            let mut stopped_orphan = false;
            if let Some(active) = self.active.as_mut()
                && active.running
            {
                active.running = false;
                active.native = None;
                active.stop_requested = true;
                stopped_orphan = true;
            }
            return StopPreviewOutcome {
                preview_stopped: stopped_orphan,
                text_so_far: String::new(),
                owned_preview: false,
            };
        }

        let Some(session) = self.active.as_mut() else {
            return StopPreviewOutcome {
                preview_stopped: false,
                text_so_far: String::new(),
                owned_preview: false,
            };
        };
        if session.recording_id != recording_id {
            return StopPreviewOutcome {
                preview_stopped: false,
                text_so_far: String::new(),
                owned_preview: false,
            };
        }

        let was_running = session.running;
        session.running = false;
        session.stop_requested = true;

        session.native = None;
        let text = session.native_snapshot.as_ref().map_or_else(
            || session.stabilizer.full_text(),
            |snap| snap.full_text.clone(),
        );
        if !text.is_empty() {
            self.fallbacks_by_recording
                .insert(session.recording_id.clone(), text.clone());
        }

        StopPreviewOutcome {
            preview_stopped: was_running,
            text_so_far: text,
            owned_preview: true,
        }
    }

    /// Complete a stopped window preview only after the final recognition returned
    /// no words. Never wait on the decoder while holding the capture mutex.
    pub fn finish_empty_result(
        machine: &Mutex<Self>,
        recording_id: &str,
        decode: impl FnMut(Vec<f32>) -> Result<String, EngineError>,
    ) -> Option<String> {
        Self::finish_with_timeout(machine, recording_id, Duration::from_secs(5), decode)
    }

    fn finish_with_timeout(
        machine: &Mutex<Self>,
        recording_id: &str,
        timeout: Duration,
        decode: impl FnMut(Vec<f32>) -> Result<String, EngineError>,
    ) -> Option<String> {
        let lock = || {
            machine
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let mut state = lock();
        let session = state.active.as_mut()?;
        if session.recording_id != recording_id || !session.stop_requested || session.discarded {
            return None;
        }
        let id = session.session_id;
        if session.in_flight {
            let (tx, rx) = mpsc::channel();
            session.waiter = Some(tx);
            drop(state);
            // The sender is dropped on completion, cancellation or release.
            let _ = rx.recv_timeout(timeout);
            state = lock();
            let session = state.active.as_ref()?;
            if session.session_id != id || session.discarded {
                return None;
            }
            if session.in_flight {
                // The deadline expired. Detach the late worker and its queued
                // samples so its result cannot replace the displayed fallback.
                let text = session.stabilizer.full_text();
                state.release_recording(recording_id);
                return Some(text);
            }
        }
        let config = state.config.clone();
        let session = state.active.as_mut()?;
        if session.finalized || session.native_snapshot.is_some() {
            return state.current_snapshot().map(|s| s.full_text);
        }
        let source = session.window_backend.clone();
        let mut tail = session.take_tail();
        drop(state);
        if let Some((backend, generation)) = source
            && backend.runtime_info().generation != generation
        {
            return Some(tail.text);
        }
        if let Err(err) = tail.decode(&config, decode) {
            tracing::warn!("Cannot finish the stopped preview: {err}");
        }
        let mut state = lock();
        let session = state.active.as_mut()?;
        if session.session_id != id || session.discarded {
            return None;
        }
        state.apply_tail(tail).map(|s| s.full_text)
    }

    /// Synchronous counterpart for callers that already own the stopped session.
    pub fn finalize_recording<F>(
        &mut self,
        recording_id: &str,
        mut decode_tail: F,
    ) -> Result<Option<PreviewSnapshot>, EngineError>
    where
        F: FnMut(&[f32]) -> Result<String, EngineError>,
    {
        if self.refused_recordings.contains(recording_id) {
            return Ok(None);
        }
        let Some(session) = self
            .active
            .as_mut()
            .filter(|s| s.recording_id == recording_id)
        else {
            return Ok(self
                .fallbacks_by_recording
                .get(recording_id)
                .map(|text| PreviewSnapshot {
                    recording_id: recording_id.to_owned(),
                    session_id: 0,
                    stable_prefix: text.clone(),
                    hypothesis_tail: String::new(),
                    full_text: text.clone(),
                    emit_to_ui: false,
                    is_final: true,
                }));
        };
        if session.discarded || session.in_flight || session.running {
            return Ok(None);
        }
        if session.finalized || session.native_snapshot.is_some() {
            return Ok(self.current_snapshot());
        }
        let mut tail = session.take_tail();
        let result = tail.decode(&self.config, |pcm| decode_tail(&pcm));
        let snapshot = self.apply_tail(tail);
        result.map(|_| snapshot)
    }

    fn apply_tail(&mut self, tail: PreviewTail) -> Option<PreviewSnapshot> {
        let session = self.active.as_mut()?;
        if session.joined_text != tail.text {
            session.joined_text = tail.text;
            session.stabilizer.update_hypothesis(&session.joined_text);
        }
        session.stabilizer.finalize();
        session.finalized = true;
        let snapshot = self.current_snapshot()?;
        if !snapshot.full_text.is_empty() {
            self.fallbacks_by_recording
                .insert(snapshot.recording_id.clone(), snapshot.full_text.clone());
        }
        Some(snapshot)
    }

    /// Once the caller has delivered the result or its fallback there is no
    /// further consumer for this recording's transcript or buffered audio.
    pub fn release_recording(&mut self, recording_id: &str) {
        if self.active_recording_id() == Some(recording_id) {
            self.active = None;
        }
        self.fallbacks_by_recording.remove(recording_id);
        self.refused_recordings.remove(recording_id);
    }

    /// Cancels and discards preview state for `recording_id` (only if `recording_id` owns it).
    pub fn cancel_recording(&mut self, recording_id: &str) {
        if let Some(session) = self.active.as_mut()
            && session.recording_id == recording_id
        {
            session.running = false;
            session.stop_requested = true;
            session.discarded = true;
            session.native = None;
            session.native_snapshot = None;
            session.in_flight = false;
            session.gathered.clear();
            session.in_flight_audio.clear();
            session.waiter = None;
            session.overlap_tail.clear();
            self.fallbacks_by_recording.remove(recording_id);
        }
    }

    /// Returns the stored fallback preview text strictly for `recording_id`, or `None` if that
    /// recording never had a preview (e.g. its preview start was refused).
    #[must_use]
    pub fn fallback_text_for(&self, recording_id: &str) -> Option<&str> {
        if self.refused_recordings.contains(recording_id) {
            return None;
        }
        self.fallbacks_by_recording
            .get(recording_id)
            .map(String::as_str)
    }

    /// Returns the current snapshot of the active session, if any.
    #[must_use]
    pub fn current_snapshot(&self) -> Option<PreviewSnapshot> {
        let session = self.active.as_ref()?;
        if session.discarded {
            return None;
        }
        if let Some(snapshot) = &session.native_snapshot {
            return Some(PreviewSnapshot {
                emit_to_ui: !session.stop_requested,
                ..snapshot.clone()
            });
        }
        let stable_prefix = session.stabilizer.stable_prefix();
        let hypothesis_tail = session.stabilizer.hypothesis_tail();
        let full_text = join_prefix_and_tail(&stable_prefix, &hypothesis_tail);
        Some(PreviewSnapshot {
            recording_id: session.recording_id.clone(),
            session_id: session.session_id,
            stable_prefix,
            hypothesis_tail,
            full_text,
            emit_to_ui: !session.stop_requested,
            is_final: session.finalized,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_revisions_keep_words_intact_and_expire_with_the_recording() {
        let mut m = StreamingPreviewMachine::new(StreamingConfig::default());
        let PreviewStartOutcome::Started { session_id } = m.start_recording("a") else {
            panic!()
        };
        let update = |tail: &str| StreamUpdate {
            committed: "The café serv".into(),
            tentative: tail.into(),
            ..Default::default()
        };
        let first = m.on_native_update(session_id, update("es tea")).unwrap();
        assert_eq!(first.stable_prefix, "The café");
        assert_eq!(first.hypothesis_tail, "serves tea");
        let next = m
            .on_native_update(session_id, update("ed coffee."))
            .unwrap();
        assert_eq!(next.full_text, "The café served coffee.");
        assert_eq!(m.stop_recording("a").text_so_far, next.full_text);
        assert!(
            m.on_native_update(session_id, update("es late text"))
                .is_none()
        );
        m.release_recording("a");
        assert!(m.current_snapshot().is_none());
        assert!(m.fallback_text_for("a").is_none());
        let _ = m.start_recording("b");
        assert!(
            m.on_native_update(session_id, update("es stale text"))
                .is_none()
        );
        assert!(m.stop_recording("b").text_so_far.is_empty());
    }

    #[test]
    fn append_preview_text_deduplicates_overlap_and_preserves_new_words() {
        // Deduplicates 2-word overlap case-insensitively with curly apostrophe normalization.
        let joined = append_preview_text("Hello there it’s a nice", "it's a nice morning today", 6);
        assert_eq!(joined, "Hello there it’s a nice morning today");

        // Single-word overlap is intentionally NOT stripped (ambiguous without timestamps).
        let single = append_preview_text("hello world", "world again", 6);
        assert_eq!(single, "hello world world again");

        // Wholly repeated phrase keeps at least one word (does not erase the chunk).
        let repeated = append_preview_text("very good", "very good", 6);
        assert_eq!(repeated, "very good very good");
    }

    #[test]
    fn prefix_stabilizer_promotes_agreed_prefix_and_keeps_hypothesis_tail() {
        let mut stab = PrefixStabilizer::new(2);

        let (p1, t1) = stab.update_hypothesis("the quick brown fox");
        assert_eq!(p1, "");
        assert_eq!(t1, "the quick brown fox");

        let (p2, t2) = stab.update_hypothesis("the quick brown dog jumps");
        assert_eq!(p2, "the quick brown");
        assert_eq!(t2, "dog jumps");

        let (p3, t3) = stab.update_hypothesis("the quick brown dog jumps over");
        assert_eq!(p3, "the quick brown dog jumps");
        assert_eq!(t3, "over");

        let (pf, tf) = stab.finalize();
        assert_eq!(pf, "the quick brown dog jumps over");
        assert_eq!(tf, "");
    }

    #[test]
    fn live_preview_respects_saved_duration_and_rejects_changes_from_refused_sessions() {
        let machine = Arc::new(Mutex::new(StreamingPreviewMachine::new(
            StreamingConfig::default(),
        )));
        StreamingPreviewMachine::start_live(&machine, "first", 0.5, None, |_| {});
        StreamingPreviewMachine::start_live(&machine, "busy", 2.0, None, |_| {});
        let mut preview = machine.lock().unwrap();
        assert!(preview.push_audio("first", &[0.2; 7_999]).is_none());
        assert!(preview.push_audio("first", &[0.2]).is_some());
    }

    #[test]
    fn refused_preview_has_no_fallback_and_preserves_previous_recording_fallback() {
        let mut machine = StreamingPreviewMachine::new(StreamingConfig {
            sample_rate: 16_000,
            chunk_duration_s: 1.0,
            overlap_s: 0.25,
            stability_agreement_n: 2,
            max_buffered_s: 3.0,
        });

        let start1 = machine.start_recording("rec-1");
        let session1 = match start1 {
            PreviewStartOutcome::Started { session_id } => session_id,
            other => panic!("expected started, got {other:?}"),
        };

        // Emit window 1 and leave it in flight.
        let audio = vec![0.2_f32; 16_000];
        let win1 = machine
            .push_audio("rec-1", &audio)
            .expect("should emit window 1");
        assert_eq!(win1.session_id, session1);
        assert!(machine.is_decoding());

        // Stop rec-1 while window 1 is still in flight.
        let stop1 = machine.stop_recording("rec-1");
        assert!(stop1.owned_preview);
        assert!(stop1.preview_stopped);

        // Start rec-2 while rec-1's window is STILL in flight -> refused!
        let start2 = machine.start_recording("rec-2");
        assert_eq!(
            start2,
            PreviewStartOutcome::RefusedPreviousActive {
                active_recording_id: "rec-1".to_owned(),
            }
        );

        // rec-1's late in-flight decode lands after stop -> stored as rec-1's fallback, NOT emitted to UI.
        let snap1 = machine
            .on_window_decoded(session1, "hello from first recording")
            .expect("late decode applies to rec-1");
        assert!(!snap1.emit_to_ui);
        assert_eq!(
            machine.fallback_text_for("rec-1"),
            Some("hello from first recording")
        );

        // `a04-refused-preview-no-fallback`: rec-2 has NO fallback and stopping rec-2 keeps rec-1's fallback!
        let stop2 = machine.stop_recording("rec-2");
        assert!(!stop2.owned_preview);
        assert!(stop2.text_so_far.is_empty());
        assert_eq!(machine.fallback_text_for("rec-2"), None);
        assert_eq!(
            machine
                .finalize_recording("rec-2", |_| Ok("should not run".to_owned()))
                .expect("finalize rec-2"),
            None
        );
        assert_eq!(
            machine.fallback_text_for("rec-1"),
            Some("hello from first recording")
        );
    }

    #[test]
    fn preempted_window_and_remaining_samples_are_recovered_in_order_once() {
        let mut m = StreamingPreviewMachine::new(StreamingConfig {
            max_buffered_s: 6.0,
            ..Default::default()
        });
        m.start_recording("a");
        let first = m.push_audio("a", &vec![0.1; 48000]).unwrap();
        m.on_window_decoded(first.session_id, "At the library");
        let second = m.push_audio("a", &vec![0.2; 48000]).unwrap();
        assert!(m.push_audio("a", &vec![0.3; 56000]).is_none());
        assert_eq!(m.stop_recording("a").text_so_far, "At the library");
        m.on_window_failed(second.session_id);
        let m = Mutex::new(m);
        let mut calls = Vec::new();
        let result = StreamingPreviewMachine::finish_empty_result(&m, "a", |pcm| {
            assert!(m.try_lock().is_ok(), "blocked capture during inference");
            calls.push((pcm.len(), pcm[0], pcm[12000]));
            Ok(["the library we met", "we met at noon", "at noon today."][calls.len() - 1].into())
        });
        assert_eq!(
            calls,
            [(60000, 0.1, 0.2), (60000, 0.2, 0.3), (20000, 0.3, 0.3)]
        );
        assert_eq!(
            result.as_deref(),
            Some("At the library we met at noon today.")
        );
        assert_eq!(
            StreamingPreviewMachine::finish_empty_result(&m, "a", |_| panic!("already finished")),
            result
        );
    }

    #[test]
    fn late_window_survives_stop_without_a_late_live_event() {
        let mut m = StreamingPreviewMachine::new(Default::default());
        m.start_recording("a");
        let window = m.push_audio("a", &vec![0.2; 56000]).unwrap();
        m.stop_recording("a");
        let m = Mutex::new(m);
        std::thread::scope(|scope| {
            let pending = scope.spawn(|| {
                StreamingPreviewMachine::finish_empty_result(&m, "a", |pcm| {
                    assert_eq!(pcm.len(), 20000);
                    Ok("very quiet".into())
                })
            });
            let start = std::time::Instant::now();
            while m.lock().unwrap().active.as_ref().unwrap().waiter.is_none() {
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::yield_now();
            }
            let result = m
                .lock()
                .unwrap()
                .on_window_decoded(window.session_id, "It was very")
                .unwrap();
            assert!(!result.emit_to_ui);
            // One matching word may be an intentional repetition. Python
            // only removes overlaps of two or more words.
            assert_eq!(
                pending.join().unwrap().as_deref(),
                Some("It was very very quiet")
            );
        });
    }

    #[test]
    fn preview_timeout_and_replacement_drop_stale_words() {
        let mut m = StreamingPreviewMachine::new(Default::default());
        m.start_recording("a");
        let first = m.push_audio("a", &vec![0.2; 48000]).unwrap();
        m.on_window_decoded(first.session_id, "First");
        let next = m.push_audio("a", &vec![0.3; 54000]).unwrap();
        m.stop_recording("a");
        let m = Mutex::new(m);
        let result = StreamingPreviewMachine::finish_with_timeout(&m, "a", Duration::ZERO, |_| {
            panic!("timeout")
        });
        assert_eq!(result.as_deref(), Some("First"));
        {
            let mut guard = m.lock().unwrap();
            assert!(guard.on_window_decoded(next.session_id, "stale").is_none());
            guard.start_recording("b");
            guard.push_audio("b", &[0.4; 1600]);
            guard.stop_recording("b");
        }
        assert!(
            StreamingPreviewMachine::finish_empty_result(&m, "b", |_| {
                let mut guard = m.lock().unwrap();
                guard.cancel_recording("b");
                guard.start_recording("c");
                Ok("stale".into())
            })
            .is_none()
        );
        assert_eq!(m.lock().unwrap().current_snapshot().unwrap().full_text, "");
    }

    #[test]
    fn dropped_audio_breaks_overlap_and_failed_or_silent_tails_preserve_prior_text() {
        for heard in [0., 0.3] {
            let mut m = StreamingPreviewMachine::new(Default::default());
            m.start_recording("a");
            let first = m.push_audio("a", &vec![0.1; 48000]).unwrap();
            m.push_audio("a", &vec![heard; 50000]);
            m.on_window_decoded(first.session_id, "Earlier words");
            m.stop_recording("a");
            let m = Mutex::new(m);
            let mut calls = 0;
            let result = StreamingPreviewMachine::finish_empty_result(&m, "a", |pcm| {
                calls += 1;
                assert_eq!(pcm.len(), 48000);
                assert_eq!(pcm[0], heard);
                Err(EngineError::Inference("failed".into()))
            });
            assert_eq!(calls, usize::from(heard != 0.));
            assert_eq!(result.as_deref(), Some("Earlier words"));
        }
    }

    #[test]
    fn windowed_preview_decodes_retained_tail_on_finalize() {
        let mut machine = StreamingPreviewMachine::new(StreamingConfig {
            sample_rate: 16_000,
            chunk_duration_s: 1.0,
            overlap_s: 0.25,
            stability_agreement_n: 2,
            max_buffered_s: 3.0,
        });

        let PreviewStartOutcome::Started { session_id } = machine.start_recording("rec-a") else {
            panic!("expected started");
        };

        // 1.0 s triggers window 1; extra 0.4 s stays gathered for finalize.
        let w1 = machine
            .push_audio("rec-a", &vec![0.15_f32; 22_400])
            .expect("window 1");
        assert_eq!(w1.new_audio_samples, 16_000);
        let snap = machine
            .on_window_decoded(session_id, "first part of sentence")
            .expect("snap");
        assert!(snap.emit_to_ui);

        let stop = machine.stop_recording("rec-a");
        assert!(stop.owned_preview);
        assert_eq!(stop.text_so_far, "first part of sentence");

        let finalized = machine
            .finalize_recording("rec-a", |tail| {
                // Includes 0.25s overlap + 0.4s remaining = 0.65s (10,400 samples)
                assert_eq!(tail.len(), 10_400);
                Ok("of sentence ends cleanly".to_owned())
            })
            .expect("finalize ok")
            .expect("has snapshot");
        assert!(finalized.is_final);
        assert!(finalized.hypothesis_tail.is_empty());
        assert_eq!(
            finalized.stable_prefix,
            "first part of sentence ends cleanly"
        );
    }

    #[test]
    fn silence_windows_skipped_and_stale_session_results_ignored() {
        let mut machine = StreamingPreviewMachine::new(StreamingConfig {
            sample_rate: 16_000,
            chunk_duration_s: 0.5,
            overlap_s: 0.1,
            stability_agreement_n: 2,
            max_buffered_s: 1.0,
        });

        let PreviewStartOutcome::Started { session_id: s1 } = machine.start_recording("rec-1")
        else {
            panic!("start rec-1");
        };

        // Pure silence produces no window to decode.
        assert!(machine.push_audio("rec-1", &vec![0.0_f32; 8_000]).is_none());
        assert!(!machine.is_decoding());

        // Stop rec-1 and start rec-2; a stale decode for s1 must be ignored.
        let _ = machine.stop_recording("rec-1");
        let PreviewStartOutcome::Started { session_id: s2 } = machine.start_recording("rec-2")
        else {
            panic!("start rec-2");
        };
        assert_ne!(s1, s2);
        assert!(machine.on_window_decoded(s1, "stale text").is_none());

        // Hypothesis stabilization across cumulative revisions.
        let h1 = machine
            .on_hypothesis_update(s2, "Open Whisper rocks")
            .expect("h1");
        assert_eq!(h1.stable_prefix, "");
        assert_eq!(h1.hypothesis_tail, "Open Whisper rocks");

        let h2 = machine
            .on_hypothesis_update(s2, "Open Whisper runs fast")
            .expect("h2");
        assert_eq!(h2.stable_prefix, "Open Whisper");
        assert_eq!(h2.hypothesis_tail, "runs fast");
        assert_eq!(h2.full_text, "Open Whisper runs fast");
    }
}
