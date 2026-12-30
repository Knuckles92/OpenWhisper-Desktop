//! Voice Activity Detection (VAD) and adaptive post-roll gating.
//!
//! Provides:
//! - [`AdaptiveVad`]: configurable energy + adaptive noise-floor VAD with
//!   speech-start confirmation, hangover, and silence-split boundaries for both
//!   live dictation and streaming chunking.
//! - [`PostRollGate`]: OpenWhisper's 121-bin dBFS histogram adaptive post-roll
//!   gate (`services/audio/recorder.py`, `src/recorder/post_roll.cpp`).

use crate::dsp::{
    LEVEL_HISTOGRAM_MAX_DB, LEVEL_HISTOGRAM_MIN_DB, TARGET_SAMPLE_RATE_HZ, block_level_db_f32,
};

// ---------------------------------------------------------------------------
// Adaptive Energy VAD
// ---------------------------------------------------------------------------

/// Configuration for [`AdaptiveVad`].
#[derive(Debug, Clone, PartialEq)]
pub struct VadConfig {
    /// Input audio sample rate in Hz (default `16_000`).
    pub sample_rate: u32,
    /// Analysis frame duration in milliseconds (default `20` ms).
    pub frame_ms: u32,
    /// Absolute minimum RMS energy (dBFS) required to classify a frame as speech.
    pub min_energy_dbfs: f64,
    /// Margin (dB) above the adaptive noise floor required to enter speech.
    pub speech_margin_db: f64,
    /// Margin (dB) above the adaptive noise floor required to remain in speech (hysteresis).
    pub silence_margin_db: f64,
    /// Initial adaptive noise floor estimate in dBFS.
    pub noise_floor_init_dbfs: f64,
    /// Slow adaptation rate when noise floor drifts upward during silence (`0.0..=1.0`).
    pub noise_floor_adapt_up: f64,
    /// Faster adaptation rate when background level drops below current floor (`0.0..=1.0`).
    pub noise_floor_adapt_down: f64,
    /// Upper clamp for the adaptive noise floor so sustained speech never saturates it.
    pub noise_floor_max_dbfs: f64,
    /// Consecutive speech duration (ms) required before confirming [`VadEvent::SpeechStart`].
    pub min_speech_ms: u32,
    /// Trailing silence duration (ms) tolerated before confirming [`VadEvent::SpeechEnd`].
    pub hangover_ms: u32,
    /// Sustained silence duration (ms) after speech before emitting [`VadEvent::SilenceSplit`].
    pub silence_split_ms: u32,
    /// Optional hard cap (ms) on continuous speech before emitting a forced split boundary.
    pub max_segment_ms: Option<u32>,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate: TARGET_SAMPLE_RATE_HZ,
            frame_ms: 20,
            min_energy_dbfs: -45.0,
            speech_margin_db: 10.0,
            silence_margin_db: 6.0,
            noise_floor_init_dbfs: -55.0,
            noise_floor_adapt_up: 0.02,
            noise_floor_adapt_down: 0.15,
            noise_floor_max_dbfs: -25.0,
            min_speech_ms: 100,
            hangover_ms: 300,
            silence_split_ms: 500,
            max_segment_ms: Some(30_000),
        }
    }
}

impl VadConfig {
    /// Number of samples in one analysis frame.
    #[must_use]
    pub fn frame_samples(&self) -> usize {
        (((u64::from(self.sample_rate) * u64::from(self.frame_ms)) / 1000) as usize).max(1)
    }

    fn ms_to_frames(&self, ms: u32) -> usize {
        if ms == 0 {
            return 0;
        }
        let frame_ms = self.frame_ms.max(1);
        ms.div_ceil(frame_ms) as usize
    }
}

/// Internal state of [`AdaptiveVad`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadState {
    Silence,
    SpeechPending,
    Speech,
    Hangover,
}

/// Reason a streaming chunk split boundary was emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitReason {
    /// A sustained silence pause followed active speech.
    SilencePause,
    /// Active speech reached `max_segment_ms`.
    MaxDuration,
}

/// Discrete state-machine transitions emitted by [`AdaptiveVad`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    /// Confirmed start of a speech utterance (at `sample_offset`).
    SpeechStart { sample_offset: u64 },
    /// Confirmed end of a speech utterance after hangover elapsed.
    SpeechEnd { start_sample: u64, end_sample: u64 },
    /// Safe split point for streaming chunking.
    SilenceSplit {
        split_sample: u64,
        reason: SplitReason,
    },
}

/// Result of processing a single VAD frame.
#[derive(Debug, Clone, PartialEq)]
pub struct VadFrameResult {
    pub is_speech: bool,
    pub state: VadState,
    pub level_dbfs: f64,
    pub noise_floor_dbfs: f64,
    pub events: Vec<VadEvent>,
}

/// A detected speech span in sample offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechSegment {
    pub start_sample: u64,
    pub end_sample: u64,
}

/// Energy + adaptive noise-floor VAD with speech-start, hangover, and silence-split tracking.
#[derive(Debug, Clone)]
pub struct AdaptiveVad {
    config: VadConfig,
    frame_samples: usize,
    min_speech_frames: usize,
    hangover_frames: usize,
    silence_split_frames: usize,
    max_segment_frames: Option<usize>,

    state: VadState,
    noise_floor_dbfs: f64,
    total_samples: u64,

    pending_speech_frames: usize,
    pending_start_sample: u64,
    speech_start_sample: u64,
    segment_start_sample: u64,
    active_speech_frames: usize,
    hangover_counter: usize,
    silence_after_speech_frames: usize,
    awaiting_silence_split: bool,

    carry: Vec<f32>,
}

impl AdaptiveVad {
    /// Construct a new VAD instance from `config`.
    #[must_use]
    pub fn new(config: VadConfig) -> Self {
        let frame_samples = config.frame_samples();
        let min_speech_frames = config.ms_to_frames(config.min_speech_ms).max(1);
        let hangover_frames = config.ms_to_frames(config.hangover_ms);
        let silence_split_frames = config.ms_to_frames(config.silence_split_ms).max(1);
        let max_segment_frames = config
            .max_segment_ms
            .map(|ms| config.ms_to_frames(ms).max(1));
        let noise_floor_dbfs = config
            .noise_floor_init_dbfs
            .clamp(LEVEL_HISTOGRAM_MIN_DB, config.noise_floor_max_dbfs);

        Self {
            config,
            frame_samples,
            min_speech_frames,
            hangover_frames,
            silence_split_frames,
            max_segment_frames,
            state: VadState::Silence,
            noise_floor_dbfs,
            total_samples: 0,
            pending_speech_frames: 0,
            pending_start_sample: 0,
            speech_start_sample: 0,
            segment_start_sample: 0,
            active_speech_frames: 0,
            hangover_counter: 0,
            silence_after_speech_frames: 0,
            awaiting_silence_split: false,
            carry: Vec::with_capacity(frame_samples),
        }
    }

    /// Current VAD state.
    #[must_use]
    pub fn state(&self) -> VadState {
        self.state
    }

    /// Current adaptive noise floor estimate (dBFS).
    #[must_use]
    pub fn noise_floor_dbfs(&self) -> f64 {
        self.noise_floor_dbfs
    }

    /// Total number of samples processed across complete frames.
    #[must_use]
    pub fn processed_samples(&self) -> u64 {
        self.total_samples
    }

    /// True if currently in confirmed `Speech` or `Hangover`.
    #[must_use]
    pub fn is_in_speech(&self) -> bool {
        matches!(self.state, VadState::Speech | VadState::Hangover)
    }

    /// Reset all state back to initial conditions.
    pub fn reset(&mut self) {
        self.state = VadState::Silence;
        self.noise_floor_dbfs = self
            .config
            .noise_floor_init_dbfs
            .clamp(LEVEL_HISTOGRAM_MIN_DB, self.config.noise_floor_max_dbfs);
        self.total_samples = 0;
        self.pending_speech_frames = 0;
        self.pending_start_sample = 0;
        self.speech_start_sample = 0;
        self.segment_start_sample = 0;
        self.active_speech_frames = 0;
        self.hangover_counter = 0;
        self.silence_after_speech_frames = 0;
        self.awaiting_silence_split = false;
        self.carry.clear();
    }

    /// Process an arbitrary slice of `f32` samples (buffering partial frames internally)
    /// and return all emitted [`VadEvent`]s.
    pub fn process_samples(&mut self, samples: &[f32]) -> Vec<VadEvent> {
        let mut all_events = Vec::new();
        if samples.is_empty() {
            return all_events;
        }

        let mut offset = 0;
        if !self.carry.is_empty() {
            let need = self.frame_samples - self.carry.len();
            let take = need.min(samples.len());
            self.carry.extend_from_slice(&samples[..take]);
            offset += take;
            if self.carry.len() == self.frame_samples {
                let frame = std::mem::take(&mut self.carry);
                let res = self.process_frame(&frame);
                all_events.extend(res.events);
            }
        }

        while offset + self.frame_samples <= samples.len() {
            let res = self.process_frame(&samples[offset..offset + self.frame_samples]);
            all_events.extend(res.events);
            offset += self.frame_samples;
        }

        if offset < samples.len() {
            self.carry.extend_from_slice(&samples[offset..]);
        }

        all_events
    }

    /// Process exactly one frame of `f32` samples and return frame diagnostics + events.
    pub fn process_frame(&mut self, frame: &[f32]) -> VadFrameResult {
        let frame_start = self.total_samples;
        let frame_len = frame.len() as u64;
        self.total_samples += frame_len;

        let level_dbfs = block_level_db_f32(frame);
        let enter_thresh = self
            .config
            .min_energy_dbfs
            .max(self.noise_floor_dbfs + self.config.speech_margin_db);
        let stay_thresh = self
            .config
            .min_energy_dbfs
            .max(self.noise_floor_dbfs + self.config.silence_margin_db);

        let is_active = match self.state {
            VadState::Silence | VadState::SpeechPending => level_dbfs >= enter_thresh,
            VadState::Speech | VadState::Hangover => level_dbfs >= stay_thresh,
        };

        let mut events = Vec::new();

        match self.state {
            VadState::Silence => {
                if is_active {
                    self.pending_speech_frames = 1;
                    self.pending_start_sample = frame_start;
                    if self.pending_speech_frames >= self.min_speech_frames {
                        self.enter_speech(frame_start, &mut events);
                    } else {
                        self.state = VadState::SpeechPending;
                    }
                } else {
                    self.update_noise_floor(level_dbfs);
                    if self.awaiting_silence_split {
                        self.silence_after_speech_frames += 1;
                        if self.silence_after_speech_frames >= self.silence_split_frames {
                            self.awaiting_silence_split = false;
                            events.push(VadEvent::SilenceSplit {
                                split_sample: self.total_samples,
                                reason: SplitReason::SilencePause,
                            });
                        }
                    }
                }
            }
            VadState::SpeechPending => {
                if is_active {
                    self.pending_speech_frames += 1;
                    if self.pending_speech_frames >= self.min_speech_frames {
                        let start = self.pending_start_sample;
                        self.enter_speech(start, &mut events);
                    }
                } else {
                    self.pending_speech_frames = 0;
                    self.state = VadState::Silence;
                    self.update_noise_floor(level_dbfs);
                }
            }
            VadState::Speech => {
                self.active_speech_frames += 1;
                if !is_active {
                    if self.hangover_frames == 0 {
                        self.finish_speech(self.total_samples, &mut events);
                    } else {
                        self.state = VadState::Hangover;
                        self.hangover_counter = 1;
                        self.silence_after_speech_frames = 1;
                    }
                } else {
                    self.check_max_segment(&mut events);
                }
            }
            VadState::Hangover => {
                self.active_speech_frames += 1;
                if is_active {
                    self.state = VadState::Speech;
                    self.hangover_counter = 0;
                    self.silence_after_speech_frames = 0;
                    self.check_max_segment(&mut events);
                } else {
                    self.hangover_counter += 1;
                    self.silence_after_speech_frames += 1;
                    if self.hangover_counter >= self.hangover_frames {
                        self.finish_speech(self.total_samples, &mut events);
                    }
                }
            }
        }

        VadFrameResult {
            is_speech: self.is_in_speech(),
            state: self.state,
            level_dbfs,
            noise_floor_dbfs: self.noise_floor_dbfs,
            events,
        }
    }

    /// Flush end-of-stream: processes any buffered partial frame and closes an open speech segment.
    pub fn flush(&mut self) -> Vec<VadEvent> {
        let mut events = Vec::new();
        if !self.carry.is_empty() {
            let tail = std::mem::take(&mut self.carry);
            events.extend(self.process_frame(&tail).events);
        }
        if matches!(self.state, VadState::Speech | VadState::Hangover) {
            events.push(VadEvent::SpeechEnd {
                start_sample: self.speech_start_sample,
                end_sample: self.total_samples,
            });
            self.state = VadState::Silence;
            self.active_speech_frames = 0;
            self.hangover_counter = 0;
            self.awaiting_silence_split = false;
        } else if self.state == VadState::SpeechPending {
            self.state = VadState::Silence;
            self.pending_speech_frames = 0;
        }
        events
    }

    fn enter_speech(&mut self, start_sample: u64, events: &mut Vec<VadEvent>) {
        self.state = VadState::Speech;
        self.speech_start_sample = start_sample;
        self.segment_start_sample = start_sample;
        self.active_speech_frames = self.pending_speech_frames;
        self.pending_speech_frames = 0;
        self.hangover_counter = 0;
        self.silence_after_speech_frames = 0;
        self.awaiting_silence_split = false;
        events.push(VadEvent::SpeechStart {
            sample_offset: start_sample,
        });
    }

    fn finish_speech(&mut self, end_sample: u64, events: &mut Vec<VadEvent>) {
        self.state = VadState::Silence;
        self.active_speech_frames = 0;
        self.hangover_counter = 0;
        events.push(VadEvent::SpeechEnd {
            start_sample: self.speech_start_sample,
            end_sample,
        });
        if self.silence_after_speech_frames >= self.silence_split_frames {
            self.awaiting_silence_split = false;
            events.push(VadEvent::SilenceSplit {
                split_sample: end_sample,
                reason: SplitReason::SilencePause,
            });
        } else {
            self.awaiting_silence_split = true;
        }
    }

    fn check_max_segment(&mut self, events: &mut Vec<VadEvent>) {
        if let Some(max_frames) = self.max_segment_frames
            && self.active_speech_frames >= max_frames
        {
            self.active_speech_frames = 0;
            self.segment_start_sample = self.total_samples;
            events.push(VadEvent::SilenceSplit {
                split_sample: self.total_samples,
                reason: SplitReason::MaxDuration,
            });
        }
    }

    fn update_noise_floor(&mut self, level_dbfs: f64) {
        let clamped = level_dbfs.clamp(LEVEL_HISTOGRAM_MIN_DB, self.config.noise_floor_max_dbfs);
        let alpha = if clamped < self.noise_floor_dbfs {
            self.config.noise_floor_adapt_down
        } else {
            self.config.noise_floor_adapt_up
        };
        self.noise_floor_dbfs = (1.0 - alpha) * self.noise_floor_dbfs + alpha * clamped;
        self.noise_floor_dbfs = self
            .noise_floor_dbfs
            .clamp(LEVEL_HISTOGRAM_MIN_DB, self.config.noise_floor_max_dbfs);
    }
}

/// The speech gate only needs to know whether a window contains one voice.
/// Stop at the first positive detection instead of scanning long uploads twice.
#[must_use]
pub fn contains_speech(samples: &[f32]) -> bool {
    let mut vad = AdaptiveVad::new(VadConfig::default());
    samples.chunks(1600).any(|chunk| {
        vad.process_samples(chunk)
            .iter()
            .any(|event| matches!(event, VadEvent::SpeechStart { .. }))
    })
}

/// Convenience helper: run [`AdaptiveVad`] over a buffer and collect all [`SpeechSegment`]s.
#[must_use]
pub fn detect_speech_segments(samples: &[f32], config: &VadConfig) -> Vec<SpeechSegment> {
    let mut vad = AdaptiveVad::new(config.clone());
    let mut events = vad.process_samples(samples);
    events.extend(vad.flush());
    events
        .into_iter()
        .filter_map(|ev| match ev {
            VadEvent::SpeechEnd {
                start_sample,
                end_sample,
            } => Some(SpeechSegment {
                start_sample,
                end_sample,
            }),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Adaptive Post-Roll Gate (ported from recorder.py / post_roll.cpp)
// ---------------------------------------------------------------------------

const HISTOGRAM_BINS: usize = (LEVEL_HISTOGRAM_MAX_DB - LEVEL_HISTOGRAM_MIN_DB) as usize + 1;
const NOISE_FLOOR_PERCENTILE: f64 = 10.0;
const SPEECH_LEVEL_PERCENTILE: f64 = 90.0;

/// Configuration for [`PostRollGate`], matching OpenWhisper's `POST_ROLL_*` settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PostRollConfig {
    /// Maximum post-roll duration in milliseconds (default `1200` ms).
    pub max_ms: u32,
    /// Enable adaptive quiet-tail early exit (default `true`).
    pub adaptive: bool,
    /// Consecutive quiet duration required after stop to end early (default `300` ms).
    pub quiet_ms: u32,
    /// Margin above noise floor (dB) considered quiet (default `12.0` dB).
    pub quiet_margin_db: f64,
    /// Headroom below speech level (dB) considered quiet even on noise-gated mics (default `30.0` dB).
    pub speech_headroom_db: f64,
    /// Minimum speech-to-floor SNR (dB) required to trust the adaptive threshold (default `20.0` dB).
    pub min_snr_db: f64,
    /// Minimum audio captured before stop (ms) required to trust the floor (default `500` ms).
    pub floor_min_ms: u32,
}

impl Default for PostRollConfig {
    fn default() -> Self {
        Self {
            max_ms: 1_200,
            adaptive: true,
            quiet_ms: 300,
            quiet_margin_db: 12.0,
            speech_headroom_db: 30.0,
            min_snr_db: 20.0,
            floor_min_ms: 500,
        }
    }
}

/// Decides when post-stop capture has gone quiet, using a constant-memory 121-bin dBFS histogram.
#[derive(Debug, Clone)]
pub struct PostRollGate {
    rate: u32,
    config: PostRollConfig,
    histogram: [u64; HISTOGRAM_BINS],
    frames_before_stop: u64,
    frames_after_stop: u64,
    quiet_frames: u64,
    quiet_frames_needed: u64,
    armed: bool,
    ended: bool,
    floor_db: Option<f64>,
    speech_db: Option<f64>,
    threshold_db: Option<f64>,
    fallback: String,
}

impl PostRollGate {
    /// Create a new gate for audio running at `rate` Hz.
    #[must_use]
    pub fn new(rate: u32, config: PostRollConfig) -> Self {
        Self {
            rate: rate.max(1),
            config,
            histogram: [0; HISTOGRAM_BINS],
            frames_before_stop: 0,
            frames_after_stop: 0,
            quiet_frames: 0,
            quiet_frames_needed: 0,
            armed: false,
            ended: false,
            floor_db: None,
            speech_db: None,
            threshold_db: None,
            fallback: String::new(),
        }
    }

    /// Account for one captured block of `frames` samples at `level_db` dBFS.
    ///
    /// Returns `true` exactly once when armed and the trailing audio has remained
    /// below the frozen quiet threshold for `quiet_ms`.
    pub fn observe(&mut self, level_db: f64, frames: u64) -> bool {
        if !self.armed {
            let rounded = level_db.round_ties_even() as i64;
            let idx = (rounded - LEVEL_HISTOGRAM_MIN_DB as i64)
                .clamp(0, (HISTOGRAM_BINS - 1) as i64) as usize;
            self.histogram[idx] += 1;
            self.frames_before_stop += frames;
            return false;
        }
        self.frames_after_stop += frames;
        let Some(threshold) = self.threshold_db else {
            return false;
        };
        if self.ended {
            return false;
        }
        if level_db < threshold {
            self.quiet_frames += frames;
        } else {
            self.quiet_frames = 0;
        }
        if self.quiet_frames >= self.quiet_frames_needed {
            self.ended = true;
            return true;
        }
        false
    }

    /// Freeze the quiet threshold at stop-press from the pre-stop histogram.
    pub fn arm(&mut self) {
        if self.armed {
            return;
        }
        self.armed = true;
        if !self.config.adaptive {
            self.fallback = "adaptive post-roll disabled".to_owned();
            return;
        }
        let captured_ms = (self.frames_before_stop as f64) * 1000.0 / f64::from(self.rate);
        if captured_ms < f64::from(self.config.floor_min_ms) {
            self.fallback = format!(
                "only {:.0} ms before stop, too short for a noise floor",
                captured_ms
            );
            return;
        }
        let floor = self.percentile(NOISE_FLOOR_PERCENTILE);
        let speech = self.percentile(SPEECH_LEVEL_PERCENTILE);
        self.floor_db = Some(floor);
        self.speech_db = Some(speech);

        let snr_db = speech - floor;
        if snr_db < self.config.min_snr_db {
            self.fallback = format!("speech only {:.0} dB above the noise floor", snr_db);
            return;
        }
        self.threshold_db = Some(
            (floor + self.config.quiet_margin_db).max(speech - self.config.speech_headroom_db),
        );
        self.quiet_frames_needed = ((f64::from(self.rate) * f64::from(self.config.quiet_ms)
            / 1000.0)
            .round_ties_even() as u64)
            .max(1);
    }

    /// Human-readable description of how the post-roll threshold was determined.
    #[must_use]
    pub fn describe(&self) -> String {
        match (self.floor_db, self.speech_db, self.threshold_db) {
            (Some(floor), Some(speech), Some(thresh)) => format!(
                "floor {:.0} dBFS, speech {:.0} dBFS, quiet below {:.0} dBFS",
                floor, speech, thresh
            ),
            _ if !self.fallback.is_empty() => self.fallback.clone(),
            _ => "not armed".to_owned(),
        }
    }

    #[must_use]
    pub fn is_armed(&self) -> bool {
        self.armed
    }

    #[must_use]
    pub fn is_ended(&self) -> bool {
        self.ended
    }

    #[must_use]
    pub fn threshold_db(&self) -> Option<f64> {
        self.threshold_db
    }

    #[must_use]
    pub fn frames_after_stop(&self) -> u64 {
        self.frames_after_stop
    }

    fn percentile(&self, percent: f64) -> f64 {
        let total: u64 = self.histogram.iter().sum();
        let rank = (total as f64) * percent / 100.0;
        let mut running = 0_u64;
        let mut idx = HISTOGRAM_BINS - 1;
        for (i, &count) in self.histogram.iter().enumerate() {
            running += count;
            if (running as f64) >= rank {
                idx = i;
                break;
            }
        }
        (idx as f64) + LEVEL_HISTOGRAM_MIN_DB
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn make_tone(freq_hz: f64, sr: u32, ms: u32, amp: f32) -> Vec<f32> {
        let n = ((u64::from(sr) * u64::from(ms)) / 1000) as usize;
        (0..n)
            .map(|i| amp * (2.0 * PI * freq_hz * (i as f64) / f64::from(sr)).sin() as f32)
            .collect()
    }

    fn make_noise_floor(sr: u32, ms: u32, amp: f32) -> Vec<f32> {
        // Deterministic alternating pseudo-noise at exact amplitude.
        let n = ((u64::from(sr) * u64::from(ms)) / 1000) as usize;
        (0..n)
            .map(|i| if i % 2 == 0 { amp } else { -amp })
            .collect()
    }

    #[test]
    fn model_speech_gate_skips_quiet_noise_and_accepts_voice() {
        let mut audio = make_noise_floor(16000, 400, 0.001);
        assert!(!contains_speech(&audio));
        audio.extend(make_tone(300.0, 16000, 600, 0.3));
        assert!(contains_speech(&audio));
    }

    #[test]
    fn vad_detects_speech_hangover_and_silence_split() {
        let sr = 16_000_u32;
        let mut audio = Vec::new();
        audio.extend(make_noise_floor(sr, 400, 0.001)); // -60 dBFS silence
        audio.extend(make_tone(300.0, sr, 600, 0.3)); // speech (~ -13 dBFS)
        audio.extend(make_noise_floor(sr, 700, 0.001)); // trailing silence (> hangover + split)

        let cfg = VadConfig {
            sample_rate: sr,
            frame_ms: 20,
            min_speech_ms: 80,
            hangover_ms: 200,
            silence_split_ms: 400,
            ..VadConfig::default()
        };
        let mut vad = AdaptiveVad::new(cfg);
        let mut events = Vec::new();
        // Feed in odd-sized chunks to test internal frame buffering.
        for chunk in audio.chunks(137) {
            events.extend(vad.process_samples(chunk));
        }
        events.extend(vad.flush());

        let starts: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, VadEvent::SpeechStart { .. }))
            .collect();
        let ends: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, VadEvent::SpeechEnd { .. }))
            .collect();
        let splits: Vec<_> = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    VadEvent::SilenceSplit {
                        reason: SplitReason::SilencePause,
                        ..
                    }
                )
            })
            .collect();

        assert_eq!(starts.len(), 1, "events={events:?}");
        assert_eq!(ends.len(), 1, "events={events:?}");
        assert_eq!(splits.len(), 1, "events={events:?}");

        if let VadEvent::SpeechStart { sample_offset } = starts[0] {
            let start_ms = (*sample_offset * 1000) / u64::from(sr);
            assert!(
                (380..=440).contains(&start_ms),
                "unexpected start_ms={start_ms}"
            );
        }
    }

    #[test]
    fn vad_adapts_to_elevated_noise_floor_and_rejects_short_clicks() {
        let sr = 16_000_u32;
        let mut audio = Vec::new();
        // Gradually rising room hum (-50 dBFS -> -44 dBFS -> -40 dBFS) lets adaptive floor track it.
        audio.extend(make_noise_floor(sr, 600, 0.0032)); // ~ -50 dBFS
        audio.extend(make_noise_floor(sr, 600, 0.0063)); // ~ -44 dBFS
        audio.extend(make_noise_floor(sr, 600, 0.0100)); // ~ -40 dBFS
        // Brief 40 ms keyboard click (shorter than min_speech_ms=100) must be rejected.
        audio.extend(make_tone(1_000.0, sr, 40, 0.4));
        // More room hum at -40 dBFS.
        audio.extend(make_noise_floor(sr, 400, 0.0100));

        let cfg = VadConfig {
            sample_rate: sr,
            frame_ms: 20,
            min_speech_ms: 100,
            noise_floor_init_dbfs: -55.0,
            noise_floor_adapt_up: 0.15,
            ..VadConfig::default()
        };
        let mut vad = AdaptiveVad::new(cfg.clone());
        let events = vad.process_samples(&audio);
        assert!(
            vad.noise_floor_dbfs() > -45.0,
            "expected floor to adapt upward, got {}",
            vad.noise_floor_dbfs()
        );
        assert!(
            events.is_empty(),
            "click and steady hum should be rejected, got {events:?}"
        );

        let segments = detect_speech_segments(&audio, &cfg);
        assert!(
            segments.is_empty(),
            "click should be rejected, got {segments:?}"
        );
    }

    #[test]
    fn vad_forces_max_duration_split_for_continuous_speech() {
        let sr = 16_000_u32;
        let audio = make_tone(350.0, sr, 2_500, 0.3);
        let cfg = VadConfig {
            sample_rate: sr,
            frame_ms: 20,
            min_speech_ms: 60,
            max_segment_ms: Some(1_000),
            ..VadConfig::default()
        };
        let mut vad = AdaptiveVad::new(cfg);
        let events = vad.process_samples(&audio);
        let forced = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    VadEvent::SilenceSplit {
                        reason: SplitReason::MaxDuration,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(forced, 2, "events={events:?}");
    }

    #[test]
    fn post_roll_gate_ends_early_on_quiet_tail_and_falls_back_on_low_snr() {
        let mut gate = PostRollGate::new(16_000, PostRollConfig::default());
        // 400 ms quiet (-60 dBFS) + 600 ms speech (-20 dBFS) = 1000 ms (> 500 ms floor_min_ms, 40 dB SNR).
        for _ in 0..20 {
            assert!(!gate.observe(-60.0, 320));
        }
        for _ in 0..30 {
            assert!(!gate.observe(-20.0, 320));
        }
        gate.arm();
        // floor = -60, speech = -20 -> threshold = max(-60+12, -20-30) = -48 dBFS.
        assert_eq!(gate.threshold_db(), Some(-48.0));
        assert!(gate.describe().contains("quiet below -48 dBFS"));

        // 14 blocks of 20 ms = 280 ms quiet -> not ended yet.
        for _ in 0..14 {
            assert!(!gate.observe(-58.0, 320));
        }
        // 15th block reaches 300 ms quiet -> returns true once!
        assert!(gate.observe(-58.0, 320));
        assert!(!gate.observe(-58.0, 320));

        // Low SNR falls back to cap (no threshold).
        let mut noisy = PostRollGate::new(16_000, PostRollConfig::default());
        for _ in 0..50 {
            noisy.observe(-30.0, 320);
        }
        noisy.arm();
        assert_eq!(noisy.threshold_db(), None);
        assert!(noisy.describe().contains("above the noise floor"));
    }
}
