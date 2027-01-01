//! End-to-end [`AudioRecorder`] orchestrating capture -> ring buffer -> downmix / DC blocker ->
//! 16 kHz resampler -> loudness & ribbon metering -> adaptive post-roll / VAD -> crash-resilient
//! recording journal -> finalized 16 kHz mono PCM16 WAV.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::backend::{
    AudioBackend, AudioDevice, CaptureStream, DeviceKey, DeviceKind, StreamConfig,
    ranked_candidates,
};
use crate::dsp::{
    DcBlocker, LevelMeter, LoudnessMetrics, SincResampler, TARGET_SAMPLE_RATE_HZ, VoiceRibbonMeter,
    block_level_db_f32, downmix_to_mono_f32, pcm_f32_to_i16,
};
use crate::echo::{EchoStatus, ReferenceCapture};
use crate::error::{AudioError, AudioResult};
use crate::journal::{DEFAULT_SEGMENT_MAX_BYTES, JournalConfig, JournalFormat, RecordingJournal};
use crate::vad::{AdaptiveVad, PostRollConfig, PostRollGate, VadConfig, VadEvent};
use crate::wav::WavOrigination;

mod input;

/// Default trailing silence appended to finalized WAV recordings (`END_PADDING_MS = 500`).
pub const DEFAULT_END_PADDING_MS: u32 = 500;

/// Default bounded capture ring buffer capacity in samples (~10 s at 48 kHz mono).
pub const DEFAULT_RING_BUFFER_CAPACITY: usize = 480_000;

/// Format a recorder start failure into OpenWhisper's user-facing message
/// (`services/recorder.py::AudioRecorder._format_start_error`, A05-01).
#[must_use]
pub fn format_start_error(message: &str) -> String {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return "Could not open the audio stream".to_owned();
    }
    let lower = trimmed.to_ascii_lowercase();
    const MISSING_DEVICE_MARKERS: &[&str] = &[
        "error querying device",
        "device unavailable",
        "no default input device",
        "invalid device",
        "no such device",
        "portaudio not initialized",
    ];
    if MISSING_DEVICE_MARKERS.iter().any(|m| lower.contains(m)) {
        return "No audio device available".to_owned();
    }
    trimmed.to_owned()
}

// ---------------------------------------------------------------------------
// Bounded Audio Ring Buffer
// ---------------------------------------------------------------------------

/// Thread-safe bounded circular buffer decoupling the real-time capture callback
/// from DSP, metering, and journaling.
#[derive(Debug)]
pub struct AudioRingBuffer {
    capacity: usize,
    state: Mutex<RingState>,
    not_empty: Condvar,
}

#[derive(Debug)]
struct RingState {
    buf: VecDeque<f32>,
    dropped_samples: u64,
    closed: bool,
}

impl AudioRingBuffer {
    /// Allocate a bounded ring buffer holding up to `capacity` `f32` samples.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            state: Mutex::new(RingState {
                buf: VecDeque::with_capacity(cap.min(65_536)),
                dropped_samples: 0,
                closed: false,
            }),
            not_empty: Condvar::new(),
        }
    }

    /// Push samples into the ring buffer, dropping the oldest samples on overflow
    /// so the audio callback never blocks or allocates unbounded memory.
    ///
    /// Returns the number of samples dropped during this push.
    pub fn push_slice(&self, samples: &[f32]) -> u64 {
        if samples.is_empty() {
            return 0;
        }
        let mut guard = self.state.lock().expect("ring mutex poisoned");
        if guard.closed {
            return 0;
        }
        let mut dropped = 0_u64;
        if samples.len() >= self.capacity {
            let overflow = (guard.buf.len() + samples.len() - self.capacity) as u64;
            dropped += overflow;
            guard.dropped_samples += overflow;
            guard.buf.clear();
            let start = samples.len() - self.capacity;
            guard.buf.extend(&samples[start..]);
        } else {
            let free = self.capacity - guard.buf.len();
            if samples.len() > free {
                let evict = samples.len() - free;
                guard.buf.drain(..evict);
                dropped += evict as u64;
                guard.dropped_samples += evict as u64;
            }
            guard.buf.extend(samples);
        }
        self.not_empty.notify_one();
        dropped
    }

    /// Wait up to `timeout` for samples and drain up to `max_samples` into `out`.
    /// Returns `false` only when the ring is closed AND completely empty.
    pub fn pop_batch(&self, out: &mut Vec<f32>, max_samples: usize, timeout: Duration) -> bool {
        out.clear();
        let mut guard = self.state.lock().expect("ring mutex poisoned");
        if guard.buf.is_empty() && !guard.closed {
            let (g, _) = self
                .not_empty
                .wait_timeout_while(guard, timeout, |st| st.buf.is_empty() && !st.closed)
                .expect("ring condvar poisoned");
            guard = g;
        }
        let take = guard.buf.len().min(max_samples.max(1));
        for _ in 0..take {
            if let Some(s) = guard.buf.pop_front() {
                out.push(s);
            }
        }
        !(guard.closed && guard.buf.is_empty() && out.is_empty())
    }

    /// Close the ring buffer and wake any waiting consumer so it can drain and exit.
    pub fn close(&self) {
        let mut guard = self.state.lock().expect("ring mutex poisoned");
        guard.closed = true;
        self.not_empty.notify_all();
    }

    /// Total number of samples dropped due to overflow.
    #[must_use]
    pub fn dropped_samples(&self) -> u64 {
        self.state
            .lock()
            .expect("ring mutex poisoned")
            .dropped_samples
    }

    /// Current buffered sample count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.state.lock().expect("ring mutex poisoned").buf.len()
    }

    /// True if no samples are currently buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------------------
// Recorder configuration, callbacks, and result
// ---------------------------------------------------------------------------

/// Configuration for [`AudioRecorder`].
#[derive(Debug, Clone)]
pub struct RecorderConfig {
    /// Target output WAV file path (also determines default recovery directory).
    pub output_file: PathBuf,
    /// Optional explicit recovery root override.
    pub recovery_root: Option<PathBuf>,
    /// Finalized PCM/WAV sample rate (default `16_000` Hz).
    pub target_sample_rate: u32,
    /// Optional preferred capture rate requested from the backend.
    pub preferred_capture_rate: Option<u32>,
    /// Optional preferred capture channels requested from the backend.
    pub preferred_capture_channels: Option<u16>,
    /// Capture microphone input or system-audio loopback.
    pub device_kind: DeviceKind,
    /// Ranked microphone priority keys to try before falling back to system default.
    pub device_priority: Vec<DeviceKey>,
    /// Bounded ring buffer capacity in raw interleaved samples.
    pub ring_buffer_capacity: usize,
    /// Apply streaming high-pass DC offset blocker before resampling.
    pub remove_dc_offset: bool,
    /// Use a transient system playback reference to clean the finalized microphone audio.
    pub echo_cancellation: bool,
    /// Level meter smoothing factor (`0.0..1.0`, default `0.3`).
    pub level_smoothing: f64,
    /// Trailing silence appended to saved WAV files (default `500` ms).
    pub end_padding_ms: u32,
    /// Adaptive post-roll settings.
    pub post_roll: PostRollConfig,
    /// Optional live adaptive VAD run on 16 kHz mono frames during recording.
    pub vad: Option<VadConfig>,
    /// Maximum byte size per journal segment file.
    pub journal_segment_bytes: usize,
}

impl RecorderConfig {
    /// Construct a default dictation recorder config targeting `output_file`.
    #[must_use]
    pub fn new(output_file: impl Into<PathBuf>) -> Self {
        Self {
            output_file: output_file.into(),
            recovery_root: None,
            target_sample_rate: TARGET_SAMPLE_RATE_HZ,
            preferred_capture_rate: Some(TARGET_SAMPLE_RATE_HZ),
            preferred_capture_channels: Some(1),
            device_kind: DeviceKind::Input,
            device_priority: Vec::new(),
            ring_buffer_capacity: DEFAULT_RING_BUFFER_CAPACITY,
            remove_dc_offset: true,
            echo_cancellation: false,
            level_smoothing: 0.3,
            end_padding_ms: DEFAULT_END_PADDING_MS,
            post_roll: PostRollConfig::default(),
            vad: None,
            journal_segment_bytes: DEFAULT_SEGMENT_MAX_BYTES,
        }
    }
}

/// Callback receiving real-time loudness metrics.
pub type LevelCallback = Arc<dyn Fn(LoudnessMetrics) + Send + Sync>;

/// Callback receiving live 16 kHz mono `f32` PCM frames.
pub type Pcm16kCallback = Arc<dyn Fn(&[f32]) + Send + Sync>;

/// Callback receiving live VAD events.
pub type VadEventCallback = Arc<dyn Fn(VadEvent) + Send + Sync>;

/// Callback receiving capture or storage error messages.
pub type RecorderErrorCallback = Arc<dyn Fn(String) + Send + Sync>;

/// Optional live callbacks invoked off the real-time audio device thread.
#[derive(Default, Clone)]
pub struct RecorderCallbacks {
    /// Real-time loudness metrics (panics are isolated so capture is never interrupted).
    pub on_level: Option<LevelCallback>,
    /// Live 16 kHz mono `f32` chunks for streaming preview / incremental transcription.
    pub on_pcm_16k: Option<Pcm16kCallback>,
    /// Live VAD events when `RecorderConfig::vad` is configured.
    pub on_vad_event: Option<VadEventCallback>,
    /// Capture or storage error notifications.
    pub on_error: Option<RecorderErrorCallback>,
    /// Previous and replacement microphone names, once both streams have been separated.
    pub on_device_switch: Option<Arc<dyn Fn(String, String) + Send + Sync>>,
}

/// Output produced by [`AudioRecorder::stop_and_finalize`].
#[derive(Debug, Clone)]
pub struct RecordingResult {
    pub echo_status: EchoStatus,
    /// Path to the finalized 16 kHz mono PCM16 WAV (if written).
    pub wav_path: Option<PathBuf>,
    /// Finalized 16 kHz mono PCM16 samples (excluding trailing padding).
    pub samples_16k: Vec<i16>,
    /// Silence included only in the finalized file.
    pub end_padding_samples: usize,
    /// Sample rate of `samples_16k` and `wav_path` (16 kHz by default).
    pub sample_rate: u32,
    /// Duration of captured audio in seconds.
    pub duration_secs: f64,
    /// Number of captured 16 kHz frames.
    pub captured_frames: u64,
    /// Samples dropped by the capture ring buffer.
    pub dropped_samples: u64,
    /// Interleaved input samples expressed as whole frames at the capture rate.
    pub dropped_frames: u64,
    /// Successful changes of microphone during the take.
    pub device_switches: u64,
    /// Number of input blocks that overflowed the bounded ring buffer.
    pub input_overflows: u64,
    /// Active device display name.
    pub device_name: String,
    /// Why post-roll terminated (`"quiet"`, `"cap"`, `"paused"`, `"immediate"`, etc.).
    pub post_roll_reason: String,
    /// Journal ID retained on disk until [`AudioRecorder::acknowledge_recording`] or [`AudioRecorder::discard_journal`].
    pub journal_id: Option<String>,
}

impl RecordingResult {
    /// The normal local file pass also hears the WAV's end padding. Use the
    /// original in-memory capture for short takes without reopening the file.
    #[must_use]
    pub fn file_pcm(&self) -> Vec<f32> {
        let mut pcm = Vec::with_capacity(self.samples_16k.len() + self.end_padding_samples);
        pcm.extend(self.samples_16k.iter().copied().map(crate::dsp::i16_to_f32));
        pcm.resize(self.samples_16k.len() + self.end_padding_samples, 0.0);
        pcm
    }

    /// Restore the exact decoder input from the saved take, including its tail.
    /// Only a matching mono PCM16 file can vouch for work done during capture.
    pub fn saved_pcm(&self) -> AudioResult<(Vec<i16>, bool)> {
        let path = self
            .wav_path
            .as_deref()
            .ok_or_else(|| AudioError::Wav("Missing recording".into()))?;
        let info = crate::wav::probe_wav_header(path)?;
        let samples = if info.is_mono_pcm16 && info.sample_rate == TARGET_SAMPLE_RATE_HZ {
            crate::wav::read_wav_i16(path)?.samples
        } else {
            crate::wav::read_wav_as_16k_mono_i16(path)?
        };
        let matches = info.is_mono_pcm16
            && info.sample_rate == TARGET_SAMPLE_RATE_HZ
            && info.num_frames == samples.len() as u64
            && self.dropped_samples == 0
            && self.captured_frames == self.samples_16k.len() as u64
            && samples.len() == self.samples_16k.len() + self.end_padding_samples
            && samples.starts_with(&self.samples_16k)
            && samples[self.samples_16k.len()..].iter().all(|&s| s == 0);
        Ok((samples, matches))
    }
}

// ---------------------------------------------------------------------------
// Internal active session state
// ---------------------------------------------------------------------------

struct PipelineShared {
    paused: AtomicBool,
    canceled: AtomicBool,
    captured_frames: AtomicU64,
    input_overflows: AtomicU64,
    last_error: Mutex<Option<String>>,
    latest_level: Mutex<LoudnessMetrics>,
    ribbon: Mutex<VoiceRibbonMeter>,
    post_roll: Mutex<PostRollGate>,
    post_roll_done_lock: Mutex<Option<String>>,
    post_roll_done_cv: Condvar,
    samples_16k: Mutex<Vec<i16>>,
}

impl PipelineShared {
    fn set_error(&self, msg: String, cb: Option<&Arc<dyn Fn(String) + Send + Sync>>) {
        let notify = {
            let mut guard = self.last_error.lock().expect("last_error poisoned");
            if guard.is_none() && !self.canceled.load(Ordering::Acquire) {
                *guard = Some(msg.clone());
                true
            } else {
                false
            }
        };
        if notify {
            self.signal_post_roll_end("capture error");
            if let Some(f) = cb {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(msg)));
            }
        }
    }

    fn signal_post_roll_end(&self, reason: &str) {
        let mut guard = self
            .post_roll_done_lock
            .lock()
            .expect("post_roll_done poisoned");
        if guard.is_none() {
            *guard = Some(reason.to_owned());
            self.post_roll_done_cv.notify_all();
        }
    }

    fn wait_post_roll(&self, max_wait: Duration) -> String {
        let guard = self
            .post_roll_done_lock
            .lock()
            .expect("post_roll_done poisoned");
        if let Some(reason) = guard.as_ref() {
            return reason.clone();
        }
        if max_wait.is_zero() {
            return "cap".to_owned();
        }
        let (guard, _) = self
            .post_roll_done_cv
            .wait_timeout_while(guard, max_wait, |r| r.is_none())
            .expect("post_roll_done cv poisoned");
        guard.clone().unwrap_or_else(|| "cap".to_owned())
    }
}

/// A bounded read of the append-only, post-resampling PCM sent to the
/// journal. Never follows the recorder into another session or holds it open.
pub struct RecordingPcm(std::sync::Weak<PipelineShared>);

impl RecordingPcm {
    /// Returns an empty window while there are too few samples. None means
    /// the capture is over. No copies or sample locks on the short-take path.
    #[must_use]
    pub fn window(&self, offset: usize, len: usize) -> Option<Vec<i16>> {
        let end = offset.checked_add(len)?;
        let shared = self.0.upgrade()?;
        if shared.canceled.load(Ordering::Acquire) {
            return None;
        }
        if shared.captured_frames.load(Ordering::Acquire) < end as u64 {
            return Some(Vec::new());
        }
        let pcm = shared.samples_16k.lock().expect("samples_16k poisoned");
        Some(pcm.get(offset..end).unwrap_or_default().to_vec())
    }
}

/// Interrupts only this capture, even while stop_and_finalize owns the recorder.
/// The stop worker is still responsible for draining the device and journal.
pub struct PostRollCancel(std::sync::Weak<PipelineShared>);

impl PostRollCancel {
    pub fn cancel(&self) {
        if let Some(session) = self.0.upgrade() {
            session.canceled.store(true, Ordering::Release);
            session.signal_post_roll_end("cancel");
        }
    }
}

struct ActiveSession {
    reference: Option<ReferenceCapture>,
    input: input::Watching,
    shared: Arc<PipelineShared>,
}

// ---------------------------------------------------------------------------
// AudioRecorder
// ---------------------------------------------------------------------------

/// High-level audio recorder orchestrating capture, resampling, metering, VAD,
/// crash-resilient journaling, and atomic 16 kHz WAV finalization.
pub struct AudioRecorder {
    backend: Arc<dyn AudioBackend>,
    config: RecorderConfig,
    callbacks: RecorderCallbacks,
    active: Option<ActiveSession>,
    journal: Option<Arc<Mutex<Option<RecordingJournal>>>>,
}

impl AudioRecorder {
    /// Create a new recorder backed by `backend` and configured by `config`.
    #[must_use]
    pub fn new(backend: Arc<dyn AudioBackend>, config: RecorderConfig) -> Self {
        Self {
            backend,
            config,
            callbacks: RecorderCallbacks::default(),
            active: None,
            journal: None,
        }
    }

    /// Attach live callbacks (level meter, streaming 16 kHz PCM, VAD, error).
    #[must_use]
    pub fn with_callbacks(mut self, callbacks: RecorderCallbacks) -> Self {
        self.callbacks = callbacks;
        self
    }

    /// Update callbacks on an existing recorder instance.
    pub fn set_callbacks(&mut self, callbacks: RecorderCallbacks) {
        self.callbacks = callbacks;
    }

    /// True if a capture session is currently running.
    #[must_use]
    pub fn is_recording(&self) -> bool {
        self.active.is_some()
    }

    /// True if an active recording is currently paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|s| s.shared.paused.load(Ordering::Acquire))
    }

    /// Position on the recording timeline, excluding paused frames.
    #[must_use]
    pub fn elapsed_seconds(&self) -> f64 {
        self.active.as_ref().map_or(0.0, |s| {
            s.shared.captured_frames.load(Ordering::Acquire) as f64
                / f64::from(self.config.target_sample_rate.max(1))
        })
    }

    /// Latest loudness metrics from the active session (or zeroed default when idle).
    #[must_use]
    pub fn current_level(&self) -> LoudnessMetrics {
        self.active
            .as_ref()
            .map(|s| *s.shared.latest_level.lock().expect("level mutex poisoned"))
            .unwrap_or_default()
    }

    /// Rolling voice-ribbon meter history (`[0.0, 1.0]`, oldest first).
    #[must_use]
    pub fn ribbon_history(&self) -> Vec<f64> {
        self.active
            .as_ref()
            .map(|s| {
                s.shared
                    .ribbon
                    .lock()
                    .expect("ribbon mutex poisoned")
                    .history()
            })
            .unwrap_or_default()
    }

    /// Last capture or journal error encountered during the active session.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.active.as_ref().and_then(|s| {
            s.shared
                .last_error
                .lock()
                .expect("last_error poisoned")
                .clone()
        })
    }

    /// Incrementally read committed 16 kHz PCM bytes from the recording journal (A05-20).
    pub fn read_committed_pcm(&self, byte_offset: u64) -> AudioResult<Option<Vec<u8>>> {
        let Some(holder) = self.journal.as_ref() else {
            return Ok(if byte_offset == 0 {
                Some(Vec::new())
            } else {
                None
            });
        };
        let guard = holder.lock().expect("journal holder poisoned");
        match guard.as_ref() {
            Some(j) => j.read_from(byte_offset),
            None => Ok(if byte_offset == 0 {
                Some(Vec::new())
            } else {
                None
            }),
        }
    }

    /// Apply the current microphone preferences to the next capture.
    pub fn set_input_priority(&mut self, priority: Vec<DeviceKey>) {
        self.config.device_priority = priority;
    }

    /// Start recording on the highest-ranked available capture device.
    pub fn start(&mut self) -> AudioResult<AudioDevice> {
        self.start_with_prefix(Vec::new())
    }

    /// ID of the session whose PCM can be recovered after a crash.
    pub fn journal_id(&self) -> Option<String> {
        let holder = self.journal.as_ref()?.lock().ok()?;
        holder.as_ref().map(|journal| journal.id().to_owned())
    }

    /// Continue a take. Queue the previous mono recording before opening the
    /// input stream so the journal, capture clock and final WAV stay aligned.
    pub fn start_with_prefix(&mut self, prefix: Vec<i16>) -> AudioResult<AudioDevice> {
        self.start_capture(prefix, true)
    }

    /// Capture one short instruction without ever creating a WAV or recovery
    /// journal. The deadline belongs to the recorder even if the UI is hidden.
    pub fn record_instruction(
        &mut self,
        on_level: impl FnMut(&str, f64, Duration) -> InstructionControl,
    ) -> AudioResult<Option<RecordingResult>> {
        self.record_bounded(Duration::from_secs(60), on_level)
    }

    fn record_bounded(
        &mut self,
        limit: Duration,
        mut on_level: impl FnMut(&str, f64, Duration) -> InstructionControl,
    ) -> AudioResult<Option<RecordingResult>> {
        let name = self.start_capture(Vec::new(), false)?.display_name();
        let started = Instant::now();
        loop {
            if let Some(error) = self.last_error() {
                self.cancel()?;
                return Err(AudioError::CaptureFailed(error));
            }
            let elapsed = started.elapsed();
            let level = self.current_level().normalized_height;
            match on_level(&name, level, elapsed) {
                InstructionControl::Discard => {
                    self.cancel()?;
                    return Ok(None);
                }
                InstructionControl::Finish => break,
                InstructionControl::Listen if elapsed >= limit => break,
                InstructionControl::Listen => thread::sleep(Duration::from_millis(50)),
            }
        }
        self.stop_and_finalize(None).map(Some)
    }

    fn start_capture(&mut self, prefix: Vec<i16>, journaled: bool) -> AudioResult<AudioDevice> {
        if self.active.is_some() {
            return Err(AudioError::CaptureFailed(
                "Recording already in progress".to_owned(),
            ));
        }

        // Release any unacknowledged prior journal (preserving its files on disk if non-empty).
        self.release_journal(false)?;

        let shared = Arc::new(PipelineShared {
            paused: AtomicBool::new(false),
            canceled: AtomicBool::new(false),
            captured_frames: AtomicU64::new(prefix.len() as u64),
            input_overflows: AtomicU64::new(0),
            last_error: Mutex::new(None),
            latest_level: Mutex::new(LoudnessMetrics::default()),
            ribbon: Mutex::new(VoiceRibbonMeter::new()),
            post_roll: Mutex::new(PostRollGate::new(
                self.config.target_sample_rate,
                self.config.post_roll,
            )),
            post_roll_done_lock: Mutex::new(None),
            post_roll_done_cv: Condvar::new(),
            samples_16k: Mutex::new(prefix),
        });

        let journal = if journaled {
            // Start crash-resilient journal at the finalized 16 kHz mono PCM16 format.
            let mut jcfg = JournalConfig::for_output_file(&self.config.output_file);
            if let Some(root) = &self.config.recovery_root {
                jcfg.recovery_root = root.clone();
            }
            jcfg.format = JournalFormat {
                sample_rate: self.config.target_sample_rate,
                channels: 1,
                sample_width: 2,
            };
            jcfg.segment_max_bytes = self.config.journal_segment_bytes;

            let shared_for_jerr = Arc::clone(&shared);
            let err_cb_for_jerr = self.callbacks.on_error.clone();
            let journal = RecordingJournal::start(
                jcfg,
                Some(Arc::new(move |msg| {
                    shared_for_jerr.set_error(msg, err_cb_for_jerr.as_ref());
                })),
            )?;
            if !journal.append_i16(&shared.samples_16k.lock().expect("samples poisoned")) {
                journal.discard()?;
                return Err(AudioError::Journal(
                    "Could not save the previous recording".into(),
                ));
            }
            Some(journal)
        } else {
            None
        };
        let journal_holder = Arc::new(Mutex::new(journal));

        let (input, device) = match input::Watching::start(self, &shared, &journal_holder) {
            Ok(started) => started,
            Err(err) => {
                if let Some(j) = journal_holder.lock().expect("journal poisoned").take() {
                    let _ = j.discard();
                }
                return Err(err);
            }
        };

        self.journal = Some(journal_holder);
        let reference = if self.config.echo_cancellation
            && self.config.device_kind == DeviceKind::Input
            && self.config.target_sample_rate == TARGET_SAMPLE_RATE_HZ
        {
            ReferenceCapture::start(self.backend.clone())
        } else {
            None
        };
        self.active = Some(ActiveSession {
            reference,
            input,
            shared,
        });

        Ok(device)
    }

    /// Pause audio capture (frames arriving while paused are ignored).
    pub fn pause(&mut self) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        // A pause breaks alignment between the two devices.
        active.reference = None;
        active.shared.paused.store(true, Ordering::SeqCst);
        true
    }

    /// Resume a paused recording.
    pub fn resume(&mut self) {
        if let Some(active) = self.active.as_ref() {
            active.shared.paused.store(false, Ordering::SeqCst);
        }
    }

    #[must_use]
    pub fn recording_pcm(&self) -> Option<RecordingPcm> {
        self.active
            .as_ref()
            .map(|s| RecordingPcm(Arc::downgrade(&s.shared)))
    }

    /// Obtain before handing the recorder to a blocking stop worker.
    #[must_use]
    pub fn post_roll_cancel(&self) -> Option<PostRollCancel> {
        self.active
            .as_ref()
            .map(|s| PostRollCancel(Arc::downgrade(&s.shared)))
    }

    /// Stop capture (waiting out adaptive post-roll up to `post_roll.max_ms`),
    /// drain the ring buffer & resampler, finish the journal, and optionally write
    /// a finalized atomic 16 kHz mono PCM16 WAV file with origination tags.
    ///
    /// Note: The journal remains preserved on disk until the caller invokes
    /// [`acknowledge_recording`] (after durable history save) or [`discard_journal`]
    /// (for ephemeral takes such as cleanup-rule dictation).
    pub fn stop_and_finalize(&mut self, output_wav: Option<&Path>) -> AudioResult<RecordingResult> {
        let Some(mut session) = self.active.take() else {
            return Err(AudioError::CaptureFailed(
                "No recording in progress".to_owned(),
            ));
        };

        // Freeze microphone selection immediately, before adaptive post-roll.
        let mut input = session.input.finish()?;
        if input.switches > 0 {
            // Inserting a silence gap breaks alignment with the playback reference.
            session.reference = None;
        }
        // Arm adaptive post-roll before closing the capture stream.
        let was_paused = session.shared.paused.load(Ordering::Acquire);
        {
            let mut gate = session.shared.post_roll.lock().expect("post_roll poisoned");
            gate.arm();
        }
        if was_paused {
            session.shared.signal_post_roll_end("paused");
        } else if !input.is_active() {
            session.shared.signal_post_roll_end("stream ended");
        }

        let max_wait = Duration::from_millis(u64::from(self.config.post_roll.max_ms));
        let post_roll_reason = if max_wait.is_zero() {
            "immediate".to_owned()
        } else {
            session.shared.wait_post_roll(max_wait)
        };

        if let Some(reason) = input.stop() {
            session
                .shared
                .set_error(reason, self.callbacks.on_error.as_ref());
        }

        if session.shared.canceled.load(Ordering::Acquire) {
            self.discard_journal()?;
            return Err(AudioError::Canceled);
        }

        // Check for capture/journal errors.
        if let Some(err) = session
            .shared
            .last_error
            .lock()
            .expect("last_error poisoned")
            .clone()
        {
            return Err(AudioError::CaptureFailed(err));
        }

        let mut samples_16k = session
            .shared
            .samples_16k
            .lock()
            .expect("samples_16k poisoned")
            .clone();
        let echo_status = match session.reference.take() {
            Some(reference) => reference.finish(&mut samples_16k),
            None if self.config.echo_cancellation => EchoStatus::Unavailable,
            None => EchoStatus::Off,
        };
        if echo_status != EchoStatus::Off {
            tracing::info!(?echo_status, "Dictation echo cancellation");
        }
        let captured_frames = session.shared.captured_frames.load(Ordering::Acquire);
        let (dropped_samples, dropped_frames) = input.drops();
        let duration_secs =
            (captured_frames as f64) / f64::from(self.config.target_sample_rate.max(1));

        let mut journal_id = None;
        let mut wav_path = None;

        if let Some(holder) = self.journal.as_ref() {
            let mut guard = holder.lock().expect("journal holder poisoned");
            if let Some(j) = guard.as_mut() {
                journal_id = Some(j.id().to_owned());
                if !j.finish(None) {
                    return Err(AudioError::Timeout(
                        "Recording storage did not finish; audio kept for recovery.".to_owned(),
                    ));
                }
                if let Some(jerr) = j.last_error() {
                    return Err(AudioError::Journal(jerr));
                }
                if let Some(dest) = output_wav {
                    let orig = WavOrigination::now();
                    if matches!(echo_status, EchoStatus::Applied { .. }) {
                        let len = samples_16k.len();
                        samples_16k.resize(len + self.config.end_padding_ms as usize * 16, 0);
                        crate::wav::write_wav_atomic_with_origination(
                            dest,
                            &samples_16k,
                            TARGET_SAMPLE_RATE_HZ,
                            1,
                            Some(&orig),
                        )?;
                        samples_16k.truncate(len);
                    } else {
                        j.export_wav(dest, self.config.end_padding_ms, Some(&orig))?;
                    }
                    wav_path = Some(dest.to_path_buf());
                }
            }
        }

        Ok(RecordingResult {
            echo_status,
            wav_path,
            samples_16k,
            end_padding_samples: self.config.end_padding_ms as usize * 16,
            sample_rate: self.config.target_sample_rate,
            duration_secs,
            captured_frames,
            dropped_samples,
            dropped_frames,
            device_switches: input.switches,
            input_overflows: session.shared.input_overflows.load(Ordering::Relaxed),
            device_name: input.device.display_name(),
            post_roll_reason,
            journal_id,
        })
    }

    /// Cancel an active (or recently finished) recording and discard its journal from disk.
    pub fn cancel(&mut self) -> AudioResult<()> {
        if let Some(session) = self.active.take() {
            session.shared.canceled.store(true, Ordering::SeqCst);
            session.shared.signal_post_roll_end("cancel");
            if let Ok(mut input) = session.input.finish() {
                input.stop();
            }
        }
        self.discard_journal()
    }

    /// Acknowledge durable persistence of the finalized recording and remove its journal.
    pub fn acknowledge_recording(&mut self) -> AudioResult<()> {
        self.discard_journal()
    }

    /// Explicitly discard the session journal (used for canceled takes and rule dictation
    /// per `docs/port/differences.md` `a13-rule-dictation-no-journal`).
    pub fn discard_journal(&mut self) -> AudioResult<()> {
        self.release_journal(true)
    }

    /// Close and release the journal lock while preserving non-empty PCM on disk for recovery
    /// (simulating or performing an interrupted shutdown).
    pub fn preserve_journal_for_recovery(&mut self) -> AudioResult<()> {
        self.release_journal(false)
    }

    fn release_journal(&mut self, discard: bool) -> AudioResult<()> {
        if let Some(holder) = self.journal.take() {
            let maybe = holder.lock().expect("journal holder poisoned").take();
            if let Some(journal) = maybe {
                if discard {
                    journal.discard()?;
                } else {
                    journal.close_preserve()?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InstructionControl {
    Listen,
    Finish,
    Discard,
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        if let Some(session) = self.active.take() {
            session.shared.signal_post_roll_end("cleanup");
            if let Ok(mut input) = session.input.finish() {
                input.stop();
            }
        }
        let _ = self.release_journal(false);
    }
}

fn append_pcm(
    shared: &PipelineShared,
    journal_holder: &Mutex<Option<RecordingJournal>>,
    callbacks: &RecorderCallbacks,
    mono_16k: &[f32],
) {
    // Optional live 16 kHz streaming callback.
    if let Some(ref on_pcm) = callbacks.on_pcm_16k {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_pcm(mono_16k)));
    }

    // Convert to PCM16, retain in memory buffer, and enqueue into crash-resilient journal.
    let pcm_i16 = pcm_f32_to_i16(mono_16k);
    {
        let guard = journal_holder.lock().expect("journal holder poisoned");
        if let Some(j) = guard.as_ref()
            && !j.append_i16(&pcm_i16)
        {
            let msg = j
                .last_error()
                .unwrap_or_else(|| "Recording storage failed".to_owned());
            drop(guard);
            shared.set_error(msg, callbacks.on_error.as_ref());
            return;
        }
    }
    shared
        .captured_frames
        .fetch_add(pcm_i16.len() as u64, Ordering::Release);
    shared
        .samples_16k
        .lock()
        .expect("samples_16k poisoned")
        .extend_from_slice(&pcm_i16);
}

#[allow(clippy::too_many_arguments)]
fn dsp_worker_loop(
    ring: Arc<AudioRingBuffer>,
    shared: Arc<PipelineShared>,
    journal_holder: Arc<Mutex<Option<RecordingJournal>>>,
    callbacks: RecorderCallbacks,
    src_rate: u32,
    src_channels: u16,
    target_rate: u32,
    remove_dc: bool,
    smoothing: f64,
    vad_cfg: Option<VadConfig>,
) {
    let mut resampler = match SincResampler::new(src_rate, target_rate) {
        Ok(r) => r,
        Err(err) => {
            shared.set_error(err.to_string(), callbacks.on_error.as_ref());
            return;
        }
    };
    let mut dc_blocker = DcBlocker::default();
    let mut meter = LevelMeter::new(smoothing);
    let mut vad = vad_cfg.map(AdaptiveVad::new);

    let channels = src_channels.max(1);
    let batch_samples = 1024 * usize::from(channels);
    let mut raw_batch = Vec::with_capacity(batch_samples);
    let mut channel_carry: Vec<f32> = Vec::new();
    let mut last_tick = Instant::now();

    let mut process_mono_16k = |mono_16k: &[f32]| {
        if mono_16k.is_empty() || shared.canceled.load(Ordering::Acquire) {
            return;
        }

        // Loudness & ribbon bar metering.
        let metrics = meter.update_f32(mono_16k);
        *shared.latest_level.lock().expect("level mutex poisoned") = metrics;
        {
            let dt = last_tick.elapsed().as_secs_f64().clamp(0.001, 0.25);
            last_tick = Instant::now();
            let mut ribbon = shared.ribbon.lock().expect("ribbon mutex poisoned");
            ribbon.hear(f64::from(metrics.rms));
            ribbon.advance(dt);
        }

        // Isolate level subscriber failures (matches A05-19).
        if let Some(ref on_level) = callbacks.on_level
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_level(metrics))).is_err()
        {
            tracing::debug!("Audio level listener panicked; ignoring reading");
        }

        // Adaptive post-roll observation.
        let level_db = block_level_db_f32(mono_16k);
        let ended_quiet = {
            let mut gate = shared.post_roll.lock().expect("post_roll poisoned");
            gate.observe(level_db, mono_16k.len() as u64)
        };
        if ended_quiet {
            shared.signal_post_roll_end("quiet");
        }

        // Optional live VAD.
        if let Some(ref mut v) = vad {
            let events = v.process_samples(mono_16k);
            if let Some(ref on_vad) = callbacks.on_vad_event {
                for ev in events {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_vad(ev)));
                }
            }
        }

        append_pcm(&shared, &journal_holder, &callbacks, mono_16k);
    };

    while ring.pop_batch(&mut raw_batch, batch_samples, Duration::from_millis(20)) {
        if shared.canceled.load(Ordering::Acquire) {
            return;
        }
        if raw_batch.is_empty() {
            continue;
        }

        let interleaved: Vec<f32> = if channel_carry.is_empty() {
            std::mem::take(&mut raw_batch)
        } else {
            let mut merged = std::mem::take(&mut channel_carry);
            merged.extend_from_slice(&raw_batch);
            merged
        };

        let ch = usize::from(channels);
        let usable = (interleaved.len() / ch) * ch;
        if usable < interleaved.len() {
            channel_carry.extend_from_slice(&interleaved[usable..]);
        }
        if usable == 0 {
            continue;
        }

        let mut mono = downmix_to_mono_f32(&interleaved[..usable], channels);
        if remove_dc {
            dc_blocker.process_in_place(&mut mono);
        }
        let resampled = resampler.push_f32(&mono);
        process_mono_16k(&resampled);
    }

    // Flush trailing resampler samples and VAD at clean stop.
    if !shared.canceled.load(Ordering::Acquire) {
        let tail = resampler.flush_f32();
        process_mono_16k(&tail);
        if let Some(ref mut v) = vad {
            let events = v.flush();
            if let Some(ref on_vad) = callbacks.on_vad_event {
                for ev in events {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_vad(ev)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{FakeAudioBackend, FakeAudioSource};
    use crate::wav::{is_mono_pcm16, read_info_isft, read_wav_i16};

    #[test]
    fn ring_buffer_tracks_overflow_drops_deterministically() {
        let ring = AudioRingBuffer::new(4);
        assert_eq!(ring.push_slice(&[1.0, 2.0, 3.0]), 0);
        assert_eq!(ring.push_slice(&[4.0, 5.0, 6.0]), 2);
        assert_eq!(ring.dropped_samples(), 2);

        let mut out = Vec::new();
        assert!(ring.pop_batch(&mut out, 8, Duration::from_millis(1)));
        assert_eq!(out, vec![3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn instruction_timeout_and_cancel_leave_no_file_or_journal() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = Arc::new(FakeAudioBackend::scripted(
            FakeAudioSource::SpeechThenSilence {
                speech_freq_hz: 440.0,
                speech_amp: 0.4,
                speech_ms: 300,
                silence_ms: 200,
                sample_rate: 48_000,
                channels: 2,
            },
        ));
        let mut cfg = RecorderConfig::new(tmp.path().join("unused.wav"));
        cfg.post_roll.max_ms = 0;
        let mut recorder = AudioRecorder::new(backend, cfg);
        let result = recorder
            .record_bounded(Duration::from_millis(70), |_, _, _| {
                InstructionControl::Listen
            })
            .unwrap()
            .unwrap();
        assert_eq!(result.journal_id, None);
        assert_eq!(result.wav_path, None);
        assert!(!result.samples_16k.is_empty());
        assert!(
            recorder
                .record_instruction(|_, _, _| InstructionControl::Discard)
                .unwrap()
                .is_none()
        );
        assert!(!recorder.is_recording());
        assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn recorder_full_pipeline_resamples_meters_journals_and_saves_16k_wav() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_wav = tmp.path().join("recorded_audio.wav");

        // 48 kHz stereo 440 Hz tone (0.3s) + silence (0.2s) -> must downmix & resample to 16 kHz mono!
        let backend = Arc::new(FakeAudioBackend::scripted(
            FakeAudioSource::SpeechThenSilence {
                speech_freq_hz: 440.0,
                speech_amp: 0.4,
                speech_ms: 300,
                silence_ms: 200,
                sample_rate: 48_000,
                channels: 2,
            },
        ));

        let levels = Arc::new(Mutex::new(Vec::<LoudnessMetrics>::new()));
        let levels_cb = Arc::clone(&levels);
        let vad_events = Arc::new(Mutex::new(Vec::<VadEvent>::new()));
        let vad_cb = Arc::clone(&vad_events);

        let mut cfg = RecorderConfig::new(&output_wav);
        cfg.post_roll.max_ms = 50; // short cap for fast deterministic test
        cfg.end_padding_ms = 100;
        cfg.vad = Some(VadConfig {
            min_speech_ms: 60,
            hangover_ms: 100,
            silence_split_ms: 120,
            ..VadConfig::default()
        });

        let mut recorder = AudioRecorder::new(backend, cfg).with_callbacks(RecorderCallbacks {
            on_level: Some(Arc::new(move |m| levels_cb.lock().unwrap().push(m))),
            on_vad_event: Some(Arc::new(move |ev| vad_cb.lock().unwrap().push(ev))),
            ..RecorderCallbacks::default()
        });

        let active_dev = recorder.start().expect("start recording");
        assert_eq!(active_dev.name, "Fake USB Microphone");
        assert!(recorder.is_recording());

        // Let the instant scripted fake deliver all blocks.
        thread::sleep(Duration::from_millis(40));

        let result = recorder
            .stop_and_finalize(Some(&output_wav))
            .expect("stop_and_finalize");
        assert!(!recorder.is_recording());
        assert_eq!(result.sample_rate, 16_000);
        // 0.5 s at 16 kHz = 8000 samples.
        assert!(
            (result.captured_frames as i64 - 8_000).abs() <= 4,
            "captured_frames={}",
            result.captured_frames
        );
        assert_eq!(result.wav_path.as_deref(), Some(output_wav.as_path()));
        assert!(is_mono_pcm16(&output_wav));
        assert_eq!(
            read_info_isft(&output_wav).unwrap(),
            Some("OpenWhisper".to_owned())
        );

        let saved = read_wav_i16(&output_wav).expect("read saved wav");
        let (mut disk, verified) = result.saved_pcm().unwrap();
        assert!(verified);
        assert_eq!(disk, saved.samples);
        assert_eq!(result.file_pcm(), crate::dsp::pcm_i16_to_f32(&disk));
        disk[123] += 1;
        crate::wav::write_wav_pcm16(&output_wav, &disk, 16000, 1).unwrap();
        assert!(!result.saved_pcm().unwrap().1);
        // 8000 captured + 100 ms trailing silence (1600 samples) = 9600 samples.
        assert!(
            (saved.samples.len() as i64 - 9_600).abs() <= 4,
            "saved len={}",
            saved.samples.len()
        );

        assert!(!levels.lock().unwrap().is_empty());
        assert!(
            vad_events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, VadEvent::SpeechStart { .. })),
            "expected SpeechStart VAD event"
        );

        // Acknowledge removes the journal cleanly.
        recorder.acknowledge_recording().expect("acknowledge");
    }

    #[test]
    fn system_mic_opens_without_a_device_scan_and_falls_back_if_needed() {
        use crate::backend::{FrameCallback, StreamErrorCallback};

        struct DefaultMic {
            backend: Arc<FakeAudioBackend>,
            fail_default: bool,
        }
        impl AudioBackend for DefaultMic {
            fn list_input_devices(&self) -> AudioResult<Vec<AudioDevice>> {
                assert!(
                    self.fail_default,
                    "scanned devices before opening the default"
                );
                self.backend.list_input_devices()
            }

            fn list_loopback_devices(&self) -> AudioResult<Vec<AudioDevice>> {
                unreachable!()
            }

            fn open_capture(
                &self,
                config: &StreamConfig,
                frames: FrameCallback,
                error: StreamErrorCallback,
            ) -> AudioResult<Box<dyn CaptureStream>> {
                if config.device_id.is_none() && self.fail_default {
                    return Err(AudioError::DeviceNotFound("no system default".into()));
                }
                self.backend.open_capture(config, frames, error)
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        for fail_default in [false, true] {
            let (backend, _) = FakeAudioBackend::manual(16_000, 1);
            let mut recorder = AudioRecorder::new(
                Arc::new(DefaultMic {
                    backend,
                    fail_default,
                }),
                RecorderConfig::new(tmp.path().join("take.wav")),
            );
            assert_eq!(recorder.start().unwrap().id, "fake-mic-0");
            recorder.cancel().unwrap();
        }
    }

    #[test]
    fn recorder_falls_back_when_first_priority_device_fails_to_open() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_wav = tmp.path().join("fallback.wav");

        let backend = Arc::new(FakeAudioBackend::scripted(FakeAudioSource::Sine {
            freq_hz: 300.0,
            amplitude: 0.3,
            duration_ms: 100,
            sample_rate: 16_000,
            channels: 1,
        }));
        backend.set_input_devices(vec![
            AudioDevice {
                id: "broken-mic".to_owned(),
                name: "Broken USB Mic".to_owned(),
                host_api: "FakeAPI".to_owned(),
                kind: DeviceKind::Input,
                channels: 1,
                default_sample_rate: 16_000,
                is_default: false,
                default_api: true,
                label: String::new(),
            },
            AudioDevice {
                id: "good-mic".to_owned(),
                name: "Working Built-in Mic".to_owned(),
                host_api: "FakeAPI".to_owned(),
                kind: DeviceKind::Input,
                channels: 1,
                default_sample_rate: 16_000,
                is_default: true,
                default_api: true,
                label: String::new(),
            },
        ]);
        backend.set_open_failure("broken-mic", "Device unplugged");

        let mut cfg = RecorderConfig::new(&output_wav);
        cfg.device_priority = vec![DeviceKey::new("Broken USB Mic", "FakeAPI")];
        cfg.post_roll.max_ms = 10;

        let mut recorder = AudioRecorder::new(backend, cfg);
        let dev = recorder.start().expect("fallback start");
        assert_eq!(dev.id, "good-mic");
        recorder.cancel().expect("cancel");
    }

    #[test]
    fn cancel_wakes_post_roll_and_discards_only_the_original_capture() {
        let tmp = tempfile::tempdir().unwrap();
        let output = tmp.path().join("take.wav");
        let (backend, _injector) = FakeAudioBackend::manual(16_000, 1);
        let mut config = RecorderConfig::new(&output);
        config.post_roll.max_ms = 5_000;
        let mut recorder = AudioRecorder::new(backend, config);
        recorder.start().unwrap();
        let cancel = recorder.post_roll_cancel().unwrap();
        let started = Instant::now();
        thread::scope(|s| {
            s.spawn(|| {
                thread::sleep(Duration::from_millis(30));
                cancel.cancel();
            });
            assert!(matches!(
                recorder.stop_and_finalize(Some(&output)),
                Err(AudioError::Canceled)
            ));
        });
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(!output.exists());
        assert!(recorder.journal_id().is_none());
        recorder.start().unwrap();
        cancel.cancel();
        assert!(
            !recorder
                .active
                .as_ref()
                .unwrap()
                .shared
                .canceled
                .load(Ordering::Acquire)
        );
        recorder.cancel().unwrap();
    }

    #[test]
    fn recorder_adaptive_post_roll_exits_early_on_quiet_tail_with_manual_injector() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_wav = tmp.path().join("postroll.wav");

        let (backend, injector) = FakeAudioBackend::manual(16_000, 1);
        let mut cfg = RecorderConfig::new(&output_wav);
        cfg.post_roll = PostRollConfig {
            max_ms: 2_000,
            adaptive: true,
            quiet_ms: 100,
            quiet_margin_db: 12.0,
            speech_headroom_db: 30.0,
            min_snr_db: 20.0,
            floor_min_ms: 200,
        };

        let mut recorder = AudioRecorder::new(backend, cfg);
        recorder.start().expect("start");

        // Push 200 ms of quiet (-60 dBFS) + 200 ms of speech (-14 dBFS) before stop.
        for _ in 0..10 {
            assert!(injector.push_frames(vec![0.001_f32; 320]));
        }
        for _ in 0..10 {
            assert!(injector.push_frames(vec![0.2_f32; 320]));
        }
        thread::sleep(Duration::from_millis(30));

        // Time the quiet signal itself. Finalizing the journal and syncing the WAV
        // can take longer than the post-roll budget on a busy filesystem.
        let shared = Arc::clone(&recorder.active.as_ref().unwrap().shared);
        let feeder_injector = injector.clone();
        let started_stop = Instant::now();
        let feeder = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            for _ in 0..10 {
                feeder_injector.push_frames(vec![0.0005_f32; 320]);
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(shared.wait_post_roll(Duration::from_millis(800)), "quiet");
            started_stop.elapsed()
        });

        let res = recorder
            .stop_and_finalize(Some(&output_wav))
            .expect("finalize");
        let elapsed = feeder.join().unwrap();

        assert_eq!(res.post_roll_reason, "quiet");
        assert!(
            elapsed < Duration::from_millis(800),
            "post-roll should exit early instead of hitting 2s cap (took {elapsed:?})"
        );
        recorder.discard_journal().expect("discard");
    }

    #[test]
    fn recorder_isolates_panicking_level_callback_and_cancel_discards_journal() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_wav = tmp.path().join("panic_safe.wav");
        let recovery_root = crate::journal::recovery_directory(&output_wav);

        let backend = Arc::new(FakeAudioBackend::scripted(FakeAudioSource::Sine {
            freq_hz: 440.0,
            amplitude: 0.4,
            duration_ms: 100,
            sample_rate: 16_000,
            channels: 1,
        }));

        let mut cfg = RecorderConfig::new(&output_wav);
        cfg.post_roll.max_ms = 20;

        let mut recorder = AudioRecorder::new(backend, cfg).with_callbacks(RecorderCallbacks {
            on_level: Some(Arc::new(|_| panic!("boom in level listener"))),
            ..RecorderCallbacks::default()
        });

        recorder.start().expect("start");
        thread::sleep(Duration::from_millis(30));
        recorder.cancel().expect("cancel");

        // Recovery directory must contain no leftover session directories after cancel/discard.
        if recovery_root.exists() {
            let entries: Vec<_> = std::fs::read_dir(&recovery_root)
                .unwrap()
                .flatten()
                .collect();
            assert!(
                entries.is_empty(),
                "expected empty recovery root after cancel, found {entries:?}"
            );
        }
    }

    #[test]
    fn recorder_pause_drops_paused_frames_and_resume_continues() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_wav = tmp.path().join("paused.wav");
        let (backend, injector) = FakeAudioBackend::manual(16_000, 1);

        let mut cfg = RecorderConfig::new(&output_wav);
        cfg.post_roll.max_ms = 0;
        cfg.end_padding_ms = 0;
        cfg.remove_dc_offset = false;

        let mut recorder = AudioRecorder::new(backend, cfg);
        recorder.start().expect("start");

        assert!(injector.push_frames(vec![0.5_f32; 320]));
        thread::sleep(Duration::from_millis(25));

        assert!(recorder.pause());
        assert!(recorder.is_paused());
        // Frames pushed while paused must be ignored.
        assert!(injector.push_frames(vec![0.9_f32; 640]));
        thread::sleep(Duration::from_millis(25));

        recorder.resume();
        assert!(!recorder.is_paused());
        assert!(injector.push_frames(vec![0.25_f32; 320]));
        thread::sleep(Duration::from_millis(25));

        let res = recorder
            .stop_and_finalize(Some(&output_wav))
            .expect("finalize");
        assert_eq!(res.captured_frames, 640);
        recorder.discard_journal().expect("discard");
    }

    #[test]
    fn recorder_supports_loopback_capture_and_preserve_for_recovery() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_wav = tmp.path().join("meeting_loopback.wav");
        let recordings_dir = tmp.path().join("recovered");

        let backend = Arc::new(FakeAudioBackend::scripted(FakeAudioSource::Sine {
            freq_hz: 660.0,
            amplitude: 0.35,
            duration_ms: 200,
            sample_rate: 48_000,
            channels: 2,
        }));

        let mut cfg = RecorderConfig::new(&output_wav);
        cfg.device_kind = DeviceKind::Loopback;
        cfg.post_roll.max_ms = 20;
        cfg.end_padding_ms = 0;

        let mut recorder = AudioRecorder::new(backend, cfg);
        let dev = recorder.start().expect("start loopback");
        assert_eq!(dev.kind, DeviceKind::Loopback);
        thread::sleep(Duration::from_millis(40));

        let res = recorder.stop_and_finalize(None).expect("finalize");
        assert!(res.captured_frames >= 3_196);
        // Simulate unacknowledged exit -> journal stays on disk and recovers into recordings_dir.
        recorder
            .preserve_journal_for_recovery()
            .expect("preserve journal");

        let recovered = crate::journal::recover_recordings(&output_wav, &recordings_dir, None)
            .expect("recover");
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].num_frames, res.captured_frames);
    }

    #[test]
    fn recorder_surfaces_capture_stream_errors() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_wav = tmp.path().join("errored.wav");
        let (backend, injector) = FakeAudioBackend::manual(16_000, 1);

        let seen_errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_cb = Arc::clone(&seen_errors);

        let mut cfg = RecorderConfig::new(&output_wav);
        cfg.post_roll.max_ms = 50;

        let mut recorder = AudioRecorder::new(backend, cfg).with_callbacks(RecorderCallbacks {
            on_error: Some(Arc::new(move |msg| seen_cb.lock().unwrap().push(msg))),
            ..RecorderCallbacks::default()
        });

        recorder.start().expect("start");
        assert!(injector.push_frames(vec![0.1_f32; 320]));
        assert!(injector.trigger_error("USB microphone disconnected"));
        // The error arrives on the capture thread, which a busy runner can delay.
        let deadline = Instant::now() + Duration::from_secs(5);
        while seen_errors.lock().unwrap().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(
            recorder.last_error().as_deref(),
            Some("USB microphone disconnected")
        );
        let err = recorder.stop_and_finalize(Some(&output_wav)).unwrap_err();
        assert!(err.to_string().contains("USB microphone disconnected"));
        assert_eq!(seen_errors.lock().unwrap().len(), 1);
        recorder.discard_journal().expect("discard");
    }
}
