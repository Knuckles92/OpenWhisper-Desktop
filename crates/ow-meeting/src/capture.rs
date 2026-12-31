//! Dual-channel meeting audio capture seam (`Me` mic + `Others` loopback),
//! ITU-R BS.775 surround downmix, meeting clock, and crash-safe audio spooling.
//!
//! Mirrors OpenWhisper's `meeting/capture_session.py`, `meeting/clock.py`, and spool writer
//! while preserving `a25-loopback-surround-mix` and `a25-stereo-fallback-for-surround-only`.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::Utc;
use ow_engine::TARGET_SAMPLE_RATE;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::error::{MeetingError, MeetingResult};

/// -3 dB amplitude weight (`1 / sqrt(2)`) for ITU-R BS.775 center and surround downmix.
const MINUS_3DB: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Meeting audio capture channel (`Me` microphone vs `Others` system audio loopback).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioChannel {
    Me,
    Others,
}

impl AudioChannel {
    /// Wire/database channel name (`"mic"` or `"loopback"`).
    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Me => "mic",
            Self::Others => "loopback",
        }
    }

    /// Default human label before diarization assigns `"Speaker N"`.
    #[must_use]
    pub const fn default_speaker_label(self) -> &'static str {
        match self {
            Self::Me => "Me",
            Self::Others => "Others",
        }
    }

    #[must_use]
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mic" | "me" => Some(Self::Me),
            "loopback" | "others" | "system" => Some(Self::Others),
            _ => None,
        }
    }
}

/// One time-aligned mono 16 kHz PCM frame emitted by a [`MeetingAudioPort`].
#[derive(Debug, Clone)]
pub struct AudioFrame {
    pub channel: AudioChannel,
    pub samples_16k: Vec<f32>,
    pub start_s: f64,
    pub end_s: f64,
}

/// Each channel has its own sample clock. Absorb ordinary callback jitter,
/// split around real outages and discard repeated samples after a restart.
#[derive(Default)]
pub(crate) struct ChannelTimeline {
    next_s: Option<f64>,
}

const TIMELINE_TOLERANCE_S: f64 = 0.12;

impl ChannelTimeline {
    /// True when the previous pending chunk must finish before this block.
    pub fn align(&mut self, frame: &mut AudioFrame) -> bool {
        let rate = f64::from(TARGET_SAMPLE_RATE);
        let mut split = false;
        if let Some(next) = self.next_s {
            let delta = frame.start_s - next;
            if delta > TIMELINE_TOLERANCE_S {
                split = true;
            } else {
                if delta < -TIMELINE_TOLERANCE_S {
                    let duplicate = (-delta * rate).round_ties_even() as usize;
                    frame
                        .samples_16k
                        .drain(..duplicate.min(frame.samples_16k.len()));
                }
                frame.start_s = next;
            }
        }
        frame.end_s = frame.start_s + frame.samples_16k.len() as f64 / rate;
        self.next_s = Some(frame.end_s);
        split
    }
}

/// Capture pipeline health snapshot surfaced in meeting state and dashboard status.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureHealth {
    pub mic_active: bool,
    pub loopback_active: bool,
    pub mic_device: String,
    pub loopback_device: String,
    pub mic_rms: f32,
    pub loopback_rms: f32,
    pub mic_receiving: bool,
    pub loopback_receiving: bool,
    pub mic_signal_windows: u64,
    pub loopback_signal_windows: u64,
    pub mic_source_generation: u64,
    pub loopback_source_generation: u64,
    pub dropped_frames: u64,
    pub warning: Option<String>,
}

/// Public status for the live dashboard. Keep physical device identifiers,
/// OS errors and instantaneous levels off the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct CaptureStatus {
    pub mic_active: bool,
    pub loopback_active: bool,
    pub mic_available: bool,
    pub loopback_available: bool,
    pub mic_receiving: bool,
    pub loopback_receiving: bool,
    pub mic_signal_windows: u64,
    pub loopback_signal_windows: u64,
    pub mic_source_generation: u64,
    pub loopback_source_generation: u64,
    pub dropped_frames: u64,
    pub message: String,
    pub audio_incomplete: bool,
    pub integrity_error: String,
}

impl CaptureHealth {
    pub fn status(&self, write_failed: bool) -> CaptureStatus {
        let integrity_error = if write_failed {
            "Some meeting audio could not be saved."
        } else if self.dropped_frames > 0 {
            "Some audio was lost during capture."
        } else {
            ""
        };
        let message = [integrity_error, self.warning.as_deref().unwrap_or_default()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        CaptureStatus {
            mic_active: self.mic_active,
            loopback_active: self.loopback_active,
            mic_available: self.mic_active,
            loopback_available: self.loopback_active,
            mic_receiving: self.mic_receiving,
            loopback_receiving: self.loopback_receiving,
            mic_signal_windows: self.mic_signal_windows,
            loopback_signal_windows: self.loopback_signal_windows,
            mic_source_generation: self.mic_source_generation,
            loopback_source_generation: self.loopback_source_generation,
            dropped_frames: self.dropped_frames,
            message,
            audio_incomplete: !integrity_error.is_empty(),
            integrity_error: integrity_error.into(),
        }
    }

    pub fn gap_message(
        &self,
        system_enabled: bool,
        mic_stalled: bool,
        system_stalled: bool,
    ) -> Option<String> {
        let mut parts = Vec::new();
        if mic_stalled {
            parts.push("Microphone is connected but no audio blocks are arriving; check the selected input device");
        } else if !self.mic_active {
            parts.push("Microphone unavailable");
        }
        if !system_enabled {
            parts.push("System audio disabled for this meeting by your microphone-only choice");
        } else if system_stalled {
            parts.push("System audio is connected but no audio blocks are arriving; check the output device");
        } else if !self.loopback_active {
            parts.push("System audio unavailable");
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// Injectable dual-channel capture seam wired to `ow-audio` in `src-tauri` / `ow-cli`
/// and to [`FakeMeetingAudioPort`] in unit/integration tests.
pub trait MeetingAudioPort: Send + Sync {
    /// Required output capture must open before creating a recoverable meeting.
    fn system_audio_required(&self) -> bool {
        false
    }

    /// Begin capturing `Me` (mic) and `Others` (system audio loopback) audio.
    fn start(&self) -> MeetingResult<()>;
    /// Reserve the current capture session without changing its output. The
    /// returned operation is infallible and runs only after the status is saved.
    /// Dropping it cancels the transition.
    fn prepare_pause(&self, paused: bool) -> MeetingResult<Box<dyn FnOnce() + '_>>;
    /// Pause emitting new captured frames (devices remain ready to resume).
    fn pause(&self) -> MeetingResult<()> {
        let apply = self.prepare_pause(true)?;
        apply();
        Ok(())
    }
    /// Resume emitting captured frames after a pause.
    fn resume(&self) -> MeetingResult<()> {
        let apply = self.prepare_pause(false)?;
        apply();
        Ok(())
    }
    /// Stop and drain capture cleanly.
    fn stop(&self) -> MeetingResult<()>;
    /// Subscribe to incoming 16 kHz mono [`AudioFrame`]s.
    fn subscribe(&self) -> broadcast::Receiver<AudioFrame>;
    /// Snapshot current capture device and signal health.
    fn health(&self) -> CaptureHealth;
    /// Leave the microphone out of the meeting while the user dictates privately. The meeting
    /// records silence instead, so its times stay right.
    fn set_mic_private(&self, private: bool);
}

/// Deterministic test double for [`MeetingAudioPort`].
pub struct FakeMeetingAudioPort {
    tx: broadcast::Sender<AudioFrame>,
    state: Mutex<FakeAudioState>,
}

#[derive(Default)]
struct FakeAudioState {
    started: bool,
    paused: bool,
    fail_required_system_audio: bool,
    fail_pause_change: bool,
    mic_private: bool,
    health: CaptureHealth,
}

impl FakeMeetingAudioPort {
    #[must_use]
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            tx,
            state: Mutex::new(FakeAudioState {
                started: false,
                paused: false,
                fail_required_system_audio: false,
                fail_pause_change: false,
                mic_private: false,
                health: CaptureHealth {
                    mic_device: "Fake Microphone".to_owned(),
                    loopback_device: "Fake Loopback".to_owned(),
                    ..Default::default()
                },
            }),
        }
    }

    /// Simulate a revoked permission between preflight and the first open.
    pub fn fail_next_system_audio_open(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fail_required_system_audio = true;
    }

    /// Simulate a lost device while preparing the next pause or resume.
    pub fn fail_next_pause_change(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fail_pause_change = true;
    }

    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paused
    }

    pub fn set_health(&self, health: CaptureHealth) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .health = health;
    }

    /// Push a synthetic audio frame to all active subscribers (if started and not paused).
    pub fn push_frame(&self, mut frame: AudioFrame) -> bool {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.started || guard.paused {
            return false;
        }
        if guard.mic_private && frame.channel == AudioChannel::Me {
            frame.samples_16k.fill(0.0);
        }
        let rms = compute_rms(&frame.samples_16k);
        match frame.channel {
            AudioChannel::Me => guard.health.mic_rms = rms,
            AudioChannel::Others => guard.health.loopback_rms = rms,
        }
        drop(guard);
        self.tx.send(frame).is_ok()
    }
}

impl Default for FakeMeetingAudioPort {
    fn default() -> Self {
        Self::new()
    }
}

impl MeetingAudioPort for FakeMeetingAudioPort {
    fn system_audio_required(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fail_required_system_audio
    }

    fn start(&self) -> MeetingResult<()> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if std::mem::take(&mut guard.fail_required_system_audio) {
            return Err(MeetingError::SystemAudioUnavailable);
        }
        guard.started = true;
        guard.paused = false;
        guard.health.mic_active = true;
        guard.health.loopback_active = true;
        Ok(())
    }

    fn prepare_pause(&self, paused: bool) -> MeetingResult<Box<dyn FnOnce() + '_>> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.started || std::mem::take(&mut guard.fail_pause_change) {
            return Err(MeetingError::Capture("Capture session unavailable.".into()));
        }
        Ok(Box::new(move || guard.paused = paused))
    }

    fn stop(&self) -> MeetingResult<()> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.started = false;
        guard.paused = false;
        guard.health.mic_active = false;
        guard.health.loopback_active = false;
        Ok(())
    }

    fn set_mic_private(&self, private: bool) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mic_private = private;
    }

    fn subscribe(&self) -> broadcast::Receiver<AudioFrame> {
        self.tx.subscribe()
    }

    fn health(&self) -> CaptureHealth {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .health
            .clone()
    }
}

/// Compute RMS energy of mono PCM samples.
#[must_use]
pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let v = f64::from(s);
            v * v
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Mix multi-channel interleaved loopback audio to mono using ITU-R BS.775 weights
/// (`a25-loopback-surround-mix`):
/// - 1 ch: passthrough
/// - 2 ch: `(FL + FR) * 0.5`
/// - 4 ch (quad): `(FL + FR) * 0.5 + (RL + RR) * 0.5 * (-3 dB)`
/// - 6 ch (5.1): `(FL + FR) * 0.5 + C * (-3 dB) + (SL + SR) * 0.5 * (-3 dB)` (LFE dropped)
/// - 8 ch (7.1): `(FL + FR) * 0.5 + C * (-3 dB) + (RL + RR + SL + SR) * 0.25 * (-3 dB)` (LFE dropped)
/// - Any other count >= 2: front pair averaged `(ch0 + ch1) * 0.5`.
#[must_use]
pub fn mix_loopback_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 || interleaved.is_empty() {
        return Vec::new();
    }
    if channels == 1 {
        return interleaved.to_vec();
    }
    let frames = interleaved.len() / channels;
    let mut out = Vec::with_capacity(frames);
    for frame in interleaved.chunks_exact(channels) {
        let sample = match channels {
            2 => 0.5 * (frame[0] + frame[1]),
            4 => 0.5 * (frame[0] + frame[1]) + 0.5 * MINUS_3DB * (frame[2] + frame[3]),
            6 => {
                // FL, FR, FC, LFE (dropped), SL, SR
                0.5 * (frame[0] + frame[1])
                    + MINUS_3DB * frame[2]
                    + 0.5 * MINUS_3DB * (frame[4] + frame[5])
            }
            8 => {
                // FL, FR, FC, LFE (dropped), RL, RR, SL, SR
                0.5 * (frame[0] + frame[1])
                    + MINUS_3DB * frame[2]
                    + 0.25 * MINUS_3DB * (frame[4] + frame[5] + frame[6] + frame[7])
            }
            _ => 0.5 * (frame[0] + frame[1]),
        };
        out.push(sample.clamp(-1.0, 1.0));
    }
    out
}

/// Returns `true` when stereo fallback should be attempted after a loopback open failure
/// (`a25-stereo-fallback-for-surround-only`).
#[must_use]
pub const fn should_try_stereo_loopback_fallback(endpoint_channels: usize) -> bool {
    endpoint_channels > 2
}

/// Linearly resample mono audio from `src_rate` Hz to 16 kHz (`TARGET_SAMPLE_RATE`).
#[must_use]
pub fn resample_to_16k(samples: &[f32], src_rate: u32) -> Vec<f32> {
    if samples.is_empty() || src_rate == 0 {
        return Vec::new();
    }
    if src_rate == TARGET_SAMPLE_RATE {
        return samples.to_vec();
    }
    let ratio = f64::from(src_rate) / f64::from(TARGET_SAMPLE_RATE);
    let out_len = ((samples.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = (i as f64) * ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - idx as f64) as f32;
        let s0 = samples[idx.min(samples.len() - 1)];
        let s1 = samples[(idx + 1).min(samples.len() - 1)];
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

/// Monotonic meeting clock tracking active vs paused elapsed time.
#[derive(Debug, Clone)]
pub struct MeetingClock {
    started_at: Instant,
    initial_elapsed: Duration,
    paused_since: Option<Instant>,
    paused_total: Duration,
}

impl MeetingClock {
    #[must_use]
    pub fn start_now() -> Self {
        Self::start_with_elapsed(Duration::ZERO)
    }

    pub(crate) fn start_with_elapsed(initial_elapsed: Duration) -> Self {
        Self {
            started_at: Instant::now(),
            initial_elapsed,
            paused_since: None,
            paused_total: Duration::ZERO,
        }
    }

    pub fn pause(&mut self) {
        if self.paused_since.is_none() {
            self.paused_since = Some(Instant::now());
        }
    }

    pub fn resume(&mut self) {
        if let Some(since) = self.paused_since.take() {
            self.paused_total += since.elapsed();
        }
    }

    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused_since.is_some()
    }

    /// Active (non-paused) elapsed meeting seconds.
    #[must_use]
    pub fn elapsed_s(&self) -> f64 {
        let raw = self.initial_elapsed + self.started_at.elapsed();
        let current_pause = self
            .paused_since
            .map(|s| s.elapsed())
            .unwrap_or(Duration::ZERO);
        raw.saturating_sub(self.paused_total + current_pause)
            .as_secs_f64()
    }

    /// Total accumulated paused milliseconds.
    #[must_use]
    pub fn paused_total_ms(&self) -> i64 {
        let current_pause = self
            .paused_since
            .map(|s| s.elapsed())
            .unwrap_or(Duration::ZERO);
        (self.paused_total + current_pause).as_millis() as i64
    }
}

/// Metadata manifest persisted inside each meeting's spool folder (`manifest.json`)
/// for crash detection and recovery (`recovery.rs`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpoolManifest {
    pub meeting_id: String,
    pub title: String,
    /// `"active"`, `"finalized"`, `"recovered"`.
    pub status: String,
    pub sample_rate: u32,
    pub started_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub remote_asr_used: bool,
    #[serde(default)]
    pub chunks: Vec<SpoolChunkRecord>,
}

impl SpoolManifest {
    /// Minimum length of the continuous track, including gaps between registered chunks.
    /// A crash can leave additional, unregistered audio at the end of the PCM.
    pub(crate) fn registered_samples(&self, channel: AudioChannel) -> u64 {
        let mut samples = 0;
        let mut origin = None;
        for chunk in self
            .chunks
            .iter()
            .filter(|c| c.channel == channel.wire_name())
        {
            let first = *origin.get_or_insert(chunk.start_s);
            samples = session_offset(first, chunk.start_s, samples)
                .saturating_add(chunk.sample_count as u64);
        }
        samples
    }
}

/// One spooled audio chunk recorded in `manifest.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpoolChunkRecord {
    pub id: String,
    pub channel: String,
    pub path: String,
    pub start_s: f64,
    pub end_s: f64,
    pub sample_count: usize,
    pub committed: bool,
}

/// The position in the spool is distinct from the persistent chunk number:
/// an unsuccessful write can leave a hole in the file numbering.
pub(crate) struct RegisteredChunk {
    pub index: usize,
    pub record: SpoolChunkRecord,
    pub meeting_id: String,
    pub number: i64,
}

/// Crash-safe dual-channel meeting audio spooler.
///
/// Writes individual chunk WAVs for ASR/retry plus continuous raw PCM16 session tails
/// (`session_mic.pcm`, `session_loopback.pcm`) that finalize into playable WAV files
/// (`session_mic.wav`, `session_loopback.wav`) with OpenWhisper `ISFT` metadata.
pub struct MeetingSpool {
    dir: PathBuf,
    inner: Mutex<SpoolInner>,
}

struct SpoolInner {
    manifest: SpoolManifest,
    chunk_seq: u64,
    mic_pcm: SessionTrack,
    loopback_pcm: SessionTrack,
}

struct SessionTrack {
    file: File,
    origin: Option<f64>,
    samples: u64,
}

/// Keep the same tolerance for timestamp jitter during recording and recovery.
pub(crate) fn session_offset(origin: f64, start_s: f64, samples: u64) -> u64 {
    let offset = ((start_s - origin) * f64::from(TARGET_SAMPLE_RATE)).round_ties_even() as u64;
    let tolerance = (TIMELINE_TOLERANCE_S * f64::from(TARGET_SAMPLE_RATE)) as u64;
    if offset > samples.saturating_add(tolerance) {
        offset
    } else {
        samples
    }
}

impl SessionTrack {
    fn seal(&mut self, pcm: &Path, wav: PathBuf) -> MeetingResult<Option<PathBuf>> {
        self.file.flush()?;
        if self.samples == 0 {
            return Ok(None);
        }
        // A missing or truncated track is a failed save, not an unused input.
        // Check the same file handle we will copy, even while the writer is open.
        let input = File::open(pcm)?;
        let length = input.metadata()?.len();
        if length / 2 != self.samples {
            return Err(MeetingError::Capture(format!(
                "Recording length changed before saving {}.",
                pcm.display()
            )));
        }
        write_pcm_stream(&wav, input, length, TARGET_SAMPLE_RATE)?;
        Ok(Some(wav))
    }

    fn new(mut file: File, manifest: &SpoolManifest, channel: AudioChannel) -> MeetingResult<Self> {
        let samples = file.seek(SeekFrom::End(0))? / 2;
        let origin = manifest
            .chunks
            .iter()
            .find(|c| c.channel == channel.wire_name())
            .map(|c| c.start_s);
        Ok(Self {
            file,
            origin,
            samples,
        })
    }

    fn append(&mut self, start_s: f64, pcm: &[u8]) -> MeetingResult<()> {
        // The first callback sets the track's origin. Offline recognition adds
        // it back, so only gaps *between* chunks need silence in the WAV.
        let origin = *self.origin.get_or_insert(start_s);
        let offset = session_offset(origin, start_s, self.samples);
        if offset > self.samples {
            if offset > u64::from(u32::MAX) / 2 {
                return Err(MeetingError::Capture(
                    "Meeting gap exceeds the WAV size limit.".into(),
                ));
            }
            self.file.seek(SeekFrom::Start(offset * 2))?;
            self.samples = offset;
        }
        self.file.write_all(pcm)?;
        self.samples += pcm.len() as u64 / 2;
        self.file.flush()?;
        Ok(())
    }
}

impl MeetingSpool {
    /// Open or create a crash-safe spool directory for `meeting_id`.
    pub fn open(
        spool_root: &Path,
        meeting_id: &str,
        title: &str,
        remote_asr_used: bool,
    ) -> MeetingResult<Self> {
        let dir = spool_root.join(meeting_id);
        std::fs::create_dir_all(dir.join("chunks"))?;

        let mic_pcm = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join("session_mic.pcm"))?;
        let loopback_pcm = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join("session_loopback.pcm"))?;

        let now = Utc::now().to_rfc3339();
        let manifest_path = dir.join("manifest.json");
        let manifest = if manifest_path.exists() {
            let raw = std::fs::read_to_string(&manifest_path)?;
            serde_json::from_str::<SpoolManifest>(&raw).unwrap_or_else(|_| SpoolManifest {
                meeting_id: meeting_id.to_owned(),
                title: title.to_owned(),
                status: "active".to_owned(),
                sample_rate: TARGET_SAMPLE_RATE,
                started_at: now.clone(),
                updated_at: now.clone(),
                remote_asr_used,
                chunks: Vec::new(),
            })
        } else {
            SpoolManifest {
                meeting_id: meeting_id.to_owned(),
                title: title.to_owned(),
                status: "active".to_owned(),
                sample_rate: TARGET_SAMPLE_RATE,
                started_at: now.clone(),
                updated_at: now.clone(),
                remote_asr_used,
                chunks: Vec::new(),
            }
        };

        let chunk_seq = manifest.chunks.len() as u64;
        let spool = Self {
            dir,
            inner: Mutex::new(SpoolInner {
                mic_pcm: SessionTrack::new(mic_pcm, &manifest, AudioChannel::Me)?,
                loopback_pcm: SessionTrack::new(loopback_pcm, &manifest, AudioChannel::Others)?,
                manifest,
                chunk_seq,
            }),
        };
        spool.flush_manifest()?;
        Ok(spool)
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[must_use]
    pub fn session_wav_path(&self, channel: AudioChannel) -> PathBuf {
        match channel {
            AudioChannel::Me => self.dir.join("session_mic.wav"),
            AudioChannel::Others => self.dir.join("session_loopback.wav"),
        }
    }

    /// Append a captured frame to both the continuous PCM tail and an indexed chunk WAV.
    pub fn write_chunk(&self, frame: &AudioFrame) -> MeetingResult<SpoolChunkRecord> {
        self.register_chunk(frame).map(|saved| saved.record)
    }

    pub(crate) fn register_chunk(&self, frame: &AudioFrame) -> MeetingResult<RegisteredChunk> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.chunk_seq += 1;
        let idx = guard.chunk_seq;
        let id = format!("ch_{idx:06}");
        let rel_path = format!("chunks/{}_{idx:06}.wav", frame.channel.wire_name());
        let abs_path = self.dir.join(&rel_path);

        let pcm_bytes = f32_to_pcm16_le(&frame.samples_16k);
        write_wav_from_pcm16_bytes(&abs_path, &pcm_bytes, TARGET_SAMPLE_RATE)?;
        match frame.channel {
            AudioChannel::Me => guard.mic_pcm.append(frame.start_s, &pcm_bytes)?,
            AudioChannel::Others => guard.loopback_pcm.append(frame.start_s, &pcm_bytes)?,
        }

        let record = SpoolChunkRecord {
            id,
            channel: frame.channel.wire_name().to_owned(),
            path: rel_path,
            start_s: frame.start_s,
            end_s: frame.end_s,
            sample_count: frame.samples_16k.len(),
            committed: false,
        };
        guard.manifest.chunks.push(record.clone());
        guard.manifest.updated_at = Utc::now().to_rfc3339();
        let manifest_json = serde_json::to_string_pretty(&guard.manifest)?;
        atomic_write_text(&self.dir.join("manifest.json"), &manifest_json)?;
        Ok(RegisteredChunk {
            index: guard.manifest.chunks.len() - 1,
            record,
            meeting_id: guard.manifest.meeting_id.clone(),
            number: idx as i64,
        })
    }

    pub(crate) fn chunk_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .manifest
            .chunks
            .len()
    }

    pub(crate) fn has_pending_chunks(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .manifest
            .chunks
            .iter()
            .any(|chunk| !chunk.committed)
    }

    /// Load one skipped notification, never the entire audio backlog.
    pub(crate) fn read_pending(
        &self,
        index: usize,
    ) -> MeetingResult<Option<(RegisteredChunk, AudioFrame)>> {
        let (record, meeting_id) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(record) = inner.manifest.chunks.get(index).filter(|c| !c.committed) else {
                return Ok(None);
            };
            (record.clone(), inner.manifest.meeting_id.clone())
        };
        let number = record
            .id
            .strip_prefix("ch_")
            .and_then(|id| id.parse::<i64>().ok())
            .ok_or_else(|| MeetingError::Capture("Invalid audio chunk number.".into()))?;
        let channel = AudioChannel::from_wire(&record.channel)
            .ok_or_else(|| MeetingError::Capture("Invalid audio channel.".into()))?;
        let path = self
            .dir
            .join("chunks")
            .join(format!("{}_{number:06}.wav", channel.wire_name()));
        let mut wav = SessionWav::open(&path)?;
        if wav.rate != TARGET_SAMPLE_RATE || wav.samples != record.sample_count {
            return Err(MeetingError::Capture(format!(
                "Recorded audio changed for {}.",
                record.id
            )));
        }
        let frame = AudioFrame {
            channel,
            samples_16k: pcm16_le_to_f32(&wav.read(0..wav.samples)?),
            start_s: record.start_s,
            end_s: record.end_s,
        };
        Ok(Some((
            RegisteredChunk {
                index,
                record,
                meeting_id,
                number,
            },
            frame,
        )))
    }

    /// Mark a spooled chunk as committed after ASR finishes decoding it.
    pub fn mark_chunk_committed(&self, chunk_id: &str) -> MeetingResult<()> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(chunk) = guard
            .manifest
            .chunks
            .iter_mut()
            .rev()
            .find(|c| c.id == chunk_id)
        {
            chunk.committed = true;
        }
        guard.manifest.updated_at = Utc::now().to_rfc3339();
        let manifest_json = serde_json::to_string_pretty(&guard.manifest)?;
        atomic_write_text(&self.dir.join("manifest.json"), &manifest_json)
    }

    /// Finalize raw PCM tails into standard WAV files and mark the manifest `"finalized"`.
    pub fn finalize(&self) -> MeetingResult<(Option<PathBuf>, Option<PathBuf>)> {
        let (mic_path, lb_path, manifest_json) = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mic_out = guard.mic_pcm.seal(
                &self.dir.join("session_mic.pcm"),
                self.session_wav_path(AudioChannel::Me),
            )?;
            let lb_out = guard.loopback_pcm.seal(
                &self.dir.join("session_loopback.pcm"),
                self.session_wav_path(AudioChannel::Others),
            )?;

            guard.manifest.status = "finalized".to_owned();
            guard.manifest.updated_at = Utc::now().to_rfc3339();
            let json = serde_json::to_string_pretty(&guard.manifest)?;
            (mic_out, lb_out, json)
        };

        atomic_write_text(&self.dir.join("manifest.json"), &manifest_json)?;
        Ok((mic_path, lb_path))
    }

    /// Snapshot the current [`SpoolManifest`].
    #[must_use]
    pub fn manifest(&self) -> SpoolManifest {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .manifest
            .clone()
    }

    fn flush_manifest(&self) -> MeetingResult<()> {
        let json = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            serde_json::to_string_pretty(&guard.manifest)?
        };
        atomic_write_text(&self.dir.join("manifest.json"), &json)
    }
}

/// Delete a meeting's spool directory safely with a tombstone marker.
pub fn remove_spool_dir(spool_root: &Path, meeting_id: &str) -> MeetingResult<()> {
    let dir = spool_root.join(meeting_id);
    if !dir.exists() {
        return Ok(());
    }
    let tombstone = dir.join(".deleted");
    let _ = std::fs::write(&tombstone, Utc::now().to_rfc3339());
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

/// Convert float32 samples in `[-1.0, 1.0]` to little-endian 16-bit PCM bytes.
#[must_use]
pub fn f32_to_pcm16_le(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let v = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Convert little-endian 16-bit PCM bytes to mono float32 samples in `[-1.0, 1.0]`.
#[must_use]
pub fn pcm16_le_to_f32(bytes: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.as_chunks::<2>().0 {
        let sample = i16::from_le_bytes(*chunk);
        out.push(f32::from(sample) / 32768.0);
    }
    out
}

/// Write mono float32 audio as a standard 16-bit PCM WAV with OpenWhisper `LIST INFO ISFT` chunk.
pub fn write_wav_pcm16(path: &Path, samples: &[f32], sample_rate: u32) -> MeetingResult<()> {
    let pcm = f32_to_pcm16_le(samples);
    write_wav_from_pcm16_bytes(path, &pcm, sample_rate)
}

/// Write raw little-endian PCM16 bytes as a valid WAV file with OpenWhisper `ISFT` metadata.
pub fn write_wav_from_pcm16_bytes(
    path: &Path,
    pcm_bytes: &[u8],
    sample_rate: u32,
) -> MeetingResult<()> {
    write_pcm_stream(path, pcm_bytes, pcm_bytes.len() as u64, sample_rate)
}

/// Never publish partial audio. A capture interrupted halfway through a
/// sample can leave a trailing byte, which cannot be part of a PCM16 WAV.
pub(crate) fn write_pcm_stream(
    path: &Path,
    input: impl Read,
    length: u64,
    sample_rate: u32,
) -> MeetingResult<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    let out = std::io::BufWriter::new(tmp.as_file_mut());
    write_pcm_wav(out, input, length, sample_rate)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// The same PCM container for a saved session or an in-memory speaker window.
pub(crate) fn write_pcm_wav(
    mut file: impl Write,
    input: impl Read,
    length: u64,
    sample_rate: u32,
) -> MeetingResult<()> {
    let bytes = length & !1;
    let byte_rate = sample_rate
        .checked_mul(2)
        .filter(|&r| r > 0)
        .ok_or_else(|| MeetingError::Capture("Invalid WAV sample rate.".into()))?;
    // OpenWhisper LIST INFO ISFT chunk ("OpenWhisper\0", padded to even length).
    let isft_val: &[u8] = b"OpenWhisper\0";
    let list_payload_len = 4 + 8 + isft_val.len(); // "INFO" + "ISFT" + len + payload
    let riff_size = u32::try_from(bytes)
        .ok()
        .and_then(|size| size.checked_add(36 + 8 + list_payload_len as u32))
        .ok_or_else(|| MeetingError::Capture("Recording exceeds the WAV size limit.".into()))?;
    file.write_all(b"RIFF")?;
    file.write_all(&riff_size.to_le_bytes())?;
    file.write_all(b"WAVE")?;

    // fmt chunk (PCM16 mono)
    file.write_all(b"fmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?; // PCM
    file.write_all(&1u16.to_le_bytes())?; // mono
    file.write_all(&sample_rate.to_le_bytes())?;
    file.write_all(&byte_rate.to_le_bytes())?; // byte rate
    file.write_all(&2u16.to_le_bytes())?; // block align
    file.write_all(&16u16.to_le_bytes())?; // bits per sample

    // data chunk
    file.write_all(b"data")?;
    file.write_all(&(bytes as u32).to_le_bytes())?;
    if std::io::copy(&mut input.take(bytes), &mut file)? != bytes {
        return Err(MeetingError::Capture(
            "Recording ended before all PCM samples were read.".into(),
        ));
    }

    // LIST INFO ISFT chunk
    file.write_all(b"LIST")?;
    file.write_all(&(list_payload_len as u32).to_le_bytes())?;
    file.write_all(b"INFO")?;
    file.write_all(b"ISFT")?;
    file.write_all(&(isft_val.len() as u32).to_le_bytes())?;
    file.write_all(isft_val)?;

    file.flush()?;
    Ok(())
}

/// Wrap a session or interrupted PCM tail without reading the whole file into memory.
pub fn pcm16_file_to_wav(pcm_path: &Path, wav_path: &Path, sample_rate: u32) -> MeetingResult<()> {
    let input = File::open(pcm_path)?;
    let length = input.metadata()?.len();
    write_pcm_stream(wav_path, input, length, sample_rate)
}

/// A validated mono PCM16 track. Both the quiet-point scan and decode read
/// the same open file even if a recovery operation later replaces the path.
pub(crate) struct SessionWav {
    file: File,
    offset: u64,
    pub rate: u32,
    pub samples: usize,
}

impl SessionWav {
    pub fn open(path: &Path) -> MeetingResult<Self> {
        let mut file = File::open(path)?;
        let reader = hound::WavReader::new(&mut file)
            .map_err(|e| MeetingError::Capture(format!("Cannot read {}: {e}", path.display())))?;
        let spec = reader.spec();
        if spec.channels != 1
            || spec.bits_per_sample != 16
            || spec.sample_format != hound::SampleFormat::Int
            || !(1..=384_000).contains(&spec.sample_rate)
        {
            return Err(MeetingError::Capture(format!(
                "Expected a mono PCM16 WAV: {}",
                path.display()
            )));
        }
        let samples = reader.duration() as usize;
        let offset = file.stream_position()?;
        if offset + samples as u64 * 2 > file.metadata()?.len() {
            return Err(MeetingError::Capture(format!(
                "Incomplete WAV: {}",
                path.display()
            )));
        }
        Ok(Self {
            file,
            offset,
            rate: spec.sample_rate,
            samples,
        })
    }

    pub fn read(&mut self, range: std::ops::Range<usize>) -> MeetingResult<Vec<u8>> {
        if range.end > self.samples || range.start > range.end {
            return Err(MeetingError::Capture("Invalid meeting audio range.".into()));
        }
        self.file
            .seek(SeekFrom::Start(self.offset + range.start as u64 * 2))?;
        let mut pcm = vec![0; range.len() * 2];
        self.file.read_exact(&mut pcm)?;
        Ok(pcm)
    }
}

/// Read a complete mono PCM16 chunk. Long sessions use bounded reads instead.
pub fn read_wav_pcm16(path: &Path) -> MeetingResult<(Vec<f32>, u32)> {
    let mut wav = SessionWav::open(path)?;
    let pcm = wav.read(0..wav.samples)?;
    Ok((pcm16_le_to_f32(&pcm), wav.rate))
}

pub(crate) fn atomic_write_text(path: &Path, content: &str) -> MeetingResult<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    tmp.write_all(content.as_bytes())?;
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(test)]
mod wav_tests {
    use super::*;

    #[test]
    fn a_shortened_track_cannot_be_finalized_as_a_silent_meeting() {
        let tmp = tempfile::tempdir().unwrap();
        for (channel, name) in [
            (AudioChannel::Me, "mic"),
            (AudioChannel::Others, "loopback"),
        ] {
            let spool = MeetingSpool::open(tmp.path(), name, "Test", false).unwrap();
            let chunk = spool
                .write_chunk(&AudioFrame {
                    channel,
                    samples_16k: vec![0.2; 320],
                    start_s: 0.,
                    end_s: 0.02,
                })
                .unwrap();
            let pcm = spool.dir().join(format!("session_{name}.pcm"));
            let bytes = std::fs::read(&pcm).unwrap();
            for len in [0, 128] {
                std::fs::write(&pcm, &bytes[..len]).unwrap();
                assert!(spool.finalize().is_err());
                assert_ne!(spool.manifest().status, "finalized");
                assert!(spool.dir().join(&chunk.path).is_file());
                assert!(!spool.session_wav_path(channel).exists());
            }
            std::fs::write(&pcm, bytes).unwrap();
            let (mic, other) = spool.finalize().unwrap();
            assert_ne!(mic.is_some(), other.is_some());
            assert_eq!(
                SessionWav::open(&spool.session_wav_path(channel))
                    .unwrap()
                    .samples,
                320
            );
        }
    }

    #[test]
    fn recovery_trims_partial_samples_and_never_publishes_partial_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("session_mic.wav");
        let raw = [1, 2, 3, 4, 5];
        write_pcm_stream(&path, &raw[..], 5, 16_000).unwrap();
        let original = std::fs::read(&path).unwrap();
        assert_eq!(SessionWav::open(&path).unwrap().samples, 2);
        for len in [6, u64::from(u32::MAX), u64::MAX] {
            assert!(write_pcm_stream(&path, &raw[..], len, 16_000).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
    }
}
